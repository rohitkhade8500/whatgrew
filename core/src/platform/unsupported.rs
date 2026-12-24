use std::path::{Path, PathBuf};

use crate::activity::{
    ActivityBudget, ActivityProgress, ActivityResult, ActivityRootInfo, ActivityWindow,
    KnownAppAnchors, RevealCandidate,
};
use crate::error::CoreError;
use crate::folder::ScanStatusObserver;
use crate::model::{DriveLetter, RecordingTarget, SessionDocument, SessionResult, VolumeId};
use crate::record::{
    record_session, record_session_with_observer, record_session_with_stop, Cancellation,
    MonotonicClock, SampleObserver, SampleReadError, StopSignal, VolumeError, VolumeProvider,
    VolumeReading,
};

struct UnsupportedVolumeProvider;

impl VolumeProvider for UnsupportedVolumeProvider {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        Err(VolumeError::UnsupportedPlatform)
    }

    fn read_sample(&mut self, _expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        Err(SampleReadError::DriveLost)
    }
}

/// Returns an empty list on non-Windows platforms.
pub fn list_fixed_drives() -> Vec<DriveLetter> {
    Vec::new()
}

/// Returns `None` on non-Windows platforms.
pub fn drive_volume_id(_drive: DriveLetter) -> Option<VolumeId> {
    None
}

/// Returns `None` on non-Windows platforms.
pub fn volume_id_for_path(_path: &Path) -> Option<VolumeId> {
    None
}

/// Validates recording inputs and reports that live recording is unavailable on this OS.
pub fn record_drive(
    _drive: DriveLetter,
    duration_secs: u64,
    cancel: &dyn Cancellation,
) -> Result<SessionResult, CoreError> {
    let mut clock = MonotonicClock::new();
    let mut provider = UnsupportedVolumeProvider;
    record_session(duration_secs, &mut clock, &mut provider, cancel)
}

/// Validates recording inputs with early `Stop` and reports that live recording is unavailable.
pub fn record_drive_with_stop(
    _drive: DriveLetter,
    duration_secs: u64,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
) -> Result<SessionResult, CoreError> {
    let mut clock = MonotonicClock::new();
    let mut provider = UnsupportedVolumeProvider;
    record_session_with_stop(duration_secs, &mut clock, &mut provider, cancel, stop)
}

/// Validates recording inputs with early `Stop` and observer; reports unsupported platform.
pub fn record_drive_with_observer(
    _drive: DriveLetter,
    duration_secs: u64,
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
) -> Result<SessionResult, CoreError> {
    let mut clock = MonotonicClock::new();
    let mut provider = UnsupportedVolumeProvider;
    record_session_with_observer(
        duration_secs,
        &mut clock,
        &mut provider,
        cancel,
        stop,
        observer,
    )
}

/// Validates recording inputs with optional watched folders; reports unsupported platform.
#[allow(clippy::too_many_arguments)]
pub fn record_drive_with_folders(
    _drive: DriveLetter,
    duration_secs: u64,
    _folder_paths: &[PathBuf],
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    _scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError> {
    let mut clock = MonotonicClock::new();
    let mut provider = UnsupportedVolumeProvider;
    let v1 = record_session_with_observer(
        duration_secs,
        &mut clock,
        &mut provider,
        cancel,
        stop,
        observer,
    )?;
    Ok(SessionDocument::V1(v1))
}

pub fn probe_volume_target(_target: &RecordingTarget) -> Result<VolumeId, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}

pub fn target_volume_id(_target: &RecordingTarget) -> Option<VolumeId> {
    None
}

pub fn validate_folders_for_target(
    _target: &RecordingTarget,
    _raw_paths: &[PathBuf],
) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}

pub fn validate_folders_for_target_with_id(
    _target: &RecordingTarget,
    _expected_volume_id: &VolumeId,
    _raw_paths: &[PathBuf],
) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}

#[allow(clippy::too_many_arguments)]
pub fn record_target_with_folders_expecting(
    target: &RecordingTarget,
    _expected_volume_id: &VolumeId,
    duration_secs: u64,
    folder_paths: &[PathBuf],
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError> {
    record_target_with_folders(
        target,
        duration_secs,
        folder_paths,
        cancel,
        stop,
        observer,
        scan_status,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn record_target_with_folders(
    _target: &RecordingTarget,
    duration_secs: u64,
    _folder_paths: &[PathBuf],
    cancel: &dyn Cancellation,
    stop: &dyn StopSignal,
    observer: &mut dyn SampleObserver,
    _scan_status: &mut dyn ScanStatusObserver,
) -> Result<SessionDocument, CoreError> {
    let mut clock = MonotonicClock::new();
    let mut provider = UnsupportedVolumeProvider;
    let v1 = record_session_with_observer(
        duration_secs,
        &mut clock,
        &mut provider,
        cancel,
        stop,
        observer,
    )?;
    Ok(SessionDocument::V1(v1))
}

pub fn probe_activity_root(_path: &Path) -> Result<ActivityRootInfo, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}

#[allow(clippy::too_many_arguments)]
pub fn investigate_folder(
    _root: &ActivityRootInfo,
    _window: ActivityWindow,
    _limit: usize,
    _budget: ActivityBudget,
    _anchors: &KnownAppAnchors,
    _scan_id: u64,
    _cancel: &dyn Cancellation,
    _on_progress: &mut dyn FnMut(ActivityProgress),
) -> Result<ActivityResult, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}

pub fn reveal_verified_path(
    _root: &ActivityRootInfo,
    _candidate: &RevealCandidate,
) -> Result<(), CoreError> {
    Err(CoreError::RevealUnavailable)
}

pub fn probe_volume_space(_root: &ActivityRootInfo) -> Option<crate::snapshot::VolumeSpaceReading> {
    None
}

pub fn measure_folder_snapshot(
    _root: &ActivityRootInfo,
    _budget: crate::folder::ScanBudget,
    _cancel: &dyn Cancellation,
    _on_progress: &mut dyn FnMut(crate::snapshot::SnapshotProgress),
) -> Result<crate::snapshot::SnapshotMeasurement, CoreError> {
    Err(CoreError::UnsupportedPlatform)
}
