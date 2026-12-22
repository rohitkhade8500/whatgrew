#![deny(unsafe_code)]

//! Core library for WhatGrew v1 session replay and read-only volume recording.
//!
//! The measurement state machine and replay codec are portable across platforms.
//! Native Windows disk-space collection is isolated under `platform::windows`.

pub mod error;
pub mod json;
pub mod measure;
pub mod model;
pub mod platform;
pub mod record;

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub use crate::error::CoreError;
pub use crate::json::{parse_session_input, serialize_session_result};
pub use crate::measure::{build_session_view, compute_session, compute_summary};
pub use crate::model::{
    parse_record_seconds, ComputedSample, DriveLetter, RawSample, SessionInput, SessionResult,
    SessionSummary, SessionView, VolumeId, MAX_ELAPSED_MS, MAX_RECORD_SECONDS, MAX_REPLAY_BYTES,
    MAX_SAMPLES, MIN_RECORD_SECONDS, MIN_SAMPLES, SAMPLE_INTERVAL_MS, SCHEMA_VERSION,
};
#[cfg(windows)]
pub use crate::platform::ConsoleCtrlGuard;
pub use crate::platform::{
    list_fixed_drives, record_drive, record_drive_with_observer, record_drive_with_stop,
};
pub use crate::record::{
    record_session, record_session_with_observer, record_session_with_stop, CancelToken,
    Cancellation, Clock, MonotonicClock, SampleObserver, SampleReadError, StopSignal, StopToken,
    ThreadedVolumeProvider, VolumeError, VolumeProvider, VolumeReading, DEFAULT_PROBE_TIMEOUT,
};

/// Reads, validates, and replays a v1 session JSON file without querying OS disk stats.
///
/// Bounding reads with `take(MAX_REPLAY_BYTES + 1)` prevents oversized inputs from being
/// loaded into memory even when file metadata changes or the input is non-regular.
pub fn replay_file(path: &Path) -> Result<SessionResult, CoreError> {
    let file = File::open(path).map_err(|_| CoreError::InputUnreadable)?;
    let metadata = file.metadata().map_err(|_| CoreError::InputUnreadable)?;
    if !metadata.is_file() {
        return Err(CoreError::InputUnreadable);
    }

    let limit = u64::try_from(MAX_REPLAY_BYTES)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or(CoreError::InputTooLarge)?;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| CoreError::InputUnreadable)?;
    if bytes.len() > MAX_REPLAY_BYTES {
        return Err(CoreError::InputTooLarge);
    }

    replay_bytes(&bytes)
}

/// Validates and replays a v1 session JSON byte slice without performing filesystem I/O.
pub fn replay_bytes(bytes: &[u8]) -> Result<SessionResult, CoreError> {
    let input = parse_session_input(bytes)?;
    compute_session(input)
}
