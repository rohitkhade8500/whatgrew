// QA oracle for WhatGrew session format v1 and v2.
// Written from contracts/README.md and docs/session-contract.md only.
// It never imports the desktop reader, the Rust engine or the preview.
import { parseStrictJson, JsonError } from './strict-json.mjs';

export const LIMITS = Object.freeze({
  maxFileBytes: 2 * 1024 * 1024,
  minSamples: 2,
  maxSamples: 10000,
  minFolders: 1,
  maxFolders: 8,
  minObservations: 1,
  maxObservations: 10000,
  maxLabelChars: 64,
  maxElapsedMs: 9007199254740991n,
  maxU64: 18446744073709551615n,
});

const UINT = /^(0|[1-9][0-9]*)$/; // canonical unsigned decimal
const TOP_V1 = ['version', 'samples'];
const TOP_V2 = ['version', 'samples', 'folders'];
const TOP_V3 = ['version', 'folder_metric', 'samples', 'folders', 'watched_allocated_bytes'];
const FOLDER_METRIC_V3 = 'allocated_unique';
const OBS_FIELDS = ['started_ms', 'finished_ms', 'bytes', 'files', 'unreadable_dirs', 'cloud_only_files', 'complete'];
const reject = (reason) => ({ ok: false, reason });
const absBigInt = (n) => (n < 0n ? -n : n);

// Returns { reason } on failure or { fields } (Map) on success.
// Check order: duplicate, unknown, missing.
function readObject(node, allowed, prefix) {
  if (node.type !== 'object') return { reason: `${prefix}.not_object` };
  const fields = new Map();
  for (const [key, value] of node.members) {
    if (fields.has(key)) return { reason: `${prefix}.duplicate_field` };
    fields.set(key, value);
  }
  for (const key of fields.keys()) {
    if (!allowed.includes(key)) return { reason: `${prefix}.unknown_field` };
  }
  for (const key of allowed) {
    if (!fields.has(key)) return { reason: `${prefix}.missing_field` };
  }
  return { fields };
}

function readSafeInt(node, prefix) {
  if (node.type !== 'number') return { reason: `${prefix}.type` };
  if (!UINT.test(node.lexeme)) return { reason: `${prefix}.format` };
  if (BigInt(node.lexeme) > LIMITS.maxElapsedMs) return { reason: `${prefix}.range` };
  return { value: Number(node.lexeme) };
}

function readBytes(node, prefix = 'bytes') {
  if (node.type === 'literal' && node.value === null) return { value: null };
  if (node.type !== 'string') return { reason: `${prefix}.type` };
  if (!UINT.test(node.value)) return { reason: `${prefix}.format` };
  if (BigInt(node.value) > LIMITS.maxU64) return { reason: `${prefix}.range` };
  return { value: node.value };
}

function readLabel(node) {
  if (node.type !== 'string') return { reason: 'label.type' };
  const value = node.value;
  const chars = [...value];
  if (chars.length === 0) return { reason: 'label.empty' };
  if (chars.length > LIMITS.maxLabelChars) return { reason: 'label.too_long' };
  if (value === '.' || value === '..') return { reason: 'label.dot_segment' };
  for (const ch of chars) {
    const code = ch.codePointAt(0);
    if (
      code <= 0x1f ||
      (code >= 0x7f && code <= 0x9f) ||
      (code >= 0xd800 && code <= 0xdfff) ||
      ch === '/' ||
      ch === '\\' ||
      ch === ':'
    ) {
      return { reason: 'label.invalid_char' };
    }
  }
  return { value };
}

function readTopLevel(root) {
  if (root.type !== 'object') return { reason: 'schema.top_not_object' };
  const fields = new Map();
  for (const [key, value] of root.members) {
    if (fields.has(key)) return { reason: 'schema.duplicate_field' };
    fields.set(key, value);
  }
  const versionNode = fields.get('version');
  const version =
    versionNode &&
    versionNode.type === 'number' &&
    (versionNode.lexeme === '1' || versionNode.lexeme === '2' || versionNode.lexeme === '3')
      ? Number(versionNode.lexeme)
      : null;
  const allowedKeys = version === 1 ? TOP_V1 : version === 2 ? TOP_V2 : TOP_V3;
  for (const key of fields.keys()) {
    if (!allowedKeys.includes(key)) return { reason: 'schema.unknown_field' };
  }
  const requiredKeys = version === 3 ? TOP_V3 : version === 2 ? TOP_V2 : TOP_V1;
  for (const key of requiredKeys) {
    if (!fields.has(key)) return { reason: 'schema.missing_field' };
  }
  if (version === null) return { reason: 'version.invalid' };
  return { version, fields };
}

function readFolders(list) {
  if (list.type !== 'array') return { reason: 'folders.not_array' };
  if (list.items.length < LIMITS.minFolders) return { reason: 'folders.count_low' };
  if (list.items.length > LIMITS.maxFolders) return { reason: 'folders.count_high' };

  const folders = [];
  for (const item of list.items) {
    const entry = readObject(item, ['label', 'observations'], 'folder');
    if (entry.reason) return { reason: entry.reason };
    const label = readLabel(entry.fields.get('label'));
    if (label.reason) return { reason: label.reason };
    const obsList = entry.fields.get('observations');
    if (obsList.type !== 'array') return { reason: 'observations.not_array' };
    if (obsList.items.length < LIMITS.minObservations) return { reason: 'observations.count_low' };
    if (obsList.items.length > LIMITS.maxObservations) return { reason: 'observations.count_high' };

    const observations = [];
    for (const obsItem of obsList.items) {
      const obs = readObject(obsItem, OBS_FIELDS, 'observation');
      if (obs.reason) return { reason: obs.reason };
      const started = readSafeInt(obs.fields.get('started_ms'), 'obs_time');
      if (started.reason) return { reason: started.reason };
      const finished = readSafeInt(obs.fields.get('finished_ms'), 'obs_time');
      if (finished.reason) return { reason: finished.reason };
      if (started.value > finished.value) return { reason: 'obs_time.reversed' };
      const previous = observations.at(-1);
      if (previous && started.value < previous.started_ms) return { reason: 'obs_time.out_of_order' };
      if (previous && started.value < previous.finished_ms) return { reason: 'obs_time.overlap' };
      const bytesValue = readBytes(obs.fields.get('bytes'), 'obs_bytes');
      if (bytesValue.reason) return { reason: bytesValue.reason };
      const files = readSafeInt(obs.fields.get('files'), 'obs_count');
      if (files.reason) return { reason: files.reason };
      const unreadableDirs = readSafeInt(obs.fields.get('unreadable_dirs'), 'obs_count');
      if (unreadableDirs.reason) return { reason: unreadableDirs.reason };
      const cloudOnlyFiles = readSafeInt(obs.fields.get('cloud_only_files'), 'obs_count');
      if (cloudOnlyFiles.reason) return { reason: cloudOnlyFiles.reason };
      const completeNode = obs.fields.get('complete');
      if (completeNode.type !== 'literal' || typeof completeNode.value !== 'boolean') {
        return { reason: 'obs_complete.type' };
      }
      if (!completeNode.value && bytesValue.value !== null) return { reason: 'obs.bytes_while_incomplete' };
      if (completeNode.value && bytesValue.value === null) return { reason: 'obs.null_while_complete' };
      if (completeNode.value && unreadableDirs.value > 0) return { reason: 'obs.unreadable_while_complete' };
      observations.push({
        started_ms: started.value,
        finished_ms: finished.value,
        bytes: bytesValue.value,
        files: files.value,
        unreadable_dirs: unreadableDirs.value,
        cloud_only_files: cloudOnlyFiles.value,
        complete: completeNode.value,
      });
    }
    folders.push({ label: label.value, observations });
  }
  return { folders };
}

// Accepts a Buffer. Returns { ok: true, session } or { ok: false, reason }.
export function validateReplay(bytes) {
  if (bytes.length > LIMITS.maxFileBytes) return reject('size.file');
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return reject('encoding.utf8');
  }
  let root;
  try {
    root = parseStrictJson(text);
  } catch (error) {
    if (!(error instanceof JsonError)) throw error;
    return reject(error.message.startsWith('nesting') ? 'syntax.depth' : 'syntax');
  }
  const top = readTopLevel(root);
  if (top.reason) return reject(top.reason);
  const list = top.fields.get('samples');
  if (list.type !== 'array') return reject('samples.not_array');
  if (list.items.length < LIMITS.minSamples) return reject('samples.count_low');
  if (list.items.length > LIMITS.maxSamples) return reject('samples.count_high');

  const samples = [];
  for (const item of list.items) {
    const entry = readObject(item, ['elapsed_ms', 'available_bytes'], 'sample');
    if (entry.reason) return reject(entry.reason);
    const elapsed = readSafeInt(entry.fields.get('elapsed_ms'), 'elapsed');
    if (elapsed.reason) return reject(elapsed.reason);
    const previous = samples.at(-1);
    if (!previous && elapsed.value !== 0) return reject('elapsed.first_nonzero');
    if (previous && elapsed.value <= previous.elapsed_ms) return reject('elapsed.not_increasing');
    const bytesValue = readBytes(entry.fields.get('available_bytes'));
    if (bytesValue.reason) return reject(bytesValue.reason);
    if (!previous && bytesValue.value === null) return reject('baseline.null');
    samples.push({ elapsed_ms: elapsed.value, available_bytes: bytesValue.value });
  }
  if (top.version === 1) return { ok: true, session: { version: 1, samples } };

  const folders = readFolders(top.fields.get('folders'));
  if (folders.reason) return reject(folders.reason);
  if (top.version === 2) return { ok: true, session: { version: 2, samples, folders: folders.folders } };

  const metricNode = top.fields.get('folder_metric');
  if (metricNode.type !== 'string' || metricNode.value !== FOLDER_METRIC_V3) {
    return reject('folder_metric.invalid');
  }
  const unionNode = top.fields.get('watched_allocated_bytes');
  if (unionNode.type !== 'array') return reject('watched_allocated.not_array');
  const batchCount = unionNode.items.length;
  if (batchCount < LIMITS.minObservations) return reject('watched_allocated.count_low');
  if (batchCount > LIMITS.maxObservations) return reject('watched_allocated.count_high');
  for (const folder of folders.folders) {
    if (folder.observations.length !== batchCount) return reject('watched_allocated.length_mismatch');
  }

  const watched = [];
  for (let k = 0; k < batchCount; k++) {
    const val = readBytes(unionNode.items[k], 'watched_allocated_bytes');
    if (val.reason) return reject(val.reason);
    const anyIncomplete = folders.folders.some((f) => !f.observations[k].complete);
    if (anyIncomplete) {
      if (val.value !== null) return reject('watched_allocated.nonnull_while_incomplete');
      watched.push(null);
      continue;
    }
    if (val.value === null) return reject('watched_allocated.null_while_complete');
    const unionBig = BigInt(val.value);
    let maxBytes = 0n;
    let sumBytes = 0n;
    for (const f of folders.folders) {
      const b = BigInt(f.observations[k].bytes);
      if (b > maxBytes) maxBytes = b;
      sumBytes += b;
    }
    if (unionBig < maxBytes || unionBig > sumBytes) {
      return reject('watched_allocated.out_of_bounds');
    }
    watched.push(val.value);
  }
  return {
    ok: true,
    session: {
      version: 3,
      folder_metric: FOLDER_METRIC_V3,
      samples,
      folders: folders.folders,
      watched_allocated_bytes: watched,
    },
  };
}

// Measurement table from docs/session-contract.md, in BigInt.
// A = baseline, L = lowest valid sample including A, Z = final sample.
export function summarize(samples) {
  const baseline = BigInt(samples[0].available_bytes);
  let lowest = baseline;
  let lowestAt = samples[0].elapsed_ms;
  let incomplete = false;
  for (const sample of samples) {
    if (sample.available_bytes === null) {
      incomplete = true;
      continue;
    }
    const value = BigInt(sample.available_bytes);
    if (value < lowest) {
      lowest = value; // strict "<" keeps the earliest timestamp on ties
      lowestAt = sample.elapsed_ms;
    }
  }
  const last = samples.at(-1).available_bytes;
  const final = last === null ? null : BigInt(last);
  return {
    peak_bytes: (baseline - lowest).toString(),
    peak_at_ms: lowestAt,
    net_bytes: final === null ? null : (baseline - final).toString(),
    returned_bytes: final === null ? null : (final - lowest).toString(),
    incomplete,
  };
}

// v2 summary rules from contracts/README.md ("Session format v2"), in BigInt.
export function summarizeV2(samples, folders) {
  const volume = summarize(samples);
  const twicePeakAt = 2n * BigInt(volume.peak_at_ms);
  const folderSummaries = folders.map((folder) => {
    const first = folder.observations[0];
    const last = folder.observations.at(-1);
    let peakChange = null;
    if (first.complete) {
      const firstBytes = BigInt(first.bytes);
      let bestDist = null;
      let bestBytes = null;
      for (const obs of folder.observations) {
        if (!obs.complete) continue;
        const dist = absBigInt(BigInt(obs.started_ms) + BigInt(obs.finished_ms) - twicePeakAt);
        if (bestDist === null || dist < bestDist) { // strict "<" keeps the earlier observation on ties
          bestDist = dist;
          bestBytes = BigInt(obs.bytes);
        }
      }
      if (bestBytes !== null) peakChange = (bestBytes - firstBytes).toString();
    }
    const finalChange =
      first.complete && last.complete ? (BigInt(last.bytes) - BigInt(first.bytes)).toString() : null;
    return { peak_change_bytes: peakChange, final_change_bytes: finalChange };
  });
  let unexplained = null;
  if (volume.net_bytes !== null && folderSummaries.every((f) => f.final_change_bytes !== null)) {
    const totalFolderChange = folderSummaries.reduce((sum, f) => sum + BigInt(f.final_change_bytes), 0n);
    unexplained = (BigInt(volume.net_bytes) - totalFolderChange).toString();
  }
  return { ...volume, folders: folderSummaries, unexplained_final_bytes: unexplained };
}

// v3 summary rules from contracts/README.md ("Session format v3"), in BigInt.
export function summarizeV3(samples, folders, watchedAllocatedBytes) {
  const baseV2 = summarizeV2(samples, folders);
  const firstUnion = watchedAllocatedBytes[0];
  const lastUnion = watchedAllocatedBytes.at(-1);
  const watchedFinalChange =
    firstUnion !== null && lastUnion !== null ? (BigInt(lastUnion) - BigInt(firstUnion)).toString() : null;
  const unexplained =
    baseV2.net_bytes !== null && watchedFinalChange !== null
      ? (BigInt(baseV2.net_bytes) - BigInt(watchedFinalChange)).toString()
      : null;
  return {
    peak_bytes: baseV2.peak_bytes,
    peak_at_ms: baseV2.peak_at_ms,
    net_bytes: baseV2.net_bytes,
    returned_bytes: baseV2.returned_bytes,
    incomplete: baseV2.incomplete,
    folders: baseV2.folders,
    watched_final_change_bytes: watchedFinalChange,
    unexplained_final_bytes: unexplained,
  };
}

export function expectedResult(session) {
  if (session.version === 3) {
    return {
      version: 3,
      folder_metric: session.folder_metric,
      samples: session.samples,
      folders: session.folders,
      watched_allocated_bytes: session.watched_allocated_bytes,
      summary: summarizeV3(session.samples, session.folders, session.watched_allocated_bytes),
    };
  }
  if (session.version === 2) {
    return { version: 2, samples: session.samples, folders: session.folders, summary: summarizeV2(session.samples, session.folders) };
  }
  return { version: 1, samples: session.samples, summary: summarize(session.samples) };
}
