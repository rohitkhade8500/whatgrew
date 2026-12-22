// v1/v2 wire values stay as decimal strings until the desktop boundary.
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

function isSafeNonNegInt(value) {
  return Number.isSafeInteger(value) && value >= 0
}

function hasControlChars(text) {
  for (const ch of text) {
    const code = ch.codePointAt(0)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function validateFolderLabel(label) {
  if (typeof label !== 'string') throw new TypeError('Invalid folder label')
  const count = Array.from(label).length
  if (count < 1 || count > 64) throw new RangeError('Invalid folder label length')
  if (label === '.' || label === '..') throw new TypeError('Invalid folder label')
  if (hasControlChars(label) || /[/\\:]/.test(label)) {
    throw new TypeError('Invalid folder label characters')
  }
}

function mergeIntervals(intervals) {
  if (intervals.length === 0) return []
  const sorted = [...intervals].sort((a, b) => a.startMs - b.startMs || a.endMs - b.endMs)
  const merged = [{startMs: sorted[0].startMs, endMs: sorted[0].endMs}]
  for (let i = 1; i < sorted.length; i++) {
    const prev = merged.at(-1)
    const curr = sorted[i]
    if (curr.startMs <= prev.endMs) {
      if (curr.endMs > prev.endMs) prev.endMs = curr.endMs
    } else {
      merged.push({startMs: curr.startMs, endMs: curr.endMs})
    }
  }
  return merged
}

function readFoldersV2(rawFolders, peakAtMs, net, summary) {
  if (!Array.isArray(rawFolders) || rawFolders.length < 1 || rawFolders.length > 8) {
    throw new RangeError('Invalid folder count')
  }
  if (!Array.isArray(summary.folders) || summary.folders.length !== rawFolders.length) {
    throw new TypeError('Inconsistent session summary field folders')
  }

  const peakTwice = BigInt(peakAtMs) * 2n
  const parsedFolders = []
  const rawIntervals = []
  let allFinalKnown = true
  let finalSum = 0n

  for (let fi = 0; fi < rawFolders.length; fi++) {
    const folder = rawFolders[fi]
    requireShape(folder, ['label', 'observations'])
    validateFolderLabel(folder.label)
    if (!Array.isArray(folder.observations) || folder.observations.length < 1 || folder.observations.length > 10000) {
      throw new RangeError('Invalid folder observation count')
    }

    let prevFinished = -1
    let bestDist = null
    let bestBytes = null
    let folderIncomplete = false
    let maxCloudOnly = 0
    let maxUnreadable = 0
    const observations = []

    for (const obs of folder.observations) {
      requireShape(obs, [
        'started_ms',
        'finished_ms',
        'bytes',
        'files',
        'unreadable_dirs',
        'cloud_only_files',
        'complete',
      ])
      if (!isSafeNonNegInt(obs.started_ms) || !isSafeNonNegInt(obs.finished_ms) || obs.started_ms > obs.finished_ms) {
        throw new RangeError('Invalid folder observation time')
      }
      if (prevFinished !== -1 && obs.started_ms < prevFinished) {
        throw new RangeError('Overlapping folder observations')
      }
      prevFinished = obs.finished_ms
      if (!isSafeNonNegInt(obs.files) || !isSafeNonNegInt(obs.unreadable_dirs) || !isSafeNonNegInt(obs.cloud_only_files)) {
        throw new RangeError('Invalid folder observation counts')
      }
      if (typeof obs.complete !== 'boolean') {
        throw new TypeError('Invalid folder observation complete flag')
      }
      if (obs.complete !== (obs.bytes !== null)) {
        throw new TypeError('Inconsistent folder observation bytes and complete flag')
      }
      if (obs.complete && obs.unreadable_dirs > 0) {
        throw new TypeError('Complete folder observation cannot have unreadable directories')
      }

      const bytes = obs.bytes === null ? null : parseBytes(obs.bytes)
      if (!obs.complete) folderIncomplete = true
      if (obs.cloud_only_files > maxCloudOnly) maxCloudOnly = obs.cloud_only_files
      if (obs.unreadable_dirs > maxUnreadable) maxUnreadable = obs.unreadable_dirs

      if (bytes !== null) {
        const midTwice = BigInt(obs.started_ms) + BigInt(obs.finished_ms)
        const dist = midTwice >= peakTwice ? midTwice - peakTwice : peakTwice - midTwice
        if (bestDist === null || dist < bestDist) {
          bestDist = dist
          bestBytes = bytes
        }
      }

      rawIntervals.push({startMs: obs.started_ms, endMs: obs.finished_ms})
      observations.push({
        startedMs: obs.started_ms,
        finishedMs: obs.finished_ms,
        bytes,
        files: obs.files,
        unreadableDirs: obs.unreadable_dirs,
        cloudOnlyFiles: obs.cloud_only_files,
        complete: obs.complete,
      })
    }

    const firstBytes = observations[0].bytes
    const lastBytes = observations.at(-1).bytes
    const peakChange = firstBytes === null || bestBytes === null ? null : bestBytes - firstBytes
    const finalChange = firstBytes === null || lastBytes === null ? null : lastBytes - firstBytes
    if (finalChange === null) {
      allFinalKnown = false
    } else {
      finalSum += finalChange
    }

    const expectedFolderSummary = {
      peak_change_bytes: peakChange === null ? null : String(peakChange),
      final_change_bytes: finalChange === null ? null : String(finalChange),
    }
    const actualFolderSummary = summary.folders[fi]
    requireShape(actualFolderSummary, ['peak_change_bytes', 'final_change_bytes'])
    if (actualFolderSummary.peak_change_bytes !== expectedFolderSummary.peak_change_bytes) {
      throw new TypeError('Inconsistent session summary field peak_change_bytes')
    }
    if (actualFolderSummary.final_change_bytes !== expectedFolderSummary.final_change_bytes) {
      throw new TypeError('Inconsistent session summary field final_change_bytes')
    }

    parsedFolders.push({
      label: folder.label,
      observations,
      peakChange,
      finalChange,
      incomplete: folderIncomplete,
      cloudOnlyFiles: maxCloudOnly,
      unreadableDirs: maxUnreadable,
    })
  }

  const unexplainedFinal = net === null || !allFinalKnown ? null : net - finalSum
  const expectedUnexplained = unexplainedFinal === null ? null : String(unexplainedFinal)
  if (summary.unexplained_final_bytes !== expectedUnexplained) {
    throw new TypeError('Inconsistent session summary field unexplained_final_bytes')
  }

  return {
    folders: parsedFolders,
    unexplainedFinal,
    scanIntervals: mergeIntervals(rawIntervals),
  }
}

// Validate the recorder response before rendering. Each path stops at a gap.
// Bytes in the display model are bigint. Only round when drawing or formatting.
export function readSession(result) {
  if (!result || typeof result !== 'object' || Array.isArray(result)) {
    throw new TypeError('Unexpected session fields')
  }
  const version = result.version
  if (version === 1) {
    requireShape(result, ['version', 'samples', 'summary'])
  } else if (version === 2) {
    requireShape(result, ['version', 'samples', 'folders', 'summary'])
  } else {
    throw new RangeError('Unsupported session version')
  }

  const {samples, summary} = result
  if (!Array.isArray(samples) || samples.length < 2 || samples.length > 10000) {
    throw new RangeError('Invalid sample count')
  }
  const timeline = []
  const segments = []
  let start, minimum, peakAtMs, previous = -1, segment = null
  let incomplete = false

  for (const sample of samples) {
    requireShape(sample, ['elapsed_ms', 'available_bytes'])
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
  const expectedBase = {
    peak_bytes: String(peak),
    peak_at_ms: peakAtMs,
    net_bytes: net === null ? null : String(net),
    returned_bytes: returned === null ? null : String(returned),
    incomplete,
  }

  if (version === 1) {
    requireShape(summary, Object.keys(expectedBase))
    for (const key of Object.keys(expectedBase)) {
      if (summary[key] !== expectedBase[key]) {
        throw new TypeError('Inconsistent session summary field ' + key)
      }
    }
    return {
      version: 1,
      timeline,
      segments,
      start,
      minimum,
      end,
      peak,
      peakAtMs,
      net,
      returned,
      incomplete,
      folders: [],
      unexplainedFinal: null,
      scanIntervals: [],
    }
  }

  requireShape(summary, [...Object.keys(expectedBase), 'folders', 'unexplained_final_bytes'])
  for (const key of Object.keys(expectedBase)) {
    if (summary[key] !== expectedBase[key]) {
      throw new TypeError('Inconsistent session summary field ' + key)
    }
  }
  const v2 = readFoldersV2(result.folders, peakAtMs, net, summary)
  return {
    version: 2,
    timeline,
    segments,
    start,
    minimum,
    end,
    peak,
    peakAtMs,
    net,
    returned,
    incomplete,
    folders: v2.folders,
    unexplainedFinal: v2.unexplainedFinal,
    scanIntervals: v2.scanIntervals,
  }
}
