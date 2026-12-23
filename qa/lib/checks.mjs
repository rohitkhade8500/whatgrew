import assert from 'node:assert/strict';
import { parseStrictJson } from './strict-json.mjs';

const UINT = /^(0|[1-9][0-9]*)$/;
const SINT = /^(0|-?[1-9][0-9]*)$/;
const MAX_STDERR_CHARS = 300; // QA reading of "short classification"
const MAX_STDERR_LINES = 3;

const FORBIDDEN_DIAGNOSTICS = [
  [/panicked at|thread '.*' panicked|RUST_BACKTRACE|stack backtrace|stack overflow/i, 'panic or backtrace text'],
  [/\(os error \d+\)|\bos error\b|\bOs \{|ErrorKind|\berrno\b|HRESULT|0x[0-9a-f]{8}/i, 'raw OS error text'],
  [/No such file or directory|cannot find the (file|path)|Access is denied|Permission denied|Is a directory/i, 'raw OS message'],
  [/[A-Za-z]:[\\/]|\\\\|(^|\s)\/(home|Users|tmp|var|mnt|private)\b/, 'absolute path'],
  [/\.rs(:\d+)?\b/, 'source file reference'],
];

const field = (node, name) => node.members.find(([key]) => key === name)?.[1];
const kinds = (node) => node.members.map(([key]) => key);

const V1_TOP = ['samples', 'summary', 'version'];
const V2_TOP = ['folders', 'samples', 'summary', 'version'];
const V3_TOP = ['folder_metric', 'folders', 'samples', 'summary', 'version', 'watched_allocated_bytes'];
const V1_SUMMARY = ['incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes'];
const V2_SUMMARY = ['folders', 'incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes', 'unexplained_final_bytes'];
const V3_SUMMARY = ['folders', 'incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes', 'unexplained_final_bytes', 'watched_final_change_bytes'];
const OBS_KEYS = ['bytes', 'cloud_only_files', 'complete', 'files', 'finished_ms', 'started_ms', 'unreadable_dirs'];

function assertNullableDecimal(node, pattern, name) {
  if (node.type === 'literal') assert.equal(node.value, null, `${name} literal must be null`);
  else assert.match(node.value ?? '', pattern, `${name} must be a canonical decimal string or null`);
}

// Verifies the shape of stdout with a strict parser, independent of expected values.
export function assertSuccessShape(stdout) {
  const root = parseStrictJson(stdout);
  assert.equal(root.type, 'object', 'stdout must be one JSON object');
  const versionNode = field(root, 'version');
  assert.ok(versionNode && versionNode.type === 'number', 'version must be a number');
  assert.ok(versionNode.lexeme === '1' || versionNode.lexeme === '2' || versionNode.lexeme === '3', 'version must be 1, 2, or 3');
  const isV2 = versionNode.lexeme === '2';
  const isV3 = versionNode.lexeme === '3';

  assert.deepEqual([...kinds(root)].sort(), isV3 ? V3_TOP : isV2 ? V2_TOP : V1_TOP, 'top-level fields');
  const summary = field(root, 'summary');
  assert.equal(summary.type, 'object', 'summary must be an object');
  assert.deepEqual([...kinds(summary)].sort(), isV3 ? V3_SUMMARY : isV2 ? V2_SUMMARY : V1_SUMMARY, 'summary fields');
  assert.match(field(summary, 'peak_bytes').value ?? '', UINT, 'peak_bytes must be canonical unsigned');
  assert.equal(field(summary, 'peak_at_ms').type, 'number', 'peak_at_ms must be a number');
  assert.match(field(summary, 'peak_at_ms').lexeme, UINT, 'peak_at_ms must be an integer');
  for (const [name, pattern] of [['net_bytes', SINT], ['returned_bytes', UINT]]) {
    assertNullableDecimal(field(summary, name), pattern, name);
  }
  assert.equal(field(summary, 'incomplete').type, 'literal');
  assert.equal(typeof field(summary, 'incomplete').value, 'boolean', 'incomplete must be a boolean');
  for (const sample of field(root, 'samples').items) {
    assert.deepEqual([...kinds(sample)].sort(), ['available_bytes', 'elapsed_ms'], 'sample fields');
    assert.match(field(sample, 'elapsed_ms').lexeme ?? '', UINT, 'elapsed_ms must be an integer literal');
  }
  if (!isV2 && !isV3) return;

  if (isV3) {
    assert.equal(field(root, 'folder_metric').type, 'string', 'folder_metric must be a string');
    assert.equal(field(root, 'folder_metric').value, 'allocated_unique', 'folder_metric must be allocated_unique');
    assertNullableDecimal(field(summary, 'watched_final_change_bytes'), SINT, 'watched_final_change_bytes');
    const watched = field(root, 'watched_allocated_bytes');
    assert.equal(watched.type, 'array', 'watched_allocated_bytes must be an array');
    for (const item of watched.items) {
      assertNullableDecimal(item, UINT, 'watched_allocated_bytes entry');
    }
  }

  assertNullableDecimal(field(summary, 'unexplained_final_bytes'), SINT, 'unexplained_final_bytes');
  const summaryFolders = field(summary, 'folders');
  assert.equal(summaryFolders.type, 'array', 'summary.folders must be an array');
  for (const entry of summaryFolders.items) {
    assert.equal(entry.type, 'object', 'summary.folders entry must be an object');
    assert.deepEqual([...kinds(entry)].sort(), ['final_change_bytes', 'peak_change_bytes'], 'summary.folders entry fields');
    assertNullableDecimal(field(entry, 'peak_change_bytes'), SINT, 'peak_change_bytes');
    assertNullableDecimal(field(entry, 'final_change_bytes'), SINT, 'final_change_bytes');
  }
  const folders = field(root, 'folders');
  assert.equal(folders.type, 'array', 'folders must be an array');
  assert.equal(summaryFolders.items.length, folders.items.length, 'summary.folders length must match folders length');
  for (const folder of folders.items) {
    assert.equal(folder.type, 'object', 'folder must be an object');
    assert.deepEqual([...kinds(folder)].sort(), ['label', 'observations'], 'folder fields');
    assert.equal(field(folder, 'label').type, 'string', 'folder.label must be a string');
    const obsList = field(folder, 'observations');
    assert.equal(obsList.type, 'array', 'folder.observations must be an array');
    for (const obs of obsList.items) {
      assert.equal(obs.type, 'object', 'observation must be an object');
      assert.deepEqual([...kinds(obs)].sort(), OBS_KEYS, 'observation fields');
      for (const intKey of ['started_ms', 'finished_ms', 'files', 'unreadable_dirs', 'cloud_only_files']) {
        assert.equal(field(obs, intKey).type, 'number', `${intKey} must be a number`);
        assert.match(field(obs, intKey).lexeme, UINT, `${intKey} must be an integer literal`);
      }
      assertNullableDecimal(field(obs, 'bytes'), UINT, 'observation.bytes');
      assert.equal(field(obs, 'complete').type, 'literal');
      assert.equal(typeof field(obs, 'complete').value, 'boolean', 'observation.complete must be a boolean');
    }
  }
}

// Compares a parsed result to the expected one with short failure messages.
export function assertSessionEqual(actual, expected, label = 'result') {
  assert.deepEqual(actual.summary, expected.summary, `${label}: summary`);
  assert.equal(actual.version, expected.version, `${label}: version`);
  assert.equal(actual.samples.length, expected.samples.length, `${label}: sample count`);
  const bad = expected.samples.findIndex((s, i) => {
    const a = actual.samples[i];
    return a.elapsed_ms !== s.elapsed_ms || a.available_bytes !== s.available_bytes;
  });
  assert.equal(bad, -1, `${label}: sample ${bad} was not preserved as given`);
  if (expected.version === 3) {
    assert.equal(actual.folder_metric, expected.folder_metric, `${label}: folder_metric`);
    assert.deepEqual(actual.folders, expected.folders, `${label}: folders were not preserved as given`);
    assert.deepEqual(actual.watched_allocated_bytes, expected.watched_allocated_bytes, `${label}: watched_allocated_bytes were not preserved as given`);
    assert.deepEqual(Object.keys(actual).sort(), V3_TOP, `${label}: top-level fields`);
  } else if (expected.version === 2) {
    assert.deepEqual(actual.folders, expected.folders, `${label}: folders were not preserved as given`);
    assert.deepEqual(Object.keys(actual).sort(), V2_TOP, `${label}: top-level fields`);
  } else {
    assert.deepEqual(Object.keys(actual).sort(), V1_TOP, `${label}: top-level fields`);
  }
}

function assertRan(res, what) {
  assert.ok(!res.timedOut, `${what}: process timed out`);
  assert.equal(res.error, undefined, `${what}: process could not run (${res.error?.code})`);
  assert.equal(res.signal, null, `${what}: process ended by signal ${res.signal}`);
}

export function assertAccepted(res, expected, what = 'replay') {
  assertRan(res, what);
  assert.equal(res.status, 0, `${what}: exit status (stderr: ${res.stderr.slice(0, 200)})`);
  assertSuccessShape(res.stdout);
  assertSessionEqual(JSON.parse(res.stdout), expected, what);
}

// tokens = { pathLike, machine, canaries }. Path-like tokens compare case-insensitively on Windows.
export function assertNoLeak(text, tokens, what) {
  const lower = text.toLowerCase();
  for (const token of tokens.pathLike ?? []) {
    assert.ok(!lower.includes(token.toLowerCase()), `${what}: output repeats a path or file name from the input`);
  }
  for (const token of [...(tokens.machine ?? []), ...(tokens.canaries ?? [])]) {
    assert.ok(!text.includes(token), `${what}: output repeats a machine identifier or an input value`);
  }
}

// options.brief=false skips the length limits. Used for argument misuse, where usage text is normal.
export function assertRejected(res, tokens, what = 'replay', { brief = true } = {}) {
  assertRan(res, what);
  assert.ok(Number.isInteger(res.status) && res.status >= 1 && res.status <= 255, `${what}: exit status ${res.status} is not a plain failure code`);
  assert.equal(res.stdout, '', `${what}: stdout must be empty on failure`);
  const note = res.stderr.trim();
  assert.ok(note.length > 0, `${what}: stderr must carry a short classification`);
  if (brief) {
    assert.ok(note.length <= MAX_STDERR_CHARS, `${what}: stderr is ${note.length} characters, expected at most ${MAX_STDERR_CHARS}`);
    assert.ok(note.split(/\r?\n/).length <= MAX_STDERR_LINES, `${what}: stderr has too many lines`);
  }
  for (const [pattern, name] of FORBIDDEN_DIAGNOSTICS) {
    assert.ok(!pattern.test(res.stderr), `${what}: stderr contains ${name}`);
  }
  assertNoLeak(res.stderr, tokens, what);
}
