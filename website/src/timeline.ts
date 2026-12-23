import { formatElapsedMs } from './format.ts'

export const CHART_GEOMETRY = {
  width: 880,
  height: 248,
  padTop: 28,
  padRight: 20,
  padBottom: 22,
  padLeft: 54,
  plotWidth: 880 - 54 - 20,
  plotHeight: 248 - 28 - 22,
  thumbSize: 16,
} as const

export type TimelineTickKind = 'start' | 'secondary' | 'peak' | 'end'
export type TimelineTickAlign = 'start' | 'center' | 'end'

export interface TimelineTick {
  readonly ms: number
  readonly ratio: number
  readonly percent: number
  readonly kind: TimelineTickKind
  readonly align: TimelineTickAlign
  readonly priority: number
  readonly label: string
  readonly compactLabel: string
}

export interface PositionedTimelineTick extends TimelineTick {
  readonly displayLabel: string
  readonly centerPx: number
  readonly leftPx: number
  readonly rightPx: number
}

export function msToRatio(ms: number, durationMs: number): number {
  if (!Number.isFinite(durationMs) || durationMs <= 0 || !Number.isFinite(ms) || ms <= 0) {
    return 0
  }
  if (ms >= durationMs) {
    return 1
  }
  return ms / durationMs
}

export function ratioToMs(ratio: number, durationMs: number): number {
  if (!Number.isFinite(durationMs) || durationMs <= 0 || !Number.isFinite(ratio) || ratio <= 0) {
    return 0
  }
  if (ratio >= 1) {
    return durationMs
  }
  return ratio * durationMs
}

/**
 * Converts an SVG X coordinate (in viewBox units) to elapsed milliseconds,
 * accounting for left/right plot margins so pointer seeking shares one scale
 * with the curve, peak guide, thumb, and timeline ticks.
 */
export function chartXToMs(
  svgX: number,
  svgViewBoxWidth: number,
  durationMs: number,
  padLeft: number = CHART_GEOMETRY.padLeft,
  padRight: number = CHART_GEOMETRY.padRight,
): number {
  const plotWidth = svgViewBoxWidth - padLeft - padRight
  if (!Number.isFinite(plotWidth) || plotWidth <= 0) {
    return 0
  }
  return ratioToMs((svgX - padLeft) / plotWidth, durationMs)
}

export function buildTimelineTicks(durationMs: number, peakAtMs: number): TimelineTick[] {
  if (!Number.isFinite(durationMs) || durationMs <= 0) {
    return []
  }

  const clampedPeak = Math.min(durationMs, Math.max(0, peakAtMs))
  const candidates: Array<{
    ms: number
    kind: TimelineTickKind
    align: TimelineTickAlign
    priority: number
    label: string
    compactLabel: string
  }> = [
    {
      ms: 0,
      kind: 'start',
      align: 'start',
      priority: 0,
      label: '0:00',
      compactLabel: '0:00',
    },
    {
      ms: 45_000,
      kind: 'secondary',
      align: 'center',
      priority: 2,
      label: formatElapsedMs(45_000),
      compactLabel: formatElapsedMs(45_000),
    },
    {
      ms: 90_000,
      kind: 'secondary',
      align: 'center',
      priority: 1,
      label: formatElapsedMs(90_000),
      compactLabel: formatElapsedMs(90_000),
    },
    {
      ms: clampedPeak,
      kind: 'peak',
      align: 'center',
      priority: 0,
      label: `${formatElapsedMs(clampedPeak)} Peak`,
      compactLabel: formatElapsedMs(clampedPeak),
    },
    {
      ms: durationMs,
      kind: 'end',
      align: 'end',
      priority: 0,
      label: formatElapsedMs(durationMs),
      compactLabel: formatElapsedMs(durationMs),
    },
  ]

  const seen = new Set<string>()
  const ticks: TimelineTick[] = []
  for (const item of candidates) {
    if (item.kind === 'secondary' && (item.ms <= 0 || item.ms >= durationMs || Math.abs(item.ms - clampedPeak) < 8_000)) {
      continue
    }
    const key = `${item.kind}:${item.ms}`
    if (seen.has(key)) continue
    seen.add(key)
    const ratio = msToRatio(item.ms, durationMs)
    ticks.push({
      ...item,
      ratio,
      percent: ratio * 100,
    })
  }

  return ticks.sort((a, b) => a.ms - b.ms || a.priority - b.priority)
}

function estimateLabelWidthPx(text: string): number {
  return Math.ceil(text.length * 7.2) + 2
}

function boundsForTick(tick: TimelineTick, plotWidthPx: number, displayLabel: string): PositionedTimelineTick {
  const width = estimateLabelWidthPx(displayLabel)
  const centerPx = tick.ratio * plotWidthPx
  let leftPx = centerPx - width / 2
  let rightPx = centerPx + width / 2
  if (tick.align === 'start') {
    leftPx = centerPx
    rightPx = centerPx + width
  } else if (tick.align === 'end') {
    leftPx = centerPx - width
    rightPx = centerPx
  }
  return {
    ...tick,
    displayLabel,
    centerPx,
    leftPx,
    rightPx,
  }
}

function overlaps(a: PositionedTimelineTick, b: PositionedTimelineTick, minGapPx: number): boolean {
  return a.leftPx < b.rightPx + minGapPx && b.leftPx < a.rightPx + minGapPx
}

/**
 * Selects visible ticks for a given plot width while preserving true elapsed-time
 * positions. Start, peak, and end ticks are always retained; secondary ticks hide
 * when they would collide. If the full peak label crowds the end label, falls back
 * to its compact timestamp label without moving its coordinate.
 */
export function selectVisibleTicks(
  ticks: readonly TimelineTick[],
  plotWidthPx: number,
  minGapPx = 6,
): PositionedTimelineTick[] {
  const width = Math.max(1, plotWidthPx)
  const primary = ticks.filter((t) => t.priority === 0)
  const secondary = ticks
    .filter((t) => t.priority > 0)
    .sort((a, b) => a.priority - b.priority || a.ms - b.ms)

  const placed: PositionedTimelineTick[] = primary.map((t) =>
    boundsForTick(t, width, t.label),
  )

  const peakIdx = placed.findIndex((t) => t.kind === 'peak')
  if (peakIdx !== -1) {
    const peak = placed[peakIdx]
    const collidesPrimary = placed.some(
      (other, idx) => idx !== peakIdx && overlaps(peak, other, minGapPx),
    )
    if (collidesPrimary) {
      placed[peakIdx] = boundsForTick(peak, width, peak.compactLabel)
    }
  }

  for (const candidate of secondary) {
    const box = boundsForTick(candidate, width, candidate.label)
    const collides = placed.some((other) => overlaps(box, other, minGapPx))
    if (!collides) {
      placed.push(box)
    }
  }

  return placed.sort((a, b) => a.ms - b.ms)
}
