import {readSession} from '../desktop/src/session.mjs'

export const DEFAULT_LIVE_TOLERANCE_BYTES = 512n * 1024n * 1024n
export const MIN_LIVE_SAMPLES = 14
export const MAX_LIVE_SAMPLES = 18
export const MIN_LIVE_DURATION_MS = 14_500
export const MAX_LIVE_DURATION_MS = 18_000
export const MIN_LIVE_GAP_MS = 500
export const MAX_LIVE_GAP_MS = 2_000

/**
 * Computes caller-available bytes from a `fs.statfsSync(..., { bigint: true })` result.
 */
export function availableBytesFromStatfs(stats) {
  if (!stats || typeof stats.bavail !== 'bigint' || typeof stats.bsize !== 'bigint') {
    throw new Error('Invalid filesystem statistics')
  }
  if (stats.bavail < 0n || stats.bsize <= 0n) {
    throw new Error('Invalid filesystem statistics')
  }
  return stats.bavail * stats.bsize
}

/**
 * Parses an optional tolerance override as a canonical non-negative integer string.
 */
export function parseToleranceBytes(raw, fallback = DEFAULT_LIVE_TOLERANCE_BYTES) {
  if (raw === undefined || raw === '') return fallback
  if (typeof raw !== 'string' || !/^(0|[1-9][0-9]*)$/.test(raw)) {
    throw new Error('Invalid live tolerance setting')
  }
  return BigInt(raw)
}

/**
 * Validates a parsed live session against independent statfs bounds and gap rules.
 *
 * Exact 1,000 ms gaps are accepted because real runs can produce them.
 * Error messages are static and never include byte values, paths, or drive identifiers.
 */
export function validateLiveSession(
  live,
  {beforeBytes, afterBytes, toleranceBytes = DEFAULT_LIVE_TOLERANCE_BYTES}
) {
  if (typeof beforeBytes !== 'bigint' || typeof afterBytes !== 'bigint' || typeof toleranceBytes !== 'bigint') {
    throw new Error('Invalid baseline bounds')
  }
  if (beforeBytes < 0n || afterBytes < 0n || toleranceBytes < 0n) {
    throw new Error('Invalid baseline bounds')
  }
  if (!live || !Array.isArray(live.timeline) || live.timeline.length === 0) {
    throw new Error('Invalid live session')
  }

  const sampleCount = live.timeline.length
  const durationMs = live.timeline.at(-1).ms

  if (sampleCount < MIN_LIVE_SAMPLES || sampleCount > MAX_LIVE_SAMPLES) {
    throw new Error('Unexpected 15-second sample count')
  }
  if (durationMs < MIN_LIVE_DURATION_MS || durationMs > MAX_LIVE_DURATION_MS) {
    throw new Error('Unexpected duration')
  }
  if (live.incomplete !== false) {
    throw new Error('Incomplete live run. Check for drive changes or missed samples.')
  }

  const minRef = beforeBytes < afterBytes ? beforeBytes : afterBytes
  const maxRef = beforeBytes > afterBytes ? beforeBytes : afterBytes
  const lowerBound = minRef > toleranceBytes ? minRef - toleranceBytes : 0n
  const upperBound = maxRef + toleranceBytes
  const baseline = live.start
  if (typeof baseline !== 'bigint' || baseline < lowerBound || baseline > upperBound) {
    throw new Error('Live session baseline is outside allowed tolerance')
  }

  if (live.end !== null) {
    const afterLower = afterBytes > toleranceBytes ? afterBytes - toleranceBytes : 0n
    const afterUpper = afterBytes + toleranceBytes
    if (typeof live.end !== 'bigint' || live.end < afterLower || live.end > afterUpper) {
      throw new Error('Live session final reading is outside allowed tolerance')
    }
  }

  for (let i = 1; i < live.timeline.length; i++) {
    const gap = live.timeline[i].ms - live.timeline[i - 1].ms
    if (gap < MIN_LIVE_GAP_MS || gap > MAX_LIVE_GAP_MS) {
      throw new Error('Live session sample gap is outside allowed range')
    }
  }

  return {sampleCount, durationMs}
}

/**
 * Validates a raw v1 JSON live recording through the desktop reader and live assertions.
 */
export function checkLiveSession(rawSession, bounds) {
  let live
  try {
    live = readSession(rawSession)
  } catch {
    throw new Error('Live session failed desktop format validation')
  }
  return validateLiveSession(live, bounds)
}
