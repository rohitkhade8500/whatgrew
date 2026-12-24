use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use whatgrew::{
    can_reveal_on_current_platform, investigate_folder, ActivityBudget, ActivityProgress,
    ActivityResult, ActivityRootInfo, ActivityRow, ActivitySkips, ActivityStatus, ActivityWindow,
    CancelToken, Cancellation, CoreError, KnownAppAnchors, RevealCandidate, TimeWindowPreset,
    DEFAULT_ACTIVITY_LIMIT, MAX_ACTIVITY_LIMIT,
};

const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(10);
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_REQUEST_ID_LEN: usize = 64;
const MAX_CANCELLED_REQUESTS: usize = 64;

/// Validates a frontend-supplied request correlation ID (bounded ASCII token).
pub fn validate_request_id(request_id: &str) -> Result<(), &'static str> {
    if request_id.is_empty()
        || request_id.len() > MAX_REQUEST_ID_LEN
        || !request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid scan request ID");
    }
    Ok(())
}

/// Immediate response from starting a scan or snapshot operation.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StartScanResponse {
    pub request_id: String,
    pub job_id: u64,
    pub cancelled: bool,
}

/// Shared mutual-exclusion state ensuring recording, investigation, and snapshotting never overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveWorkKind {
    #[default]
    Idle,
    Recording,
    Investigating,
    Snapshotting,
    AutoHistory,
}

#[derive(Clone, Default)]
pub struct WorkGate(Arc<Mutex<ActiveWorkKind>>);

impl WorkGate {
    pub fn try_acquire(&self, kind: ActiveWorkKind) -> bool {
        let Ok(mut guard) = self.0.lock() else {
            return false;
        };
        if *guard != ActiveWorkKind::Idle {
            return false;
        }
        *guard = kind;
        true
    }

    pub fn release_if(&self, kind: ActiveWorkKind) {
        if let Ok(mut guard) = self.0.lock() {
            if *guard == kind {
                *guard = ActiveWorkKind::Idle;
            }
        }
    }

    #[cfg(test)]
    pub fn current(&self) -> ActiveWorkKind {
        self.0.lock().map(|g| *g).unwrap_or(ActiveWorkKind::Idle)
    }
}

/// Wire representation of a selected investigation root (never exposes full path or volume ID).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ActivityScopeOption {
    pub id: String,
    pub label: String,
    pub scope_description: &'static str,
    pub can_reveal: bool,
}

/// Time window specification sent from the UI and validated strictly in Rust.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WindowSpec {
    Preset { preset: String },
    Custom { from_ms: i64, until_ms: i64 },
}

pub fn resolve_window_spec(spec: &WindowSpec, now_ms: i64) -> Result<ActivityWindow, CoreError> {
    match spec {
        WindowSpec::Preset { preset } => {
            let p = match preset.as_str() {
                "1h" => TimeWindowPreset::LastHour,
                "24h" => TimeWindowPreset::Last24Hours,
                "7d" => TimeWindowPreset::Last7Days,
                _ => return Err(CoreError::InvalidTimeWindow),
            };
            ActivityWindow::from_preset(p, now_ms)
        }
        WindowSpec::Custom { from_ms, until_ms } => {
            ActivityWindow::custom(*from_ms, *until_ms, now_ms)
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ActivityCategoryPayload {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ActivityRowPayload {
    pub id: String,
    pub label: String,
    pub rel_parent: String,
    pub bucket: &'static str,
    pub relevant_ms: i64,
    pub allocated_bytes: String,
    pub category: ActivityCategoryPayload,
    pub reveal_token: Option<String>,
}

impl From<&ActivityRow> for ActivityRowPayload {
    fn from(row: &ActivityRow) -> Self {
        Self {
            id: row.id.clone(),
            label: row.label.clone(),
            rel_parent: row.rel_parent.clone(),
            bucket: row.bucket.as_str(),
            relevant_ms: row.relevant_ms,
            allocated_bytes: row.allocated_bytes.to_string(),
            category: ActivityCategoryPayload {
                id: row.category.id,
                label: row.category.label,
                hint: row.category.hint,
            },
            reveal_token: row.reveal_token.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct ActivitySkipsPayload {
    pub symlinks: u64,
    pub junctions: u64,
    pub redirects: u64,
    pub placeholders: u64,
    pub mounts: u64,
    pub special: u64,
    pub unreadable: u64,
    pub depth_limit: u64,
}

impl From<ActivitySkips> for ActivitySkipsPayload {
    fn from(s: ActivitySkips) -> Self {
        Self {
            symlinks: s.symlinks,
            junctions: s.junctions,
            redirects: s.redirects,
            placeholders: s.placeholders,
            mounts: s.mounts,
            special: s.special,
            unreadable: s.unreadable,
            depth_limit: s.depth_limit,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ActivityProgressPayload {
    pub request_id: String,
    pub job_id: u64,
    pub entries_examined: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ActivityResultPayload {
    pub request_id: String,
    pub scan_id: u64,
    pub status: &'static str,
    pub from_ms: i64,
    pub until_ms: i64,
    pub scope_label: String,
    pub scope_description: &'static str,
    pub created_bytes: String,
    pub modified_bytes: String,
    pub created_count: u64,
    pub modified_count: u64,
    pub unknown_time: u64,
    pub entries_examined: u64,
    pub skips: ActivitySkipsPayload,
    pub limit: usize,
    pub all_rows: Vec<ActivityRowPayload>,
    pub created_rows: Vec<ActivityRowPayload>,
    pub modified_rows: Vec<ActivityRowPayload>,
    pub budget_hit: bool,
    pub had_unavailable_birth: bool,
    pub can_reveal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityEvent {
    Progress(ActivityProgressPayload),
    Finished(Box<ActivityResultPayload>),
    Failed {
        request_id: String,
        job_id: u64,
        message: &'static str,
    },
    Cancelled {
        request_id: String,
        job_id: u64,
    },
}

/// Backend-owned opaque scope table keeping raw paths and file IDs out of IPC.
#[derive(Default)]
pub struct ActivityScopeStore {
    next_id: u64,
    selected: Option<(String, ActivityRootInfo)>,
}

impl ActivityScopeStore {
    pub fn set(&mut self, root: ActivityRootInfo) -> ActivityScopeOption {
        self.next_id = self.next_id.wrapping_add(1);
        let id = format!("scope-{}", self.next_id);
        let opt = ActivityScopeOption {
            id: id.clone(),
            label: root.label.clone(),
            scope_description: root.scope_description,
            can_reveal: can_reveal_on_current_platform(),
        };
        self.selected = Some((id, root));
        opt
    }

    pub fn resolve(&self, id: &str) -> Option<ActivityRootInfo> {
        self.selected
            .as_ref()
            .filter(|(stored_id, _)| stored_id == id)
            .map(|(_, root)| root.clone())
    }

    pub fn clear(&mut self) {
        self.selected = None;
    }
}

/// In-memory reveal token table scoped strictly to the single active investigation result.
#[derive(Default)]
pub struct ActivityRevealStore {
    active_scan_id: Option<u64>,
    root: Option<ActivityRootInfo>,
    entries: HashMap<String, RevealCandidate>,
}

impl ActivityRevealStore {
    pub fn replace(
        &mut self,
        scan_id: u64,
        root: ActivityRootInfo,
        targets: Vec<(String, RevealCandidate)>,
    ) {
        self.active_scan_id = Some(scan_id);
        self.root = Some(root);
        self.entries.clear();
        for (token, candidate) in targets {
            self.entries.insert(token, candidate);
        }
    }

    pub fn resolve(
        &self,
        scan_id: u64,
        token: &str,
    ) -> Option<(ActivityRootInfo, RevealCandidate)> {
        if self.active_scan_id != Some(scan_id) {
            return None;
        }
        let root = self.root.as_ref()?.clone();
        let cand = self.entries.get(token)?.clone();
        Some((root, cand))
    }

    pub fn clear(&mut self) {
        self.active_scan_id = None;
        self.root = None;
        self.entries.clear();
    }
}

/// Injectable scanner function for deterministic controller and race tests.
pub type ActivityScanFn = Arc<
    dyn Fn(
            &ActivityRootInfo,
            ActivityWindow,
            usize,
            ActivityBudget,
            &KnownAppAnchors,
            u64,
            &dyn Cancellation,
            &mut dyn FnMut(ActivityProgress),
        ) -> Result<ActivityResult, CoreError>
        + Send
        + Sync,
>;

struct ActiveScan {
    request_id: String,
    job_id: u64,
    cancel: CancelToken,
    cancelled: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct Inner {
    next_job_id: u64,
    active: Option<ActiveScan>,
    cancelled_requests: VecDeque<String>,
}

impl Inner {
    fn record_cancelled_request(&mut self, request_id: &str) {
        if self.cancelled_requests.iter().any(|r| r == request_id) {
            return;
        }
        if self.cancelled_requests.len() >= MAX_CANCELLED_REQUESTS {
            self.cancelled_requests.pop_front();
        }
        self.cancelled_requests.push_back(request_id.to_string());
    }

    fn take_cancelled_request(&mut self, request_id: &str) -> bool {
        if let Some(pos) = self.cancelled_requests.iter().position(|r| r == request_id) {
            self.cancelled_requests.remove(pos);
            return true;
        }
        false
    }
}

/// Thread-safe investigation controller with coalesced progress, immediate cancellation,
/// request correlation tombstones, strict mutual exclusion, and zero stale events after invalidation.
pub struct ActivityController {
    scanner: ActivityScanFn,
    work_gate: WorkGate,
    reveal_store: Arc<Mutex<ActivityRevealStore>>,
    inner: Arc<Mutex<Inner>>,
    emit_lock: Arc<Mutex<()>>,
}

impl ActivityController {
    pub fn new(
        scanner: ActivityScanFn,
        work_gate: WorkGate,
        reveal_store: Arc<Mutex<ActivityRevealStore>>,
    ) -> Self {
        Self {
            scanner,
            work_gate,
            reveal_store,
            inner: Arc::new(Mutex::new(Inner {
                next_job_id: 0,
                active: None,
                cancelled_requests: VecDeque::new(),
            })),
            emit_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn production(work_gate: WorkGate, reveal_store: Arc<Mutex<ActivityRevealStore>>) -> Self {
        Self::new(Arc::new(investigate_folder), work_gate, reveal_store)
    }

    pub fn start<F>(
        &self,
        request_id: String,
        root: ActivityRootInfo,
        window: ActivityWindow,
        limit: usize,
        budget: ActivityBudget,
        emit: F,
    ) -> Result<StartScanResponse, &'static str>
    where
        F: FnMut(ActivityEvent) + Send + 'static,
    {
        validate_request_id(&request_id)?;
        let bounded_limit = limit.clamp(1, MAX_ACTIVITY_LIMIT);

        // Check cancel-before-start tombstone before acquiring the shared work gate.
        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "Investigation controller is unavailable")?;
            if guard.take_cancelled_request(&request_id) {
                return Ok(StartScanResponse {
                    request_id,
                    job_id: 0,
                    cancelled: true,
                });
            }
        }

        if !self.work_gate.try_acquire(ActiveWorkKind::Investigating) {
            return Err(CoreError::ActivityBusy.message());
        }

        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                self.work_gate.release_if(ActiveWorkKind::Investigating);
                return Err("Investigation controller is unavailable");
            }
        };
        if guard.take_cancelled_request(&request_id) {
            drop(guard);
            self.work_gate.release_if(ActiveWorkKind::Investigating);
            return Ok(StartScanResponse {
                request_id,
                job_id: 0,
                cancelled: true,
            });
        }

        // Invalidate any prior reveal tokens before starting a new scan.
        if let Ok(mut store) = self.reveal_store.lock() {
            store.clear();
        }

        let cancel = CancelToken::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        guard.next_job_id = guard.next_job_id.wrapping_add(1);
        let job_id = guard.next_job_id;

        let scanner = Arc::clone(&self.scanner);
        let work_gate = self.work_gate.clone();
        let reveal_store = Arc::clone(&self.reveal_store);
        let inner = Arc::clone(&self.inner);
        let emit_lock = Arc::clone(&self.emit_lock);
        let emit_cell = Arc::new(Mutex::new(emit));
        let thread_cancel = cancel.clone();
        let thread_cancelled = Arc::clone(&cancelled);
        let thread_request_id = request_id.clone();
        let active_request_id = request_id.clone();
        let anchors = KnownAppAnchors::from_env();
        let root_for_thread = root;

        let spawned = thread::Builder::new()
            .name("whatgrew-desktop-investigate".to_string())
            .spawn(move || {
                let mut last_emit: Option<Instant> = None;
                let mut progress_cb = |progress: ActivityProgress| {
                    let now = Instant::now();
                    if let Some(prev) = last_emit {
                        if now.duration_since(prev) < PROGRESS_MIN_INTERVAL {
                            return;
                        }
                    }
                    let Ok(_eg) = emit_lock.lock() else {
                        return;
                    };
                    if thread_cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    last_emit = Some(now);
                    if let Ok(mut sink) = emit_cell.lock() {
                        sink(ActivityEvent::Progress(ActivityProgressPayload {
                            request_id: thread_request_id.clone(),
                            job_id,
                            entries_examined: progress.entries_examined,
                            elapsed_ms: progress.elapsed_ms,
                        }));
                    }
                };

                let outcome = scanner(
                    &root_for_thread,
                    window,
                    bounded_limit,
                    budget,
                    &anchors,
                    job_id,
                    &thread_cancel,
                    &mut progress_cb,
                );

                // Linearize terminal state transition, token registration, and emit with cancel().
                let Ok(_eg) = emit_lock.lock() else {
                    work_gate.release_if(ActiveWorkKind::Investigating);
                    return;
                };
                if thread_cancelled.load(Ordering::Acquire) {
                    if let Ok(mut g) = inner.lock() {
                        if g.active.as_ref().is_some_and(|a| a.job_id == job_id) {
                            g.active = None;
                        }
                    }
                    return;
                }

                let event = {
                    let Ok(mut g) = inner.lock() else {
                        work_gate.release_if(ActiveWorkKind::Investigating);
                        return;
                    };
                    if g.active.as_ref().is_some_and(|a| a.job_id == job_id) {
                        g.active = None;
                    } else {
                        return;
                    }
                    work_gate.release_if(ActiveWorkKind::Investigating);

                    match outcome {
                        Ok(res) if res.status == ActivityStatus::Cancelled => {
                            if let Ok(mut store) = reveal_store.lock() {
                                store.clear();
                            }
                            ActivityEvent::Cancelled {
                                request_id: thread_request_id,
                                job_id,
                            }
                        }
                        Ok(res) => {
                            let scope_label = root_for_thread.label.clone();
                            let scope_description = root_for_thread.scope_description;
                            if matches!(
                                res.status,
                                ActivityStatus::Complete | ActivityStatus::Partial
                            ) {
                                if let Ok(mut store) = reveal_store.lock() {
                                    store.replace(job_id, root_for_thread, res.reveal_targets);
                                }
                            } else if let Ok(mut store) = reveal_store.lock() {
                                store.clear();
                            }
                            ActivityEvent::Finished(Box::new(ActivityResultPayload {
                                request_id: thread_request_id,
                                scan_id: job_id,
                                status: res.status.as_str(),
                                from_ms: window.from_ms,
                                until_ms: window.until_ms,
                                scope_label,
                                scope_description,
                                created_bytes: res.created_bytes.to_string(),
                                modified_bytes: res.modified_bytes.to_string(),
                                created_count: res.created_count,
                                modified_count: res.modified_count,
                                unknown_time: res.unknown_time,
                                entries_examined: res.entries_examined,
                                skips: res.skips.into(),
                                limit: bounded_limit,
                                all_rows: res
                                    .all_rows
                                    .iter()
                                    .map(ActivityRowPayload::from)
                                    .collect(),
                                created_rows: res
                                    .created_rows
                                    .iter()
                                    .map(ActivityRowPayload::from)
                                    .collect(),
                                modified_rows: res
                                    .modified_rows
                                    .iter()
                                    .map(ActivityRowPayload::from)
                                    .collect(),
                                budget_hit: res.budget_hit,
                                had_unavailable_birth: res.had_unavailable_birth,
                                can_reveal: can_reveal_on_current_platform(),
                            }))
                        }
                        Err(CoreError::Cancelled) => {
                            if let Ok(mut store) = reveal_store.lock() {
                                store.clear();
                            }
                            ActivityEvent::Cancelled {
                                request_id: thread_request_id,
                                job_id,
                            }
                        }
                        Err(err) => ActivityEvent::Failed {
                            request_id: thread_request_id,
                            job_id,
                            message: err.message(),
                        },
                    }
                };

                if let Ok(mut sink) = emit_cell.lock() {
                    sink(event);
                }
            });

        match spawned {
            Ok(handle) => {
                guard.active = Some(ActiveScan {
                    request_id: active_request_id,
                    job_id,
                    cancel,
                    cancelled,
                    handle: Some(handle),
                });
                Ok(StartScanResponse {
                    request_id,
                    job_id,
                    cancelled: false,
                })
            }
            Err(_) => {
                self.work_gate.release_if(ActiveWorkKind::Investigating);
                Err("Could not start investigation thread")
            }
        }
    }

    /// Cancels the active investigation (or tombstones `request_id` if its `start()` has not yet
    /// entered the controller). Never cancels a different newer request when `request_id` is set.
    pub fn cancel_request(&self, request_id: Option<&str>) -> Option<JoinHandle<()>> {
        let handle = {
            let Ok(mut guard) = self.inner.lock() else {
                return None;
            };
            let matches_active = match (request_id, guard.active.as_ref()) {
                (None, Some(_)) => true,
                (Some(req_id), Some(active)) => active.request_id == req_id,
                (_, None) => false,
            };
            if let Some(req_id) = request_id {
                if !matches_active && validate_request_id(req_id).is_ok() {
                    guard.record_cancelled_request(req_id);
                }
            }
            if !matches_active {
                return None;
            }
            let active = guard.active.take();
            if let Ok(mut store) = self.reveal_store.lock() {
                store.clear();
            }
            match active {
                Some(run) => {
                    run.cancelled.store(true, Ordering::SeqCst);
                    run.cancel.cancel();
                    run.handle
                }
                None => None,
            }
        };
        if let Ok(_eg) = self.emit_lock.lock() {}
        self.work_gate.release_if(ActiveWorkKind::Investigating);
        handle
    }

    pub fn cancel(&self) -> Option<JoinHandle<()>> {
        self.cancel_request(None)
    }

    pub fn cancel_and_wait(&self, timeout: Duration) {
        let Some(handle) = self.cancel() else {
            return;
        };
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() && Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            thread::sleep(remaining.min(SHUTDOWN_POLL_SLICE));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }

    pub fn clear_results(&self) {
        if let Ok(mut store) = self.reveal_store.lock() {
            store.clear();
        }
    }
}

pub fn default_activity_limit() -> usize {
    DEFAULT_ACTIVITY_LIMIT
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc;

    use whatgrew::{FileIdentity, VolumeId};

    use super::*;

    fn test_root() -> ActivityRootInfo {
        ActivityRootInfo {
            label: "demo".to_string(),
            scope_description: "Local fixed folder",
            path: PathBuf::from("/fake/demo"),
            volume_id: VolumeId::new("test:vol:1").unwrap(),
            root_identity: FileIdentity::new(1, 1),
        }
    }

    #[test]
    fn rejects_overlap_with_recording_and_clears_tokens_on_cancel() {
        let gate = WorkGate::default();
        let store = Arc::new(Mutex::new(ActivityRevealStore::default()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);

        let controller = ActivityController::new(
            Arc::new(move |_, _, _, _, _, scan_id, cancel, on_progress| {
                on_progress(ActivityProgress {
                    entries_examined: 1,
                    elapsed_ms: 0,
                });
                let _ = entered_tx.send(());
                if let Ok(rx) = release_rx.lock() {
                    let _ = rx.recv();
                }
                assert!(cancel.is_cancelled());
                Ok(ActivityResult::cancelled(1)).map(|mut r| {
                    let _ = scan_id;
                    r.entries_examined = 1;
                    r
                })
            }),
            gate.clone(),
            Arc::clone(&store),
        );

        // Recording active blocks investigation.
        assert!(gate.try_acquire(ActiveWorkKind::Recording));
        assert_eq!(
            controller.start(
                "act-busy".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 100,
                    until_ms: 200
                },
                50,
                ActivityBudget::default(),
                |_| {}
            ),
            Err(CoreError::ActivityBusy.message())
        );
        gate.release_if(ActiveWorkKind::Recording);

        // Pre-populate stale token, verify starting a new scan clears it immediately.
        store.lock().unwrap().replace(
            99,
            test_root(),
            vec![(
                "act-99-1".to_string(),
                RevealCandidate {
                    rel_parent: PathBuf::new(),
                    parent_chain: vec![],
                    file_name: "old.bin".into(),
                    file_identity: FileIdentity::new(1, 5),
                },
            )],
        );

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let started = controller
            .start(
                "act-1".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 100,
                    until_ms: 200,
                },
                50,
                ActivityBudget::default(),
                move |ev| {
                    events_clone.lock().unwrap().push(ev);
                },
            )
            .unwrap();
        assert_eq!(started.request_id, "act-1");
        assert!(!started.cancelled);
        assert!(store.lock().unwrap().resolve(99, "act-99-1").is_none());

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(gate.current(), ActiveWorkKind::Investigating);
        assert!(!gate.try_acquire(ActiveWorkKind::Recording));

        // Cancelling an unrelated request ID does NOT stop the active scan.
        assert!(controller.cancel_request(Some("act-old")).is_none());
        assert_eq!(gate.current(), ActiveWorkKind::Investigating);

        let handle = controller.cancel_request(Some("act-1"));
        let count_at_cancel = events.lock().unwrap().len();
        assert_eq!(gate.current(), ActiveWorkKind::Idle);

        let _ = release_tx.send(());
        if let Some(h) = handle {
            h.join().unwrap();
        }
        assert_eq!(events.lock().unwrap().len(), count_at_cancel);
    }

    #[test]
    fn coalesces_progress_events_and_rejects_invalid_window_specs() {
        let now = 1_700_003_600_000_i64;
        assert!(resolve_window_spec(
            &WindowSpec::Preset {
                preset: "24h".to_string()
            },
            now
        )
        .is_ok());
        assert!(resolve_window_spec(
            &WindowSpec::Preset {
                preset: "bad".to_string()
            },
            now
        )
        .is_err());
        assert_eq!(
            resolve_window_spec(
                &WindowSpec::Custom {
                    from_ms: now - 10,
                    until_ms: now + 1
                },
                now
            ),
            Err(CoreError::FutureTimeWindow)
        );

        let gate = WorkGate::default();
        let store = Arc::new(Mutex::new(ActivityRevealStore::default()));
        let controller = ActivityController::new(
            Arc::new(|_, _, _, _, _, scan_id, _, on_progress| {
                for i in 1..=20 {
                    on_progress(ActivityProgress {
                        entries_examined: i,
                        elapsed_ms: i,
                    });
                }
                let _ = scan_id;
                Ok(whatgrew::aggregate_activity(
                    ActivityWindow {
                        from_ms: 100,
                        until_ms: 200,
                    },
                    50,
                    100,
                    vec![],
                    None,
                ))
            }),
            gate,
            store,
        );

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start(
                "act-coalesce".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 100,
                    until_ms: 200,
                },
                50,
                ActivityBudget::default(),
                move |ev| {
                    let done = matches!(ev, ActivityEvent::Finished(_));
                    events_clone.lock().unwrap().push(ev);
                    if done {
                        let _ = done_tx.send(());
                    }
                },
            )
            .unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let recorded = events.lock().unwrap();
        let progress_count = recorded
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    ActivityEvent::Progress(p) if p.request_id == "act-coalesce"
                )
            })
            .count();
        assert_eq!(progress_count, 1);
        assert!(recorded.iter().any(|ev| {
            matches!(
                ev,
                ActivityEvent::Finished(payload) if payload.request_id == "act-coalesce"
            )
        }));
    }

    #[test]
    fn request_id_validation_and_cancel_before_start_tombstone() {
        let gate = WorkGate::default();
        let store = Arc::new(Mutex::new(ActivityRevealStore::default()));
        let invoked = Arc::new(AtomicBool::new(false));
        let invoked_clone = Arc::clone(&invoked);
        let controller = ActivityController::new(
            Arc::new(move |_, _, _, _, _, _, _, _| {
                invoked_clone.store(true, Ordering::SeqCst);
                Ok(whatgrew::aggregate_activity(
                    ActivityWindow {
                        from_ms: 1,
                        until_ms: 2,
                    },
                    10,
                    10,
                    vec![],
                    None,
                ))
            }),
            gate.clone(),
            store,
        );

        // Invalid request IDs rejected before touching WorkGate.
        assert!(controller
            .start(
                "".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 1,
                    until_ms: 2
                },
                10,
                ActivityBudget::default(),
                |_| {}
            )
            .is_err());
        assert!(controller
            .start(
                "bad id!".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 1,
                    until_ms: 2
                },
                10,
                ActivityBudget::default(),
                |_| {}
            )
            .is_err());
        assert!(controller
            .start(
                "a".repeat(65),
                test_root(),
                ActivityWindow {
                    from_ms: 1,
                    until_ms: 2
                },
                10,
                ActivityBudget::default(),
                |_| {}
            )
            .is_err());
        assert_eq!(gate.current(), ActiveWorkKind::Idle);

        // Cancel before start tombstones the request so start becomes a no-op.
        assert!(controller.cancel_request(Some("act-early")).is_none());
        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let resp = controller
            .start(
                "act-early".to_string(),
                test_root(),
                ActivityWindow {
                    from_ms: 1,
                    until_ms: 2,
                },
                10,
                ActivityBudget::default(),
                move |ev| events_clone.lock().unwrap().push(ev),
            )
            .unwrap();
        assert_eq!(
            resp,
            StartScanResponse {
                request_id: "act-early".to_string(),
                job_id: 0,
                cancelled: true,
            }
        );
        assert!(!invoked.load(Ordering::SeqCst));
        assert!(events.lock().unwrap().is_empty());
        assert_eq!(gate.current(), ActiveWorkKind::Idle);

        // Tombstone queue stays bounded even under many orphaned cancels.
        for i in 0..80 {
            assert!(controller
                .cancel_request(Some(&format!("orphan-{i}")))
                .is_none());
        }
        let guard = controller.inner.lock().unwrap();
        assert!(guard.cancelled_requests.len() <= MAX_CANCELLED_REQUESTS);
    }

    #[test]
    fn reveal_store_rejects_forged_and_stale_tokens() {
        let mut store = ActivityRevealStore::default();
        let cand = RevealCandidate {
            rel_parent: PathBuf::from("sub"),
            parent_chain: vec![FileIdentity::new(1, 2)],
            file_name: "a.bin".into(),
            file_identity: FileIdentity::new(1, 3),
        };
        store.replace(5, test_root(), vec![("act-5-1".to_string(), cand)]);
        assert!(store.resolve(5, "act-5-1").is_some());
        assert!(store.resolve(4, "act-5-1").is_none());
        assert!(store.resolve(5, "act-5-999").is_none());
        assert!(store.resolve(5, "../../etc/passwd").is_none());
        store.clear();
        assert!(store.resolve(5, "act-5-1").is_none());
    }
}
