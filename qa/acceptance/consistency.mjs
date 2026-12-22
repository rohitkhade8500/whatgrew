// Fixture consistency checks. They need Node only and run in every environment.
// Each hand-calculated fixture is checked three ways: against the QA oracle,
// against spec identities that do not use the oracle, and against the scenario checklist.
import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadValidFixtures, loadInvalidFixtures } from '../lib/fixtures.mjs';
import { validateReplay, summarize, expectedResult, LIMITS } from '../lib/model.mjs';
import { binaryCases } from '../lib/cases/index.mjs';
import { largeVShape, largeFlat, largeWithGaps, paddedDocument, tooManySamples, deepNesting, hugeByteString } from '../lib/generators.mjs';
import { assertSuccessShape } from '../lib/checks.mjs';

const CONTRACTS = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..', 'contracts');
const UNSIGNED = /^(0|[1-9][0-9]*)$/;
const SIGNED = /^(0|-?[1-9][0-9]*)$/;

// Spec identities taken from docs/session-contract.md. They do not call the oracle.
function assertSpecIdentities({ samples, summary }) {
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
    return;
  }
  assert.equal(BigInt(summary.net_bytes), baseline - BigInt(last), 'net = baseline - final');
  assert.equal(BigInt(summary.returned_bytes), BigInt(last) - lowest, 'returned = final - lowest');
  assert.equal(BigInt(summary.peak_bytes), BigInt(summary.returned_bytes) + BigInt(summary.net_bytes), 'peak = returned + net');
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
  'unsupported schema version': 'version-2',
  'malformed byte string': 'bytes-leading-zero',
  'unknown field': 'unknown-top-level-number',
  'excessive sample count': 'limit-10001-samples',
  'oversized replay file': 'limit-file-2mib-plus-1',
  'privacy canary in rejected input': 'privacy-unknown-key-is-a-path',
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
        assert.deepEqual(parsed.session.samples, fixture.expected.samples, 'expected samples differ from the input samples');
        assert.deepEqual(summarize(parsed.session.samples), fixture.expected.summary, `hand calculation: ${fixture.derivation}`);
        assertSpecIdentities(fixture.expected);
        assert.deepEqual(Object.keys(fixture.expected.summary).sort(), ['incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes']);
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
