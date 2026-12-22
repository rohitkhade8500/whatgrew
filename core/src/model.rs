use std::fmt;

use crate::error::CoreError;

/// Session wire format version for M1.
pub const SCHEMA_VERSION: u64 = 1;

/// Maximum accepted replay input size in bytes (2 MiB).
pub const MAX_REPLAY_BYTES: usize = 2 * 1024 * 1024;

/// Minimum number of samples required in a valid v1 session.
pub const MIN_SAMPLES: usize = 2;

/// Maximum number of samples accepted in a valid v1 session.
pub const MAX_SAMPLES: usize = 10_000;

/// Maximum accepted elapsed milliseconds (`2^53 - 1`, JavaScript safe integer max).
pub const MAX_ELAPSED_MS: u64 = 9_007_199_254_740_991;

/// Minimum live recording duration in seconds.
pub const MIN_RECORD_SECONDS: u64 = 1;

/// Maximum live recording duration in seconds.
pub const MAX_RECORD_SECONDS: u64 = 300;

/// Provisional active volume sampling interval in milliseconds.
pub const SAMPLE_INTERVAL_MS: u64 = 1_000;

/// Raw session input matching the v1 wire schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInput {
    pub version: u64,
    pub samples: Vec<RawSample>,
}

/// One timestamped caller-available byte observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawSample {
    pub elapsed_ms: u64,
    pub available_bytes: Option<u64>,
}

/// Computed session summary using exact integer byte arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub peak_bytes: u64,
    pub peak_at_ms: u64,
    pub net_bytes: Option<i128>,
    pub returned_bytes: Option<u64>,
    pub incomplete: bool,
}

/// Validated v1 session result ready for JSON serialization or in-process use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionResult {
    pub version: u64,
    pub samples: Vec<RawSample>,
    pub summary: SessionSummary,
}

/// Sample enriched with its signed byte change relative to the baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComputedSample {
    pub elapsed_ms: u64,
    pub available_bytes: Option<u64>,
    pub change_bytes: Option<i128>,
}

/// Rich in-process session view for desktop integration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub version: u64,
    pub start_bytes: u64,
    pub minimum_bytes: u64,
    pub end_bytes: Option<u64>,
    pub samples: Vec<ComputedSample>,
    pub summary: SessionSummary,
}

/// Validated Windows drive letter normalized to uppercase ASCII (`A`..=`Z`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DriveLetter(u8);

impl DriveLetter {
    /// Parses strictly `<ASCII letter>:` and rejects paths, shares, and whitespace.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let bytes = raw.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            Ok(Self(bytes[0].to_ascii_uppercase()))
        } else {
            Err(CoreError::InvalidDrive)
        }
    }

    /// Returns the uppercase ASCII drive letter byte.
    pub const fn as_ascii_upper(self) -> u8 {
        self.0
    }
}

impl fmt::Debug for DriveLetter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DriveLetter(<redacted>)")
    }
}

/// Opaque local volume identity used strictly for internal equality checks.
///
/// Intentionally omits `Display` and redacts `Debug` so raw device/GUID strings
/// cannot leak into logs or error messages.
#[derive(Clone, PartialEq, Eq)]
pub struct VolumeId {
    canonical: String,
}

impl VolumeId {
    /// Constructs a redacted volume identity if the string is non-empty and has no NUL bytes.
    pub fn new(raw: impl Into<String>) -> Option<Self> {
        let value = raw.into();
        if value.is_empty() || value.contains('\0') {
            return None;
        }
        Some(Self {
            canonical: value.to_ascii_lowercase(),
        })
    }
}

impl fmt::Debug for VolumeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VolumeId(<redacted>)")
    }
}

/// Parses a strictly canonical decimal duration in `1..=300` seconds.
pub fn parse_record_seconds(raw: &str) -> Result<u64, CoreError> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(CoreError::InvalidDuration);
    }
    let mut value: u64 = 0;
    for &b in bytes {
        value = value
            .checked_mul(10)
            .and_then(|acc| acc.checked_add(u64::from(b - b'0')))
            .ok_or(CoreError::InvalidDuration)?;
        if value > MAX_RECORD_SECONDS {
            return Err(CoreError::InvalidDuration);
        }
    }
    if !(MIN_RECORD_SECONDS..=MAX_RECORD_SECONDS).contains(&value) {
        return Err(CoreError::InvalidDuration);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_letter_accepts_only_letter_colon() {
        assert_eq!(DriveLetter::parse("c:").unwrap().as_ascii_upper(), b'C');
        assert_eq!(DriveLetter::parse("D:").unwrap().as_ascii_upper(), b'D');

        for bad in [
            "",
            "C",
            "C:\\",
            "C:/",
            "C:\\temp",
            "\\\\server\\share",
            "\\\\?\\C:\\",
            "1:",
            ":",
            "C::",
            " C:",
            "C: ",
            "CD:",
            "é:",
        ] {
            assert_eq!(DriveLetter::parse(bad), Err(CoreError::InvalidDrive));
        }
    }

    #[test]
    fn volume_id_and_drive_letter_redact_debug() {
        let id = VolumeId::new(r"\\?\Volume{00000000-0000-0000-0000-000000000001}\").unwrap();
        let dbg = format!("{id:?}");
        assert!(!dbg.contains("00000000"));
        assert!(!dbg.contains("Volume{"));

        let drive = DriveLetter::parse("Z:").unwrap();
        assert!(!format!("{drive:?}").contains('Z'));
    }

    #[test]
    fn volume_id_compares_ascii_case_insensitively() {
        let a = VolumeId::new(r"\\?\Volume{AABB}\").unwrap();
        let b = VolumeId::new(r"\\?\volume{aabb}\").unwrap();
        let c = VolumeId::new(r"\\?\Volume{AABC}\").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(VolumeId::new("").is_none());
        assert!(VolumeId::new("a\0b").is_none());
    }

    #[test]
    fn record_seconds_enforces_range_and_canonical_digits() {
        assert_eq!(parse_record_seconds("1"), Ok(1));
        assert_eq!(parse_record_seconds("15"), Ok(15));
        assert_eq!(parse_record_seconds("300"), Ok(300));

        for bad in [
            "", "0", "01", "015", "301", "-1", "+15", "15.0", "1e1", " 15", "15 ", "abc",
        ] {
            assert_eq!(parse_record_seconds(bad), Err(CoreError::InvalidDuration));
        }
    }
}
