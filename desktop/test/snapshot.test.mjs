import assert from 'node:assert/strict'
import test from 'node:test'
import {
  computeBarPercentages,
  directionLabel,
  formatExactSignedBytes,
  formatSmartSignedBytes,
  formatSmartUnsignedBytes,
  formatSpanDuration,
  normalizeSnapshotComparison,
  parseSignedBytes,
} from '../src/snapshot.mjs'

test('parseSignedBytes preserves full precision beyond MAX_SAFE_INTEGER', () => {
  assert.equal(parseSignedBytes('0'), 0n)
  assert.equal(parseSignedBytes('2'), 2n)
  assert.equal(parseSignedBytes('-8000'), -8000n)
  assert.equal(parseSignedBytes('9007199254740995'), 9007199254740995n)
  assert.throws(() => parseSignedBytes('+2'))
  assert.throws(() => parseSignedBytes('01'))
  assert.throws(() => parseSignedBytes(''))
})

test('formatting handles growth, reduction, unchanged, and huge numbers accurately', () => {
  const nf = new Intl.NumberFormat()
  assert.equal(formatSmartUnsignedBytes(82_000_000_000n), '82.00\u00a0GB')
  assert.equal(formatSmartSignedBytes(10_000_000n), '+10.00\u00a0MB')
  assert.equal(formatExactSignedBytes(10_000_000n), `+${nf.format(10_000_000n)} bytes`)
  assert.equal(formatSmartSignedBytes(-2_000_000_000n), '\u22122.00\u00a0GB')
  assert.equal(formatExactSignedBytes(-8_000n), `\u2212${nf.format(8_000n)} bytes`)
  assert.equal(formatSmartSignedBytes(0n), '0\u00a0bytes')
  assert.equal(formatExactSignedBytes(2n), '+2 bytes')
  assert.equal(directionLabel('increased'), 'Increased')
  assert.equal(directionLabel('decreased'), 'Decreased')
  assert.equal(directionLabel('unchanged'), 'Unchanged')
  assert.equal(formatSpanDuration(45_000), '45\u00a0s')
  assert.equal(formatSpanDuration(900_000), '15\u00a0min')
  assert.equal(formatSpanDuration(88_200_000), '1\u00a0d')
  assert.equal(formatSpanDuration(93_600_000), '1\u00a0d 2\u00a0h')
  assert.equal(formatSpanDuration(9_000_000), '2\u00a0h 30\u00a0min')
})

test('computeBarPercentages uses BigInt ratio safely beyond 2^53', () => {
  const {previousPct, currentPct} = computeBarPercentages(8_000_000_000n, 6_000_000_000n)
  assert.equal(previousPct, 100)
  assert.equal(currentPct, 75)
  const huge = computeBarPercentages(9_007_199_254_740_993n, 9_007_199_254_740_995n)
  assert.equal(huge.currentPct, 100)
  assert.ok(huge.previousPct >= 99.9 && huge.previousPct <= 100)
  assert.deepEqual(computeBarPercentages(0n, 0n), {previousPct: 0, currentPct: 0})
})

test('normalizeSnapshotComparison preserves independent folder and volume deltas', () => {
  const cmp = normalizeSnapshotComparison({
    comparable: true,
    incompatibilities: [],
    previous: {
      id: 1,
      scope_id: 's-1',
      scope_label: 'projects',
      schema_version: 1,
      policy_version: 1,
      allocation_metric: 'allocated_unique_v1',
      started_ms: 100,
      finished_ms: 200,
      complete: true,
      allocated_bytes: '8000000000',
      file_count: 10,
      entries_examined: 12,
      unreadable_dirs: 0,
      unreadable_files: 0,
      cloud_only_files: 0,
      skips_redirect: 0,
      skips_mount: 0,
      skips_other: 0,
      failure_reason: null,
      volume_available_bytes: '50000000000',
      volume_total_bytes: '100000000000',
    },
    current: {
      id: 2,
      scope_id: 's-1',
      scope_label: 'projects',
      schema_version: 1,
      policy_version: 1,
      allocation_metric: 'allocated_unique_v1',
      started_ms: 1100,
      finished_ms: 1200,
      complete: true,
      allocated_bytes: '6000000000',
      file_count: 8,
      entries_examined: 10,
      unreadable_dirs: 0,
      unreadable_files: 0,
      cloud_only_files: 0,
      skips_redirect: 0,
      skips_mount: 0,
      skips_other: 0,
      failure_reason: null,
      volume_available_bytes: '49000000000',
      volume_total_bytes: '100000000000',
    },
    folder_delta_bytes: '-2000000000',
    folder_direction: 'decreased',
    volume_used_previous_bytes: '50000000000',
    volume_used_current_bytes: '51000000000',
    volume_used_delta_bytes: '1000000000',
    volume_direction: 'increased',
    cloud_only_changed: false,
    clock_moved_backwards: false,
    elapsed_ms: 1000,
  })
  assert.equal(cmp.comparable, true)
  assert.equal(cmp.folderDeltaBytes, -2_000_000_000n)
  assert.equal(cmp.volumeUsedDeltaBytes, 1_000_000_000n)
})
