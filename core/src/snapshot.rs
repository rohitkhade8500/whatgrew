//! Dependency-free, complete all-files snapshot measurement model and portable scanner.
//!
//! Reuses `FolderFs`, `classify_entry`, and `BatchDedupState` so manual snapshots measure
//! the exact same `allocated_unique_v1` metric as v3 recordings without introducing database
//! or OS-UI dependencies into `whatgrew` core.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::activity::ProgressThrottle;
use crate::error::CoreError;
use crate::folder::{
    classify_entry, BatchDedupState, DedupError, DirReadError, EntryKind, FileIdentity,
    FileProbeError, FolderFs, LocalFileProbe, RootProbeError, ScanBudget,
};
use crate::model::{MAX_SCAN_DEPTH, SCAN_CANCEL_CHECK_INTERVAL};
use crate::record::Cancellation;

/// Format schema version for persisted snapshot metadata.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;

/// Exclusion and scan-policy version for comparability checks.
pub const SNAPSHOT_POLICY_VERSION: u32 = 1;

/// Canonical allocation metric identifier stored with every snapshot.
pub const SNAPSHOT_ALLOCATION_METRIC: &str = "allocated_unique_v1";

/// Independent volume-wide capacity observation captured alongside a folder snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeSpaceReading {
    pub available_bytes: u64,
    pub total_bytes: u64,
}

impl VolumeSpaceReading {
    /// Returns `total_bytes - available_bytes`, or `None` if readings are inconsistent.
    pub const fn used_bytes(self) -> Option<u64> {
        self.total_bytes.checked_sub(self.available_bytes)
    }
}

/// Progress update emitted during a complete folder snapshot scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotProgress {
    pub entries_examined: u64,
    pub elapsed_ms: u64,
}

/// Typed, privacy-safe explanation when a snapshot cannot complete cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotFailureReason {
    RootMissingOrChanged,
    VolumeChanged,
    UnreadableEntries,
    UnsafeRedirectOrPlaceholder,
    DepthLimit,
    BudgetExhausted,
    IdentityLimit,
    InconsistentHardLink,
    Overflow,
    UnsupportedPlatform,
    Cancelled,
}

impl SnapshotFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RootMissingOrChanged => "root_missing_or_changed",
            Self::VolumeChanged => "volume_changed",
            Self::UnreadableEntries => "unreadable_entries",
            Self::UnsafeRedirectOrPlaceholder => "unsafe_redirect_or_placeholder",
            Self::DepthLimit => "depth_limit",
            Self::BudgetExhausted => "budget_exhausted",
            Self::IdentityLimit => "identity_limit",
            Self::InconsistentHardLink => "inconsistent_hard_link",
            Self::Overflow => "overflow",
            Self::UnsupportedPlatform => "unsupported_platform",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::RootMissingOrChanged => "The selected folder changed or could not be opened.",
            Self::VolumeChanged => "The volume changed while the snapshot was running.",
            Self::UnreadableEntries => "Some items could not be read, so coverage is partial.",
            Self::UnsafeRedirectOrPlaceholder => {
                "An unsafe directory or placeholder blocked a complete measurement."
            }
            Self::DepthLimit => "Maximum folder depth was reached before finishing.",
            Self::BudgetExhausted => "Scan safety limit was reached before finishing.",
            Self::IdentityLimit => "Too many hard-linked files were found to verify uniqueness.",
            Self::InconsistentHardLink => "A hard-linked file changed allocation during the scan.",
            Self::Overflow => "Reported disk usage exceeded numeric limits.",
            Self::UnsupportedPlatform => "Folder snapshots are not supported on this platform.",
            Self::Cancelled => "Snapshot cancelled.",
        }
    }
}

/// Complete all-files measurement produced by a single manual snapshot run.
///
/// Contains NO raw paths, NO file names, NO file identities, and NO file contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotMeasurement {
    pub started_ms: i64,
    pub finished_ms: i64,
    pub schema_version: u32,
    pub policy_version: u32,
    pub allocation_metric: &'static str,
    pub complete: bool,
    pub allocated_bytes: Option<u64>,
    pub file_count: u64,
    pub entries_examined: u64,
    pub unreadable_dirs: u64,
    pub unreadable_files: u64,
    pub cloud_only_files: u64,
    pub skips_redirect: u64,
    pub skips_mount: u64,
    pub skips_other: u64,
    pub depth_limit_hit: bool,
    pub budget_hit: bool,
    pub failure_reason: Option<SnapshotFailureReason>,
    pub volume_space: Option<VolumeSpaceReading>,
    pub root_verified_after: bool,
}

impl SnapshotMeasurement {
    /// Marks the measurement incomplete, clears `allocated_bytes`, and records the first reason.
    pub fn mark_incomplete(&mut self, reason: SnapshotFailureReason) {
        self.complete = false;
        self.allocated_bytes = None;
        if self.failure_reason.is_none() {
            self.failure_reason = Some(reason);
        }
    }
}

/// Scans an entire folder tree via `FolderFs`, deduplicating hard links across the scope
/// and emitting throttled progress updates.
///
/// Returns `Err(CoreError::Cancelled)` immediately upon cancellation without returning partial bytes.
pub fn scan_snapshot_with_fs<F: FolderFs>(
    fs: &mut F,
    root: &Path,
    budget: ScanBudget,
    max_identities: usize,
    cancel: &dyn Cancellation,
    clock_ms: &dyn Fn() -> i64,
    on_progress: &mut dyn FnMut(SnapshotProgress),
) -> Result<SnapshotMeasurement, CoreError> {
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }

    let started_ms = clock_ms();
    let wall_start = Instant::now();
    let mut throttle = ProgressThrottle::new(Duration::from_millis(250));
    let check_every = budget.cancel_check_interval.max(1);
    let mut dedup = BatchDedupState::new(max_identities);
    let mut folder_seen: HashSet<FileIdentity> = HashSet::new();

    let mut bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut entries_examined: u64 = 0;
    let mut unreadable_dirs: u64 = 0;
    let mut unreadable_files: u64 = 0;
    let mut cloud_only_files: u64 = 0;
    let mut skips_redirect: u64 = 0;
    let mut skips_other: u64 = 0;
    let mut depth_limit_hit = false;
    let mut budget_hit = false;
    let mut first_failure: Option<SnapshotFailureReason> = None;
    let mut reliable = true;

    let set_fail = |flag: &mut bool, slot: &mut Option<SnapshotFailureReason>, r| {
        *flag = false;
        if slot.is_none() {
            *slot = Some(r);
        }
    };

    match fs.probe_root(root) {
        Ok(EntryKind::Directory) => {
            let mut stack = vec![(root.to_path_buf(), 0usize)];
            'walk: while let Some((dir, depth)) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                if wall_start.elapsed() >= budget.max_duration {
                    budget_hit = true;
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::BudgetExhausted,
                    );
                    break;
                }
                if dir != root {
                    match fs.probe_dir(&dir) {
                        Ok(EntryKind::Directory) => {}
                        Ok(EntryKind::UnsafeDirectory) => {
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::UnsafeRedirectOrPlaceholder,
                            );
                            dedup.mark_unreliable();
                            continue;
                        }
                        Ok(EntryKind::SkipRedirect) => {
                            skips_redirect = skips_redirect.saturating_add(1);
                            continue;
                        }
                        Ok(_) | Err(RootProbeError::InvalidOrSkipped) => {
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::UnsafeRedirectOrPlaceholder,
                            );
                            dedup.mark_unreliable();
                            continue;
                        }
                        Err(RootProbeError::UnreadableDir) => {
                            unreadable_dirs = unreadable_dirs.saturating_add(1);
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::UnreadableEntries,
                            );
                            continue;
                        }
                    }
                }
                let iter = match fs.list_dir(&dir) {
                    Ok(it) => it,
                    Err(DirReadError::Failed) => {
                        unreadable_dirs = unreadable_dirs.saturating_add(1);
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::UnreadableEntries,
                        );
                        continue;
                    }
                };
                for entry_res in iter {
                    entries_examined = entries_examined.saturating_add(1);
                    if entries_examined % check_every == 0 {
                        if cancel.is_cancelled() {
                            return Err(CoreError::Cancelled);
                        }
                        if wall_start.elapsed() >= budget.max_duration {
                            budget_hit = true;
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::BudgetExhausted,
                            );
                            break 'walk;
                        }
                        let mut adapter = |p: crate::activity::ActivityProgress| {
                            on_progress(SnapshotProgress {
                                entries_examined: p.entries_examined,
                                elapsed_ms: p.elapsed_ms,
                            });
                        };
                        throttle.maybe_emit(entries_examined, &mut adapter);
                    }
                    if entries_examined > budget.max_entries {
                        budget_hit = true;
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::BudgetExhausted,
                        );
                        break 'walk;
                    }
                    let entry = match entry_res {
                        Ok(item) => item,
                        Err(DirReadError::Failed) => {
                            unreadable_dirs = unreadable_dirs.saturating_add(1);
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::UnreadableEntries,
                            );
                            continue;
                        }
                    };
                    match classify_entry(&entry.info) {
                        EntryKind::Directory => {
                            if depth >= MAX_SCAN_DEPTH {
                                depth_limit_hit = true;
                                set_fail(
                                    &mut reliable,
                                    &mut first_failure,
                                    SnapshotFailureReason::DepthLimit,
                                );
                            } else {
                                stack.push((entry.path, depth + 1));
                            }
                        }
                        EntryKind::UnsafeDirectory => {
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::UnsafeRedirectOrPlaceholder,
                            );
                            dedup.mark_unreliable();
                        }
                        EntryKind::CloudOnlyFile => {
                            cloud_only_files = cloud_only_files.saturating_add(1);
                        }
                        EntryKind::SkipRedirect => {
                            skips_redirect = skips_redirect.saturating_add(1);
                        }
                        EntryKind::SkipOther => {
                            skips_other = skips_other.saturating_add(1);
                        }
                        EntryKind::LocalFile => match fs.probe_local_file(&entry.path) {
                            Ok(LocalFileProbe::Redirect) => {
                                skips_redirect = skips_redirect.saturating_add(1);
                            }
                            Ok(LocalFileProbe::CloudOnly) => {
                                cloud_only_files = cloud_only_files.saturating_add(1);
                            }
                            Ok(LocalFileProbe::Measured {
                                allocation_bytes,
                                number_of_links,
                                file_id,
                            }) => {
                                if number_of_links == 0 {
                                    unreadable_files = unreadable_files.saturating_add(1);
                                    set_fail(
                                        &mut reliable,
                                        &mut first_failure,
                                        SnapshotFailureReason::UnreadableEntries,
                                    );
                                    dedup.mark_unreliable();
                                    continue;
                                }
                                if number_of_links == 1 {
                                    file_count = file_count.saturating_add(1);
                                    if let Some(sum) = bytes.checked_add(allocation_bytes) {
                                        bytes = sum;
                                    } else {
                                        set_fail(
                                            &mut reliable,
                                            &mut first_failure,
                                            SnapshotFailureReason::Overflow,
                                        );
                                        dedup.mark_unreliable();
                                    }
                                    if !dedup.record_single_link(allocation_bytes) {
                                        set_fail(
                                            &mut reliable,
                                            &mut first_failure,
                                            SnapshotFailureReason::Overflow,
                                        );
                                    }
                                } else if let Some(id) = file_id {
                                    match dedup.record_multi_link(
                                        id,
                                        allocation_bytes,
                                        &mut folder_seen,
                                    ) {
                                        Ok(true) => {
                                            file_count = file_count.saturating_add(1);
                                            if let Some(sum) = bytes.checked_add(allocation_bytes) {
                                                bytes = sum;
                                            } else {
                                                set_fail(
                                                    &mut reliable,
                                                    &mut first_failure,
                                                    SnapshotFailureReason::Overflow,
                                                );
                                                dedup.mark_unreliable();
                                            }
                                        }
                                        Ok(false) => {}
                                        Err(DedupError::Inconsistent) => {
                                            set_fail(
                                                &mut reliable,
                                                &mut first_failure,
                                                SnapshotFailureReason::InconsistentHardLink,
                                            );
                                        }
                                        Err(DedupError::BudgetExceeded) => {
                                            set_fail(
                                                &mut reliable,
                                                &mut first_failure,
                                                SnapshotFailureReason::IdentityLimit,
                                            );
                                        }
                                        Err(DedupError::Overflow) => {
                                            set_fail(
                                                &mut reliable,
                                                &mut first_failure,
                                                SnapshotFailureReason::Overflow,
                                            );
                                        }
                                    }
                                } else {
                                    unreadable_files = unreadable_files.saturating_add(1);
                                    set_fail(
                                        &mut reliable,
                                        &mut first_failure,
                                        SnapshotFailureReason::UnreadableEntries,
                                    );
                                    dedup.mark_unreliable();
                                }
                            }
                            Err(FileProbeError::Failed) => {
                                unreadable_files = unreadable_files.saturating_add(1);
                                set_fail(
                                    &mut reliable,
                                    &mut first_failure,
                                    SnapshotFailureReason::UnreadableEntries,
                                );
                                dedup.mark_unreliable();
                            }
                        },
                    }
                }
            }
        }
        Ok(EntryKind::UnsafeDirectory) | Ok(_) | Err(RootProbeError::InvalidOrSkipped) => {
            set_fail(
                &mut reliable,
                &mut first_failure,
                SnapshotFailureReason::RootMissingOrChanged,
            );
            dedup.mark_unreliable();
        }
        Err(RootProbeError::UnreadableDir) => {
            unreadable_dirs = 1;
            set_fail(
                &mut reliable,
                &mut first_failure,
                SnapshotFailureReason::RootMissingOrChanged,
            );
            dedup.mark_unreliable();
        }
    }

    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let finished_ms = clock_ms().max(started_ms);
    let complete = reliable
        && unreadable_dirs == 0
        && unreadable_files == 0
        && !depth_limit_hit
        && !budget_hit
        && dedup.union_bytes().is_some();

    on_progress(SnapshotProgress {
        entries_examined,
        elapsed_ms: throttle.elapsed_ms(),
    });

    Ok(SnapshotMeasurement {
        started_ms,
        finished_ms,
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        policy_version: SNAPSHOT_POLICY_VERSION,
        allocation_metric: SNAPSHOT_ALLOCATION_METRIC,
        complete,
        allocated_bytes: if complete { Some(bytes) } else { None },
        file_count,
        entries_examined,
        unreadable_dirs,
        unreadable_files,
        cloud_only_files,
        skips_redirect,
        skips_other,
        skips_mount: 0,
        depth_limit_hit,
        budget_hit,
        failure_reason: if complete { None } else { first_failure },
        volume_space: None,
        root_verified_after: true,
    })
}

/// Helper used by platform wrappers for consistent cancel check frequency.
pub const fn default_snapshot_cancel_interval() -> u64 {
    SCAN_CANCEL_CHECK_INTERVAL
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::folder::{AttrSource, DirEntryMeta, EntryInfo, FILE_ATTRIBUTE_DIRECTORY};
    use crate::record::CancelToken;

    struct FakeFs {
        dirs: HashMap<PathBuf, Vec<Result<DirEntryMeta, DirReadError>>>,
        files: HashMap<PathBuf, Result<LocalFileProbe, FileProbeError>>,
        unreadable_roots: Vec<PathBuf>,
    }

    impl FakeFs {
        fn new() -> Self {
            Self {
                dirs: HashMap::new(),
                files: HashMap::new(),
                unreadable_roots: Vec::new(),
            }
        }

        fn dir_entry(path: &str) -> Result<DirEntryMeta, DirReadError> {
            Ok(DirEntryMeta {
                path: PathBuf::from(path),
                info: EntryInfo {
                    attrs: FILE_ATTRIBUTE_DIRECTORY,
                    attr_source: AttrSource::DirectoryEntry,
                    reparse_tag: None,
                    is_dir: true,
                    is_file: false,
                    is_symlink: false,
                },
            })
        }

        fn file_entry(path: &str) -> Result<DirEntryMeta, DirReadError> {
            Ok(DirEntryMeta {
                path: PathBuf::from(path),
                info: EntryInfo {
                    attrs: 0,
                    attr_source: AttrSource::DirectoryEntry,
                    reparse_tag: None,
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                },
            })
        }
    }

    impl FolderFs for FakeFs {
        fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError> {
            if self.unreadable_roots.iter().any(|p| p == root) {
                return Err(RootProbeError::UnreadableDir);
            }
            if self.dirs.contains_key(root) {
                Ok(EntryKind::Directory)
            } else {
                Err(RootProbeError::InvalidOrSkipped)
            }
        }

        fn list_dir(
            &mut self,
            dir: &Path,
        ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>
        {
            self.dirs
                .get(dir)
                .cloned()
                .map(|items| Box::new(items.into_iter()) as _)
                .ok_or(DirReadError::Failed)
        }

        fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError> {
            self.files
                .get(path)
                .copied()
                .unwrap_or(Err(FileProbeError::Failed))
        }
    }

    #[test]
    fn h02_includes_all_old_and_recent_files_in_complete_baseline() {
        let mut fs = FakeFs::new();
        fs.dirs.insert(
            PathBuf::from("/scope"),
            vec![
                FakeFs::file_entry("/scope/old-archive.bin"),
                FakeFs::file_entry("/scope/new-download.bin"),
            ],
        );
        fs.files.insert(
            PathBuf::from("/scope/old-archive.bin"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 80_000_000_000,
                number_of_links: 1,
                file_id: None,
            }),
        );
        fs.files.insert(
            PathBuf::from("/scope/new-download.bin"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 2_000_000_000,
                number_of_links: 1,
                file_id: None,
            }),
        );

        let mut progress_calls = 0usize;
        let m = scan_snapshot_with_fs(
            &mut fs,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 1_700_000_000_000,
            &mut |_| progress_calls += 1,
        )
        .unwrap();
        assert!(m.complete);
        assert_eq!(m.allocated_bytes, Some(82_000_000_000));
        assert_eq!(m.file_count, 2);
        assert_eq!(m.failure_reason, None);
        assert!(progress_calls >= 1);
    }

    #[test]
    fn h06_hard_links_and_same_scope_relocation_yield_identical_total() {
        let shared = FileIdentity::new(7, 42);
        let mut fs_before = FakeFs::new();
        fs_before.dirs.insert(
            PathBuf::from("/scope"),
            vec![FakeFs::dir_entry("/scope/a"), FakeFs::dir_entry("/scope/b")],
        );
        fs_before.dirs.insert(
            PathBuf::from("/scope/a"),
            vec![FakeFs::file_entry("/scope/a/shared.bin")],
        );
        fs_before.dirs.insert(
            PathBuf::from("/scope/b"),
            vec![FakeFs::file_entry("/scope/b/shared-link.bin")],
        );
        let meta = Ok(LocalFileProbe::Measured {
            allocation_bytes: 4_096_000,
            number_of_links: 2,
            file_id: Some(shared),
        });
        fs_before
            .files
            .insert(PathBuf::from("/scope/a/shared.bin"), meta);
        fs_before
            .files
            .insert(PathBuf::from("/scope/b/shared-link.bin"), meta);

        let m1 = scan_snapshot_with_fs(
            &mut fs_before,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 1000,
            &mut |_| {},
        )
        .unwrap();
        assert!(m1.complete);
        assert_eq!(m1.allocated_bytes, Some(4_096_000));
        assert_eq!(m1.file_count, 1);

        // Relocate link from b/shared-link.bin to c/moved.bin -> union total unchanged (delta = 0).
        let mut fs_after = FakeFs::new();
        fs_after.dirs.insert(
            PathBuf::from("/scope"),
            vec![FakeFs::dir_entry("/scope/a"), FakeFs::dir_entry("/scope/c")],
        );
        fs_after.dirs.insert(
            PathBuf::from("/scope/a"),
            vec![FakeFs::file_entry("/scope/a/shared.bin")],
        );
        fs_after.dirs.insert(
            PathBuf::from("/scope/c"),
            vec![FakeFs::file_entry("/scope/c/moved.bin")],
        );
        fs_after
            .files
            .insert(PathBuf::from("/scope/a/shared.bin"), meta);
        fs_after
            .files
            .insert(PathBuf::from("/scope/c/moved.bin"), meta);

        let m2 = scan_snapshot_with_fs(
            &mut fs_after,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 2000,
            &mut |_| {},
        )
        .unwrap();
        assert!(m2.complete);
        assert_eq!(m2.allocated_bytes, m1.allocated_bytes);
        assert_eq!(m2.file_count, 1);
    }

    #[test]
    fn unreadable_budget_inconsistent_and_cancel_fail_closed() {
        // Unreadable child directory marks snapshot partial with None bytes.
        let mut fs = FakeFs::new();
        fs.dirs.insert(
            PathBuf::from("/scope"),
            vec![
                FakeFs::file_entry("/scope/ok.bin"),
                FakeFs::dir_entry("/scope/locked"),
            ],
        );
        fs.unreadable_roots.push(PathBuf::from("/scope/locked"));
        fs.files.insert(
            PathBuf::from("/scope/ok.bin"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 1024,
                number_of_links: 1,
                file_id: None,
            }),
        );
        let partial = scan_snapshot_with_fs(
            &mut fs,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 10,
            &mut |_| {},
        )
        .unwrap();
        assert!(!partial.complete);
        assert_eq!(partial.allocated_bytes, None);
        assert_eq!(partial.unreadable_dirs, 1);
        assert_eq!(
            partial.failure_reason,
            Some(SnapshotFailureReason::UnreadableEntries)
        );

        // Pre-cancelled token returns Err(Cancelled).
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            scan_snapshot_with_fs(
                &mut fs,
                Path::new("/scope"),
                ScanBudget::default(),
                100,
                &cancel,
                &|| 10,
                &mut |_| {},
            ),
            Err(CoreError::Cancelled)
        );
    }

    #[test]
    fn inconsistent_hard_link_and_overflow_mark_snapshot_incomplete() {
        let id = FileIdentity::new(1, 9);
        let mut fs = FakeFs::new();
        fs.dirs.insert(
            PathBuf::from("/scope"),
            vec![
                FakeFs::file_entry("/scope/l1"),
                FakeFs::file_entry("/scope/l2"),
            ],
        );
        fs.files.insert(
            PathBuf::from("/scope/l1"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 4096,
                number_of_links: 2,
                file_id: Some(id),
            }),
        );
        fs.files.insert(
            PathBuf::from("/scope/l2"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 8192,
                number_of_links: 2,
                file_id: Some(id),
            }),
        );
        let m = scan_snapshot_with_fs(
            &mut fs,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 10,
            &mut |_| {},
        )
        .unwrap();
        assert!(!m.complete);
        assert_eq!(m.allocated_bytes, None);
        assert_eq!(
            m.failure_reason,
            Some(SnapshotFailureReason::InconsistentHardLink)
        );

        let mut fs_ov = FakeFs::new();
        fs_ov.dirs.insert(
            PathBuf::from("/scope"),
            vec![
                FakeFs::file_entry("/scope/a"),
                FakeFs::file_entry("/scope/b"),
            ],
        );
        fs_ov.files.insert(
            PathBuf::from("/scope/a"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: u64::MAX,
                number_of_links: 1,
                file_id: None,
            }),
        );
        fs_ov.files.insert(
            PathBuf::from("/scope/b"),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 1,
                number_of_links: 1,
                file_id: None,
            }),
        );
        let ov = scan_snapshot_with_fs(
            &mut fs_ov,
            Path::new("/scope"),
            ScanBudget::default(),
            100,
            &CancelToken::new(),
            &|| 10,
            &mut |_| {},
        )
        .unwrap();
        assert!(!ov.complete);
        assert_eq!(ov.allocated_bytes, None);
        assert_eq!(ov.failure_reason, Some(SnapshotFailureReason::Overflow));
    }
}
