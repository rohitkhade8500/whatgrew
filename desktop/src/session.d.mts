export interface TimelinePoint {
  ms: number
  available: bigint | null
  change: bigint | null
}

export interface FolderObservationView {
  startedMs: number
  finishedMs: number
  bytes: bigint | null
  files: number
  unreadableDirs: number
  cloudOnlyFiles: number
  complete: boolean
}

export interface FolderView {
  label: string
  observations: FolderObservationView[]
  peakChange: bigint | null
  finalChange: bigint | null
  incomplete: boolean
  cloudOnlyFiles: number
  unreadableDirs: number
}

export interface ScanInterval {
  startMs: number
  endMs: number
}

export interface SessionView {
  version: 1 | 2 | 3
  folderMetric: 'logical' | 'allocated_unique' | null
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
  folders: FolderView[]
  watchedAllocatedBytes: Array<bigint | null>
  watchedFinalChange: bigint | null
  unexplainedFinal: bigint | null
  scanIntervals: ScanInterval[]
}

export function readSession(result: unknown): SessionView
