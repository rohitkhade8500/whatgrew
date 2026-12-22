// QA oracle for WhatGrew session format v1.
// Written from contracts/README.md and docs/session-contract.md only.
// It never imports the desktop reader, the Rust engine or the preview.
import { parseStrictJson, JsonError } from './strict-json.mjs';

export const LIMITS = Object.freeze({
  maxFileBytes: 2 * 1024 * 1024,
  minSamples: 2,
  maxSamples: 10000,
  maxElapsedMs: 9007199254740991n,
  maxU64: 18446744073709551615n,
});

const UINT = /^(0|[1-9][0-9]*)$/; // canonical unsigned decimal
const reject = (reason) => ({ ok: false, reason });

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

function readElapsed(node) {
  if (node.type !== 'number') return { reason: 'elapsed.type' };
  if (!UINT.test(node.lexeme)) return { reason: 'elapsed.format' };
  if (BigInt(node.lexeme) > LIMITS.maxElapsedMs) return { reason: 'elapsed.range' };
  return { value: Number(node.lexeme) };
}

function readBytes(node) {
  if (node.type === 'literal' && node.value === null) return { value: null };
  if (node.type !== 'string') return { reason: 'bytes.type' };
  if (!UINT.test(node.value)) return { reason: 'bytes.format' };
  if (BigInt(node.value) > LIMITS.maxU64) return { reason: 'bytes.range' };
  return { value: node.value };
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
  const top = readObject(root, ['version', 'samples'], 'schema');
  if (top.reason) return reject(top.reason === 'schema.not_object' ? 'schema.top_not_object' : top.reason);
  const version = top.fields.get('version');
  if (version.type !== 'number' || version.lexeme !== '1') return reject('version.invalid');
  const list = top.fields.get('samples');
  if (list.type !== 'array') return reject('samples.not_array');
  if (list.items.length < LIMITS.minSamples) return reject('samples.count_low');
  if (list.items.length > LIMITS.maxSamples) return reject('samples.count_high');

  const samples = [];
  for (const item of list.items) {
    const entry = readObject(item, ['elapsed_ms', 'available_bytes'], 'sample');
    if (entry.reason) return reject(entry.reason);
    const elapsed = readElapsed(entry.fields.get('elapsed_ms'));
    if (elapsed.reason) return reject(elapsed.reason);
    const previous = samples.at(-1);
    if (!previous && elapsed.value !== 0) return reject('elapsed.first_nonzero');
    if (previous && elapsed.value <= previous.elapsed_ms) return reject('elapsed.not_increasing');
    const bytesValue = readBytes(entry.fields.get('available_bytes'));
    if (bytesValue.reason) return reject(bytesValue.reason);
    if (!previous && bytesValue.value === null) return reject('baseline.null');
    samples.push({ elapsed_ms: elapsed.value, available_bytes: bytesValue.value });
  }
  return { ok: true, session: { version: 1, samples } };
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

export function expectedResult(session) {
  return { version: 1, samples: session.samples, summary: summarize(session.samples) };
}
