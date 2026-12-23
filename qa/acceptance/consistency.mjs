// Fixture consistency checks. They need Node only and run in every environment.
// Each hand-calculated fixture is checked three ways: against the QA oracle,
// against spec identities that do not use the oracle, and against the scenario checklist.
import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadValidFixtures, loadInvalidFixtures } from '../lib/fixtures.mjs';
import { validateReplay, summarize, summarizeV2, summarizeV3, expectedResult, LIMITS } from '../lib/model.mjs';
import { binaryCases } from '../lib/cases/index.mjs';
import { largeVShape, largeFlat, largeWithGaps, paddedDocument, tooManySamples, tooManyObservationsV2, deepNesting, hugeByteString } from '../lib/generators.mjs';
import { assertSuccessShape } from '../lib/checks.mjs';

const CONTRACTS = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..', 'contracts');
const UNSIGNED = /^(0|[1-9][0-9]*)$/;
const SIGNED = /^(0|-?[1-9][0-9]*)$/;
const V1_SUMMARY_KEYS = ['incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes'];
const V2_SUMMARY_KEYS = ['folders', 'incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes', 'unexplained_final_bytes'];
const V3_SUMMARY_KEYS = ['folders', 'incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes', 'unexplained_final_bytes', 'watched_final_change_bytes'];
const absBig = (n) => (n < 0n ? -n : n);

// Spec identities taken from docs/session-contract.md and contracts/README.md. They do not call the oracle.
function assertSpecIdentities({ version = 1, samples, folders, watched_allocated_bytes, summary }) {
  assert.match(summary.peak_bytes, UNSIGNED);
  assert.match(summary.net_bytes ?? '0', SIGNED);
  assert.match(summary.returned_bytes ?? '0', UNSIGNED);
  assert.equal(summary.incomplete, samples.some((s) => s.available_bytes === null), 'incomplete flag');
  const baseline = BigInt(samples[0].available_bytes);
  const at = samples.find((s) => s.elapsed_ms === summary.peak_at_ms);
  assert.ok(at && at.available_bytes !== null, 'peak_at_ms must be the time of a valid sample');
  const lowest = BigInt(at.available_bytes);
  assert.equal(baseline - lowest, BigInt(summary.peak_bytes), 'peak = baseline - lowest');
  for (const s of samples) {
    if (s.available_bytes === null) continue;
    const v = BigInt(s.available_bytes);
    assert.ok(v >= lowest, 'no valid sample may be lower than the lowest');
    if (s.elapsed_ms < at.elapsed_ms) assert.ok(v > lowest, 'an earlier sample ties the minimum, so peak_at_ms is not the earliest');
  }
  const last = samples.at(-1).available_bytes;
  if (last === null) {
    assert.equal(summary.net_bytes, null);
    assert.equal(summary.returned_bytes, null);
  } else {
    assert.equal(BigInt(summary.net_bytes), baseline - BigInt(last), 'net = baseline - final');
    assert.equal(BigInt(summary.returned_bytes), BigInt(last) - lowest, 'returned = final - lowest');
    assert.equal(BigInt(summary.peak_bytes), BigInt(summary.returned_bytes) + BigInt(summary.net_bytes), 'peak = returned + net');
  }
  if (version !== 2 && version !== 3) return;

  assert.equal(summary.folders.length, folders.length, 'summary.folders length');
  const twicePeak = 2n * BigInt(summary.peak_at_ms);
  for (let i = 0; i < folders.length; i++) {
    const obsList = folders[i].observations;
    const first = obsList[0];
    const finalObs = obsList.at(-1);
    const out = summary.folders[i];
    const completeObs = obsList.filter((o) => o.complete);
    if (!first.complete || completeObs.length === 0) {
      assert.equal(out.peak_change_bytes, null, `folder ${i} peak_change_bytes must be null`);
    } else {
      assert.match(out.peak_change_bytes, SIGNED, `folder ${i} peak_change_bytes must be canonical signed`);
      const minDist = completeObs.reduce((best, o) => {
        const d = absBig(BigInt(o.started_ms) + BigInt(o.finished_ms) - twicePeak);
        return best === null || d < best ? d : best;
      }, null);
      const winner = completeObs.find((o) => absBig(BigInt(o.started_ms) + BigInt(o.finished_ms) - twicePeak) === minDist);
      assert.equal(BigInt(out.peak_change_bytes), BigInt(winner.bytes) - BigInt(first.bytes), `folder ${i} peak_change_bytes`);
    }
    if (!first.complete || !finalObs.complete) {
      assert.equal(out.final_change_bytes, null, `folder ${i} final_change_bytes must be null`);
    } else {
      assert.match(out.final_change_bytes, SIGNED, `folder ${i} final_change_bytes must be canonical signed`);
      assert.equal(BigInt(out.final_change_bytes), BigInt(finalObs.bytes) - BigInt(first.bytes), `folder ${i} final_change_bytes`);
    }
  }
  if (version === 3) {
    assert.ok(Array.isArray(watched_allocated_bytes), 'watched_allocated_bytes must be an array');
    for (const f of folders) {
      assert.equal(f.observations.length, watched_allocated_bytes.length, 'folder observations length must match watched_allocated_bytes');
    }
    for (let k = 0; k < watched_allocated_bytes.length; k++) {
      const anyIncomplete = folders.some((f) => !f.observations[k].complete);
      if (anyIncomplete) {
        assert.equal(watched_allocated_bytes[k], null, `batch ${k} union must be null`);
      } else {
        assert.match(watched_allocated_bytes[k], UNSIGNED, `batch ${k} union must be unsigned decimal`);
        const u = BigInt(watched_allocated_bytes[k]);
        const maxB = folders.reduce((m, f) => (BigInt(f.observations[k].bytes) > m ? BigInt(f.observations[k].bytes) : m), 0n);
        const sumB = folders.reduce((s, f) => s + BigInt(f.observations[k].bytes), 0n);
        assert.ok(u >= maxB && u <= sumB, `batch ${k} union out of [max, sum]`);
      }
    }
    const firstU = watched_allocated_bytes[0];
    const lastU = watched_allocated_bytes.at(-1);
    if (firstU === null || lastU === null) {
      assert.equal(summary.watched_final_change_bytes, null, 'watched_final_change_bytes must be null');
    } else {
      assert.match(summary.watched_final_change_bytes, SIGNED);
      assert.equal(BigInt(summary.watched_final_change_bytes), BigInt(lastU) - BigInt(firstU));
    }
    if (summary.net_bytes === null || summary.watched_final_change_bytes === null) {
      assert.equal(summary.unexplained_final_bytes, null, 'v3 unexplained_final_bytes must be null');
    } else {
      assert.match(summary.unexplained_final_bytes, SIGNED);
      assert.equal(BigInt(summary.unexplained_final_bytes), BigInt(summary.net_bytes) - BigInt(summary.watched_final_change_bytes));
    }
    return;
  }

  if (summary.net_bytes === null || summary.folders.some((f) => f.final_change_bytes === null)) {
    assert.equal(summary.unexplained_final_bytes, null, 'unexplained_final_bytes must be null');
  } else {
    assert.match(summary.unexplained_final_bytes, SIGNED, 'unexplained_final_bytes must be canonical signed');
    const total = summary.folders.reduce((acc, f) => acc + BigInt(f.final_change_bytes), 0n);
    assert.equal(BigInt(summary.unexplained_final_bytes), BigInt(summary.net_bytes) - total, 'unexplained = net - sum(final_change)');
  }
}

const REQUIRED = {
  '40 -> 16 -> 37 GB': 'normal-spike-recover',
  'tied peaks with net gain': 'spike-recovers-above-start',
  'missing intermediate reading': 'missing-intermediate-valid-final',
  'missing final reading': 'missing-final-only',
  'missing intermediate and final readings': 'missing-spec-example',
  'valid zero baseline': 'zero-baseline-flat',
  'unchanged drive': 'normal-unchanged-drive',
  'one-byte difference above 2^53-1': 'precision-drop-by-one-above-safe',
  'u64 maximum and zero': 'u64-max-to-zero-and-back',
  'net below -2^63': 'u64-zero-to-max',
  'negative net usage': 'negative-net-monotonic-gain',
  'missing baseline': 'bytes-baseline-null',
  'repeated time': 'elapsed-repeats-first',
  'decreasing time': 'elapsed-decreasing',
  'unsupported schema version': 'v3-version-4',
  'v2 shaped object with version 3 rejected': 'v2-version-3',
  'version 2 without folders': 'version-2',
  'malformed byte string': 'bytes-leading-zero',
  'unknown field': 'unknown-top-level-number',
  'excessive sample count': 'limit-10001-samples',
  'oversized replay file': 'limit-file-2mib-plus-1',
  'privacy canary in rejected input': 'privacy-unknown-key-is-a-path',
  'v2 folders grow': 'v2-folders-grow',
  'v2 folders shrink': 'v2-folders-shrink',
  'v2 mixed growth and shrink': 'v2-growth-and-shrink-mix',
  'v2 peak midpoint exact tie': 'v2-peak-midpoint-tie',
  'v2 incomplete first observation': 'v2-incomplete-first-obs',
  'v2 incomplete last observation': 'v2-incomplete-last-obs',
  'v2 incomplete middle observation skipped': 'v2-incomplete-middle-obs',
  'v2 complete with unreadable dirs rejected': 'v2-obs-unreadable-while-complete',
  'v3 shared hard link union': 'v3-shared-hardlink-union',
  'v3 reversed root order': 'v3-shared-hardlink-reversed',
  'v3 unlink one leaves union': 'v3-unlink-one-keeps-union',
  'v3 union below max rejected': 'v3-union-below-max',
  'v3 union above sum rejected': 'v3-union-above-sum',
  'v3 privacy canary in metric': 'privacy-v3-folder-metric',
  'v2 null volume net': 'v2-null-volume-net',
  'v2 unexplained negative': 'v2-unexplained-negative',
  'v2 unexplained above 2^53': 'v2-unexplained-above-2p53',
  'v2 8 folders accepted': 'v2-folders-8-max',
  'v2 9 folders rejected': 'v2-folders-9',
  'v2 0 folders rejected': 'v2-folders-0',
  'v2 64-char label accepted': 'v2-label-64-chars',
  'v2 65-char label rejected': 'v2-label-65-chars',
  'v2 empty label rejected': 'v2-label-empty',
  'v2 privacy canary in label': 'privacy-v2-label-path',
};

export function registerConsistencyTests() {
  const valid = loadValidFixtures();
  const invalid = loadInvalidFixtures();

  describe('fixture consistency (no binary needed)', () => {
    test('fixture ids are unique and every fixture file is loadable', () => {
      const ids = [...valid, ...invalid].map((f) => f.id);
      assert.equal(new Set(ids).size, ids.length, 'duplicate fixture id');
      assert.ok(valid.length >= 40 && invalid.length >= 100, `unexpectedly few fixtures: ${valid.length} valid, ${invalid.length} invalid`);
    });

    for (const fixture of valid) {
      test(`valid ${fixture.id}: hand calculation, oracle and spec identities agree`, () => {
        const parsed = validateReplay(Buffer.from(fixture.inputText, 'utf8'));
        assert.equal(parsed.ok, true, `oracle rejected a valid fixture (${parsed.reason})`);
        assert.equal(parsed.session.version, fixture.expected.version, 'version mismatch');
        assert.deepEqual(parsed.session.samples, fixture.expected.samples, 'expected samples differ from the input samples');
        if (fixture.expected.version === 3) {
          assert.equal(parsed.session.folder_metric, fixture.expected.folder_metric, 'folder_metric mismatch');
          assert.deepEqual(parsed.session.folders, fixture.expected.folders, 'expected folders differ from the input folders');
          assert.deepEqual(parsed.session.watched_allocated_bytes, fixture.expected.watched_allocated_bytes, 'expected watched_allocated_bytes differ');
          assert.deepEqual(summarizeV3(parsed.session.samples, parsed.session.folders, parsed.session.watched_allocated_bytes), fixture.expected.summary, `hand calculation: ${fixture.derivation}`);
          assert.deepEqual(Object.keys(fixture.expected.summary).sort(), V3_SUMMARY_KEYS);
        } else if (fixture.expected.version === 2) {
          assert.deepEqual(parsed.session.folders, fixture.expected.folders, 'expected folders differ from the input folders');
          assert.deepEqual(summarizeV2(parsed.session.samples, parsed.session.folders), fixture.expected.summary, `hand calculation: ${fixture.derivation}`);
          assert.deepEqual(Object.keys(fixture.expected.summary).sort(), V2_SUMMARY_KEYS);
        } else {
          assert.deepEqual(summarize(parsed.session.samples), fixture.expected.summary, `hand calculation: ${fixture.derivation}`);
          assert.deepEqual(Object.keys(fixture.expected.summary).sort(), V1_SUMMARY_KEYS);
        }
        assertSpecIdentities(fixture.expected);
        assertSuccessShape(JSON.stringify(fixture.expected));
      });
    }

    for (const fixture of invalid) {
      test(`invalid ${fixture.id}: oracle rejects for the documented reason`, () => {
        const outcome = validateReplay(fixture.bytes);
        assert.equal(outcome.ok, false, 'oracle accepted an invalid fixture');
        assert.equal(outcome.reason, fixture.reason, `rejected for a different reason than documented (${fixture.why})`);
        for (const canary of fixture.canaries) {
          assert.ok(fixture.bytes.toString('latin1').includes(canary) || fixture.bytes.toString('utf8').includes(canary), `canary ${canary} is absent from the input`);
        }
      });
    }

    test('every scenario in the QA brief has a fixture', () => {
      const ids = new Set([...valid, ...invalid, ...binaryCases()].map((f) => f.id));
      const missing = Object.entries(REQUIRED).filter(([, id]) => !ids.has(id));
      assert.deepEqual(missing, [], 'missing scenario fixtures');
    });

    test('hand-derived constants for the generated 10,000-sample cases match the oracle', () => {
      for (const build of [largeVShape, largeFlat, () => largeWithGaps(false), () => largeWithGaps(true)]) {
        const { text, expected } = build();
        const parsed = validateReplay(Buffer.from(text));
        assert.equal(parsed.ok, true);
        assert.equal(parsed.session.samples.length, 10000);
        assert.deepEqual(expectedResult(parsed.session).summary, expected.summary);
        assertSpecIdentities(expected);
      }
    });

    test('generated limit cases are rejected, and the 2 MiB boundary is accepted, by the oracle', () => {
      assert.equal(validateReplay(Buffer.from(tooManySamples())).reason, 'samples.count_high');
      assert.equal(validateReplay(Buffer.from(tooManyObservationsV2())).reason, 'observations.count_high');
      assert.equal(validateReplay(paddedDocument(LIMITS.maxFileBytes).buffer).ok, true);
      assert.equal(validateReplay(paddedDocument(LIMITS.maxFileBytes + 1).buffer).reason, 'size.file');
      assert.equal(validateReplay(Buffer.from(deepNesting(100000))).reason, 'syntax.depth');
      assert.equal(validateReplay(Buffer.from(hugeByteString(100000))).reason, 'bytes.range');
    });

    const contractFile = path.join(CONTRACTS, 'export.input.json');
    const summaryFile = path.join(CONTRACTS, 'export.summary.json');
    const present = fs.existsSync(contractFile) && fs.existsSync(summaryFile);
    test('contracts/export.* still matches the QA hand calculation', { skip: present ? false : 'contracts/export.* not found' }, () => {
      const mine = valid.find((f) => f.id === 'normal-contract-export');
      const parsed = validateReplay(fs.readFileSync(contractFile));
      assert.equal(parsed.ok, true, `contract example no longer valid (${parsed.reason})`);
      assert.deepEqual(parsed.session.samples, mine.expected.samples, 'contract input drifted from the QA copy');
      assert.deepEqual(JSON.parse(fs.readFileSync(summaryFile, 'utf8')), mine.expected.summary, 'contract summary drifted from the QA hand calculation');
    });
  });
}
