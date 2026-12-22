use std::fmt;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CoreError;
use crate::model::{
    validate_folder_label, FolderObservation, VolumeId, MAX_ELAPSED_MS, MAX_FOLDERS,
    MAX_FOLDER_LABEL_CHARS, MAX_SCAN_DURATION_MS, MAX_SCAN_ENTRIES, SCAN_CANCEL_CHECK_INTERVAL,
};
use crate::record::{CancelToken, Cancellation};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
#[cfg(windows)]
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
#[cfg(windows)]
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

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

#[allow(dead_code)]
pub(crate) fn is_cloud_only_attributes(attrs: u32) -> bool {
    const CLOUD_MASK: u32 = 0x0040_0000 | 0x0004_0000 | 0x1000;
    (attrs & CLOUD_MASK) != 0
}

fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn is_cloud_only(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attrs = meta.file_attributes();
        (attrs
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_OFFLINE))
            != 0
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

        let mut stack = vec![root.to_path_buf()];
        let mut bytes: u64 = 0;
        let mut files: u64 = 0;
        let mut unreadable_dirs: u64 = 0;
        let mut cloud_only_files: u64 = 0;
        let mut entries_seen: u64 = 0;
        let mut overflowed = false;

        while let Some(dir) = stack.pop() {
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
                    stack.push(entry.path());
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
        if !meta.is_dir() || is_reparse_or_symlink(&meta) {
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

struct ScanBatchResponse {
    observations: Vec<FolderObservation>,
}

/// Single dedicated scanner worker thread decoupled from volume sampling.
pub(crate) struct FolderScheduler {
    folder_count: usize,
    req_tx: Option<mpsc::Sender<u64>>,
    resp_rx: mpsc::Receiver<ScanBatchResponse>,
    worker_cancel: CancelToken,
    in_flight: bool,
    abandoned: bool,
    batch_seq: u64,
    per_batch_timeout: Duration,
    last_finished_ms: Vec<u64>,
    observations: Vec<Vec<FolderObservation>>,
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
                    let mut batch = Vec::with_capacity(paths.len());
                    let mut aborted = false;
                    for path in &paths {
                        if thread_cancel.is_cancelled() {
                            aborted = true;
                            break;
                        }
                        let started_ms = clock_ms().min(MAX_ELAPSED_MS);
                        let outcome = match inner_scanner.scan_folder(path, budget, &thread_cancel)
                        {
                            Ok(o) => o,
                            Err(CoreError::Cancelled) => {
                                aborted = true;
                                break;
                            }
                            Err(_) => ScanOutcome::incomplete(0, 1, 0),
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
                    if aborted {
                        break;
                    }
                    if resp_tx
                        .send(ScanBatchResponse {
                            observations: batch,
                        })
                        .is_err()
                    {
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
            batch_seq: 0,
            per_batch_timeout,
            last_finished_ms: vec![0u64; folder_count],
            observations: vec![Vec::new(); folder_count],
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

    fn record_batch(&mut self, mut batch: Vec<FolderObservation>) {
        if batch.len() != self.folder_count {
            self.record_incomplete_batch(0);
            return;
        }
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
                unreadable_dirs: 1,
                cloud_only_files: 0,
                complete: false,
            });
        }
    }

    /// Non-blocking poll so volume sampling timing is never delayed by folder scans.
    pub(crate) fn poll_completed(&mut self, status: &mut dyn ScanStatusObserver) {
        if !self.in_flight {
            return;
        }
        match self.resp_rx.try_recv() {
            Ok(resp) => {
                self.in_flight = false;
                self.record_batch(resp.observations);
                status.on_scan_state(false, false);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.in_flight = false;
                self.abandoned = true;
                self.record_incomplete_batch(0);
                status.on_scan_state(false, false);
            }
        }
    }

    fn wait_in_flight(
        &mut self,
        cancel: &dyn Cancellation,
        fallback_ms: u64,
    ) -> Result<(), CoreError> {
        const SLICE: Duration = Duration::from_millis(50);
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
                    self.record_batch(resp.observations);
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

    /// Waits for any in-flight scan, runs the end scan within budget, and returns all observations.
    pub(crate) fn finish(
        mut self,
        cancel: &dyn Cancellation,
        fallback_ms: u64,
        status: &mut dyn ScanStatusObserver,
    ) -> Result<Vec<Vec<FolderObservation>>, CoreError> {
        status.on_scan_state(true, true);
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
        status.on_scan_state(false, false);
        Ok(std::mem::take(&mut self.observations))
    }

    /// Cancels any in-flight scan without starting an end scan and appends one incomplete
    /// observation per folder at `timestamp_ms`.
    pub(crate) fn abort_and_append_incomplete(
        mut self,
        timestamp_ms: u64,
        status: &mut dyn ScanStatusObserver,
    ) -> Vec<Vec<FolderObservation>> {
        self.worker_cancel.cancel();
        self.abandoned = true;
        self.in_flight = false;
        self.req_tx.take();
        self.record_incomplete_batch(timestamp_ms);
        status.on_scan_state(false, false);
        std::mem::take(&mut self.observations)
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
        assert!(is_cloud_only_attributes(0x0040_0000));
        assert!(is_cloud_only_attributes(0x0004_0000));
        assert!(is_cloud_only_attributes(0x1000));
        assert!(is_cloud_only_attributes(0x0040_0020));
        assert!(!is_cloud_only_attributes(0x20));
        assert!(!is_cloud_only_attributes(0x00));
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
}
