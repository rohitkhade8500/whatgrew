export const BYTES_PER_GB = 1_000_000_000n

/**
 * Formats an exact integer byte count in decimal GB (1 GB = 1,000,000,000 bytes)
 * using BigInt half-away-from-zero rounding (matches desktop/src/format.mjs).
 */
export function formatDecimalGb(bytes: bigint, decimals = 2): string {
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
 * Matches desktop/src/format.mjs precision selection so small deltas stay legible.
 */
export function formatUsageGb(bytes: bigint): string {
  const abs = bytes < 0n ? -bytes : bytes
  if (abs === 0n || abs >= 10_000_000n) {
    return formatDecimalGb(bytes, 2)
  }
  if (abs >= 100_000n) {
    return formatDecimalGb(bytes, 4)
  }
  return formatDecimalGb(bytes, 6)
}

export function formatSignedUsageGb(bytes: bigint | null): string {
  if (bytes === null) {
    return 'Unknown'
  }
  if (bytes > 0n) {
    return `+${formatUsageGb(bytes)}`
  }
  return formatUsageGb(bytes)
}

/**
 * Converts exact integer bytes to a decimal GB JS number rounded to 6 decimals
 * using BigInt arithmetic first, strictly for chart coordinates.
 */
export function bytesToGbNumber(bytes: bigint): number {
  const negative = bytes < 0n
  const abs = negative ? -bytes : bytes
  const microGb = (abs * 1_000_000n + BYTES_PER_GB / 2n) / BYTES_PER_GB
  const signed = negative ? -microGb : microGb
  return Number(signed) / 1_000_000
}

/**
 * Formats elapsed milliseconds as m:ss (floored to whole seconds).
 */
export function formatElapsedMs(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) {
    throw new RangeError('Elapsed time must be a nonnegative number')
  }
  const totalSeconds = Math.floor(ms / 1000)
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${minutes}:${String(seconds).padStart(2, '0')}`
}

/**
 * Formats elapsed milliseconds as natural spoken words for screen readers.
 */
export function formatSpokenElapsed(ms: number): string {
  const totalSeconds = Math.floor(Math.max(0, ms) / 1000)
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  if (minutes === 0) {
    return `${seconds} ${seconds === 1 ? 'second' : 'seconds'}`
  }
  const minPart = `${minutes} ${minutes === 1 ? 'minute' : 'minutes'}`
  if (seconds === 0) {
    return minPart
  }
  return `${minPart} ${seconds} ${seconds === 1 ? 'second' : 'seconds'}`
}
