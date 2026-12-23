import {test} from 'node:test'
import assert from 'node:assert/strict'
import {
  BYTES_PER_GB,
  buildChartPoints,
  bytesToDecimalGbNumber,
  classifyStillUsed,
  formatDecimalGb,
  formatElapsedMs,
  formatFolderCoverage,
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

test('formatFolderCoverage distinguishes final status from earlier incomplete scans', () => {
  const mk = (complete, unreadableDirs = 0, cloudOnlyFiles = 0) => ({
    complete,
    unreadableDirs,
    cloudOnlyFiles,
  })

  // All complete (with and without cloud-only exclusions)
  assert.equal(formatFolderCoverage({observations: [mk(true), mk(true)]}), 'Complete')
  assert.equal(
    formatFolderCoverage({observations: [mk(true, 0, 3), mk(true, 0, 3)]}),
    'Complete · 3 cloud-only excluded'
  )
  assert.equal(
    formatFolderCoverage({observations: [mk(true, 0, 2), mk(true, 0, 3)]}),
    'Complete · up to 3 cloud-only excluded'
  )

  // Single-scan cases
  assert.equal(formatFolderCoverage({observations: [mk(true)]}), 'Complete')
  assert.equal(formatFolderCoverage({observations: [mk(true, 0, 1)]}), 'Complete · 1 cloud-only excluded')
  assert.equal(
    formatFolderCoverage({observations: [mk(false, 2, 4)]}),
    'Incomplete · 2 unreadable dirs · 4 cloud-only excluded'
  )
  assert.equal(formatFolderCoverage({observations: [mk(false, 0, 0)]}), 'Incomplete')

  // Incomplete first (complete at finish, baseline incomplete)
  assert.equal(
    formatFolderCoverage({observations: [mk(false, 1), mk(true), mk(true)]}),
    'Complete at finish (incomplete start) · 1 of 3 scans incomplete · 1 unreadable dir'
  )

  // Incomplete middle (matches the saved 22-scan demo)
  const demoObs = Array.from({length: 22}, (_, i) => (i === 4 ? mk(false, 1) : mk(true)))
  assert.equal(
    formatFolderCoverage({observations: demoObs}),
    'Complete at finish · 1 of 22 scans incomplete · 1 unreadable dir'
  )
  // Incomplete middle with cloud-only exclusions and zero unreadable dirs (e.g. budget hit)
  assert.equal(
    formatFolderCoverage({observations: [mk(true, 0, 2), mk(false, 0, 5), mk(true, 0, 3)]}),
    'Complete at finish · 1 of 3 scans incomplete · up to 5 cloud-only excluded'
  )

  // Incomplete final
  assert.equal(
    formatFolderCoverage({observations: [mk(true), mk(true), mk(false, 1, 2)]}),
    'Incomplete at finish · 1 of 3 scans incomplete · 1 unreadable dir · 2 cloud-only excluded'
  )

  // Both first and final incomplete with varying unreadable counts
  assert.equal(
    formatFolderCoverage({observations: [mk(false, 1), mk(false, 2)]}),
    'Incomplete at finish · 2 of 2 scans incomplete · up to 2 unreadable dirs'
  )
})
