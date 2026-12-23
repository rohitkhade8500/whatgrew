use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
#[cfg(test)]
use whatgrew::DriveLetter;
use whatgrew::{
    parse_record_seconds, serialize_session_document, CancelToken, Cancellation, CoreError,
    RawSample, RecordingTarget, SampleObserver, ScanStatusObserver, SessionDocument, StopSignal,
    StopToken, VolumeId,
};

const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(10);

/// State of the desktop recording controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecorderState {
    Idle,
    Recording,
    Finished,
    Failed,
}

/// Payload streamed on each `recording-sample` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SampleEventPayload {
    pub elapsed_ms: u64,
    pub available_bytes: Option<String>,
}

/// Payload streamed on each `recording-scan-status` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ScanStatusEventPayload {
    pub active: bool,
    pub finishing: bool,
}

/// Events emitted by `RecordingController`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerEvent {
    Sample(SampleEventPayload),
    ScanStatus(ScanStatusEventPayload),
    Finished(String),
    Failed(&'static str),
}

/// Injectable recording execution function for deterministic controller tests.
pub type RecorderFn = Arc<
    dyn Fn(
            &RecordingTarget,
            &VolumeId,
            u64,
            &[PathBuf],
            &dyn Cancellation,
            &dyn StopSignal,
            &mut dyn SampleObserver,
            &mut dyn ScanStatusObserver,
        ) -> Result<SessionDocument, CoreError>
        + Send
        + Sync,
>;

struct ActiveRun {
    cancel: CancelToken,
    stop: StopToken,
    cancelled: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct Inner {
    state: RecorderState,
    run_id: u64,
    active: Option<ActiveRun>,
}

/// Thread-safe recording lifecycle controller with injectable recorder execution.
///
/// Guarantees:
/// - Rejects starting a second recording while one is already running.
/// - Validates drive letter and duration using `whatgrew`'s canonical parsers.
/// - Emits no events after `cancel()` returns (linearized via `emit_lock`).
/// - Bounds shutdown waiting on `cancel_and_wait(timeout)`.
pub struct RecordingController {
    recorder: RecorderFn,
    inner: Arc<Mutex<Inner>>,
    emit_lock: Arc<Mutex<()>>,
}

impl RecordingController {
    pub fn new(recorder: RecorderFn) -> Self {
        Self {
            recorder,
            inner: Arc::new(Mutex::new(Inner {
                state: RecorderState::Idle,
                run_id: 0,
                active: None,
            })),
            emit_lock: Arc::new(Mutex::new(())),
        }
    }

    #[cfg(test)]
    pub fn state(&self) -> RecorderState {
        self.inner
            .lock()
            .map(|guard| guard.state)
            .unwrap_or(RecorderState::Failed)
    }

    #[cfg(test)]
    pub fn start<F>(
        &self,
        drive_raw: &str,
        seconds_raw: &str,
        folder_paths: Vec<PathBuf>,
        emit: F,
    ) -> Result<(), &'static str>
    where
        F: FnMut(ControllerEvent) + Send + 'static,
    {
        let drive = DriveLetter::parse(drive_raw).map_err(CoreError::message)?;
        let expected_id = VolumeId::new("test:win:c").expect("valid test volume id");
        self.start_target_expecting(
            RecordingTarget::WindowsDrive(drive),
            expected_id,
            seconds_raw,
            folder_paths,
            emit,
        )
    }

    pub fn start_target_expecting<F>(
        &self,
        target: RecordingTarget,
        expected_volume_id: VolumeId,
        seconds_raw: &str,
        folder_paths: Vec<PathBuf>,
        emit: F,
    ) -> Result<(), &'static str>
    where
        F: FnMut(ControllerEvent) + Send + 'static,
    {
        let seconds = parse_record_seconds(seconds_raw).map_err(CoreError::message)?;

        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Recording controller is unavailable")?;
        if guard.state == RecorderState::Recording {
            return Err("A recording is already running");
        }
        guard.run_id = guard.run_id.wrapping_add(1);
        let run_id = guard.run_id;
        guard.state = RecorderState::Recording;

        let recorder = Arc::clone(&self.recorder);
        let inner = Arc::clone(&self.inner);
        let emit_lock = Arc::clone(&self.emit_lock);
        let emit_cell = Arc::new(Mutex::new(emit));
        let thread_cancel = cancel.clone();
        let thread_stop = stop.clone();
        let thread_cancelled = Arc::clone(&cancelled);

        // Spawn while holding `inner` so `cancel_and_wait()` can never observe `Recording`
        // with a missing `JoinHandle` (M2-1). The worker never locks `inner` before finishing
        // `recorder(...)`.
        let spawned = thread::Builder::new()
            .name("whatgrew-desktop-recorder".to_string())
            .spawn(move || {
                let mut sample_observer = EmitObserver {
                    cancelled: Arc::clone(&thread_cancelled),
                    emit_lock: Arc::clone(&emit_lock),
                    emit: Arc::clone(&emit_cell),
                };
                let mut scan_observer = EmitScanObserver {
                    cancelled: Arc::clone(&thread_cancelled),
                    emit_lock: Arc::clone(&emit_lock),
                    emit: Arc::clone(&emit_cell),
                };

                let outcome = recorder(
                    &target,
                    &expected_volume_id,
                    seconds,
                    &folder_paths,
                    &thread_cancel,
                    &thread_stop,
                    &mut sample_observer,
                    &mut scan_observer,
                );

                // Linearize terminal state transition and terminal event emission with cancel().
                let Ok(_emit_guard) = emit_lock.lock() else {
                    return;
                };
                if thread_cancelled.load(Ordering::Acquire) {
                    if let Ok(mut guard) = inner.lock() {
                        if guard.run_id == run_id {
                            guard.state = RecorderState::Idle;
                            guard.active = None;
                        }
                    }
                    return;
                }

                let event = {
                    let Ok(mut guard) = inner.lock() else {
                        return;
                    };
                    if guard.run_id != run_id {
                        return;
                    }
                    guard.active = None;
                    match outcome {
                        Ok(doc) => {
                            guard.state = RecorderState::Finished;
                            Some(ControllerEvent::Finished(serialize_session_document(&doc)))
                        }
                        Err(CoreError::Cancelled) => {
                            guard.state = RecorderState::Idle;
                            None
                        }
                        Err(err) => {
                            guard.state = RecorderState::Failed;
                            Some(ControllerEvent::Failed(err.message()))
                        }
                    }
                };

                if let Some(ev) = event {
                    if let Ok(mut sink) = emit_cell.lock() {
                        sink(ev);
                    }
                }
            });

        match spawned {
            Ok(handle) => {
                guard.active = Some(ActiveRun {
                    cancel,
                    stop,
                    cancelled,
                    handle: Some(handle),
                });
                Ok(())
            }
            Err(_) => {
                guard.state = RecorderState::Failed;
                guard.active = None;
                Err("Could not start recording thread")
            }
        }
    }

    /// Requests an early `Stop` on the active recording. Safe to call when idle.
    pub fn stop(&self) -> Result<(), &'static str> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| "Recording controller is unavailable")?;
        if guard.state == RecorderState::Recording {
            if let Some(active) = guard.active.as_ref() {
                active.stop.stop();
            }
        }
        Ok(())
    }

    /// Cancels any active recording, resets state to `Idle`, and guarantees no further events.
    pub fn cancel(&self) -> Option<JoinHandle<()>> {
        let handle = {
            let Ok(mut guard) = self.inner.lock() else {
                return None;
            };
            let active = guard.active.take();
            if guard.state == RecorderState::Recording {
                guard.state = RecorderState::Idle;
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

        // Wait for any in-flight emit call to complete before returning.
        if let Ok(_emit_guard) = self.emit_lock.lock() {}
        handle
    }

    /// Cancels any active recording and waits up to `timeout` for its worker thread to exit.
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
}

struct EmitObserver<F> {
    cancelled: Arc<AtomicBool>,
    emit_lock: Arc<Mutex<()>>,
    emit: Arc<Mutex<F>>,
}

impl<F: FnMut(ControllerEvent)> SampleObserver for EmitObserver<F> {
    fn on_sample(&mut self, sample: &RawSample) {
        let Ok(_emit_guard) = self.emit_lock.lock() else {
            return;
        };
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let payload = SampleEventPayload {
            elapsed_ms: sample.elapsed_ms,
            available_bytes: sample.available_bytes.map(|b| b.to_string()),
        };
        if let Ok(mut sink) = self.emit.lock() {
            sink(ControllerEvent::Sample(payload));
        }
    }
}

struct EmitScanObserver<F> {
    cancelled: Arc<AtomicBool>,
    emit_lock: Arc<Mutex<()>>,
    emit: Arc<Mutex<F>>,
}

impl<F: FnMut(ControllerEvent)> ScanStatusObserver for EmitScanObserver<F> {
    fn on_scan_state(&mut self, active: bool, finishing: bool) {
        let Ok(_emit_guard) = self.emit_lock.lock() else {
            return;
        };
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut sink) = self.emit.lock() {
            sink(ControllerEvent::ScanStatus(ScanStatusEventPayload {
                active,
                finishing,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use whatgrew::{compute_session, SessionInput, SCHEMA_VERSION};

    use super::*;

    fn sample_doc() -> SessionDocument {
        SessionDocument::V1(
            compute_session(SessionInput {
                version: SCHEMA_VERSION,
                samples: vec![
                    RawSample {
                        elapsed_ms: 0,
                        available_bytes: Some(100),
                    },
                    RawSample {
                        elapsed_ms: 1_000,
                        available_bytes: Some(80),
                    },
                ],
            })
            .expect("valid test session"),
        )
    }

    #[test]
    fn invalid_drive_and_duration_are_rejected_without_starting() {
        let called = Arc::new(AtomicBool::new(false));
        let called_clone = Arc::clone(&called);
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _, _, _, _| {
            called_clone.store(true, Ordering::SeqCst);
            Ok(sample_doc())
        }));

        assert_eq!(
            controller.start(r"C:\", "15", vec![], |_| {}),
            Err(CoreError::InvalidDrive.message())
        );
        assert_eq!(
            controller.start("C:", "0", vec![], |_| {}),
            Err(CoreError::InvalidDuration.message())
        );
        assert_eq!(
            controller.start("C:", "301", vec![], |_| {}),
            Err(CoreError::InvalidDuration.message())
        );
        assert_eq!(controller.state(), RecorderState::Idle);
        assert!(!called.load(Ordering::SeqCst));
    }

    #[test]
    fn double_start_is_rejected() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _, _, _, _| {
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv();
            }
            Ok(sample_doc())
        }));

        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                if matches!(ev, ControllerEvent::Finished(_)) {
                    let _ = done_tx.send(());
                }
            })
            .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(controller.state(), RecorderState::Recording);
        assert_eq!(
            controller.start("C:", "15", vec![], |_| {}),
            Err("A recording is already running")
        );

        let _ = release_tx.send(());
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(controller.state(), RecorderState::Finished);
    }

    #[test]
    fn stop_signals_token_and_emits_samples_scan_status_and_finished() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let controller =
            RecordingController::new(Arc::new(move |_, _, _, _, _, stop, observer, scan| {
                let first = RawSample {
                    elapsed_ms: 0,
                    available_bytes: Some(100),
                };
                observer.on_sample(&first);
                scan.on_scan_state(true, false);
                let _ = entered_tx.send(());
                let deadline = Instant::now() + Duration::from_secs(2);
                while !stop.is_stop_requested() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                assert!(stop.is_stop_requested());
                scan.on_scan_state(true, true);
                let second = RawSample {
                    elapsed_ms: 1_000,
                    available_bytes: Some(80),
                };
                observer.on_sample(&second);
                scan.on_scan_state(false, false);
                Ok(sample_doc())
            }));

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let is_done = matches!(ev, ControllerEvent::Finished(_));
                events_clone.lock().unwrap().push(ev);
                if is_done {
                    let _ = done_tx.send(());
                }
            })
            .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        controller.stop().unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(controller.state(), RecorderState::Finished);

        let recorded = events.lock().unwrap();
        assert_eq!(recorded.len(), 6);
        assert!(matches!(recorded[0], ControllerEvent::Sample(_)));
        assert!(matches!(
            recorded[1],
            ControllerEvent::ScanStatus(ScanStatusEventPayload {
                active: true,
                finishing: false
            })
        ));
        assert!(matches!(
            recorded[2],
            ControllerEvent::ScanStatus(ScanStatusEventPayload {
                active: true,
                finishing: true
            })
        ));
        assert!(matches!(recorded[3], ControllerEvent::Sample(_)));
        assert!(matches!(
            recorded[4],
            ControllerEvent::ScanStatus(ScanStatusEventPayload {
                active: false,
                finishing: false
            })
        ));
        assert!(matches!(recorded[5], ControllerEvent::Finished(_)));
    }

    #[test]
    fn cancel_resets_idle_and_emits_no_events_after_cancel() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let (exited_tx, exited_rx) = mpsc::channel();
        let controller =
            RecordingController::new(Arc::new(move |_, _, _, _, cancel, _, observer, scan| {
                observer.on_sample(&RawSample {
                    elapsed_ms: 0,
                    available_bytes: Some(100),
                });
                let _ = entered_tx.send(());
                if let Ok(rx) = release_rx.lock() {
                    let _ = rx.recv();
                }
                assert!(cancel.is_cancelled());
                observer.on_sample(&RawSample {
                    elapsed_ms: 1_000,
                    available_bytes: Some(90),
                });
                scan.on_scan_state(true, true);
                let _ = exited_tx.send(());
                Ok(sample_doc())
            }));

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        controller
            .start("C:", "15", vec![], move |ev| {
                events_clone.lock().unwrap().push(ev);
            })
            .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let handle = controller.cancel();
        assert_eq!(controller.state(), RecorderState::Idle);
        let count_at_cancel = events.lock().unwrap().len();
        assert_eq!(count_at_cancel, 1);

        let _ = release_tx.send(());
        exited_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        if let Some(h) = handle {
            let _ = h.join();
        }
        assert_eq!(events.lock().unwrap().len(), count_at_cancel);
        assert_eq!(controller.state(), RecorderState::Idle);
    }

    #[test]
    fn failure_path_sets_failed_state_and_emits_static_message() {
        let controller = RecordingController::new(Arc::new(|_, _, _, _, _, _, _, _| {
            Err(CoreError::BaselineUnavailable)
        }));

        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let _ = done_tx.send(ev);
            })
            .unwrap();

        let event = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            event,
            ControllerEvent::Failed(CoreError::BaselineUnavailable.message())
        );
        assert_eq!(controller.state(), RecorderState::Failed);

        let (done_tx2, done_rx2) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let _ = done_tx2.send(ev);
            })
            .unwrap();
        let event2 = done_rx2.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(event2, ControllerEvent::Failed(_)));
    }

    #[test]
    fn cancel_and_wait_bounds_wait_on_blocked_recorder() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _, _, _, _| {
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv();
            }
            Err(CoreError::Cancelled)
        }));

        controller.start("C:", "15", vec![], |_| {}).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let started = Instant::now();
        controller.cancel_and_wait(Duration::from_millis(120));
        let elapsed = started.elapsed();
        let _ = release_tx.send(());

        assert!(elapsed < Duration::from_secs(1));
        assert_eq!(controller.state(), RecorderState::Idle);
    }

    #[test]
    fn emits_v3_allocated_unique_payload_on_finish() {
        use whatgrew::{
            compute_session_v3, FolderInput, FolderObservation, SessionInputV3,
            FOLDER_METRIC_ALLOCATED_UNIQUE, SCHEMA_VERSION_V3,
        };

        let controller = RecordingController::new(Arc::new(|_, _, _, _, _, _, _, _| {
            let doc = compute_session_v3(SessionInputV3 {
                version: SCHEMA_VERSION_V3,
                folder_metric: FOLDER_METRIC_ALLOCATED_UNIQUE.to_string(),
                samples: vec![
                    RawSample {
                        elapsed_ms: 0,
                        available_bytes: Some(10_000),
                    },
                    RawSample {
                        elapsed_ms: 1_000,
                        available_bytes: Some(4_880),
                    },
                ],
                folders: vec![
                    FolderInput {
                        label: "root-a".to_string(),
                        observations: vec![
                            FolderObservation {
                                started_ms: 0,
                                finished_ms: 10,
                                bytes: Some(0),
                                files: 0,
                                unreadable_dirs: 0,
                                cloud_only_files: 0,
                                complete: true,
                            },
                            FolderObservation {
                                started_ms: 990,
                                finished_ms: 1_000,
                                bytes: Some(4_096),
                                files: 1,
                                unreadable_dirs: 0,
                                cloud_only_files: 0,
                                complete: true,
                            },
                        ],
                    },
                    FolderInput {
                        label: "root-b".to_string(),
                        observations: vec![
                            FolderObservation {
                                started_ms: 10,
                                finished_ms: 20,
                                bytes: Some(0),
                                files: 0,
                                unreadable_dirs: 0,
                                cloud_only_files: 0,
                                complete: true,
                            },
                            FolderObservation {
                                started_ms: 1_000,
                                finished_ms: 1_010,
                                bytes: Some(4_096),
                                files: 1,
                                unreadable_dirs: 0,
                                cloud_only_files: 0,
                                complete: true,
                            },
                        ],
                    },
                ],
                watched_allocated_bytes: vec![Some(0), Some(4_096)],
            })
            .expect("valid v3 session");
            Ok(SessionDocument::V3(doc))
        }));

        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let _ = done_tx.send(ev);
            })
            .unwrap();

        let event = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let ControllerEvent::Finished(json) = event else {
            panic!("expected Finished event");
        };
        assert!(json.contains("\"version\":3"));
        assert!(json.contains("\"folder_metric\":\"allocated_unique\""));
        assert!(json.contains("\"watched_final_change_bytes\":\"4096\""));
        assert!(json.contains("\"unexplained_final_bytes\":\"1024\""));
    }

    #[test]
    fn unix_volume_target_starts_and_finishes_without_drive_letter() {
        let expected_id = VolumeId::new("linux:8:1:42").unwrap();
        let expected_clone = expected_id.clone();
        let controller =
            RecordingController::new(Arc::new(move |target, vol_id, _, _, _, _, _, _| {
                assert!(target.as_unix_path().is_some());
                assert_eq!(vol_id, &expected_clone);
                Ok(sample_doc())
            }));

        let target = RecordingTarget::parse_unix_path(std::ffi::OsStr::new("/mnt/work")).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start_target_expecting(target, expected_id, "15", vec![], move |ev| {
                let _ = done_tx.send(ev);
            })
            .unwrap();

        let event = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(event, ControllerEvent::Finished(_)));
        assert_eq!(controller.state(), RecorderState::Finished);
    }

    #[test]
    fn volume_changed_error_transitions_failed_and_allows_recovery_restart() {
        let fail_first = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&fail_first);
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _, _, _, _| {
            if flag.swap(false, Ordering::SeqCst) {
                Err(CoreError::VolumeChanged)
            } else {
                Ok(sample_doc())
            }
        }));

        let (tx1, rx1) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let _ = tx1.send(ev);
            })
            .unwrap();
        assert_eq!(
            rx1.recv_timeout(Duration::from_secs(2)).unwrap(),
            ControllerEvent::Failed(CoreError::VolumeChanged.message())
        );
        assert_eq!(controller.state(), RecorderState::Failed);

        let (tx2, rx2) = mpsc::channel();
        controller
            .start("C:", "15", vec![], move |ev| {
                let _ = tx2.send(ev);
            })
            .unwrap();
        assert!(matches!(
            rx2.recv_timeout(Duration::from_secs(2)).unwrap(),
            ControllerEvent::Finished(_)
        ));
        assert_eq!(controller.state(), RecorderState::Finished);
    }
}
