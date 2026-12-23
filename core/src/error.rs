use std::fmt;

/// Typed, privacy-safe errors produced by the WhatGrew core library and CLI.
///
/// Display messages are strictly static classifications and never include paths,
/// drive letters, volume identifiers, command lines, input fragments, or raw OS
/// error text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreError {
    InvalidArguments,
    InvalidDrive,
    InvalidVolumePath,
    InvalidDuration,
    InputTooLarge,
    InputUnreadable,
    InvalidJson,
    InvalidSchema,
    InvalidTimestamp,
    InvalidBytes,
    MissingBaseline,
    NotFixedDrive,
    VolumeChanged,
    UnsupportedFilesystem,
    BaselineUnavailable,
    UnsupportedPlatform,
    Cancelled,
    ClockError,
    SampleLimitExceeded,
    OutputError,
    FolderNotOnDrive,
    FoldersOverlap,
    FolderUnreadable,
    TooManyFolders,
    InvalidTimeWindow,
    FutureTimeWindow,
    ActivityBusy,
    RevealUnavailable,
    RevealTargetChanged,
}

impl CoreError {
    /// Returns a short, static, privacy-safe classification string.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidArguments => "Invalid command arguments",
            Self::InvalidDrive => "Drive must be a local fixed drive letter followed by a colon",
            Self::InvalidVolumePath => "Volume target must be an absolute local path",
            Self::InvalidDuration => "Duration must be an integer from 1 through 300 seconds",
            Self::InputTooLarge => "Replay input exceeds the 2 MiB limit",
            Self::InputUnreadable => "Replay input could not be read",
            Self::InvalidJson => "Replay input is not valid UTF-8 JSON",
            Self::InvalidSchema => "Session input does not match schema version 1, 2, or 3",
            Self::InvalidTimestamp => "Sample timestamp is invalid or out of order",
            Self::InvalidBytes => "Sample byte count is invalid or out of u64 range",
            Self::MissingBaseline => "Baseline sample available bytes must not be null",
            Self::NotFixedDrive => "Target is not a local fixed drive",
            Self::VolumeChanged => "Selected volume changed; select it again",
            Self::UnsupportedFilesystem => "Target filesystem is not supported for local recording",
            Self::BaselineUnavailable => "Could not establish baseline volume observation",
            Self::UnsupportedPlatform => "Live recording is not supported on this platform",
            Self::Cancelled => "Recording cancelled",
            Self::ClockError => "Monotonic clock exceeded session bounds",
            Self::SampleLimitExceeded => "Recording exceeded maximum sample count",
            Self::OutputError => "Failed to write output",
            Self::FolderNotOnDrive => "Folder is not on the recorded drive",
            Self::FoldersOverlap => "Watched folders overlap",
            Self::FolderUnreadable => "Folder could not be read",
            Self::TooManyFolders => "Too many folders",
            Self::InvalidTimeWindow => "Time window start must be before end",
            Self::FutureTimeWindow => "Time window cannot end in the future",
            Self::ActivityBusy => "Another scan or recording is already running",
            Self::RevealUnavailable => "Show in folder is not supported on this platform",
            Self::RevealTargetChanged => "Item moved or changed; run the scan again",
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for CoreError {}
