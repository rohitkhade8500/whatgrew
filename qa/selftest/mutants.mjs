// Deliberate faults for proving that the acceptance suite can fail.
// Each entry lists case ids that must fail when the stand-in CLI carries that fault.
import { summarize, summarizeV2, summarizeV3 } from '../lib/model.mjs';

const absBigInt = (n) => (n < 0n ? -n : n);

export const MUTANTS = {
  'number-math': ['precision-drop-by-one-above-safe', 'u64-max-to-zero-and-back', 'precision-mid-1e17'],
  'signed-64': ['u64-zero-to-max'],
  'latest-tie': ['spike-recovers-above-start', 'tie-three-way-nonadjacent', 'tie-baseline-is-minimum'],
  'abs-net': ['spike-recovers-above-start', 'negative-net-monotonic-gain'],
  'skip-baseline-in-min': ['negative-net-monotonic-gain', 'tie-baseline-is-minimum', 'zero-baseline-flat'],
  'fill-missing': ['missing-intermediate-valid-final', 'missing-spec-example'],
  'null-as-zero': ['missing-dip-not-guessed', 'missing-intermediate-valid-final'],
  'final-substitute': ['missing-final-only', 'missing-spec-example'],
  'drop-null-samples': ['missing-spec-example', 'missing-multiple-gaps'],
  'allow-unknown': ['unknown-top-level-number', 'sample-unknown-field', 'privacy-unknown-value-note'],
  'lenient-bytes': ['bytes-leading-zero', 'bytes-plus-prefix', 'bytes-hex', 'bytes-empty-string'],
  'null-baseline': ['bytes-baseline-null', 'bytes-all-null'],
  'any-version': ['v3-version-4', 'version-string'],
  'equal-times': ['elapsed-repeats-first', 'elapsed-repeated-later'],
  'no-size-limit': ['limit-file-2mib-plus-1', 'limit-file-8mib'],
  'no-sample-limit': ['limit-10001-samples'],
  'leak-path': ['cli-missing-file'],
  'leak-input': ['privacy-unknown-value-note', 'privacy-bytes-string-is-a-label', 'privacy-unknown-key-is-a-path'],
  'exit-zero-on-error': ['empty-file', 'version-2', 'cli-missing-file'],
  banner: ['normal-spike-recover', 'zero-baseline-flat'],
  panic: ['limit-deep-nesting-100k'],
  'record-lenient-seconds': ['record-seconds-0', 'record-seconds-301', 'record-seconds-leading-zero'],
  'record-lenient-drive': ['record-drive-with-backslash', 'record-drive-unc-share'],
  'record-leaks-drive': ['record-drive-with-backslash', 'record-drive-unc-share'],
  'writes-file': ['behavior-no-file-changes'],
  waits: ['behavior-no-waiting'],
  'v2-peak-tie-latest': ['v2-peak-midpoint-tie', 'v2-peak-midpoint-tie-nonfirst'],
  'v2-peak-uses-latest': ['v2-peak-midpoint-closest', 'v2-growth-and-shrink-mix', 'v2-incomplete-middle-obs'],
  'v2-missing-null-handling': ['v2-incomplete-first-obs', 'v2-incomplete-last-obs', 'v2-incomplete-middle-obs', 'v2-null-volume-net'],
  'v2-unexplained-sign-flip': ['v2-folders-grow', 'v2-folders-shrink', 'v2-unexplained-negative', 'v2-unexplained-above-2p53'],
  'v2-loose-folder-limit': ['v2-folders-9'],
  'v2-complete-unreadable': ['v2-obs-unreadable-while-complete'],
  'v3-sum-instead-of-union': ['v3-shared-hardlink-union', 'v3-shared-hardlink-reversed'],
  'v3-allow-union-over-sum': ['v3-union-above-sum'],
  'v3-allow-union-under-max': ['v3-union-below-max'],
  'v3-allow-mismatched-lengths': ['v3-watched-length-mismatch', 'v3-folder-length-mismatch'],
  'v3-ignore-folder-metric': ['v3-metric-logical'],
};

export const LENIENT = {
  'allow-unknown': ['schema.unknown_field', 'sample.unknown_field'],
  'lenient-bytes': ['bytes.format', 'bytes.type'],
  'null-baseline': ['baseline.null'],
  'any-version': ['version.invalid'],
  'equal-times': ['elapsed.not_increasing'],
  'no-size-limit': ['size.file'],
  'no-sample-limit': ['samples.count_high'],
  'v2-loose-folder-limit': ['folders.count_high'],
  'v2-complete-unreadable': ['obs.unreadable_while_complete'],
  'v3-allow-union-over-sum': ['watched_allocated.out_of_bounds'],
  'v3-allow-union-under-max': ['watched_allocated.out_of_bounds'],
  'v3-allow-mismatched-lengths': ['watched_allocated.length_mismatch'],
  'v3-ignore-folder-metric': ['folder_metric.invalid'],
};

const withIncomplete = (summary, samples) => ({ ...summary, incomplete: samples.some((s) => s.available_bytes === null) });

// Guesses missing readings: each gap takes the next valid value, trailing gaps take the previous one.
function backFill(samples) {
  const out = samples.map((s) => ({ ...s }));
  let next = null;
  for (let i = out.length - 1; i >= 0; i--) {
    if (out[i].available_bytes !== null) next = out[i].available_bytes;
    else if (next !== null) out[i].available_bytes = next;
  }
  let previous = null;
  for (const s of out) {
    if (s.available_bytes !== null) previous = s.available_bytes;
    else s.available_bytes = previous;
  }
  return out;
}

export function numberMath(samples) {
  const valid = samples.filter((s) => s.available_bytes !== null);
  const A = Number(valid[0].available_bytes);
  const low = valid.reduce((best, s) => (Number(s.available_bytes) < Number(best.available_bytes) ? s : best));
  const lastRaw = samples.at(-1).available_bytes;
  const Z = lastRaw === null ? null : Number(lastRaw);
  const text = (n) => BigInt(Math.round(n)).toString();
  return {
    peak_bytes: text(A - Number(low.available_bytes)),
    peak_at_ms: low.elapsed_ms,
    net_bytes: Z === null ? null : text(A - Z),
    returned_bytes: Z === null ? null : text(Z - Number(low.available_bytes)),
    incomplete: samples.length !== valid.length,
  };
}

function skipBaseline(samples) {
  const good = summarize(samples);
  const rest = samples.slice(1).filter((s) => s.available_bytes !== null);
  if (rest.length === 0) return good;
  const low = rest.reduce((best, s) => (BigInt(s.available_bytes) < BigInt(best.available_bytes) ? s : best));
  const A = BigInt(samples[0].available_bytes);
  const Z = samples.at(-1).available_bytes === null ? null : BigInt(samples.at(-1).available_bytes);
  return { ...good, peak_bytes: (A - BigInt(low.available_bytes)).toString(), peak_at_ms: low.elapsed_ms, returned_bytes: Z === null ? null : (Z - BigInt(low.available_bytes)).toString() };
}

export function computeSummary(mutant, samples) {
  const good = summarize(samples);
  switch (mutant) {
    case 'number-math':
      return numberMath(samples);
    case 'signed-64':
      return good.net_bytes === null ? good : { ...good, net_bytes: BigInt.asIntN(64, BigInt(good.net_bytes)).toString() };
    case 'latest-tie': {
      const lowest = BigInt(samples[0].available_bytes) - BigInt(good.peak_bytes);
      const last = samples.filter((s) => s.available_bytes !== null && BigInt(s.available_bytes) === lowest).at(-1);
      return { ...good, peak_at_ms: last.elapsed_ms };
    }
    case 'abs-net':
      return good.net_bytes === null ? good : { ...good, net_bytes: good.net_bytes.replace('-', '') };
    case 'skip-baseline-in-min':
      return skipBaseline(samples);
    case 'fill-missing':
      return withIncomplete(summarize(backFill(samples)), samples);
    case 'null-as-zero':
      return withIncomplete(summarize(samples.map((s) => (s.available_bytes === null ? { ...s, available_bytes: '0' } : s))), samples);
    case 'final-substitute': {
      if (samples.at(-1).available_bytes !== null) return good;
      const lastValid = samples.filter((s) => s.available_bytes !== null).at(-1).available_bytes;
      const patched = [...samples.slice(0, -1), { ...samples.at(-1), available_bytes: lastValid }];
      return withIncomplete(summarize(patched), samples);
    }
    case 'null-baseline':
      return summarize(samples[0].available_bytes === null ? [{ ...samples[0], available_bytes: '0' }, ...samples.slice(1)] : samples);
    default:
      return good;
  }
}

export function computeSummaryV2(mutant, samples, folders) {
  const good = summarizeV2(samples, folders);
  const volume = computeSummary(mutant, samples);
  const twicePeak = 2n * BigInt(volume.peak_at_ms);

  switch (mutant) {
    case 'v2-peak-tie-latest': {
      const folderSummaries = folders.map((folder, i) => {
        const first = folder.observations[0];
        if (!first.complete) return good.folders[i];
        let bestDist = null;
        let bestBytes = null;
        for (const obs of folder.observations) {
          if (!obs.complete) continue;
          const dist = absBigInt(BigInt(obs.started_ms) + BigInt(obs.finished_ms) - twicePeak);
          if (bestDist === null || dist <= bestDist) { // bug: "<=" picks later tie
            bestDist = dist;
            bestBytes = BigInt(obs.bytes);
          }
        }
        return { ...good.folders[i], peak_change_bytes: (bestBytes - BigInt(first.bytes)).toString() };
      });
      return { ...good, folders: folderSummaries };
    }
    case 'v2-peak-uses-latest': {
      const folderSummaries = folders.map((folder, i) => {
        const first = folder.observations[0];
        const complete = folder.observations.filter((o) => o.complete);
        if (!first.complete || complete.length === 0) return good.folders[i];
        const latest = complete.at(-1); // bug: ignores midpoint distance
        return { ...good.folders[i], peak_change_bytes: (BigInt(latest.bytes) - BigInt(first.bytes)).toString() };
      });
      return { ...good, folders: folderSummaries };
    }
    case 'v2-missing-null-handling': {
      const folderSummaries = folders.map((folder) => {
        const firstBytes = folder.observations[0].complete ? BigInt(folder.observations[0].bytes) : 0n;
        const lastBytes = folder.observations.at(-1).complete ? BigInt(folder.observations.at(-1).bytes) : 0n;
        let bestDist = null;
        let bestBytes = 0n;
        for (const obs of folder.observations) {
          const dist = absBigInt(BigInt(obs.started_ms) + BigInt(obs.finished_ms) - twicePeak);
          const value = obs.complete ? BigInt(obs.bytes) : 0n; // bug: treats null as 0
          if (bestDist === null || dist < bestDist) {
            bestDist = dist;
            bestBytes = value;
          }
        }
        return {
          peak_change_bytes: (bestBytes - firstBytes).toString(),
          final_change_bytes: (lastBytes - firstBytes).toString(),
        };
      });
      const net = volume.net_bytes === null ? 0n : BigInt(volume.net_bytes); // bug: treats null as 0
      const total = folderSummaries.reduce((acc, f) => acc + BigInt(f.final_change_bytes), 0n);
      return { ...volume, folders: folderSummaries, unexplained_final_bytes: (net - total).toString() };
    }
    case 'v2-unexplained-sign-flip': {
      if (good.unexplained_final_bytes === null) return good;
      const total = good.folders.reduce((acc, f) => acc + BigInt(f.final_change_bytes), 0n);
      return { ...good, unexplained_final_bytes: (total - BigInt(good.net_bytes)).toString() }; // bug: reversed sign
    }
    default:
      return { ...good, ...volume };
  }
}

export function computeSummaryV3(mutant, samples, folders, watchedAllocatedBytes) {
  const good = summarizeV3(samples, folders, watchedAllocatedBytes);
  if (mutant === 'v3-sum-instead-of-union') {
    const firstSum = folders.reduce((s, f) => s + BigInt(f.observations[0].bytes ?? 0), 0n);
    const lastSum = folders.reduce((s, f) => s + BigInt(f.observations.at(-1).bytes ?? 0), 0n);
    const watched = (lastSum - firstSum).toString();
    const unexplained = good.net_bytes === null ? null : (BigInt(good.net_bytes) - (lastSum - firstSum)).toString();
    return { ...good, watched_final_change_bytes: watched, unexplained_final_bytes: unexplained };
  }
  return good;
}
