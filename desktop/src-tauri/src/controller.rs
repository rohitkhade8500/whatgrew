use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use whatgrew::{
    parse_record_seconds, serialize_session_result, CancelToken, Cancellation, CoreError,
    DriveLetter, RawSample, SampleObserver, SessionResult, StopSignal, StopToken,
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

/// Events emitted by `RecordingController`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerEvent {
    Sample(SampleEventPayload),
    Finished(String),
    Failed(&'static str),
}

/// Injectable recording execution function for deterministic controller tests.
pub type RecorderFn = Arc<
    dyn Fn(
            DriveLetter,
            u64,
            &dyn Cancellation,
            &dyn StopSignal,
            &mut dyn SampleObserver,
        ) -> Result<SessionResult, CoreError>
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

    pub fn start<F>(&self, drive_raw: &str, seconds_raw: &str, emit: F) -> Result<(), &'static str>
    where
        F: FnMut(ControllerEvent) + Send + 'static,
    {
        let drive = DriveLetter::parse(drive_raw).map_err(CoreError::message)?;
        let seconds = parse_record_seconds(seconds_raw).map_err(CoreError::message)?;

        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let cancelled = Arc::new(AtomicBool::new(false));
        let run_id = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "Recording controller is unavailable")?;
            if guard.state == RecorderState::Recording {
                return Err("A recording is already running");
            }
            guard.run_id = guard.run_id.wrapping_add(1);
            let id = guard.run_id;
            guard.state = RecorderState::Recording;
            guard.active = Some(ActiveRun {
                cancel: cancel.clone(),
                stop: stop.clone(),
                cancelled: Arc::clone(&cancelled),
                handle: None,
            });
            id
        };

        let recorder = Arc::clone(&self.recorder);
        let inner = Arc::clone(&self.inner);
        let emit_lock = Arc::clone(&self.emit_lock);
        let emit_cell = Arc::new(Mutex::new(emit));

        let spawned = thread::Builder::new()
            .name("whatgrew-desktop-recorder".to_string())
            .spawn(move || {
                let mut observer = EmitObserver {
                    cancelled: Arc::clone(&cancelled),
                    emit_lock: Arc::clone(&emit_lock),
                    emit: Arc::clone(&emit_cell),
                };

                let outcome = recorder(drive, seconds, &cancel, &stop, &mut observer);

                // Linearize terminal state transition and terminal event emission with cancel().
                let Ok(_emit_guard) = emit_lock.lock() else {
                    return;
                };
                if cancelled.load(Ordering::Acquire) {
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
                        Ok(result) => {
                            guard.state = RecorderState::Finished;
                            Some(ControllerEvent::Finished(serialize_session_result(&result)))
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
                if let Ok(mut guard) = self.inner.lock() {
                    if guard.run_id == run_id {
                        if let Some(active) = guard.active.as_mut() {
                            active.handle = Some(handle);
                        }
                    }
                }
                Ok(())
            }
            Err(_) => {
                if let Ok(mut guard) = self.inner.lock() {
                    if guard.run_id == run_id {
                        guard.state = RecorderState::Failed;
                        guard.active = None;
                    }
                }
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

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use whatgrew::{compute_session, SessionInput, SCHEMA_VERSION};

    use super::*;

    fn sample_session() -> SessionResult {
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
        .expect("valid test session")
    }

    #[test]
    fn invalid_drive_and_duration_are_rejected_without_starting() {
        let called = Arc::new(AtomicBool::new(false));
        let called_clone = Arc::clone(&called);
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _| {
            called_clone.store(true, Ordering::SeqCst);
            Ok(sample_session())
        }));

        assert_eq!(
            controller.start(r"C:\", "15", |_| {}),
            Err(CoreError::InvalidDrive.message())
        );
        assert_eq!(
            controller.start("C:", "0", |_| {}),
            Err(CoreError::InvalidDuration.message())
        );
        assert_eq!(
            controller.start("C:", "301", |_| {}),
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
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _| {
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv();
            }
            Ok(sample_session())
        }));

        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", move |ev| {
                if matches!(ev, ControllerEvent::Finished(_)) {
                    let _ = done_tx.send(());
                }
            })
            .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(controller.state(), RecorderState::Recording);
        assert_eq!(
            controller.start("C:", "15", |_| {}),
            Err("A recording is already running")
        );

        let _ = release_tx.send(());
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(controller.state(), RecorderState::Finished);
    }

    #[test]
    fn stop_signals_token_and_emits_samples_and_finished() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let controller = RecordingController::new(Arc::new(move |_, _, _, stop, observer| {
            let first = RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            };
            observer.on_sample(&first);
            let _ = entered_tx.send(());
            let deadline = Instant::now() + Duration::from_secs(2);
            while !stop.is_stop_requested() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(stop.is_stop_requested());
            let second = RawSample {
                elapsed_ms: 1_000,
                available_bytes: Some(80),
            };
            observer.on_sample(&second);
            Ok(sample_session())
        }));

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", move |ev| {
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
        assert_eq!(recorded.len(), 3);
        assert!(matches!(recorded[0], ControllerEvent::Sample(_)));
        assert!(matches!(recorded[1], ControllerEvent::Sample(_)));
        assert!(matches!(recorded[2], ControllerEvent::Finished(_)));
    }

    #[test]
    fn cancel_resets_idle_and_emits_no_events_after_cancel() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let (exited_tx, exited_rx) = mpsc::channel();
        let controller = RecordingController::new(Arc::new(move |_, _, cancel, _, observer| {
            observer.on_sample(&RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            });
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv();
            }
            assert!(cancel.is_cancelled());
            // Attempt to emit a sample and return a finished session after cancel().
            observer.on_sample(&RawSample {
                elapsed_ms: 1_000,
                available_bytes: Some(90),
            });
            let _ = exited_tx.send(());
            Ok(sample_session())
        }));

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&events);
        controller
            .start("C:", "15", move |ev| {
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
        let controller = RecordingController::new(Arc::new(|_, _, _, _, _| {
            Err(CoreError::BaselineUnavailable)
        }));

        let (done_tx, done_rx) = mpsc::channel();
        controller
            .start("C:", "15", move |ev| {
                let _ = done_tx.send(ev);
            })
            .unwrap();

        let event = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            event,
            ControllerEvent::Failed(CoreError::BaselineUnavailable.message())
        );
        assert_eq!(controller.state(), RecorderState::Failed);

        // Restart is allowed after failure.
        let (done_tx2, done_rx2) = mpsc::channel();
        controller
            .start("C:", "15", move |ev| {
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
        let controller = RecordingController::new(Arc::new(move |_, _, _, _, _| {
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv();
            }
            Err(CoreError::Cancelled)
        }));

        controller.start("C:", "15", |_| {}).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let started = Instant::now();
        controller.cancel_and_wait(Duration::from_millis(120));
        let elapsed = started.elapsed();
        let _ = release_tx.send(());

        assert!(elapsed < Duration::from_secs(1));
        assert_eq!(controller.state(), RecorderState::Idle);
    }
}
