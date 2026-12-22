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
    list_fixed_drives, record_drive_with_folders, replay_bytes_any, replay_file_any,
    serialize_session_document, serialize_session_input_document, validate_folders_for_drive,
    DriveLetter, ValidatedFolder, MAX_FOLDERS,
};

use crate::controller::{ControllerEvent, RecordingController};

const SHUTDOWN_CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Serialize)]
struct PickedFolder {
    id: u64,
    label: String,
}

#[derive(Default)]
struct WatchedFolderStore {
    next_id: u64,
    entries: Vec<(u64, ValidatedFolder)>,
}

struct AppState {
    controller: RecordingController,
    folders: Mutex<WatchedFolderStore>,
}

#[tauri::command]
fn list_drives() -> Vec<String> {
    list_fixed_drives()
        .into_iter()
        .map(|drive| format!("{}:", char::from(drive.as_ascii_upper())))
        .collect()
}

#[tauri::command]
async fn pick_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    drive: String,
) -> Result<Option<PickedFolder>, String> {
    let drive_letter = DriveLetter::parse(&drive).map_err(|err| err.message().to_string())?;
    {
        let store = state
            .folders
            .lock()
            .map_err(|_| "Folder state is unavailable".to_string())?;
        if store.entries.len() >= MAX_FOLDERS {
            return Err("Too many folders".to_string());
        }
    }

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

    let mut store = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?;
    let mut candidates: Vec<PathBuf> = store
        .entries
        .iter()
        .map(|(_, f)| f.path().to_path_buf())
        .collect();
    candidates.push(path);

    let validated = validate_folders_for_drive(drive_letter, &candidates)
        .map_err(|err| err.message().to_string())?;
    let Some(added) = validated.into_iter().last() else {
        return Err("Folder could not be read".to_string());
    };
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
fn start_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    drive: String,
    seconds: u64,
) -> Result<(), String> {
    let drive_letter = DriveLetter::parse(&drive).map_err(|err| err.message().to_string())?;
    let folder_paths: Vec<PathBuf> = state
        .folders
        .lock()
        .map_err(|_| "Folder state is unavailable".to_string())?
        .entries
        .iter()
        .map(|(_, f)| f.path().to_path_buf())
        .collect();

    if !folder_paths.is_empty() {
        validate_folders_for_drive(drive_letter, &folder_paths)
            .map_err(|err| err.message().to_string())?;
    }

    let seconds_str = seconds.to_string();
    state
        .controller
        .start(
            &drive,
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
    let doc = replay_file_any(&path).map_err(|err| err.message().to_string())?;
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
    fs::write(path, canonical_input.as_bytes())
        .map_err(|_| "Could not save session file".to_string())?;
    Ok(true)
}

pub fn run() {
    let recorder = Arc::new(record_drive_with_folders);
    let state = AppState {
        controller: RecordingController::new(recorder),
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
            list_drives,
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
    use super::*;

    #[test]
    fn saved_session_input_round_trips_v1_and_v2() {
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
    }
}
