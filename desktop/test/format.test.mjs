import {test} from 'node:test'
import assert from 'node:assert/strict'
import {
  BYTES_PER_GB,
  buildChartPoints,
  bytesToDecimalGbNumber,
  classifyStillUsed,
  formatDecimalGb,
  formatElapsedMs,
  formatReturned,
  formatSignedUsageGb,
  formatUsageGb,
  validateDurationInput,
} from '../src/format.mjs'

test('formatDecimalGb uses decimal GB and exact BigInt rounding', () => {
  assert.equal(BYTES_PER_GB, 1_000_000_000n)
  assert.equal(formatDecimalGb(0n), '0.00 GB')
  assert.equal(formatDecimalGb(24_000_000_000n), '24.00 GB')
  assert.equal(formatDecimalGb(14_200_000_000n), '14.20 GB')
  assert.equal(formatDecimalGb(-2_000_000_000n), '-2.00 GB')
  // Half-away-from-zero at 0.005 GB = 5_000_000 bytes
  assert.equal(formatDecimalGb(5_000_000n, 2), '0.01 GB')
  assert.equal(formatDecimalGb(-5_000_000n, 2), '-0.01 GB')
  assert.equal(formatDecimalGb(4_999_999n, 2), '0.00 GB')
  // Near u64::MAX stays exact
  assert.equal(formatDecimalGb(18_446_744_073_709_551_615n, 2), '18446744073.71 GB')
  assert.equal(formatDecimalGb(-18_446_744_073_709_551_615n, 2), '-18446744073.71 GB')
  assert.equal(formatDecimalGb(40_000_000_000n, 0), '40 GB')
})

test('formatUsageGb preserves readability for small non-zero deltas', () => {
  assert.equal(formatUsageGb(0n), '0.00 GB')
  assert.equal(formatUsageGb(3_000_000_000n), '3.00 GB')
  assert.equal(formatUsageGb(4_250_000n), '0.0043 GB')
  assert.equal(formatUsageGb(12_000n), '0.000012 GB')
  assert.equal(formatUsageGb(-2_000_000_000n), '-2.00 GB')
})

test('bytesToDecimalGbNumber preserves sign and small changes for charts', () => {
  assert.equal(bytesToDecimalGbNumber(0n), 0)
  assert.equal(bytesToDecimalGbNumber(24_000_000_000n), 24)
  assert.equal(bytesToDecimalGbNumber(-2_000_000_000n), -2)
  assert.equal(bytesToDecimalGbNumber(1_500_000n), 0.0015)
  assert.equal(bytesToDecimalGbNumber(1_000n), 0.000001)
})

test('formatElapsedMs formats m:ss floored to whole seconds', () => {
  assert.equal(formatElapsedMs(0), '0:00')
  assert.equal(formatElapsedMs(999), '0:00')
  assert.equal(formatElapsedMs(5_400), '0:05')
  assert.equal(formatElapsedMs(15_000), '0:15')
  assert.equal(formatElapsedMs(540_000), '9:00')
  assert.equal(formatElapsedMs(3_661_000), '61:01')
  assert.throws(() => formatElapsedMs(-1))
})

test('classifyStillUsed and formatReturned handle positive, negative, zero, and unknown', () => {
  assert.deepEqual(classifyStillUsed(3_000_000_000n), {
    label: 'Still used',
    value: '3.00 GB',
    moreFree: false,
  })
  assert.deepEqual(classifyStillUsed(0n), {
    label: 'Still used',
    value: '0.00 GB',
    moreFree: false,
  })
  assert.deepEqual(classifyStillUsed(-2_000_000_000n), {
    label: 'More free at finish',
    value: '2.00 GB',
    moreFree: true,
  })
  assert.deepEqual(classifyStillUsed(null), {
    label: 'Still used',
    value: 'Unknown',
    moreFree: false,
  })
  assert.equal(formatReturned(21_000_000_000n), '21.00 GB')
  assert.equal(formatReturned(null), 'Unknown')
  assert.equal(formatSignedUsageGb(0n), '0.00 GB')
  assert.equal(formatSignedUsageGb(40_000_000n), '+0.04 GB')
  assert.equal(formatSignedUsageGb(-10_000_000n), '-0.01 GB')
  assert.equal(formatSignedUsageGb(null), 'Unknown')
})

test('buildChartPoints keeps null breaks and validateDurationInput enforces 1..300', () => {
  const points = buildChartPoints([
    {ms: 0, change: 0n},
    {ms: 1000, change: null},
    {ms: 2000, change: 12_000_000_000n},
  ])
  assert.deepEqual(points, [
    [0, 0],
    [1000, null],
    [2000, 12],
  ])

  assert.equal(validateDurationInput('1'), 1)
  assert.equal(validateDurationInput('15'), 15)
  assert.equal(validateDurationInput(' 300 '), 300)
  for (const bad of ['', '0', '01', '301', '-5', '15.5', '1e2', 'abc']) {
    assert.equal(validateDurationInput(bad), null)
  }
})
