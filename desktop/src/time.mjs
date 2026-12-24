/**
 * Pure UTC-millisecond time-window helpers with explicit DST handling via Intl.DateTimeFormat.
 * No external dependencies.
 */

export const PRESET_DURATIONS_MS = {
  '1h': 3_600_000,
  '24h': 86_400_000,
  '7d': 604_800_000,
}

const LOCAL_INPUT_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/

export function getLocalTimeZone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'
  } catch {
    return 'UTC'
  }
}

function getZoneParts(utcMs, timeZone) {
  const formatter = new Intl.DateTimeFormat('en-CA', {
    timeZone,
    hour12: false,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  })
  const parts = {}
  for (const part of formatter.formatToParts(new Date(utcMs))) {
    if (part.type !== 'literal') {
      parts[part.type] = Number(part.value)
    }
  }
  const hour = parts.hour === 24 ? 0 : parts.hour
  return {
    year: parts.year,
    month: parts.month,
    day: parts.day,
    hour,
    minute: parts.minute,
    second: parts.second ?? 0,
  }
}

function offsetMinutesAt(utcMs, timeZone) {
  const p = getZoneParts(utcMs, timeZone)
  const asUtc = Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute, p.second)
  return Math.round((asUtc - Math.floor(utcMs / 1000) * 1000) / 60_000)
}

export function formatOffsetLabel(offsetMinutes) {
  const sign = offsetMinutes >= 0 ? '+' : '-'
  const abs = Math.abs(offsetMinutes)
  const hh = String(Math.floor(abs / 60)).padStart(2, '0')
  const mm = String(abs % 60).padStart(2, '0')
  return `UTC${sign}${hh}:${mm}`
}

/**
 * Formats a UTC ms timestamp as a YYYY-MM-DDTHH:mm string in the given timezone.
 */
export function formatLocalInputValue(utcMs, timeZone = getLocalTimeZone()) {
  const p = getZoneParts(utcMs, timeZone)
  const y = String(p.year).padStart(4, '0')
  const m = String(p.month).padStart(2, '0')
  const d = String(p.day).padStart(2, '0')
  const h = String(p.hour).padStart(2, '0')
  const min = String(p.minute).padStart(2, '0')
  return `${y}-${m}-${d}T${h}:${min}`
}

/**
 * Formats a UTC ms timestamp concisely for display in the selected timezone.
 */
export function formatLocalTimestamp(utcMs, timeZone = getLocalTimeZone()) {
  if (typeof utcMs !== 'number' || !Number.isFinite(utcMs)) {
    return 'Unknown time'
  }
  return new Intl.DateTimeFormat(undefined, {
    timeZone,
    month: 'short',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
  }).format(new Date(utcMs))
}

/**
 * Resolves a local wall-clock input ("YYYY-MM-DDTHH:mm") in `timeZone`.
 *
 * Returns:
 * - { status: 'invalid' }
 * - { status: 'nonexistent' } (DST spring-forward gap — refuses to guess)
 * - { status: 'ambiguous', options: [{ utcMs, offsetMinutes, label }, ...] } (DST fold)
 * - { status: 'ok', utcMs, offsetMinutes, label }
 */
export function resolveLocalDateTime(raw, timeZone = getLocalTimeZone()) {
  const match = LOCAL_INPUT_RE.exec(String(raw ?? '').trim())
  if (!match) return {status: 'invalid'}

  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  const hour = Number(match[4])
  const minute = Number(match[5])
  if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59) {
    return {status: 'invalid'}
  }
  const naiveUtc = Date.UTC(year, month - 1, day, hour, minute, 0, 0)
  const check = new Date(naiveUtc)
  if (
    check.getUTCFullYear() !== year ||
    check.getUTCMonth() !== month - 1 ||
    check.getUTCDate() !== day
  ) {
    return {status: 'invalid'}
  }

  // Probe surrounding offsets across +/- 36 hours to catch every DST transition cleanly.
  const offsets = new Set()
  for (let deltaH = -36; deltaH <= 36; deltaH += 6) {
    offsets.add(offsetMinutesAt(naiveUtc + deltaH * 3_600_000, timeZone))
  }
  const candidates = []
  for (const offMin of [...offsets].sort((a, b) => b - a)) {
    const utcMs = naiveUtc - offMin * 60_000
    const parts = getZoneParts(utcMs, timeZone)
    if (
      parts.year === year &&
      parts.month === month &&
      parts.day === day &&
      parts.hour === hour &&
      parts.minute === minute
    ) {
      const actualOff = offsetMinutesAt(utcMs, timeZone)
      if (!candidates.some((c) => c.utcMs === utcMs)) {
        candidates.push({
          utcMs,
          offsetMinutes: actualOff,
          label: `${formatLocalTimestamp(utcMs, timeZone)} (${formatOffsetLabel(actualOff)})`,
        })
      }
    }
  }
  candidates.sort((a, b) => a.utcMs - b.utcMs)

  if (candidates.length === 0) {
    return {status: 'nonexistent'}
  }
  if (candidates.length > 1) {
    return {status: 'ambiguous', options: candidates}
  }
  return {status: 'ok', ...candidates[0]}
}

/**
 * Computes preset elapsed interval [fromMs, untilMs) independent of DST.
 */
export function resolvePresetWindow(preset, nowMs = Date.now()) {
  const dur = PRESET_DURATIONS_MS[preset]
  if (!dur) return null
  return {
    fromMs: nowMs - dur,
    untilMs: nowMs,
  }
}

/**
 * Validates custom resolved UTC boundaries against `nowMs`.
 */
export function validateCustomWindow(fromMs, untilMs, nowMs = Date.now()) {
  if (!Number.isSafeInteger(fromMs) || !Number.isSafeInteger(untilMs)) {
    return 'Enter valid start and end times.'
  }
  if (fromMs >= untilMs) {
    return 'Start time must be before end time.'
  }
  if (untilMs > nowMs) {
    return 'End time cannot be in the future.'
  }
  return null
}
