/**
 * Pure BigInt-safe history series builders, gap-preserving downsampling, and
 * monitoring status copy for M25 automatic local storage history.
 */

import {parseU64String} from './activity.mjs'
import {normalizeMonitorState, normalizeSnapshotRecord} from './snapshot.mjs'

export {normalizeMonitorState}

export const FOLDER_GAP_THRESHOLD_MS = 12 * 3_600_000 // 2 x 6-hour interval
export const VOLUME_GAP_THRESHOLD_MS = 15 * 60_000 // 3 x 5-minute interval

export function rangeDurationMs(range) {
  if (range === '24h') return 86_400_000
  if (range === '7d') return 7 * 86_400_000
  return 30 * 86_400_000
}

export function normalizeHistorySeries(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Invalid history series payload')
  }
  return {
    scopeId: String(raw.scope_id),
    fromMs: Number(raw.from_ms),
    untilMs: Number(raw.until_ms),
    folderSnapshots: Array.isArray(raw.folder_snapshots)
      ? raw.folder_snapshots.map(normalizeSnapshotRecord)
      : [],
    volumeSamples: Array.isArray(raw.volume_samples)
      ? raw.volume_samples.map((s) => ({
          id: Number(s.id),
          recordedMs: Number(s.recorded_ms),
          availableBytes: parseU64String(s.available_bytes),
          totalBytes: parseU64String(s.total_bytes),
        }))
      : [],
    monitor: normalizeMonitorState(raw.monitor),
  }
}

/**
 * Converts exact BigInt bytes to a scaled GB JS number strictly for plotting axes.
 * Exact BigInt values are always preserved alongside for tooltips and data tables.
 */
export function bigintBytesToPlotGb(bytes) {
  if (bytes === null) return null
  const scale = 1_000_000n // 0.001 GB precision -> exact down to MB on plot
  const scaled = Number(bytes / scale)
  const remainder = Number(bytes % scale) / 1_000_000
  return (scaled + remainder) / 1_000
}

/**
 * Builds folder plot points with explicit `null` gap breaks whenever an observation
 * is incomplete or the elapsed interval exceeds `gapThresholdMs`.
 * Never interpolates across missing intervals (`A20`).
 */
export function buildFolderPlotPoints(snapshots, gapThresholdMs = FOLDER_GAP_THRESHOLD_MS) {
  const sorted = [...snapshots].sort((a, b) => a.finishedMs - b.finishedMs || a.id - b.id)
  const points = []
  let prevMs = null
  for (const snap of sorted) {
    if (prevMs !== null && snap.finishedMs - prevMs > gapThresholdMs) {
      points.push({
        ms: Math.floor((prevMs + snap.finishedMs) / 2),
        bytes: null,
        plotGb: null,
        isGap: true,
        origin: null,
        complete: false,
      })
    }
    if (!snap.complete || snap.allocatedBytes === null) {
      points.push({
        ms: snap.finishedMs,
        bytes: null,
        plotGb: null,
        isGap: true,
        origin: snap.origin,
        complete: false,
      })
    } else {
      points.push({
        ms: snap.finishedMs,
        bytes: snap.allocatedBytes,
        plotGb: bigintBytesToPlotGb(snap.allocatedBytes),
        isGap: false,
        origin: snap.origin,
        complete: true,
      })
    }
    prevMs = snap.finishedMs
  }
  return points
}

/**
 * Builds volume-available plot points with explicit `null` gap breaks whenever
 * consecutive samples are spaced beyond `gapThresholdMs` (`A20`).
 */
export function buildVolumePlotPoints(samples, gapThresholdMs = VOLUME_GAP_THRESHOLD_MS) {
  const sorted = [...samples].sort((a, b) => a.recordedMs - b.recordedMs || a.id - b.id)
  const points = []
  let prevMs = null
  for (const sample of sorted) {
    if (prevMs !== null && sample.recordedMs - prevMs > gapThresholdMs) {
      points.push({
        ms: Math.floor((prevMs + sample.recordedMs) / 2),
        bytes: null,
        plotGb: null,
        isGap: true,
        origin: 'automatic',
        complete: false,
      })
    }
    points.push({
      ms: sample.recordedMs,
      bytes: sample.availableBytes,
      plotGb: bigintBytesToPlotGb(sample.availableBytes),
      isGap: false,
      origin: 'automatic',
      complete: true,
    })
    prevMs = sample.recordedMs
  }
  return points
}

/**
 * Downsamples dense series for chart rendering while preserving gap markers,
 * first/last points, and exact BigInt min/max extrema within each bucket.
 */
export function downsamplePreservingExtrema(points, maxBuckets = 180) {
  if (points.length <= maxBuckets * 2) return points
  const out = []
  let segment = []

  const flushSegment = () => {
    if (segment.length === 0) return
    if (segment.length <= 4 || maxBuckets <= 0) {
      out.push(...segment)
      segment = []
      return
    }
    const bucketCount = Math.max(1, Math.min(maxBuckets, Math.floor(segment.length / 2)))
    const bucketSize = segment.length / bucketCount
    out.push(segment[0])
    for (let b = 0; b < bucketCount; b += 1) {
      const start = Math.floor(b * bucketSize)
      const end = Math.min(segment.length, Math.floor((b + 1) * bucketSize))
      if (end <= start) continue
      let minPt = segment[start]
      let maxPt = segment[start]
      for (let i = start + 1; i < end; i += 1) {
        const cur = segment[i]
        if (cur.bytes !== null && minPt.bytes !== null && cur.bytes < minPt.bytes) minPt = cur
        if (cur.bytes !== null && maxPt.bytes !== null && cur.bytes > maxPt.bytes) maxPt = cur
      }
      const picked = minPt.ms <= maxPt.ms ? [minPt, maxPt] : [maxPt, minPt]
      for (const p of picked) {
        if (out[out.length - 1]?.ms !== p.ms) out.push(p)
      }
    }
    const last = segment[segment.length - 1]
    if (out[out.length - 1]?.ms !== last.ms) out.push(last)
    segment = []
  }

  for (const pt of points) {
    if (pt.isGap || pt.bytes === null) {
      flushSegment()
      out.push(pt)
    } else {
      segment.push(pt)
    }
  }
  flushSegment()
  return out
}

export function describeMonitorStatus(monitor, hasRetainedLocation) {
  if (!monitor || (!monitor.enabled && !monitor.consentGranted)) {
    return {
      key: 'manual_only',
      label: 'Manual snapshots only',
      tone: 'muted',
      detail: 'Automatic history is off. Checks only run when you ask.',
    }
  }
  if (!hasRetainedLocation || monitor.lastStatus === 'needs_reselection') {
    return {
      key: 'needs_reselection',
      label: 'Reselection needed',
      tone: 'warn',
      detail: 'Reselect this folder to verify its identity and resume automatic checks.',
    }
  }
  if (monitor.paused || monitor.lastStatus === 'paused') {
    return {
      key: 'paused',
      label: 'Monitoring paused',
      tone: 'muted',
      detail: 'No automatic checks will run until you resume.',
    }
  }
  if (monitor.lastStatus === 'identity_mismatch') {
    return {
      key: 'identity_mismatch',
      label: 'Identity mismatch',
      tone: 'danger',
      detail:
        monitor.lastMessage ??
        'The remembered folder identity changed. Automatic checks stopped safely.',
    }
  }
  if (monitor.lastStatus === 'unavailable') {
    return {
      key: 'unavailable',
      label: 'Location unavailable',
      tone: 'warn',
      detail:
        monitor.lastMessage ?? 'Folder or volume could not be reached. Last check was skipped.',
    }
  }
  if (monitor.lastStatus === 'incomplete') {
    return {
      key: 'incomplete',
      label: 'Incomplete measurement',
      tone: 'warn',
      detail:
        monitor.lastMessage ??
        'Last automatic snapshot could not read every item and was not used as a baseline.',
    }
  }
  if (monitor.lastStatus === 'deferred') {
    return {
      key: 'deferred',
      label: 'Measurement deferred',
      tone: 'muted',
      detail: 'Waiting for your active scan or recording to finish.',
    }
  }
  if (monitor.lastStatus === 'waiting') {
    return {
      key: 'waiting',
      label: 'Waiting for first measurement',
      tone: 'muted',
      detail: 'First complete automatic snapshot will run shortly while WhatGrew stays open.',
    }
  }
  return {
    key: 'active',
    label: 'Monitoring active',
    tone: 'accent',
    detail: 'Folder sizes checked every 6 hours, drive space every 5 minutes while open.',
  }
}
