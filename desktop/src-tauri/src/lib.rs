#![deny(unsafe_code)]

mod activity_controller;
mod controller;
mod history_controller;
mod history_scheduler;
mod location_store;
mod snapshot_compare;
mod snapshot_controller;
mod snapshot_store;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use whatgrew::{
    list_fixed_drives, probe_activity_root, probe_volume_target,
    record_target_with_folders_expecting, replay_bytes_any, replay_file_any, reveal_verified_path,
    serialize_session_document, serialize_session_input_document,
    validate_folders_for_target_with_id, ActivityBudget, CoreError, RecordingTarget,
    ValidatedFolder, VolumeId, MAX_FOLDERS,
};

use crate::activity_controller::{
    default_activity_limit, resolve_window_spec, ActiveWorkKind, ActivityController, ActivityEvent,
    ActivityRevealStore, ActivityScopeOption, ActivityScopeStore, StartScanResponse, WindowSpec,
    WorkGate,
};
use crate::controller::{ControllerEvent, RecordingController};
use crate::history_controller::HistoryController;
use crate::location_store::{persistent_protection_available, LocationStore};
use crate::snapshot_compare::{SnapshotComparison, SnapshotRecord};
use crate::snapshot_controller::{
    BindScopeResult, PendingSnapshotFolder, SnapshotController, SnapshotEvent, SnapshotTargetSpec,
};
use crate::snapshot_store::{HistorySeriesPayload, SavedScopeSummary, SnapshotStore};

const SHUTDOWN_CANCEL_TIMEOUT: Duration = Duration::from_secs(1);
const DEMO_SESSION_JSON: &str = include_str!("../../../docs/demo/demo-session.json");

#[derive(Clone, Debug, Serialize)]
struct PlatformInfo {
    mode: &'static str,
    can_pick_volume: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct VolumeOption {
    id: String,
    label: String,
}

#[derive(Clone, Debug, Serialize)]
struct PickedFolder {
    id: u64,
    label: String,
}

struct BoundVolume {
    id: String,
    target: RecordingTarget,
    volume_id: VolumeId,
    label: String,
}

/// Backend-owned opaque target table binding every selection handle to the exact `VolumeId`
/// observed at selection time.
#[derive(Default)]
struct VolumeTargetStore {
    next_id: u64,
    entries: Vec<BoundVolume>,
}

impl VolumeTargetStore {
    /// Registers `(target, volume_id, label)`.
    ///
    /// Reuses an existing handle only when BOTH `target` and `volume_id` match. If the same
    /// target path/drive now resolves to a different `VolumeId`, the old handle is expired and a
    /// new opaque handle is issued so stale selections are always rejected.
    fn register_with_id(
        &mut self,
        target: RecordingTarget,
        volume_id: VolumeId,
        label: String,
    ) -> VolumeOption {
        if let Some(existing) = self
            .entries
            .iter()
            .find(|entry| entry.target == target && entry.volume_id == volume_id)
        {
            return VolumeOption {
                id: existing.id.clone(),
                label: existing.label.clone(),
            };
        }
        // Expire any stale handle previously bound to this same path/drive.
        self.entries.retain(|entry| entry.target != target);
        self.next_id = self.next_id.wrapping_add(1);
        let id = format!("vol-{}", self.next_id);
        self.entries.push(BoundVolume {
            id: id.clone(),
            target,
            volume_id,
            label: label.clone(),
        });
        VolumeOption { id, label }
    }

    /// Synchronizes Windows fixed drives, expiring disconnected or replaced drive letters even
    /// when a different volume reuses the same letter.
    fn refresh_windows(&mut self, active: Vec<(RecordingTarget, VolumeId, String)>) {
        self.entries.retain(|entry| {
            active.iter().any(|(target, volume_id, _)| {
                &entry.target == target && &entry.volume_id == volume_id
            })
        });
        for (target, volume_id, label) in active {
            self.register_with_id(target, volume_id, label);
        }
    }

    /// Resolves an opaque selection handle to its `(RecordingTarget, expected VolumeId)`.
    fn resolve(&self, id: &str) -> Option<(RecordingTarget, VolumeId)> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| (entry.target.clone(), entry.volume_id.clone()))
    }

    fn snapshot(&self) -> Vec<VolumeOption> {
        self.entries
            .iter()
            .map(|entry| VolumeOption {
                id: entry.id.clone(),
                label: entry.label.clone(),
            })
            .collect()
    }

    fn selected_volume_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.label.starts_with("Selected volume"))
            .count()
    }
}

#[derive(Default)]
struct WatchedFolderStore {
    next_id: u64,
    entries: Vec<(u64, ValidatedFolder)>,
}

struct AppState {
    controller: RecordingController,
    activity: ActivityController,
    snapshots: SnapshotController,
    history: Arc<HistoryController>,
    work_gate: WorkGate,
    activity_scopes: Mutex<ActivityScopeStore>,
    activity_reveals: Arc<Mutex<ActivityRevealStore>>,
    volumes: Mutex<VolumeTargetStore>,
    folders: Mutex<WatchedFolderStore>,
}

#[derive(Clone, Debug, Serialize)]
struct HistoryProtectionInfo {
    mode: &'static str,
    persistent: bool,
}

fn current_unix_ms() -> Result<i64, String> {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "System clock is unavailable".to_string())?;
    i64::try_from(dur.as_millis()).map_err(|_| "System clock is unavailable".to_string())
}

#[tauri::command]
async fn pick_activity_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<ActivityScopeOption>, String> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "Folder could not be read".to_string())?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Folder could not be read".to_string())?;
    let root = tauri::async_runtime::spawn_blocking(move || probe_activity_root(&path))
        .await
        .map_err(|_| "Folder could not be read".to_string())?
        .map_err(|err| err.message().to_string())?;

    let mut store = state
        .activity_scopes
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    Ok(Some(store.set(root)))
}

#[tauri::command]
fn clear_activity_scope(state: State<'_, AppState>) -> Result<(), String> {
    state.activity.clear_results();
    let mut store = state
        .activity_scopes
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    store.clear();
    Ok(())
}

#[tauri::command]
async fn start_activity_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    scope_id: String,
    window_spec: WindowSpec,
    limit: Option<usize>,
) -> Result<StartScanResponse, String> {
    let root = state
        .activity_scopes
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .resolve(&scope_id)
        .ok_or_else(|| "Selected folder is no longer available".to_string())?;
    let now_ms = current_unix_ms()?;
    let window = resolve_window_spec(&window_spec, now_ms).map_err(|e| e.message().to_string())?;
    let row_limit = limit.unwrap_or_else(default_activity_limit);
    // Interactive investigation always preempts background automatic history.
    state
        .history
        .preempt_for_user_work(Duration::from_millis(500));

    state
        .activity
        .start(
            request_id,
            root,
            window,
            row_limit,
            ActivityBudget::default(),
            move |event| match event {
                ActivityEvent::Progress(payload) => {
                    let _ = app.emit("activity-progress", payload);
                }
                ActivityEvent::Finished(payload) => {
                    let _ = app.emit("activity-finished", payload);
                }
                ActivityEvent::Failed {
                    request_id,
                    job_id,
                    message,
                } => {
                    let _ = app.emit(
                        "activity-failed",
                        serde_json::json!({
                            "request_id": request_id,
                            "job_id": job_id,
                            "message": message,
                        }),
                    );
                }
                ActivityEvent::Cancelled { request_id, job_id } => {
                    let _ = app.emit(
                        "activity-cancelled",
                        serde_json::json!({
                            "request_id": request_id,
                            "job_id": job_id,
                        }),
                    );
                }
            },
        )
        .map_err(|msg| msg.to_string())
}

#[tauri::command]
fn cancel_activity_scan(state: State<'_, AppState>, request_id: Option<String>) {
    let _ = state.activity.cancel_request(request_id.as_deref());
}

#[tauri::command]
fn clear_activity_results(state: State<'_, AppState>) {
    state.activity.clear_results();
}

#[tauri::command]
async fn reveal_activity_entry(
    state: State<'_, AppState>,
    scan_id: u64,
    token: String,
) -> Result<(), String> {
    let (root, candidate) = state
        .activity_reveals
        .lock()
        .map_err(|_| "Item state is unavailable".to_string())?
        .resolve(scan_id, &token)
        .ok_or_else(|| CoreError::RevealTargetChanged.message().to_string())?;
    tauri::async_runtime::spawn_blocking(move || reveal_verified_path(&root, &candidate))
        .await
        .map_err(|_| CoreError::RevealUnavailable.message().to_string())?
        .map_err(|err| err.message().to_string())
}

#[tauri::command]
fn list_snapshot_scopes(state: State<'_, AppState>) -> Result<Vec<SavedScopeSummary>, String> {
    let mut scopes = state.snapshots.list_scopes()?;
    for scope in &mut scopes {
        scope.has_retained_location = state.history.has_retained_location(&scope.scope_id);
        if scope.has_retained_location {
            scope.needs_folder_selection = false;
        }
    }
    Ok(scopes)
}

#[tauri::command]
fn get_history_protection_info(state: State<'_, AppState>) -> HistoryProtectionInfo {
    HistoryProtectionInfo {
        mode: state.history.location_protection_mode(),
        persistent: persistent_protection_available(),
    }
}

#[tauri::command]
async fn enable_automatic_history(
    state: State<'_, AppState>,
    scope_id: String,
    retention_days: i64,
    consented: bool,
) -> Result<(), String> {
    if !consented {
        return Err("Explicit consent is required to enable automatic history.".to_string());
    }
    let path = state
        .snapshots
        .session_root_path(&scope_id)
        .ok_or_else(|| "Select this folder again before enabling automatic history.".to_string())?;
    state
        .history
        .enable_monitoring(&scope_id, path, retention_days, true)
}

#[tauri::command]
fn set_history_paused(
    state: State<'_, AppState>,
    scope_id: String,
    paused: bool,
) -> Result<(), String> {
    state.history.set_paused(&scope_id, paused)
}

#[tauri::command]
fn set_history_retention(
    state: State<'_, AppState>,
    scope_id: String,
    retention_days: i64,
) -> Result<(), String> {
    state.history.set_retention_days(&scope_id, retention_days)
}

#[tauri::command]
fn check_history_now(state: State<'_, AppState>, scope_id: String) -> Result<(), String> {
    state.history.check_now(&scope_id)
}

#[tauri::command]
fn stop_automatic_history(state: State<'_, AppState>, scope_id: String) -> Result<(), String> {
    state.history.stop_monitoring(&scope_id)
}

#[tauri::command]
async fn delete_automatic_history(
    state: State<'_, AppState>,
    scope_id: String,
) -> Result<(), String> {
    state.history.delete_automatic_history(&scope_id)
}

#[tauri::command]
fn query_scope_history(
    state: State<'_, AppState>,
    scope_id: String,
    from_ms: i64,
    until_ms: i64,
) -> Result<HistorySeriesPayload, String> {
    state
        .snapshots
        .store()
        .query_history(&scope_id, from_ms, until_ms)
        .map_err(|e| e.message().to_string())
}

#[tauri::command]
async fn pick_snapshot_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<PendingSnapshotFolder>, String> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "Folder could not be read".to_string())?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Folder could not be read".to_string())?;
    let root = tauri::async_runtime::spawn_blocking(move || probe_activity_root(&path))
        .await
        .map_err(|_| "Folder could not be read".to_string())?
        .map_err(|err| err.message().to_string())?;
    state
        .snapshots
        .stage_pick(root)
        .map(Some)
        .map_err(|msg| msg.to_string())
}

#[tauri::command]
fn seed_snapshot_from_activity(
    state: State<'_, AppState>,
    scope_id: String,
) -> Result<PendingSnapshotFolder, String> {
    let root = state
        .activity_scopes
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .resolve(&scope_id)
        .ok_or_else(|| "Selected folder is no longer available".to_string())?;
    state
        .snapshots
        .stage_pick(root)
        .map_err(|msg| msg.to_string())
}

#[tauri::command]
async fn bind_snapshot_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    scope_id: String,
) -> Result<Option<BindScopeResult>, String> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "Folder could not be read".to_string())?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Folder could not be read".to_string())?;
    let root = tauri::async_runtime::spawn_blocking(move || probe_activity_root(&path))
        .await
        .map_err(|_| "Folder could not be read".to_string())?
        .map_err(|err| err.message().to_string())?;
    state
        .snapshots
        .bind_reselected_folder(&scope_id, root)
        .map(Some)
}

#[tauri::command]
async fn start_snapshot_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    target: SnapshotTargetSpec,
) -> Result<StartScanResponse, String> {
    // Manual snapshot always takes priority over background automatic history.
    state
        .history
        .preempt_for_user_work(Duration::from_millis(500));
    state
        .snapshots
        .start(
            request_id,
            target,
            whatgrew::ScanBudget::default(),
            move |event| match event {
                SnapshotEvent::Progress(payload) => {
                    let _ = app.emit("snapshot-progress", payload);
                }
                SnapshotEvent::Finished(payload) => {
                    let _ = app.emit("snapshot-finished", payload);
                }
                SnapshotEvent::Failed {
                    request_id,
                    job_id,
                    message,
                } => {
                    let _ = app.emit(
                        "snapshot-failed",
                        serde_json::json!({
                            "request_id": request_id,
                            "job_id": job_id,
                            "message": message,
                        }),
                    );
                }
                SnapshotEvent::Cancelled { request_id, job_id } => {
                    let _ = app.emit(
                        "snapshot-cancelled",
                        serde_json::json!({
                            "request_id": request_id,
                            "job_id": job_id,
                        }),
                    );
                }
            },
        )
        .map_err(|msg| msg.to_string())
}

#[tauri::command]
fn cancel_snapshot_scan(state: State<'_, AppState>, request_id: Option<String>) {
    let _ = state.snapshots.cancel_request(request_id.as_deref());
}

#[tauri::command]
fn list_scope_snapshots(
    state: State<'_, AppState>,
    scope_id: String,
) -> Result<Vec<SnapshotRecord>, String> {
    state
        .snapshots
        .store()
        .list_snapshots(&scope_id)
        .map_err(|e| e.message().to_string())
}

#[tauri::command]
fn compare_scope_snapshots(
    state: State<'_, AppState>,
    scope_id: String,
    previous_id: Option<i64>,
    current_id: Option<i64>,
) -> Result<Option<SnapshotComparison>, String> {
    state
        .snapshots
        .store()
        .compare_scope(&scope_id, previous_id, current_id)
        .map_err(|e| e.message().to_string())
}

#[tauri::command]
fn get_location_cleanup_warning(state: State<'_, AppState>) -> Option<String> {
    state.history.cleanup_warning()
}

#[tauri::command]
fn retry_location_cleanup(state: State<'_, AppState>) -> Result<(), String> {
    state.history.retry_location_cleanup()
}

#[tauri::command]
async fn forget_snapshot_scope(state: State<'_, AppState>, scope_id: String) -> Result<(), String> {
    // Delete authoritative SQLite scope FIRST so a failed file cleanup never keeps consent alive.
    let db_res = state.snapshots.forget_scope(&scope_id);
    let loc_res = state.history.forget_scope(&scope_id);
    match (db_res, loc_res) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) => Err(e),
        (Ok(()), Err(e)) => Err(e),
        (Err(e1), Err(e2)) => Err(format!("{e1} {e2}")),
    }
}

#[tauri::command]
async fn delete_all_snapshot_history(state: State<'_, AppState>) -> Result<(), String> {
    // Delete authoritative SQLite history FIRST, then surface any retained-location cleanup error.
    let db_res = state.snapshots.delete_all_history();
    let loc_res = state.history.clear_all();
    match (db_res, loc_res) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) => Err(e),
        (Ok(()), Err(e)) => Err(e),
        (Err(e1), Err(e2)) => Err(format!("{e1} {e2}")),
    }
}

#[tauri::command]
fn open_sample_session() -> Result<String, String> {
    let doc =
        replay_bytes_any(DEMO_SESSION_JSON.as_bytes()).map_err(|err| err.message().to_string())?;
    Ok(serialize_session_document(&doc))
}

#[tauri::command]
fn get_platform_info() -> PlatformInfo {
    if cfg!(windows) {
        PlatformInfo {
            mode: "windows",
            can_pick_volume: false,
        }
    } else if cfg!(any(target_os = "linux", target_os = "macos")) {
        PlatformInfo {
            mode: "unix",
            can_pick_volume: true,
        }
    } else {
        PlatformInfo {
            mode: "unsupported",
            can_pick_volume: false,
        }
    }
}

#[tauri::command]
async fn list_volumes(state: State<'_, AppState>) -> Result<Vec<VolumeOption>, String> {
    if cfg!(windows) {
        // Perform all OS volume probes off the UI thread with no Mutex held.
        let active = tauri::async_runtime::spawn_blocking(|| {
            let mut found = Vec::new();
            for drive in list_fixed_drives() {
                let target = RecordingTarget::WindowsDrive(drive);
                if let Ok(volume_id) = probe_volume_target(&target) {
                    let label = format!("{}:", char::from(drive.as_ascii_upper()));
                    found.push((target, volume_id, label));
                }
            }
            found
        })
        .await
        .map_err(|_| "Volume state is unavailable".to_string())?;

        let mut store = state
            .volumes
            .lock()
            .map_err(|_| "Volume state is unavailable".to_string())?;
        store.refresh_windows(active);
        return Ok(store.snapshot());
    }

    if cfg!(any(target_os = "linux", target_os = "macos")) {
        let home_probe = tauri::async_runtime::spawn_blocking(|| {
            let home = std::env::var_os("HOME")?;
            let target = RecordingTarget::parse_unix_path(&home).ok()?;
            let volume_id = probe_volume_target(&target).ok()?;
            Some((target, volume_id))
        })
        .await
        .map_err(|_| "Volume state is unavailable".to_string())?;

        let mut store = state
            .volumes
            .lock()
            .map_err(|_| "Volume state is unavailable".to_string())?;
        if let Some((target, volume_id)) = home_probe {
            store.register_with_id(target, volume_id, "Home volume".to_string());
        }
        return Ok(store.snapshot());
    }

    Ok(Vec::new())
}

#[tauri::command]
async fn pick_volume(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<VolumeOption>, String> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Err("Volume folder selection is only used on Linux and macOS".to_string());
    }
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "Volume target could not be read".to_string())?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Volume target could not be read".to_string())?;

    // Validate off the UI thread with no locks held.
    let (target, volume_id) = tauri::async_runtime::spawn_blocking(move || {
        let target = RecordingTarget::parse_unix_path(path.as_os_str())?;
        let volume_id = probe_volume_target(&target)?;
        Ok::<_, CoreError>((target, volume_id))
    })
    .await
    .map_err(|_| "Volume target could not be read".to_string())?
    .map_err(|err| err.message().to_string())?;

    let mut store = state
        .volumes
        .lock()
        .map_err(|_| "Volume state is unavailable".to_string())?;
    let count = store.selected_volume_count();
    let label = if count == 0 {
        "Selected volume".to_string()
    } else {
        format!("Selected volume ({})", count + 1)
    };
    Ok(Some(store.register_with_id(target, volume_id, label)))
}

#[tauri::command]
async fn pick_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    volume_id: String,
) -> Result<Option<PickedFolder>, String> {
    let (target, expected_volume_id) = state
        .volumes
        .lock()
        .map_err(|_| "Volume state is unavailable".to_string())?
        .resolve(&volume_id)
        .ok_or_else(|| "Selected volume is no longer available".to_string())?;

    let folder_count = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .entries
        .len();
    if folder_count >= MAX_FOLDERS {
        return Err("Too many folders".to_string());
    }

    // Re-probe target off the UI thread with no locks held.
    let check_target = target.clone();
    let check_expected = expected_volume_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let current = probe_volume_target(&check_target)?;
        if current != check_expected {
            return Err(CoreError::VolumeChanged);
        }
        Ok::<_, CoreError>(())
    })
    .await
    .map_err(|_| "Volume state is unavailable".to_string())?
    .map_err(|err| err.message().to_string())?;

    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "Folder could not be read".to_string())?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Folder could not be read".to_string())?;

    // Snapshot existing folder paths, release lock, then validate off the UI thread.
    let mut candidates: Vec<PathBuf> = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .entries
        .iter()
        .map(|(_, f)| f.path().to_path_buf())
        .collect();
    candidates.push(path);

    let validated = tauri::async_runtime::spawn_blocking(move || {
        validate_folders_for_target_with_id(&target, &expected_volume_id, &candidates)
    })
    .await
    .map_err(|_| "Folder could not be read".to_string())?
    .map_err(|err| err.message().to_string())?;

    let Some(added) = validated.into_iter().last() else {
        return Err("Folder could not be read".to_string());
    };
    let mut store = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    if store.entries.len() >= MAX_FOLDERS {
        return Err("Too many folders".to_string());
    }
    store.next_id = store.next_id.wrapping_add(1);
    let id = store.next_id;
    let label = added.label().to_string();
    store.entries.push((id, added));
    Ok(Some(PickedFolder { id, label }))
}

#[tauri::command]
fn remove_folder(state: State<'_, AppState>, id: u64) -> Result<(), String> {
    let mut store = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    store.entries.retain(|(entry_id, _)| *entry_id != id);
    Ok(())
}

#[tauri::command]
fn clear_folders(state: State<'_, AppState>) -> Result<(), String> {
    let mut store = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    store.entries.clear();
    Ok(())
}

#[tauri::command]
async fn start_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    volume_id: String,
    seconds: u64,
) -> Result<(), String> {
    let (target, expected_volume_id) = state
        .volumes
        .lock()
        .map_err(|_| "Volume state is unavailable".to_string())?
        .resolve(&volume_id)
        .ok_or_else(|| "Selected volume is no longer available".to_string())?;

    let folder_paths: Vec<PathBuf> = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .entries
        .iter()
        .map(|(_, f)| f.path().to_path_buf())
        .collect();

    // Revalidate target identity and watched folders off the UI thread with no locks held.
    let check_target = target.clone();
    let check_expected = expected_volume_id.clone();
    let check_folders = folder_paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        validate_folders_for_target_with_id(&check_target, &check_expected, &check_folders)
    })
    .await
    .map_err(|_| "Volume state is unavailable".to_string())?
    .map_err(|err| err.message().to_string())?;

    // Interactive recording always takes priority over background automatic history.
    state
        .history
        .preempt_for_user_work(Duration::from_millis(500));
    if !state.work_gate.try_acquire(ActiveWorkKind::Recording) {
        return Err(CoreError::ActivityBusy.message().to_string());
    }
    let work_gate = state.work_gate.clone();
    let seconds_str = seconds.to_string();
    let started = state.controller.start_target_expecting(
        target,
        expected_volume_id,
        &seconds_str,
        folder_paths,
        move |event| match event {
            ControllerEvent::Sample(payload) => {
                let _ = app.emit("recording-sample", payload);
            }
            ControllerEvent::ScanStatus(payload) => {
                let _ = app.emit("recording-scan-status", payload);
            }
            ControllerEvent::Finished(json) => {
                work_gate.release_if(ActiveWorkKind::Recording);
                let _ = app.emit("recording-finished", json);
            }
            ControllerEvent::Failed(message) => {
                work_gate.release_if(ActiveWorkKind::Recording);
                let _ = app.emit("recording-failed", message);
            }
        },
    );
    if let Err(msg) = started {
        state.work_gate.release_if(ActiveWorkKind::Recording);
        return Err(msg.to_string());
    }
    Ok(())
}

#[tauri::command]
fn stop_recording(state: State<'_, AppState>) -> Result<(), String> {
    state.controller.stop().map_err(|msg| msg.to_string())
}

#[tauri::command]
fn cancel_recording(state: State<'_, AppState>) {
    let _ = state.controller.cancel();
    state.work_gate.release_if(ActiveWorkKind::Recording);
}

#[tauri::command]
async fn open_session(app: AppHandle) -> Result<Option<String>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("JSON sessions", &["json"])
            .blocking_pick_file()
    })
    .await
    .map_err(|_| "Could not open session file".to_string())?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Could not open session file".to_string())?;
    let doc = tauri::async_runtime::spawn_blocking(move || replay_file_any(&path))
        .await
        .map_err(|_| "Could not open session file".to_string())?
        .map_err(|err| err.message().to_string())?;
    Ok(Some(serialize_session_document(&doc)))
}

#[tauri::command]
async fn save_session(app: AppHandle, json: String) -> Result<bool, String> {
    let validated = replay_bytes_any(json.as_bytes()).map_err(|err| err.message().to_string())?;
    let canonical_input = serialize_session_input_document(&validated);

    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("JSON session", &["json"])
            .set_file_name("whatgrew-session.json")
            .blocking_save_file()
    })
    .await
    .map_err(|_| "Could not save session file".to_string())?;

    let Some(file_path) = picked else {
        return Ok(false);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Could not save session file".to_string())?;
    tauri::async_runtime::spawn_blocking(move || fs::write(path, canonical_input.as_bytes()))
        .await
        .map_err(|_| "Could not save session file".to_string())?
        .map_err(|_| "Could not save session file".to_string())?;
    Ok(true)
}

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let db_path = data_dir.join("snapshots.sqlite");
            let loc_path = data_dir.join("monitored-locations.json");
            let recorder = Arc::new(record_target_with_folders_expecting);
            let work_gate = WorkGate::default();
            let activity_reveals = Arc::new(Mutex::new(ActivityRevealStore::default()));
            // Lazy stores: do NOT create app data dir, SQLite file, or locations file without consent.
            let snapshot_store = Arc::new(SnapshotStore::new(db_path));
            let location_store = Arc::new(LocationStore::new(loc_path));
            let history = HistoryController::production(
                Arc::clone(&snapshot_store),
                location_store,
                work_gate.clone(),
            );
            let app_handle = app.handle().clone();
            history.set_event_sink(Arc::new(move |scope_id| {
                let _ = app_handle.emit(
                    "history-updated",
                    serde_json::json!({ "scope_id": scope_id }),
                );
            }));
            let _ = history.initialize_from_store();
            let state = AppState {
                controller: RecordingController::new(recorder),
                activity: ActivityController::production(
                    work_gate.clone(),
                    Arc::clone(&activity_reveals),
                ),
                snapshots: SnapshotController::production(work_gate.clone(), snapshot_store),
                history,
                work_gate,
                activity_scopes: Mutex::new(ActivityScopeStore::default()),
                activity_reveals,
                volumes: Mutex::new(VolumeTargetStore::default()),
                folders: Mutex::new(WatchedFolderStore::default()),
            };
            app.manage(state);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Handle only `CloseRequested` (not `Destroyed`) so a hung probe never blocks twice (M2-2).
            if matches!(event, WindowEvent::CloseRequested { .. }) {
                if let Some(state) = window.try_state::<AppState>() {
                    state.history.shutdown(SHUTDOWN_CANCEL_TIMEOUT);
                    state.snapshots.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
                    state.activity.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
                    state.controller.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_platform_info,
            list_volumes,
            pick_volume,
            pick_folder,
            remove_folder,
            clear_folders,
            start_recording,
            stop_recording,
            cancel_recording,
            open_session,
            save_session,
            pick_activity_folder,
            clear_activity_scope,
            start_activity_scan,
            cancel_activity_scan,
            clear_activity_results,
            reveal_activity_entry,
            open_sample_session,
            list_snapshot_scopes,
            pick_snapshot_folder,
            seed_snapshot_from_activity,
            bind_snapshot_folder,
            start_snapshot_scan,
            cancel_snapshot_scan,
            list_scope_snapshots,
            compare_scope_snapshots,
            forget_snapshot_scope,
            delete_all_snapshot_history,
            get_history_protection_info,
            enable_automatic_history,
            set_history_paused,
            set_history_retention,
            check_history_now,
            stop_automatic_history,
            delete_automatic_history,
            query_scope_history,
            get_location_cleanup_warning,
            retry_location_cleanup,
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(instance) => instance,
        Err(_) => return,
    };

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. }) {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.history.shutdown(SHUTDOWN_CANCEL_TIMEOUT);
                state.snapshots.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
                state.activity.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
                state.controller.cancel_and_wait(SHUTDOWN_CANCEL_TIMEOUT);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use whatgrew::DriveLetter;

    use super::*;

    #[test]
    fn volume_target_store_uses_opaque_handles_and_hides_paths() {
        let mut store = VolumeTargetStore::default();
        let target_a =
            RecordingTarget::parse_unix_path(std::ffi::OsStr::new("/Users/secret_user/projects"))
                .unwrap();
        let id_a = VolumeId::new("linux:8:1:100").unwrap();
        let opt_a =
            store.register_with_id(target_a.clone(), id_a.clone(), "Home volume".to_string());
        let opt_dup =
            store.register_with_id(target_a.clone(), id_a.clone(), "Home volume".to_string());
        assert_eq!(opt_a, opt_dup);
        assert!(!opt_a.id.contains("secret_user"));
        assert!(!opt_a.label.contains("secret_user"));
        assert!(!opt_a.id.contains("100"));
        assert_eq!(store.resolve(&opt_a.id), Some((target_a, id_a)));
        assert_eq!(store.resolve("vol-999"), None);
    }

    #[test]
    fn stale_volume_handle_rejected_after_disconnect_replace_or_remount() {
        let mut store = VolumeTargetStore::default();
        let target_d = RecordingTarget::WindowsDrive(DriveLetter::parse("D:").unwrap());
        let id_1 = VolumeId::new(r"\\?\Volume{00000000-0000-0000-0000-000000000001}\").unwrap();
        let id_2 = VolumeId::new(r"\\?\Volume{00000000-0000-0000-0000-000000000002}\").unwrap();

        let h1 = store.register_with_id(target_d.clone(), id_1.clone(), "D:".to_string());
        assert_eq!(store.resolve(&h1.id), Some((target_d.clone(), id_1)));

        // Disconnecting expires the handle.
        store.refresh_windows(vec![]);
        assert_eq!(store.resolve(&h1.id), None);

        // Replacing/remounting on the same drive letter issues a NEW handle bound to id_2.
        store.refresh_windows(vec![(target_d.clone(), id_2.clone(), "D:".to_string())]);
        assert_eq!(store.resolve(&h1.id), None);
        let snap = store.snapshot();
        assert_eq!(snap.len(), 1);
        assert_ne!(snap[0].id, h1.id);
        assert_eq!(store.resolve(&snap[0].id), Some((target_d, id_2)));

        // Explicit Unix reselection on same path with new mount ID expires the old handle.
        let unix_target =
            RecordingTarget::parse_unix_path(std::ffi::OsStr::new("/mnt/work")).unwrap();
        let u1 = VolumeId::new("linux:8:1:10").unwrap();
        let u2 = VolumeId::new("linux:8:1:11").unwrap();
        let uh1 = store.register_with_id(unix_target.clone(), u1, "Selected volume".to_string());
        let uh2 = store.register_with_id(
            unix_target.clone(),
            u2.clone(),
            "Selected volume".to_string(),
        );
        assert_ne!(uh1.id, uh2.id);
        assert_eq!(store.resolve(&uh1.id), None);
        assert_eq!(store.resolve(&uh2.id), Some((unix_target, u2)));
    }

    #[test]
    fn saved_session_input_round_trips_v1_v2_and_v3() {
        let v1_input = r#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"40000000000"},{"elapsed_ms":1000,"available_bytes":null},{"elapsed_ms":2000,"available_bytes":"39996700000"}]}"#;
        let first_v1 = replay_bytes_any(v1_input.as_bytes()).unwrap();
        let saved_v1 = serialize_session_input_document(&first_v1);
        assert!(!saved_v1.contains("summary"));
        assert_eq!(replay_bytes_any(saved_v1.as_bytes()).unwrap(), first_v1);

        let v2_input = r#"{"version":2,"samples":[{"elapsed_ms":0,"available_bytes":"1000"},{"elapsed_ms":1000,"available_bytes":"950"}],"folders":[{"label":"build","observations":[{"started_ms":0,"finished_ms":100,"bytes":"100","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true},{"started_ms":900,"finished_ms":1000,"bytes":"140","files":2,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}]}"#;
        let first_v2 = replay_bytes_any(v2_input.as_bytes()).unwrap();
        let saved_v2 = serialize_session_input_document(&first_v2);
        assert!(!saved_v2.contains("summary"));
        assert!(saved_v2.contains("\"label\":\"build\""));
        assert_eq!(replay_bytes_any(saved_v2.as_bytes()).unwrap(), first_v2);

        let v3_input = r#"{"version":3,"folder_metric":"allocated_unique","samples":[{"elapsed_ms":0,"available_bytes":"10000"},{"elapsed_ms":1000,"available_bytes":"4880"}],"folders":[{"label":"root-a","observations":[{"started_ms":0,"finished_ms":10,"bytes":"0","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":true},{"started_ms":990,"finished_ms":1000,"bytes":"4096","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]},{"label":"root-b","observations":[{"started_ms":10,"finished_ms":20,"bytes":"0","files":0,"unreadable_dirs":0,"cloud_only_files":0,"complete":true},{"started_ms":1000,"finished_ms":1010,"bytes":"4096","files":1,"unreadable_dirs":0,"cloud_only_files":0,"complete":true}]}],"watched_allocated_bytes":["0","4096"]}"#;
        let first_v3 = replay_bytes_any(v3_input.as_bytes()).unwrap();
        let saved_v3 = serialize_session_input_document(&first_v3);
        assert!(!saved_v3.contains("summary"));
        assert!(saved_v3.contains("\"folder_metric\":\"allocated_unique\""));
        assert!(saved_v3.contains("\"watched_allocated_bytes\":[\"0\",\"4096\"]"));
        assert_eq!(replay_bytes_any(saved_v3.as_bytes()).unwrap(), first_v3);
    }
}
