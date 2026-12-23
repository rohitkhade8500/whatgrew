use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CoreError;
use crate::model::{
    validate_folder_label, FolderObservation, VolumeId, MAX_DEDUP_IDENTITIES, MAX_ELAPSED_MS,
    MAX_FOLDERS, MAX_FOLDER_LABEL_CHARS, MAX_SCAN_DEPTH, MAX_SCAN_DURATION_MS, MAX_SCAN_ENTRIES,
    SCAN_CANCEL_CHECK_INTERVAL,
};
use crate::record::{CancelToken, Cancellation};

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
pub const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
pub const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
pub const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
pub const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;
pub const IO_REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;

/// In-memory-only file identity (volume serial + full 128-bit file ID).
///
/// Intentionally omits `Display` and redacts `Debug` so identities can never leak.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume_serial: u64,
    file_id_128: u128,
}

impl FileIdentity {
    pub const fn new(volume_serial: u64, file_id_128: u128) -> Self {
        Self {
            volume_serial,
            file_id_128,
        }
    }

    /// Returns fixed-width little-endian bytes solely for keyed/salted cryptographic hashing.
    /// Never serialize or persist these raw identity bytes directly.
    pub const fn to_hash_bytes(self) -> [u8; 24] {
        let ser = self.volume_serial.to_le_bytes();
        let fid = self.file_id_128.to_le_bytes();
        [
            ser[0], ser[1], ser[2], ser[3], ser[4], ser[5], ser[6], ser[7], fid[0], fid[1], fid[2],
            fid[3], fid[4], fid[5], fid[6], fid[7], fid[8], fid[9], fid[10], fid[11], fid[12],
            fid[13], fid[14], fid[15],
        ]
    }
}

impl fmt::Debug for FileIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileIdentity(<redacted>)")
    }
}

/// Identifies the source of raw Windows attribute bits so `0x40000` is never misinterpreted.
///
/// On Windows, `0x40000` means `FILE_ATTRIBUTE_RECALL_ON_OPEN` in directory listings
/// (`WIN32_FIND_DATAW`), but means `FILE_ATTRIBUTE_EA` (extended attributes) in `FileBasicInfo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrSource {
    DirectoryEntry,
    FileBasicInfo,
}

/// Normalized directory-entry metadata passed into the pure entry classifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryInfo {
    pub attrs: u32,
    pub attr_source: AttrSource,
    pub reparse_tag: Option<u32>,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
}

/// Classification outcome for a filesystem entry before opening any handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    UnsafeDirectory,
    LocalFile,
    CloudOnlyFile,
    SkipRedirect,
    SkipOther,
}

/// Returns true only for Microsoft cloud placeholder tags `IO_REPARSE_TAG_CLOUD`..=`CLOUD_F`.
pub const fn is_cloud_reparse_tag(tag: u32) -> bool {
    (tag & IO_REPARSE_TAG_NAME_SURROGATE_BIT) == 0
        && (tag & !IO_REPARSE_TAG_CLOUD_MASK) == IO_REPARSE_TAG_CLOUD
}

/// Classifies raw Windows attribute bits without treating `FileBasicInfo`'s `0x40000` (`EA`)
/// as `FILE_ATTRIBUTE_RECALL_ON_OPEN`.
pub const fn is_cloud_only_attributes(attrs: u32, source: AttrSource) -> bool {
    let mut mask = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE;
    if matches!(source, AttrSource::DirectoryEntry) {
        mask |= FILE_ATTRIBUTE_RECALL_ON_OPEN;
    }
    (attrs & mask) != 0
}

/// Pure entry classifier shared by production Windows scanning and cross-platform tests.
pub const fn classify_entry(info: &EntryInfo) -> EntryKind {
    if info.is_symlink {
        return EntryKind::SkipRedirect;
    }

    let is_reparse = (info.attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    if is_reparse {
        let Some(tag) = info.reparse_tag else {
            return EntryKind::SkipRedirect;
        };
        if !is_cloud_reparse_tag(tag) {
            return EntryKind::SkipRedirect;
        }
        if info.is_dir {
            if is_cloud_only_attributes(info.attrs, info.attr_source) {
                return EntryKind::UnsafeDirectory;
            }
            return EntryKind::Directory;
        }
        if info.is_file {
            if is_cloud_only_attributes(info.attrs, info.attr_source) {
                return EntryKind::CloudOnlyFile;
            }
            return EntryKind::LocalFile;
        }
        return EntryKind::SkipRedirect;
    }

    if info.is_dir {
        if is_cloud_only_attributes(info.attrs, info.attr_source) {
            EntryKind::UnsafeDirectory
        } else {
            EntryKind::Directory
        }
    } else if info.is_file {
        if is_cloud_only_attributes(info.attrs, info.attr_source) {
            EntryKind::CloudOnlyFile
        } else {
            EntryKind::LocalFile
        }
    } else {
        EntryKind::SkipOther
    }
}

/// Directory entry yielded by a streaming `FolderFs` enumerator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntryMeta {
    pub path: PathBuf,
    pub info: EntryInfo,
}

/// Result of inspecting a single local file via a metadata-only handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalFileProbe {
    Measured {
        allocation_bytes: u64,
        number_of_links: u32,
        file_id: Option<FileIdentity>,
    },
    Redirect,
    CloudOnly,
}

/// Failure modes when probing a root directory or local file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileProbeError {
    Failed,
}

/// Failure modes when opening a directory for traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootProbeError {
    /// Reading the directory itself failed (counts as `unreadable_dirs`).
    UnreadableDir,
    /// Non-directory, redirect, or non-directory metadata failure (`unreadable_dirs` stays 0).
    InvalidOrSkipped,
}

/// Failure mode when opening or advancing a directory enumerator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirReadError {
    Failed,
}

/// Failure mode when recording a multi-link identity in a batch deduplication table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DedupError {
    Inconsistent,
    BudgetExceeded,
    Overflow,
}

/// Portable filesystem abstraction for allocated-size, hard-link-aware batch scanning.
pub trait FolderFs: Send + 'static {
    fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError>;
    /// Revalidates a queued nested directory immediately before `list_dir`.
    ///
    /// Note: path-based revalidation narrows—but cannot completely eliminate—TOCTOU races
    /// between metadata inspection and opening the directory for enumeration.
    fn probe_dir(&mut self, dir: &Path) -> Result<EntryKind, RootProbeError> {
        self.probe_root(dir)
    }
    fn list_dir(
        &mut self,
        dir: &Path,
    ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>;
    fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError>;
}

/// Result of scanning one complete batch of watched folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanBatchOutcome {
    pub observations: Vec<FolderObservation>,
    pub union_bytes: Option<u64>,
}

/// Trait implemented by scanners that support cross-folder hard-link deduplication per batch.
pub trait BatchFolderScanner: Send + 'static {
    fn scan_batch(
        &mut self,
        paths: &[PathBuf],
        budget: ScanBudget,
        cancel: &dyn Cancellation,
        clock_ms: &dyn Fn() -> u64,
    ) -> Result<ScanBatchOutcome, CoreError>;
}

/// Per-batch deduplication state with explicit memory cap, reset between batches.
///
/// Fast path: single-link files (`number_of_links == 1`, `file_id: None`) are summed directly
/// without entering the identity map. Multi-link files (`number_of_links > 1`) store
/// `(FileIdentity -> allocation_bytes)` to detect inconsistent observations within a batch.
#[derive(Debug)]
pub struct BatchDedupState {
    max_identities: usize,
    batch_seen: HashMap<FileIdentity, u64>,
    union_bytes: u64,
    union_reliable: bool,
}

impl BatchDedupState {
    pub fn new(max_identities: usize) -> Self {
        Self {
            max_identities,
            batch_seen: HashMap::new(),
            union_bytes: 0,
            union_reliable: true,
        }
    }

    pub fn reset(&mut self) {
        self.batch_seen.clear();
        self.union_bytes = 0;
        self.union_reliable = true;
    }

    pub fn union_bytes(&self) -> Option<u64> {
        if self.union_reliable {
            Some(self.union_bytes)
        } else {
            None
        }
    }

    pub fn mark_unreliable(&mut self) {
        self.union_reliable = false;
    }

    pub fn record_single_link(&mut self, allocation_bytes: u64) -> bool {
        match self.union_bytes.checked_add(allocation_bytes) {
            Some(sum) => {
                self.union_bytes = sum;
                true
            }
            None => {
                self.union_reliable = false;
                false
            }
        }
    }

    /// Records a multi-link file inside `folder_seen`.
    ///
    /// Returns `Ok(true)` if counted toward this folder's `bytes`/`files`,
    /// `Ok(false)` if already seen inside this folder, or `Err(DedupError)` if inconsistent,
    /// overflowing, or exceeding `max_identities`.
    pub fn record_multi_link(
        &mut self,
        id: FileIdentity,
        allocation_bytes: u64,
        folder_seen: &mut HashSet<FileIdentity>,
    ) -> Result<bool, DedupError> {
        if let Some(&prev_alloc) = self.batch_seen.get(&id) {
            if prev_alloc != allocation_bytes {
                self.union_reliable = false;
                return Err(DedupError::Inconsistent);
            }
            return Ok(folder_seen.insert(id));
        }

        if self.batch_seen.len() >= self.max_identities {
            self.union_reliable = false;
            return Err(DedupError::BudgetExceeded);
        }
        match self.union_bytes.checked_add(allocation_bytes) {
            Some(sum) => {
                self.batch_seen.insert(id, allocation_bytes);
                self.union_bytes = sum;
                folder_seen.insert(id);
                Ok(true)
            }
            None => {
                self.union_reliable = false;
                Err(DedupError::Overflow)
            }
        }
    }
}

/// Scans one batch of watched folders via `FolderFs`, deduplicating identities within each folder
/// and across all roots in the batch.
pub fn scan_batch_with_fs<F: FolderFs>(
    fs: &mut F,
    paths: &[PathBuf],
    budget: ScanBudget,
    max_identities: usize,
    cancel: &dyn Cancellation,
    clock_ms: &dyn Fn() -> u64,
) -> Result<ScanBatchOutcome, CoreError> {
    let mut dedup = BatchDedupState::new(max_identities);
    let mut observations = Vec::with_capacity(paths.len());
    let mut folder_seen: HashSet<FileIdentity> = HashSet::new();
    let check_every = budget.cancel_check_interval.max(1);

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

        match fs.probe_root(root) {
            Ok(EntryKind::Directory) => {
                let mut stack = vec![(root.clone(), 0usize)];
                'walk: while let Some((dir, depth)) = stack.pop() {
                    if cancel.is_cancelled() {
                        return Err(CoreError::Cancelled);
                    }
                    if wall_start.elapsed() >= budget.max_duration {
                        folder_reliable = false;
                        break;
                    }
                    // Revalidate nested directories right before enumeration so a directory that
                    // turned into an offline/recall cloud dir or redirect after parent listing is
                    // never enumerated.
                    if dir != *root {
                        match fs.probe_dir(&dir) {
                            Ok(EntryKind::Directory) => {}
                            Ok(EntryKind::UnsafeDirectory)
                            | Ok(_)
                            | Err(RootProbeError::InvalidOrSkipped) => {
                                folder_reliable = false;
                                dedup.mark_unreliable();
                                continue;
                            }
                            Err(RootProbeError::UnreadableDir) => {
                                unreadable_dirs = unreadable_dirs.saturating_add(1);
                                folder_reliable = false;
                                continue;
                            }
                        }
                    }
                    let iter = match fs.list_dir(&dir) {
                        Ok(it) => it,
                        Err(DirReadError::Failed) => {
                            unreadable_dirs = unreadable_dirs.saturating_add(1);
                            folder_reliable = false;
                            continue;
                        }
                    };
                    for entry_res in iter {
                        entries_seen = entries_seen.saturating_add(1);
                        if entries_seen % check_every == 0 {
                            if cancel.is_cancelled() {
                                return Err(CoreError::Cancelled);
                            }
                            if wall_start.elapsed() >= budget.max_duration {
                                folder_reliable = false;
                                break 'walk;
                            }
                        }
                        if entries_seen > budget.max_entries {
                            folder_reliable = false;
                            break 'walk;
                        }
                        let entry = match entry_res {
                            Ok(item) => item,
                            Err(DirReadError::Failed) => {
                                unreadable_dirs = unreadable_dirs.saturating_add(1);
                                folder_reliable = false;
                                continue;
                            }
                        };
                        match classify_entry(&entry.info) {
                            EntryKind::Directory => {
                                if depth >= MAX_SCAN_DEPTH {
                                    folder_reliable = false;
                                } else {
                                    stack.push((entry.path, depth + 1));
                                }
                            }
                            EntryKind::UnsafeDirectory => {
                                folder_reliable = false;
                                dedup.mark_unreliable();
                            }
                            EntryKind::CloudOnlyFile => {
                                cloud_only_files = cloud_only_files.saturating_add(1);
                            }
                            EntryKind::SkipRedirect | EntryKind::SkipOther => {}
                            EntryKind::LocalFile => {
                                match fs.probe_local_file(&entry.path) {
                                    Ok(LocalFileProbe::Redirect) => {}
                                    Ok(LocalFileProbe::CloudOnly) => {
                                        cloud_only_files = cloud_only_files.saturating_add(1);
                                    }
                                    Ok(LocalFileProbe::Measured {
                                        allocation_bytes,
                                        number_of_links,
                                        file_id,
                                    }) => {
                                        if number_of_links == 0 {
                                            folder_reliable = false;
                                            dedup.mark_unreliable();
                                            continue;
                                        }
                                        if number_of_links == 1 {
                                            files = files.saturating_add(1);
                                            if let Some(sum) = bytes.checked_add(allocation_bytes) {
                                                bytes = sum;
                                            } else {
                                                folder_reliable = false;
                                                dedup.mark_unreliable();
                                            }
                                            if !dedup.record_single_link(allocation_bytes) {
                                                folder_reliable = false;
                                            }
                                        } else if let Some(id) = file_id {
                                            match dedup.record_multi_link(
                                                id,
                                                allocation_bytes,
                                                &mut folder_seen,
                                            ) {
                                                Ok(true) => {
                                                    files = files.saturating_add(1);
                                                    if let Some(sum) =
                                                        bytes.checked_add(allocation_bytes)
                                                    {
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
                                        } else {
                                            // Multi-link file without identity is unreliable.
                                            folder_reliable = false;
                                            dedup.mark_unreliable();
                                        }
                                    }
                                    Err(FileProbeError::Failed) => {
                                        // File metadata failure makes scan incomplete without
                                        // fabricating an unreadable directory count.
                                        folder_reliable = false;
                                        dedup.mark_unreliable();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(EntryKind::UnsafeDirectory) | Ok(_) | Err(RootProbeError::InvalidOrSkipped) => {
                folder_reliable = false;
                dedup.mark_unreliable();
            }
            Err(RootProbeError::UnreadableDir) => {
                unreadable_dirs = 1;
                folder_reliable = false;
                dedup.mark_unreliable();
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

/// Production allocated-size, hard-link-deduplicating batch scanner parameterized over `FolderFs`.
pub struct AllocatedBatchScanner<F> {
    fs: F,
    max_identities: usize,
}

impl<F: FolderFs> AllocatedBatchScanner<F> {
    pub fn new(fs: F) -> Self {
        Self {
            fs,
            max_identities: MAX_DEDUP_IDENTITIES,
        }
    }

    pub fn with_max_identities(fs: F, max_identities: usize) -> Self {
        Self { fs, max_identities }
    }
}

impl<F: FolderFs> BatchFolderScanner for AllocatedBatchScanner<F> {
    fn scan_batch(
        &mut self,
        paths: &[PathBuf],
        budget: ScanBudget,
        cancel: &dyn Cancellation,
        clock_ms: &dyn Fn() -> u64,
    ) -> Result<ScanBatchOutcome, CoreError> {
        scan_batch_with_fs(
            &mut self.fs,
            paths,
            budget,
            self.max_identities,
            cancel,
            clock_ms,
        )
    }
}

struct LegacySingleFolderAdapter<S> {
    inner: S,
}

impl<S: FolderScanner> BatchFolderScanner for LegacySingleFolderAdapter<S> {
    fn scan_batch(
        &mut self,
        paths: &[PathBuf],
        budget: ScanBudget,
        cancel: &dyn Cancellation,
        clock_ms: &dyn Fn() -> u64,
    ) -> Result<ScanBatchOutcome, CoreError> {
        let mut batch = Vec::with_capacity(paths.len());
        for path in paths {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            let started_ms = clock_ms().min(MAX_ELAPSED_MS);
            let outcome = match self.inner.scan_folder(path, budget, cancel) {
                Ok(o) => o,
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(_) => ScanOutcome::incomplete(0, 0, 0),
            };
            let finished_ms = clock_ms().min(MAX_ELAPSED_MS).max(started_ms);
            batch.push(FolderObservation {
                started_ms,
                finished_ms,
                bytes: outcome.bytes,
                files: outcome.files,
                unreadable_dirs: outcome.unreadable_dirs,
                cloud_only_files: outcome.cloud_only_files,
                complete: outcome.complete,
            });
        }
        Ok(ScanBatchOutcome {
            observations: batch,
            union_bytes: None,
        })
    }
}

/// Validated watched folder keeping its real path strictly internal.
#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedFolder {
    pub label: String,
    pub(crate) path: PathBuf,
    canonical_key: String,
}

impl ValidatedFolder {
    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Debug for ValidatedFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatedFolder")
            .field("label", &self.label)
            .field("path", &"<redacted>")
            .finish()
    }
}

/// Resource bounds applied to each individual folder scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanBudget {
    pub max_entries: u64,
    pub max_duration: Duration,
    pub cancel_check_interval: u64,
}

impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            max_entries: MAX_SCAN_ENTRIES,
            max_duration: Duration::from_millis(MAX_SCAN_DURATION_MS),
            cancel_check_interval: SCAN_CANCEL_CHECK_INTERVAL,
        }
    }
}

/// Result of one folder walk before start/finish timestamps are attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanOutcome {
    pub bytes: Option<u64>,
    pub files: u64,
    pub unreadable_dirs: u64,
    pub cloud_only_files: u64,
    pub complete: bool,
}

impl ScanOutcome {
    pub(crate) fn incomplete(files: u64, unreadable_dirs: u64, cloud_only_files: u64) -> Self {
        Self {
            bytes: None,
            files: files.min(MAX_ELAPSED_MS),
            unreadable_dirs: unreadable_dirs.min(MAX_ELAPSED_MS),
            cloud_only_files: cloud_only_files.min(MAX_ELAPSED_MS),
            complete: false,
        }
    }
}

/// Injectable folder-scanning implementation so scheduling tests run without a real disk.
pub trait FolderScanner: Send + 'static {
    fn scan_folder(
        &mut self,
        path: &Path,
        budget: ScanBudget,
        cancel: &dyn Cancellation,
    ) -> Result<ScanOutcome, CoreError>;
}

/// Receives scan-in-flight status changes for UI display (`"Measuring folders…"` / `"Finishing folder scan…"`).
pub trait ScanStatusObserver {
    fn on_scan_state(&mut self, active: bool, finishing: bool);
}

#[cfg(windows)]
fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn is_unsafe_cloud_dir_meta(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        is_cloud_only_attributes(meta.file_attributes(), AttrSource::FileBasicInfo)
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn is_cloud_only(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        is_cloud_only_attributes(meta.file_attributes(), AttrSource::DirectoryEntry)
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Read-only iterative filesystem scanner.
///
/// - Uses an explicit directory stack (no recursion).
/// - Never follows symlinks, junctions, or any reparse point.
/// - Never reads file contents or writes; opens metadata-only handles to get current sizes.
/// - Excludes cloud-only / offline placeholder files from `bytes` and `files`, counting them in `cloud_only_files`.
/// - Enforces entry and duration budgets, checking cancellation every `cancel_check_interval` entries.
#[derive(Clone, Copy, Debug, Default)]
pub struct FsFolderScanner;

impl FolderScanner for FsFolderScanner {
    fn scan_folder(
        &mut self,
        root: &Path,
        budget: ScanBudget,
        cancel: &dyn Cancellation,
    ) -> Result<ScanOutcome, CoreError> {
        let started = Instant::now();
        let check_every = budget.cancel_check_interval.max(1);

        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }

        let root_meta = match fs::symlink_metadata(root) {
            Ok(meta) => meta,
            Err(_) => return Ok(ScanOutcome::incomplete(0, 1, 0)),
        };
        if !root_meta.is_dir() || is_reparse_or_symlink(&root_meta) {
            return Ok(ScanOutcome::incomplete(0, 1, 0));
        }
        if is_unsafe_cloud_dir_meta(&root_meta) {
            return Ok(ScanOutcome::incomplete(0, 0, 0));
        }

        let mut stack = vec![(root.to_path_buf(), 0usize)];
        let mut bytes: u64 = 0;
        let mut files: u64 = 0;
        let mut unreadable_dirs: u64 = 0;
        let mut cloud_only_files: u64 = 0;
        let mut entries_seen: u64 = 0;
        let mut overflowed = false;
        let mut saw_unsafe_dir = false;

        while let Some((dir, depth)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            if started.elapsed() >= budget.max_duration {
                return Ok(ScanOutcome::incomplete(
                    files,
                    unreadable_dirs,
                    cloud_only_files,
                ));
            }

            let read_dir = match fs::read_dir(&dir) {
                Ok(iter) => iter,
                Err(_) => {
                    unreadable_dirs = unreadable_dirs.saturating_add(1);
                    continue;
                }
            };

            for entry_res in read_dir {
                entries_seen = entries_seen.saturating_add(1);
                if entries_seen % check_every == 0 {
                    if cancel.is_cancelled() {
                        return Err(CoreError::Cancelled);
                    }
                    if started.elapsed() >= budget.max_duration {
                        return Ok(ScanOutcome::incomplete(
                            files,
                            unreadable_dirs,
                            cloud_only_files,
                        ));
                    }
                }
                if entries_seen > budget.max_entries {
                    return Ok(ScanOutcome::incomplete(
                        files,
                        unreadable_dirs,
                        cloud_only_files,
                    ));
                }

                let entry = match entry_res {
                    Ok(item) => item,
                    Err(_) => {
                        unreadable_dirs = unreadable_dirs.saturating_add(1);
                        continue;
                    }
                };

                // `fs::symlink_metadata` opens a metadata-only handle (no read/write access) so
                // NTFS reports current sizes instead of lazily updated directory-entry sizes,
                // without following symlinks or junctions.
                let meta = match fs::symlink_metadata(entry.path()) {
                    Ok(m) => m,
                    Err(_) => {
                        unreadable_dirs = unreadable_dirs.saturating_add(1);
                        continue;
                    }
                };

                if is_reparse_or_symlink(&meta) {
                    continue;
                }

                if meta.is_dir() {
                    if is_unsafe_cloud_dir_meta(&meta) || depth >= MAX_SCAN_DEPTH {
                        saw_unsafe_dir = true;
                        continue;
                    }
                    stack.push((entry.path(), depth + 1));
                } else if meta.is_file() {
                    if is_cloud_only(&meta) {
                        cloud_only_files = cloud_only_files.saturating_add(1);
                    } else {
                        files = files.saturating_add(1);
                        match bytes.checked_add(meta.len()) {
                            Some(sum) => bytes = sum,
                            None => overflowed = true,
                        }
                    }
                }
            }
        }

        if unreadable_dirs == 0
            && !overflowed
            && !saw_unsafe_dir
            && files <= MAX_ELAPSED_MS
            && cloud_only_files <= MAX_ELAPSED_MS
        {
            Ok(ScanOutcome {
                bytes: Some(bytes),
                files,
                unreadable_dirs: 0,
                cloud_only_files,
                complete: true,
            })
        } else {
            Ok(ScanOutcome::incomplete(
                files,
                unreadable_dirs,
                cloud_only_files,
            ))
        }
    }
}

fn normalize_canonical_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let mut normalized = if cfg!(windows) {
        stripped.replace('/', "\\").to_lowercase()
    } else {
        stripped.to_string()
    };
    let sep = if cfg!(windows) { '\\' } else { '/' };
    while normalized.len() > 1 && normalized.ends_with(sep) {
        // Keep Windows drive root like `c:\` intact.
        if cfg!(windows) && normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
            break;
        }
        normalized.pop();
    }
    normalized
}

fn keys_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let a_prefix = if a.ends_with(sep) {
        a.to_string()
    } else {
        format!("{a}{sep}")
    };
    let b_prefix = if b.ends_with(sep) {
        b.to_string()
    } else {
        format!("{b}{sep}")
    };
    a.starts_with(&b_prefix) || b.starts_with(&a_prefix)
}

fn derive_label(original: &Path, canonical: &Path) -> String {
    let base = original
        .file_name()
        .or_else(|| canonical.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '\0'))
        .take(MAX_FOLDER_LABEL_CHARS)
        .collect();

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = "Folder".to_string();
    }
    if validate_folder_label(&cleaned).is_err() {
        "Folder".to_string()
    } else {
        cleaned
    }
}

/// Validates up to 8 watched folder paths against `expected_volume_id` and rejects overlaps.
///
/// The volume-lookup closure is injected so validation rules are unit-testable on every OS.
pub fn validate_watched_folders<F>(
    raw_paths: &[PathBuf],
    expected_volume_id: &VolumeId,
    mut volume_of: F,
) -> Result<Vec<ValidatedFolder>, CoreError>
where
    F: FnMut(&Path) -> Option<VolumeId>,
{
    if raw_paths.len() > MAX_FOLDERS {
        return Err(CoreError::TooManyFolders);
    }

    let mut validated: Vec<ValidatedFolder> = Vec::with_capacity(raw_paths.len());
    for raw_path in raw_paths {
        if raw_path.as_os_str().is_empty() {
            return Err(CoreError::FolderUnreadable);
        }
        let meta = fs::symlink_metadata(raw_path).map_err(|_| CoreError::FolderUnreadable)?;
        if !meta.is_dir() || is_reparse_or_symlink(&meta) || is_unsafe_cloud_dir_meta(&meta) {
            return Err(CoreError::FolderUnreadable);
        }
        let canonical = fs::canonicalize(raw_path).map_err(|_| CoreError::FolderUnreadable)?;
        let Some(folder_vol) = volume_of(&canonical) else {
            return Err(CoreError::FolderNotOnDrive);
        };
        if folder_vol != *expected_volume_id {
            return Err(CoreError::FolderNotOnDrive);
        }

        let key = normalize_canonical_key(&canonical);
        for existing in &validated {
            if keys_overlap(&existing.canonical_key, &key) {
                return Err(CoreError::FoldersOverlap);
            }
        }

        validated.push(ValidatedFolder {
            label: derive_label(raw_path, &canonical),
            path: canonical,
            canonical_key: key,
        });
    }
    Ok(validated)
}

/// Validates watched folders for a local fixed drive using the platform volume identity lookup.
pub fn validate_folders_for_drive(
    drive: crate::model::DriveLetter,
    raw_paths: &[PathBuf],
) -> Result<Vec<ValidatedFolder>, CoreError> {
    if raw_paths.len() > MAX_FOLDERS {
        return Err(CoreError::TooManyFolders);
    }
    if raw_paths.is_empty() {
        return Ok(Vec::new());
    }
    let Some(drive_vol) = crate::platform::drive_volume_id(drive) else {
        return Err(CoreError::NotFixedDrive);
    };
    validate_watched_folders(raw_paths, &drive_vol, crate::platform::volume_id_for_path)
}

type SchedulerOutput = (Vec<Vec<FolderObservation>>, Vec<Option<u64>>);

struct ScanBatchResponse {
    observations: Vec<FolderObservation>,
    union_bytes: Option<u64>,
    terminal_error: Option<CoreError>,
}

fn is_terminal_scan_error(err: CoreError) -> bool {
    matches!(
        err,
        CoreError::VolumeChanged | CoreError::NotFixedDrive | CoreError::UnsupportedFilesystem
    )
}

/// Single dedicated scanner worker thread decoupled from volume sampling.
pub(crate) struct FolderScheduler {
    folder_count: usize,
    req_tx: Option<mpsc::Sender<u64>>,
    resp_rx: mpsc::Receiver<ScanBatchResponse>,
    worker_cancel: CancelToken,
    in_flight: bool,
    abandoned: bool,
    terminal_error: Option<CoreError>,
    batch_seq: u64,
    per_batch_timeout: Duration,
    last_finished_ms: Vec<u64>,
    observations: Vec<Vec<FolderObservation>>,
    watched_allocated_bytes: Vec<Option<u64>>,
}

impl FolderScheduler {
    pub(crate) fn spawn<S>(
        paths: Vec<PathBuf>,
        scanner: S,
        budget: ScanBudget,
        clock_ms: std::sync::Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self
    where
        S: FolderScanner,
    {
        Self::spawn_batch(
            paths,
            LegacySingleFolderAdapter { inner: scanner },
            budget,
            clock_ms,
        )
    }

    pub(crate) fn spawn_batch<S>(
        paths: Vec<PathBuf>,
        scanner: S,
        budget: ScanBudget,
        clock_ms: std::sync::Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self
    where
        S: BatchFolderScanner,
    {
        let folder_count = paths.len();
        let (req_tx, req_rx) = mpsc::channel::<u64>();
        let (resp_tx, resp_rx) = mpsc::channel::<ScanBatchResponse>();
        let worker_cancel = CancelToken::new();
        let thread_cancel = worker_cancel.clone();

        let timeout_mult = u32::try_from(folder_count.max(1)).unwrap_or(1);
        let per_batch_timeout = budget
            .max_duration
            .saturating_mul(timeout_mult)
            .saturating_add(Duration::from_secs(5));

        let spawned = thread::Builder::new()
            .name("whatgrew-folder-scanner".to_string())
            .spawn(move || {
                let mut inner_scanner = scanner;
                while let Ok(_batch_id) = req_rx.recv() {
                    if thread_cancel.is_cancelled() {
                        break;
                    }
                    let response = match inner_scanner.scan_batch(
                        &paths,
                        budget,
                        &thread_cancel,
                        clock_ms.as_ref(),
                    ) {
                        Ok(batch) => ScanBatchResponse {
                            observations: batch.observations,
                            union_bytes: batch.union_bytes,
                            terminal_error: None,
                        },
                        Err(CoreError::Cancelled) => break,
                        Err(err) if is_terminal_scan_error(err) => {
                            let _ = resp_tx.send(ScanBatchResponse {
                                observations: Vec::new(),
                                union_bytes: None,
                                terminal_error: Some(err),
                            });
                            break;
                        }
                        Err(_) => {
                            let at = clock_ms().min(MAX_ELAPSED_MS);
                            ScanBatchResponse {
                                observations: paths
                                    .iter()
                                    .map(|_| FolderObservation {
                                        started_ms: at,
                                        finished_ms: at,
                                        bytes: None,
                                        files: 0,
                                        unreadable_dirs: 0,
                                        cloud_only_files: 0,
                                        complete: false,
                                    })
                                    .collect(),
                                union_bytes: None,
                                terminal_error: None,
                            }
                        }
                    };
                    if resp_tx.send(response).is_err() {
                        break;
                    }
                }
            });

        let (req_tx, abandoned) = match spawned {
            Ok(_) => (Some(req_tx), false),
            Err(_) => (None, true),
        };

        Self {
            folder_count,
            req_tx,
            resp_rx,
            worker_cancel,
            in_flight: false,
            abandoned,
            terminal_error: None,
            batch_seq: 0,
            per_batch_timeout,
            last_finished_ms: vec![0u64; folder_count],
            observations: vec![Vec::new(); folder_count],
            watched_allocated_bytes: Vec::new(),
        }
    }

    pub(crate) fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    pub(crate) fn trigger(&mut self, status: &mut dyn ScanStatusObserver) -> bool {
        if self.in_flight || self.abandoned {
            return false;
        }
        let Some(tx) = self.req_tx.as_ref() else {
            self.abandoned = true;
            return false;
        };
        self.batch_seq = self.batch_seq.wrapping_add(1);
        if tx.send(self.batch_seq).is_err() {
            self.abandoned = true;
            return false;
        }
        self.in_flight = true;
        status.on_scan_state(true, false);
        true
    }

    fn record_batch(&mut self, mut batch: Vec<FolderObservation>, union_bytes: Option<u64>) {
        if batch.len() != self.folder_count {
            self.record_incomplete_batch(0);
            return;
        }
        let all_complete = batch.iter().all(|obs| obs.complete);
        for (idx, mut obs) in batch.drain(..).enumerate() {
            let floor = self.last_finished_ms[idx];
            if obs.started_ms < floor {
                obs.started_ms = floor;
            }
            if obs.finished_ms < obs.started_ms {
                obs.finished_ms = obs.started_ms;
            }
            self.last_finished_ms[idx] = obs.finished_ms;
            self.observations[idx].push(obs);
        }
        self.watched_allocated_bytes
            .push(if all_complete { union_bytes } else { None });
    }

    fn record_incomplete_batch(&mut self, timestamp_ms: u64) {
        let clamped = timestamp_ms.min(MAX_ELAPSED_MS);
        for idx in 0..self.folder_count {
            let at = clamped.max(self.last_finished_ms[idx]);
            self.last_finished_ms[idx] = at;
            self.observations[idx].push(FolderObservation {
                started_ms: at,
                finished_ms: at,
                bytes: None,
                files: 0,
                // Do not manufacture unreadable_dirs for non-directory failures (timeout,
                // worker loss, drive loss, identity change, or wall-clock jump).
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: false,
            });
        }
        self.watched_allocated_bytes.push(None);
    }

    /// Non-blocking poll so volume sampling timing is never delayed by folder scans.
    ///
    /// Propagates terminal target errors (such as `VolumeChanged`) instead of folding
    /// them into incomplete folder observations.
    pub(crate) fn poll_completed(
        &mut self,
        status: &mut dyn ScanStatusObserver,
    ) -> Result<(), CoreError> {
        if let Some(err) = self.terminal_error {
            status.on_scan_state(false, false);
            return Err(err);
        }
        if !self.in_flight {
            return Ok(());
        }
        match self.resp_rx.try_recv() {
            Ok(resp) => {
                self.in_flight = false;
                if let Some(err) = resp.terminal_error {
                    self.abandoned = true;
                    self.terminal_error = Some(err);
                    self.worker_cancel.cancel();
                    self.req_tx.take();
                    status.on_scan_state(false, false);
                    return Err(err);
                }
                self.record_batch(resp.observations, resp.union_bytes);
                status.on_scan_state(false, false);
                Ok(())
            }
            Err(mpsc::TryRecvError::Empty) => Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.in_flight = false;
                self.abandoned = true;
                self.record_incomplete_batch(0);
                status.on_scan_state(false, false);
                Ok(())
            }
        }
    }

    fn wait_in_flight(
        &mut self,
        cancel: &dyn Cancellation,
        fallback_ms: u64,
    ) -> Result<(), CoreError> {
        const SLICE: Duration = Duration::from_millis(50);
        if let Some(err) = self.terminal_error {
            return Err(if cancel.is_cancelled() {
                CoreError::Cancelled
            } else {
                err
            });
        }
        if !self.in_flight {
            return Ok(());
        }
        let started = Instant::now();
        loop {
            if cancel.is_cancelled() {
                self.worker_cancel.cancel();
                self.abandoned = true;
                self.in_flight = false;
                return Err(CoreError::Cancelled);
            }
            let remaining = self.per_batch_timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                self.worker_cancel.cancel();
                self.abandoned = true;
                self.in_flight = false;
                self.record_incomplete_batch(fallback_ms);
                return Ok(());
            }
            match self.resp_rx.recv_timeout(remaining.min(SLICE)) {
                Ok(resp) => {
                    self.in_flight = false;
                    if let Some(err) = resp.terminal_error {
                        self.abandoned = true;
                        self.terminal_error = Some(err);
                        self.worker_cancel.cancel();
                        self.req_tx.take();
                        return Err(if cancel.is_cancelled() {
                            CoreError::Cancelled
                        } else {
                            err
                        });
                    }
                    self.record_batch(resp.observations, resp.union_bytes);
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.in_flight = false;
                    self.abandoned = true;
                    self.record_incomplete_batch(fallback_ms);
                    return Ok(());
                }
            }
        }
    }

    /// Waits for any in-flight scan, runs the end scan within budget, and returns all observations
    /// plus per-batch union allocation totals.
    pub(crate) fn finish(
        mut self,
        cancel: &dyn Cancellation,
        fallback_ms: u64,
        status: &mut dyn ScanStatusObserver,
    ) -> Result<SchedulerOutput, CoreError> {
        status.on_scan_state(true, true);
        let result = (|| -> Result<SchedulerOutput, CoreError> {
            self.wait_in_flight(cancel, fallback_ms)?;
            if cancel.is_cancelled() {
                self.worker_cancel.cancel();
                return Err(CoreError::Cancelled);
            }
            if !self.abandoned {
                let mut silent = NoScanStatus;
                if self.trigger(&mut silent) {
                    self.wait_in_flight(cancel, fallback_ms)?;
                }
            } else if self.observations.iter().all(|v| v.is_empty()) {
                self.record_incomplete_batch(fallback_ms);
            }
            Ok((
                std::mem::take(&mut self.observations),
                std::mem::take(&mut self.watched_allocated_bytes),
            ))
        })();
        status.on_scan_state(false, false);
        result
    }

    /// Cancels any in-flight scan without starting an end scan and appends one incomplete
    /// observation per folder at `timestamp_ms`.
    pub(crate) fn abort_and_append_incomplete(
        mut self,
        timestamp_ms: u64,
        status: &mut dyn ScanStatusObserver,
    ) -> SchedulerOutput {
        self.worker_cancel.cancel();
        self.abandoned = true;
        self.in_flight = false;
        self.req_tx.take();
        self.record_incomplete_batch(timestamp_ms);
        status.on_scan_state(false, false);
        (
            std::mem::take(&mut self.observations),
            std::mem::take(&mut self.watched_allocated_bytes),
        )
    }

    pub(crate) fn cancel_now(&mut self) {
        self.worker_cancel.cancel();
        self.abandoned = true;
    }
}

impl Drop for FolderScheduler {
    fn drop(&mut self) {
        self.worker_cancel.cancel();
        self.req_tx.take();
    }
}

struct NoScanStatus;

impl ScanStatusObserver for NoScanStatus {
    fn on_scan_state(&mut self, _active: bool, _finishing: bool) {}
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "whatgrew_m3_test_{}_{}_{tag}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cloud_only_attribute_bits_are_classified_correctly() {
        assert!(is_cloud_only_attributes(
            0x0040_0000,
            AttrSource::DirectoryEntry
        ));
        assert!(is_cloud_only_attributes(
            0x0004_0000,
            AttrSource::DirectoryEntry
        ));
        assert!(is_cloud_only_attributes(0x1000, AttrSource::DirectoryEntry));
        assert!(is_cloud_only_attributes(
            0x0040_0020,
            AttrSource::DirectoryEntry
        ));
        // 0x40000 means FILE_ATTRIBUTE_EA on FileBasicInfo — must NOT be treated as recall-on-open!
        assert!(!is_cloud_only_attributes(
            0x0004_0000,
            AttrSource::FileBasicInfo
        ));
        assert!(is_cloud_only_attributes(
            0x0040_0000,
            AttrSource::FileBasicInfo
        ));
        assert!(is_cloud_only_attributes(0x1000, AttrSource::FileBasicInfo));
        assert!(!is_cloud_only_attributes(0x20, AttrSource::DirectoryEntry));
        assert!(!is_cloud_only_attributes(0x00, AttrSource::DirectoryEntry));
    }

    #[test]
    fn fs_scanner_sums_nested_tree_and_respects_entry_budget() {
        let root = make_temp_dir("nested");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join("a.bin"), vec![1u8; 100]).unwrap();
        fs::write(sub.join("b.bin"), vec![2u8; 250]).unwrap();

        let mut scanner = FsFolderScanner;
        let cancel = CancelToken::new();
        let outcome = scanner
            .scan_folder(&root, ScanBudget::default(), &cancel)
            .unwrap();
        assert!(outcome.complete);
        assert_eq!(outcome.bytes, Some(350));
        assert_eq!(outcome.files, 2);
        assert_eq!(outcome.unreadable_dirs, 0);
        assert_eq!(outcome.cloud_only_files, 0);

        let tight = ScanBudget {
            max_entries: 1,
            max_duration: Duration::from_secs(10),
            cancel_check_interval: 1,
        };
        let limited = scanner.scan_folder(&root, tight, &cancel).unwrap();
        assert!(!limited.complete);
        assert_eq!(limited.bytes, None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_scanner_does_not_follow_junction_or_symlink() {
        let base = make_temp_dir("reparse");
        let watched = base.join("watched");
        let outside = base.join("outside");
        fs::create_dir_all(&watched).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(watched.join("inside.bin"), vec![0u8; 120]).unwrap();
        fs::write(outside.join("secret.bin"), vec![0u8; 5_000]).unwrap();

        let link = watched.join("linked");
        #[cfg(windows)]
        let created = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        #[cfg(not(windows))]
        let created = std::os::unix::fs::symlink(&outside, &link).is_ok();

        assert!(created, "expected junction or symlink creation to succeed");

        let mut scanner = FsFolderScanner;
        let cancel = CancelToken::new();
        let outcome = scanner
            .scan_folder(&watched, ScanBudget::default(), &cancel)
            .unwrap();
        assert!(outcome.complete);
        assert_eq!(outcome.bytes, Some(120));
        assert_eq!(outcome.files, 1);

        // Passing a reparse point itself as a watched folder must be rejected.
        let vol = VolumeId::new(r"\\?\Volume{test}\").unwrap();
        assert_eq!(
            validate_watched_folders(std::slice::from_ref(&link), &vol, |_| Some(vol.clone())),
            Err(CoreError::FolderUnreadable)
        );

        #[cfg(windows)]
        let _ = fs::remove_dir(&link);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validates_overlap_non_overlap_prefix_volume_and_count() {
        let base = make_temp_dir("validate");
        let foo = base.join("foo");
        let foo_child = foo.join("child");
        let foo2 = base.join("foo2");
        fs::create_dir_all(&foo_child).unwrap();
        fs::create_dir_all(&foo2).unwrap();

        let vol_a = VolumeId::new(r"\\?\Volume{aaaa}\").unwrap();
        let vol_b = VolumeId::new(r"\\?\Volume{bbbb}\").unwrap();

        // Siblings with shared prefix ("foo" and "foo2") do NOT overlap.
        let ok = validate_watched_folders(&[foo.clone(), foo2.clone()], &vol_a, |_| {
            Some(vol_a.clone())
        })
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].label, "foo");
        assert_eq!(ok[1].label, "foo2");
        // Debug redacts real path.
        let dbg = format!("{:?}", ok[0]);
        assert!(!dbg.contains("whatgrew_m3_test"));

        // Parent + child overlaps.
        assert_eq!(
            validate_watched_folders(&[foo.clone(), foo_child.clone()], &vol_a, |_| {
                Some(vol_a.clone())
            }),
            Err(CoreError::FoldersOverlap)
        );

        // Same directory twice overlaps.
        assert_eq!(
            validate_watched_folders(&[foo.clone(), foo.clone()], &vol_a, |_| {
                Some(vol_a.clone())
            }),
            Err(CoreError::FoldersOverlap)
        );

        // Different volume rejected.
        assert_eq!(
            validate_watched_folders(std::slice::from_ref(&foo), &vol_a, |_| Some(vol_b.clone())),
            Err(CoreError::FolderNotOnDrive)
        );

        // More than 8 folders rejected.
        let nine: Vec<PathBuf> = (0..9).map(|i| base.join(format!("d{i}"))).collect();
        assert_eq!(
            validate_watched_folders(&nine, &vol_a, |_| Some(vol_a.clone())),
            Err(CoreError::TooManyFolders)
        );

        // Nonexistent path rejected.
        assert_eq!(
            validate_watched_folders(&[base.join("missing")], &vol_a, |_| Some(vol_a.clone())),
            Err(CoreError::FolderUnreadable)
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn fs_scanner_counts_unreadable_directory_when_acl_denies_access() {
        let base = make_temp_dir("acl");
        let locked = base.join("locked");
        fs::create_dir_all(&locked).unwrap();
        let whoami = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").unwrap_or_default()
        );
        let deny = std::process::Command::new("icacls")
            .args([
                &*locked.to_string_lossy(),
                "/deny",
                &format!("{whoami}:(R)"),
            ])
            .output();
        let denied_ok = deny.map(|o| o.status.success()).unwrap_or(false);
        if denied_ok && fs::read_dir(&locked).is_err() {
            let mut scanner = FsFolderScanner;
            let cancel = CancelToken::new();
            let outcome = scanner
                .scan_folder(&base, ScanBudget::default(), &cancel)
                .unwrap();
            assert!(!outcome.complete);
            assert_eq!(outcome.bytes, None);
            assert!(outcome.unreadable_dirs >= 1);
        }
        let _ = std::process::Command::new("icacls")
            .args([&*locked.to_string_lossy(), "/reset"])
            .output();
        let _ = fs::remove_dir_all(&base);
    }

    struct FakeFolderFs {
        roots: HashMap<PathBuf, Result<EntryKind, RootProbeError>>,
        dirs: HashMap<PathBuf, Result<Vec<Result<DirEntryMeta, DirReadError>>, DirReadError>>,
        files: HashMap<PathBuf, Result<LocalFileProbe, FileProbeError>>,
    }

    impl FolderFs for FakeFolderFs {
        fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError> {
            self.roots
                .get(root)
                .cloned()
                .unwrap_or(Err(RootProbeError::InvalidOrSkipped))
        }

        fn list_dir(
            &mut self,
            dir: &Path,
        ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>
        {
            let entries = self
                .dirs
                .get(dir)
                .cloned()
                .unwrap_or(Err(DirReadError::Failed))?;
            Ok(Box::new(entries.into_iter()))
        }

        fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError> {
            self.files
                .get(path)
                .cloned()
                .unwrap_or(Err(FileProbeError::Failed))
        }
    }

    fn local_entry(path: PathBuf) -> Result<DirEntryMeta, DirReadError> {
        Ok(DirEntryMeta {
            path,
            info: EntryInfo {
                attrs: 0x20,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: None,
                is_dir: false,
                is_file: true,
                is_symlink: false,
            },
        })
    }

    #[test]
    fn classify_entry_distinguishes_cloud_tags_redirects_and_ea_source() {
        assert!(is_cloud_reparse_tag(IO_REPARSE_TAG_CLOUD));
        assert!(is_cloud_reparse_tag(0x9000_F01A));
        assert!(!is_cloud_reparse_tag(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(!is_cloud_reparse_tag(IO_REPARSE_TAG_SYMLINK));
        assert!(!is_cloud_reparse_tag(0x8000_0099)); // unknown non-cloud tag

        // Cloud directory descended, junction directory skipped, unknown reparse dir skipped.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::Directory
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_MOUNT_POINT),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::SkipRedirect
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(0x8000_0099),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::SkipRedirect
        );
        // Online-only OneDrive placeholder with REPARSE_POINT + CLOUD tag + RECALL_ON_DATA_ACCESS.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(0x9000_201A),
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::CloudOnlyFile
        );
        // Hydrated OneDrive file keeps CLOUD tag without recall/offline bits -> LocalFile.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_REPARSE_POINT | 0x20,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::LocalFile
        );
        // Unknown reparse file tag or missing tag -> SkipRedirect.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: None,
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::SkipRedirect
        );
        // 0x40000 under FileBasicInfo is EA (local file), under DirectoryEntry is RECALL_ON_OPEN.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_RECALL_ON_OPEN,
                attr_source: AttrSource::FileBasicInfo,
                reparse_tag: None,
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::LocalFile
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_RECALL_ON_OPEN,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: None,
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::CloudOnlyFile
        );
    }

    #[test]
    fn cloud_directory_flags_are_never_classified_as_traversable_or_enumerated() {
        let dir_flags = [
            ("OFFLINE", FILE_ATTRIBUTE_OFFLINE),
            (
                "RECALL_ON_DATA_ACCESS",
                FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            ),
            ("RECALL_ON_OPEN", FILE_ATTRIBUTE_RECALL_ON_OPEN),
        ];

        for (label, flag) in dir_flags {
            let cloud_dir = classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | flag,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            });
            assert_eq!(
                cloud_dir,
                EntryKind::UnsafeDirectory,
                "cloud reparse dir with {label} must not be queued for enumeration"
            );

            let plain_dir = classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | flag,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: None,
                is_dir: true,
                is_file: false,
                is_symlink: false,
            });
            assert_eq!(
                plain_dir,
                EntryKind::UnsafeDirectory,
                "plain dir with {label} must not be queued for enumeration"
            );

            let basic_info_kind = classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | flag,
                attr_source: AttrSource::FileBasicInfo,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            });
            if flag == FILE_ATTRIBUTE_RECALL_ON_OPEN {
                assert_eq!(basic_info_kind, EntryKind::Directory);
            } else {
                assert_eq!(
                    basic_info_kind,
                    EntryKind::UnsafeDirectory,
                    "FileBasicInfo cloud dir with {label} must not be traversable"
                );
            }
        }

        // Preserve locally available cloud directories, unknown reparse tags, junctions,
        // symlinks, and cloud-only file exclusions.
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::Directory
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(0x8000_9999),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::SkipRedirect
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_MOUNT_POINT),
                is_dir: true,
                is_file: false,
                is_symlink: false,
            }),
            EntryKind::SkipRedirect
        );
        assert_eq!(
            classify_entry(&EntryInfo {
                attrs: FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                attr_source: AttrSource::DirectoryEntry,
                reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }),
            EntryKind::CloudOnlyFile
        );
    }

    #[test]
    fn spy_never_enumerates_unsafe_cloud_directories_or_changed_states() {
        struct SpyCloudFs {
            listed: Vec<PathBuf>,
            unsafe_probe_paths: HashSet<PathBuf>,
            entries: HashMap<PathBuf, Vec<DirEntryMeta>>,
            files: HashMap<PathBuf, u64>,
        }

        impl FolderFs for SpyCloudFs {
            fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError> {
                if self.unsafe_probe_paths.contains(root) {
                    Ok(classify_entry(&EntryInfo {
                        attrs: FILE_ATTRIBUTE_DIRECTORY
                            | FILE_ATTRIBUTE_REPARSE_POINT
                            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                        attr_source: AttrSource::FileBasicInfo,
                        reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                        is_dir: true,
                        is_file: false,
                        is_symlink: false,
                    }))
                } else {
                    Ok(EntryKind::Directory)
                }
            }

            fn list_dir(
                &mut self,
                dir: &Path,
            ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>
            {
                self.listed.push(dir.to_path_buf());
                let items = self.entries.get(dir).cloned().unwrap_or_default();
                Ok(Box::new(items.into_iter().map(Ok)))
            }

            fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError> {
                let Some(&alloc) = self.files.get(path) else {
                    return Err(FileProbeError::Failed);
                };
                Ok(LocalFileProbe::Measured {
                    allocation_bytes: alloc,
                    number_of_links: 1,
                    file_id: None,
                })
            }
        }

        let root_with_nested = PathBuf::from("root_nested");
        let unsafe_child = root_with_nested.join("cloud_placeholder_dir");
        let changed_child = root_with_nested.join("flipped_dir");
        let sibling_cloud_file = root_with_nested.join("online.doc");
        let sibling_local_file = root_with_nested.join("local.bin");
        let root_unsafe = PathBuf::from("root_unsafe");
        let root_healthy = PathBuf::from("root_healthy");
        let healthy_file = root_healthy.join("ok.bin");

        let mut entries = HashMap::new();
        entries.insert(
            root_with_nested.clone(),
            vec![
                DirEntryMeta {
                    path: unsafe_child.clone(),
                    info: EntryInfo {
                        attrs: FILE_ATTRIBUTE_DIRECTORY
                            | FILE_ATTRIBUTE_REPARSE_POINT
                            | FILE_ATTRIBUTE_RECALL_ON_OPEN,
                        attr_source: AttrSource::DirectoryEntry,
                        reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                        is_dir: true,
                        is_file: false,
                        is_symlink: false,
                    },
                },
                DirEntryMeta {
                    path: changed_child.clone(),
                    info: EntryInfo {
                        attrs: FILE_ATTRIBUTE_DIRECTORY,
                        attr_source: AttrSource::DirectoryEntry,
                        reparse_tag: None,
                        is_dir: true,
                        is_file: false,
                        is_symlink: false,
                    },
                },
                DirEntryMeta {
                    path: sibling_cloud_file.clone(),
                    info: EntryInfo {
                        attrs: FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE,
                        attr_source: AttrSource::DirectoryEntry,
                        reparse_tag: Some(IO_REPARSE_TAG_CLOUD),
                        is_dir: false,
                        is_file: true,
                        is_symlink: false,
                    },
                },
                DirEntryMeta {
                    path: sibling_local_file.clone(),
                    info: EntryInfo {
                        attrs: 0x20,
                        attr_source: AttrSource::DirectoryEntry,
                        reparse_tag: None,
                        is_dir: false,
                        is_file: true,
                        is_symlink: false,
                    },
                },
            ],
        );
        entries.insert(
            root_healthy.clone(),
            vec![DirEntryMeta {
                path: healthy_file.clone(),
                info: EntryInfo {
                    attrs: 0x20,
                    attr_source: AttrSource::DirectoryEntry,
                    reparse_tag: None,
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                },
            }],
        );
        let mut files = HashMap::new();
        files.insert(sibling_local_file, 4096);
        files.insert(healthy_file, 8192);
        let mut unsafe_probe_paths = HashSet::new();
        unsafe_probe_paths.insert(root_unsafe.clone());
        unsafe_probe_paths.insert(changed_child.clone());

        let mut spy = SpyCloudFs {
            listed: Vec::new(),
            unsafe_probe_paths,
            entries,
            files,
        };
        let cancel = CancelToken::new();
        let outcome = scan_batch_with_fs(
            &mut spy,
            &[
                root_with_nested.clone(),
                root_unsafe.clone(),
                root_healthy.clone(),
            ],
            ScanBudget::default(),
            100,
            &cancel,
            &|| 10,
        )
        .unwrap();

        assert!(
            !spy.listed.contains(&unsafe_child),
            "unsafe cloud child must never be enumerated"
        );
        assert!(
            !spy.listed.contains(&changed_child),
            "child that changed into an unsafe cloud dir must never be enumerated"
        );
        assert!(
            !spy.listed.contains(&root_unsafe),
            "unsafe cloud root must never be enumerated"
        );
        assert!(spy.listed.contains(&root_with_nested));
        assert!(spy.listed.contains(&root_healthy));

        assert!(!outcome.observations[0].complete);
        assert_eq!(outcome.observations[0].bytes, None);
        assert_eq!(outcome.observations[0].unreadable_dirs, 0);
        assert_eq!(outcome.observations[0].cloud_only_files, 1);

        assert!(!outcome.observations[1].complete);
        assert_eq!(outcome.observations[1].bytes, None);
        assert_eq!(outcome.observations[1].unreadable_dirs, 0);
        assert_eq!(outcome.observations[1].cloud_only_files, 0);

        assert!(outcome.observations[2].complete);
        assert_eq!(outcome.observations[2].bytes, Some(8192));
        assert_eq!(outcome.observations[2].files, 1);
        assert_eq!(outcome.union_bytes, None);
    }

    #[test]
    fn batch_dedup_handles_shared_links_volumes_zero_alloc_and_errors() {
        let id_shared = FileIdentity::new(100, 1);
        let id_same_vol_b = FileIdentity::new(200, 1); // same 128-bit ID on different volume serial
        let id_dbg = format!("{id_shared:?}");
        assert!(!id_dbg.contains("100"));
        assert!(!id_dbg.contains("1"));

        let ra = PathBuf::from("root-a");
        let rb = PathBuf::from("root-b");
        let a1 = ra.join("link1");
        let a2 = ra.join("dup_in_a");
        let a_zero = ra.join("zero");
        let b1 = rb.join("link2");
        let b_other_vol = rb.join("other_vol_same_id");

        let make_fs = || FakeFolderFs {
            roots: HashMap::from([
                (ra.clone(), Ok(EntryKind::Directory)),
                (rb.clone(), Ok(EntryKind::Directory)),
            ]),
            dirs: HashMap::from([
                (
                    ra.clone(),
                    Ok(vec![
                        local_entry(a1.clone()),
                        local_entry(a2.clone()),
                        local_entry(a_zero.clone()),
                    ]),
                ),
                (
                    rb.clone(),
                    Ok(vec![
                        local_entry(b1.clone()),
                        local_entry(b_other_vol.clone()),
                    ]),
                ),
            ]),
            files: HashMap::from([
                (
                    a1.clone(),
                    Ok(LocalFileProbe::Measured {
                        allocation_bytes: 4_096,
                        number_of_links: 3,
                        file_id: Some(id_shared),
                    }),
                ),
                (
                    a2.clone(),
                    Ok(LocalFileProbe::Measured {
                        allocation_bytes: 4_096,
                        number_of_links: 3,
                        file_id: Some(id_shared),
                    }),
                ),
                (
                    a_zero.clone(),
                    Ok(LocalFileProbe::Measured {
                        allocation_bytes: 0,
                        number_of_links: 1,
                        file_id: None,
                    }),
                ),
                (
                    b1.clone(),
                    Ok(LocalFileProbe::Measured {
                        allocation_bytes: 4_096,
                        number_of_links: 3,
                        file_id: Some(id_shared),
                    }),
                ),
                (
                    b_other_vol.clone(),
                    Ok(LocalFileProbe::Measured {
                        allocation_bytes: 8_192,
                        number_of_links: 2,
                        file_id: Some(id_same_vol_b),
                    }),
                ),
            ]),
        };

        let cancel = CancelToken::new();
        let ab = scan_batch_with_fs(
            &mut make_fs(),
            &[ra.clone(), rb.clone()],
            ScanBudget::default(),
            100,
            &cancel,
            &|| 10,
        )
        .unwrap();
        assert_eq!(ab.observations[0].bytes, Some(4_096));
        assert_eq!(ab.observations[0].files, 2); // 1 shared link (deduped) + 1 valid zero-alloc file
        assert_eq!(ab.observations[1].bytes, Some(12_288)); // 4096 + 8192 (different volume serial)
        assert_eq!(ab.observations[1].files, 2);
        assert_eq!(ab.union_bytes, Some(12_288)); // 4096 counted once + 8192

        // Reversed root order produces identical union.
        let ba = scan_batch_with_fs(
            &mut make_fs(),
            &[rb.clone(), ra.clone()],
            ScanBudget::default(),
            100,
            &cancel,
            &|| 10,
        )
        .unwrap();
        assert_eq!(ba.union_bytes, Some(12_288));

        // Inconsistent allocation for same identity within batch -> incomplete with unreadable_dirs=0.
        let mut inc_fs = make_fs();
        inc_fs.files.insert(
            b1.clone(),
            Ok(LocalFileProbe::Measured {
                allocation_bytes: 8_192,
                number_of_links: 3,
                file_id: Some(id_shared),
            }),
        );
        let inc_res = scan_batch_with_fs(
            &mut inc_fs,
            &[ra.clone(), rb.clone()],
            ScanBudget::default(),
            100,
            &cancel,
            &|| 10,
        )
        .unwrap();
        assert!(inc_res.observations[0].complete);
        assert!(!inc_res.observations[1].complete);
        assert_eq!(inc_res.observations[1].unreadable_dirs, 0);
        assert_eq!(inc_res.union_bytes, None);

        // Exhausted dedup budget -> incomplete with unreadable_dirs=0 and union=None.
        let budget_res = scan_batch_with_fs(
            &mut make_fs(),
            &[ra.clone(), rb.clone()],
            ScanBudget::default(),
            1,
            &cancel,
            &|| 10,
        )
        .unwrap();
        assert!(!budget_res.observations[1].complete);
        assert_eq!(budget_res.observations[1].unreadable_dirs, 0);
        assert_eq!(budget_res.union_bytes, None);

        // File metadata failure -> incomplete with unreadable_dirs=0 and union=None.
        let mut meta_fail_fs = make_fs();
        meta_fail_fs
            .files
            .insert(a_zero.clone(), Err(FileProbeError::Failed));
        let meta_res = scan_batch_with_fs(
            &mut meta_fail_fs,
            &[ra.clone(), rb.clone()],
            ScanBudget::default(),
            100,
            &cancel,
            &|| 10,
        )
        .unwrap();
        assert!(!meta_res.observations[0].complete);
        assert_eq!(meta_res.observations[0].unreadable_dirs, 0);
        assert_eq!(meta_res.union_bytes, None);

        // Cancellation returns Err(CoreError::Cancelled).
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert_eq!(
            scan_batch_with_fs(
                &mut make_fs(),
                &[ra],
                ScanBudget::default(),
                100,
                &cancelled,
                &|| 10,
            ),
            Err(CoreError::Cancelled)
        );
    }

    #[cfg(windows)]
    #[test]
    fn win32_scanner_deduplicates_real_hard_links_across_and_within_roots() {
        let base = make_temp_dir("win32_hardlink");
        let root_a = base.join("root-a");
        let root_b = base.join("root-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();

        let src = root_a.join("shared.bin");
        fs::write(&src, vec![0x5Au8; 12_345]).unwrap();
        let dup_in_a = root_a.join("shared-dup.bin");
        let link_in_b = root_b.join("shared-b.bin");
        fs::hard_link(&src, &dup_in_a).unwrap();
        fs::hard_link(&src, &link_in_b).unwrap();

        let mut win_fs = crate::platform::Win32FolderFs;
        let LocalFileProbe::Measured {
            allocation_bytes: os_alloc,
            number_of_links,
            file_id,
        } = win_fs.probe_local_file(&src).unwrap()
        else {
            panic!("expected Measured probe for real file");
        };
        assert!(number_of_links >= 3);
        assert!(file_id.is_some());

        let mut scanner = AllocatedBatchScanner::new(crate::platform::Win32FolderFs);
        let cancel = CancelToken::new();
        let ab = scanner
            .scan_batch(
                &[root_a.clone(), root_b.clone()],
                ScanBudget::default(),
                &cancel,
                &|| 100,
            )
            .unwrap();
        assert_eq!(ab.observations[0].bytes, Some(os_alloc));
        assert_eq!(ab.observations[0].files, 1);
        assert_eq!(ab.observations[1].bytes, Some(os_alloc));
        assert_eq!(ab.observations[1].files, 1);
        assert_eq!(ab.union_bytes, Some(os_alloc));

        let ba = scanner
            .scan_batch(
                &[root_b.clone(), root_a.clone()],
                ScanBudget::default(),
                &cancel,
                &|| 200,
            )
            .unwrap();
        assert_eq!(ba.union_bytes, Some(os_alloc));

        // Unlink both names in root_a; root_b link remains and union stays os_alloc.
        fs::remove_file(&src).unwrap();
        fs::remove_file(&dup_in_a).unwrap();
        let after = scanner
            .scan_batch(&[root_a, root_b], ScanBudget::default(), &cancel, &|| 300)
            .unwrap();
        assert_eq!(after.observations[0].bytes, Some(0));
        assert_eq!(after.observations[0].files, 0);
        assert_eq!(after.observations[1].bytes, Some(os_alloc));
        assert_eq!(after.observations[1].files, 1);
        assert_eq!(after.union_bytes, Some(os_alloc));

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn win32_scanner_matches_os_allocation_for_sparse_file_and_perf_smoke() {
        let base = make_temp_dir("win32_sparse");
        let sparse = base.join("sparse.bin");
        fs::write(&sparse, []).unwrap();
        let set_sparse = std::process::Command::new("fsutil")
            .args(["sparse", "setflag", &sparse.to_string_lossy()])
            .output();
        let sparse_ok = set_sparse.map(|o| o.status.success()).unwrap_or(false);
        if sparse_ok {
            let f = fs::OpenOptions::new().write(true).open(&sparse).unwrap();
            f.set_len(1_048_576).unwrap();
            drop(f);
        } else {
            fs::write(&sparse, vec![1u8; 5_000]).unwrap();
        }

        let mut win_fs = crate::platform::Win32FolderFs;
        let LocalFileProbe::Measured {
            allocation_bytes: os_alloc,
            ..
        } = win_fs.probe_local_file(&sparse).unwrap()
        else {
            panic!("expected Measured probe");
        };
        if sparse_ok {
            assert_eq!(os_alloc, 0, "empty sparse file reports 0 allocated bytes");
            eprintln!("WIN32_SPARSE_MODE=sparse");
        } else {
            eprintln!("WIN32_SPARSE_MODE=fallback");
        }

        let mut scanner = AllocatedBatchScanner::new(crate::platform::Win32FolderFs);
        let cancel = CancelToken::new();
        let outcome = scanner
            .scan_batch(
                std::slice::from_ref(&base),
                ScanBudget::default(),
                &cancel,
                &|| 1,
            )
            .unwrap();
        assert!(outcome.observations[0].complete);
        assert_eq!(outcome.observations[0].bytes, Some(os_alloc));
        assert_eq!(outcome.union_bytes, Some(os_alloc));

        let _ = fs::remove_dir_all(&base);

        // Bounded synthetic tree perf smoke (100 files across 5 dirs + 20 cross-root hard links).
        let perf_base = make_temp_dir("win32_perf");
        let pa = perf_base.join("a");
        let pb = perf_base.join("b");
        fs::create_dir_all(&pa).unwrap();
        fs::create_dir_all(&pb).unwrap();
        for d in 0..5 {
            let sub = pa.join(format!("d{d}"));
            fs::create_dir_all(&sub).unwrap();
            for i in 0..20 {
                let p = sub.join(format!("f{i}.bin"));
                fs::write(&p, vec![i as u8; 1024]).unwrap();
                if d == 0 {
                    fs::hard_link(&p, pb.join(format!("link{i}.bin"))).unwrap();
                }
            }
        }
        let t0 = Instant::now();
        let perf = scanner
            .scan_batch(&[pa, pb], ScanBudget::default(), &cancel, &|| 10)
            .unwrap();
        let elapsed = t0.elapsed();
        assert!(perf.observations[0].complete);
        assert!(perf.observations[1].complete);
        assert_eq!(perf.observations[0].files, 100);
        assert_eq!(perf.observations[1].files, 20);
        assert_eq!(perf.union_bytes, perf.observations[0].bytes);
        eprintln!("WIN32_PERF_120_FILES_20_LINKS_MS={}", elapsed.as_millis());
        let _ = fs::remove_dir_all(&perf_base);
    }

    #[test]
    fn worker_preserves_terminal_target_errors_and_keeps_folder_errors_recoverable() {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        struct QueuedBatchScanner {
            results: Arc<Mutex<VecDeque<Result<ScanBatchOutcome, CoreError>>>>,
        }

        impl BatchFolderScanner for QueuedBatchScanner {
            fn scan_batch(
                &mut self,
                _paths: &[PathBuf],
                _budget: ScanBudget,
                cancel: &dyn Cancellation,
                _clock_ms: &dyn Fn() -> u64,
            ) -> Result<ScanBatchOutcome, CoreError> {
                if cancel.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                self.results.lock().unwrap().pop_front().unwrap()
            }
        }

        struct StatusLog(Vec<(bool, bool)>);
        impl ScanStatusObserver for StatusLog {
            fn on_scan_state(&mut self, active: bool, finishing: bool) {
                self.0.push((active, finishing));
            }
        }

        let wait_poll = |sched: &mut FolderScheduler, log: &mut StatusLog| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let res = sched.poll_completed(log);
                if res.is_err() || !sched.is_in_flight() {
                    return res;
                }
                assert!(Instant::now() < deadline, "timed out waiting for worker");
                thread::sleep(Duration::from_millis(5));
            }
        };

        // 1) Ordinary folder error stays recoverable (incomplete observation, unreadable_dirs=0).
        let ok_obs = ScanBatchOutcome {
            observations: vec![FolderObservation {
                started_ms: 10,
                finished_ms: 20,
                bytes: Some(4_096),
                files: 1,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            }],
            union_bytes: Some(4_096),
        };
        let mut status = StatusLog(Vec::new());
        let mut sched = FolderScheduler::spawn_batch(
            vec![PathBuf::from("a")],
            QueuedBatchScanner {
                results: Arc::new(Mutex::new(VecDeque::from([
                    Err(CoreError::FolderUnreadable),
                    Ok(ok_obs.clone()),
                ]))),
            },
            ScanBudget::default(),
            Arc::new(|| 5),
        );
        assert!(sched.trigger(&mut status));
        assert_eq!(wait_poll(&mut sched, &mut status), Ok(()));
        let (obs, unions) = sched.finish(&CancelToken::new(), 25, &mut status).unwrap();
        assert_eq!(obs[0].len(), 2);
        assert!(!obs[0][0].complete);
        assert_eq!(obs[0][0].unreadable_dirs, 0);
        assert!(obs[0][1].complete);
        assert_eq!(unions, vec![None, Some(4_096)]);

        // 2) Terminal error surfaced by poll_completed and latched on finish.
        let mut status2 = StatusLog(Vec::new());
        let mut sched2 = FolderScheduler::spawn_batch(
            vec![PathBuf::from("a")],
            QueuedBatchScanner {
                results: Arc::new(Mutex::new(VecDeque::from([Err(CoreError::VolumeChanged)]))),
            },
            ScanBudget::default(),
            Arc::new(|| 5),
        );
        assert!(sched2.trigger(&mut status2));
        assert_eq!(
            wait_poll(&mut sched2, &mut status2),
            Err(CoreError::VolumeChanged)
        );
        assert_eq!(status2.0.last(), Some(&(false, false)));
        assert_eq!(
            sched2.finish(&CancelToken::new(), 25, &mut status2),
            Err(CoreError::VolumeChanged)
        );
        assert_eq!(status2.0.last(), Some(&(false, false)));

        // 3) Terminal error during end scan propagates through finish and resets status.
        let mut status3 = StatusLog(Vec::new());
        let mut sched3 = FolderScheduler::spawn_batch(
            vec![PathBuf::from("a")],
            QueuedBatchScanner {
                results: Arc::new(Mutex::new(VecDeque::from([
                    Ok(ok_obs),
                    Err(CoreError::NotFixedDrive),
                ]))),
            },
            ScanBudget::default(),
            Arc::new(|| 5),
        );
        assert!(sched3.trigger(&mut status3));
        assert_eq!(wait_poll(&mut sched3, &mut status3), Ok(()));
        assert_eq!(
            sched3.finish(&CancelToken::new(), 25, &mut status3),
            Err(CoreError::NotFixedDrive)
        );
        assert_eq!(status3.0.last(), Some(&(false, false)));

        // 4) Cancellation wins over a latched terminal error.
        let mut status4 = StatusLog(Vec::new());
        let mut sched4 = FolderScheduler::spawn_batch(
            vec![PathBuf::from("a")],
            QueuedBatchScanner {
                results: Arc::new(Mutex::new(VecDeque::from([Err(CoreError::VolumeChanged)]))),
            },
            ScanBudget::default(),
            Arc::new(|| 5),
        );
        assert!(sched4.trigger(&mut status4));
        assert_eq!(
            wait_poll(&mut sched4, &mut status4),
            Err(CoreError::VolumeChanged)
        );
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            sched4.finish(&cancel, 25, &mut status4),
            Err(CoreError::Cancelled)
        );
    }
}
