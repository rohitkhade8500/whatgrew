import type {SnapshotRecordView} from './snapshot.mjs'

export type HistoryRange = '24h' | '7d' | '30d'

export interface MonitorStateView {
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

export interface VolumeSampleView {
  id: number
  recordedMs: number
  availableBytes: bigint
  totalBytes: bigint
}

export interface HistorySeriesView {
  scopeId: string
  fromMs: number
  untilMs: number
  folderSnapshots: SnapshotRecordView[]
  volumeSamples: VolumeSampleView[]
  monitor: MonitorStateView | null
}

export interface HistoryPlotPoint {
  ms: number
  bytes: bigint | null
  plotGb: number | null
  isGap: boolean
  origin: string | null
  complete: boolean
}

export interface MonitorStatusBadge {
  key: string
  label: string
  tone: 'accent' | 'warn' | 'danger' | 'muted'
  detail: string
}

export const FOLDER_GAP_THRESHOLD_MS: number
export const VOLUME_GAP_THRESHOLD_MS: number
export function rangeDurationMs(range: HistoryRange): number
export function normalizeMonitorState(raw: unknown): MonitorStateView | null
export function normalizeHistorySeries(raw: unknown): HistorySeriesView
export function bigintBytesToPlotGb(bytes: bigint | null): number | null
export function buildFolderPlotPoints(
  snapshots: SnapshotRecordView[],
  gapThresholdMs?: number
): HistoryPlotPoint[]
export function buildVolumePlotPoints(
  samples: VolumeSampleView[],
  gapThresholdMs?: number
): HistoryPlotPoint[]
export function downsamplePreservingExtrema(
  points: HistoryPlotPoint[],
  maxBuckets?: number
): HistoryPlotPoint[]
export function describeMonitorStatus(
  monitor: MonitorStateView | null,
  hasRetainedLocation: boolean
): MonitorStatusBadge
