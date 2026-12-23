#![deny(unsafe_code)]

mod controller;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use whatgrew::{
    list_fixed_drives, probe_volume_target, record_target_with_folders_expecting, replay_bytes_any,
    replay_file_any, serialize_session_document, serialize_session_input_document,
    validate_folders_for_target_with_id, CoreError, RecordingTarget, ValidatedFolder, VolumeId,
    MAX_FOLDERS,
};

use crate::controller::{ControllerEvent, RecordingController};

const SHUTDOWN_CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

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
    volumes: Mutex<VolumeTargetStore>,
    folders: Mutex<WatchedFolderStore>,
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

    let seconds_str = seconds.to_string();
    state
        .controller
        .start_target_expecting(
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
                    let _ = app.emit("recording-finished", json);
                }
                ControllerEvent::Failed(message) => {
                    let _ = app.emit("recording-failed", message);
                }
            },
        )
        .map_err(|msg| msg.to_string())
}

#[tauri::command]
fn stop_recording(state: State<'_, AppState>) -> Result<(), String> {
    state.controller.stop().map_err(|msg| msg.to_string())
}

#[tauri::command]
fn cancel_recording(state: State<'_, AppState>) {
    let _ = state.controller.cancel();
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
    let recorder = Arc::new(record_target_with_folders_expecting);
    let state = AppState {
        controller: RecordingController::new(recorder),
        volumes: Mutex::new(VolumeTargetStore::default()),
        folders: Mutex::new(WatchedFolderStore::default()),
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .on_window_event(|window, event| {
            // Handle only `CloseRequested` (not `Destroyed`) so a hung probe never blocks twice (M2-2).
            if matches!(event, WindowEvent::CloseRequested { .. }) {
                if let Some(state) = window.try_state::<AppState>() {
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
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(instance) => instance,
        Err(_) => return,
    };

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. }) {
            if let Some(state) = app_handle.try_state::<AppState>() {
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
