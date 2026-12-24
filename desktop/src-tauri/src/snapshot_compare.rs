//! Pure, exact signed comparison engine for manual folder snapshots.
//!
//! All `u64` byte counts travel as canonical decimal strings and are compared strictly
//! with `i128` arithmetic so values above `2^53` never lose precision.

use serde::Serialize;

/// Persisted metadata record for one manual folder snapshot (contains zero raw paths,
/// file names, file lists, file IDs, or contents).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SnapshotRecord {
    pub id: i64,
    pub scope_id: String,
    pub scope_label: String,
    pub root_token: String,
    pub volume_token: String,
    pub schema_version: u32,
    pub policy_version: u32,
    pub allocation_metric: String,
    pub started_ms: i64,
    pub finished_ms: i64,
    pub complete: bool,
    pub allocated_bytes: Option<String>,
    pub file_count: u64,
    pub entries_examined: u64,
    pub unreadable_dirs: u64,
    pub unreadable_files: u64,
    pub cloud_only_files: u64,
    pub skips_redirect: u64,
    pub skips_mount: u64,
    pub skips_other: u64,
    pub failure_reason: Option<String>,
    pub volume_available_bytes: Option<String>,
    pub volume_total_bytes: Option<String>,
    pub origin: String,
}

/// Reason why two snapshots cannot be compared numerically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncompatibilityCode {
    SameSnapshot,
    DifferentScope,
    RootChanged,
    VolumeChanged,
    SchemaMismatch,
    PolicyMismatch,
    MetricMismatch,
    PreviousIncomplete,
    CurrentIncomplete,
    MissingBytes,
}

impl IncompatibilityCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SameSnapshot => "same_snapshot",
            Self::DifferentScope => "different_scope",
            Self::RootChanged => "root_changed",
            Self::VolumeChanged => "volume_changed",
            Self::SchemaMismatch => "schema_mismatch",
            Self::PolicyMismatch => "policy_mismatch",
            Self::MetricMismatch => "metric_mismatch",
            Self::PreviousIncomplete => "previous_incomplete",
            Self::CurrentIncomplete => "current_incomplete",
            Self::MissingBytes => "missing_bytes",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::SameSnapshot => "Select two different snapshots to compare.",
            Self::DifferentScope => "These snapshots belong to different saved locations.",
            Self::RootChanged => {
                "The folder was replaced, renamed to a different directory, or its identity changed."
            }
            Self::VolumeChanged => "The underlying volume changed between snapshots.",
            Self::SchemaMismatch => "Snapshot format versions differ and cannot be compared.",
            Self::PolicyMismatch => "Exclusion or scan policies differ between snapshots.",
            Self::MetricMismatch => "Allocation metrics differ between snapshots.",
            Self::PreviousIncomplete => {
                "The earlier snapshot is incomplete and cannot be used as a measured baseline."
            }
            Self::CurrentIncomplete => {
                "The latest snapshot is incomplete, so no numeric change is shown."
            }
            Self::MissingBytes => "A required byte total is missing or invalid.",
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct IncompatibilityItem {
    pub code: &'static str,
    pub message: &'static str,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SnapshotComparison {
    pub comparable: bool,
    pub incompatibilities: Vec<IncompatibilityItem>,
    pub previous: SnapshotRecord,
    pub current: SnapshotRecord,
    pub folder_delta_bytes: Option<String>,
    pub folder_direction: Option<&'static str>,
    pub volume_used_previous_bytes: Option<String>,
    pub volume_used_current_bytes: Option<String>,
    pub volume_used_delta_bytes: Option<String>,
    pub volume_direction: Option<&'static str>,
    pub cloud_only_changed: bool,
    pub clock_moved_backwards: bool,
    pub elapsed_ms: i64,
}

/// Parses a strictly canonical decimal `u64` string (`0` or `[1-9][0-9]*`).
pub fn parse_canonical_u64(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.len() > 20 {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok()
}

fn direction_for_delta(delta: i128) -> &'static str {
    if delta > 0 {
        "increased"
    } else if delta < 0 {
        "decreased"
    } else {
        "unchanged"
    }
}

fn volume_used_from_record(rec: &SnapshotRecord) -> Option<u64> {
    let avail = parse_canonical_u64(rec.volume_available_bytes.as_deref()?)?;
    let total = parse_canonical_u64(rec.volume_total_bytes.as_deref()?)?;
    total.checked_sub(avail)
}

/// Compares `previous` and `current` strictly, suppressing numeric folder deltas whenever
/// identity, volume, schema, policy, metric, or completeness checks fail.
pub fn compare_snapshots(previous: SnapshotRecord, current: SnapshotRecord) -> SnapshotComparison {
    let mut reasons = Vec::new();
    let push_reason = |list: &mut Vec<IncompatibilityItem>, code: IncompatibilityCode| {
        list.push(IncompatibilityItem {
            code: code.as_str(),
            message: code.message(),
        });
    };

    if previous.id == current.id {
        push_reason(&mut reasons, IncompatibilityCode::SameSnapshot);
    }
    if previous.scope_id != current.scope_id {
        push_reason(&mut reasons, IncompatibilityCode::DifferentScope);
    }
    if previous.root_token != current.root_token {
        push_reason(&mut reasons, IncompatibilityCode::RootChanged);
    }
    if previous.volume_token != current.volume_token {
        push_reason(&mut reasons, IncompatibilityCode::VolumeChanged);
    }
    if previous.schema_version != current.schema_version {
        push_reason(&mut reasons, IncompatibilityCode::SchemaMismatch);
    }
    if previous.policy_version != current.policy_version {
        push_reason(&mut reasons, IncompatibilityCode::PolicyMismatch);
    }
    if previous.allocation_metric != current.allocation_metric {
        push_reason(&mut reasons, IncompatibilityCode::MetricMismatch);
    }
    if !previous.complete {
        push_reason(&mut reasons, IncompatibilityCode::PreviousIncomplete);
    }
    if !current.complete {
        push_reason(&mut reasons, IncompatibilityCode::CurrentIncomplete);
    }

    let prev_bytes = previous
        .allocated_bytes
        .as_deref()
        .and_then(parse_canonical_u64);
    let curr_bytes = current
        .allocated_bytes
        .as_deref()
        .and_then(parse_canonical_u64);
    if previous.complete && current.complete && (prev_bytes.is_none() || curr_bytes.is_none()) {
        push_reason(&mut reasons, IncompatibilityCode::MissingBytes);
    }

    let comparable = reasons.is_empty();
    let (folder_delta_bytes, folder_direction) = if comparable {
        match (prev_bytes, curr_bytes) {
            (Some(p), Some(c)) => {
                let delta = i128::from(c) - i128::from(p);
                (Some(delta.to_string()), Some(direction_for_delta(delta)))
            }
            _ => (None, None),
        }
    } else {
        (None, None)
    };

    // Volume-wide reading is computed strictly independently from folder allocation,
    // and only when both snapshots belong to the same volume token and carry valid readings.
    let vol_prev_used = volume_used_from_record(&previous);
    let vol_curr_used = volume_used_from_record(&current);
    let same_volume = previous.volume_token == current.volume_token;
    let (volume_used_delta_bytes, volume_direction) =
        match (same_volume, vol_prev_used, vol_curr_used) {
            (true, Some(vp), Some(vc)) => {
                let delta = i128::from(vc) - i128::from(vp);
                (Some(delta.to_string()), Some(direction_for_delta(delta)))
            }
            _ => (None, None),
        };

    let cloud_only_changed = previous.cloud_only_files != current.cloud_only_files;
    let clock_moved_backwards = current.finished_ms < previous.finished_ms;
    let elapsed_ms = current
        .finished_ms
        .saturating_sub(previous.finished_ms)
        .max(0);

    SnapshotComparison {
        comparable,
        incompatibilities: reasons,
        previous,
        current,
        folder_delta_bytes,
        folder_direction,
        volume_used_previous_bytes: vol_prev_used.map(|v| v.to_string()),
        volume_used_current_bytes: vol_curr_used.map(|v| v.to_string()),
        volume_used_delta_bytes,
        volume_direction,
        cloud_only_changed,
        clock_moved_backwards,
        elapsed_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(
        id: i64,
        bytes: Option<&str>,
        finished_ms: i64,
        vol_avail: Option<&str>,
        vol_total: Option<&str>,
    ) -> SnapshotRecord {
        SnapshotRecord {
            id,
            scope_id: "scope-1".to_string(),
            scope_label: "projects".to_string(),
            root_token: "aa".repeat(32),
            volume_token: "bb".repeat(32),
            schema_version: 1,
            policy_version: 1,
            allocation_metric: "allocated_unique_v1".to_string(),
            started_ms: finished_ms - 10,
            finished_ms,
            complete: bytes.is_some(),
            allocated_bytes: bytes.map(ToString::to_string),
            file_count: 10,
            entries_examined: 12,
            unreadable_dirs: 0,
            unreadable_files: 0,
            cloud_only_files: 0,
            skips_redirect: 0,
            skips_mount: 0,
            skips_other: 0,
            failure_reason: if bytes.is_some() {
                None
            } else {
                Some("unreadable_entries".to_string())
            },
            volume_available_bytes: vol_avail.map(ToString::to_string),
            volume_total_bytes: vol_total.map(ToString::to_string),
            origin: "manual".to_string(),
        }
    }

    #[test]
    fn h03_h04_h09_h10_h11_exact_signed_i128_comparisons() {
        // H03: 50,000,000,000 -> 50,010,000,000 = +10,000,000
        let h03 = compare_snapshots(
            sample_record(1, Some("50000000000"), 1000, None, None),
            sample_record(2, Some("50010000000"), 2000, None, None),
        );
        assert!(h03.comparable);
        assert_eq!(h03.folder_delta_bytes.as_deref(), Some("10000000"));
        assert_eq!(h03.folder_direction, Some("increased"));

        // H04: folder 8 GB -> 6 GB (-2 GB), volume used rises +1 GB independently.
        let h04 = compare_snapshots(
            sample_record(
                1,
                Some("8000000000"),
                1000,
                Some("50000000000"),
                Some("100000000000"),
            ),
            sample_record(
                2,
                Some("6000000000"),
                2000,
                Some("49000000000"),
                Some("100000000000"),
            ),
        );
        assert!(h04.comparable);
        assert_eq!(h04.folder_delta_bytes.as_deref(), Some("-2000000000"));
        assert_eq!(h04.folder_direction, Some("decreased"));
        assert_eq!(h04.volume_used_delta_bytes.as_deref(), Some("1000000000"));
        assert_eq!(h04.volume_direction, Some("increased"));

        // H09: precision beyond 2^53 (MAX_SAFE_INTEGER = 9,007,199,254,740,991)
        let h09 = compare_snapshots(
            sample_record(1, Some("9007199254740993"), 1000, None, None),
            sample_record(2, Some("9007199254740995"), 2000, None, None),
        );
        assert!(h09.comparable);
        assert_eq!(h09.folder_delta_bytes.as_deref(), Some("2"));

        // H10: reduction 12,000 -> 4,000 = -8,000
        let h10 = compare_snapshots(
            sample_record(1, Some("12000"), 1000, None, None),
            sample_record(2, Some("4000"), 2000, None, None),
        );
        assert!(h10.comparable);
        assert_eq!(h10.folder_delta_bytes.as_deref(), Some("-8000"));
        assert_eq!(h10.folder_direction, Some("decreased"));

        // H11: unchanged 4,000 -> 4,000 = 0
        let h11 = compare_snapshots(
            sample_record(1, Some("4000"), 1000, None, None),
            sample_record(2, Some("4000"), 2000, None, None),
        );
        assert!(h11.comparable);
        assert_eq!(h11.folder_delta_bytes.as_deref(), Some("0"));
        assert_eq!(h11.folder_direction, Some("unchanged"));
    }

    #[test]
    fn h05_mismatches_and_partial_scans_suppress_numeric_comparison() {
        let base = sample_record(1, Some("1000"), 1000, None, None);

        let mut replaced_root = sample_record(2, Some("2000"), 2000, None, None);
        replaced_root.root_token = "cc".repeat(32);
        let c1 = compare_snapshots(base.clone(), replaced_root);
        assert!(!c1.comparable);
        assert_eq!(c1.folder_delta_bytes, None);
        assert!(c1
            .incompatibilities
            .iter()
            .any(|i| i.code == "root_changed"));

        let mut diff_vol = sample_record(2, Some("2000"), 2000, None, None);
        diff_vol.volume_token = "dd".repeat(32);
        let c2 = compare_snapshots(base.clone(), diff_vol);
        assert!(!c2.comparable);
        assert!(c2
            .incompatibilities
            .iter()
            .any(|i| i.code == "volume_changed"));

        let mut diff_policy = sample_record(2, Some("2000"), 2000, None, None);
        diff_policy.policy_version = 2;
        let c3 = compare_snapshots(base.clone(), diff_policy);
        assert!(!c3.comparable);
        assert!(c3
            .incompatibilities
            .iter()
            .any(|i| i.code == "policy_mismatch"));

        let mut diff_metric = sample_record(2, Some("2000"), 2000, None, None);
        diff_metric.allocation_metric = "logical_bytes".to_string();
        let c4 = compare_snapshots(base.clone(), diff_metric);
        assert!(!c4.comparable);
        assert!(c4
            .incompatibilities
            .iter()
            .any(|i| i.code == "metric_mismatch"));

        let partial = sample_record(2, None, 2000, None, None);
        let c5 = compare_snapshots(base, partial);
        assert!(!c5.comparable);
        assert_eq!(c5.folder_delta_bytes, None);
        assert!(c5
            .incompatibilities
            .iter()
            .any(|i| i.code == "current_incomplete"));
    }

    #[test]
    fn parse_canonical_u64_rejects_malformed_strings() {
        assert_eq!(parse_canonical_u64("0"), Some(0));
        assert_eq!(parse_canonical_u64("18446744073709551615"), Some(u64::MAX));
        assert_eq!(parse_canonical_u64(""), None);
        assert_eq!(parse_canonical_u64("01"), None);
        assert_eq!(parse_canonical_u64("-1"), None);
        assert_eq!(parse_canonical_u64("+1"), None);
        assert_eq!(parse_canonical_u64("18446744073709551616"), None);
    }
}
