/**
 * Strict BigInt parsing and presentation helpers for M23 recent-activity payloads.
 */

const CANONICAL_U64_RE = /^(0|[1-9][0-9]*)$/
const U64_MAX = (1n << 64n) - 1n

export function parseU64String(raw) {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > 20 || !CANONICAL_U64_RE.test(raw)) {
    throw new Error('Invalid byte count')
  }
  const value = BigInt(raw)
  if (value > U64_MAX) {
    throw new Error('Byte count out of range')
  }
  return value
}

export function normalizeActivityRow(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid activity row')
  }
  if (raw.bucket !== 'created' && raw.bucket !== 'modified') {
    throw new Error('Invalid activity bucket')
  }
  return {
    id: String(raw.id),
    label: String(raw.label),
    relParent: String(raw.rel_parent ?? ''),
    bucket: raw.bucket,
    relevantMs: Number(raw.relevant_ms),
    allocatedBytes: parseU64String(raw.allocated_bytes),
    category: {
      id: String(raw.category?.id ?? 'other'),
      label: String(raw.category?.label ?? 'Other files'),
      hint: String(raw.category?.hint ?? ''),
    },
    revealToken: typeof raw.reveal_token === 'string' ? raw.reveal_token : null,
  }
}

export function normalizeActivityResult(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid activity result')
  }
  const status = raw.status
  if (
    status !== 'complete' &&
    status !== 'partial' &&
    status !== 'cancelled' &&
    status !== 'unavailable'
  ) {
    throw new Error('Invalid activity status')
  }
  const skipsRaw = raw.skips ?? {}
  const skips = {
    symlinks: Number(skipsRaw.symlinks ?? 0),
    junctions: Number(skipsRaw.junctions ?? 0),
    redirects: Number(skipsRaw.redirects ?? 0),
    placeholders: Number(skipsRaw.placeholders ?? 0),
    mounts: Number(skipsRaw.mounts ?? 0),
    special: Number(skipsRaw.special ?? 0),
    unreadable: Number(skipsRaw.unreadable ?? 0),
    depthLimit: Number(skipsRaw.depth_limit ?? 0),
  }
  const totalSkips = Object.values(skips).reduce((sum, n) => sum + (Number.isFinite(n) ? n : 0), 0)

  return {
    requestId: typeof raw.request_id === 'string' ? raw.request_id : '',
    scanId: Number(raw.scan_id),
    status,
    fromMs: Number(raw.from_ms),
    untilMs: Number(raw.until_ms),
    scopeLabel: String(raw.scope_label ?? 'Selected folder'),
    scopeDescription: String(raw.scope_description ?? 'Local folder'),
    createdBytes: parseU64String(raw.created_bytes),
    modifiedBytes: parseU64String(raw.modified_bytes),
    createdCount: Number(raw.created_count ?? 0),
    modifiedCount: Number(raw.modified_count ?? 0),
    unknownTime: Number(raw.unknown_time ?? 0),
    entriesExamined: Number(raw.entries_examined ?? 0),
    skips,
    totalSkips,
    limit: Number(raw.limit ?? 50),
    allRows: Array.isArray(raw.all_rows) ? raw.all_rows.map(normalizeActivityRow) : [],
    createdRows: Array.isArray(raw.created_rows) ? raw.created_rows.map(normalizeActivityRow) : [],
    modifiedRows: Array.isArray(raw.modified_rows) ? raw.modified_rows.map(normalizeActivityRow) : [],
    budgetHit: Boolean(raw.budget_hit),
    hadUnavailableBirth: Boolean(raw.had_unavailable_birth),
    canReveal: Boolean(raw.can_reveal),
  }
}

export function formatExactBytes(bytes) {
  return `${new Intl.NumberFormat().format(bytes)} bytes`
}

export function summarizeSkipReasons(skips) {
  const items = []
  if (skips.symlinks > 0) items.push({label: 'Symlinks', count: skips.symlinks})
  if (skips.junctions > 0) items.push({label: 'Junctions', count: skips.junctions})
  if (skips.redirects > 0) items.push({label: 'Other redirects', count: skips.redirects})
  if (skips.placeholders > 0) items.push({label: 'Cloud-only placeholders', count: skips.placeholders})
  if (skips.mounts > 0) items.push({label: 'Nested mounts', count: skips.mounts})
  if (skips.special > 0) items.push({label: 'Special files', count: skips.special})
  if (skips.unreadable > 0) items.push({label: 'Unreadable items', count: skips.unreadable})
  if (skips.depthLimit > 0) items.push({label: 'Depth limit reached', count: skips.depthLimit})
  return items
}
