use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use whatgrew::{
    record_session, record_session_with_folders, record_session_with_folders_v3,
    record_session_with_observer, record_session_with_stop, validate_watched_folders, CancelToken,
    Cancellation, Clock, CoreError, FolderScanner, RawSample, SampleObserver, SampleReadError,
    ScanBatchOutcome, ScanBudget, ScanOutcome, ScanStatusObserver, SessionDocument, SessionSummary,
    StopToken, ThreadedVolumeProvider, VolumeError, VolumeId, VolumeProvider, VolumeReading,
    LOW_POINT_SCAN_DROP_BYTES, MAX_ELAPSED_MS,
};

const BASE_WALL_MS: i128 = 1_700_000_000_000;

struct FakeClock {
    origin_ms: u64,
    now_ms: u64,
    /// Optional scripted wake times relative to origin; defaults to `target_ms`.
    wake_times: VecDeque<u64>,
    cancel_on_wait_call: Option<usize>,
    stop_on_wait_call: Option<usize>,
    wall_jump_on_wait: Option<(usize, i128)>,
    wall_error_on_wait: Option<usize>,
    wall_offset_ms: i128,
    wall_error: bool,
    wait_calls: usize,
    cancel_token: Option<CancelToken>,
    stop_token: Option<StopToken>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            origin_ms: 0,
            now_ms: 0,
            wake_times: VecDeque::new(),
            cancel_on_wait_call: None,
            stop_on_wait_call: None,
            wall_jump_on_wait: None,
            wall_error_on_wait: None,
            wall_offset_ms: 0,
            wall_error: false,
            wait_calls: 0,
            cancel_token: None,
            stop_token: None,
        }
    }

    fn with_wakes(wakes: &[u64]) -> Self {
        let mut clock = Self::new();
        clock.wake_times = wakes.iter().copied().collect();
        clock
    }
}

impl Clock for FakeClock {
    fn reset(&mut self) {
        self.origin_ms = self.now_ms;
    }

    fn now_ms(&self) -> Result<u64, CoreError> {
        Ok(self.now_ms.saturating_sub(self.origin_ms))
    }

    fn wall_ms(&self) -> Result<u64, CoreError> {
        if self.wall_error {
            return Err(CoreError::ClockError);
        }
        let elapsed = i128::from(self.now_ms.saturating_sub(self.origin_ms));
        let value = BASE_WALL_MS + elapsed + self.wall_offset_ms;
        u64::try_from(value).map_err(|_| CoreError::ClockError)
    }

    fn wait_until(&mut self, target_ms: u64, cancel: &dyn Cancellation) -> Result<bool, CoreError> {
        self.wait_calls += 1;
        if self.wall_error_on_wait == Some(self.wait_calls) {
            self.wall_error = true;
        }
        if let Some((call, delta)) = self.wall_jump_on_wait {
            if self.wait_calls == call {
                self.wall_offset_ms += delta;
            }
        }
        if self.cancel_on_wait_call == Some(self.wait_calls) {
            if let Some(token) = &self.cancel_token {
                token.cancel();
            }
        }
        if self.stop_on_wait_call == Some(self.wait_calls) {
            if let Some(token) = &self.stop_token {
                token.stop();
            }
            let next = self.wake_times.pop_front().unwrap_or(target_ms);
            self.now_ms = self.origin_ms.saturating_add(next);
            return Ok(true);
        }
        if cancel.is_cancelled() {
            return Ok(true);
        }
        let next = self.wake_times.pop_front().unwrap_or(target_ms);
        self.now_ms = self.origin_ms.saturating_add(next);
        Ok(false)
    }
}

/// Wrapper clock that advances on the second `now_ms` call of a tick to simulate slow syscalls.
struct SlowReadClock {
    origin: u64,
    now: Cell<u64>,
    read_delays: RefCell<VecDeque<u64>>,
    call_parity: Cell<bool>,
}

impl SlowReadClock {
    fn new(delays: &[u64]) -> Self {
        Self {
            origin: 0,
            now: Cell::new(0),
            read_delays: RefCell::new(delays.iter().copied().collect()),
            call_parity: Cell::new(false),
        }
    }
}

impl Clock for SlowReadClock {
    fn reset(&mut self) {
        self.origin = self.now.get();
        self.call_parity.set(false);
    }

    fn now_ms(&self) -> Result<u64, CoreError> {
        let is_after_read = self.call_parity.get();
        self.call_parity.set(!is_after_read);
        if is_after_read {
            if let Some(delay) = self.read_delays.borrow_mut().pop_front() {
                self.now.set(self.now.get().saturating_add(delay));
            }
        }
        Ok(self.now.get().saturating_sub(self.origin))
    }

    fn wall_ms(&self) -> Result<u64, CoreError> {
        let elapsed = i128::from(self.now.get().saturating_sub(self.origin));
        u64::try_from(BASE_WALL_MS + elapsed).map_err(|_| CoreError::ClockError)
    }

    fn wait_until(&mut self, target_ms: u64, cancel: &dyn Cancellation) -> Result<bool, CoreError> {
        if cancel.is_cancelled() {
            return Ok(true);
        }
        self.now.set(self.origin.saturating_add(target_ms));
        self.call_parity.set(false);
        Ok(false)
    }
}

struct FakeVolume {
    baseline: Result<VolumeReading, VolumeError>,
    steps: VecDeque<Result<u64, SampleReadError>>,
    sample_calls: usize,
    expected_id: VolumeId,
}

impl FakeVolume {
    fn ok(id: &str, baseline_bytes: u64, readings: Vec<Result<u64, SampleReadError>>) -> Self {
        let vol_id = VolumeId::new(id).unwrap();
        Self {
            baseline: Ok(VolumeReading {
                volume_id: vol_id.clone(),
                available_bytes: baseline_bytes,
            }),
            steps: readings.into_iter().collect(),
            sample_calls: 0,
            expected_id: vol_id,
        }
    }

    fn failing_baseline(err: VolumeError) -> Self {
        Self {
            baseline: Err(err),
            steps: VecDeque::new(),
            sample_calls: 0,
            expected_id: VolumeId::new("unused").unwrap(),
        }
    }
}

impl VolumeProvider for FakeVolume {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        self.baseline.clone()
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        assert_eq!(expected_id, &self.expected_id);
        self.sample_calls += 1;
        self.steps
            .pop_front()
            .unwrap_or(Err(SampleReadError::DriveLost))
    }
}

struct BlockingVolume {
    volume_id: VolumeId,
    baseline_bytes: u64,
    block_baseline: bool,
    entered_tx: mpsc::Sender<()>,
    gate_rx: mpsc::Receiver<()>,
}

impl VolumeProvider for BlockingVolume {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        if self.block_baseline {
            let _ = self.entered_tx.send(());
            let _ = self.gate_rx.recv();
        }
        Ok(VolumeReading {
            volume_id: self.volume_id.clone(),
            available_bytes: self.baseline_bytes,
        })
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        assert_eq!(expected_id, &self.volume_id);
        let _ = self.entered_tx.send(());
        let _ = self.gate_rx.recv();
        Ok(self.baseline_bytes)
    }
}

#[test]
fn records_normal_session_with_actual_jittered_timestamps() {
    let mut clock = FakeClock::with_wakes(&[1_012, 2_008, 3_015]);
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-1}\",
        40_000,
        vec![Ok(35_000), Ok(30_000), Ok(38_000)],
    );
    let cancel = CancelToken::new();

    let result = record_session(3, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(40_000),
            },
            RawSample {
                elapsed_ms: 1_012,
                available_bytes: Some(35_000),
            },
            RawSample {
                elapsed_ms: 2_008,
                available_bytes: Some(30_000),
            },
            RawSample {
                elapsed_ms: 3_015,
                available_bytes: Some(38_000),
            },
        ]
    );
    assert_eq!(
        result.summary,
        SessionSummary {
            peak_bytes: 10_000,
            peak_at_ms: 2_008,
            net_bytes: Some(2_000),
            returned_bytes: Some(8_000),
            incomplete: false,
        }
    );
}

#[test]
fn inserts_null_marker_at_first_missed_deadline_after_long_wait() {
    let mut clock = FakeClock::with_wakes(&[1_005, 5_300, 6_010]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-2}\", 100, vec![Ok(90), Ok(70), Ok(85)]);
    let cancel = CancelToken::new();

    let result = record_session(6, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 1_005,
                available_bytes: Some(90),
            },
            RawSample {
                elapsed_ms: 2_000,
                available_bytes: None,
            },
            RawSample {
                elapsed_ms: 5_300,
                available_bytes: Some(70),
            },
            RawSample {
                elapsed_ms: 6_010,
                available_bytes: Some(85),
            },
        ]
    );
    assert!(result.summary.incomplete);
    assert_eq!(result.summary.peak_bytes, 30);
    assert_eq!(result.summary.peak_at_ms, 5_300);
    assert_eq!(result.summary.net_bytes, Some(15));
    assert_eq!(result.summary.returned_bytes, Some(15));
}

#[test]
fn inserts_null_marker_when_read_itself_stalls_past_next_deadline() {
    let mut clock = SlowReadClock::new(&[2_100, 0]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-slow}\", 100, vec![Ok(80), Ok(95)]);
    let cancel = CancelToken::new();

    let result = record_session(4, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 2_000,
                available_bytes: None,
            },
            RawSample {
                elapsed_ms: 3_100,
                available_bytes: Some(80),
            },
            RawSample {
                elapsed_ms: 4_000,
                available_bytes: Some(95),
            },
        ]
    );
    assert!(result.summary.incomplete);
}

#[test]
fn slow_final_read_does_not_add_null_marker() {
    let mut clock = SlowReadClock::new(&[1_500]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-slow-end}\", 100, vec![Ok(80)]);
    let cancel = CancelToken::new();

    let result = record_session(1, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 2_500,
                available_bytes: Some(80),
            },
        ]
    );
    assert!(!result.summary.incomplete);
    assert_eq!(result.summary.net_bytes, Some(20));
}

#[test]
fn recovers_from_transient_read_failure_with_confirmed_identity() {
    let mut clock = FakeClock::with_wakes(&[1_000, 2_000, 3_000]);
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-3}\",
        40,
        vec![Err(SampleReadError::TransientFailure), Ok(28), Ok(36)],
    );
    let cancel = CancelToken::new();

    let result = record_session(3, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(volume.sample_calls, 3);
    assert_eq!(
        result.summary,
        SessionSummary {
            peak_bytes: 12,
            peak_at_ms: 2_000,
            net_bytes: Some(4),
            returned_bytes: Some(8),
            incomplete: true,
        }
    );
}

#[test]
fn final_transient_failure_keeps_net_and_returned_unknown() {
    let mut clock = FakeClock::with_wakes(&[1_000, 2_000]);
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-final}\",
        40,
        vec![Ok(28), Err(SampleReadError::TransientFailure)],
    );
    let cancel = CancelToken::new();

    let result = record_session(2, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.summary,
        SessionSummary {
            peak_bytes: 12,
            peak_at_ms: 1_000,
            net_bytes: None,
            returned_bytes: None,
            incomplete: true,
        }
    );
}

#[test]
fn stops_immediately_with_null_marker_on_identity_change_or_drive_loss() {
    for err in [SampleReadError::IdentityChanged, SampleReadError::DriveLost] {
        let mut clock = FakeClock::with_wakes(&[1_000, 2_000, 3_000]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{test-4}\", 50, vec![Ok(40), Err(err), Ok(10)]);
        let cancel = CancelToken::new();

        let result = record_session(5, &mut clock, &mut volume, &cancel).unwrap();
        assert_eq!(volume.sample_calls, 2);
        assert_eq!(
            result.samples,
            vec![
                RawSample {
                    elapsed_ms: 0,
                    available_bytes: Some(50),
                },
                RawSample {
                    elapsed_ms: 1_000,
                    available_bytes: Some(40),
                },
                RawSample {
                    elapsed_ms: 2_000,
                    available_bytes: None,
                },
            ]
        );
        assert!(result.summary.incomplete);
        assert_eq!(result.summary.peak_bytes, 10);
        assert_eq!(result.summary.peak_at_ms, 1_000);
        assert_eq!(result.summary.net_bytes, None);
        assert_eq!(result.summary.returned_bytes, None);
    }
}

#[test]
fn missed_final_tick_records_gap_before_final_observation() {
    let mut clock = FakeClock::with_wakes(&[2_300]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-miss-end}\", 100, vec![Ok(92)]);
    let cancel = CancelToken::new();

    let result = record_session(1, &mut clock, &mut volume, &cancel).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 1_000,
                available_bytes: None,
            },
            RawSample {
                elapsed_ms: 2_300,
                available_bytes: Some(92),
            },
        ]
    );
    assert!(result.summary.incomplete);
    assert_eq!(result.summary.net_bytes, Some(8));
}

#[test]
fn rejects_non_advancing_and_overflowing_clock() {
    let cancel = CancelToken::new();

    let mut stalled_clock = FakeClock::with_wakes(&[0]);
    let mut vol_a = FakeVolume::ok(r"\\?\Volume{test-clk-a}\", 10, vec![Ok(10)]);
    assert_eq!(
        record_session(1, &mut stalled_clock, &mut vol_a, &cancel),
        Err(CoreError::ClockError)
    );

    let mut overflow_clock = FakeClock::with_wakes(&[MAX_ELAPSED_MS + 1]);
    let mut vol_b = FakeVolume::ok(r"\\?\Volume{test-clk-b}\", 10, vec![Ok(10)]);
    assert_eq!(
        record_session(1, &mut overflow_clock, &mut vol_b, &cancel),
        Err(CoreError::ClockError)
    );
}

#[test]
fn maps_baseline_errors_and_invalid_duration_without_sampling() {
    let cancel = CancelToken::new();
    let mut clock = FakeClock::new();

    for (vol_err, expected) in [
        (VolumeError::NotFixedDrive, CoreError::NotFixedDrive),
        (
            VolumeError::BaselineUnavailable,
            CoreError::BaselineUnavailable,
        ),
        (
            VolumeError::UnsupportedPlatform,
            CoreError::UnsupportedPlatform,
        ),
    ] {
        let mut volume = FakeVolume::failing_baseline(vol_err);
        assert_eq!(
            record_session(5, &mut clock, &mut volume, &cancel),
            Err(expected)
        );
        assert_eq!(volume.sample_calls, 0);
    }

    let mut valid_volume = FakeVolume::ok(r"\\?\Volume{test-5}\", 10, vec![]);
    assert_eq!(
        record_session(0, &mut clock, &mut valid_volume, &cancel),
        Err(CoreError::InvalidDuration)
    );
    assert_eq!(
        record_session(301, &mut clock, &mut valid_volume, &cancel),
        Err(CoreError::InvalidDuration)
    );
}

#[test]
fn cancellation_before_or_during_recording_returns_cancelled() {
    let pre_cancel = CancelToken::new();
    pre_cancel.cancel();
    let mut clock = FakeClock::new();
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-6}\", 100, vec![Ok(90)]);
    assert_eq!(
        record_session(5, &mut clock, &mut volume, &pre_cancel),
        Err(CoreError::Cancelled)
    );
    assert_eq!(volume.sample_calls, 0);

    let mid_cancel = CancelToken::new();
    let mut mid_clock = FakeClock::with_wakes(&[1_000, 2_000, 3_000]);
    mid_clock.cancel_on_wait_call = Some(2);
    mid_clock.cancel_token = Some(mid_cancel.clone());
    let mut mid_volume = FakeVolume::ok(r"\\?\Volume{test-7}\", 100, vec![Ok(90), Ok(80)]);
    assert_eq!(
        record_session(3, &mut mid_clock, &mut mid_volume, &mid_cancel),
        Err(CoreError::Cancelled)
    );
    assert_eq!(mid_volume.sample_calls, 1);
}

#[test]
fn blocking_sample_probe_cancels_within_one_second() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let cancel = CancelToken::new();
    let thread_cancel = cancel.clone();

    let handle = thread::spawn(move || {
        let mut clock = FakeClock::with_wakes(&[1_000]);
        let inner = BlockingVolume {
            volume_id: VolumeId::new(r"\\?\Volume{test-block-sample}\").unwrap(),
            baseline_bytes: 100,
            block_baseline: false,
            entered_tx,
            gate_rx,
        };
        let mut provider =
            ThreadedVolumeProvider::new(inner, Duration::from_secs(10), &thread_cancel);
        record_session(5, &mut clock, &mut provider, &thread_cancel)
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let cancel_started = Instant::now();
    cancel.cancel();
    let result = handle.join().unwrap();
    let elapsed = cancel_started.elapsed();
    let _ = gate_tx.send(());

    assert_eq!(result, Err(CoreError::Cancelled));
    assert!(
        elapsed < Duration::from_secs(1),
        "cancellation took {elapsed:?}"
    );
}

#[test]
fn blocking_baseline_probe_cancels_within_one_second() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let cancel = CancelToken::new();
    let thread_cancel = cancel.clone();

    let handle = thread::spawn(move || {
        let mut clock = FakeClock::new();
        let inner = BlockingVolume {
            volume_id: VolumeId::new(r"\\?\Volume{test-block-base}\").unwrap(),
            baseline_bytes: 100,
            block_baseline: true,
            entered_tx,
            gate_rx,
        };
        let mut provider =
            ThreadedVolumeProvider::new(inner, Duration::from_secs(10), &thread_cancel);
        record_session(5, &mut clock, &mut provider, &thread_cancel)
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let cancel_started = Instant::now();
    cancel.cancel();
    let result = handle.join().unwrap();
    let elapsed = cancel_started.elapsed();
    let _ = gate_tx.send(());

    assert_eq!(result, Err(CoreError::Cancelled));
    assert!(
        elapsed < Duration::from_secs(1),
        "baseline cancellation took {elapsed:?}"
    );
}

#[test]
fn blocking_probe_past_timeout_ends_with_single_null_marker() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let cancel = CancelToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000]);
    let inner = BlockingVolume {
        volume_id: VolumeId::new(r"\\?\Volume{test-timeout}\").unwrap(),
        baseline_bytes: 100,
        block_baseline: false,
        entered_tx,
        gate_rx,
    };
    let mut provider = ThreadedVolumeProvider::new(inner, Duration::from_millis(200), &cancel);

    let started = Instant::now();
    let result = record_session(15, &mut clock, &mut provider, &cancel).unwrap();
    let elapsed = started.elapsed();
    assert!(entered_rx.try_recv().is_ok());
    let _ = gate_tx.send(());

    assert!(
        elapsed < Duration::from_secs(2),
        "timeout took too long: {elapsed:?}"
    );
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 1_000,
                available_bytes: None,
            },
        ]
    );
    assert!(result.summary.incomplete);
    assert_eq!(result.summary.net_bytes, None);
    assert_eq!(result.summary.returned_bytes, None);
}

#[test]
fn blocking_probe_timeout_with_late_sample_clock_emits_only_one_null_marker() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let cancel = CancelToken::new();
    let mut slow_clock = SlowReadClock::new(&[10_000]);
    let inner = BlockingVolume {
        volume_id: VolumeId::new(r"\\?\Volume{test-timeout-single}\").unwrap(),
        baseline_bytes: 100,
        block_baseline: false,
        entered_tx,
        gate_rx,
    };
    let mut provider = ThreadedVolumeProvider::new(inner, Duration::from_millis(200), &cancel);
    let result = record_session(15, &mut slow_clock, &mut provider, &cancel).unwrap();
    assert!(entered_rx.try_recv().is_ok());
    let _ = gate_tx.send(());

    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 11_000,
                available_bytes: None,
            },
        ]
    );
    assert!(result.summary.incomplete);
}

#[test]
fn stop_after_second_tick_takes_final_observation_and_finishes() {
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000, 2_000, 2_350]);
    clock.stop_on_wait_call = Some(3);
    clock.stop_token = Some(stop.clone());
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-stop}\",
        100,
        vec![Ok(80), Ok(70), Ok(90), Ok(60)],
    );

    let result = record_session_with_stop(15, &mut clock, &mut volume, &cancel, &stop).unwrap();
    assert_eq!(volume.sample_calls, 3);
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 1_000,
                available_bytes: Some(80),
            },
            RawSample {
                elapsed_ms: 2_000,
                available_bytes: Some(70),
            },
            RawSample {
                elapsed_ms: 2_350,
                available_bytes: Some(90),
            },
        ]
    );
    assert_eq!(
        result.summary,
        SessionSummary {
            peak_bytes: 30,
            peak_at_ms: 2_000,
            net_bytes: Some(10),
            returned_bytes: Some(20),
            incomplete: false,
        }
    );
}

#[test]
fn stop_preserves_incomplete_flag_and_cancel_takes_precedence() {
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000, 2_000, 2_400]);
    clock.stop_on_wait_call = Some(3);
    clock.stop_token = Some(stop.clone());
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-stop-null}\",
        100,
        vec![Err(SampleReadError::TransientFailure), Ok(70), Ok(90)],
    );

    let result = record_session_with_stop(10, &mut clock, &mut volume, &cancel, &stop).unwrap();
    assert_eq!(result.samples.len(), 4);
    assert!(result.summary.incomplete);
    assert_eq!(result.summary.net_bytes, Some(10));

    let both_cancel = CancelToken::new();
    let both_stop = StopToken::new();
    both_cancel.cancel();
    both_stop.stop();
    let mut clock2 = FakeClock::new();
    let mut volume2 = FakeVolume::ok(r"\\?\Volume{test-both}\", 100, vec![Ok(90)]);
    assert_eq!(
        record_session_with_stop(5, &mut clock2, &mut volume2, &both_cancel, &both_stop),
        Err(CoreError::Cancelled)
    );
}

#[test]
fn wall_clock_jump_or_error_ends_session_with_null_marker() {
    let cases = [
        ("forward 60s jump", Some((2, 60_000)), None),
        ("backward 60s jump", Some((2, -60_000)), None),
        ("system time error", None, Some(2)),
    ];

    for (label, jump, err_call) in cases {
        let cancel = CancelToken::new();
        let mut clock = FakeClock::with_wakes(&[1_000, 2_000, 3_000]);
        clock.wall_jump_on_wait = jump;
        clock.wall_error_on_wait = err_call;
        let mut volume =
            FakeVolume::ok(r"\\?\Volume{test-wall}\", 100, vec![Ok(90), Ok(80), Ok(70)]);

        let result = record_session(5, &mut clock, &mut volume, &cancel).unwrap();
        assert_eq!(volume.sample_calls, 1, "{label}");
        assert_eq!(
            result.samples,
            vec![
                RawSample {
                    elapsed_ms: 0,
                    available_bytes: Some(100),
                },
                RawSample {
                    elapsed_ms: 1_000,
                    available_bytes: Some(90),
                },
                RawSample {
                    elapsed_ms: 2_000,
                    available_bytes: None,
                },
            ],
            "{label}"
        );
        assert!(result.summary.incomplete, "{label}");
        assert_eq!(result.summary.net_bytes, None, "{label}");
        assert_eq!(result.summary.returned_bytes, None, "{label}");
    }
}

#[test]
fn wall_clock_drift_equal_to_two_intervals_is_allowed() {
    let cancel = CancelToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000, 2_000]);
    clock.wall_jump_on_wait = Some((2, 2_000));
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-wall-ok}\", 100, vec![Ok(90), Ok(80)]);

    let result = record_session(2, &mut clock, &mut volume, &cancel).unwrap();
    assert!(!result.summary.incomplete);
    assert_eq!(result.samples.len(), 3);
}

#[test]
fn stop_before_first_tick_with_zero_latency_clock_returns_two_samples() {
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    stop.stop();
    let mut clock = FakeClock::new();
    let mut volume = FakeVolume::ok(r"\\?\Volume{test-n1}\", 100, vec![Ok(92)]);

    let result = record_session_with_stop(15, &mut clock, &mut volume, &cancel, &stop).unwrap();
    assert_eq!(
        result.samples,
        vec![
            RawSample {
                elapsed_ms: 0,
                available_bytes: Some(100),
            },
            RawSample {
                elapsed_ms: 1,
                available_bytes: Some(92),
            },
        ]
    );
    assert!(!result.summary.incomplete);
    assert_eq!(result.summary.net_bytes, Some(8));
}

struct RecordingObserver {
    seen: Vec<RawSample>,
}

impl SampleObserver for RecordingObserver {
    fn on_sample(&mut self, sample: &RawSample) {
        self.seen.push(*sample);
    }
}

#[test]
fn observer_receives_baseline_readings_and_null_markers_in_order() {
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000, 4_200, 5_000]);
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{test-obs}\",
        100,
        vec![Err(SampleReadError::TransientFailure), Ok(80), Ok(90)],
    );
    let mut observer = RecordingObserver { seen: Vec::new() };

    let result =
        record_session_with_observer(5, &mut clock, &mut volume, &cancel, &stop, &mut observer)
            .unwrap();
    assert_eq!(observer.seen, result.samples);
    assert_eq!(observer.seen.len(), 5);
    assert_eq!(observer.seen[0].available_bytes, Some(100));
    assert_eq!(observer.seen[1].available_bytes, None);
    assert_eq!(observer.seen[2].available_bytes, None);
    assert_eq!(observer.seen[3].available_bytes, Some(80));
    assert_eq!(observer.seen[4].available_bytes, Some(90));
}

use std::path::Path;
use std::sync::{Arc, Mutex};

struct ScriptedScanner {
    outcomes: Arc<Mutex<VecDeque<ScanOutcome>>>,
    calls: Arc<Mutex<usize>>,
}

impl FolderScanner for ScriptedScanner {
    fn scan_folder(
        &mut self,
        _path: &Path,
        _budget: ScanBudget,
        cancel: &dyn Cancellation,
    ) -> Result<ScanOutcome, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        *self.calls.lock().unwrap() += 1;
        Ok(self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScanOutcome {
                bytes: Some(0),
                files: 0,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            }))
    }
}

struct SyncedScanner {
    outcomes: Arc<Mutex<VecDeque<ScanOutcome>>>,
    calls: Arc<Mutex<usize>>,
    finished_tx: mpsc::Sender<usize>,
}

impl FolderScanner for SyncedScanner {
    fn scan_folder(
        &mut self,
        _path: &Path,
        _budget: ScanBudget,
        cancel: &dyn Cancellation,
    ) -> Result<ScanOutcome, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let n = {
            let mut count = self.calls.lock().unwrap();
            *count += 1;
            *count
        };
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScanOutcome {
                bytes: Some(0),
                files: 0,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            });
        let _ = self.finished_tx.send(n);
        Ok(outcome)
    }
}

struct SyncedClock {
    inner: FakeClock,
    sync_on_wait: VecDeque<(usize, usize)>,
    finished_rx: mpsc::Receiver<usize>,
    last_seen: usize,
}

impl Clock for SyncedClock {
    fn reset(&mut self) {
        self.inner.reset();
    }

    fn now_ms(&self) -> Result<u64, CoreError> {
        self.inner.now_ms()
    }

    fn wall_ms(&self) -> Result<u64, CoreError> {
        self.inner.wall_ms()
    }

    fn wait_until(&mut self, target_ms: u64, cancel: &dyn Cancellation) -> Result<bool, CoreError> {
        let next_call = self.inner.wait_calls + 1;
        if let Some(&(call, expect_scan)) = self.sync_on_wait.front() {
            if call == next_call {
                self.sync_on_wait.pop_front();
                while self.last_seen < expect_scan {
                    self.last_seen = self
                        .finished_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("expected scheduled scan to finish");
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        self.inner.wait_until(target_ms, cancel)
    }
}

struct BlockingScanner {
    entered_tx: mpsc::Sender<()>,
    gate_rx: Mutex<mpsc::Receiver<()>>,
    outcome: ScanOutcome,
}

impl FolderScanner for BlockingScanner {
    fn scan_folder(
        &mut self,
        _path: &Path,
        _budget: ScanBudget,
        cancel: &dyn Cancellation,
    ) -> Result<ScanOutcome, CoreError> {
        let _ = self.entered_tx.send(());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            if let Ok(rx) = self.gate_rx.lock() {
                if rx.recv_timeout(Duration::from_millis(20)).is_ok() {
                    return Ok(self.outcome);
                }
            }
        }
        Ok(self.outcome)
    }
}

struct StatusRecorder {
    states: Vec<(bool, bool)>,
}

impl ScanStatusObserver for StatusRecorder {
    fn on_scan_state(&mut self, active: bool, finishing: bool) {
        self.states.push((active, finishing));
    }
}

fn one_temp_validated_folder(tag: &str) -> (std::path::PathBuf, Vec<whatgrew::ValidatedFolder>) {
    let dir = std::env::temp_dir().join(format!("whatgrew_sched_{}_{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let vol = VolumeId::new(r"\\?\Volume{sched}\").unwrap();
    let folders =
        validate_watched_folders(std::slice::from_ref(&dir), &vol, |_| Some(vol.clone())).unwrap();
    (dir, folders)
}

#[test]
fn folder_scheduler_runs_start_low_point_at_64mib_and_end_scans() {
    let (dir, folders) = one_temp_validated_folder("lowpoint");
    let mib = 1024u64 * 1024u64;
    let base = 1_000 * mib;
    let drop_63 = base - (63 * mib);
    let drop_64 = base - LOW_POINT_SCAN_DROP_BYTES;
    let drop_128 = base - (2 * LOW_POINT_SCAN_DROP_BYTES);

    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let (finished_tx, finished_rx) = mpsc::channel();
    let mut clock = SyncedClock {
        inner: FakeClock::with_wakes(&[1_000, 2_000, 3_000, 4_000]),
        sync_on_wait: VecDeque::from([(1, 1), (3, 2), (4, 3)]),
        finished_rx,
        last_seen: 0,
    };
    let mut volume = FakeVolume::ok(
        r"\\?\Volume{sched}\",
        base,
        vec![
            Ok(drop_63),
            Ok(drop_64),
            Ok(drop_128),
            Ok(base - (10 * mib)),
        ],
    );
    let outcomes = Arc::new(Mutex::new(VecDeque::from([
        ScanOutcome {
            bytes: Some(1_000),
            files: 1,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        },
        ScanOutcome {
            bytes: Some(1_000 + LOW_POINT_SCAN_DROP_BYTES),
            files: 2,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        },
        ScanOutcome {
            bytes: Some(1_000 + 2 * LOW_POINT_SCAN_DROP_BYTES),
            files: 3,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        },
        ScanOutcome {
            bytes: Some(1_000 + 10 * mib),
            files: 2,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        },
    ])));
    let calls = Arc::new(Mutex::new(0usize));
    let scanner = SyncedScanner {
        outcomes,
        calls: Arc::clone(&calls),
        finished_tx,
    };
    let mut sample_obs = RecordingObserver { seen: Vec::new() };
    let mut scan_status = StatusRecorder { states: Vec::new() };
    let scan_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let scan_ms_reader = Arc::clone(&scan_ms);

    let doc = record_session_with_folders(
        4,
        &mut clock,
        &mut volume,
        &cancel,
        &stop,
        &mut sample_obs,
        &folders,
        scanner,
        ScanBudget::default(),
        Arc::new(move || scan_ms_reader.fetch_add(10, std::sync::atomic::Ordering::AcqRel)),
        &mut scan_status,
    )
    .unwrap();

    let SessionDocument::V2(v2) = doc else {
        panic!("expected v2 document");
    };
    assert_eq!(v2.version, 2);
    assert_eq!(v2.folders.len(), 1);
    assert_eq!(*calls.lock().unwrap(), 4);
    assert_eq!(v2.folders[0].observations.len(), 4);
    // Final change matches 10 MiB growth, unexplained is 0.
    assert_eq!(
        v2.summary.folders[0].final_change_bytes,
        Some(i128::from(10 * mib))
    );
    assert_eq!(v2.summary.unexplained_final_bytes, Some(0));
    assert!(scan_status.states.contains(&(true, false)));
    assert!(scan_status.states.contains(&(true, true)));
    assert_eq!(*scan_status.states.last().unwrap(), (false, false));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folder_scheduler_cancel_aborts_in_flight_scan_promptly() {
    let (dir, folders) = one_temp_validated_folder("cancel");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel();
    let cancel = CancelToken::new();
    let thread_cancel = cancel.clone();

    let handle = thread::spawn(move || {
        let stop = StopToken::new();
        let mut clock = FakeClock::with_wakes(&[1_000, 2_000]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 100, vec![Ok(90), Ok(80)]);
        let scanner = BlockingScanner {
            entered_tx,
            gate_rx: Mutex::new(gate_rx),
            outcome: ScanOutcome {
                bytes: Some(10),
                files: 1,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            },
        };
        let mut sample_obs = RecordingObserver { seen: Vec::new() };
        let mut scan_status = StatusRecorder { states: Vec::new() };
        record_session_with_folders(
            2,
            &mut clock,
            &mut volume,
            &thread_cancel,
            &stop,
            &mut sample_obs,
            &folders,
            scanner,
            ScanBudget::default(),
            Arc::new(|| 100),
            &mut scan_status,
        )
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let t0 = Instant::now();
    cancel.cancel();
    let res = handle.join().unwrap();
    let elapsed = t0.elapsed();
    let _ = gate_tx.send(());

    assert_eq!(res, Err(CoreError::Cancelled));
    assert!(elapsed < Duration::from_secs(1), "cancel took {elapsed:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_folder_list_returns_v1_session() {
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 100, vec![Ok(90)]);
    let mut sample_obs = RecordingObserver { seen: Vec::new() };
    let mut scan_status = StatusRecorder { states: Vec::new() };
    let scanner = ScriptedScanner {
        outcomes: Arc::new(Mutex::new(VecDeque::new())),
        calls: Arc::new(Mutex::new(0)),
    };

    let doc = record_session_with_folders(
        1,
        &mut clock,
        &mut volume,
        &cancel,
        &stop,
        &mut sample_obs,
        &[],
        scanner,
        ScanBudget::default(),
        Arc::new(|| 0),
        &mut scan_status,
    )
    .unwrap();
    assert!(matches!(doc, SessionDocument::V1(_)));
    assert!(scan_status.states.is_empty());
}

#[test]
fn abnormal_volume_end_skips_end_scan_and_appends_incomplete_observation() {
    let cases = [
        (
            "identity_changed",
            Err(SampleReadError::IdentityChanged),
            None,
        ),
        ("drive_lost", Err(SampleReadError::DriveLost), None),
        ("wall_jump", Ok(90), Some((2, 60_000))),
    ];

    for (tag, tick2_res, wall_jump) in cases {
        let (dir, folders) = one_temp_validated_folder(tag);
        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let (finished_tx, finished_rx) = mpsc::channel();
        let mut fake = FakeClock::with_wakes(&[1_000, 2_000, 3_000]);
        fake.wall_jump_on_wait = wall_jump;
        let mut clock = SyncedClock {
            inner: fake,
            // Wait for the start scan before tick 1 wakes so we deterministically verify
            // only 1 scan (start) was requested and no end scan ran.
            sync_on_wait: VecDeque::from([(1, 1)]),
            finished_rx,
            last_seen: 0,
        };
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 1_000, vec![Ok(990), tick2_res]);
        let outcomes = Arc::new(Mutex::new(VecDeque::from([ScanOutcome {
            bytes: Some(500),
            files: 1,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        }])));
        let calls = Arc::new(Mutex::new(0usize));
        let scanner = SyncedScanner {
            outcomes,
            calls: Arc::clone(&calls),
            finished_tx,
        };
        let mut sample_obs = RecordingObserver { seen: Vec::new() };
        let mut scan_status = StatusRecorder { states: Vec::new() };

        let doc = record_session_with_folders(
            5,
            &mut clock,
            &mut volume,
            &cancel,
            &stop,
            &mut sample_obs,
            &folders,
            scanner,
            ScanBudget::default(),
            Arc::new(|| 50),
            &mut scan_status,
        )
        .unwrap();

        let SessionDocument::V2(v2) = doc else {
            panic!("expected v2 document for {tag}");
        };
        assert_eq!(*calls.lock().unwrap(), 1, "no end scan allowed for {tag}");
        assert!(
            !scan_status.states.contains(&(true, true)),
            "finishing scan state must not fire for {tag}"
        );
        assert_eq!(*scan_status.states.last().unwrap(), (false, false), "{tag}");
        let obs = &v2.folders[0].observations;
        assert_eq!(obs.len(), 2, "{tag}");
        assert!(obs[0].complete, "{tag}");
        assert!(!obs[1].complete, "{tag}");
        assert_eq!(obs[1].bytes, None, "{tag}");
        assert_eq!(
            obs[1].unreadable_dirs, 0,
            "do not manufacture unreadable_dirs for {tag}"
        );
        assert_eq!(obs[1].started_ms, 2_000, "{tag}");
        assert_eq!(obs[1].finished_ms, 2_000, "{tag}");
        assert_eq!(v2.summary.folders[0].final_change_bytes, None, "{tag}");
        assert_eq!(v2.summary.unexplained_final_bytes, None, "{tag}");
        assert!(v2.summary.incomplete, "{tag}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

struct ScriptedBatchScanner {
    batches: Arc<Mutex<VecDeque<ScanBatchOutcome>>>,
}

impl whatgrew::BatchFolderScanner for ScriptedBatchScanner {
    fn scan_batch(
        &mut self,
        _paths: &[std::path::PathBuf],
        _budget: ScanBudget,
        cancel: &dyn Cancellation,
        _clock_ms: &dyn Fn() -> u64,
    ) -> Result<ScanBatchOutcome, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        Ok(self.batches.lock().unwrap().pop_front().unwrap())
    }
}

#[test]
fn record_session_with_folders_v3_emits_union_and_handles_stop_and_drive_loss() {
    let (dir, folders) = one_temp_validated_folder("v3_sched");
    let cancel = CancelToken::new();
    let stop = StopToken::new();
    let mut clock = FakeClock::with_wakes(&[1_000]);
    let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 10_000, vec![Ok(4_880)]);
    let batches = Arc::new(Mutex::new(VecDeque::from([
        ScanBatchOutcome {
            observations: vec![whatgrew::FolderObservation {
                started_ms: 0,
                finished_ms: 10,
                bytes: Some(0),
                files: 0,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            }],
            union_bytes: Some(0),
        },
        ScanBatchOutcome {
            observations: vec![whatgrew::FolderObservation {
                started_ms: 990,
                finished_ms: 1_000,
                bytes: Some(4_096),
                files: 1,
                unreadable_dirs: 0,
                cloud_only_files: 0,
                complete: true,
            }],
            union_bytes: Some(4_096),
        },
    ])));
    let mut sample_obs = RecordingObserver { seen: Vec::new() };
    let mut scan_status = StatusRecorder { states: Vec::new() };

    let doc = record_session_with_folders_v3(
        1,
        &mut clock,
        &mut volume,
        &cancel,
        &stop,
        &mut sample_obs,
        &folders,
        ScriptedBatchScanner { batches },
        ScanBudget::default(),
        Arc::new(|| 0),
        &mut scan_status,
    )
    .unwrap();
    let SessionDocument::V3(v3) = doc else {
        panic!("expected v3 document");
    };
    assert_eq!(v3.version, 3);
    assert_eq!(v3.folder_metric, "allocated_unique");
    assert_eq!(v3.watched_allocated_bytes, vec![Some(0), Some(4_096)]);
    assert_eq!(v3.summary.watched_final_change_bytes, Some(4_096));
    assert_eq!(v3.summary.unexplained_final_bytes, Some(1_024));

    // DriveLost produces unreadable_dirs == 0 and union == None.
    let mut clock2 = FakeClock::with_wakes(&[1_000, 2_000]);
    let mut volume2 = FakeVolume::ok(
        r"\\?\Volume{sched}\",
        10_000,
        vec![Ok(9_000), Err(SampleReadError::DriveLost)],
    );
    let batches2 = Arc::new(Mutex::new(VecDeque::from([ScanBatchOutcome {
        observations: vec![whatgrew::FolderObservation {
            started_ms: 0,
            finished_ms: 10,
            bytes: Some(0),
            files: 0,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        }],
        union_bytes: Some(0),
    }])));
    let mut sample_obs2 = RecordingObserver { seen: Vec::new() };
    let mut scan_status2 = StatusRecorder { states: Vec::new() };
    let doc2 = record_session_with_folders_v3(
        5,
        &mut clock2,
        &mut volume2,
        &cancel,
        &stop,
        &mut sample_obs2,
        &folders,
        ScriptedBatchScanner { batches: batches2 },
        ScanBudget::default(),
        Arc::new(|| 0),
        &mut scan_status2,
    )
    .unwrap();
    let SessionDocument::V3(v3_lost) = doc2 else {
        panic!("expected v3 document on drive loss");
    };
    assert_eq!(v3_lost.watched_allocated_bytes.last(), Some(&None));
    assert_eq!(
        v3_lost.folders[0]
            .observations
            .last()
            .unwrap()
            .unreadable_dirs,
        0
    );
    assert_eq!(v3_lost.summary.watched_final_change_bytes, None);
    assert_eq!(v3_lost.summary.unexplained_final_bytes, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn maps_unix_volume_errors_without_sampling() {
    struct RejectingVolume {
        err: VolumeError,
        sample_calls: usize,
    }
    impl VolumeProvider for RejectingVolume {
        fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
            Err(self.err)
        }
        fn read_sample(&mut self, _expected_id: &VolumeId) -> Result<u64, SampleReadError> {
            self.sample_calls += 1;
            Err(SampleReadError::DriveLost)
        }
    }

    let cancel = CancelToken::new();
    for (err, expected) in [
        (
            VolumeError::UnsupportedFilesystem,
            CoreError::UnsupportedFilesystem,
        ),
        (VolumeError::InvalidVolumePath, CoreError::InvalidVolumePath),
        (VolumeError::VolumeChanged, CoreError::VolumeChanged),
    ] {
        let mut clock = FakeClock::new();
        let mut volume = RejectingVolume {
            err,
            sample_calls: 0,
        };
        assert_eq!(
            record_session(5, &mut clock, &mut volume, &cancel),
            Err(expected)
        );
        assert_eq!(volume.sample_calls, 0);
    }
}

#[test]
fn expecting_volume_provider_rejects_volume_swap_before_first_sample() {
    let expected = VolumeId::new("linux:17:0:1").unwrap();
    let swapped = VolumeId::new("linux:17:0:2").unwrap();
    let mut clock = FakeClock::new();
    let inner = FakeVolume {
        baseline: Ok(VolumeReading {
            volume_id: swapped,
            available_bytes: 5_000,
        }),
        steps: VecDeque::new(),
        expected_id: expected.clone(),
        sample_calls: 0,
    };
    let mut provider = whatgrew::ExpectingVolumeProvider::new(inner, expected);
    assert_eq!(
        record_session(5, &mut clock, &mut provider, &CancelToken::new()),
        Err(CoreError::VolumeChanged)
    );
}

#[test]
fn target_loss_during_scan_or_final_scan_terminates_recording() {
    struct OutcomeBatchScanner {
        outcomes: Arc<Mutex<VecDeque<Result<ScanBatchOutcome, CoreError>>>>,
    }

    impl whatgrew::BatchFolderScanner for OutcomeBatchScanner {
        fn scan_batch(
            &mut self,
            _paths: &[std::path::PathBuf],
            _budget: ScanBudget,
            cancel: &dyn Cancellation,
            _clock_ms: &dyn Fn() -> u64,
        ) -> Result<ScanBatchOutcome, CoreError> {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            self.outcomes.lock().unwrap().pop_front().unwrap()
        }
    }

    let ok_batch = |started_ms: u64, finished_ms: u64, bytes: u64| ScanBatchOutcome {
        observations: vec![whatgrew::FolderObservation {
            started_ms,
            finished_ms,
            bytes: Some(bytes),
            files: 1,
            unreadable_dirs: 0,
            cloud_only_files: 0,
            complete: true,
        }],
        union_bytes: Some(bytes),
    };

    // Case 1: target lost during initial scan while the next volume sample succeeds.
    {
        let (dir, folders) = one_temp_validated_folder("m9_scan_loss_init");
        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let mut clock = FakeClock::with_wakes(&[1_000, 2_000]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 10_000, vec![Ok(9_500), Ok(9_400)]);
        let outcomes = Arc::new(Mutex::new(VecDeque::from([
            Err(CoreError::VolumeChanged),
            Ok(ok_batch(1_990, 2_000, 100)),
        ])));
        let mut obs = RecordingObserver { seen: Vec::new() };
        let mut status = StatusRecorder { states: Vec::new() };
        let res = record_session_with_folders_v3(
            2,
            &mut clock,
            &mut volume,
            &cancel,
            &stop,
            &mut obs,
            &folders,
            OutcomeBatchScanner { outcomes },
            ScanBudget::default(),
            Arc::new(|| 50),
            &mut status,
        );
        assert_eq!(res, Err(CoreError::VolumeChanged));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Case 2: target lost only during the final scan after all volume samples succeeded.
    {
        let (dir, folders) = one_temp_validated_folder("m9_scan_loss_final");
        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let mut clock = FakeClock::with_wakes(&[1_000]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 10_000, vec![Ok(9_500)]);
        let outcomes = Arc::new(Mutex::new(VecDeque::from([
            Ok(ok_batch(0, 10, 100)),
            Err(CoreError::VolumeChanged),
        ])));
        let mut obs = RecordingObserver { seen: Vec::new() };
        let mut status = StatusRecorder { states: Vec::new() };
        let res = record_session_with_folders_v3(
            1,
            &mut clock,
            &mut volume,
            &cancel,
            &stop,
            &mut obs,
            &folders,
            OutcomeBatchScanner { outcomes },
            ScanBudget::default(),
            Arc::new(|| 50),
            &mut status,
        );
        assert_eq!(res, Err(CoreError::VolumeChanged));
        assert_eq!(status.states.last(), Some(&(false, false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Case 3: target lost during final scan triggered by early Stop.
    {
        let (dir, folders) = one_temp_validated_folder("m9_scan_loss_stop");
        let cancel = CancelToken::new();
        let stop = StopToken::new();
        stop.stop();
        let mut clock = FakeClock::with_wakes(&[100]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 10_000, vec![Ok(9_500)]);
        let outcomes = Arc::new(Mutex::new(VecDeque::from([
            Ok(ok_batch(0, 10, 100)),
            Err(CoreError::VolumeChanged),
        ])));
        let mut obs = RecordingObserver { seen: Vec::new() };
        let mut status = StatusRecorder { states: Vec::new() };
        let res = record_session_with_folders_v3(
            5,
            &mut clock,
            &mut volume,
            &cancel,
            &stop,
            &mut obs,
            &folders,
            OutcomeBatchScanner { outcomes },
            ScanBudget::default(),
            Arc::new(|| 50),
            &mut status,
        );
        assert_eq!(res, Err(CoreError::VolumeChanged));
        assert_eq!(status.states.last(), Some(&(false, false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Case 4: inaccessible watched folder on a healthy target stays recoverable.
    {
        let (dir, folders) = one_temp_validated_folder("m9_recoverable_folder_err");
        let cancel = CancelToken::new();
        let stop = StopToken::new();
        let mut clock = FakeClock::with_wakes(&[1_000]);
        let mut volume = FakeVolume::ok(r"\\?\Volume{sched}\", 10_000, vec![Ok(9_500)]);
        let outcomes = Arc::new(Mutex::new(VecDeque::from([
            Err(CoreError::FolderUnreadable),
            Ok(ok_batch(990, 1_000, 100)),
        ])));
        let mut obs = RecordingObserver { seen: Vec::new() };
        let mut status = StatusRecorder { states: Vec::new() };
        let doc = record_session_with_folders_v3(
            1,
            &mut clock,
            &mut volume,
            &cancel,
            &stop,
            &mut obs,
            &folders,
            OutcomeBatchScanner { outcomes },
            ScanBudget::default(),
            Arc::new(|| 50),
            &mut status,
        )
        .unwrap();
        let SessionDocument::V3(v3) = doc else {
            panic!("expected v3 document");
        };
        assert!(!v3.folders[0].observations[0].complete);
        assert_eq!(v3.folders[0].observations[0].unreadable_dirs, 0);
        assert!(v3.folders[0].observations[1].complete);
        assert_eq!(v3.watched_allocated_bytes, vec![None, Some(100)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
