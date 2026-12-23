/**
 * Strict allowlist plain-text report generator for WhatGrew (M26).
 *
 * Security model:
 * - Constructs fresh plain-text output solely from approved primitive measurements
 *   (booleans, safe relative durations, exact BigInt byte totals, and static
 *   enum-mapped copy).
 * - Never serializes raw SessionView, ActivityView, or SnapshotComparisonView objects
 *   and never echoes untrusted strings (paths, filenames, folder labels, usernames,
 *   machine names, volume IDs, scope IDs, categories, error text, or timestamps).
 * - Exact BigInt arithmetic preserves full u64/i128 precision above 2^53 (P23).
 */

import {formatElapsedMs} from './format.mjs'
import {
  formatExactSignedBytes,
  formatExactUnsignedBytes,
  formatSmartSignedBytes,
  formatSmartUnsignedBytes,
  formatSpanDuration,
} from './snapshot.mjs'

export const REPORT_ATTRIBUTION_FOOTER =
  'Generated locally with WhatGrew\nhttps://github.com/rohitkhade8500/whatgrew'

const STATIC_INCOMPATIBILITY_TEXT = Object.freeze({
  same_snapshot: 'Two different snapshots are required for a comparison.',
  different_scope: 'Observations do not belong to the same saved location.',
  root_changed: 'The monitored folder identity changed between observations.',
  volume_changed: 'The underlying volume changed between observations.',
  schema_mismatch: 'Snapshot format versions differ.',
  policy_mismatch: 'Scan exclusion policies differ.',
  metric_mismatch: 'Allocation measurement metrics differ.',
  previous_incomplete: 'The earlier snapshot is incomplete.',
  current_incomplete: 'The latest snapshot is incomplete.',
  missing_bytes: 'A required byte total is unavailable.',
})

function safeNonNegInt(value) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return 0
  return Math.floor(value)
}

function safeBigIntUnsigned(value) {
  if (typeof value === 'bigint' && value >= 0n) return value
  return null
}

function safeBigIntSigned(value) {
  if (typeof value === 'bigint') return value
  return null
}

function asciiSpaces(text) {
  return text.replace(/\u00a0/g, ' ')
}

function formatUnsignedPair(bytes) {
  return asciiSpaces(`${formatSmartUnsignedBytes(bytes)} (${formatExactUnsignedBytes(bytes)})`)
}

function formatSignedPair(bytes) {
  return asciiSpaces(`${formatSmartSignedBytes(bytes)} (${formatExactSignedBytes(bytes)})`)
}

function formatPlainSpan(ms) {
  return asciiSpaces(formatSpanDuration(ms))
}

function appendAttribution(lines, includeAttribution) {
  if (includeAttribution) {
    lines.push('')
    lines.push(REPORT_ATTRIBUTION_FOOTER)
  }
  return lines.join('\n')
}

function recordingMetricText(version) {
  if (version === 3) {
    return 'Volume free-space readings with allocated_unique folder measurement (hard links counted once per batch; cloud placeholders excluded).'
  }
  if (version === 2) {
    return 'Volume free-space readings with legacy logical file sizes (hard links may be counted more than once; cloud placeholders excluded).'
  }
  return 'Volume free-space readings only (no watched folders).'
}

/**
 * Generates a redacted plain-text report from a completed task recording.
 * Only approved numeric/boolean fields are read (P09, P12, P13, P23, P24).
 */
export function buildRecordingReport(source, options = {}) {
  const includeAttribution = options.includeAttribution !== false
  const version = source?.version === 3 ? 3 : source?.version === 2 ? 2 : 1
  const timelineLen = Array.isArray(source?.timeline) ? source.timeline.length : 0
  const lastMs =
    timelineLen > 0 ? safeNonNegInt(source.timeline[timelineLen - 1]?.ms) : safeNonNegInt(source?.durationMs)
  const peak = safeBigIntUnsigned(source?.peak ?? source?.peakBytes) ?? 0n
  const returned = safeBigIntUnsigned(source?.returned ?? source?.returnedBytes)
  const net = safeBigIntSigned(source?.net ?? source?.netBytes)
  const incomplete = Boolean(source?.incomplete)
  const hasIncompleteFolderScan = Boolean(source?.hasIncompleteFolderScan)

  const lines = [
    'WhatGrew — Task recording summary',
    '',
    `Duration: ${formatElapsedMs(lastMs)}`,
    `Peak disk usage: ${formatUnsignedPair(peak)}`,
    `Space returned: ${returned !== null ? formatUnsignedPair(returned) : 'Unavailable (final reading missing)'}`,
    `Final net change: ${net !== null ? formatSignedPair(net) : 'Unavailable (final reading missing)'}`,
    `Coverage: ${incomplete ? 'Incomplete (one or more volume readings were unavailable)' : hasIncompleteFolderScan ? 'Volume complete (one or more folder scans were incomplete)' : 'Complete'}`,
    '',
    `Measurement: ${recordingMetricText(version)}`,
    'Limitations: Volume readings include concurrent activity across the whole drive. Shorter spikes between samples can be missed. Does not identify which app or process caused disk changes.',
  ]

  return appendAttribution(lines, includeAttribution)
}

/**
 * Generates a redacted plain-text report from a completed recent investigation.
 * Never includes file names, folder paths, labels, timestamps, or app categories (P10, P12, P13).
 */
export function buildInvestigationReport(source, options = {}) {
  const includeAttribution = options.includeAttribution !== false
  const fromMs = safeNonNegInt(source?.fromMs)
  const untilMs = safeNonNegInt(source?.untilMs)
  const windowDurationMs =
    typeof source?.windowDurationMs === 'number'
      ? safeNonNegInt(source.windowDurationMs)
      : Math.max(0, untilMs - fromMs)

  const createdCount = safeNonNegInt(source?.createdCount)
  const createdBytes = safeBigIntUnsigned(source?.createdBytes) ?? 0n
  const modifiedCount = safeNonNegInt(source?.modifiedCount)
  const modifiedBytes = safeBigIntUnsigned(source?.modifiedBytes) ?? 0n
  const unknownTime = safeNonNegInt(source?.unknownTime)
  const budgetHit = Boolean(source?.budgetHit)
  const hadUnavailableBirth = Boolean(source?.hadUnavailableBirth)

  const statusText =
    source?.status === 'complete'
      ? 'Complete'
      : source?.status === 'partial'
        ? budgetHit
          ? 'Partial (safety scan limit reached)'
          : 'Partial (some entries could not be examined)'
        : source?.status === 'cancelled'
          ? 'Cancelled'
          : 'Unavailable'

  const rawSkips = source?.skips ?? {}
  const skipParts = []
  const pushSkip = (count, singular, plural) => {
    const n = safeNonNegInt(count)
    if (n > 0) skipParts.push(`${n} ${n === 1 ? singular : plural}`)
  }
  pushSkip(rawSkips.symlinks, 'symlink', 'symlinks')
  pushSkip(rawSkips.junctions, 'junction', 'junctions')
  pushSkip(rawSkips.redirects, 'redirect', 'redirects')
  pushSkip(rawSkips.placeholders, 'cloud placeholder', 'cloud placeholders')
  pushSkip(rawSkips.mounts, 'nested mount', 'nested mounts')
  pushSkip(rawSkips.special, 'special file', 'special files')
  pushSkip(rawSkips.unreadable, 'unreadable entry', 'unreadable entries')
  pushSkip(rawSkips.depthLimit, 'depth-limited item', 'depth-limited items')

  const lines = [
    'WhatGrew — Recent storage investigation summary',
    '',
    `Time window: ${formatPlainSpan(windowDurationMs)}`,
    `Created files: ${new Intl.NumberFormat('en-US').format(createdCount)} — ${formatUnsignedPair(createdBytes)}`,
    `Modified files: ${new Intl.NumberFormat('en-US').format(modifiedCount)} — ${formatUnsignedPair(modifiedBytes)}`,
    `Coverage: ${statusText}`,
    `Aggregate exclusions: ${skipParts.length > 0 ? skipParts.join(', ') : 'None'}`,
  ]
  if (unknownTime > 0) {
    lines.push(`Entries with unknown timestamps: ${new Intl.NumberFormat('en-US').format(unknownTime)}`)
  }
  if (hadUnavailableBirth) {
    lines.push('Creation-time note: Birth timestamps were unavailable on some files.')
  }
  lines.push('')
  lines.push('Recently modified file sizes do not establish measured historical growth.')
  lines.push(
    'Measurement: Current allocated space on disk for qualifying local files only. File contents were not read. File names, paths, timestamps, and app categories are omitted for privacy.'
  )

  return appendAttribution(lines, includeAttribution)
}

/**
 * Generates a redacted plain-text report from a folder snapshot comparison.
 * Suppresses all numeric growth claims when snapshots are incompatible or incomplete (P11, P17).
 */
export function buildComparisonReport(source, options = {}) {
  const includeAttribution = options.includeAttribution !== false
  const prev = source?.previous
  const curr = source?.current
  const prevComplete = Boolean(prev?.complete)
  const currComplete = Boolean(curr?.complete)
  const prevBytes = safeBigIntUnsigned(prev?.allocatedBytes)
  const currBytes = safeBigIntUnsigned(curr?.allocatedBytes)
  const folderDelta = safeBigIntSigned(source?.folderDeltaBytes)
  const volDelta = safeBigIntSigned(source?.volumeUsedDeltaBytes)
  const elapsedMs = safeNonNegInt(source?.elapsedMs)
  const comparable =
    Boolean(source?.comparable) &&
    prevComplete &&
    currComplete &&
    prevBytes !== null &&
    currBytes !== null &&
    folderDelta !== null

  const lines = [
    'WhatGrew — Folder snapshot comparison summary',
    '',
    `Elapsed interval: ${formatPlainSpan(elapsedMs)}`,
  ]

  if (!comparable) {
    lines.push('Coverage: Incompatible or incomplete snapshots')
    lines.push('Measured folder change: Unavailable (no numeric growth is reported)')
    const rawItems = Array.isArray(source?.incompatibilities) ? source.incompatibilities : []
    const seen = new Set()
    for (const item of rawItems) {
      const code = typeof item?.code === 'string' ? item.code : ''
      const safeMsg = STATIC_INCOMPATIBILITY_TEXT[code]
      if (safeMsg && !seen.has(code)) {
        seen.add(code)
        lines.push(`- ${safeMsg}`)
      }
    }
    if (seen.size === 0) {
      lines.push('- Required comparability or completeness checks were not satisfied.')
    }
  } else {
    lines.push(`Earlier folder allocation: ${formatUnsignedPair(prevBytes)}`)
    lines.push(`Current folder allocation: ${formatUnsignedPair(currBytes)}`)
    lines.push(`Measured net change: ${formatSignedPair(folderDelta)}`)
    lines.push('Coverage: Complete on both observations')
    if (volDelta !== null) {
      lines.push(`Volume-wide change (separate reading): ${formatSignedPair(volDelta)}`)
    }
    const metricDesc =
      curr?.allocationMetric === 'allocated_unique_v1'
        ? 'allocated_unique_v1 (complete all-files allocation; hard links counted once inside the folder; cloud placeholders excluded)'
        : 'complete all-files allocation'
    lines.push('')
    lines.push(`Measurement: ${metricDesc}.`)
    lines.push(
      'Limitations: Does not identify which app or process caused changes. Volume-wide changes reflect all activity on the drive independently of this folder.'
    )
    if (source?.cloudOnlyChanged) {
      lines.push(
        'Note: Cloud-only placeholder count changed between observations (placeholders are excluded from allocated totals).'
      )
    }
    if (source?.clockMovedBackwards) {
      lines.push('Note: System clock moved backwards between observations.')
    }
  }

  lines.push('Folder labels, paths, file names, timestamps, and identifiers are omitted for privacy.')
  return appendAttribution(lines, includeAttribution)
}

/**
 * Deterministic generation guard for asynchronous clipboard writes so a late promise
 * resolving after a dialog closes or a report preview changes cannot set stale status.
 */
export function createReportCopyGuard() {
  let seq = 0
  let open = false
  return {
    reset(isOpen) {
      seq += 1
      open = Boolean(isOpen)
      return seq
    },
    beginCopy() {
      if (!open) return null
      seq += 1
      return seq
    },
    isCurrent(token) {
      return open && token !== null && token === seq
    },
    invalidate() {
      seq += 1
    },
  }
}

/**
 * Explicit write-only clipboard helper accepting an injectable provider for tests (P14, P15, P16).
 * Never reads clipboard contents and never claims success when copying fails.
 */
export async function copyReportText(text, provider) {
  const writer =
    provider ??
    (typeof navigator !== 'undefined' && navigator?.clipboard?.writeText
      ? (value) => navigator.clipboard.writeText(value)
      : null)
  if (typeof writer !== 'function') {
    return {
      ok: false,
      error: "Clipboard access is unavailable. Select the preview text above and copy it manually.",
    }
  }
  try {
    await writer(String(text))
    return {ok: true, error: null}
  } catch {
    return {
      ok: false,
      error: "Couldn't copy automatically. Select the preview text above and copy it manually.",
    }
  }
}
