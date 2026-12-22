// v1 wire values stay as decimal strings until the desktop boundary.
const U64_MAX = (1n << 64n) - 1n

function requireShape(value, keys) {
  if (!value || typeof value !== 'object' || Array.isArray(value) ||
      Object.keys(value).length !== keys.length || !keys.every(k => Object.hasOwn(value, k))) {
    throw new TypeError('Unexpected session fields')
  }
}

function parseBytes(raw) {
  if (typeof raw !== 'string' || raw.length > 20 || !/^(0|[1-9][0-9]*)$/.test(raw)) {
    throw new TypeError('Invalid byte count')
  }
  const value = BigInt(raw)
  if (value > U64_MAX) throw new RangeError('Byte count exceeds u64')
  return value
}

// Validate the recorder response before rendering. Each path stops at a gap.
// Bytes in the display model are bigint. Only round when drawing or formatting.
export function readSession(result) {
  requireShape(result, ['version','samples','summary'])
  const {version, samples, summary} = result
  if (version !== 1) throw new RangeError('Unsupported session version')
  if (!Array.isArray(samples) || samples.length < 2 || samples.length > 10000) {
    throw new RangeError('Invalid sample count')
  }
  const timeline = []
  const segments = []
  let start, minimum, peakAtMs, previous = -1, segment = null
  let incomplete = false

  for (const sample of samples) {
    requireShape(sample, ['elapsed_ms','available_bytes'])
    const {elapsed_ms: ms, available_bytes: raw} = sample
    if (!Number.isSafeInteger(ms) || ms <= previous || (previous === -1 && ms !== 0)) {
      throw new RangeError('Invalid session time')
    }
    previous = ms
    if (raw === null) {
      if (ms === 0) throw new TypeError('Missing baseline')
      timeline.push({ms, available: null, change: null})
      incomplete = true
      segment = null
      continue
    }
    const available = parseBytes(raw)
    if (ms === 0) start = available
    if (ms === 0 || available < minimum) {
      minimum = available
      peakAtMs = ms
    }
    const point = {ms, available, change: start - available}
    if (!segment) {
      segment = []
      segments.push(segment)
    }
    segment.push(point)
    timeline.push(point)
  }

  const end = timeline.at(-1).available
  const peak = start - minimum
  const net = end === null ? null : start - end
  const returned = end === null ? null : end - minimum
  const expected = {
    peak_bytes: String(peak), peak_at_ms: peakAtMs,
    net_bytes: net === null ? null : String(net),
    returned_bytes: returned === null ? null : String(returned), incomplete
  }
  requireShape(summary, Object.keys(expected))
  for (const key of Object.keys(expected)) {
    if (summary[key] !== expected[key]) throw new TypeError('Inconsistent session summary field ' + key)
  }
  return {timeline, segments, start, minimum, end, peak, peakAtMs, net, returned, incomplete}
}
