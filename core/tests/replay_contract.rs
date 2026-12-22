use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use whatgrew::{
    build_session_view, replay_bytes, replay_file, serialize_session_result, CoreError,
    SessionSummary, MAX_ELAPSED_MS, MAX_REPLAY_BYTES, MAX_SAMPLES,
};

fn contracts_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../contracts")
}

fn temp_file_path(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "whatgrew core test {}-{}-{name}",
        std::process::id(),
        nanos
    ))
}

#[test]
fn replays_contract_export_fixture_exactly() {
    let dir = contracts_dir();
    let input_path = dir.join("export.input.json");
    let expected_summary_raw = fs::read_to_string(dir.join("export.summary.json")).unwrap();

    let result = replay_file(&input_path).unwrap();
    assert_eq!(result.version, 1);
    assert_eq!(result.samples.len(), 25);
    assert_eq!(
        result.summary,
        SessionSummary {
            peak_bytes: 24_000_000_000,
            peak_at_ms: 540_000,
            net_bytes: Some(3_000_000_000),
            returned_bytes: Some(21_000_000_000),
            incomplete: false,
        }
    );

    let serialized = serialize_session_result(&result);
    let compact_expected_summary: String = expected_summary_raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        serialized.contains(&format!("\"summary\":{compact_expected_summary}")),
        "serialized summary did not match contract fixture"
    );

    let view = build_session_view(&result.samples).unwrap();
    assert_eq!(view.start_bytes, 40_000_000_000);
    assert_eq!(view.minimum_bytes, 16_000_000_000);
    assert_eq!(view.end_bytes, Some(37_000_000_000));
    assert_eq!(view.samples[18].change_bytes, Some(24_000_000_000));
    assert_eq!(view.samples[24].change_bytes, Some(3_000_000_000));
}

#[test]
fn replays_file_with_spaces_and_redacts_errors() {
    let path = temp_file_path("secret_marker_name.json");
    fs::write(
        &path,
        r#"{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"40"},{"elapsed_ms":1,"available_bytes":"16"}]}"#,
    )
    .unwrap();
    let result = replay_file(&path).unwrap();
    assert_eq!(result.summary.peak_bytes, 24);
    assert_eq!(result.summary.peak_at_ms, 1);
    assert_eq!(result.summary.net_bytes, Some(24));
    assert_eq!(result.summary.returned_bytes, Some(0));
    assert!(!result.summary.incomplete);

    fs::write(&path, r#"{"version":1,"secret_marker_field":"value"}"#).unwrap();
    let err = replay_file(&path).unwrap_err();
    assert_eq!(err, CoreError::InvalidSchema);
    let msg = err.to_string();
    assert!(!msg.contains("secret_marker"));
    assert!(!msg.contains("whatgrew core test"));

    let _ = fs::remove_file(&path);

    let missing_err = replay_file(&path).unwrap_err();
    assert_eq!(missing_err, CoreError::InputUnreadable);
    assert!(!missing_err.to_string().contains("secret_marker"));
}

#[test]
fn rejects_directory_and_oversized_file_without_leaking_path() {
    let dir_err = replay_file(&contracts_dir()).unwrap_err();
    assert_eq!(dir_err, CoreError::InputUnreadable);
    assert!(!dir_err.to_string().contains("contracts"));

    let path = temp_file_path("oversized.json");
    let oversized = vec![b' '; MAX_REPLAY_BYTES + 1];
    fs::write(&path, &oversized).unwrap();
    let size_err = replay_file(&path).unwrap_err();
    let _ = fs::remove_file(&path);
    assert_eq!(size_err, CoreError::InputTooLarge);
    assert!(!size_err.to_string().contains("oversized"));
}

#[test]
fn rejects_null_device() {
    #[cfg(windows)]
    let path = Path::new("NUL");
    #[cfg(not(windows))]
    let path = Path::new("/dev/null");

    assert_eq!(replay_file(path), Err(CoreError::InputUnreadable));
}

#[test]
fn accepts_max_safe_timestamp_and_max_sample_count() {
    let boundary = format!(
        "{{\"version\":1,\"samples\":[{{\"elapsed_ms\":0,\"available_bytes\":\"18446744073709551615\"}},{{\"elapsed_ms\":{MAX_ELAPSED_MS},\"available_bytes\":\"18446744073709551614\"}}]}}"
    );
    let res = replay_bytes(boundary.as_bytes()).unwrap();
    assert_eq!(res.summary.peak_bytes, 1);
    assert_eq!(res.summary.peak_at_ms, MAX_ELAPSED_MS);
    assert_eq!(res.summary.net_bytes, Some(1));
    assert_eq!(res.summary.returned_bytes, Some(0));

    let mut max_samples = String::from("{\"version\":1,\"samples\":[");
    for i in 0..MAX_SAMPLES {
        if i > 0 {
            max_samples.push(',');
        }
        let _ = write!(
            max_samples,
            "{{\"elapsed_ms\":{i},\"available_bytes\":\"100\"}}"
        );
    }
    max_samples.push_str("]}");
    assert!(max_samples.len() <= MAX_REPLAY_BYTES);
    let many_res = replay_bytes(max_samples.as_bytes()).unwrap();
    assert_eq!(many_res.samples.len(), MAX_SAMPLES);
    assert!(!many_res.summary.incomplete);
}
