use crate::error::CoreError;
use crate::model::{
    validate_folder_label, ComputedSample, FolderInput, FolderSummary, RawSample, SessionDocument,
    SessionInput, SessionInputDocument, SessionInputV2, SessionInputV3, SessionResult,
    SessionResultV2, SessionResultV3, SessionSummary, SessionSummaryV2, SessionSummaryV3,
    SessionView, FOLDER_METRIC_ALLOCATED_UNIQUE, MAX_ELAPSED_MS, MAX_FOLDERS, MAX_SAMPLES,
    MIN_SAMPLES, SCHEMA_VERSION, SCHEMA_VERSION_V2, SCHEMA_VERSION_V3,
};

/// Validates a raw v1 session input and computes its exact summary.
pub fn compute_session(input: SessionInput) -> Result<SessionResult, CoreError> {
    if input.version != SCHEMA_VERSION {
        return Err(CoreError::InvalidSchema);
    }
    let summary = compute_summary(&input.samples)?;
    Ok(SessionResult {
        version: SCHEMA_VERSION,
        samples: input.samples,
        summary,
    })
}

/// Validates a raw v2 session input and computes its exact summary including folder attribution.
pub fn compute_session_v2(input: SessionInputV2) -> Result<SessionResultV2, CoreError> {
    if input.version != SCHEMA_VERSION_V2 {
        return Err(CoreError::InvalidSchema);
    }
    let summary = compute_summary_v2(&input.samples, &input.folders)?;
    Ok(SessionResultV2 {
        version: SCHEMA_VERSION_V2,
        samples: input.samples,
        folders: input.folders,
        summary,
    })
}

/// Validates a raw v3 session input and computes its exact summary using union totals.
pub fn compute_session_v3(input: SessionInputV3) -> Result<SessionResultV3, CoreError> {
    if input.version != SCHEMA_VERSION_V3 || input.folder_metric != FOLDER_METRIC_ALLOCATED_UNIQUE {
        return Err(CoreError::InvalidSchema);
    }
    let summary = compute_summary_v3(
        &input.samples,
        &input.folders,
        &input.watched_allocated_bytes,
    )?;
    Ok(SessionResultV3 {
        version: SCHEMA_VERSION_V3,
        folder_metric: input.folder_metric,
        samples: input.samples,
        folders: input.folders,
        watched_allocated_bytes: input.watched_allocated_bytes,
        summary,
    })
}

/// Validates and computes a v1, v2, or v3 session document.
pub fn compute_session_document(input: SessionInputDocument) -> Result<SessionDocument, CoreError> {
    match input {
        SessionInputDocument::V1(v1) => Ok(SessionDocument::V1(compute_session(v1)?)),
        SessionInputDocument::V2(v2) => Ok(SessionDocument::V2(compute_session_v2(v2)?)),
        SessionInputDocument::V3(v3) => Ok(SessionDocument::V3(compute_session_v3(v3)?)),
    }
}

fn compute_folder_summaries(
    base: &SessionSummary,
    folders: &[FolderInput],
) -> Result<(Vec<FolderSummary>, bool, i128), CoreError> {
    if folders.is_empty() || folders.len() > MAX_FOLDERS {
        return Err(CoreError::InvalidSchema);
    }

    let peak_twice = i128::from(base.peak_at_ms) * 2;
    let mut folder_summaries = Vec::with_capacity(folders.len());
    let mut all_final_known = true;
    let mut final_sum: i128 = 0;

    for folder in folders {
        validate_folder_label(&folder.label)?;
        if folder.observations.is_empty() || folder.observations.len() > MAX_SAMPLES {
            return Err(CoreError::InvalidSchema);
        }

        let mut prev_finished: Option<u64> = None;
        let mut best_dist: Option<i128> = None;
        let mut best_peak_bytes: Option<u64> = None;

        for obs in &folder.observations {
            if obs.started_ms > MAX_ELAPSED_MS
                || obs.finished_ms > MAX_ELAPSED_MS
                || obs.started_ms > obs.finished_ms
            {
                return Err(CoreError::InvalidTimestamp);
            }
            if obs.files > MAX_ELAPSED_MS
                || obs.unreadable_dirs > MAX_ELAPSED_MS
                || obs.cloud_only_files > MAX_ELAPSED_MS
            {
                return Err(CoreError::InvalidSchema);
            }
            if let Some(prev) = prev_finished {
                if obs.started_ms < prev {
                    return Err(CoreError::InvalidTimestamp);
                }
            }
            prev_finished = Some(obs.finished_ms);

            if obs.complete != obs.bytes.is_some() {
                return Err(CoreError::InvalidSchema);
            }
            if obs.complete && obs.unreadable_dirs > 0 {
                return Err(CoreError::InvalidSchema);
            }

            if let Some(bytes) = obs.bytes {
                // Exact midpoint distance without rounding: |(started + finished) - 2 * peak_at|.
                let mid_twice = i128::from(obs.started_ms) + i128::from(obs.finished_ms);
                let dist = (mid_twice - peak_twice).abs();
                if best_dist.map_or(true, |curr| dist < curr) {
                    best_dist = Some(dist);
                    best_peak_bytes = Some(bytes);
                }
            }
        }

        let first_bytes = folder.observations[0].bytes;
        let last_bytes = folder.observations[folder.observations.len() - 1].bytes;
        let peak_change_bytes = match (first_bytes, best_peak_bytes) {
            (Some(first), Some(best)) => Some(i128::from(best) - i128::from(first)),
            _ => None,
        };
        let final_change_bytes = match (first_bytes, last_bytes) {
            (Some(first), Some(last)) => {
                let change = i128::from(last) - i128::from(first);
                final_sum += change;
                Some(change)
            }
            _ => {
                all_final_known = false;
                None
            }
        };

        folder_summaries.push(FolderSummary {
            peak_change_bytes,
            final_change_bytes,
        });
    }

    Ok((folder_summaries, all_final_known, final_sum))
}

/// Computes the exact v2 summary over validated volume samples and watched folder observations.
pub fn compute_summary_v2(
    samples: &[RawSample],
    folders: &[FolderInput],
) -> Result<SessionSummaryV2, CoreError> {
    let base = compute_summary(samples)?;
    let (folder_summaries, all_final_known, final_sum) = compute_folder_summaries(&base, folders)?;

    let unexplained_final_bytes = match (base.net_bytes, all_final_known) {
        (Some(net), true) => Some(net - final_sum),
        _ => None,
    };

    Ok(SessionSummaryV2 {
        peak_bytes: base.peak_bytes,
        peak_at_ms: base.peak_at_ms,
        net_bytes: base.net_bytes,
        returned_bytes: base.returned_bytes,
        incomplete: base.incomplete,
        folders: folder_summaries,
        unexplained_final_bytes,
    })
}

/// Computes the exact v3 summary using deduplicated per-batch union totals.
pub fn compute_summary_v3(
    samples: &[RawSample],
    folders: &[FolderInput],
    watched_allocated_bytes: &[Option<u64>],
) -> Result<SessionSummaryV3, CoreError> {
    let base = compute_summary(samples)?;
    let (folder_summaries, _, _) = compute_folder_summaries(&base, folders)?;

    let batch_count = watched_allocated_bytes.len();
    if batch_count == 0 || batch_count > MAX_SAMPLES {
        return Err(CoreError::InvalidSchema);
    }
    for folder in folders {
        if folder.observations.len() != batch_count {
            return Err(CoreError::InvalidSchema);
        }
    }

    for (batch_idx, &union_opt) in watched_allocated_bytes.iter().enumerate() {
        let any_incomplete = folders
            .iter()
            .any(|folder| !folder.observations[batch_idx].complete);
        if any_incomplete {
            if union_opt.is_some() {
                return Err(CoreError::InvalidSchema);
            }
            continue;
        }
        let Some(union_bytes) = union_opt else {
            return Err(CoreError::InvalidSchema);
        };
        let mut max_bytes: u128 = 0;
        let mut sum_bytes: u128 = 0;
        for folder in folders {
            let b = u128::from(
                folder.observations[batch_idx]
                    .bytes
                    .ok_or(CoreError::InvalidSchema)?,
            );
            if b > max_bytes {
                max_bytes = b;
            }
            sum_bytes = sum_bytes.checked_add(b).ok_or(CoreError::InvalidBytes)?;
        }
        let union_u128 = u128::from(union_bytes);
        if union_u128 < max_bytes || union_u128 > sum_bytes {
            return Err(CoreError::InvalidSchema);
        }
    }

    let watched_final_change_bytes = match (
        watched_allocated_bytes.first(),
        watched_allocated_bytes.last(),
    ) {
        (Some(Some(first)), Some(Some(last))) => Some(i128::from(*last) - i128::from(*first)),
        _ => None,
    };
    let unexplained_final_bytes = match (base.net_bytes, watched_final_change_bytes) {
        (Some(net), Some(watched)) => Some(net - watched),
        _ => None,
    };

    Ok(SessionSummaryV3 {
        peak_bytes: base.peak_bytes,
        peak_at_ms: base.peak_at_ms,
        net_bytes: base.net_bytes,
        returned_bytes: base.returned_bytes,
        incomplete: base.incomplete,
        folders: folder_summaries,
        watched_final_change_bytes,
        unexplained_final_bytes,
    })
}

/// Validates raw samples and builds the enriched in-process view with per-sample deltas.
pub fn build_session_view(samples: &[RawSample]) -> Result<SessionView, CoreError> {
    let summary = compute_summary(samples)?;
    let start_bytes = samples[0]
        .available_bytes
        .ok_or(CoreError::MissingBaseline)?;
    let mut minimum_bytes = start_bytes;
    let mut computed = Vec::with_capacity(samples.len());
    for sample in samples {
        let change_bytes = match sample.available_bytes {
            Some(avail) => {
                if avail < minimum_bytes {
                    minimum_bytes = avail;
                }
                Some(i128::from(start_bytes) - i128::from(avail))
            }
            None => None,
        };
        computed.push(ComputedSample {
            elapsed_ms: sample.elapsed_ms,
            available_bytes: sample.available_bytes,
            change_bytes,
        });
    }
    let end_bytes = samples.last().and_then(|s| s.available_bytes);
    Ok(SessionView {
        version: SCHEMA_VERSION,
        start_bytes,
        minimum_bytes,
        end_bytes,
        samples: computed,
        summary,
    })
}

/// Pure deterministic v1 calculation over validated raw observations.
///
/// Uses signed `i128` arithmetic for signed differences across the full `u64` range.
pub fn compute_summary(samples: &[RawSample]) -> Result<SessionSummary, CoreError> {
    if samples.len() < MIN_SAMPLES || samples.len() > MAX_SAMPLES {
        return Err(CoreError::InvalidSchema);
    }

    let first = samples[0];
    if first.elapsed_ms != 0 {
        return Err(CoreError::InvalidTimestamp);
    }
    let baseline = first.available_bytes.ok_or(CoreError::MissingBaseline)?;

    let mut previous_ms = 0u64;
    let mut minimum = baseline;
    let mut peak_at_ms = 0u64;
    let mut incomplete = false;

    for sample in &samples[1..] {
        if sample.elapsed_ms > MAX_ELAPSED_MS || sample.elapsed_ms <= previous_ms {
            return Err(CoreError::InvalidTimestamp);
        }
        previous_ms = sample.elapsed_ms;

        match sample.available_bytes {
            Some(available) => {
                // Strictly `<` keeps the earliest timestamp when tied.
                if available < minimum {
                    minimum = available;
                    peak_at_ms = sample.elapsed_ms;
                }
            }
            None => {
                incomplete = true;
            }
        }
    }

    let baseline_i = i128::from(baseline);
    let minimum_i = i128::from(minimum);
    let peak_bytes = u64::try_from(baseline_i - minimum_i).map_err(|_| CoreError::InvalidBytes)?;

    let end = samples[samples.len() - 1].available_bytes;
    let (net_bytes, returned_bytes) = match end {
        Some(final_avail) => {
            let final_i = i128::from(final_avail);
            let net = baseline_i - final_i;
            let returned =
                u64::try_from(final_i - minimum_i).map_err(|_| CoreError::InvalidBytes)?;
            (Some(net), Some(returned))
        }
        None => (None, None),
    };

    Ok(SessionSummary {
        peak_bytes,
        peak_at_ms,
        net_bytes,
        returned_bytes,
        incomplete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(pairs: &[(u64, Option<u64>)]) -> Vec<RawSample> {
        pairs
            .iter()
            .map(|&(elapsed_ms, available_bytes)| RawSample {
                elapsed_ms,
                available_bytes,
            })
            .collect()
    }

    #[test]
    fn tied_peak_keeps_earliest_and_allows_net_gain() {
        let input = SessionInput {
            version: 1,
            samples: samples(&[
                (0, Some(40)),
                (1_000, Some(16)),
                (2_000, Some(16)),
                (3_000, Some(42)),
            ]),
        };
        let result = compute_session(input).unwrap();
        assert_eq!(
            result.summary,
            SessionSummary {
                peak_bytes: 24,
                peak_at_ms: 1_000,
                net_bytes: Some(-2),
                returned_bytes: Some(26),
                incomplete: false,
            }
        );
        // peak == returned + net
        assert_eq!(
            i128::from(result.summary.peak_bytes),
            i128::from(result.summary.returned_bytes.unwrap()) + result.summary.net_bytes.unwrap()
        );
    }

    #[test]
    fn missing_intermediate_and_final_mark_incomplete() {
        let data = samples(&[
            (0, Some(40)),
            (1_000, None),
            (2_000, Some(28)),
            (3_000, None),
        ]);
        let summary = compute_summary(&data).unwrap();
        assert_eq!(
            summary,
            SessionSummary {
                peak_bytes: 12,
                peak_at_ms: 2_000,
                net_bytes: None,
                returned_bytes: None,
                incomplete: true,
            }
        );
    }

    #[test]
    fn recovered_after_gap_stays_incomplete() {
        let data = samples(&[(0, Some(0)), (1_000, None), (2_000, Some(1))]);
        let summary = compute_summary(&data).unwrap();
        assert_eq!(
            summary,
            SessionSummary {
                peak_bytes: 0,
                peak_at_ms: 0,
                net_bytes: Some(-1),
                returned_bytes: Some(1),
                incomplete: true,
            }
        );
    }

    #[test]
    fn flat_zero_and_u64_extremes_are_exact() {
        let flat = compute_summary(&samples(&[(0, Some(0)), (1_000, Some(0))])).unwrap();
        assert_eq!(
            flat,
            SessionSummary {
                peak_bytes: 0,
                peak_at_ms: 0,
                net_bytes: Some(0),
                returned_bytes: Some(0),
                incomplete: false,
            }
        );

        let full_swing = compute_summary(&samples(&[
            (0, Some(u64::MAX)),
            (1_000, Some(0)),
            (2_000, Some(u64::MAX)),
        ]))
        .unwrap();
        assert_eq!(
            full_swing,
            SessionSummary {
                peak_bytes: u64::MAX,
                peak_at_ms: 1_000,
                net_bytes: Some(0),
                returned_bytes: Some(u64::MAX),
                incomplete: false,
            }
        );

        let max_gain = compute_summary(&samples(&[(0, Some(0)), (1_000, Some(u64::MAX))])).unwrap();
        assert_eq!(max_gain.net_bytes, Some(-i128::from(u64::MAX)));
        assert_eq!(max_gain.returned_bytes, Some(u64::MAX));
        assert_eq!(max_gain.peak_bytes, 0);

        let one_byte = compute_summary(&samples(&[
            (0, Some(u64::MAX)),
            (1_000, Some(u64::MAX - 1)),
        ]))
        .unwrap();
        assert_eq!(one_byte.peak_bytes, 1);
        assert_eq!(one_byte.net_bytes, Some(1));
        assert_eq!(one_byte.returned_bytes, Some(0));
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert_eq!(
            compute_session(SessionInput {
                version: 2,
                samples: samples(&[(0, Some(10)), (1, Some(10))]),
            }),
            Err(CoreError::InvalidSchema)
        );
        assert_eq!(
            compute_summary(&samples(&[(0, Some(10))])),
            Err(CoreError::InvalidSchema)
        );
        assert_eq!(
            compute_summary(&samples(&[(0, None), (1, Some(10))])),
            Err(CoreError::MissingBaseline)
        );
        assert_eq!(
            compute_summary(&samples(&[(1, Some(10)), (2, Some(10))])),
            Err(CoreError::InvalidTimestamp)
        );
        assert_eq!(
            compute_summary(&samples(&[(0, Some(10)), (0, Some(9))])),
            Err(CoreError::InvalidTimestamp)
        );
        assert_eq!(
            compute_summary(&samples(&[(0, Some(10)), (2, Some(9)), (1, Some(8))])),
            Err(CoreError::InvalidTimestamp)
        );
        assert_eq!(
            compute_summary(&samples(&[(0, Some(10)), (MAX_ELAPSED_MS + 1, Some(9))])),
            Err(CoreError::InvalidTimestamp)
        );
    }

    #[test]
    fn session_view_computes_per_sample_signed_changes() {
        let view =
            build_session_view(&samples(&[(0, Some(100)), (1, None), (2, Some(125))])).unwrap();
        assert_eq!(view.start_bytes, 100);
        assert_eq!(view.minimum_bytes, 100);
        assert_eq!(view.end_bytes, Some(125));
        assert_eq!(view.samples[0].change_bytes, Some(0));
        assert_eq!(view.samples[1].change_bytes, None);
        assert_eq!(view.samples[2].change_bytes, Some(-25));
    }

    fn obs(start: u64, finish: u64, bytes: Option<u64>) -> crate::model::FolderObservation {
        crate::model::FolderObservation {
            started_ms: start,
            finished_ms: finish,
            bytes,
            files: u64::from(bytes.is_some()),
            unreadable_dirs: u64::from(bytes.is_none()),
            cloud_only_files: 0,
            complete: bytes.is_some(),
        }
    }

    #[test]
    fn v2_summary_computes_growth_ties_and_unexplained_exact() {
        // Volume: 100 -> 60 (peak 40 at 5000 ms) -> 85 (net = +15, returned = 25).
        let vol = samples(&[(0, Some(100)), (5_000, Some(60)), (10_000, Some(85))]);
        let folders = vec![
            FolderInput {
                label: "build".to_string(),
                // Midpoints: 250, 4500 (dist 500), 5500 (dist 500, tie -> 4500 wins), 9750.
                observations: vec![
                    obs(0, 500, Some(1_000)),
                    obs(4_000, 5_000, Some(1_030)),
                    obs(5_000, 6_000, Some(1_040)),
                    obs(9_500, 10_000, Some(1_020)),
                ],
            },
            FolderInput {
                label: "cache".to_string(),
                // Shrinks by 10 at finish (negative final_change).
                observations: vec![obs(0, 200, Some(500)), obs(9_800, 10_000, Some(490))],
            },
        ];

        let summary = compute_summary_v2(&vol, &folders).unwrap();
        assert_eq!(summary.peak_bytes, 40);
        assert_eq!(summary.peak_at_ms, 5_000);
        assert_eq!(summary.net_bytes, Some(15));
        assert_eq!(summary.returned_bytes, Some(25));
        assert!(!summary.incomplete);
        assert_eq!(
            summary.folders,
            vec![
                FolderSummary {
                    peak_change_bytes: Some(30),
                    final_change_bytes: Some(20),
                },
                FolderSummary {
                    // Midpoints 100 and 9900 tie around peak_at_ms 5000 -> earlier (0) wins.
                    peak_change_bytes: Some(0),
                    final_change_bytes: Some(-10),
                },
            ]
        );
        // unexplained = net(15) - (20 + (-10)) = 5.
        assert_eq!(summary.unexplained_final_bytes, Some(5));
    }

    #[test]
    fn v2_summary_midpoint_tie_uses_odd_sum_exact_half_ms() {
        // peak_at_ms = 1. obs A [0,1] midpoint 0.5 (dist 0.5), obs B [1,2] midpoint 1.5 (dist 0.5).
        // Exact tie -> earlier obs A wins.
        let vol = samples(&[(0, Some(100)), (1, Some(90)), (2, Some(95))]);
        let folders = vec![FolderInput {
            label: "tmp".to_string(),
            observations: vec![obs(0, 1, Some(10)), obs(1, 2, Some(99))],
        }];
        let summary = compute_summary_v2(&vol, &folders).unwrap();
        assert_eq!(summary.folders[0].peak_change_bytes, Some(0));
        assert_eq!(summary.folders[0].final_change_bytes, Some(89));
        assert_eq!(summary.unexplained_final_bytes, Some(5 - 89));
    }

    #[test]
    fn v2_summary_propagates_nulls_for_incomplete_observations_and_net() {
        let vol = samples(&[(0, Some(100)), (1_000, Some(80)), (2_000, Some(90))]);

        // First observation incomplete -> peak, final, and unexplained all null.
        let first_null = vec![FolderInput {
            label: "a".to_string(),
            observations: vec![obs(0, 100, None), obs(1_000, 1_100, Some(50))],
        }];
        let s1 = compute_summary_v2(&vol, &first_null).unwrap();
        assert_eq!(s1.folders[0].peak_change_bytes, None);
        assert_eq!(s1.folders[0].final_change_bytes, None);
        assert_eq!(s1.unexplained_final_bytes, None);

        // Last observation incomplete -> peak uses closest complete obs, final/unexplained null.
        let last_null = vec![FolderInput {
            label: "b".to_string(),
            observations: vec![
                obs(0, 100, Some(10)),
                obs(900, 1_100, Some(28)),
                obs(1_900, 2_000, None),
            ],
        }];
        let s2 = compute_summary_v2(&vol, &last_null).unwrap();
        assert_eq!(s2.folders[0].peak_change_bytes, Some(18));
        assert_eq!(s2.folders[0].final_change_bytes, None);
        assert_eq!(s2.unexplained_final_bytes, None);

        // Missing volume final sample -> folder changes still computed, unexplained null.
        let vol_missing_end = samples(&[(0, Some(100)), (1_000, Some(80)), (2_000, None)]);
        let complete_folder = vec![FolderInput {
            label: "c".to_string(),
            // Midpoints: 50 (dist 950) vs 1900 (dist 900 -> closer).
            observations: vec![obs(0, 100, Some(10)), obs(1_800, 2_000, Some(25))],
        }];
        let s3 = compute_summary_v2(&vol_missing_end, &complete_folder).unwrap();
        assert_eq!(s3.folders[0].peak_change_bytes, Some(15));
        assert_eq!(s3.folders[0].final_change_bytes, Some(15));
        assert_eq!(s3.unexplained_final_bytes, None);
    }

    #[test]
    fn v2_summary_rejects_overlap_mismatch_bad_labels_and_limits() {
        let vol = samples(&[(0, Some(100)), (1_000, Some(90))]);

        let overlap = vec![FolderInput {
            label: "a".to_string(),
            observations: vec![obs(0, 500, Some(1)), obs(499, 900, Some(2))],
        }];
        assert_eq!(
            compute_summary_v2(&vol, &overlap),
            Err(CoreError::InvalidTimestamp)
        );

        let reversed = vec![FolderInput {
            label: "a".to_string(),
            observations: vec![obs(500, 400, Some(1))],
        }];
        assert_eq!(
            compute_summary_v2(&vol, &reversed),
            Err(CoreError::InvalidTimestamp)
        );

        let mut complete_unreadable = obs(0, 100, Some(1));
        complete_unreadable.unreadable_dirs = 1;
        assert_eq!(
            compute_summary_v2(
                &vol,
                &[FolderInput {
                    label: "a".to_string(),
                    observations: vec![complete_unreadable],
                }]
            ),
            Err(CoreError::InvalidSchema)
        );

        let mut mismatch_obs = obs(0, 100, Some(1));
        mismatch_obs.complete = false;
        let mismatch = vec![FolderInput {
            label: "a".to_string(),
            observations: vec![mismatch_obs],
        }];
        assert_eq!(
            compute_summary_v2(&vol, &mismatch),
            Err(CoreError::InvalidSchema)
        );

        for bad_label in ["", ".", "..", "a/b", r"a\b", "C:", "bad\nname"] {
            let bad = vec![FolderInput {
                label: bad_label.to_string(),
                observations: vec![obs(0, 100, Some(1))],
            }];
            assert_eq!(
                compute_summary_v2(&vol, &bad),
                Err(CoreError::InvalidSchema),
                "expected reject for {bad_label:?}"
            );
        }

        let too_long = "x".repeat(65);
        assert_eq!(
            compute_summary_v2(
                &vol,
                &[FolderInput {
                    label: too_long,
                    observations: vec![obs(0, 100, Some(1))],
                }]
            ),
            Err(CoreError::InvalidSchema)
        );

        assert_eq!(compute_summary_v2(&vol, &[]), Err(CoreError::InvalidSchema));
        let nine: Vec<FolderInput> = (0..9)
            .map(|i| FolderInput {
                label: format!("f{i}"),
                observations: vec![obs(0, 10, Some(1))],
            })
            .collect();
        assert_eq!(
            compute_summary_v2(&vol, &nine),
            Err(CoreError::InvalidSchema)
        );
    }

    #[test]
    fn v3_summary_deduplicates_shared_links_unlink_and_reversed_order() {
        let vol = samples(&[
            (0, Some(10_000)),
            (1_000, Some(4_880)),
            (2_000, Some(4_880)),
        ]);
        let a = FolderInput {
            label: "root-a".to_string(),
            observations: vec![
                obs(0, 10, Some(0)),
                obs(990, 1_010, Some(4_096)),
                obs(1_990, 2_010, Some(0)),
            ],
        };
        let b = FolderInput {
            label: "root-b".to_string(),
            observations: vec![
                obs(10, 20, Some(0)),
                obs(1_010, 1_020, Some(4_096)),
                obs(2_010, 2_020, Some(4_096)),
            ],
        };
        let watched = vec![Some(0), Some(4_096), Some(4_096)];

        let s_ab = compute_summary_v3(&vol, &[a.clone(), b.clone()], &watched).unwrap();
        let s_ba = compute_summary_v3(&vol, &[b, a], &watched).unwrap();
        assert_eq!(s_ab.watched_final_change_bytes, Some(4_096));
        assert_eq!(s_ab.unexplained_final_bytes, Some(1_024));
        assert_eq!(s_ab.folders[0].final_change_bytes, Some(0));
        assert_eq!(s_ab.folders[1].final_change_bytes, Some(4_096));
        assert_eq!(
            s_ba.watched_final_change_bytes,
            s_ab.watched_final_change_bytes
        );
        assert_eq!(s_ba.unexplained_final_bytes, s_ab.unexplained_final_bytes);
    }

    #[test]
    fn v3_summary_enforces_union_bounds_lengths_and_null_propagation() {
        let vol = samples(&[(0, Some(10_000)), (1_000, Some(4_880))]);
        let a = FolderInput {
            label: "a".to_string(),
            observations: vec![obs(0, 10, Some(4_096))],
        };
        let b = FolderInput {
            label: "b".to_string(),
            observations: vec![obs(10, 20, Some(8_192))],
        };

        assert_eq!(
            compute_summary_v3(&vol, &[a.clone(), b.clone()], &[Some(8_191)]),
            Err(CoreError::InvalidSchema)
        );
        assert_eq!(
            compute_summary_v3(&vol, &[a.clone(), b.clone()], &[Some(12_289)]),
            Err(CoreError::InvalidSchema)
        );
        assert_eq!(
            compute_summary_v3(&vol, &[a.clone(), b.clone()], &[None]),
            Err(CoreError::InvalidSchema)
        );
        assert_eq!(
            compute_summary_v3(&vol, &[a.clone(), b], &[Some(8_192), Some(8_192)]),
            Err(CoreError::InvalidSchema)
        );
        let inc = FolderInput {
            label: "b".to_string(),
            observations: vec![obs(10, 20, None)],
        };
        assert_eq!(
            compute_summary_v3(&vol, &[a.clone(), inc.clone()], &[Some(4_096)]),
            Err(CoreError::InvalidSchema)
        );
        let ok_inc = compute_summary_v3(&vol, &[a, inc], &[None]).unwrap();
        assert_eq!(ok_inc.watched_final_change_bytes, None);
        assert_eq!(ok_inc.unexplained_final_bytes, None);
    }
}
