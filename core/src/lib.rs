#![deny(unsafe_code)]

//! Core library for WhatGrew v1/v2 session replay and read-only volume/folder recording.
//!
//! The measurement state machine, replay codec, and iterative folder scanner are portable.
//! Native Windows disk-space and volume-identity calls are isolated under `platform::windows`.

pub mod activity;
pub mod error;
pub mod folder;
pub mod json;
pub mod measure;
pub mod model;
pub mod platform;
pub mod recognition;
pub mod record;
pub mod snapshot;

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub use crate::activity::{
    aggregate_activity, can_reveal_on_current_platform, classify_storage_category,
    filetime_to_unix_ms, folder_display_label, normalize_relative_path, sanitize_display_label,
    unix_timespec_to_ms, ActivityAggregator, ActivityBucket, ActivityBudget, ActivityCategory,
    ActivityEntryKind, ActivityFilter, ActivityObservation, ActivityProgress, ActivityResult,
    ActivityRootInfo, ActivityRow, ActivitySkips, ActivityStatus, ActivityStopReason,
    ActivityWindow, KnownAppAnchors, ProgressThrottle, RevealCandidate, TimeWindowPreset,
    CATEGORY_ARCHIVES, CATEGORY_HUGGINGFACE_CACHE, CATEGORY_NODE_MODULES, CATEGORY_OLLAMA_MODELS,
    CATEGORY_OTHER, CATEGORY_VIDEO, CATEGORY_XCODE_DERIVED_DATA, DEFAULT_ACTIVITY_LIMIT,
    MAX_ACTIVITY_LIMIT,
};

pub use crate::error::CoreError;
pub use crate::folder::{
    classify_entry, is_cloud_only_attributes, is_cloud_reparse_tag, scan_batch_with_fs,
    validate_folders_for_drive, validate_watched_folders, AllocatedBatchScanner, AttrSource,
    BatchDedupState, BatchFolderScanner, DedupError, DirEntryMeta, DirReadError, EntryInfo,
    EntryKind, FileIdentity, FileProbeError, FolderFs, FolderScanner, FsFolderScanner,
    LocalFileProbe, RootProbeError, ScanBatchOutcome, ScanBudget, ScanOutcome, ScanStatusObserver,
    ValidatedFolder,
};
pub use crate::json::{
    parse_session_document, parse_session_input, serialize_session_document,
    serialize_session_input_document, serialize_session_result, serialize_session_result_v2,
    serialize_session_result_v3,
};
pub use crate::measure::{
    build_session_view, compute_session, compute_session_document, compute_session_v2,
    compute_session_v3, compute_summary, compute_summary_v2, compute_summary_v3,
};
pub use crate::model::{
    parse_record_seconds, validate_folder_label, ComputedSample, DriveLetter, FolderInput,
    FolderObservation, FolderSummary, RawSample, RecordingTarget, SessionDocument, SessionInput,
    SessionInputDocument, SessionInputV2, SessionInputV3, SessionResult, SessionResultV2,
    SessionResultV3, SessionSummary, SessionSummaryV2, SessionSummaryV3, SessionView, VolumeId,
    FOLDER_METRIC_ALLOCATED_UNIQUE, LOW_POINT_SCAN_DROP_BYTES, MAX_DEDUP_IDENTITIES,
    MAX_ELAPSED_MS, MAX_FOLDERS, MAX_FOLDER_LABEL_CHARS, MAX_RECORD_SECONDS, MAX_REPLAY_BYTES,
    MAX_SAMPLES, MAX_SCAN_DEPTH, MAX_SCAN_DURATION_MS, MAX_SCAN_ENTRIES, MIN_RECORD_SECONDS,
    MIN_SAMPLES, SAMPLE_INTERVAL_MS, SCAN_CANCEL_CHECK_INTERVAL, SCHEMA_VERSION, SCHEMA_VERSION_V2,
    SCHEMA_VERSION_V3,
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use crate::platform::SignalCancelGuard;
pub use crate::platform::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path,
};
#[cfg(windows)]
pub use crate::platform::{ConsoleCtrlGuard, Win32FolderFs};
pub use crate::recognition::{
    classify_with_rules, RecognitionPlatform, CATEGORY_ANDROID_SDK_CACHE, CATEGORY_CARGO_REGISTRY,
    CATEGORY_GRADLE_CACHES, CATEGORY_LM_STUDIO_MODELS, CATEGORY_MAVEN_REPOSITORY,
    CATEGORY_MODEL_WEIGHTS, CATEGORY_NPM_CACHE, CATEGORY_PIP_CACHE, CATEGORY_PNPM_STORE,
    CATEGORY_STEAM_LIBRARY,
};
pub use crate::record::{
    record_session, record_session_with_folders, record_session_with_folders_v3,
    record_session_with_observer, record_session_with_stop, CancelToken, Cancellation, Clock,
    ExpectingVolumeProvider, MonotonicClock, SampleObserver, SampleReadError, StopSignal,
    StopToken, ThreadedVolumeProvider, VolumeError, VolumeProvider, VolumeReading,
    DEFAULT_PROBE_TIMEOUT,
};
pub use crate::snapshot::{
    scan_snapshot_with_fs, SnapshotFailureReason, SnapshotMeasurement, SnapshotProgress,
    VolumeSpaceReading, SNAPSHOT_ALLOCATION_METRIC, SNAPSHOT_POLICY_VERSION,
    SNAPSHOT_SCHEMA_VERSION,
};

fn read_bounded_regular_file(path: &Path) -> Result<Vec<u8>, CoreError> {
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
    Ok(bytes)
}

/// Reads, validates, and replays a v1 session JSON file without querying OS disk stats.
pub fn replay_file(path: &Path) -> Result<SessionResult, CoreError> {
    let bytes = read_bounded_regular_file(path)?;
    replay_bytes(&bytes)
}

/// Validates and replays a v1 session JSON byte slice without performing filesystem I/O.
pub fn replay_bytes(bytes: &[u8]) -> Result<SessionResult, CoreError> {
    let input = parse_session_input(bytes)?;
    compute_session(input)
}

/// Reads, validates, and replays either a v1 or v2 session JSON file.
pub fn replay_file_any(path: &Path) -> Result<SessionDocument, CoreError> {
    let bytes = read_bounded_regular_file(path)?;
    replay_bytes_any(&bytes)
}

/// Validates and replays either a v1 or v2 session JSON byte slice.
pub fn replay_bytes_any(bytes: &[u8]) -> Result<SessionDocument, CoreError> {
    let input = parse_session_document(bytes)?;
    compute_session_document(input)
}
