export interface TimelinePoint {
  ms: number
  available: bigint | null
  change: bigint | null
}

export interface SessionView {
  timeline: TimelinePoint[]
  segments: TimelinePoint[][]
  start: bigint
  minimum: bigint
  end: bigint | null
  peak: bigint
  peakAtMs: number
  net: bigint | null
  returned: bigint | null
  incomplete: boolean
}

export function readSession(result: unknown): SessionView
