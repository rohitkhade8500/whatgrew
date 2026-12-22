#![deny(unsafe_code)]

mod controller;

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use whatgrew::{
    list_fixed_drives, record_drive_with_observer, replay_bytes, replay_file,
    serialize_session_result, SessionResult,
};

#[derive(Serialize)]
struct RawSampleWire {
    elapsed_ms: u64,
    available_bytes: Option<String>,
}

#[derive(Serialize)]
struct SessionInputWire {
    version: u64,
    samples: Vec<RawSampleWire>,
}

fn serialize_session_input(result: &SessionResult) -> Result<String, String> {
    let wire = SessionInputWire {
        version: result.version,
        samples: result
            .samples
            .iter()
            .map(|sample| RawSampleWire {
                elapsed_ms: sample.elapsed_ms,
                available_bytes: sample.available_bytes.map(|b| b.to_string()),
            })
            .collect(),
    };
    let mut json =
        serde_json::to_string(&wire).map_err(|_| "Could not serialize session".to_string())?;
    json.push('\n');
    Ok(json)
}

use crate::controller::{ControllerEvent, RecordingController};

const SHUTDOWN_CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

struct AppState {
    controller: RecordingController,
}

#[tauri::command]
fn list_drives() -> Vec<String> {
    list_fixed_drives()
        .into_iter()
        .map(|drive| format!("{}:", char::from(drive.as_ascii_upper())))
        .collect()
}

#[tauri::command]
fn start_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    drive: String,
    seconds: u64,
) -> Result<(), String> {
    let seconds_str = seconds.to_string();
    state
        .controller
        .start(&drive, &seconds_str, move |event| match event {
            ControllerEvent::Sample(payload) => {
                let _ = app.emit("recording-sample", payload);
            }
            ControllerEvent::Finished(json) => {
                let _ = app.emit("recording-finished", json);
            }
            ControllerEvent::Failed(message) => {
                let _ = app.emit("recording-failed", message);
            }
        })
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
    let result = replay_file(&path).map_err(|err| err.message().to_string())?;
    Ok(Some(serialize_session_result(&result)))
}

#[tauri::command]
async fn save_session(app: AppHandle, json: String) -> Result<bool, String> {
    let validated = replay_bytes(json.as_bytes()).map_err(|err| err.message().to_string())?;
    let canonical_input = serialize_session_input(&validated)?;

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
    let recorder = Arc::new(record_drive_with_observer);
    let state = AppState {
        controller: RecordingController::new(recorder),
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
    fn saved_session_input_round_trips_through_replay_bytes() {
        let input = r#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"40000000000"},{"elapsed_ms":1000,"available_bytes":null},{"elapsed_ms":2000,"available_bytes":"39996700000"}]}"#;
        let first = replay_bytes(input.as_bytes()).unwrap();
        let saved = serialize_session_input(&first).unwrap();
        assert!(!saved.contains("summary"));
        let reopened = replay_bytes(saved.as_bytes()).unwrap();
        assert_eq!(reopened, first);
    }
}
