/**
 * Strict BigInt parsing, exact signed delta formatting, and proportional bar helpers
 * for M24 manual folder snapshots and measured comparisons.
 */

import {parseU64String} from './activity.mjs'

const CANONICAL_I128_RE = /^(0|-?[1-9][0-9]*)$/
const MINUS = '\u2212'

export function parseSignedBytes(raw) {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > 40 || !CANONICAL_I128_RE.test(raw)) {
    throw new Error('Invalid signed byte delta')
  }
  return BigInt(raw)
}

export function formatExactUnsignedBytes(bytes) {
  return `${new Intl.NumberFormat().format(bytes)} ${bytes === 1n ? 'byte' : 'bytes'}`
}

export function formatExactSignedBytes(delta) {
  if (delta === 0n) return '0 bytes'
  const abs = delta < 0n ? -delta : delta
  const sign = delta < 0n ? MINUS : '+'
  return `${sign}${new Intl.NumberFormat().format(abs)} ${abs === 1n ? 'byte' : 'bytes'}`
}

function formatScaledDecimal(abs, divisor, unit) {
  // Round half-up to 2 decimal places using integer BigInt math only.
  const scaled = (abs * 100n + divisor / 2n) / divisor
  const whole = scaled / 100n
  const frac = (scaled % 100n).toString().padStart(2, '0')
  return `${new Intl.NumberFormat().format(whole)}.${frac}\u00a0${unit}`
}

export function formatSmartUnsignedBytes(bytes) {
  if (bytes >= 1_000_000_000n) return formatScaledDecimal(bytes, 1_000_000_000n, 'GB')
  if (bytes >= 1_000_000n) return formatScaledDecimal(bytes, 1_000_000n, 'MB')
  if (bytes >= 1_000n) return formatScaledDecimal(bytes, 1_000n, 'KB')
  return formatExactUnsignedBytes(bytes)
}

export function formatSmartSignedBytes(delta) {
  if (delta === 0n) return '0\u00a0bytes'
  const abs = delta < 0n ? -delta : delta
  const sign = delta < 0n ? MINUS : '+'
  return `${sign}${formatSmartUnsignedBytes(abs)}`
}

export function computeBarPercentages(previous, current) {
  const max = previous > current ? previous : current
  if (max <= 0n) {
    return {previousPct: 0, currentPct: 0}
  }
  const previousPct = Number((previous * 1000n) / max) / 10
  const currentPct = Number((current * 1000n) / max) / 10
  return {previousPct, currentPct}
}

export function directionLabel(direction) {
  if (direction === 'increased') return 'Increased'
  if (direction === 'decreased') return 'Decreased'
  return 'Unchanged'
}

export function formatSpanDuration(elapsedMs) {
  if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return '—'
  const totalMinutes = Math.floor(elapsedMs / 60_000)
  if (totalMinutes < 1) {
    const secs = Math.floor(elapsedMs / 1_000)
    return `${secs}\u00a0s`
  }
  const days = Math.floor(totalMinutes / 1_440)
  const hours = Math.floor((totalMinutes % 1_440) / 60)
  const mins = totalMinutes % 60
  if (days > 0) {
    return hours > 0 ? `${days}\u00a0d ${hours}\u00a0h` : `${days}\u00a0d`
  }
  if (hours > 0) {
    return mins > 0 ? `${hours}\u00a0h ${mins}\u00a0min` : `${hours}\u00a0h`
  }
  return `${mins}\u00a0min`
}

export function normalizeMonitorState(raw) {
  if (!raw || typeof raw !== 'object') return null
  return {
    scopeId: String(raw.scope_id),
    consentGranted: Boolean(raw.consent_granted),
    enabled: Boolean(raw.enabled),
    paused: Boolean(raw.paused),
    retentionDays: Number(raw.retention_days) === 7 ? 7 : 30,
    consentGeneration: Number(raw.consent_generation ?? 0),
    lastStatus: String(raw.last_status ?? 'manual_only'),
    lastMessage: typeof raw.last_message === 'string' ? raw.last_message : null,
    lastFolderRunMs: raw.last_folder_run_ms === null ? null : Number(raw.last_folder_run_ms),
    lastVolumeRunMs: raw.last_volume_run_ms === null ? null : Number(raw.last_volume_run_ms),
    nextFolderDueMs: raw.next_folder_due_ms === null ? null : Number(raw.next_folder_due_ms),
    nextVolumeDueMs: raw.next_volume_due_ms === null ? null : Number(raw.next_volume_due_ms),
    updatedMs: Number(raw.updated_ms ?? 0),
  }
}

export function normalizeSnapshotRecord(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid snapshot record')
  }
  return {
    id: Number(raw.id),
    scopeId: String(raw.scope_id),
    scopeLabel: String(raw.scope_label),
    schemaVersion: Number(raw.schema_version),
    policyVersion: Number(raw.policy_version),
    allocationMetric: String(raw.allocation_metric),
    startedMs: Number(raw.started_ms),
    finishedMs: Number(raw.finished_ms),
    complete: Boolean(raw.complete),
    allocatedBytes: raw.allocated_bytes === null ? null : parseU64String(raw.allocated_bytes),
    fileCount: Number(raw.file_count ?? 0),
    entriesExamined: Number(raw.entries_examined ?? 0),
    unreadableDirs: Number(raw.unreadable_dirs ?? 0),
    unreadableFiles: Number(raw.unreadable_files ?? 0),
    cloudOnlyFiles: Number(raw.cloud_only_files ?? 0),
    skipsRedirect: Number(raw.skips_redirect ?? 0),
    skipsMount: Number(raw.skips_mount ?? 0),
    skipsOther: Number(raw.skips_other ?? 0),
    failureReason: typeof raw.failure_reason === 'string' ? raw.failure_reason : null,
    volumeAvailableBytes:
      raw.volume_available_bytes === null ? null : parseU64String(raw.volume_available_bytes),
    volumeTotalBytes: raw.volume_total_bytes === null ? null : parseU64String(raw.volume_total_bytes),
    origin: raw.origin === 'automatic' ? 'automatic' : 'manual',
  }
}

export function normalizeScopeSummary(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid saved scope summary')
  }
  return {
    scopeId: String(raw.scope_id),
    label: String(raw.label),
    scopeDescription: String(raw.scope_description ?? 'Local folder'),
    createdMs: Number(raw.created_ms),
    updatedMs: Number(raw.updated_ms),
    snapshotCount: Number(raw.snapshot_count ?? 0),
    manualSnapshotCount: Number(raw.manual_snapshot_count ?? raw.snapshot_count ?? 0),
    autoSnapshotCount: Number(raw.auto_snapshot_count ?? 0),
    latestSnapshot: raw.latest_snapshot ? normalizeSnapshotRecord(raw.latest_snapshot) : null,
    previousSnapshot: raw.previous_snapshot ? normalizeSnapshotRecord(raw.previous_snapshot) : null,
    needsFolderSelection: Boolean(raw.needs_folder_selection),
    monitor: normalizeMonitorState(raw.monitor),
    hasRetainedLocation: Boolean(raw.has_retained_location),
  }
}

export function normalizeSnapshotComparison(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid snapshot comparison')
  }
  const dir = (v) => (v === 'increased' || v === 'decreased' || v === 'unchanged' ? v : null)
  return {
    comparable: Boolean(raw.comparable),
    incompatibilities: Array.isArray(raw.incompatibilities)
      ? raw.incompatibilities.map((item) => ({
          code: String(item.code),
          message: String(item.message),
        }))
      : [],
    previous: normalizeSnapshotRecord(raw.previous),
    current: normalizeSnapshotRecord(raw.current),
    folderDeltaBytes: raw.folder_delta_bytes === null ? null : parseSignedBytes(raw.folder_delta_bytes),
    folderDirection: dir(raw.folder_direction),
    volumeUsedPreviousBytes:
      raw.volume_used_previous_bytes === null ? null : parseU64String(raw.volume_used_previous_bytes),
    volumeUsedCurrentBytes:
      raw.volume_used_current_bytes === null ? null : parseU64String(raw.volume_used_current_bytes),
    volumeUsedDeltaBytes:
      raw.volume_used_delta_bytes === null ? null : parseSignedBytes(raw.volume_used_delta_bytes),
    volumeDirection: dir(raw.volume_direction),
    cloudOnlyChanged: Boolean(raw.cloud_only_changed),
    clockMovedBackwards: Boolean(raw.clock_moved_backwards),
    elapsedMs: Number(raw.elapsed_ms ?? 0),
  }
}
