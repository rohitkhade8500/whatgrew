import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import {
  buildTimelineTicks,
  chartXToMs,
  CHART_GEOMETRY,
  msToRatio,
  selectVisibleTicks,
} from '../src/timeline.ts'

const websiteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const rawDemoPath = path.resolve(websiteRoot, '..', 'docs', 'demo', 'demo-session.json')
const rawDemo = JSON.parse(fs.readFileSync(rawDemoPath, 'utf8'))

// Independently derive duration and earliest peak timestamp from docs/demo/demo-session.json
const durationMs = rawDemo.samples.at(-1).elapsed_ms
let minAvail = BigInt(rawDemo.samples[0].available_bytes)
let peakAtMs = 0
for (const sample of rawDemo.samples) {
  if (sample.available_bytes === null) continue
  const avail = BigInt(sample.available_bytes)
  if (avail < minAvail) {
    minAvail = avail
    peakAtMs = sample.elapsed_ms
  }
}

test('timeline coordinate math uses exact elapsed timestamps from the saved recording', () => {
  assert.equal(durationMs, 156860)
  assert.equal(peakAtMs, 119001)

  assert.equal(msToRatio(0, durationMs), 0)
  assert.equal(msToRatio(durationMs, durationMs), 1)
  assert.equal(msToRatio(-500, durationMs), 0)
  assert.equal(msToRatio(durationMs + 1000, durationMs), 1)

  const peakRatio = msToRatio(peakAtMs, durationMs)
  assert.ok(Math.abs(peakRatio - 119001 / 156860) < 1e-12)
  assert.ok(peakRatio > 0.758 && peakRatio < 0.759, `expected peak near 75.86%, got ${peakRatio * 100}%`)

  // Chart X-coordinate inversion accounts for plot padding
  const { width, padLeft, plotWidth } = CHART_GEOMETRY
  assert.equal(chartXToMs(padLeft, width, durationMs), 0)
  assert.equal(chartXToMs(padLeft + plotWidth, width, durationMs), durationMs)
  assert.equal(chartXToMs(0, width, durationMs), 0)
  assert.equal(chartXToMs(width, width, durationMs), durationMs)
  const peakSvgX = padLeft + peakRatio * plotWidth
  assert.ok(Math.abs(chartXToMs(peakSvgX, width, durationMs) - peakAtMs) < 0.001)
})

test('timeline tick positions match actual elapsed ratios instead of even spacing', () => {
  const ticks = buildTimelineTicks(durationMs, peakAtMs)
  const startTick = ticks.find((t) => t.kind === 'start')
  const peakTick = ticks.find((t) => t.kind === 'peak')
  const endTick = ticks.find((t) => t.kind === 'end')

  assert.ok(startTick && peakTick && endTick)
  assert.equal(startTick.label, '0:00')
  assert.equal(startTick.ratio, 0)

  assert.equal(peakTick.ms, 119001)
  assert.equal(peakTick.label, '1:59 Peak')
  assert.ok(Math.abs(peakTick.percent - 75.864465) < 0.001, `peak at ${peakTick.percent}%`)

  assert.equal(endTick.ms, 156860)
  assert.equal(endTick.label, '2:36')
  assert.equal(endTick.percent, 100)

  const tick45 = ticks.find((t) => t.ms === 45_000)
  const tick90 = ticks.find((t) => t.ms === 90_000)
  assert.ok(tick45 && tick90)
  assert.ok(Math.abs(tick45.percent - (45_000 / 156860) * 100) < 0.001, '0:45 must sit at 28.69%, not 25%')
  assert.ok(Math.abs(tick90.percent - (90_000 / 156860) * 100) < 0.001, '1:30 must sit at 57.38%, not 50%')
})

test('secondary ticks hide cleanly on narrow widths without displacing start, peak, or end', () => {
  const ticks = buildTimelineTicks(durationMs, peakAtMs)

  for (const plotWidthPx of [260, 300, 360, 620, 800, 960]) {
    const visible = selectVisibleTicks(ticks, plotWidthPx)
    const start = visible.find((t) => t.kind === 'start')
    const peak = visible.find((t) => t.kind === 'peak')
    const end = visible.find((t) => t.kind === 'end')

    assert.ok(start && peak && end, `start/peak/end required at plot width ${plotWidthPx}px`)
    assert.ok(Math.abs(peak.percent - (119001 / 156860) * 100) < 0.001)

    // Verify no bounding boxes overlap in horizontal pixel coordinates
    const sorted = [...visible].sort((a, b) => a.leftPx - b.leftPx)
    for (let i = 1; i < sorted.length; i += 1) {
      assert.ok(
        sorted[i].leftPx >= sorted[i - 1].rightPx + 4,
        `tick collision at ${plotWidthPx}px between "${sorted[i - 1].displayLabel}" and "${sorted[i].displayLabel}"`,
      )
    }
  }
})
