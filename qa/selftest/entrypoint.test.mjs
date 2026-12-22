// Runs qa/acceptance/replay.test.mjs itself in child processes to prove how it treats WHATGREW_BIN.
//   node --test qa/selftest/entrypoint.test.mjs
// Not product evidence.
import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { binaryCases } from '../lib/cases/index.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SUITE = path.join(HERE, '..', 'acceptance', 'replay.test.mjs');
const PRELOAD = pathToFileURL(path.join(HERE, 'preload-standin.mjs')).href;
const TOTAL_BINARY_CASES = binaryCases().length;

function runSuite(env) {
  const clean = { ...process.env };
  delete clean.NODE_TEST_CONTEXT;
  delete clean.WHATGREW_BIN;
  const result = spawnSync(process.execPath, ['--test', '--test-reporter=tap', SUITE], {
    env: { ...clean, ...env },
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    timeout: 600000,
  });
  const count = (name) => Number(new RegExp(`^# ${name} (\\d+)`, 'm').exec(result.stdout)?.[1]);
  return { status: result.status, pass: count('pass'), fail: count('fail'), skipped: count('skipped'), tests: count('tests'), out: result.stdout };
}

describe('replay.test.mjs entry point', () => {
  test('WHATGREW_BIN unset: binary cases are skipped, consistency checks still pass, exit status is 0', () => {
    const run = runSuite({});
    assert.equal(run.status, 0);
    assert.equal(run.fail, 0);
    assert.equal(run.skipped, TOTAL_BINARY_CASES, 'every binary case, and only binary cases, must be skipped');
    assert.ok(run.pass > 100, 'consistency checks must run');
  });

  test('WHATGREW_BIN names a missing file: the suite fails instead of skipping', () => {
    const run = runSuite({ WHATGREW_BIN: path.join(HERE, 'does-not-exist', 'whatgrew.exe') });
    assert.notEqual(run.status, 0);
    assert.equal(run.skipped, 0, 'nothing may be skipped when a binary was supplied');
    assert.ok(run.fail >= TOTAL_BINARY_CASES, `expected every binary case to fail, got ${run.fail}`);
  });

  test('WHATGREW_BIN names a directory: the suite fails', () => {
    const run = runSuite({ WHATGREW_BIN: HERE });
    assert.notEqual(run.status, 0);
    assert.equal(run.skipped, 0);
  });

  test('WHATGREW_BIN is empty: the suite fails', () => {
    const run = runSuite({ WHATGREW_BIN: '' });
    assert.notEqual(run.status, 0);
    assert.equal(run.skipped, 0);
  });

  test('WHATGREW_BIN is an executable that is not WhatGrew: the suite fails', () => {
    // node.exe without the stand-in preload treats "replay" as a missing script.
    const run = runSuite({ WHATGREW_BIN: process.execPath });
    assert.notEqual(run.status, 0);
    assert.equal(run.skipped, 0);
    assert.ok(run.fail > TOTAL_BINARY_CASES / 2);
  });

  test('WHATGREW_BIN is a real executable that behaves correctly: all binary cases pass, none skipped', () => {
    const run = runSuite({ WHATGREW_BIN: process.execPath, NODE_OPTIONS: `--import ${PRELOAD}` });
    assert.equal(run.fail, 0, run.out.split('\n').filter((line) => /^\s*not ok/.test(line)).slice(0, 10).join('\n'));
    assert.equal(run.status, 0);
    assert.equal(run.skipped, 0);
    assert.ok(run.pass >= TOTAL_BINARY_CASES + 100, `only ${run.pass} tests passed`);
  });
});
