//! Coordinates optional in-app automatic storage history using `HistoryScheduler`,
//! `SnapshotStore`, `LocationStore`, and the shared `WorkGate`.
//!
//! Guarantees:
//! - Off by default (`A01`); starts no worker threads or DB writes without consent.
//! - Uses `Condvar::wait_timeout` (no busy polling).
//! - Preempts automatic scans immediately when the user starts interactive work (`A09`).
//! - Cancels and stops cleanly on pause, consent revocation, history clear, or shutdown (`A08`, `A15`, `A16`).
//! - Revalidates root and volume identity before every unattended scan (`A10`, `A11`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use whatgrew::{
    measure_folder_snapshot, probe_activity_root, probe_volume_space, ActivityRootInfo,
    CancelToken, Cancellation, CoreError, ScanBudget, SnapshotMeasurement, VolumeSpaceReading,
};

use crate::activity_controller::{ActiveWorkKind, WorkGate};
use crate::history_scheduler::{DueTask, HistoryClock, HistoryScheduler, SystemHistoryClock};
use crate::location_store::LocationStore;
use crate::snapshot_store::{SnapshotStore, VerifyScopeMatch};

pub type ProbeRootFn =
    Arc<dyn Fn(&std::path::Path) -> Result<ActivityRootInfo, CoreError> + Send + Sync>;
pub type AutoMeasureFn = Arc<
    dyn Fn(
            &ActivityRootInfo,
            ScanBudget,
            &dyn Cancellation,
        ) -> Result<SnapshotMeasurement, CoreError>
        + Send
        + Sync,
>;
pub type ProbeVolumeFn = Arc<dyn Fn(&ActivityRootInfo) -> Option<VolumeSpaceReading> + Send + Sync>;
pub type HistoryEventSink = Arc<dyn Fn(&str) + Send + Sync>;

struct Inner {
    scheduler: HistoryScheduler,
    active_cancel: Option<CancelToken>,
    active_scope_id: Option<String>,
    consent_generations: HashMap<String, u64>,
    stopping: bool,
    worker_started: bool,
    tick_requested: bool,
}

/// Thread-safe coordinator for opt-in automatic storage history while WhatGrew is open.
pub struct HistoryController {
    store: Arc<SnapshotStore>,
    locations: Arc<LocationStore>,
    work_gate: WorkGate,
    clock: Arc<dyn HistoryClock>,
    probe_root: ProbeRootFn,
    measure: AutoMeasureFn,
    probe_volume: ProbeVolumeFn,
    inner: Arc<(Mutex<Inner>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
    shutting_down: AtomicBool,
    event_sink: Mutex<Option<HistoryEventSink>>,
    last_cleanup_warning: Mutex<Option<String>>,
}

impl HistoryController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<SnapshotStore>,
        locations: Arc<LocationStore>,
        work_gate: WorkGate,
        clock: Arc<dyn HistoryClock>,
        probe_root: ProbeRootFn,
        measure: AutoMeasureFn,
        probe_volume: ProbeVolumeFn,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            locations,
            work_gate,
            clock,
            probe_root,
            measure,
            probe_volume,
            inner: Arc::new((
                Mutex::new(Inner {
                    scheduler: HistoryScheduler::new(),
                    active_cancel: None,
                    active_scope_id: None,
                    consent_generations: HashMap::new(),
                    stopping: false,
                    worker_started: false,
                    tick_requested: false,
                }),
                Condvar::new(),
            )),
            worker: Mutex::new(None),
            shutting_down: AtomicBool::new(false),
            event_sink: Mutex::new(None),
            last_cleanup_warning: Mutex::new(None),
        })
    }

    pub fn production(
        store: Arc<SnapshotStore>,
        locations: Arc<LocationStore>,
        work_gate: WorkGate,
    ) -> Arc<Self> {
        Self::new(
            store,
            locations,
            work_gate,
            Arc::new(SystemHistoryClock::new()),
            Arc::new(probe_activity_root),
            Arc::new(|root, budget, cancel| {
                measure_folder_snapshot(root, budget, cancel, &mut |_| {})
            }),
            Arc::new(probe_volume_space),
        )
    }

    pub fn set_event_sink(&self, sink: HistoryEventSink) {
        if let Ok(mut g) = self.event_sink.lock() {
            *g = Some(sink);
        }
    }

    fn notify_changed(&self, scope_id: &str) {
        if let Ok(g) = self.event_sink.lock() {
            if let Some(sink) = g.as_ref() {
                sink(scope_id);
            }
        }
    }

    pub fn location_protection_mode(&self) -> &'static str {
        self.locations.protection_mode()
    }

    pub fn has_retained_location(&self, scope_id: &str) -> bool {
        self.locations.has(scope_id)
    }

    pub fn cleanup_warning(&self) -> Option<String> {
        self.last_cleanup_warning.lock().ok()?.clone()
    }

    fn set_cleanup_warning(&self, msg: Option<String>) {
        if let Ok(mut g) = self.last_cleanup_warning.lock() {
            *g = msg;
        }
    }

    /// Retries any previously failed retained-location removal without touching valid scopes.
    pub fn retry_location_cleanup(&self) -> Result<(), String> {
        match self.locations.retry_pending_cleanup() {
            Ok(()) => {
                self.set_cleanup_warning(None);
                self.notify_changed("");
                Ok(())
            }
            Err(err) => {
                let msg = err.message().to_string();
                self.set_cleanup_warning(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    /// Loads persisted opt-in monitors and DPAPI locations on startup, prunes expired rows
    /// even when all monitors are disabled (`P08`), reconciles stale location references against
    /// authoritative SQLite consent, and starts the sleeping worker ONLY if at least one
    /// monitor is enabled (`A01`, `A02`).
    pub fn initialize_from_store(self: &Arc<Self>) -> Result<(), String> {
        let mut startup_warning: Option<String> = None;
        if let Err(err) = self.locations.load_persisted() {
            startup_warning = Some(err.message().to_string());
        }
        let now_wall = self.clock.wall_ms();
        let now_mono = self.clock.monotonic_ms();
        // Always run automatic expiration even when zero monitors are enabled (P08).
        self.store
            .prune_automatic_history(now_wall)
            .map_err(|e| e.message().to_string())?;
        let active = self
            .store
            .list_active_monitors()
            .map_err(|e| e.message().to_string())?;
        let authorized_ids: HashSet<String> = active.iter().map(|e| e.scope_id.clone()).collect();
        if let Err(err) = self.locations.reconcile_with_authorized(&authorized_ids) {
            startup_warning = Some(err.message().to_string());
        }
        self.set_cleanup_warning(startup_warning);
        if active.is_empty() {
            return Ok(());
        }
        let mut schedulable_count = 0usize;
        {
            let (lock, cv) = &*self.inner;
            let mut g = lock
                .lock()
                .map_err(|_| "History controller unavailable".to_string())?;
            for entry in active {
                g.consent_generations
                    .insert(entry.scope_id.clone(), entry.consent_generation);
                if !self.locations.has(&entry.scope_id) {
                    let _ = self.store.update_monitor_status(
                        &entry.scope_id,
                        "needs_reselection",
                        Some("Reselect this folder to resume automatic checks."),
                        None,
                        None,
                        None,
                        None,
                        now_wall,
                    );
                    continue;
                }
                schedulable_count += 1;
                g.scheduler.upsert_scope(
                    entry.scope_id,
                    entry.volume_token,
                    true,
                    entry.paused,
                    entry.retention_days,
                    entry.last_folder_run_ms,
                    entry.last_volume_run_ms,
                    now_mono,
                    now_wall,
                );
            }
            cv.notify_all();
        }
        if schedulable_count > 0 {
            self.ensure_worker_started();
        }
        Ok(())
    }

    fn ensure_worker_started(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let (lock, _) = &*self.inner;
        let should_spawn = {
            let Ok(mut g) = lock.lock() else {
                return;
            };
            if g.worker_started || g.stopping {
                return;
            }
            g.worker_started = true;
            true
        };
        if !should_spawn {
            return;
        }
        let me = Arc::clone(self);
        if let Ok(handle) = thread::Builder::new()
            .name("whatgrew-history-scheduler".to_string())
            .spawn(move || me.worker_loop())
        {
            if let Ok(mut w) = self.worker.lock() {
                *w = Some(handle);
            }
        }
    }

    /// Enables automatic history ONLY after explicit consent and retains the location separately.
    pub fn enable_monitoring(
        self: &Arc<Self>,
        scope_id: &str,
        authorized_path: PathBuf,
        retention_days: i64,
        consented: bool,
    ) -> Result<(), String> {
        if !consented {
            return Err("Explicit consent is required to enable automatic history.".to_string());
        }
        let probed = (self.probe_root)(&authorized_path).map_err(|e| e.message().to_string())?;
        match self
            .store
            .verify_root_matches_scope(scope_id, &probed)
            .map_err(|e| e.message().to_string())?
        {
            VerifyScopeMatch::Matched => {}
            VerifyScopeMatch::Mismatch { reason } => return Err(reason.to_string()),
        }
        self.locations
            .set(scope_id, authorized_path)
            .map_err(|e| e.message().to_string())?;
        let now_wall = self.clock.wall_ms();
        let now_mono = self.clock.monotonic_ms();
        let (_auto_gen, consent_gen, volume_token) =
            match self
                .store
                .enable_monitoring(scope_id, retention_days, true, now_wall)
            {
                Ok(tuple) => tuple,
                Err(db_err) => {
                    // Roll back retained reference if authoritative DB consent write failed.
                    if let Err(rm_err) = self.locations.remove(scope_id) {
                        self.set_cleanup_warning(Some(rm_err.message().to_string()));
                        return Err(format!("{} {}", db_err.message(), rm_err.message()));
                    }
                    return Err(db_err.message().to_string());
                }
            };
        {
            let (lock, cv) = &*self.inner;
            let mut g = lock
                .lock()
                .map_err(|_| "History controller unavailable".to_string())?;
            g.consent_generations
                .insert(scope_id.to_string(), consent_gen);
            g.scheduler.upsert_scope(
                scope_id.to_string(),
                volume_token,
                true,
                false,
                retention_days,
                None,
                None,
                now_mono,
                now_wall,
            );
            g.tick_requested = true;
            cv.notify_all();
        }
        self.ensure_worker_started();
        self.notify_changed(scope_id);
        Ok(())
    }

    pub fn set_paused(&self, scope_id: &str, paused: bool) -> Result<(), String> {
        let now_wall = self.clock.wall_ms();
        let now_mono = self.clock.monotonic_ms();
        self.store
            .set_monitoring_paused(scope_id, paused, now_wall)
            .map_err(|e| e.message().to_string())?;
        let (lock, cv) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            g.scheduler.set_paused(scope_id, paused, now_mono, now_wall);
            if paused && g.active_scope_id.as_deref() == Some(scope_id) {
                if let Some(cancel) = g.active_cancel.as_ref() {
                    cancel.cancel();
                }
            }
            cv.notify_all();
        }
        self.notify_changed(scope_id);
        Ok(())
    }

    pub fn set_retention_days(&self, scope_id: &str, retention_days: i64) -> Result<(), String> {
        let now_wall = self.clock.wall_ms();
        self.store
            .set_monitoring_retention(scope_id, retention_days, now_wall)
            .map_err(|e| e.message().to_string())?;
        let (lock, cv) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            g.scheduler.set_retention_days(scope_id, retention_days);
            cv.notify_all();
        }
        self.notify_changed(scope_id);
        Ok(())
    }

    /// Triggers an immediate manual check on the monitored scope without waiting for 6 h.
    pub fn check_now(self: &Arc<Self>, scope_id: &str) -> Result<(), String> {
        let now_wall = self.clock.wall_ms();
        let now_mono = self.clock.monotonic_ms();
        let active = self
            .store
            .list_active_monitors()
            .map_err(|e| e.message().to_string())?;
        let Some(entry) = active.into_iter().find(|e| e.scope_id == scope_id) else {
            return Err("Automatic history is not enabled for this folder.".to_string());
        };
        if !self.locations.has(scope_id) {
            return Err("Reselect this folder before checking again.".to_string());
        }
        {
            let (lock, cv) = &*self.inner;
            let mut g = lock
                .lock()
                .map_err(|_| "History controller unavailable".to_string())?;
            g.consent_generations
                .insert(entry.scope_id.clone(), entry.consent_generation);
            g.scheduler.upsert_scope(
                entry.scope_id,
                entry.volume_token,
                true,
                false,
                entry.retention_days,
                None,
                None,
                now_mono,
                now_wall,
            );
            g.tick_requested = true;
            cv.notify_all();
        }
        self.ensure_worker_started();
        Ok(())
    }

    /// Stops automatic monitoring, revokes consent, removes retained path, and preserves manual baselines (`A15`, `P01`).
    /// Never swallows reference cleanup failures; keeps monitoring stopped even if cleanup fails.
    pub fn stop_monitoring(&self, scope_id: &str) -> Result<(), String> {
        let now_wall = self.clock.wall_ms();
        // Bump generation and cancel active scan FIRST so no late write can commit.
        self.store.bump_memory_auto_generation();
        {
            let (lock, cv) = &*self.inner;
            if let Ok(mut g) = lock.lock() {
                g.scheduler.remove_scope(scope_id);
                g.consent_generations.remove(scope_id);
                if g.active_scope_id.as_deref() == Some(scope_id) {
                    if let Some(cancel) = g.active_cancel.as_ref() {
                        cancel.cancel();
                    }
                }
                cv.notify_all();
            }
        }
        // Authoritative SQLite revocation happens before disk cleanup so a failed removal
        // can NEVER keep monitoring enabled across a restart.
        let db_res = self.store.stop_monitoring(scope_id, now_wall);
        let loc_res = self.locations.remove(scope_id);
        match (db_res, loc_res) {
            (Ok(()), Ok(())) => {
                if !self.locations.has_pending_cleanup() {
                    self.set_cleanup_warning(None);
                }
                self.notify_changed(scope_id);
                Ok(())
            }
            (Err(e), Ok(())) => {
                self.notify_changed(scope_id);
                Err(e.message().to_string())
            }
            (Ok(()), Err(loc_err)) => {
                let msg = loc_err.message().to_string();
                self.set_cleanup_warning(Some(msg.clone()));
                self.notify_changed(scope_id);
                Err(msg)
            }
            (Err(db_err), Err(loc_err)) => {
                let msg = format!("{} {}", db_err.message(), loc_err.message());
                self.set_cleanup_warning(Some(loc_err.message().to_string()));
                self.notify_changed(scope_id);
                Err(msg)
            }
        }
    }

    /// Deletes automatic observations for one scope (invalidating in-flight auto writes first).
    pub fn delete_automatic_history(&self, scope_id: &str) -> Result<(), String> {
        self.store.bump_memory_auto_generation();
        self.preempt_for_user_work(Duration::from_secs(1));
        self.store
            .delete_automatic_history(scope_id)
            .map_err(|e| e.message().to_string())?;
        self.notify_changed(scope_id);
        Ok(())
    }

    pub fn forget_scope(&self, scope_id: &str) -> Result<(), String> {
        self.store.bump_memory_auto_generation();
        {
            let (lock, cv) = &*self.inner;
            if let Ok(mut g) = lock.lock() {
                g.scheduler.remove_scope(scope_id);
                g.consent_generations.remove(scope_id);
                if g.active_scope_id.as_deref() == Some(scope_id) {
                    if let Some(cancel) = g.active_cancel.as_ref() {
                        cancel.cancel();
                    }
                }
                cv.notify_all();
            }
        }
        match self.locations.remove(scope_id) {
            Ok(()) => {
                if !self.locations.has_pending_cleanup() {
                    self.set_cleanup_warning(None);
                }
                Ok(())
            }
            Err(err) => {
                let msg = err.message().to_string();
                self.set_cleanup_warning(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    pub fn clear_all(&self) -> Result<(), String> {
        self.store.bump_memory_auto_generation();
        {
            let (lock, cv) = &*self.inner;
            if let Ok(mut g) = lock.lock() {
                g.scheduler.clear();
                g.consent_generations.clear();
                if let Some(cancel) = g.active_cancel.as_ref() {
                    cancel.cancel();
                }
                cv.notify_all();
            }
        }
        match self.locations.clear_all() {
            Ok(()) => {
                self.set_cleanup_warning(None);
                Ok(())
            }
            Err(err) => {
                let msg = err.message().to_string();
                self.set_cleanup_warning(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    /// Preempts any running automatic scan so interactive user actions always win immediately (`A09`).
    pub fn preempt_for_user_work(&self, timeout: Duration) {
        {
            let (lock, cv) = &*self.inner;
            if let Ok(g) = lock.lock() {
                if let Some(cancel) = g.active_cancel.as_ref() {
                    cancel.cancel();
                }
                cv.notify_all();
            }
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let (lock, _) = &*self.inner;
            let busy = lock
                .lock()
                .map(|g| g.active_cancel.is_some())
                .unwrap_or(false);
            if !busy {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Stops the scheduler thread cleanly within `timeout` (`A08`).
    pub fn shutdown(&self, timeout: Duration) {
        self.shutting_down.store(true, Ordering::Release);
        {
            let (lock, cv) = &*self.inner;
            if let Ok(mut g) = lock.lock() {
                g.stopping = true;
                if let Some(cancel) = g.active_cancel.as_ref() {
                    cancel.cancel();
                }
                cv.notify_all();
            }
        }
        let handle = self.worker.lock().ok().and_then(|mut w| w.take());
        if let Some(h) = handle {
            let deadline = Instant::now() + timeout;
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }

    /// Executes one due scheduler step synchronously (exposed for deterministic `A03–A19` tests).
    pub fn run_one_due_step(&self) -> bool {
        let now_mono = self.clock.monotonic_ms();
        let now_wall = self.clock.wall_ms();
        let (task, consent_gen) = {
            let (lock, _) = &*self.inner;
            let Ok(mut g) = lock.lock() else {
                return false;
            };
            if g.stopping {
                return false;
            }
            let Some(task) = g.scheduler.poll_due(now_mono, now_wall) else {
                return false;
            };
            let cg = match &task {
                DueTask::FolderSnapshot { scope_id, .. } => {
                    g.consent_generations.get(scope_id).copied()
                }
                DueTask::VolumeSample { .. } => Some(0),
            };
            (task, cg)
        };

        // Yield cleanly to any interactive work (`Recording`, `Investigating`, manual `Snapshotting`).
        if !self.work_gate.try_acquire(ActiveWorkKind::AutoHistory) {
            if let DueTask::FolderSnapshot { scope_id, .. } = &task {
                let _ = self.store.update_monitor_status(
                    scope_id,
                    "deferred",
                    Some("Waiting for your active scan or recording to finish."),
                    None,
                    None,
                    None,
                    None,
                    now_wall,
                );
                self.notify_changed(scope_id);
            }
            return false;
        }

        let cancel = CancelToken::new();
        {
            let (lock, _) = &*self.inner;
            if let Ok(mut g) = lock.lock() {
                if g.stopping {
                    self.work_gate.release_if(ActiveWorkKind::AutoHistory);
                    return false;
                }
                g.active_cancel = Some(cancel.clone());
                g.active_scope_id = match &task {
                    DueTask::FolderSnapshot { scope_id, .. } => Some(scope_id.clone()),
                    DueTask::VolumeSample { .. } => None,
                };
            }
        }

        let captured_auto_gen = self.store.current_auto_generation();
        match task {
            DueTask::FolderSnapshot {
                scope_id,
                volume_token: _,
                retention_days: _,
            } => {
                let Some(cg) = consent_gen else {
                    self.finish_active();
                    return true;
                };
                self.execute_folder_task(&scope_id, cg, captured_auto_gen, &cancel);
            }
            DueTask::VolumeSample {
                volume_token,
                scope_ids,
                max_retention_days: _,
            } => {
                self.execute_volume_task(&volume_token, &scope_ids, captured_auto_gen);
            }
        }

        self.finish_active();
        true
    }

    fn finish_active(&self) {
        let (lock, _) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            g.active_cancel = None;
            g.active_scope_id = None;
        }
        self.work_gate.release_if(ActiveWorkKind::AutoHistory);
    }

    fn execute_folder_task(
        &self,
        scope_id: &str,
        captured_consent_gen: u64,
        captured_auto_gen: u64,
        cancel: &CancelToken,
    ) {
        let now_mono = self.clock.monotonic_ms();
        let now_wall = self.clock.wall_ms();
        let Some(path) = self.locations.get(scope_id) else {
            let _ = self.store.update_monitor_status(
                scope_id,
                "needs_reselection",
                Some("Reselect this folder to resume automatic checks."),
                None,
                None,
                None,
                None,
                now_wall,
            );
            self.mark_folder_schedule(scope_id, now_mono, now_wall);
            self.notify_changed(scope_id);
            return;
        };

        let root = match (self.probe_root)(&path) {
            Ok(r) => r,
            Err(_) => {
                let _ = self.store.update_monitor_status(
                    scope_id,
                    "unavailable",
                    Some("Folder or volume is unavailable. Check skipped."),
                    None,
                    None,
                    None,
                    None,
                    now_wall,
                );
                self.mark_folder_schedule(scope_id, now_mono, now_wall);
                self.notify_changed(scope_id);
                return;
            }
        };

        match self.store.verify_root_matches_scope(scope_id, &root) {
            Ok(VerifyScopeMatch::Matched) => {}
            Ok(VerifyScopeMatch::Mismatch { reason }) => {
                let _ = self.store.update_monitor_status(
                    scope_id,
                    "identity_mismatch",
                    Some(reason),
                    None,
                    None,
                    None,
                    None,
                    now_wall,
                );
                self.mark_folder_schedule(scope_id, now_mono, now_wall);
                self.notify_changed(scope_id);
                return;
            }
            Err(_) => {
                self.mark_folder_schedule(scope_id, now_mono, now_wall);
                return;
            }
        }

        match (self.measure)(&root, ScanBudget::default(), cancel) {
            Ok(measurement) => {
                if cancel.is_cancelled() {
                    return;
                }
                match self.store.save_auto_snapshot(
                    scope_id,
                    &root,
                    &measurement,
                    captured_auto_gen,
                    captured_consent_gen,
                    now_wall,
                ) {
                    Ok(_) => {}
                    Err(crate::snapshot_store::SnapshotStoreError::StaleGeneration) => {
                        // Revoked, deleted, or superseded by a newer consent generation:
                        // never touch monitor status or schedule for the obsolete run.
                        return;
                    }
                    Err(_) => {}
                }
            }
            Err(CoreError::Cancelled) => {
                // Preempted, paused, or revoked: do not record a fake measurement.
                return;
            }
            Err(CoreError::VolumeChanged) => {
                let _ = self.store.update_monitor_status(
                    scope_id,
                    "unavailable",
                    Some("Volume or folder changed during check. Skipped."),
                    None,
                    None,
                    None,
                    None,
                    now_wall,
                );
            }
            Err(err) => {
                let _ = self.store.update_monitor_status(
                    scope_id,
                    "unavailable",
                    Some(err.message()),
                    None,
                    None,
                    None,
                    None,
                    now_wall,
                );
            }
        }
        let end_mono = self.clock.monotonic_ms();
        let end_wall = self.clock.wall_ms();
        self.mark_folder_schedule(scope_id, end_mono, end_wall);
        self.notify_changed(scope_id);
    }

    fn execute_volume_task(
        &self,
        volume_token: &str,
        scope_ids: &[String],
        captured_auto_gen: u64,
    ) {
        let now_mono = self.clock.monotonic_ms();
        let now_wall = self.clock.wall_ms();
        let mut reading: Option<VolumeSpaceReading> = None;
        for id in scope_ids {
            let Some(path) = self.locations.get(id) else {
                continue;
            };
            let Ok(root) = (self.probe_root)(&path) else {
                continue;
            };
            if !matches!(
                self.store.verify_root_matches_scope(id, &root),
                Ok(VerifyScopeMatch::Matched)
            ) {
                continue;
            }
            if let Some(vs) = (self.probe_volume)(&root) {
                reading = Some(vs);
                break;
            }
        }
        if let Some(vs) = reading {
            let _ = self.store.save_volume_sample(
                volume_token,
                vs.available_bytes,
                vs.total_bytes,
                now_wall,
                captured_auto_gen,
                now_wall,
            );
            for id in scope_ids {
                self.notify_changed(id);
            }
        }
        let (lock, _) = &*self.inner;
        if let Ok(mut g) = lock.lock() {
            g.scheduler
                .mark_volume_done(volume_token, now_mono, now_wall);
        }
    }

    fn mark_folder_schedule(&self, scope_id: &str, now_mono: u64, now_wall: i64) {
        let (due_f, due_v) = {
            let (lock, _) = &*self.inner;
            let Ok(mut g) = lock.lock() else {
                return;
            };
            g.scheduler.mark_folder_done(scope_id, now_mono, now_wall);
            g.scheduler.due_wall_times(scope_id)
        };
        let _ = self
            .store
            .update_monitor_status(scope_id, "active", None, None, None, due_f, due_v, now_wall);
    }

    fn worker_loop(&self) {
        loop {
            let wait_dur = {
                let (lock, cv) = &*self.inner;
                let Ok(mut g) = lock.lock() else {
                    return;
                };
                if g.stopping {
                    return;
                }
                if g.tick_requested {
                    g.tick_requested = false;
                    Duration::ZERO
                } else {
                    let dur = g.scheduler.time_until_next_due(self.clock.monotonic_ms());
                    let (ng, _) = cv.wait_timeout(g, dur).unwrap_or_else(|e| e.into_inner());
                    g = ng;
                    if g.stopping {
                        return;
                    }
                    if g.tick_requested {
                        g.tick_requested = false;
                    }
                    Duration::ZERO
                }
            };
            let _ = wait_dur;
            while self.run_one_due_step() {
                if self.shutting_down.load(Ordering::Acquire) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicI64, AtomicU64};
    use std::time::{SystemTime, UNIX_EPOCH};

    use whatgrew::{FileIdentity, SnapshotFailureReason, VolumeId};

    use super::*;
    use crate::snapshot_store::SaveTarget;

    struct FakeClock {
        mono: AtomicU64,
        wall: AtomicI64,
    }

    impl FakeClock {
        fn new(wall: i64) -> Arc<Self> {
            Arc::new(Self {
                mono: AtomicU64::new(0),
                wall: AtomicI64::new(wall),
            })
        }
        fn advance(&self, ms: u64) {
            self.mono.fetch_add(ms, Ordering::SeqCst);
            self.wall.fetch_add(ms as i64, Ordering::SeqCst);
        }
    }

    impl HistoryClock for FakeClock {
        fn monotonic_ms(&self) -> u64 {
            self.mono.load(Ordering::SeqCst)
        }
        fn wall_ms(&self) -> i64 {
            self.wall.load(Ordering::SeqCst)
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "whatgrew_m25_hc_{}_{}_{tag}",
            std::process::id(),
            nanos
        ))
    }

    fn root(path: &str, vol: &str, ser: u64, fid: u128) -> ActivityRootInfo {
        ActivityRootInfo {
            label: "demo".to_string(),
            scope_description: "Local fixed folder",
            path: PathBuf::from(path),
            volume_id: VolumeId::new(vol).unwrap(),
            root_identity: FileIdentity::new(ser, fid),
        }
    }

    fn measurement(bytes: u64, ts: i64) -> SnapshotMeasurement {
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
            volume_space: Some(VolumeSpaceReading {
                available_bytes: 50_000_000,
                total_bytes: 100_000_000,
            }),
            root_verified_after: true,
        }
    }

    #[test]
    fn a01_a03_a09_a10_a11_a15_a16_lifecycle_and_safety() {
        let dir = temp_dir("lifecycle");
        let db = dir.join("snapshots.sqlite");
        let loc_file = dir.join("monitored-locations.json");
        let store = Arc::new(SnapshotStore::new(db.clone()));
        let locations = Arc::new(LocationStore::new(loc_file.clone()));
        let gate = WorkGate::default();
        let clock = FakeClock::new(1_700_000_000_000);

        // A01: zero files created without consent.
        let r = root(r"C:\fake\demo", "vol-1", 1, 1);
        let r_probe = r.clone();
        let mode = Arc::new(AtomicU64::new(0)); // 0=ok, 1=replaced, 2=offline
        let mode_p = Arc::clone(&mode);
        let clock_m = Arc::clone(&clock);
        let hc = HistoryController::new(
            Arc::clone(&store),
            Arc::clone(&locations),
            gate.clone(),
            clock.clone(),
            Arc::new(move |_| match mode_p.load(Ordering::SeqCst) {
                0 => Ok(r_probe.clone()),
                1 => Ok(root(r"C:\fake\demo", "vol-1", 1, 999)),
                _ => Err(CoreError::FolderUnreadable),
            }),
            Arc::new(move |_, _, _| Ok(measurement(42_000, clock_m.wall_ms()))),
            Arc::new(|_| {
                Some(VolumeSpaceReading {
                    available_bytes: 49_000_000,
                    total_bytes: 100_000_000,
                })
            }),
        );
        hc.initialize_from_store().unwrap();
        assert!(!db.exists());
        assert!(!loc_file.exists());

        // Seed manual baseline, then A03 enable automatic history with explicit consent.
        let g0 = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "demo",
                    consented: true,
                },
                &r,
                &measurement(40_000, clock.wall_ms()),
                g0,
            )
            .unwrap();
        // Calling without consent fails closed.
        assert!(hc
            .enable_monitoring(&scope_id, PathBuf::from(r"C:\fake\demo"), 30, false)
            .is_err());

        // Shut down worker loop before driving deterministically via run_one_due_step.
        let (_auto_g, consent_g, vol_tok) = store
            .enable_monitoring(&scope_id, 30, true, clock.wall_ms())
            .unwrap();
        locations
            .set(&scope_id, PathBuf::from(r"C:\fake\demo"))
            .unwrap();
        {
            let (lock, _) = &*hc.inner;
            let mut g = lock.lock().unwrap();
            g.consent_generations.insert(scope_id.clone(), consent_g);
            g.scheduler.upsert_scope(
                scope_id.clone(),
                vol_tok,
                true,
                false,
                30,
                None,
                None,
                clock.monotonic_ms(),
                clock.wall_ms(),
            );
        }

        // A09: interactive Investigation holds WorkGate -> auto task defers safely!
        assert!(gate.try_acquire(ActiveWorkKind::Investigating));
        assert!(!hc.run_one_due_step());
        gate.release_if(ActiveWorkKind::Investigating);

        // Eligible run writes automatic baseline (folder) + volume sample.
        assert!(hc.run_one_due_step());
        assert!(hc.run_one_due_step());
        let snaps = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(snaps.iter().filter(|s| s.origin == "manual").count(), 1);
        assert_eq!(snaps.iter().filter(|s| s.origin == "automatic").count(), 1);

        // A10: replaced folder identity skips cleanly without creating fake baseline.
        clock.advance(21_600_000);
        mode.store(1, Ordering::SeqCst);
        assert!(hc.run_one_due_step());
        assert_eq!(
            store
                .list_snapshots(&scope_id)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            1
        );

        // A11: unavailable volume skips cleanly without writing zero bytes.
        clock.advance(21_600_000);
        mode.store(2, Ordering::SeqCst);
        assert!(hc.run_one_due_step());
        assert_eq!(
            store
                .list_snapshots(&scope_id)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            1
        );

        // A15 & A16: stop monitoring revokes consent & removes retained location, preserving manual baseline!
        hc.stop_monitoring(&scope_id).unwrap();
        assert!(!locations.has(&scope_id));
        assert!(store.list_active_monitors().unwrap().is_empty());
        assert_eq!(
            store
                .list_snapshots(&scope_id)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );
        // Stale auto write after revocation MUST fail!
        assert!(store
            .save_auto_snapshot(
                &scope_id,
                &r,
                &SnapshotMeasurement {
                    failure_reason: Some(SnapshotFailureReason::Cancelled),
                    ..measurement(123, clock.wall_ms())
                },
                _auto_g,
                consent_g,
                clock.wall_ms()
            )
            .is_err());

        // Delete automatic history preserves manual baseline.
        hc.delete_automatic_history(&scope_id).unwrap();
        let final_snaps = store.list_snapshots(&scope_id).unwrap();
        assert_eq!(final_snaps.len(), 1);
        assert_eq!(final_snaps[0].origin, "manual");

        hc.shutdown(Duration::from_secs(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a08_shutdown_while_pending_exits_cleanly() {
        let dir = temp_dir("shutdown");
        let store = Arc::new(SnapshotStore::new(dir.join("snapshots.sqlite")));
        let locations = Arc::new(LocationStore::new(dir.join("locations.json")));
        let gate = WorkGate::default();
        let clock = FakeClock::new(1_700_000_000_000);
        let r = root(r"C:\fake\s", "vol-s", 1, 1);
        let r_p = r.clone();
        let hc = HistoryController::new(
            Arc::clone(&store),
            Arc::clone(&locations),
            gate.clone(),
            clock.clone(),
            Arc::new(move |_| Ok(r_p.clone())),
            Arc::new(|_, _, cancel| {
                for _ in 0..100 {
                    if cancel.is_cancelled() {
                        return Err(CoreError::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(measurement(1_000, 1_700_000_000_000))
            }),
            Arc::new(|_| None),
        );
        let g0 = store.current_generation();
        let (scope_id, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "s",
                    consented: true,
                },
                &r,
                &measurement(1_000, clock.wall_ms()),
                g0,
            )
            .unwrap();
        hc.enable_monitoring(&scope_id, PathBuf::from(r"C:\fake\s"), 30, true)
            .unwrap();
        thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        hc.shutdown(Duration::from_secs(1));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(gate.current(), ActiveWorkKind::Idle);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn p05_p06_p07_concurrent_revocation_delete_reenable_and_two_scopes() {
        use std::sync::mpsc;

        let dir = temp_dir("conc");
        let db = dir.join("snapshots.sqlite");
        let loc_file = dir.join("locations.json");
        let store = Arc::new(SnapshotStore::new(db));
        let locations = Arc::new(LocationStore::new(loc_file));
        let gate = WorkGate::default();
        let clock = FakeClock::new(1_700_000_000_000);

        let root_a = root(r"C:\fake\a", "vol-shared", 1, 10);
        let root_b = root(r"C:\fake\b", "vol-shared", 1, 20);
        let ra = root_a.clone();
        let rb = root_b.clone();

        // Deterministic rendezvous channels (zero sleeps for ordering!).
        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let block_next = Arc::new(AtomicBool::new(false));
        let block_flag = Arc::clone(&block_next);
        let rel_clone = Arc::clone(&release_rx);
        let clock_m = Arc::clone(&clock);

        let (vol_entered_tx, vol_entered_rx) = mpsc::channel::<()>();
        let (vol_release_tx, vol_release_rx) = mpsc::channel::<()>();
        let vol_release_rx = Arc::new(Mutex::new(vol_release_rx));
        let block_vol = Arc::new(AtomicBool::new(false));
        let block_vol_p = Arc::clone(&block_vol);
        let vol_rel_p = Arc::clone(&vol_release_rx);

        let hc = HistoryController::new(
            Arc::clone(&store),
            Arc::clone(&locations),
            gate.clone(),
            clock.clone(),
            Arc::new(move |p| {
                if p == ra.path {
                    Ok(ra.clone())
                } else if p == rb.path {
                    Ok(rb.clone())
                } else {
                    Err(CoreError::FolderUnreadable)
                }
            }),
            Arc::new(move |r, _, _cancel| {
                if block_flag.swap(false, Ordering::SeqCst) {
                    entered_tx.send(r.label.clone()).unwrap();
                    rel_clone
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .expect("timed out waiting for folder release signal");
                }
                Ok(measurement(55_000, clock_m.wall_ms()))
            }),
            Arc::new(move |_| {
                if block_vol_p.swap(false, Ordering::SeqCst) {
                    vol_entered_tx.send(()).unwrap();
                    vol_rel_p
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .expect("timed out waiting for volume release signal");
                }
                Some(VolumeSpaceReading {
                    available_bytes: 49_000_000,
                    total_bytes: 100_000_000,
                })
            }),
        );

        let g0 = store.current_generation();
        let (scope_a, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "a",
                    consented: true,
                },
                &root_a,
                &measurement(10_000, clock.wall_ms()),
                g0,
            )
            .unwrap();
        let (scope_b, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "b",
                    consented: true,
                },
                &root_b,
                &measurement(20_000, clock.wall_ms()),
                g0,
            )
            .unwrap();

        let seed_scope = |sid: &str, path: &str| {
            let (_ag, cg, vt) = store
                .enable_monitoring(sid, 30, true, clock.wall_ms())
                .unwrap();
            locations.set(sid, PathBuf::from(path)).unwrap();
            let (lock, _) = &*hc.inner;
            let mut g = lock.lock().unwrap();
            g.consent_generations.insert(sid.to_string(), cg);
            g.scheduler.upsert_scope(
                sid.to_string(),
                vt,
                true,
                false,
                30,
                None,
                None,
                clock.monotonic_ms(),
                clock.wall_ms(),
            );
            (_ag, cg)
        };

        // Scenario 1 (P05): scan A running when monitoring is revoked -> zero post-revocation commit.
        seed_scope(&scope_a, r"C:\fake\a");
        block_next.store(true, Ordering::SeqCst);
        let hc_w1 = Arc::clone(&hc);
        let t1 = thread::spawn(move || hc_w1.run_one_due_step());
        let _ = entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for scan entry");
        hc.stop_monitoring(&scope_a).unwrap();
        release_tx.send(()).unwrap();
        assert!(t1.join().unwrap());
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            0
        );
        // Manual baseline untouched.
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );

        // Scenario 2 & 3 (P06): automatic history cleared before pending transaction commit -> no resurrection.
        seed_scope(&scope_a, r"C:\fake\a");
        clock.advance(21_600_000);
        block_next.store(true, Ordering::SeqCst);
        let hc_w2 = Arc::clone(&hc);
        let t2 = thread::spawn(move || hc_w2.run_one_due_step());
        let _ = entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for scan entry");
        hc.delete_automatic_history(&scope_a).unwrap();
        release_tx.send(()).unwrap();
        assert!(t2.join().unwrap());
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            0
        );
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "manual")
                .count(),
            1
        );

        // Scenario 4: volume sample blocked while last monitor stops -> no volume sample committed.
        // Consume folder task first or advance to volume due.
        {
            let (lock, _) = &*hc.inner;
            lock.lock().unwrap().scheduler.mark_folder_done(
                &scope_a,
                clock.monotonic_ms(),
                clock.wall_ms(),
            );
        }
        clock.advance(300_000);
        block_vol.store(true, Ordering::SeqCst);
        let hc_wv = Arc::clone(&hc);
        let tv = thread::spawn(move || hc_wv.run_one_due_step());
        vol_entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for volume probe entry");
        hc.stop_monitoring(&scope_a).unwrap();
        vol_release_tx.send(()).unwrap();
        assert!(tv.join().unwrap());
        assert!(store
            .query_history_at(&scope_a, 0, clock.wall_ms() + 1_000, clock.wall_ms())
            .unwrap()
            .volume_samples
            .is_empty());

        // Scenario 7 (P07): revoke and re-enable A -> old generation result still rejected!
        let (old_ag, old_cg) = seed_scope(&scope_a, r"C:\fake\a");
        hc.stop_monitoring(&scope_a).unwrap();
        let (_new_ag, new_cg) = seed_scope(&scope_a, r"C:\fake\a");
        assert!(new_cg > old_cg);
        assert!(store
            .save_auto_snapshot(
                &scope_a,
                &root_a,
                &measurement(99_999, clock.wall_ms()),
                old_ag,
                old_cg,
                clock.wall_ms(),
            )
            .is_err());

        // Scenario 8: two scopes A & B share volume; revoke A while B stays authorized.
        seed_scope(&scope_b, r"C:\fake\b");
        hc.stop_monitoring(&scope_a).unwrap();
        assert!(hc.run_one_due_step()); // B folder runs cleanly
        assert_eq!(
            store
                .list_snapshots(&scope_b)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            1
        );
        assert_eq!(
            store
                .list_snapshots(&scope_a)
                .unwrap()
                .iter()
                .filter(|s| s.origin == "automatic")
                .count(),
            0
        );

        // Scenario 5: forget_scope while worker holds old state prevents commit & orphan scope.
        clock.advance(21_600_000);
        block_next.store(true, Ordering::SeqCst);
        let hc_w5 = Arc::clone(&hc);
        let t5 = thread::spawn(move || hc_w5.run_one_due_step());
        let _ = entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for scan entry");
        store.forget_scope(&scope_b).unwrap();
        hc.forget_scope(&scope_b).unwrap();
        release_tx.send(()).unwrap();
        assert!(t5.join().unwrap());
        assert!(store.list_snapshots(&scope_b).unwrap().is_empty());
        assert!(!locations.has(&scope_b));

        assert_eq!(gate.current(), ActiveWorkKind::Idle);
        hc.shutdown(Duration::from_secs(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn p01_failed_location_cleanup_during_stop_keeps_revocation_authoritative() {
        use std::io;
        use std::path::Path;

        use crate::location_store::LocationFs;

        struct LockedRemoveFs {
            locked: AtomicBool,
        }
        impl LocationFs for LockedRemoveFs {
            fn is_symlink(&self, _: &Path) -> io::Result<bool> {
                Ok(false)
            }
            fn exists(&self, p: &Path) -> bool {
                p.exists()
            }
            fn read_to_string(&self, p: &Path) -> io::Result<String> {
                fs::read_to_string(p)
            }
            fn create_dir_all(&self, d: &Path) -> io::Result<()> {
                fs::create_dir_all(d)
            }
            fn write_bytes_synced(&self, p: &Path, b: &[u8]) -> io::Result<()> {
                fs::write(p, b)
            }
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                fs::rename(from, to)
            }
            fn remove_file(&self, p: &Path) -> io::Result<()> {
                if self.locked.load(Ordering::SeqCst) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "locked file",
                    ));
                }
                match fs::remove_file(p) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                }
            }
        }

        let dir = temp_dir("stop_cleanup_fail");
        let db = dir.join("snapshots.sqlite");
        let loc_file = dir.join("monitored-locations.json");
        let ffs = Arc::new(LockedRemoveFs {
            locked: AtomicBool::new(false),
        });
        let store = Arc::new(SnapshotStore::new(db.clone()));
        let locations = Arc::new(LocationStore::with_fs(loc_file.clone(), ffs.clone()));
        let clock = FakeClock::new(1_700_000_000_000);
        let r = root(r"C:\fake\locked", "vol-l", 1, 77);
        let rp = r.clone();
        let hc = HistoryController::new(
            Arc::clone(&store),
            Arc::clone(&locations),
            WorkGate::default(),
            clock.clone(),
            Arc::new(move |_| Ok(rp.clone())),
            Arc::new(|_, _, _| Ok(measurement(1_000, 1_700_000_000_000))),
            Arc::new(|_| None),
        );
        let g0 = store.current_generation();
        let (sid, _) = store
            .save_snapshot(
                SaveTarget::NewScope {
                    label: "locked",
                    consented: true,
                },
                &r,
                &measurement(1_000, clock.wall_ms()),
                g0,
            )
            .unwrap();
        store
            .enable_monitoring(&sid, 30, true, clock.wall_ms())
            .unwrap();
        locations
            .set(&sid, PathBuf::from(r"C:\fake\locked"))
            .unwrap();

        // Fail file removal while stopping -> stop returns Err, cleanup warning set,
        // SQLite consent IS revoked, RAM path IS cleared!
        ffs.locked.store(true, Ordering::SeqCst);
        let err = hc.stop_monitoring(&sid).unwrap_err();
        assert!(!err.contains(r"C:\fake\locked"));
        assert!(hc.cleanup_warning().is_some());
        assert!(store.list_active_monitors().unwrap().is_empty());
        assert!(!locations.has(&sid));
        assert!(loc_file.exists());

        // Restart with stale file STILL locked -> does NOT restore revoked monitor!
        let restarted_locs = Arc::new(LocationStore::with_fs(loc_file.clone(), ffs.clone()));
        let restarted_hc = HistoryController::new(
            Arc::new(SnapshotStore::new(db)),
            Arc::clone(&restarted_locs),
            WorkGate::default(),
            clock,
            Arc::new(move |_| Ok(r.clone())),
            Arc::new(|_, _, _| Ok(measurement(1_000, 1_700_000_000_000))),
            Arc::new(|_| None),
        );
        restarted_hc.initialize_from_store().unwrap();
        assert!(!restarted_locs.has(&sid));
        assert!(restarted_hc.cleanup_warning().is_some());

        // Unlock and retry -> stale file deleted cleanly!
        ffs.locked.store(false, Ordering::SeqCst);
        hc.retry_location_cleanup().unwrap();
        assert!(hc.cleanup_warning().is_none());
        assert!(!loc_file.exists());

        hc.shutdown(Duration::from_secs(1));
        restarted_hc.shutdown(Duration::from_secs(1));
        let _ = fs::remove_dir_all(&dir);
    }
}
