import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildFolderPlotPoints,
  buildVolumePlotPoints,
  describeMonitorStatus,
  downsamplePreservingExtrema,
} from '../src/history.mjs'

test('A20 folder timeline inserts explicit gap markers and preserves exact BigInt values', () => {
  const base = 1_700_000_000_000
  const points = buildFolderPlotPoints([
    {
      id: 1,
      finishedMs: base,
      complete: true,
      allocatedBytes: 9_007_199_254_740_993n,
      origin: 'manual',
    },
    {
      id: 2,
      finishedMs: base + 6 * 3_600_000,
      complete: true,
      allocatedBytes: 9_007_199_254_740_995n,
      origin: 'automatic',
    },
    // 36-hour gap -> MUST produce explicit null gap marker (never interpolate!)
    {
      id: 3,
      finishedMs: base + 42 * 3_600_000,
      complete: true,
      allocatedBytes: 9_007_199_254_741_995n,
      origin: 'automatic',
    },
  ])
  assert.equal(points.length, 4)
  assert.equal(points[0].bytes, 9_007_199_254_740_993n)
  assert.equal(points[1].bytes, 9_007_199_254_740_995n)
  assert.equal(points[2].isGap, true)
  assert.equal(points[2].bytes, null)
  assert.equal(points[2].plotGb, null)
  assert.equal(points[3].bytes, 9_007_199_254_741_995n)
})

test('A20 volume downsampling preserves gaps and extrema across dense series', () => {
  const base = 1_700_000_000_000
  const samples = []
  for (let i = 0; i < 600; i += 1) {
    const spike = i === 250 ? 10_000_000_000n : 50_000_000_000n
    samples.push({
      id: i + 1,
      recordedMs: base + i * 300_000,
      availableBytes: spike,
      totalBytes: 100_000_000_000n,
    })
  }
  // Inject a 2-hour gap at the end
  samples.push({
    id: 601,
    recordedMs: base + 600 * 300_000 + 2 * 3_600_000,
    availableBytes: 49_000_000_000n,
    totalBytes: 100_000_000_000n,
  })
  const rawPts = buildVolumePlotPoints(samples)
  assert.ok(rawPts.some((p) => p.isGap))
  const reduced = downsamplePreservingExtrema(rawPts, 80)
  assert.ok(reduced.length < rawPts.length)
  assert.ok(reduced.some((p) => p.isGap))
  assert.ok(reduced.some((p) => p.bytes === 10_000_000_000n))
})

test('describeMonitorStatus distinguishes every required monitoring state', () => {
  assert.equal(describeMonitorStatus(null, false).key, 'manual_only')
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: false, lastStatus: 'active'}, false).key,
    'needs_reselection'
  )
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: true, lastStatus: 'paused'}, true).key,
    'paused'
  )
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: false, lastStatus: 'identity_mismatch'}, true).key,
    'identity_mismatch'
  )
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: false, lastStatus: 'unavailable'}, true).key,
    'unavailable'
  )
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: false, lastStatus: 'deferred'}, true).key,
    'deferred'
  )
  assert.equal(
    describeMonitorStatus({enabled: true, consentGranted: true, paused: false, lastStatus: 'active'}, true).key,
    'active'
  )
})
