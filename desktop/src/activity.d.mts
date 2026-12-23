export interface ActivityCategory {
  id: string
  label: string
  hint: string
}

export interface ActivityRow {
  id: string
  label: string
  relParent: string
  bucket: 'created' | 'modified'
  relevantMs: number
  allocatedBytes: bigint
  category: ActivityCategory
  revealToken: string | null
}

export interface ActivitySkips {
  symlinks: number
  junctions: number
  redirects: number
  placeholders: number
  mounts: number
  special: number
  unreadable: number
  depthLimit: number
}

export interface ActivityView {
  requestId: string
  scanId: number
  status: 'complete' | 'partial' | 'cancelled' | 'unavailable'
  fromMs: number
  untilMs: number
  scopeLabel: string
  scopeDescription: string
  createdBytes: bigint
  modifiedBytes: bigint
  createdCount: number
  modifiedCount: number
  unknownTime: number
  entriesExamined: number
  skips: ActivitySkips
  totalSkips: number
  limit: number
  allRows: ActivityRow[]
  createdRows: ActivityRow[]
  modifiedRows: ActivityRow[]
  budgetHit: boolean
  hadUnavailableBirth: boolean
  canReveal: boolean
}

export function parseU64String(raw: string): bigint
export function normalizeActivityRow(raw: unknown): ActivityRow
export function normalizeActivityResult(raw: unknown): ActivityView
export function formatExactBytes(bytes: bigint): string
export function summarizeSkipReasons(
  skips: ActivitySkips
): Array<{label: string; count: number}>
