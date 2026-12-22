use crate::error::CoreError;
use crate::model::{
    ComputedSample, RawSample, SessionInput, SessionResult, SessionSummary, SessionView,
    MAX_ELAPSED_MS, MAX_SAMPLES, MIN_SAMPLES, SCHEMA_VERSION,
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
}
