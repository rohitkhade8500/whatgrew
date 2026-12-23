export const BYTES_PER_GB = 1_000_000_000n

/**
 * Formats an exact integer byte count in decimal GB (1 GB = 1,000,000,000 bytes)
 * using BigInt half-away-from-zero rounding.
 */
export function formatDecimalGb(bytes, decimals = 2) {
  if (typeof bytes !== 'bigint') {
    throw new TypeError('Byte count must be a bigint')
  }
  if (!Number.isInteger(decimals) || decimals < 0 || decimals > 9) {
    throw new RangeError('Decimals must be an integer between 0 and 9')
  }

  const negative = bytes < 0n
  const abs = negative ? -bytes : bytes
  const scale = 10n ** BigInt(decimals)
  const scaled = (abs * scale + BYTES_PER_GB / 2n) / BYTES_PER_GB
  const sign = negative && scaled > 0n ? '-' : ''

  if (decimals === 0) {
    return `${sign}${scaled.toString()} GB`
  }

  const whole = scaled / scale
  const frac = (scaled % scale).toString().padStart(decimals, '0')
  return `${sign}${whole.toString()}.${frac} GB`
}

/**
 * Formats a byte magnitude or delta in decimal GB with enough precision to show
 * small non-zero changes on quiet drives without collapsing them to 0.00 GB.
 */
export function formatUsageGb(bytes) {
  if (typeof bytes !== 'bigint') {
    throw new TypeError('Byte count must be a bigint')
  }
  const abs = bytes < 0n ? -bytes : bytes
  if (abs === 0n || abs >= 10_000_000n) {
    return formatDecimalGb(bytes, 2)
  }
  if (abs >= 100_000n) {
    return formatDecimalGb(bytes, 4)
  }
  return formatDecimalGb(bytes, 6)
}

/**
 * Converts exact integer bytes to a decimal GB JS number rounded to 6 decimal
 * places using BigInt arithmetic first, for chart plotting only.
 */
export function bytesToDecimalGbNumber(bytes) {
  if (typeof bytes !== 'bigint') {
    throw new TypeError('Byte count must be a bigint')
  }
  const negative = bytes < 0n
  const abs = negative ? -bytes : bytes
  const microGb = (abs * 1_000_000n + BYTES_PER_GB / 2n) / BYTES_PER_GB
  const signed = negative ? -microGb : microGb
  return Number(signed) / 1_000_000
}

/**
 * Formats elapsed milliseconds as m:ss (floored to whole seconds).
 */
export function formatElapsedMs(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) {
    throw new RangeError('Elapsed time must be a nonnegative number')
  }
  const totalSeconds = Math.floor(ms / 1000)
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${minutes}:${String(seconds).padStart(2, '0')}`
}

/**
 * Formats the "Still used" card, switching to "More free at finish" when net is negative.
 */
export function classifyStillUsed(netBytes) {
  if (netBytes === null) {
    return {label: 'Still used', value: 'Unknown', moreFree: false}
  }
  if (typeof netBytes !== 'bigint') {
    throw new TypeError('Net bytes must be a bigint or null')
  }
  if (netBytes < 0n) {
    return {
      label: 'More free at finish',
      value: formatUsageGb(-netBytes),
      moreFree: true,
    }
  }
  return {
    label: 'Still used',
    value: formatUsageGb(netBytes),
    moreFree: false,
  }
}

/**
 * Formats recovered bytes for the "Returned" card.
 */
export function formatReturned(returnedBytes) {
  if (returnedBytes === null) {
    return 'Unknown'
  }
  if (typeof returnedBytes !== 'bigint') {
    throw new TypeError('Returned bytes must be a bigint or null')
  }
  return formatUsageGb(returnedBytes)
}

/**
 * Formats a signed byte change with an explicit "+" prefix for positive growth.
 */
export function formatSignedUsageGb(bytes) {
  if (bytes === null) {
    return 'Unknown'
  }
  if (typeof bytes !== 'bigint') {
    throw new TypeError('Signed bytes must be a bigint or null')
  }
  if (bytes > 0n) {
    return `+${formatUsageGb(bytes)}`
  }
  return formatUsageGb(bytes)
}

/**
 * Converts a session timeline into ECharts [elapsed_ms, change_gb | null] pairs.
 */
export function buildChartPoints(timeline) {
  if (!Array.isArray(timeline)) {
    throw new TypeError('Timeline must be an array')
  }
  return timeline.map((point) => [
    point.ms,
    point.change === null ? null : bytesToDecimalGbNumber(point.change),
  ])
}

/**
 * Summarizes folder scan coverage from raw observations, distinguishing the
 * final scan outcome from earlier incomplete scans while preserving unreadable
 * directory counts and cloud-only exclusions.
 */
export function formatFolderCoverage(folder) {
  const obs = Array.isArray(folder?.observations) ? folder.observations : []
  if (obs.length === 0) {
    return 'No scans'
  }
  const total = obs.length
  const incompleteCount = obs.filter((o) => !o.complete).length
  const firstComplete = Boolean(obs[0].complete)
  const lastComplete = Boolean(obs.at(-1).complete)
  const maxUnreadable = obs.reduce(
    (max, o) => (o.unreadableDirs > max ? o.unreadableDirs : max),
    0
  )
  const nonZeroUnreadable = obs.filter((o) => o.unreadableDirs > 0).map((o) => o.unreadableDirs)
  const unreadableVaries =
    nonZeroUnreadable.length > 1 && Math.min(...nonZeroUnreadable) !== maxUnreadable

  const maxCloudOnly = obs.reduce(
    (max, o) => (o.cloudOnlyFiles > max ? o.cloudOnlyFiles : max),
    0
  )
  const nonZeroCloudOnly = obs.filter((o) => o.cloudOnlyFiles > 0).map((o) => o.cloudOnlyFiles)
  const cloudOnlyVaries =
    nonZeroCloudOnly.length > 1 && Math.min(...nonZeroCloudOnly) !== maxCloudOnly

  const parts = []
  if (incompleteCount === 0) {
    parts.push('Complete')
  } else if (total === 1) {
    parts.push('Incomplete')
  } else if (!lastComplete) {
    parts.push(`Incomplete at finish · ${incompleteCount} of ${total} scans incomplete`)
  } else if (!firstComplete) {
    parts.push(
      `Complete at finish (incomplete start) · ${incompleteCount} of ${total} scans incomplete`
    )
  } else {
    parts.push(`Complete at finish · ${incompleteCount} of ${total} scans incomplete`)
  }

  if (maxUnreadable > 0) {
    const prefix = unreadableVaries ? 'up to ' : ''
    parts.push(`${prefix}${maxUnreadable} unreadable ${maxUnreadable === 1 ? 'dir' : 'dirs'}`)
  }
  if (maxCloudOnly > 0) {
    const prefix = cloudOnlyVaries ? 'up to ' : ''
    parts.push(`${prefix}${maxCloudOnly} cloud-only excluded`)
  }
  return parts.join(' · ')
}

/**
 * Validates a user-entered duration string as a canonical integer from 1 through 300.
 */
export function validateDurationInput(raw) {
  const text = String(raw ?? '').trim()
  if (!/^[1-9][0-9]*$/.test(text)) {
    return null
  }
  const value = Number(text)
  if (!Number.isSafeInteger(value) || value < 1 || value > 300) {
    return null
  }
  return value
}
