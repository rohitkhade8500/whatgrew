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

// Verifies the shape of stdout with a strict parser, independent of expected values.
export function assertSuccessShape(stdout) {
  const root = parseStrictJson(stdout);
  assert.equal(root.type, 'object', 'stdout must be one JSON object');
  assert.deepEqual([...kinds(root)].sort(), ['samples', 'summary', 'version'], 'top-level fields');
  const summary = field(root, 'summary');
  assert.deepEqual([...kinds(summary)].sort(), ['incomplete', 'net_bytes', 'peak_at_ms', 'peak_bytes', 'returned_bytes'], 'summary fields');
  assert.match(field(summary, 'peak_bytes').value ?? '', UINT, 'peak_bytes must be canonical unsigned');
  assert.equal(field(summary, 'peak_at_ms').type, 'number', 'peak_at_ms must be a number');
  assert.match(field(summary, 'peak_at_ms').lexeme, UINT, 'peak_at_ms must be an integer');
  for (const [name, pattern] of [['net_bytes', SINT], ['returned_bytes', UINT]]) {
    const node = field(summary, name);
    if (node.type === 'literal') assert.equal(node.value, null, `${name} literal must be null`);
    else assert.match(node.value ?? '', pattern, `${name} must be a canonical decimal string or null`);
  }
  assert.equal(field(summary, 'incomplete').type, 'literal');
  assert.equal(typeof field(summary, 'incomplete').value, 'boolean', 'incomplete must be a boolean');
  for (const sample of field(root, 'samples').items) {
    assert.deepEqual([...kinds(sample)].sort(), ['available_bytes', 'elapsed_ms'], 'sample fields');
    assert.match(field(sample, 'elapsed_ms').lexeme ?? '', UINT, 'elapsed_ms must be an integer literal');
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
  assert.deepEqual(Object.keys(actual).sort(), ['samples', 'summary', 'version'], `${label}: top-level fields`);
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
