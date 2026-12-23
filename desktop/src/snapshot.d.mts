export type DeltaDirection = 'increased' | 'decreased' | 'unchanged'

export interface SnapshotRecordView {
  id: number
  scopeId: string
  scopeLabel: string
  schemaVersion: number
  policyVersion: number
  allocationMetric: string
  startedMs: number
  finishedMs: number
  complete: boolean
  allocatedBytes: bigint | null
  fileCount: number
  entriesExamined: number
  unreadableDirs: number
  unreadableFiles: number
  cloudOnlyFiles: number
  skipsRedirect: number
  skipsMount: number
  skipsOther: number
  failureReason: string | null
  volumeAvailableBytes: bigint | null
  volumeTotalBytes: bigint | null
  origin: 'manual' | 'automatic'
}

export interface MonitorStateSummary {
  scopeId: string
  consentGranted: boolean
  enabled: boolean
  paused: boolean
  retentionDays: 7 | 30
  consentGeneration: number
  lastStatus: string
  lastMessage: string | null
  lastFolderRunMs: number | null
  lastVolumeRunMs: number | null
  nextFolderDueMs: number | null
  nextVolumeDueMs: number | null
  updatedMs: number
}

export interface SavedScopeSummaryView {
  scopeId: string
  label: string
  scopeDescription: string
  createdMs: number
  updatedMs: number
  snapshotCount: number
  manualSnapshotCount: number
  autoSnapshotCount: number
  latestSnapshot: SnapshotRecordView | null
  previousSnapshot: SnapshotRecordView | null
  needsFolderSelection: boolean
  monitor: MonitorStateSummary | null
  hasRetainedLocation: boolean
}

export interface IncompatibilityView {
  code: string
  message: string
}

export interface SnapshotComparisonView {
  comparable: boolean
  incompatibilities: IncompatibilityView[]
  previous: SnapshotRecordView
  current: SnapshotRecordView
  folderDeltaBytes: bigint | null
  folderDirection: DeltaDirection | null
  volumeUsedPreviousBytes: bigint | null
  volumeUsedCurrentBytes: bigint | null
  volumeUsedDeltaBytes: bigint | null
  volumeDirection: DeltaDirection | null
  cloudOnlyChanged: boolean
  clockMovedBackwards: boolean
  elapsedMs: number
}

export function parseSignedBytes(raw: string): bigint
export function formatExactUnsignedBytes(bytes: bigint): string
export function formatExactSignedBytes(delta: bigint): string
export function formatSmartUnsignedBytes(bytes: bigint): string
export function formatSmartSignedBytes(delta: bigint): string
export function computeBarPercentages(
  previous: bigint,
  current: bigint
): {previousPct: number; currentPct: number}
export function directionLabel(direction: DeltaDirection | null): string
export function formatSpanDuration(elapsedMs: number): string
export function normalizeMonitorState(raw: unknown): MonitorStateSummary | null
export function normalizeSnapshotRecord(raw: unknown): SnapshotRecordView
export function normalizeScopeSummary(raw: unknown): SavedScopeSummaryView
export function normalizeSnapshotComparison(raw: unknown): SnapshotComparisonView
