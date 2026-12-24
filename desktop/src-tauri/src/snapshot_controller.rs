//! Thread-safe manual snapshot controller reusing `WorkGate`, request correlation IDs,
//! cancel-before-start tombstones, RAM-only folder handles, and generation-guarded writes.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use whatgrew::{
    measure_folder_snapshot, ActivityRootInfo, CancelToken, Cancellation, CoreError, ScanBudget,
    SnapshotMeasurement, SnapshotProgress,
};

use crate::activity_controller::{
    validate_request_id, ActiveWorkKind, StartScanResponse, WorkGate,
};
use crate::snapshot_compare::SnapshotRecord;
use crate::snapshot_store::{
    SaveTarget, SavedScopeSummary, SnapshotStore, SnapshotStoreError, VerifyScopeMatch,
};

const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(10);
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_CANCELLED_REQUESTS: usize = 64;

/// Injectable snapshot measurement function for deterministic controller & race tests.
pub type SnapshotMeasureFn = Arc<
    dyn Fn(
            &ActivityRootInfo,
            ScanBudget,
            &dyn Cancellation,
            &mut dyn FnMut(SnapshotProgress),
        ) -> Result<SnapshotMeasurement, CoreError>
        + Send
        + Sync,
>;

/// Wire description of a newly picked (unpersisted) folder pending explicit consent.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PendingSnapshotFolder {
    pub pick_id: String,
    pub label: String,
    pub scope_description: &'static str,
}

/// Wire result of matching a reselected folder to an existing saved scope after restart.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct BindScopeResult {
    pub matched: bool,
    pub mismatch_reason: Option<String>,
    pub new_baseline_pick: Option<PendingSnapshotFolder>,
}

/// Target for a manual snapshot scan command.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SnapshotTargetSpec {
    NewScope {
        pick_id: String,
        label: String,
        consented: bool,
    },
    ExistingScope {
        scope_id: String,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SnapshotProgressPayload {
    pub request_id: String,
    pub job_id: u64,
    pub entries_examined: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SnapshotSavedPayload {
    pub request_id: String,
    pub job_id: u64,
    pub scope_id: String,
    pub record: SnapshotRecord,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotEvent {
    Progress(SnapshotProgressPayload),
    Finished(Box<SnapshotSavedPayload>),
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

struct ActiveSnapshot {
    request_id: String,
    job_id: u64,
    cancel: CancelToken,
    cancelled: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct Inner {
    next_job_id: u64,
    next_pick_id: u64,
    pending_picks: HashMap<String, ActivityRootInfo>,
    session_handles: HashMap<String, ActivityRootInfo>,
    active: Option<ActiveSnapshot>,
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

    fn insert_pick(&mut self, root: ActivityRootInfo) -> PendingSnapshotFolder {
        self.next_pick_id = self.next_pick_id.wrapping_add(1);
        let pick_id = format!("pick-{}", self.next_pick_id);
        let info = PendingSnapshotFolder {
            pick_id: pick_id.clone(),
            label: root.label.clone(),
            scope_description: root.scope_description,
        };
        // Keep only the latest pending picks in RAM.
        if self.pending_picks.len() >= 16 {
            self.pending_picks.clear();
        }
        self.pending_picks.insert(pick_id, root);
        info
    }
}

pub struct SnapshotController {
    measure: SnapshotMeasureFn,
    work_gate: WorkGate,
    store: Arc<SnapshotStore>,
    inner: Arc<Mutex<Inner>>,
    emit_lock: Arc<Mutex<()>>,
}

impl SnapshotController {
    pub fn new(measure: SnapshotMeasureFn, work_gate: WorkGate, store: Arc<SnapshotStore>) -> Self {
        Self {
            measure,
            work_gate,
            store,
            inner: Arc::new(Mutex::new(Inner {
                next_job_id: 0,
                next_pick_id: 0,
                pending_picks: HashMap::new(),
                session_handles: HashMap::new(),
                active: None,
                cancelled_requests: VecDeque::new(),
            })),
            emit_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn production(work_gate: WorkGate, store: Arc<SnapshotStore>) -> Self {
        Self::new(Arc::new(measure_folder_snapshot), work_gate, store)
    }

    pub fn store(&self) -> &SnapshotStore {
        &self.store
    }

    /// Stages a picked folder strictly in RAM awaiting explicit user consent.
    pub fn stage_pick(
        &self,
        root: ActivityRootInfo,
    ) -> Result<PendingSnapshotFolder, &'static str> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Snapshot controller is unavailable")?;
        Ok(guard.insert_pick(root))
    }

    /// Returns the RAM-held path for a session-verified scope (never exposed to JS).
    pub fn session_root_path(&self, scope_id: &str) -> Option<std::path::PathBuf> {
        self.inner
            .lock()
            .ok()?
            .session_handles
            .get(scope_id)
            .map(|r| r.path.clone())
    }

    /// Lists saved scopes enriched with whether a RAM folder handle exists for `Check again`.
    pub fn list_scopes(&self) -> Result<Vec<SavedScopeSummary>, String> {
        let mut scopes = self
            .store
            .list_scopes()
            .map_err(|e| e.message().to_string())?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| "Snapshot controller is unavailable".to_string())?;
        for scope in &mut scopes {
            scope.needs_folder_selection = !guard.session_handles.contains_key(&scope.scope_id);
        }
        Ok(scopes)
    }

    /// Verifies a reselected folder against the persisted salted tokens for `scope_id`.
    /// Never attaches a mismatched folder to an existing scope.
    pub fn bind_reselected_folder(
        &self,
        scope_id: &str,
        root: ActivityRootInfo,
    ) -> Result<BindScopeResult, String> {
        match self
            .store
            .verify_root_matches_scope(scope_id, &root)
            .map_err(|e| e.message().to_string())?
        {
            VerifyScopeMatch::Matched => {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| "Snapshot controller is unavailable".to_string())?;
                guard.session_handles.insert(scope_id.to_string(), root);
                Ok(BindScopeResult {
                    matched: true,
                    mismatch_reason: None,
                    new_baseline_pick: None,
                })
            }
            VerifyScopeMatch::Mismatch { reason } => {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| "Snapshot controller is unavailable".to_string())?;
                let new_baseline_pick = guard.insert_pick(root);
                Ok(BindScopeResult {
                    matched: false,
                    mismatch_reason: Some(reason.to_string()),
                    new_baseline_pick: Some(new_baseline_pick),
                })
            }
        }
    }

    pub fn start<F>(
        &self,
        request_id: String,
        target: SnapshotTargetSpec,
        budget: ScanBudget,
        emit: F,
    ) -> Result<StartScanResponse, &'static str>
    where
        F: FnMut(SnapshotEvent) + Send + 'static,
    {
        validate_request_id(&request_id)?;

        // Check consent and resolve RAM handle before acquiring the global WorkGate.
        let (root, save_label, save_existing_scope, is_new_consented) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "Snapshot controller is unavailable")?;
            if guard.take_cancelled_request(&request_id) {
                return Ok(StartScanResponse {
                    request_id,
                    job_id: 0,
                    cancelled: true,
                });
            }
            match target {
                SnapshotTargetSpec::NewScope {
                    pick_id,
                    label,
                    consented,
                } => {
                    if !consented {
                        return Err(SnapshotStoreError::ConsentRequired.message());
                    }
                    let root = guard
                        .pending_picks
                        .get(&pick_id)
                        .cloned()
                        .ok_or("Selected folder is no longer available")?;
                    (root, Some(label), None, true)
                }
                SnapshotTargetSpec::ExistingScope { scope_id } => {
                    let root = guard
                        .session_handles
                        .get(&scope_id)
                        .cloned()
                        .ok_or("Select this folder again before checking changes.")?;
                    (root, None, Some(scope_id), false)
                }
            }
        };

        if !self.work_gate.try_acquire(ActiveWorkKind::Snapshotting) {
            return Err(CoreError::ActivityBusy.message());
        }

        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                self.work_gate.release_if(ActiveWorkKind::Snapshotting);
                return Err("Snapshot controller is unavailable");
            }
        };
        if guard.take_cancelled_request(&request_id) {
            drop(guard);
            self.work_gate.release_if(ActiveWorkKind::Snapshotting);
            return Ok(StartScanResponse {
                request_id,
                job_id: 0,
                cancelled: true,
            });
        }

        let captured_generation = self.store.current_generation();
        let cancel = CancelToken::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        guard.next_job_id = guard.next_job_id.wrapping_add(1);
        let job_id = guard.next_job_id;

        let measure = Arc::clone(&self.measure);
        let work_gate = self.work_gate.clone();
        let store = Arc::clone(&self.store);
        let inner = Arc::clone(&self.inner);
        let emit_lock = Arc::clone(&self.emit_lock);
        let emit_cell = Arc::new(Mutex::new(emit));
        let thread_cancel = cancel.clone();
        let thread_cancelled = Arc::clone(&cancelled);
        let thread_request_id = request_id.clone();
        let active_request_id = request_id.clone();
        let root_for_thread = root;

        let spawned = thread::Builder::new()
            .name("whatgrew-desktop-snapshot".to_string())
            .spawn(move || {
                let mut last_emit: Option<Instant> = None;
                let mut progress_cb = |progress: SnapshotProgress| {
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
                        sink(SnapshotEvent::Progress(SnapshotProgressPayload {
                            request_id: thread_request_id.clone(),
                            job_id,
                            entries_examined: progress.entries_examined,
                            elapsed_ms: progress.elapsed_ms,
                        }));
                    }
                };

                let outcome = measure(&root_for_thread, budget, &thread_cancel, &mut progress_cb);

                let Ok(_eg) = emit_lock.lock() else {
                    work_gate.release_if(ActiveWorkKind::Snapshotting);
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

                let event = match outcome {
                    Err(CoreError::Cancelled) => SnapshotEvent::Cancelled {
                        request_id: thread_request_id,
                        job_id,
                    },
                    Err(err) => SnapshotEvent::Failed {
                        request_id: thread_request_id,
                        job_id,
                        message: err.message(),
                    },
                    Ok(measurement) => {
                        let save_res = match (&save_existing_scope, &save_label) {
                            (Some(existing_id), _) => store.save_snapshot(
                                SaveTarget::ExistingScope {
                                    scope_id: existing_id,
                                },
                                &root_for_thread,
                                &measurement,
                                captured_generation,
                            ),
                            (None, Some(label)) => store.save_snapshot(
                                SaveTarget::NewScope {
                                    label,
                                    consented: is_new_consented,
                                },
                                &root_for_thread,
                                &measurement,
                                captured_generation,
                            ),
                            (None, None) => Err(SnapshotStoreError::WriteFailed),
                        };
                        match save_res {
                            Ok((scope_id, record)) => {
                                if let Ok(mut g) = inner.lock() {
                                    // Retain handle in RAM only if generation is still unchanged.
                                    if store.current_generation() == captured_generation {
                                        g.session_handles.insert(scope_id.clone(), root_for_thread);
                                    }
                                }
                                SnapshotEvent::Finished(Box::new(SnapshotSavedPayload {
                                    request_id: thread_request_id,
                                    job_id,
                                    scope_id,
                                    record,
                                }))
                            }
                            Err(err) => SnapshotEvent::Failed {
                                request_id: thread_request_id,
                                job_id,
                                message: err.message(),
                            },
                        }
                    }
                };

                {
                    let Ok(mut g) = inner.lock() else {
                        work_gate.release_if(ActiveWorkKind::Snapshotting);
                        return;
                    };
                    if g.active.as_ref().is_some_and(|a| a.job_id == job_id) {
                        g.active = None;
                    } else {
                        work_gate.release_if(ActiveWorkKind::Snapshotting);
                        return;
                    }
                }
                work_gate.release_if(ActiveWorkKind::Snapshotting);

                if let Ok(mut sink) = emit_cell.lock() {
                    sink(event);
                }
            });

        match spawned {
            Ok(handle) => {
                guard.active = Some(ActiveSnapshot {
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
                self.work_gate.release_if(ActiveWorkKind::Snapshotting);
                Err("Could not start snapshot thread")
            }
        }
    }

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
        self.work_gate.release_if(ActiveWorkKind::Snapshotting);
        handle
    }

    pub fn cancel_and_wait(&self, timeout: Duration) {
        let Some(handle) = self.cancel_request(None) else {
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

    /// Stops any active snapshot, advances generation, forgets one scope, and removes its handle.
    pub fn forget_scope(&self, scope_id: &str) -> Result<(), String> {
        self.store.bump_memory_generation();
        self.cancel_and_wait(Duration::from_secs(1));
        if let Ok(mut guard) = self.inner.lock() {
            guard.session_handles.remove(scope_id);
        }
        self.store
            .forget_scope(scope_id)
            .map_err(|e| e.message().to_string())
    }

    /// Stops any active snapshot, advances generation, deletes all history, and clears RAM handles.
    pub fn delete_all_history(&self) -> Result<(), String> {
        self.store.bump_memory_generation();
        self.cancel_and_wait(Duration::from_secs(1));
        if let Ok(mut guard) = self.inner.lock() {
            guard.session_handles.clear();
            guard.pending_picks.clear();
        }
        self.store
            .delete_all_history()
            .map_err(|e| e.message().to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use whatgrew::{FileIdentity, VolumeId};

    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "whatgrew_m24_ctrl_{}_{}_{tag}",
                std::process::id(),
                nanos
            ))
            .join("snapshots.sqlite")
    }

    fn root(ser: u64, fid: u128) -> ActivityRootInfo {
        ActivityRootInfo {
            label: "demo".to_string(),
            scope_description: "Local fixed folder",
            path: PathBuf::from(r"C:\fake\demo"),
            volume_id: VolumeId::new("vol-1").unwrap(),
            root_identity: FileIdentity::new(ser, fid),
        }
    }

    fn complete_measurement(bytes: u64, ts: i64) -> SnapshotMeasurement {
        SnapshotMeasurement {
            started_ms: ts - 10,
            finished_ms: ts,
            schema_version: 1,
            policy_version: 1,
            allocation_metric: "allocated_unique_v1",
            complete: true,
            allocated_bytes: Some(bytes),
            file_count: 1,
            entries_examined: 2,
            unreadable_dirs: 0,
            unreadable_files: 0,
            cloud_only_files: 0,
            skips_redirect: 0,
            skips_mount: 0,
            skips_other: 0,
            depth_limit_hit: false,
            budget_hit: false,
            failure_reason: None,
            volume_space: None,
            root_verified_after: true,
        }
    }

    #[test]
    fn h14_mutual_exclusion_and_h15_clear_during_pending_snapshot() {
        let db = temp_db("h14_h15");
        let gate = WorkGate::default();
        let store = Arc::new(SnapshotStore::new(db.clone()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);

        let ctrl = SnapshotController::new(
            Arc::new(move |_, _, cancel, on_progress| {
                on_progress(SnapshotProgress {
                    entries_examined: 1,
                    elapsed_ms: 0,
                });
                let _ = entered_tx.send(());
                if let Ok(rx) = release_rx.lock() {
                    let _ = rx.recv();
                }
                if cancel.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                Ok(complete_measurement(50_000, 2_000))
            }),
            gate.clone(),
            Arc::clone(&store),
        );

        let pick = ctrl.stage_pick(root(1, 1)).unwrap();

        // Recording or Investigating blocks snapshot start.
        assert!(gate.try_acquire(ActiveWorkKind::Recording));
        assert_eq!(
            ctrl.start(
                "snap-busy".to_string(),
                SnapshotTargetSpec::NewScope {
                    pick_id: pick.pick_id.clone(),
                    label: "demo".to_string(),
                    consented: true,
                },
                ScanBudget::default(),
                |_| {}
            ),
            Err(CoreError::ActivityBusy.message())
        );
        gate.release_if(ActiveWorkKind::Recording);

        // Start real pending snapshot, verify it blocks Recording and Investigating.
        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        ctrl.start(
            "snap-1".to_string(),
            SnapshotTargetSpec::NewScope {
                pick_id: pick.pick_id,
                label: "demo".to_string(),
                consented: true,
            },
            ScanBudget::default(),
            move |ev| events_clone.lock().unwrap().push(ev),
        )
        .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(gate.current(), ActiveWorkKind::Snapshotting);
        assert!(!gate.try_acquire(ActiveWorkKind::Recording));
        assert!(!gate.try_acquire(ActiveWorkKind::Investigating));

        // Delete all history while pending -> cancels cleanly, prevents commit, never writes DB!
        let deleter = thread::spawn(move || {
            let _ = release_tx.send(());
        });
        ctrl.delete_all_history().unwrap();
        deleter.join().unwrap();
        assert_eq!(gate.current(), ActiveWorkKind::Idle);
        assert!(ctrl.list_scopes().unwrap().is_empty());
        assert!(!db.exists());
        if let Some(parent) = db.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}
