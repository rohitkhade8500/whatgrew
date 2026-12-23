import type {ActivitySkipsView, ActivityStatus} from './activity.mjs'
import type {SnapshotComparisonView} from './snapshot.mjs'

export interface ReportOptions {
  includeAttribution?: boolean
}

export interface RecordingReportInput {
  version: 1 | 2 | 3
  timeline?: Array<{ms: number}>
  durationMs?: number
  peak?: bigint
  peakBytes?: bigint
  returned?: bigint | null
  returnedBytes?: bigint | null
  net?: bigint | null
  netBytes?: bigint | null
  incomplete: boolean
  hasIncompleteFolderScan?: boolean
}

export interface InvestigationReportInput {
  fromMs?: number
  untilMs?: number
  windowDurationMs?: number
  createdCount: number
  createdBytes: bigint
  modifiedCount: number
  modifiedBytes: bigint
  status: ActivityStatus
  skips: ActivitySkipsView
  unknownTime: number
  budgetHit?: boolean
  hadUnavailableBirth?: boolean
}

export type ComparisonReportInput = SnapshotComparisonView

export const REPORT_ATTRIBUTION_FOOTER: string

export function buildRecordingReport(
  source: RecordingReportInput,
  options?: ReportOptions
): string

export function buildInvestigationReport(
  source: InvestigationReportInput,
  options?: ReportOptions
): string

export function buildComparisonReport(
  source: ComparisonReportInput,
  options?: ReportOptions
): string

export interface ReportCopyGuard {
  reset(isOpen: boolean): number
  beginCopy(): number | null
  isCurrent(token: number | null): boolean
  invalidate(): void
}

export function createReportCopyGuard(): ReportCopyGuard

export function copyReportText(
  text: string,
  provider?: (value: string) => Promise<void> | void
): Promise<{ok: true; error: null} | {ok: false; error: string}>
