import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const U64_MAX = (1n << 64n) - 1n

function parseCanonicalBytes(raw) {
  if (typeof raw !== 'string' || raw.length > 20 || !/^(0|[1-9][0-9]*)$/.test(raw)) {
    throw new TypeError('Invalid canonical byte string in demo session')
  }
  const value = BigInt(raw)
  if (value > U64_MAX) {
    throw new RangeError('Byte count exceeds u64')
  }
  return value
}

/**
 * Generates a sanitized, relative-only playback series from the saved demo session.
 * Never outputs raw free-space capacity, folder names, paths, or session JSON.
 */
export function buildSanitizedSeries(rawDoc) {
  if (!rawDoc || typeof rawDoc !== 'object' || !Array.isArray(rawDoc.samples)) {
    throw new TypeError('Demo session input must contain a samples array')
  }
  if (rawDoc.samples.length < 2 || rawDoc.samples.length > 10000) {
    throw new RangeError('Unexpected sample count in demo session')
  }

  let baseline = null
  let minAvailable = null
  let peakAtMs = 0
  let prevMs = -1
  let incomplete = false
  const points = []
  const forbiddenRawValues = new Set()

  for (const sample of rawDoc.samples) {
    const ms = sample?.elapsed_ms
    const raw = sample?.available_bytes
    if (!Number.isSafeInteger(ms) || ms <= prevMs || (prevMs === -1 && ms !== 0)) {
      throw new RangeError('Invalid elapsed_ms sequence in demo session')
    }
    prevMs = ms

    if (raw === null) {
      if (ms === 0) {
        throw new TypeError('Baseline sample must not be null')
      }
      incomplete = true
      points.push({ ms, deltaBytes: null })
      continue
    }

    const available = parseCanonicalBytes(raw)
    forbiddenRawValues.add(raw)
    if (baseline === null) {
      baseline = available
      minAvailable = available
      peakAtMs = ms
    } else if (available < minAvailable) {
      minAvailable = available
      peakAtMs = ms
    }

    points.push({
      ms,
      deltaBytes: (baseline - available).toString(),
    })
  }

  const lastSample = rawDoc.samples.at(-1)
  const endAvailable = lastSample.available_bytes === null ? null : parseCanonicalBytes(lastSample.available_bytes)
  const peakBytes = baseline - minAvailable
  const returnedBytes = endAvailable === null ? null : endAvailable - minAvailable
  const netBytes = endAvailable === null ? null : baseline - endAvailable

  const output = {
    schema: 'whatgrew-public-relative-series-v1',
    sourceLabel: 'Saved Windows v2 logical-size example',
    sampleCount: points.length,
    durationMs: points.at(-1).ms,
    peakBytes: peakBytes.toString(),
    peakAtMs,
    returnedBytes: returnedBytes === null ? null : returnedBytes.toString(),
    netBytes: netBytes === null ? null : netBytes.toString(),
    incomplete,
    points,
  }

  const serialized = JSON.stringify(output)
  for (const forbidden of forbiddenRawValues) {
    if (serialized.includes(forbidden)) {
      throw new Error('Sanitization invariant violated: raw capacity value leaked')
    }
  }
  if (Array.isArray(rawDoc.folders)) {
    for (const folder of rawDoc.folders) {
      if (typeof folder?.label === 'string' && folder.label.length >= 3 && serialized.includes(folder.label)) {
        throw new Error('Sanitization invariant violated: folder label leaked')
      }
    }
  }

  return output
}

const isEntrypoint = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isEntrypoint) {
  const scriptDir = path.dirname(fileURLToPath(import.meta.url))
  const websiteRoot = path.resolve(scriptDir, '..')
  const sourcePath = path.resolve(websiteRoot, '..', 'docs', 'demo', 'demo-session.json')
  const outPath = path.join(websiteRoot, 'src', 'generated', 'demo-series.json')

  const rawDoc = JSON.parse(fs.readFileSync(sourcePath, 'utf8'))
  const sanitized = buildSanitizedSeries(rawDoc)
  fs.mkdirSync(path.dirname(outPath), { recursive: true })
  fs.writeFileSync(outPath, `${JSON.stringify(sanitized)}\n`, 'utf8')
  console.log(
    `Generated sanitized demo series: ${sanitized.sampleCount} points, ${sanitized.durationMs} ms`,
  )
}
