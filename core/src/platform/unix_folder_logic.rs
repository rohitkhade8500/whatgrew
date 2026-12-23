use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::activity::{
    classify_storage_category, normalize_relative_path, ActivityAggregator, ActivityBudget,
    ActivityEntryKind, ActivityObservation, ActivityProgress, ActivityResult, ActivityRootInfo,
    ActivityStopReason, ActivityWindow, KnownAppAnchors, ProgressThrottle, RevealCandidate,
};
use crate::error::CoreError;
use crate::folder::{BatchDedupState, DedupError, FileIdentity, ScanBatchOutcome, ScanBudget};
use crate::model::{FolderObservation, VolumeId, MAX_ELAPSED_MS};
use crate::record::Cancellation;

/// Apple `<sys/stat.h>` `SF_DATALESS` flag indicating an unmaterialized cloud placeholder.
pub(super) const SF_DATALESS: u32 = 0x4000_0000;

/// Platform mount-identity verification policy for Unix entry classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnixPlatformPolicy {
    /// Linux requires verified `mount_id` on entries to distinguish same-device bind mounts.
    Linux,
    /// macOS verifies `(st_dev, fsid)` on roots and `st_dev` + `SF_DATALESS` on entries.
    MacOs,
}

/// Portable subset of POSIX `st_mode` file types (`S_IFMT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnixFileType {
    Directory,
    Regular,
    Symlink,
    Other,
}

/// Snapshot of POSIX `stat`/`statx` fields fed into the pure Unix entry classifier.
///
/// `nlink` and `blocks` are `Option` so absent `statx` fields can never silently become `0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UnixStatSnapshot {
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) file_type: UnixFileType,
    pub(super) nlink: Option<u64>,
    pub(super) blocks: Option<i64>,
    pub(super) mount_id: Option<u64>,
    pub(super) bsd_flags: u32,
    pub(super) birth_ms: Option<i64>,
    pub(super) modified_ms: Option<i64>,
}

/// Classification outcome for a Unix filesystem entry before opening any descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnixEntryKind {
    Directory,
    UnsafeDirectory,
    LocalFile,
    CloudOnlyFile,
    /// Confirmed different mount (`dev != root_dev` or different known `mount_id`).
    SkipCrossMount,
    /// Missing/ambiguous mount identity on Linux (fail closed; mark observation incomplete).
    UnverifiedMount,
    SkipRedirect,
    SkipOther,
}

/// Computes Unix allocated bytes (`st_blocks * 512`), rejecting negative values and overflow.
pub(super) fn unix_allocated_bytes(blocks: i64) -> Option<u64> {
    let unsigned = u64::try_from(blocks).ok()?;
    unsigned.checked_mul(512)
}

/// Builds an in-memory `(device, inode)` identity for per-batch hard-link deduplication.
pub(super) const fn unix_file_identity(dev: u64, ino: u64) -> FileIdentity {
    FileIdentity::new(dev, ino as u128)
}

/// Classifies a Unix entry without opening files, following symlinks, crossing mounts,
/// descending through unverified Linux mounts, or materializing macOS `SF_DATALESS` items.
pub(super) fn classify_unix_entry(
    stat: &UnixStatSnapshot,
    root_dev: u64,
    root_mount_id: Option<u64>,
    policy: UnixPlatformPolicy,
) -> UnixEntryKind {
    if stat.file_type == UnixFileType::Symlink {
        return UnixEntryKind::SkipRedirect;
    }
    if stat.dev != root_dev {
        return UnixEntryKind::SkipCrossMount;
    }
    if policy == UnixPlatformPolicy::Linux {
        match (root_mount_id, stat.mount_id) {
            (Some(expected_mnt), Some(actual_mnt)) => {
                if actual_mnt != expected_mnt {
                    return UnixEntryKind::SkipCrossMount;
                }
            }
            _ => return UnixEntryKind::UnverifiedMount,
        }
    }

    let is_dataless = policy == UnixPlatformPolicy::MacOs && (stat.bsd_flags & SF_DATALESS) != 0;
    match stat.file_type {
        UnixFileType::Directory => {
            if is_dataless {
                UnixEntryKind::UnsafeDirectory
            } else {
                UnixEntryKind::Directory
            }
        }
        UnixFileType::Regular => {
            if is_dataless {
                UnixEntryKind::CloudOnlyFile
            } else {
                UnixEntryKind::LocalFile
            }
        }
        UnixFileType::Symlink => UnixEntryKind::SkipRedirect,
        UnixFileType::Other => UnixEntryKind::SkipOther,
    }
}

/// Verified root metadata returned when opening a watched folder root safely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnixRootInfo {
    pub(super) volume_id: VolumeId,
    pub(super) stat: UnixStatSnapshot,
}

/// Outcome of opening a watched root or nested directory relative to the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnixOpenError {
    /// Directory open failed (counts as `unreadable_dirs`).
    UnreadableDir,
    /// Unsafe cloud/dataless directory, substituted mount, symlink ancestor, or non-dir
    /// (`unreadable_dirs` stays 0, observation is incomplete).
    UnsafeOrSubstituted,
    /// Confirmed nested mount encountered while reopening a queued child directory.
    CrossMount,
    /// Target recording volume disappeared or changed; caller must stop without splicing.
    TargetLost,
}

/// Entry yielded while streaming a single open Unix directory descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnixDirEntry {
    pub(super) name: PathBuf,
    pub(super) stat: Option<UnixStatSnapshot>,
}

/// Portable descriptor-lifecycle abstraction for Unix batch scanning.
///
/// The scanner holds at most one active `DirHandle` per directory iteration and closes it
/// before descending into queued child relative paths, keeping open FDs strictly bounded
/// regardless of tree width or depth.
pub(super) trait UnixScannerOps {
    type DirHandle;

    fn policy(&self) -> UnixPlatformPolicy;
    fn verify_target_mount(&mut self) -> Result<(), UnixOpenError>;
    fn open_verified_root(
        &mut self,
        root: &Path,
    ) -> Result<(Self::DirHandle, UnixRootInfo), UnixOpenError>;
    fn open_verified_subdir(
        &mut self,
        root: &Path,
        rel_path: &Path,
        expected_root: &UnixRootInfo,
    ) -> Result<Self::DirHandle, UnixOpenError>;
    fn next_entry(&mut self, dir: &mut Self::DirHandle) -> Result<Option<UnixDirEntry>, ()>;
    fn close_dir(&mut self, dir: Self::DirHandle);
    fn verify_root_unchanged(
        &mut self,
        root: &Path,
        expected_root: &UnixRootInfo,
    ) -> Result<(), UnixOpenError>;
}

/// Scans a batch of watched Unix folder roots with bounded open directory descriptors,
/// strict root volume verification, and conservative handling of missing `statx` fields
/// or unverified Linux mount IDs.
pub(super) fn scan_unix_batch_with_ops<O: UnixScannerOps>(
    ops: &mut O,
    paths: &[PathBuf],
    budget: ScanBudget,
    max_identities: usize,
    max_depth: usize,
    cancel: &dyn Cancellation,
    clock_ms: &dyn Fn() -> u64,
) -> Result<ScanBatchOutcome, CoreError> {
    let policy = ops.policy();
    let check_every = budget.cancel_check_interval.max(1);
    let mut dedup = BatchDedupState::new(max_identities);
    let mut observations = Vec::with_capacity(paths.len());
    let mut folder_seen: HashSet<FileIdentity> = HashSet::new();

    for root in paths {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let started_ms = clock_ms().min(MAX_ELAPSED_MS);
        let wall_start = Instant::now();
        folder_seen.clear();

        let mut bytes: u64 = 0;
        let mut files: u64 = 0;
        let mut unreadable_dirs: u64 = 0;
        let mut cloud_only_files: u64 = 0;
        let mut entries_seen: u64 = 0;
        let mut folder_reliable = true;

        if ops.verify_target_mount().is_err() {
            return Err(if cancel.is_cancelled() {
                CoreError::Cancelled
            } else {
                CoreError::VolumeChanged
            });
        }
        match ops.open_verified_root(root) {
            Err(UnixOpenError::TargetLost) => {
                return Err(if cancel.is_cancelled() {
                    CoreError::Cancelled
                } else {
                    CoreError::VolumeChanged
                });
            }
            Err(UnixOpenError::UnsafeOrSubstituted | UnixOpenError::CrossMount) => {
                folder_reliable = false;
                dedup.mark_unreliable();
            }
            Err(UnixOpenError::UnreadableDir) => {
                unreadable_dirs = 1;
                folder_reliable = false;
                dedup.mark_unreliable();
            }
            Ok((initial_dir, root_info)) => {
                let root_dev = root_info.stat.dev;
                let root_mount_id = root_info.stat.mount_id;
                let mut initial_opt = Some(initial_dir);
                let root_invalid = (policy == UnixPlatformPolicy::Linux && root_mount_id.is_none())
                    || (policy == UnixPlatformPolicy::MacOs
                        && (root_info.stat.bsd_flags & SF_DATALESS) != 0);
                let mut root_bad = false;
                if root_invalid {
                    if let Some(d) = initial_opt.take() {
                        ops.close_dir(d);
                    }
                    folder_reliable = false;
                    dedup.mark_unreliable();
                    root_bad = true;
                }

                if !root_bad {
                    // Pending stack stores relative paths only — never open sibling FDs.
                    let mut stack: Vec<(PathBuf, usize)> = vec![(PathBuf::new(), 0)];

                    'walk: while let Some((rel_dir, depth)) = stack.pop() {
                        if cancel.is_cancelled() {
                            if let Some(d) = initial_opt.take() {
                                ops.close_dir(d);
                            }
                            return Err(CoreError::Cancelled);
                        }
                        if wall_start.elapsed() >= budget.max_duration {
                            if let Some(d) = initial_opt.take() {
                                ops.close_dir(d);
                            }
                            folder_reliable = false;
                            break;
                        }

                        let mut dir_handle = if rel_dir.as_os_str().is_empty() {
                            match initial_opt.take() {
                                Some(d) => d,
                                None => {
                                    folder_reliable = false;
                                    dedup.mark_unreliable();
                                    continue;
                                }
                            }
                        } else {
                            match ops.open_verified_subdir(root, &rel_dir, &root_info) {
                                Ok(d) => d,
                                Err(UnixOpenError::TargetLost) => {
                                    if let Some(d) = initial_opt.take() {
                                        ops.close_dir(d);
                                    }
                                    return Err(if cancel.is_cancelled() {
                                        CoreError::Cancelled
                                    } else {
                                        CoreError::VolumeChanged
                                    });
                                }
                                Err(UnixOpenError::CrossMount) => continue,
                                Err(UnixOpenError::UnsafeOrSubstituted) => {
                                    folder_reliable = false;
                                    dedup.mark_unreliable();
                                    continue;
                                }
                                Err(UnixOpenError::UnreadableDir) => {
                                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                                    folder_reliable = false;
                                    continue;
                                }
                            }
                        };

                        let mut child_dirs: Vec<(PathBuf, usize)> = Vec::new();
                        let mut cancelled = false;
                        let mut timed_out = false;
                        let mut hit_entry_limit = false;

                        loop {
                            let entry = match ops.next_entry(&mut dir_handle) {
                                Ok(Some(e)) => e,
                                Ok(None) => break,
                                Err(()) => {
                                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                                    folder_reliable = false;
                                    break;
                                }
                            };
                            entries_seen = entries_seen.saturating_add(1);
                            if entries_seen % check_every == 0 {
                                if cancel.is_cancelled() {
                                    cancelled = true;
                                    break;
                                }
                                if wall_start.elapsed() >= budget.max_duration {
                                    timed_out = true;
                                    break;
                                }
                            }
                            if entries_seen > budget.max_entries {
                                hit_entry_limit = true;
                                break;
                            }
                            let Some(snap) = entry.stat else {
                                folder_reliable = false;
                                dedup.mark_unreliable();
                                continue;
                            };
                            match classify_unix_entry(&snap, root_dev, root_mount_id, policy) {
                                UnixEntryKind::Directory => {
                                    if depth >= max_depth {
                                        folder_reliable = false;
                                    } else {
                                        let child_rel = if rel_dir.as_os_str().is_empty() {
                                            entry.name
                                        } else {
                                            rel_dir.join(entry.name)
                                        };
                                        child_dirs.push((child_rel, depth + 1));
                                    }
                                }
                                UnixEntryKind::UnsafeDirectory | UnixEntryKind::UnverifiedMount => {
                                    folder_reliable = false;
                                    dedup.mark_unreliable();
                                }
                                UnixEntryKind::CloudOnlyFile => {
                                    cloud_only_files = cloud_only_files.saturating_add(1);
                                }
                                UnixEntryKind::SkipCrossMount
                                | UnixEntryKind::SkipRedirect
                                | UnixEntryKind::SkipOther => {}
                                UnixEntryKind::LocalFile => {
                                    // Missing STATX_BLOCKS or STATX_NLINK must never become 0.
                                    let Some(blocks) = snap.blocks else {
                                        folder_reliable = false;
                                        dedup.mark_unreliable();
                                        continue;
                                    };
                                    let Some(alloc) = unix_allocated_bytes(blocks) else {
                                        folder_reliable = false;
                                        dedup.mark_unreliable();
                                        continue;
                                    };
                                    let Some(nlink) = snap.nlink.filter(|&n| n > 0) else {
                                        folder_reliable = false;
                                        dedup.mark_unreliable();
                                        continue;
                                    };
                                    if nlink == 1 {
                                        files = files.saturating_add(1);
                                        if let Some(sum) = bytes.checked_add(alloc) {
                                            bytes = sum;
                                        } else {
                                            folder_reliable = false;
                                            dedup.mark_unreliable();
                                        }
                                        if !dedup.record_single_link(alloc) {
                                            folder_reliable = false;
                                        }
                                    } else {
                                        let id = unix_file_identity(snap.dev, snap.ino);
                                        match dedup.record_multi_link(id, alloc, &mut folder_seen) {
                                            Ok(true) => {
                                                files = files.saturating_add(1);
                                                if let Some(sum) = bytes.checked_add(alloc) {
                                                    bytes = sum;
                                                } else {
                                                    folder_reliable = false;
                                                    dedup.mark_unreliable();
                                                }
                                            }
                                            Ok(false) => {}
                                            Err(
                                                DedupError::Inconsistent
                                                | DedupError::BudgetExceeded
                                                | DedupError::Overflow,
                                            ) => {
                                                folder_reliable = false;
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Always close the active directory descriptor before descending.
                        ops.close_dir(dir_handle);

                        if cancelled {
                            return Err(CoreError::Cancelled);
                        }
                        if timed_out || hit_entry_limit {
                            folder_reliable = false;
                            break 'walk;
                        }
                        for item in child_dirs.into_iter().rev() {
                            stack.push(item);
                        }
                    }

                    if let Some(d) = initial_opt.take() {
                        ops.close_dir(d);
                    }

                    if ops.verify_target_mount().is_err() {
                        return Err(if cancel.is_cancelled() {
                            CoreError::Cancelled
                        } else {
                            CoreError::VolumeChanged
                        });
                    }
                    match ops.verify_root_unchanged(root, &root_info) {
                        Ok(()) => {}
                        Err(UnixOpenError::TargetLost) => {
                            return Err(if cancel.is_cancelled() {
                                CoreError::Cancelled
                            } else {
                                CoreError::VolumeChanged
                            });
                        }
                        Err(_) => {
                            folder_reliable = false;
                            dedup.mark_unreliable();
                        }
                    }
                }
            }
        }

        let complete = folder_reliable
            && unreadable_dirs == 0
            && files <= MAX_ELAPSED_MS
            && cloud_only_files <= MAX_ELAPSED_MS;
        if !complete {
            dedup.mark_unreliable();
        }
        let finished_ms = clock_ms().min(MAX_ELAPSED_MS).max(started_ms);
        observations.push(FolderObservation {
            started_ms,
            finished_ms,
            bytes: if complete { Some(bytes) } else { None },
            files: files.min(MAX_ELAPSED_MS),
            unreadable_dirs: unreadable_dirs.min(MAX_ELAPSED_MS),
            cloud_only_files: cloud_only_files.min(MAX_ELAPSED_MS),
            complete,
        });
    }

    let all_complete = observations.iter().all(|obs| obs.complete);
    let union_bytes = if all_complete {
        dedup.union_bytes()
    } else {
        None
    };
    Ok(ScanBatchOutcome {
        observations,
        union_bytes,
    })
}

/// Runs a guarded, bounded-FD recent-activity investigation through `UnixScannerOps`.
///
/// Never opens regular files, never follows symlinks, never crosses mounts (including
/// same-device Linux bind mounts via `mount_id`), and never hydrates macOS `SF_DATALESS` items.
#[allow(clippy::too_many_arguments)]
pub(super) fn investigate_unix_with_ops<O: UnixScannerOps>(
    ops: &mut O,
    root: &ActivityRootInfo,
    window: ActivityWindow,
    limit: usize,
    budget: ActivityBudget,
    anchors: &KnownAppAnchors,
    scan_id: u64,
    cancel: &dyn Cancellation,
    on_progress: &mut dyn FnMut(ActivityProgress),
) -> Result<ActivityResult, CoreError> {
    let policy = ops.policy();
    let check_every = budget.cancel_check_interval.max(1);
    let mut agg = ActivityAggregator::new(window, limit, budget.max_identities);
    let mut throttle = ProgressThrottle::new(std::time::Duration::from_millis(250));
    let wall_start = Instant::now();
    let mut entries_seen: u64 = 0;

    if cancel.is_cancelled() {
        return Ok(agg.finalize(Some(ActivityStopReason::Cancel), scan_id));
    }
    if ops.verify_target_mount().is_err() {
        return Err(if cancel.is_cancelled() {
            CoreError::Cancelled
        } else {
            CoreError::VolumeChanged
        });
    }
    let (initial_dir, root_info) = match ops.open_verified_root(&root.path) {
        Ok(res) => res,
        Err(UnixOpenError::TargetLost) => return Err(CoreError::VolumeChanged),
        Err(_) => return Err(CoreError::FolderUnreadable),
    };
    let root_dev = root_info.stat.dev;
    let root_mount_id = root_info.stat.mount_id;
    let root_identity = unix_file_identity(root_info.stat.dev, root_info.stat.ino);
    if root_info.volume_id != root.volume_id
        || root_identity != root.root_identity
        || (policy == UnixPlatformPolicy::Linux && root_mount_id.is_none())
        || (policy == UnixPlatformPolicy::MacOs && (root_info.stat.bsd_flags & SF_DATALESS) != 0)
    {
        ops.close_dir(initial_dir);
        return Err(CoreError::VolumeChanged);
    }

    let mut initial_opt = Some(initial_dir);
    let mut stack: Vec<(PathBuf, Vec<FileIdentity>, usize)> = vec![(PathBuf::new(), Vec::new(), 0)];
    let mut stopped: Option<ActivityStopReason> = None;

    'walk: while let Some((rel_dir, parent_chain, depth)) = stack.pop() {
        if cancel.is_cancelled() {
            stopped = Some(ActivityStopReason::Cancel);
            break;
        }
        if wall_start.elapsed() >= budget.max_duration {
            stopped = Some(ActivityStopReason::Budget);
            break;
        }

        let mut dir_handle = if rel_dir.as_os_str().is_empty() {
            match initial_opt.take() {
                Some(d) => d,
                None => {
                    agg.record_unreadable_dir();
                    continue;
                }
            }
        } else {
            match ops.open_verified_subdir(&root.path, &rel_dir, &root_info) {
                Ok(d) => d,
                Err(UnixOpenError::TargetLost) => {
                    if let Some(d) = initial_opt.take() {
                        ops.close_dir(d);
                    }
                    return Err(CoreError::VolumeChanged);
                }
                Err(UnixOpenError::CrossMount) => {
                    agg.record_skip(ActivityEntryKind::Mount);
                    continue;
                }
                Err(UnixOpenError::UnsafeOrSubstituted) => {
                    agg.record_skip(ActivityEntryKind::Placeholder);
                    continue;
                }
                Err(UnixOpenError::UnreadableDir) => {
                    agg.record_unreadable_dir();
                    continue;
                }
            }
        };

        let mut child_dirs: Vec<(PathBuf, Vec<FileIdentity>, usize)> = Vec::new();
        loop {
            let entry = match ops.next_entry(&mut dir_handle) {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(()) => {
                    agg.record_unreadable_dir();
                    break;
                }
            };
            entries_seen = entries_seen.saturating_add(1);
            if entries_seen % check_every == 0 {
                if cancel.is_cancelled() {
                    stopped = Some(ActivityStopReason::Cancel);
                    break;
                }
                if wall_start.elapsed() >= budget.max_duration {
                    stopped = Some(ActivityStopReason::Budget);
                    break;
                }
                throttle.maybe_emit(entries_seen, on_progress);
            }
            if entries_seen > budget.max_entries {
                stopped = Some(ActivityStopReason::Budget);
                break;
            }
            let Some(snap) = entry.stat else {
                agg.record_skip(ActivityEntryKind::Unreadable);
                continue;
            };
            match classify_unix_entry(&snap, root_dev, root_mount_id, policy) {
                UnixEntryKind::Directory => {
                    if depth >= budget.max_depth {
                        agg.record_depth_limit();
                    } else {
                        let child_rel = if rel_dir.as_os_str().is_empty() {
                            entry.name
                        } else {
                            rel_dir.join(entry.name)
                        };
                        let mut next_chain = parent_chain.clone();
                        next_chain.push(unix_file_identity(snap.dev, snap.ino));
                        child_dirs.push((child_rel, next_chain, depth + 1));
                    }
                }
                UnixEntryKind::UnsafeDirectory | UnixEntryKind::CloudOnlyFile => {
                    agg.record_skip(ActivityEntryKind::Placeholder);
                }
                UnixEntryKind::UnverifiedMount => {
                    agg.record_skip(ActivityEntryKind::Unreadable);
                }
                UnixEntryKind::SkipCrossMount => {
                    agg.record_skip(ActivityEntryKind::Mount);
                }
                UnixEntryKind::SkipRedirect => {
                    agg.record_skip(ActivityEntryKind::Symlink);
                }
                UnixEntryKind::SkipOther => {
                    agg.record_skip(ActivityEntryKind::Special);
                }
                UnixEntryKind::LocalFile => {
                    let Some(blocks) = snap.blocks else {
                        agg.record_skip(ActivityEntryKind::Unreadable);
                        continue;
                    };
                    let Some(alloc) = unix_allocated_bytes(blocks) else {
                        agg.record_skip(ActivityEntryKind::Unreadable);
                        continue;
                    };
                    let Some(nlink) = snap.nlink else {
                        agg.record_skip(ActivityEntryKind::Unreadable);
                        continue;
                    };
                    let fid = unix_file_identity(snap.dev, snap.ino);
                    let display_name = entry.name.to_string_lossy().into_owned();
                    let rel_parent_str = normalize_relative_path(&rel_dir);
                    let rel_path_str = if rel_parent_str.is_empty() {
                        display_name.clone()
                    } else {
                        format!("{rel_parent_str}/{display_name}")
                    };
                    let full_path = root.path.join(&rel_dir).join(&entry.name);
                    let category = classify_storage_category(&full_path, anchors, false);
                    let reveal = Some(RevealCandidate {
                        rel_parent: rel_dir.clone(),
                        parent_chain: parent_chain.clone(),
                        file_name: entry.name.into_os_string(),
                        file_identity: fid,
                    });
                    let dedup_id = if nlink > 1 { Some(fid) } else { None };
                    agg.record_observation(ActivityObservation {
                        id: rel_path_str.clone(),
                        display_name,
                        rel_parent: rel_parent_str,
                        sort_label: rel_path_str.to_ascii_lowercase(),
                        stable_key: rel_path_str,
                        kind: ActivityEntryKind::Regular,
                        allocated_bytes: alloc,
                        logical_bytes: None,
                        birth_ms: snap.birth_ms,
                        modified_ms: snap.modified_ms,
                        links: nlink,
                        identity: dedup_id,
                        category,
                        reveal,
                    });
                }
            }
        }

        ops.close_dir(dir_handle);
        if stopped.is_some() {
            break 'walk;
        }
        for item in child_dirs.into_iter().rev() {
            stack.push(item);
        }
    }

    if let Some(d) = initial_opt.take() {
        ops.close_dir(d);
    }
    if stopped.is_none()
        && (ops.verify_target_mount().is_err()
            || ops.verify_root_unchanged(&root.path, &root_info).is_err())
    {
        return Err(CoreError::VolumeChanged);
    }
    on_progress(ActivityProgress {
        entries_examined: entries_seen,
        elapsed_ms: throttle.elapsed_ms(),
    });
    Ok(agg.finalize(stopped, scan_id))
}

/// Captures a complete all-files `allocated_unique_v1` snapshot through `UnixScannerOps`.
///
/// Enforces bounded FDs, no symlink traversal, Linux `mount_id` checks, macOS `SF_DATALESS`
/// rejection, hard-link deduplication, and root revalidation before and after traversal.
#[allow(clippy::too_many_arguments)]
pub(super) fn scan_unix_snapshot_with_ops<O: UnixScannerOps>(
    ops: &mut O,
    root: &ActivityRootInfo,
    budget: ScanBudget,
    max_identities: usize,
    max_depth: usize,
    cancel: &dyn Cancellation,
    clock_ms: &dyn Fn() -> i64,
    on_progress: &mut dyn FnMut(crate::snapshot::SnapshotProgress),
) -> Result<crate::snapshot::SnapshotMeasurement, CoreError> {
    use crate::snapshot::{
        SnapshotFailureReason, SnapshotMeasurement, SnapshotProgress, SNAPSHOT_ALLOCATION_METRIC,
        SNAPSHOT_POLICY_VERSION, SNAPSHOT_SCHEMA_VERSION,
    };

    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let started_ms = clock_ms();
    let policy = ops.policy();
    let check_every = budget.cancel_check_interval.max(1);
    let wall_start = Instant::now();
    let mut throttle = ProgressThrottle::new(std::time::Duration::from_millis(250));
    let mut dedup = BatchDedupState::new(max_identities);
    let mut folder_seen: HashSet<FileIdentity> = HashSet::new();

    if ops.verify_target_mount().is_err() {
        return Err(if cancel.is_cancelled() {
            CoreError::Cancelled
        } else {
            CoreError::VolumeChanged
        });
    }
    let (initial_dir, root_info) = match ops.open_verified_root(&root.path) {
        Ok(res) => res,
        Err(UnixOpenError::TargetLost) => return Err(CoreError::VolumeChanged),
        Err(_) => return Err(CoreError::FolderUnreadable),
    };
    let root_dev = root_info.stat.dev;
    let root_mount_id = root_info.stat.mount_id;
    let root_identity = unix_file_identity(root_info.stat.dev, root_info.stat.ino);
    if root_info.volume_id != root.volume_id
        || root_identity != root.root_identity
        || (policy == UnixPlatformPolicy::Linux && root_mount_id.is_none())
        || (policy == UnixPlatformPolicy::MacOs && (root_info.stat.bsd_flags & SF_DATALESS) != 0)
    {
        ops.close_dir(initial_dir);
        return Err(CoreError::VolumeChanged);
    }

    let mut bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut entries_examined: u64 = 0;
    let mut unreadable_dirs: u64 = 0;
    let mut unreadable_files: u64 = 0;
    let mut cloud_only_files: u64 = 0;
    let mut skips_redirect: u64 = 0;
    let mut skips_mount: u64 = 0;
    let mut skips_other: u64 = 0;
    let mut depth_limit_hit = false;
    let mut budget_hit = false;
    let mut reliable = true;
    let mut first_failure: Option<SnapshotFailureReason> = None;
    let set_fail = |flag: &mut bool, slot: &mut Option<SnapshotFailureReason>, r| {
        *flag = false;
        if slot.is_none() {
            *slot = Some(r);
        }
    };

    let mut initial_opt = Some(initial_dir);
    let mut stack: Vec<(PathBuf, usize)> = vec![(PathBuf::new(), 0)];
    let mut cancelled = false;

    'walk: while let Some((rel_dir, depth)) = stack.pop() {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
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

        let mut dir_handle = if rel_dir.as_os_str().is_empty() {
            match initial_opt.take() {
                Some(d) => d,
                None => {
                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnreadableEntries,
                    );
                    continue;
                }
            }
        } else {
            match ops.open_verified_subdir(&root.path, &rel_dir, &root_info) {
                Ok(d) => d,
                Err(UnixOpenError::TargetLost) => {
                    if let Some(d) = initial_opt.take() {
                        ops.close_dir(d);
                    }
                    return Err(CoreError::VolumeChanged);
                }
                Err(UnixOpenError::CrossMount) => {
                    skips_mount = skips_mount.saturating_add(1);
                    continue;
                }
                Err(UnixOpenError::UnsafeOrSubstituted) => {
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnsafeRedirectOrPlaceholder,
                    );
                    dedup.mark_unreliable();
                    continue;
                }
                Err(UnixOpenError::UnreadableDir) => {
                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnreadableEntries,
                    );
                    continue;
                }
            }
        };

        let mut child_dirs: Vec<(PathBuf, usize)> = Vec::new();
        let mut stop_dir = false;
        loop {
            let entry = match ops.next_entry(&mut dir_handle) {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(()) => {
                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnreadableEntries,
                    );
                    break;
                }
            };
            entries_examined = entries_examined.saturating_add(1);
            if entries_examined % check_every == 0 {
                if cancel.is_cancelled() {
                    cancelled = true;
                    stop_dir = true;
                    break;
                }
                if wall_start.elapsed() >= budget.max_duration {
                    budget_hit = true;
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::BudgetExhausted,
                    );
                    stop_dir = true;
                    break;
                }
                let mut adapter = |p: ActivityProgress| {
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
                stop_dir = true;
                break;
            }
            let Some(snap) = entry.stat else {
                unreadable_files = unreadable_files.saturating_add(1);
                set_fail(
                    &mut reliable,
                    &mut first_failure,
                    SnapshotFailureReason::UnreadableEntries,
                );
                dedup.mark_unreliable();
                continue;
            };
            match classify_unix_entry(&snap, root_dev, root_mount_id, policy) {
                UnixEntryKind::Directory => {
                    if depth >= max_depth {
                        depth_limit_hit = true;
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::DepthLimit,
                        );
                    } else {
                        let child_rel = if rel_dir.as_os_str().is_empty() {
                            entry.name
                        } else {
                            rel_dir.join(entry.name)
                        };
                        child_dirs.push((child_rel, depth + 1));
                    }
                }
                UnixEntryKind::UnsafeDirectory => {
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnsafeRedirectOrPlaceholder,
                    );
                    dedup.mark_unreliable();
                }
                UnixEntryKind::UnverifiedMount => {
                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                    set_fail(
                        &mut reliable,
                        &mut first_failure,
                        SnapshotFailureReason::UnreadableEntries,
                    );
                    dedup.mark_unreliable();
                }
                UnixEntryKind::CloudOnlyFile => {
                    cloud_only_files = cloud_only_files.saturating_add(1);
                }
                UnixEntryKind::SkipCrossMount => {
                    skips_mount = skips_mount.saturating_add(1);
                }
                UnixEntryKind::SkipRedirect => {
                    skips_redirect = skips_redirect.saturating_add(1);
                }
                UnixEntryKind::SkipOther => {
                    skips_other = skips_other.saturating_add(1);
                }
                UnixEntryKind::LocalFile => {
                    let Some(blocks) = snap.blocks else {
                        unreadable_files = unreadable_files.saturating_add(1);
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::UnreadableEntries,
                        );
                        dedup.mark_unreliable();
                        continue;
                    };
                    let Some(alloc) = unix_allocated_bytes(blocks) else {
                        unreadable_files = unreadable_files.saturating_add(1);
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::UnreadableEntries,
                        );
                        dedup.mark_unreliable();
                        continue;
                    };
                    let Some(nlink) = snap.nlink.filter(|&n| n > 0) else {
                        unreadable_files = unreadable_files.saturating_add(1);
                        set_fail(
                            &mut reliable,
                            &mut first_failure,
                            SnapshotFailureReason::UnreadableEntries,
                        );
                        dedup.mark_unreliable();
                        continue;
                    };
                    if nlink == 1 {
                        file_count = file_count.saturating_add(1);
                        if let Some(sum) = bytes.checked_add(alloc) {
                            bytes = sum;
                        } else {
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::Overflow,
                            );
                            dedup.mark_unreliable();
                        }
                        if !dedup.record_single_link(alloc) {
                            set_fail(
                                &mut reliable,
                                &mut first_failure,
                                SnapshotFailureReason::Overflow,
                            );
                        }
                    } else {
                        let id = unix_file_identity(snap.dev, snap.ino);
                        match dedup.record_multi_link(id, alloc, &mut folder_seen) {
                            Ok(true) => {
                                file_count = file_count.saturating_add(1);
                                if let Some(sum) = bytes.checked_add(alloc) {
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
                    }
                }
            }
        }
        ops.close_dir(dir_handle);
        if stop_dir {
            break 'walk;
        }
        for item in child_dirs.into_iter().rev() {
            stack.push(item);
        }
    }

    if let Some(d) = initial_opt.take() {
        ops.close_dir(d);
    }
    if cancelled || cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    if ops.verify_target_mount().is_err()
        || ops.verify_root_unchanged(&root.path, &root_info).is_err()
    {
        return Err(CoreError::VolumeChanged);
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
        skips_mount,
        skips_other,
        depth_limit_hit,
        budget_hit,
        failure_reason: if complete { None } else { first_failure },
        volume_space: None,
        root_verified_after: true,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use super::*;
    use crate::model::MAX_SCAN_DEPTH;
    use crate::record::CancelToken;

    fn base_stat(file_type: UnixFileType) -> UnixStatSnapshot {
        UnixStatSnapshot {
            dev: 2049,
            ino: 42,
            file_type,
            nlink: Some(1),
            blocks: Some(8),
            mount_id: Some(100),
            bsd_flags: 0,
            birth_ms: None,
            modified_ms: None,
        }
    }

    #[test]
    fn unix_allocation_checks_sign_and_overflow() {
        assert_eq!(unix_allocated_bytes(0), Some(0));
        assert_eq!(unix_allocated_bytes(8), Some(4_096));
        assert_eq!(unix_allocated_bytes(-1), None);
        assert_eq!(unix_allocated_bytes(i64::MAX), None);
    }

    #[test]
    fn unix_classifier_skips_symlinks_special_files_cross_mounts_and_dataless() {
        assert_eq!(
            classify_unix_entry(
                &base_stat(UnixFileType::Regular),
                2049,
                Some(100),
                UnixPlatformPolicy::Linux
            ),
            UnixEntryKind::LocalFile
        );
        assert_eq!(
            classify_unix_entry(
                &base_stat(UnixFileType::Directory),
                2049,
                Some(100),
                UnixPlatformPolicy::Linux
            ),
            UnixEntryKind::Directory
        );
        assert_eq!(
            classify_unix_entry(
                &base_stat(UnixFileType::Symlink),
                2049,
                Some(100),
                UnixPlatformPolicy::Linux
            ),
            UnixEntryKind::SkipRedirect
        );
        assert_eq!(
            classify_unix_entry(
                &base_stat(UnixFileType::Other),
                2049,
                Some(100),
                UnixPlatformPolicy::Linux
            ),
            UnixEntryKind::SkipOther
        );

        let mut other_dev = base_stat(UnixFileType::Directory);
        other_dev.dev = 2050;
        assert_eq!(
            classify_unix_entry(&other_dev, 2049, Some(100), UnixPlatformPolicy::Linux),
            UnixEntryKind::SkipCrossMount
        );

        let mut bind_mount = base_stat(UnixFileType::Directory);
        bind_mount.mount_id = Some(101);
        assert_eq!(
            classify_unix_entry(&bind_mount, 2049, Some(100), UnixPlatformPolicy::Linux),
            UnixEntryKind::SkipCrossMount
        );

        // macOS keeps device + fsid semantics without Linux mount IDs and classifies SF_DATALESS.
        let mut dl_file = base_stat(UnixFileType::Regular);
        dl_file.mount_id = None;
        dl_file.bsd_flags = SF_DATALESS;
        assert_eq!(
            classify_unix_entry(&dl_file, 2049, None, UnixPlatformPolicy::MacOs),
            UnixEntryKind::CloudOnlyFile
        );
        let mut dl_dir = base_stat(UnixFileType::Directory);
        dl_dir.mount_id = None;
        dl_dir.bsd_flags = SF_DATALESS;
        assert_eq!(
            classify_unix_entry(&dl_dir, 2049, None, UnixPlatformPolicy::MacOs),
            UnixEntryKind::UnsafeDirectory
        );
        let mut mac_normal_dir = base_stat(UnixFileType::Directory);
        mac_normal_dir.mount_id = None;
        assert_eq!(
            classify_unix_entry(&mac_normal_dir, 2049, None, UnixPlatformPolicy::MacOs),
            UnixEntryKind::Directory
        );
        // On Linux, missing mount_id returns UnverifiedMount; with verified mount_id, BSD flag is ignored.
        assert_eq!(
            classify_unix_entry(&dl_file, 2049, Some(100), UnixPlatformPolicy::Linux),
            UnixEntryKind::UnverifiedMount
        );
        dl_file.mount_id = Some(100);
        assert_eq!(
            classify_unix_entry(&dl_file, 2049, Some(100), UnixPlatformPolicy::Linux),
            UnixEntryKind::LocalFile
        );
    }

    #[test]
    fn reproduced_linux_missing_mount_id_returns_unverified_mount() {
        let dir_on_dev_17 = |mount_id: Option<u64>| UnixStatSnapshot {
            dev: 17,
            ino: 99,
            file_type: UnixFileType::Directory,
            nlink: Some(2),
            blocks: Some(8),
            mount_id,
            bsd_flags: 0,
            birth_ms: None,
            modified_ms: None,
        };
        assert_eq!(
            classify_unix_entry(
                &dir_on_dev_17(Some(2)),
                17,
                Some(1),
                UnixPlatformPolicy::Linux
            ),
            UnixEntryKind::SkipCrossMount
        );
        assert_eq!(
            classify_unix_entry(&dir_on_dev_17(None), 17, Some(1), UnixPlatformPolicy::Linux),
            UnixEntryKind::UnverifiedMount
        );
        assert_eq!(
            classify_unix_entry(&dir_on_dev_17(None), 17, None, UnixPlatformPolicy::Linux),
            UnixEntryKind::UnverifiedMount
        );
        assert_eq!(
            classify_unix_entry(&dir_on_dev_17(Some(1)), 17, None, UnixPlatformPolicy::Linux),
            UnixEntryKind::UnverifiedMount
        );
    }

    #[test]
    fn unix_file_identity_redacts_debug_and_tracks_dev_and_ino() {
        let a = unix_file_identity(2049, 12345);
        let b = unix_file_identity(2049, 12345);
        let c = unix_file_identity(2050, 12345);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(!format!("{a:?}").contains("2049"));
        assert!(!format!("{a:?}").contains("12345"));
    }

    struct SpyHandle {
        entries: Vec<UnixDirEntry>,
        idx: usize,
    }

    struct SpyUnixOps {
        policy: UnixPlatformPolicy,
        max_open_fds: usize,
        open_fds: usize,
        peak_open_fds: usize,
        target_lost: bool,
        verify_calls: usize,
        fail_verify_on_call: Option<usize>,
        root_results: HashMap<PathBuf, Result<UnixRootInfo, UnixOpenError>>,
        root_recheck_errors: HashMap<PathBuf, UnixOpenError>,
        subdir_open_errors: HashMap<(PathBuf, PathBuf), UnixOpenError>,
        dirs: HashMap<(PathBuf, PathBuf), Vec<UnixDirEntry>>,
        opened_roots: Vec<PathBuf>,
        opened_subdirs: Vec<(PathBuf, PathBuf)>,
        cancel_after_entries: Option<(usize, CancelToken)>,
        total_entries_yielded: usize,
    }

    impl SpyUnixOps {
        fn new(policy: UnixPlatformPolicy, max_open_fds: usize) -> Self {
            Self {
                policy,
                max_open_fds,
                open_fds: 0,
                peak_open_fds: 0,
                target_lost: false,
                verify_calls: 0,
                fail_verify_on_call: None,
                root_results: HashMap::new(),
                root_recheck_errors: HashMap::new(),
                subdir_open_errors: HashMap::new(),
                dirs: HashMap::new(),
                opened_roots: Vec::new(),
                opened_subdirs: Vec::new(),
                cancel_after_entries: None,
                total_entries_yielded: 0,
            }
        }

        fn acquire_fd(&mut self) {
            self.open_fds += 1;
            if self.open_fds > self.peak_open_fds {
                self.peak_open_fds = self.open_fds;
            }
            assert!(
                self.open_fds <= self.max_open_fds,
                "exceeded descriptor budget: {} > {}",
                self.open_fds,
                self.max_open_fds
            );
        }
    }

    impl UnixScannerOps for SpyUnixOps {
        type DirHandle = SpyHandle;

        fn policy(&self) -> UnixPlatformPolicy {
            self.policy
        }

        fn verify_target_mount(&mut self) -> Result<(), UnixOpenError> {
            self.verify_calls += 1;
            if self.target_lost || self.fail_verify_on_call == Some(self.verify_calls) {
                Err(UnixOpenError::TargetLost)
            } else {
                Ok(())
            }
        }

        fn open_verified_root(
            &mut self,
            root: &Path,
        ) -> Result<(Self::DirHandle, UnixRootInfo), UnixOpenError> {
            self.opened_roots.push(root.to_path_buf());
            let info = self
                .root_results
                .get(root)
                .cloned()
                .unwrap_or(Err(UnixOpenError::UnreadableDir))?;
            self.acquire_fd();
            let entries = self
                .dirs
                .get(&(root.to_path_buf(), PathBuf::new()))
                .cloned()
                .unwrap_or_default();
            Ok((SpyHandle { entries, idx: 0 }, info))
        }

        fn open_verified_subdir(
            &mut self,
            root: &Path,
            rel_path: &Path,
            _expected_root: &UnixRootInfo,
        ) -> Result<Self::DirHandle, UnixOpenError> {
            self.opened_subdirs
                .push((root.to_path_buf(), rel_path.to_path_buf()));
            if let Some(&err) = self
                .subdir_open_errors
                .get(&(root.to_path_buf(), rel_path.to_path_buf()))
            {
                return Err(err);
            }
            self.acquire_fd();
            let entries = self
                .dirs
                .get(&(root.to_path_buf(), rel_path.to_path_buf()))
                .cloned()
                .unwrap_or_default();
            Ok(SpyHandle { entries, idx: 0 })
        }

        fn next_entry(&mut self, dir: &mut Self::DirHandle) -> Result<Option<UnixDirEntry>, ()> {
            if dir.idx >= dir.entries.len() {
                return Ok(None);
            }
            let item = dir.entries[dir.idx].clone();
            dir.idx += 1;
            self.total_entries_yielded += 1;
            if let Some((limit, token)) = &self.cancel_after_entries {
                if self.total_entries_yielded >= *limit {
                    token.cancel();
                }
            }
            Ok(Some(item))
        }

        fn close_dir(&mut self, _dir: Self::DirHandle) {
            self.open_fds = self.open_fds.saturating_sub(1);
        }

        fn verify_root_unchanged(
            &mut self,
            root: &Path,
            _expected_root: &UnixRootInfo,
        ) -> Result<(), UnixOpenError> {
            if let Some(&err) = self.root_recheck_errors.get(root) {
                Err(err)
            } else {
                Ok(())
            }
        }
    }

    fn linux_root(dev: u64, mount_id: u64, ino: u64) -> UnixRootInfo {
        UnixRootInfo {
            volume_id: VolumeId::new(format!("linux:{dev}:0:{mount_id}")).unwrap(),
            stat: UnixStatSnapshot {
                dev,
                ino,
                file_type: UnixFileType::Directory,
                nlink: Some(2),
                blocks: Some(8),
                mount_id: Some(mount_id),
                bsd_flags: 0,
                birth_ms: None,
                modified_ms: None,
            },
        }
    }

    fn reg_entry(
        name: &str,
        dev: u64,
        ino: u64,
        mount_id: Option<u64>,
        blocks: Option<i64>,
        nlink: Option<u64>,
    ) -> UnixDirEntry {
        UnixDirEntry {
            name: PathBuf::from(name),
            stat: Some(UnixStatSnapshot {
                dev,
                ino,
                file_type: UnixFileType::Regular,
                nlink,
                blocks,
                mount_id,
                bsd_flags: 0,
                birth_ms: None,
                modified_ms: None,
            }),
        }
    }

    #[test]
    fn missing_statx_blocks_or_nlink_marks_incomplete_while_sparse_zero_succeeds() {
        let cancel = CancelToken::new();
        let root_a = PathBuf::from("/vol/a");
        let root_b = PathBuf::from("/vol/b");
        let root_c = PathBuf::from("/vol/c");

        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 2);
        spy.root_results
            .insert(root_a.clone(), Ok(linux_root(17, 1, 1)));
        spy.root_results
            .insert(root_b.clone(), Ok(linux_root(17, 1, 2)));
        spy.root_results
            .insert(root_c.clone(), Ok(linux_root(17, 1, 3)));
        // Missing blocks must fail closed.
        spy.dirs.insert(
            (root_a.clone(), PathBuf::new()),
            vec![reg_entry("no-blocks", 17, 10, Some(1), None, Some(1))],
        );
        // Missing nlink must fail closed.
        spy.dirs.insert(
            (root_b.clone(), PathBuf::new()),
            vec![reg_entry("no-nlink", 17, 11, Some(1), Some(8), None)],
        );
        // Legitimate sparse file with explicit Some(0) blocks succeeds with 0 bytes.
        spy.dirs.insert(
            (root_c.clone(), PathBuf::new()),
            vec![reg_entry("sparse", 17, 12, Some(1), Some(0), Some(1))],
        );

        let out = scan_unix_batch_with_ops(
            &mut spy,
            &[root_a, root_b, root_c],
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &cancel,
            &|| 10,
        )
        .unwrap();

        assert!(!out.observations[0].complete);
        assert_eq!(out.observations[0].bytes, None);
        assert!(!out.observations[1].complete);
        assert_eq!(out.observations[1].bytes, None);
        assert!(out.observations[2].complete);
        assert_eq!(out.observations[2].bytes, Some(0));
        assert_eq!(out.observations[2].files, 1);
        assert_eq!(out.union_bytes, None);
        assert_eq!(spy.open_fds, 0);
    }

    #[test]
    fn substituted_root_mid_scan_swap_and_unverified_entry_protect_other_roots() {
        let cancel = CancelToken::new();
        let bad_bind = PathBuf::from("/vol/bind_swapped");
        let mid_swap = PathBuf::from("/vol/mid_swap");
        let unverified = PathBuf::from("/vol/unverified_child");
        let healthy = PathBuf::from("/vol/healthy");

        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 2);
        spy.root_results
            .insert(bad_bind.clone(), Err(UnixOpenError::UnsafeOrSubstituted));
        spy.root_results
            .insert(mid_swap.clone(), Ok(linux_root(17, 1, 2)));
        spy.root_recheck_errors
            .insert(mid_swap.clone(), UnixOpenError::UnsafeOrSubstituted);
        spy.root_results
            .insert(unverified.clone(), Ok(linux_root(17, 1, 3)));
        spy.root_results
            .insert(healthy.clone(), Ok(linux_root(17, 1, 4)));

        spy.dirs.insert(
            (mid_swap.clone(), PathBuf::new()),
            vec![reg_entry("f", 17, 20, Some(1), Some(8), Some(1))],
        );
        spy.dirs.insert(
            (unverified.clone(), PathBuf::new()),
            vec![UnixDirEntry {
                name: PathBuf::from("unknown_mnt"),
                stat: Some(UnixStatSnapshot {
                    dev: 17,
                    ino: 30,
                    file_type: UnixFileType::Directory,
                    nlink: Some(2),
                    blocks: Some(8),
                    mount_id: None,
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: None,
                }),
            }],
        );
        spy.dirs.insert(
            (healthy.clone(), PathBuf::new()),
            vec![
                reg_entry("ok", 17, 40, Some(1), Some(8), Some(1)),
                UnixDirEntry {
                    name: PathBuf::from("mounted_after_list"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 41,
                        file_type: UnixFileType::Directory,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: None,
                    }),
                },
            ],
        );
        spy.subdir_open_errors.insert(
            (healthy.clone(), PathBuf::from("mounted_after_list")),
            UnixOpenError::CrossMount,
        );

        let out = scan_unix_batch_with_ops(
            &mut spy,
            &[bad_bind, mid_swap, unverified.clone(), healthy],
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &cancel,
            &|| 10,
        )
        .unwrap();

        assert!(!out.observations[0].complete);
        assert_eq!(out.observations[0].bytes, None);
        assert_eq!(out.observations[0].unreadable_dirs, 0);

        assert!(!out.observations[1].complete);
        assert_eq!(out.observations[1].bytes, None);

        assert!(!out.observations[2].complete);
        assert_eq!(out.observations[2].bytes, None);
        assert!(!spy.opened_subdirs.iter().any(|(r, _)| r == &unverified));

        assert!(out.observations[3].complete);
        assert_eq!(out.observations[3].bytes, Some(4_096));
        assert_eq!(out.observations[3].files, 1);
        assert_eq!(out.union_bytes, None);
        assert_eq!(spy.open_fds, 0);
    }

    #[test]
    fn wide_and_deep_trees_stay_within_descriptor_budget_and_clean_up() {
        let root = PathBuf::from("/vol/wide");
        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        spy.root_results
            .insert(root.clone(), Ok(linux_root(17, 1, 1)));

        let mut root_entries = Vec::new();
        for i in 0..200 {
            let name = format!("d{i}");
            root_entries.push(UnixDirEntry {
                name: PathBuf::from(&name),
                stat: Some(UnixStatSnapshot {
                    dev: 17,
                    ino: 100 + i,
                    file_type: UnixFileType::Directory,
                    nlink: Some(2),
                    blocks: Some(8),
                    mount_id: Some(1),
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: None,
                }),
            });
            spy.dirs.insert(
                (root.clone(), PathBuf::from(&name)),
                vec![reg_entry("f", 17, 10_000 + i, Some(1), Some(2), Some(1))],
            );
        }
        spy.dirs
            .insert((root.clone(), PathBuf::new()), root_entries);

        let cancel = CancelToken::new();
        let out = scan_unix_batch_with_ops(
            &mut spy,
            std::slice::from_ref(&root),
            ScanBudget::default(),
            1_000,
            MAX_SCAN_DEPTH,
            &cancel,
            &|| 5,
        )
        .unwrap();
        assert!(out.observations[0].complete);
        assert_eq!(out.observations[0].files, 200);
        assert_eq!(out.observations[0].bytes, Some(200 * 1_024));
        assert_eq!(spy.peak_open_fds, 1);
        assert_eq!(spy.open_fds, 0);

        // Deep tree exceeding max_depth=3 marks incomplete and cleans up FDs.
        let deep_root = PathBuf::from("/vol/deep");
        let mut deep_spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        deep_spy
            .root_results
            .insert(deep_root.clone(), Ok(linux_root(17, 1, 1)));
        let mut rel = PathBuf::new();
        for d in 0..5 {
            let name = format!("lvl{d}");
            deep_spy.dirs.insert(
                (deep_root.clone(), rel.clone()),
                vec![UnixDirEntry {
                    name: PathBuf::from(&name),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 500 + d,
                        file_type: UnixFileType::Directory,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: None,
                    }),
                }],
            );
            rel = if rel.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel.join(&name)
            };
        }
        let deep_out = scan_unix_batch_with_ops(
            &mut deep_spy,
            &[deep_root],
            ScanBudget::default(),
            100,
            3,
            &cancel,
            &|| 5,
        )
        .unwrap();
        assert!(!deep_out.observations[0].complete);
        assert_eq!(deep_spy.peak_open_fds, 1);
        assert_eq!(deep_spy.open_fds, 0);

        // Cancellation cleans up FDs cleanly.
        let cancel_tok = CancelToken::new();
        spy.cancel_after_entries = Some((5, cancel_tok.clone()));
        let cancel_budget = ScanBudget {
            cancel_check_interval: 1,
            ..ScanBudget::default()
        };
        assert_eq!(
            scan_unix_batch_with_ops(
                &mut spy,
                std::slice::from_ref(&root),
                cancel_budget,
                1_000,
                MAX_SCAN_DEPTH,
                &cancel_tok,
                &|| 5
            ),
            Err(CoreError::Cancelled)
        );
        assert_eq!(spy.open_fds, 0);

        // Timeout cleans up FDs cleanly.
        spy.cancel_after_entries = None;
        let timeout_budget = ScanBudget {
            max_duration: Duration::from_nanos(0),
            cancel_check_interval: 1,
            ..ScanBudget::default()
        };
        let to_out = scan_unix_batch_with_ops(
            &mut spy,
            &[root],
            timeout_budget,
            1_000,
            MAX_SCAN_DEPTH,
            &CancelToken::new(),
            &|| 5,
        )
        .unwrap();
        assert!(!to_out.observations[0].complete);
        assert_eq!(spy.open_fds, 0);
    }

    #[test]
    fn macos_dataless_root_flip_and_target_loss_fail_conservatively() {
        let cancel = CancelToken::new();
        let dl_root = PathBuf::from("/vol/dataless");
        let ok_root = PathBuf::from("/vol/ok");
        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::MacOs, 1);
        spy.root_results.insert(
            dl_root.clone(),
            Ok(UnixRootInfo {
                volume_id: VolumeId::new("macos:17:1").unwrap(),
                stat: UnixStatSnapshot {
                    dev: 17,
                    ino: 1,
                    file_type: UnixFileType::Directory,
                    nlink: Some(2),
                    blocks: Some(8),
                    mount_id: None,
                    bsd_flags: SF_DATALESS,
                    birth_ms: None,
                    modified_ms: None,
                },
            }),
        );
        spy.root_results.insert(
            ok_root.clone(),
            Ok(UnixRootInfo {
                volume_id: VolumeId::new("macos:17:1").unwrap(),
                stat: UnixStatSnapshot {
                    dev: 17,
                    ino: 2,
                    file_type: UnixFileType::Directory,
                    nlink: Some(2),
                    blocks: Some(8),
                    mount_id: None,
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: None,
                },
            }),
        );
        spy.dirs.insert(
            (ok_root.clone(), PathBuf::new()),
            vec![UnixDirEntry {
                name: PathBuf::from("file"),
                stat: Some(UnixStatSnapshot {
                    dev: 17,
                    ino: 20,
                    file_type: UnixFileType::Regular,
                    nlink: Some(1),
                    blocks: Some(8),
                    mount_id: None,
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: None,
                }),
            }],
        );
        // Healthy target with one dataless root keeps the healthy root reporting
        // with incomplete coverage and unknown union.
        let out = scan_unix_batch_with_ops(
            &mut spy,
            &[dl_root, ok_root.clone()],
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &cancel,
            &|| 5,
        )
        .unwrap();
        assert!(!out.observations[0].complete);
        assert_eq!(out.observations[0].bytes, None);
        assert_eq!(out.observations[0].cloud_only_files, 0);
        assert_eq!(out.observations[0].unreadable_dirs, 0);
        assert!(out.observations[1].complete);
        assert_eq!(out.observations[1].bytes, Some(4_096));
        assert_eq!(out.union_bytes, None);
        assert_eq!(spy.open_fds, 0);

        // Lost target must terminate with CoreError::VolumeChanged rather than
        // returning an incomplete observation batch.
        spy.target_lost = true;
        let lost = scan_unix_batch_with_ops(
            &mut spy,
            std::slice::from_ref(&ok_root),
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &cancel,
            &|| 5,
        );
        assert_eq!(lost, Err(CoreError::VolumeChanged));
        assert_eq!(spy.open_fds, 0);

        // Target lost during subdir reopen terminates cleanly with zero leaked FDs.
        let mut sub_lost = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        sub_lost
            .root_results
            .insert(ok_root.clone(), Ok(linux_root(17, 1, 2)));
        sub_lost.dirs.insert(
            (ok_root.clone(), PathBuf::new()),
            vec![UnixDirEntry {
                name: PathBuf::from("child"),
                stat: Some(UnixStatSnapshot {
                    dev: 17,
                    ino: 30,
                    file_type: UnixFileType::Directory,
                    nlink: Some(2),
                    blocks: Some(8),
                    mount_id: Some(1),
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: None,
                }),
            }],
        );
        sub_lost.subdir_open_errors.insert(
            (ok_root.clone(), PathBuf::from("child")),
            UnixOpenError::TargetLost,
        );
        assert_eq!(
            scan_unix_batch_with_ops(
                &mut sub_lost,
                std::slice::from_ref(&ok_root),
                ScanBudget::default(),
                100,
                MAX_SCAN_DEPTH,
                &cancel,
                &|| 5,
            ),
            Err(CoreError::VolumeChanged)
        );
        assert_eq!(sub_lost.open_fds, 0);

        // Target lost only on the post-root verify_target_mount check also terminates.
        let mut post_lost = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        post_lost
            .root_results
            .insert(ok_root.clone(), Ok(linux_root(17, 1, 2)));
        post_lost.fail_verify_on_call = Some(2);
        assert_eq!(
            scan_unix_batch_with_ops(
                &mut post_lost,
                &[ok_root],
                ScanBudget::default(),
                100,
                MAX_SCAN_DEPTH,
                &cancel,
                &|| 5,
            ),
            Err(CoreError::VolumeChanged)
        );
        assert_eq!(post_lost.open_fds, 0);
    }

    #[test]
    fn unix_activity_walker_handles_unknown_time_cross_mount_links_and_cancel() {
        let root_path = PathBuf::from("/vol/project");
        let root_info = linux_root(17, 1, 1);
        let root = ActivityRootInfo {
            label: "project".to_string(),
            scope_description: "Local volume folder",
            path: root_path.clone(),
            volume_id: root_info.volume_id.clone(),
            root_identity: unix_file_identity(17, 1),
        };
        let window = ActivityWindow {
            from_ms: 1_000,
            until_ms: 2_000,
        };
        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        spy.root_results.insert(root_path.clone(), Ok(root_info));
        spy.dirs.insert(
            (root_path.clone(), PathBuf::new()),
            vec![
                UnixDirEntry {
                    name: PathBuf::from("no-birth.bin"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 10,
                        file_type: UnixFileType::Regular,
                        nlink: Some(1),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: Some(1_500),
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("unknown-time.bin"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 11,
                        file_type: UnixFileType::Regular,
                        nlink: Some(1),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: None,
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("bind-mount"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 12,
                        file_type: UnixFileType::Directory,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(2),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: None,
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("link-a"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 99,
                        file_type: UnixFileType::Regular,
                        nlink: Some(2),
                        blocks: Some(4),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: Some(1_200),
                        modified_ms: Some(1_200),
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("link-b"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 99,
                        file_type: UnixFileType::Regular,
                        nlink: Some(2),
                        blocks: Some(4),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: Some(1_200),
                        modified_ms: Some(1_200),
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("sym"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 15,
                        file_type: UnixFileType::Symlink,
                        nlink: Some(1),
                        blocks: Some(0),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: Some(1_500),
                    }),
                },
            ],
        );

        let res = investigate_unix_with_ops(
            &mut spy,
            &root,
            window,
            50,
            ActivityBudget::default(),
            &KnownAppAnchors::default(),
            1,
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(res.status, crate::activity::ActivityStatus::Partial);
        assert_eq!(res.created_bytes, 2_048);
        assert_eq!(res.modified_bytes, 4_096);
        assert_eq!(res.unknown_time, 1);
        assert_eq!(res.skips.mounts, 1);
        assert_eq!(res.skips.symlinks, 1);
        assert!(res.had_unavailable_birth);
        assert_eq!(spy.open_fds, 0);

        let cancelled = CancelToken::new();
        cancelled.cancel();
        let cres = investigate_unix_with_ops(
            &mut spy,
            &root,
            window,
            50,
            ActivityBudget::default(),
            &KnownAppAnchors::default(),
            2,
            &cancelled,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(cres.status, crate::activity::ActivityStatus::Cancelled);
        assert_eq!(spy.open_fds, 0);
    }

    #[test]
    fn scan_unix_snapshot_with_ops_checks_mounts_hardlinks_and_missing_fields() {
        let root_path = PathBuf::from("/fake/snap");
        let root_info = linux_root(17, 1, 1);
        let root = ActivityRootInfo {
            label: "snap".to_string(),
            scope_description: "Local volume folder",
            path: root_path.clone(),
            volume_id: root_info.volume_id.clone(),
            root_identity: unix_file_identity(17, 1),
        };
        let mut spy = SpyUnixOps::new(UnixPlatformPolicy::Linux, 1);
        spy.root_results.insert(root_path.clone(), Ok(root_info));
        spy.dirs.insert(
            (root_path.clone(), PathBuf::new()),
            vec![
                UnixDirEntry {
                    name: PathBuf::from("a.bin"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 50,
                        file_type: UnixFileType::Regular,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: Some(10),
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("a-link.bin"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 50,
                        file_type: UnixFileType::Regular,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(1),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: Some(10),
                    }),
                },
                UnixDirEntry {
                    name: PathBuf::from("bind-mount"),
                    stat: Some(UnixStatSnapshot {
                        dev: 17,
                        ino: 60,
                        file_type: UnixFileType::Directory,
                        nlink: Some(2),
                        blocks: Some(8),
                        mount_id: Some(99),
                        bsd_flags: 0,
                        birth_ms: None,
                        modified_ms: Some(10),
                    }),
                },
            ],
        );

        let m = scan_unix_snapshot_with_ops(
            &mut spy,
            &root,
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &CancelToken::new(),
            &|| 1000,
            &mut |_| {},
        )
        .unwrap();
        assert!(m.complete);
        assert_eq!(m.allocated_bytes, Some(4_096));
        assert_eq!(m.file_count, 1);
        assert_eq!(m.skips_mount, 1);
        assert_eq!(spy.open_fds, 0);

        // Missing `blocks` fails closed (incomplete, None bytes).
        spy.dirs
            .get_mut(&(root_path, PathBuf::new()))
            .unwrap()
            .push(UnixDirEntry {
                name: PathBuf::from("unknown-blocks.bin"),
                stat: Some(UnixStatSnapshot {
                    dev: 17,
                    ino: 70,
                    file_type: UnixFileType::Regular,
                    nlink: Some(1),
                    blocks: None,
                    mount_id: Some(1),
                    bsd_flags: 0,
                    birth_ms: None,
                    modified_ms: Some(10),
                }),
            });
        let partial = scan_unix_snapshot_with_ops(
            &mut spy,
            &root,
            ScanBudget::default(),
            100,
            MAX_SCAN_DEPTH,
            &CancelToken::new(),
            &|| 2000,
            &mut |_| {},
        )
        .unwrap();
        assert!(!partial.complete);
        assert_eq!(partial.allocated_bytes, None);
        assert_eq!(partial.unreadable_files, 1);
        assert_eq!(spy.open_fds, 0);
    }
}
