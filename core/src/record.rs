use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::CoreError;
use crate::folder::{
    BatchFolderScanner, FolderScanner, FolderScheduler, ScanBudget, ScanStatusObserver,
    ValidatedFolder,
};
use crate::measure::{compute_session, compute_session_v2, compute_session_v3};
use crate::model::{
    FolderInput, RawSample, SessionDocument, SessionInput, SessionInputV2, SessionInputV3,
    SessionResult, VolumeId, FOLDER_METRIC_ALLOCATED_UNIQUE, LOW_POINT_SCAN_DROP_BYTES,
    MAX_ELAPSED_MS, MAX_RECORD_SECONDS, MAX_SAMPLES, MIN_RECORD_SECONDS, MIN_SAMPLES,
    SAMPLE_INTERVAL_MS, SCHEMA_VERSION, SCHEMA_VERSION_V2, SCHEMA_VERSION_V3,
};

/// Maximum sleep slice while waiting for a sampling deadline so cancellation stays responsive.
const CANCEL_POLL_MS: u64 = 25;

/// Maximum wait slice while waiting for a worker-thread volume probe response.
const PROBE_POLL_SLICE: Duration = Duration::from_millis(50);

/// Maximum allowed divergence between wall-clock delta and monotonic delta (2 intervals).
const MAX_WALL_DRIFT_MS: u64 = SAMPLE_INTERVAL_MS * 2;

/// Production timeout for a single blocking volume probe on the worker thread.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Cooperative cancellation source checked around waits and probes.
pub trait Cancellation {
    fn is_cancelled(&self) -> bool;
}

impl Cancellation for AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Acquire)
    }
}

/// Shareable, thread-safe cancellation token for in-process callers.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }
}

impl Cancellation for CancelToken {
    fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// Cooperative early-stop source that finishes a recording with one final observation.
pub trait StopSignal {
    fn is_stop_requested(&self) -> bool;
}

impl StopSignal for AtomicBool {
    fn is_stop_requested(&self) -> bool {
        self.load(Ordering::Acquire)
    }
}

/// Shareable, thread-safe early-stop token for in-process library callers.
#[derive(Clone, Debug, Default)]
pub struct StopToken {
    flag: Arc<AtomicBool>,
}

impl StopToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        self.flag.store(true, Ordering::Release);
    }
}

impl StopSignal for StopToken {
    fn is_stop_requested(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

struct NoStop;

impl StopSignal for NoStop {
    fn is_stop_requested(&self) -> bool {
        false
    }
}

struct StopOrCancel<'a> {
    cancel: &'a dyn Cancellation,
    stop: &'a dyn StopSignal,
}

impl Cancellation for StopOrCancel<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled() || self.stop.is_stop_requested()
    }
}

/// Monotonic and wall-clock time source injected into the recording state machine.
pub trait Clock {
    /// Resets the origin to the moment the baseline observation is captured.
    fn reset(&mut self);

    /// Returns elapsed monotonic milliseconds since the origin.
    fn now_ms(&self) -> Result<u64, CoreError>;

    /// Returns current wall-clock time in milliseconds since the Unix epoch.
    ///
    /// Used only to detect system sleep when wall time diverges from monotonic time.
    fn wall_ms(&self) -> Result<u64, CoreError>;

    /// Waits until `target_ms` or cancellation. Returns `Ok(true)` if interrupted.
    fn wait_until(&mut self, target_ms: u64, cancel: &dyn Cancellation) -> Result<bool, CoreError>;
}

/// Production clock backed by `std::time::Instant` and `std::time::SystemTime`.
#[derive(Debug)]
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn reset(&mut self) {
        self.origin = Instant::now();
    }

    fn now_ms(&self) -> Result<u64, CoreError> {
        let elapsed =
            u64::try_from(self.origin.elapsed().as_millis()).map_err(|_| CoreError::ClockError)?;
        if elapsed > MAX_ELAPSED_MS {
            return Err(CoreError::ClockError);
        }
        Ok(elapsed)
    }

    fn wall_ms(&self) -> Result<u64, CoreError> {
        let since_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| CoreError::ClockError)?;
        u64::try_from(since_epoch.as_millis()).map_err(|_| CoreError::ClockError)
    }

    fn wait_until(&mut self, target_ms: u64, cancel: &dyn Cancellation) -> Result<bool, CoreError> {
        loop {
            if cancel.is_cancelled() {
                return Ok(true);
            }
            let now = self.now_ms()?;
            if now >= target_ms {
                return Ok(false);
            }
            let remaining = target_ms - now;
            thread::sleep(Duration::from_millis(remaining.min(CANCEL_POLL_MS)));
        }
    }
}

/// Initial validated reading from a single local fixed volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeReading {
    pub volume_id: VolumeId,
    pub available_bytes: u64,
}

/// Errors encountered while establishing the baseline volume reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeError {
    NotFixedDrive,
    VolumeChanged,
    InvalidVolumePath,
    UnsupportedFilesystem,
    BaselineUnavailable,
    UnsupportedPlatform,
}

/// Errors encountered while sampling an established volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleReadError {
    /// Volume identity was confirmed unchanged, but reading free space failed temporarily.
    TransientFailure,
    /// Volume identity no longer matches the baseline volume.
    IdentityChanged,
    /// Drive disappeared or is no longer a local fixed volume.
    DriveLost,
}

/// Read-only local volume probe injected into the recording state machine.
pub trait VolumeProvider {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError>;
    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError>;
}

enum ProbeRequest {
    Baseline,
    Sample(VolumeId),
}

enum ProbeResponse {
    Baseline(Result<VolumeReading, VolumeError>),
    Sample(Result<u64, SampleReadError>),
}

struct WorkerChannels {
    req_tx: mpsc::Sender<ProbeRequest>,
    resp_rx: mpsc::Receiver<ProbeResponse>,
}

/// Runs volume probes on one dedicated worker thread over `std::sync::mpsc`.
///
/// Waits in slices of at most 50 ms so cancellation returns promptly even when an
/// underlying OS call blocks. On timeout, marks the worker abandoned without joining
/// and returns `DriveLost` (or `BaselineUnavailable` for the baseline probe). The
/// worker holds no locks across probe calls and exits silently if it later returns.
pub struct ThreadedVolumeProvider<'a> {
    channels: Option<WorkerChannels>,
    probe_timeout: Duration,
    cancel: &'a dyn Cancellation,
    abandoned: bool,
}

impl<'a> ThreadedVolumeProvider<'a> {
    pub fn new<P>(provider: P, probe_timeout: Duration, cancel: &'a dyn Cancellation) -> Self
    where
        P: VolumeProvider + Send + 'static,
    {
        let (req_tx, req_rx) = mpsc::channel();
        let (resp_tx, resp_rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("whatgrew-volume-probe".to_string())
            .spawn(move || {
                let mut inner = provider;
                while let Ok(request) = req_rx.recv() {
                    let response = match request {
                        ProbeRequest::Baseline => ProbeResponse::Baseline(inner.read_baseline()),
                        ProbeRequest::Sample(expected_id) => {
                            ProbeResponse::Sample(inner.read_sample(&expected_id))
                        }
                    };
                    if resp_tx.send(response).is_err() {
                        break;
                    }
                }
            });

        match spawned {
            Ok(_) => Self {
                channels: Some(WorkerChannels { req_tx, resp_rx }),
                probe_timeout,
                cancel,
                abandoned: false,
            },
            Err(_) => Self {
                channels: None,
                probe_timeout,
                cancel,
                abandoned: true,
            },
        }
    }

    fn wait_response(&mut self) -> Option<ProbeResponse> {
        let started = Instant::now();
        loop {
            if self.cancel.is_cancelled() {
                self.abandoned = true;
                return None;
            }
            let remaining = self.probe_timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                self.abandoned = true;
                return None;
            }
            let slice = remaining.min(PROBE_POLL_SLICE);
            let Some(channels) = self.channels.as_ref() else {
                self.abandoned = true;
                return None;
            };
            match channels.resp_rx.recv_timeout(slice) {
                Ok(resp) => return Some(resp),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.abandoned = true;
                    return None;
                }
            }
        }
    }

    fn send_and_wait(&mut self, request: ProbeRequest) -> Option<ProbeResponse> {
        if self.abandoned || self.cancel.is_cancelled() {
            self.abandoned = true;
            return None;
        }
        let Some(channels) = self.channels.as_ref() else {
            self.abandoned = true;
            return None;
        };
        if channels.req_tx.send(request).is_err() {
            self.abandoned = true;
            return None;
        }
        self.wait_response()
    }
}

impl VolumeProvider for ThreadedVolumeProvider<'_> {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        match self.send_and_wait(ProbeRequest::Baseline) {
            Some(ProbeResponse::Baseline(res)) => res,
            _ => {
                self.abandoned = true;
                Err(VolumeError::BaselineUnavailable)
            }
        }
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        match self.send_and_wait(ProbeRequest::Sample(expected_id.clone())) {
            Some(ProbeResponse::Sample(res)) => res,
            _ => {
                self.abandoned = true;
                Err(SampleReadError::DriveLost)
            }
        }
    }
}

/// Wraps a `VolumeProvider` so the baseline sample must match an expected `VolumeId`.
pub struct ExpectingVolumeProvider<P> {
    inner: P,
    expected_id: VolumeId,
}

impl<P> ExpectingVolumeProvider<P> {
    pub fn new(inner: P, expected_id: VolumeId) -> Self {
        Self { inner, expected_id }
    }
}

impl<P: VolumeProvider> VolumeProvider for ExpectingVolumeProvider<P> {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        let reading = self.inner.read_baseline()?;
        if reading.volume_id != self.expected_id {
            return Err(VolumeError::VolumeChanged);
        }
        Ok(reading)
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        if expected_id != &self.expected_id {
            return Err(SampleReadError::IdentityChanged);
        }
        self.inner.read_sample(expected_id)
    }
}

fn map_volume_error(err: VolumeError) -> CoreError {
    match err {
        VolumeError::NotFixedDrive => CoreError::NotFixedDrive,
        VolumeError::VolumeChanged => CoreError::VolumeChanged,
        VolumeError::InvalidVolumePath => CoreError::InvalidVolumePath,
        VolumeError::UnsupportedFilesystem => CoreError::UnsupportedFilesystem,
        VolumeError::BaselineUnavailable => CoreError::BaselineUnavailable,
        VolumeError::UnsupportedPlatform => CoreError::UnsupportedPlatform,
    }
}

fn check_elapsed(ms: u64) -> Result<u64, CoreError> {
    if ms > MAX_ELAPSED_MS {
        Err(CoreError::ClockError)
    } else {
        Ok(ms)
    }
}

fn check_wall_clock(
    current: Result<u64, CoreError>,
    prev_wall_ms: Option<u64>,
    mono_ms: u64,
    prev_mono_ms: u64,
) -> Result<u64, ()> {
    let (Some(prev_wall), Ok(curr_wall)) = (prev_wall_ms, current) else {
        return Err(());
    };
    let wall_delta = i128::from(curr_wall) - i128::from(prev_wall);
    let mono_delta = i128::from(mono_ms) - i128::from(prev_mono_ms);
    if (wall_delta - mono_delta).abs() > i128::from(MAX_WALL_DRIFT_MS) {
        Err(())
    } else {
        Ok(curr_wall)
    }
}

/// Receives every raw observation as it is pushed, including the baseline and `null` markers.
///
/// The `SessionResult` returned by the recording call remains the authoritative result.
pub trait SampleObserver {
    fn on_sample(&mut self, sample: &RawSample);
}

struct NoObserver;

impl SampleObserver for NoObserver {
    fn on_sample(&mut self, _sample: &RawSample) {}
}

fn push_sample(
    samples: &mut Vec<RawSample>,
    sample: RawSample,
    observer: &mut dyn SampleObserver,
) -> Result<(), CoreError> {
    if samples.len() >= MAX_SAMPLES {
        return Err(CoreError::SampleLimitExceeded);
    }
    samples.push(sample);
    observer.on_sample(&sample);
    Ok(())
}

/// Runs a bounded, read-only, single-volume recording using injected clock and volume sources.
///
/// Cancellation aborts the session and returns `Err(CoreError::Cancelled)`.
pub fn record_session(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
) -> Result<SessionResult, CoreError> {
    let mut observer = NoObserver;
    record_session_with_observer(
        duration_secs,
        clock,
        provider,
        cancel,
        &NoStop,
        &mut observer,
    )
}

/// Runs a bounded, read-only, single-volume recording supporting both abort (`cancel`)
/// and early finish (`stop`).
///
/// - On `cancel`, returns `Err(CoreError::Cancelled)` and discards collected observations.
/// - On `stop`, takes one final observation immediately through the normal read path,
///   appends it, and finishes normally. `incomplete` still means only that some sample
///   is `null`.
/// - If wall-clock progress and monotonic progress differ by more than 2 sample intervals,
///   or if `wall_ms()` returns an error, appends a `null` end marker and stops.
pub fn record_session_with_stop(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
) -> Result<SessionResult, CoreError> {
    let mut observer = NoObserver;
    record_session_with_observer(duration_secs, clock, provider, cancel, stop, &mut observer)
}

/// Runs a bounded, read-only, single-volume recording while streaming each pushed sample
/// to `observer`.
///
/// The returned `SessionResult` remains the authoritative result.
pub fn record_session_with_observer(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
) -> Result<SessionResult, CoreError> {
    let mut no_status = NoStatusObserver;
    let doc = record_session_with_folders(
        duration_secs,
        clock,
        provider,
        cancel,
        stop,
        observer,
        &[],
        NoopScanner,
        ScanBudget::default(),
        Arc::new(|| 0),
        &mut no_status,
    )?;
    match doc {
        SessionDocument::V1(v1) => Ok(v1),
        SessionDocument::V2(_) | SessionDocument::V3(_) => Err(CoreError::InvalidSchema),
    }
}

struct NoStatusObserver;

impl ScanStatusObserver for NoStatusObserver {
    fn on_scan_state(&mut self, _active: bool, _finishing: bool) {}
}

struct NoopScanner;

impl FolderScanner for NoopScanner {
    fn scan_folder(
        &mut self,
        _path: &std::path::Path,
        _budget: ScanBudget,
        _cancel: &dyn Cancellation,
    ) -> Result<crate::folder::ScanOutcome, CoreError> {
        Ok(crate::folder::ScanOutcome::incomplete(0, 0, 0))
    }
}

/// Runs a bounded recording with optional watched folders on a separate scanner worker thread
/// using the legacy single-folder `FolderScanner` trait (returns v1 when empty, v2 otherwise).
#[allow(clippy::too_many_arguments)]
pub fn record_session_with_folders<S: FolderScanner>(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    folders: &[ValidatedFolder],
    scanner: S,
    scan_budget: ScanBudget,
    scan_clock_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError> {
    record_session_core(
        duration_secs,
        clock,
        provider,
        cancel,
        stop,
        observer,
        folders,
        |paths| FolderScheduler::spawn(paths, scanner, scan_budget, scan_clock_ms),
        false,
        scan_status,
    )
}

/// Runs a bounded recording with optional watched folders using a batch-deduplicating scanner.
///
/// - With `folders` empty, returns `SessionDocument::V1`.
/// - With 1..=8 `folders`, returns `SessionDocument::V3` (`allocated_unique`).
#[allow(clippy::too_many_arguments)]
pub fn record_session_with_folders_v3<S: BatchFolderScanner>(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    folders: &[ValidatedFolder],
    scanner: S,
    scan_budget: ScanBudget,
    scan_clock_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError> {
    record_session_core(
        duration_secs,
        clock,
        provider,
        cancel,
        stop,
        observer,
        folders,
        |paths| FolderScheduler::spawn_batch(paths, scanner, scan_budget, scan_clock_ms),
        true,
        scan_status,
    )
}

#[allow(clippy::too_many_arguments)]
fn record_session_core<F>(
    duration_secs: u64,
    clock: &mut dyn Clock,
    provider: &mut dyn VolumeProvider,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    folders: &[ValidatedFolder],
    spawn_scheduler: F,
    emit_v3: bool,
    scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError>
where
    F: FnOnce(Vec<std::path::PathBuf>) -> FolderScheduler,
{
    if !(MIN_RECORD_SECONDS..=MAX_RECORD_SECONDS).contains(&duration_secs) {
        return Err(CoreError::InvalidDuration);
    }
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }

    let baseline_res = provider.read_baseline();
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let baseline = baseline_res.map_err(map_volume_error)?;
    clock.reset();
    let mut prev_wall_ms = clock.wall_ms().ok();
    let mut prev_mono_ms = 0u64;
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }

    let end_ms = duration_secs
        .checked_mul(SAMPLE_INTERVAL_MS)
        .ok_or(CoreError::InvalidDuration)?;
    let capacity = usize::try_from(duration_secs)
        .unwrap_or(MAX_RECORD_SECONDS as usize)
        .saturating_add(2);
    let mut samples = Vec::with_capacity(capacity);
    push_sample(
        &mut samples,
        RawSample {
            elapsed_ms: 0,
            available_bytes: Some(baseline.available_bytes),
        },
        observer,
    )?;

    let mut last_elapsed_ms = 0u64;
    let mut next_deadline_ms = SAMPLE_INTERVAL_MS.min(end_ms);
    let wait_signal = StopOrCancel { cancel, stop };
    let mut min_bytes = baseline.available_bytes;
    let mut last_low_trigger_bytes = baseline.available_bytes;
    let mut abnormal_end = false;

    let mut scheduler = if folders.is_empty() {
        None
    } else {
        let paths = folders.iter().map(|f| f.path().to_path_buf()).collect();
        let mut sched = spawn_scheduler(paths);
        sched.trigger(scan_status);
        Some(sched)
    };

    loop {
        if let Some(sched) = scheduler.as_mut() {
            if let Err(err) = sched.poll_completed(scan_status) {
                sched.cancel_now();
                return Err(if cancel.is_cancelled() {
                    CoreError::Cancelled
                } else {
                    err
                });
            }
        }

        let mut early_stop = stop.is_stop_requested();
        if !early_stop {
            let interrupted = clock.wait_until(next_deadline_ms, &wait_signal)?;
            if cancel.is_cancelled() {
                if let Some(sched) = scheduler.as_mut() {
                    sched.cancel_now();
                }
                return Err(CoreError::Cancelled);
            }
            if interrupted || stop.is_stop_requested() {
                early_stop = true;
            }
        } else if cancel.is_cancelled() {
            if let Some(sched) = scheduler.as_mut() {
                sched.cancel_now();
            }
            return Err(CoreError::Cancelled);
        }

        if early_stop {
            let current_ms = check_elapsed(clock.now_ms()?)?;
            if current_ms <= last_elapsed_ms {
                let next_ms = last_elapsed_ms
                    .checked_add(1)
                    .ok_or(CoreError::ClockError)?;
                if next_ms > MAX_ELAPSED_MS {
                    return Err(CoreError::ClockError);
                }
                if clock.wait_until(next_ms, cancel)? {
                    if let Some(sched) = scheduler.as_mut() {
                        sched.cancel_now();
                    }
                    return Err(CoreError::Cancelled);
                }
            }
            if cancel.is_cancelled() {
                if let Some(sched) = scheduler.as_mut() {
                    sched.cancel_now();
                }
                return Err(CoreError::Cancelled);
            }
        }

        let wake_ms = check_elapsed(clock.now_ms()?)?;
        match check_wall_clock(clock.wall_ms(), prev_wall_ms, wake_ms, prev_mono_ms) {
            Ok(curr_wall) => {
                prev_wall_ms = Some(curr_wall);
                prev_mono_ms = wake_ms;
            }
            Err(()) => {
                if wake_ms <= last_elapsed_ms {
                    return Err(CoreError::ClockError);
                }
                push_sample(
                    &mut samples,
                    RawSample {
                        elapsed_ms: wake_ms,
                        available_bytes: None,
                    },
                    observer,
                )?;
                last_elapsed_ms = wake_ms;
                abnormal_end = true;
                break;
            }
        }

        let miss_threshold = next_deadline_ms
            .checked_add(SAMPLE_INTERVAL_MS)
            .ok_or(CoreError::ClockError)?;
        let mut emitted_missed = false;
        if wake_ms >= miss_threshold && next_deadline_ms > last_elapsed_ms {
            push_sample(
                &mut samples,
                RawSample {
                    elapsed_ms: next_deadline_ms,
                    available_bytes: None,
                },
                observer,
            )?;
            last_elapsed_ms = next_deadline_ms;
            emitted_missed = true;
        }

        if cancel.is_cancelled() {
            if let Some(sched) = scheduler.as_mut() {
                sched.cancel_now();
            }
            return Err(CoreError::Cancelled);
        }
        let read_outcome = provider.read_sample(&baseline.volume_id);
        if cancel.is_cancelled() {
            if let Some(sched) = scheduler.as_mut() {
                sched.cancel_now();
            }
            return Err(CoreError::Cancelled);
        }

        let sample_ms = check_elapsed(clock.now_ms()?)?;
        let fatal_read_error = matches!(
            read_outcome,
            Err(SampleReadError::IdentityChanged | SampleReadError::DriveLost)
        );
        if !fatal_read_error {
            match check_wall_clock(clock.wall_ms(), prev_wall_ms, sample_ms, prev_mono_ms) {
                Ok(curr_wall) => {
                    prev_wall_ms = Some(curr_wall);
                    prev_mono_ms = sample_ms;
                }
                Err(()) => {
                    if sample_ms <= last_elapsed_ms {
                        return Err(CoreError::ClockError);
                    }
                    push_sample(
                        &mut samples,
                        RawSample {
                            elapsed_ms: sample_ms,
                            available_bytes: None,
                        },
                        observer,
                    )?;
                    last_elapsed_ms = sample_ms;
                    abnormal_end = true;
                    break;
                }
            }
        }

        if early_stop && sample_ms == last_elapsed_ms && samples.len() >= MIN_SAMPLES {
            break;
        }

        if !emitted_missed
            && !early_stop
            && !fatal_read_error
            && next_deadline_ms < end_ms
            && sample_ms > miss_threshold
            && miss_threshold > last_elapsed_ms
        {
            push_sample(
                &mut samples,
                RawSample {
                    elapsed_ms: miss_threshold,
                    available_bytes: None,
                },
                observer,
            )?;
            last_elapsed_ms = miss_threshold;
        }

        if sample_ms <= last_elapsed_ms {
            return Err(CoreError::ClockError);
        }

        match read_outcome {
            Ok(available_bytes) => {
                push_sample(
                    &mut samples,
                    RawSample {
                        elapsed_ms: sample_ms,
                        available_bytes: Some(available_bytes),
                    },
                    observer,
                )?;
                last_elapsed_ms = sample_ms;
                if available_bytes < min_bytes {
                    min_bytes = available_bytes;
                }
                if let Some(sched) = scheduler.as_mut() {
                    if let Err(err) = sched.poll_completed(scan_status) {
                        sched.cancel_now();
                        return Err(if cancel.is_cancelled() {
                            CoreError::Cancelled
                        } else {
                            err
                        });
                    }
                    if !sched.is_in_flight()
                        && last_low_trigger_bytes.saturating_sub(min_bytes)
                            >= LOW_POINT_SCAN_DROP_BYTES
                    {
                        last_low_trigger_bytes = min_bytes;
                        sched.trigger(scan_status);
                    }
                }
            }
            Err(SampleReadError::TransientFailure) => {
                push_sample(
                    &mut samples,
                    RawSample {
                        elapsed_ms: sample_ms,
                        available_bytes: None,
                    },
                    observer,
                )?;
                last_elapsed_ms = sample_ms;
            }
            Err(SampleReadError::IdentityChanged | SampleReadError::DriveLost) => {
                push_sample(
                    &mut samples,
                    RawSample {
                        elapsed_ms: sample_ms,
                        available_bytes: None,
                    },
                    observer,
                )?;
                last_elapsed_ms = sample_ms;
                abnormal_end = true;
                break;
            }
        }

        if early_stop || sample_ms >= end_ms {
            break;
        }

        let next_slot = (sample_ms / SAMPLE_INTERVAL_MS)
            .checked_add(1)
            .ok_or(CoreError::ClockError)?;
        let next_slot_ms = next_slot
            .checked_mul(SAMPLE_INTERVAL_MS)
            .ok_or(CoreError::ClockError)?;
        next_deadline_ms = next_slot_ms.min(end_ms);
    }

    match scheduler {
        None => {
            let v1 = compute_session(SessionInput {
                version: SCHEMA_VERSION,
                samples,
            })?;
            Ok(SessionDocument::V1(v1))
        }
        Some(sched) => {
            let (all_obs, watched_allocated_bytes) = if abnormal_end {
                sched.abort_and_append_incomplete(last_elapsed_ms, scan_status)
            } else {
                sched.finish(cancel, last_elapsed_ms, scan_status)?
            };
            let folder_inputs = folders
                .iter()
                .zip(all_obs)
                .map(|(f, observations)| FolderInput {
                    label: f.label.clone(),
                    observations,
                })
                .collect();
            if emit_v3 {
                let v3 = compute_session_v3(SessionInputV3 {
                    version: SCHEMA_VERSION_V3,
                    folder_metric: FOLDER_METRIC_ALLOCATED_UNIQUE.to_string(),
                    samples,
                    folders: folder_inputs,
                    watched_allocated_bytes,
                })?;
                Ok(SessionDocument::V3(v3))
            } else {
                let v2 = compute_session_v2(SessionInputV2 {
                    version: SCHEMA_VERSION_V2,
                    samples,
                    folders: folder_inputs,
                })?;
                Ok(SessionDocument::V2(v2))
            }
        }
    }
}
