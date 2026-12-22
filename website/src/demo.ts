import { formatElapsedMs, formatSignedUsageGb, formatSpokenElapsed, formatUsageGb } from './format.ts'

export interface RawDemoPoint {
  readonly ms: number
  readonly deltaBytes: string | null
}

export interface RawDemoSeries {
  readonly schema: string
  readonly sourceLabel: string
  readonly sampleCount: number
  readonly durationMs: number
  readonly peakBytes: string
  readonly peakAtMs: number
  readonly returnedBytes: string | null
  readonly netBytes: string | null
  readonly incomplete: boolean
  readonly points: readonly RawDemoPoint[]
}

export interface DemoPoint {
  readonly index: number
  readonly ms: number
  readonly deltaBytes: bigint | null
}

export interface DemoSession {
  readonly sourceLabel: string
  readonly sampleCount: number
  readonly durationMs: number
  readonly peakBytes: bigint
  readonly peakAtMs: number
  readonly peakIndex: number
  readonly returnedBytes: bigint | null
  readonly netBytes: bigint | null
  readonly incomplete: boolean
  readonly minDeltaBytes: bigint
  readonly maxDeltaBytes: bigint
  readonly points: readonly DemoPoint[]
}

/**
 * Playback speed multiplier for the saved 2:36 example (~13 s wall time).
 * Accelerated playback never changes sample timestamps.
 */
export const PLAYBACK_SPEED = 12

export function parseDemoSeries(raw: RawDemoSeries): DemoSession {
  if (!Array.isArray(raw.points) || raw.points.length < 2) {
    throw new RangeError('Sanitized demo series must contain at least 2 points')
  }

  let peakIndex = 0
  let minDeltaBytes = 0n
  let maxDeltaBytes = 0n
  const points: DemoPoint[] = raw.points.map((pt, index) => {
    const deltaBytes = pt.deltaBytes === null ? null : BigInt(pt.deltaBytes)
    if (pt.ms === raw.peakAtMs) {
      peakIndex = index
    }
    if (deltaBytes !== null) {
      if (deltaBytes < minDeltaBytes) minDeltaBytes = deltaBytes
      if (deltaBytes > maxDeltaBytes) maxDeltaBytes = deltaBytes
    }
    return { index, ms: pt.ms, deltaBytes }
  })

  return {
    sourceLabel: raw.sourceLabel,
    sampleCount: raw.sampleCount,
    durationMs: raw.durationMs,
    peakBytes: BigInt(raw.peakBytes),
    peakAtMs: raw.peakAtMs,
    peakIndex,
    returnedBytes: raw.returnedBytes === null ? null : BigInt(raw.returnedBytes),
    netBytes: raw.netBytes === null ? null : BigInt(raw.netBytes),
    incomplete: raw.incomplete,
    minDeltaBytes,
    maxDeltaBytes,
    points,
  }
}

export function clampIndex(session: DemoSession, index: number): number {
  const rounded = Math.round(index)
  if (!Number.isFinite(rounded) || rounded <= 0) return 0
  const max = session.points.length - 1
  return rounded >= max ? max : rounded
}

/**
 * Maps a target elapsed millisecond position to the nearest recorded sample index.
 * Earlier sample wins ties, matching WhatGrew's conservative timestamp semantics.
 */
export function findNearestIndexByMs(session: DemoSession, targetMs: number): number {
  if (targetMs <= 0) return 0
  if (targetMs >= session.durationMs) return session.points.length - 1
  let bestIndex = 0
  let bestDist = Math.abs(session.points[0].ms - targetMs)
  for (let i = 1; i < session.points.length; i += 1) {
    const dist = Math.abs(session.points[i].ms - targetMs)
    if (dist < bestDist) {
      bestDist = dist
      bestIndex = i
    }
  }
  return bestIndex
}

export function summarizeAtIndex(session: DemoSession, rawIndex: number) {
  const index = clampIndex(session, rawIndex)
  const point = session.points[index]
  const currentChange = point.deltaBytes
  const isAtStart = index === 0
  const isAtPeak = index === session.peakIndex
  const isAtFinish = index === session.points.length - 1

  const momentTag = isAtStart
    ? 'Baseline'
    : isAtPeak
      ? 'Peak moment'
      : isAtFinish
        ? 'Finish'
        : 'Mid-session reading'

  const valueText = currentChange === null ? 'Missing' : formatSignedUsageGb(currentChange)
  const plainValueText = currentChange === null ? 'Missing' : formatUsageGb(currentChange)
  const elapsedText = formatElapsedMs(point.ms)
  const progressPct = session.durationMs > 0 ? (point.ms / session.durationMs) * 100 : 0

  return {
    index,
    ms: point.ms,
    elapsedText,
    spokenElapsed: formatSpokenElapsed(point.ms),
    deltaBytes: currentChange,
    valueText,
    plainValueText,
    momentTag,
    isAtStart,
    isAtPeak,
    isAtFinish,
    progressPct,
    readingLabel: `${index + 1} of ${session.sampleCount}`,
    announcement: `${momentTag} at ${formatSpokenElapsed(point.ms)}, reading ${index + 1} of ${session.sampleCount}: ${plainValueText} change from start.`,
  }
}

export function buildAccessibleSessionSummary(session: DemoSession): string {
  const net = session.netBytes === null ? 'unknown' : formatUsageGb(session.netBytes)
  const returned = session.returnedBytes === null ? 'unknown' : formatUsageGb(session.returnedBytes)
  return `Saved Windows v2 logical-size recording with ${session.sampleCount} readings over ${formatSpokenElapsed(session.durationMs)}. Peak usage reached ${formatUsageGb(session.peakBytes)} at ${formatSpokenElapsed(session.peakAtMs)}. ${returned} returned from the peak by the end, leaving ${net} still used.`
}
