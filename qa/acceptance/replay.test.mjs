// WhatGrew M1 acceptance suite for `whatgrew replay <path>`.
//   node --test qa/acceptance/replay.test.mjs
// Fixture consistency always runs. Binary tests run only when WHATGREW_BIN names the executable.
import { describe, test, after } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { runCli, createSandbox } from '../lib/runner.mjs';
import { binaryCases } from '../lib/cases/index.mjs';
import { loadValidFixtures } from '../lib/fixtures.mjs';
import { registerConsistencyTests } from './consistency.mjs';

registerConsistencyTests();

const SKIP_REASON = 'WHATGREW_BIN is not set. Build the Rust CLI and set it to the executable path to run binary tests.';
const supplied = process.env.WHATGREW_BIN;
const binaryRequested = supplied !== undefined;

let sandbox;
const getSandbox = () => (sandbox ??= createSandbox());
after(() => sandbox?.cleanup());

if (binaryRequested) {
  test('binary: WHATGREW_BIN is an executable file that starts', () => {
    assert.ok(supplied.trim().length > 0, 'WHATGREW_BIN is set but empty');
    assert.ok(fs.existsSync(supplied), 'WHATGREW_BIN does not point to an existing path');
    assert.ok(fs.statSync(supplied).isFile(), 'WHATGREW_BIN does not point to a file');
    const probe = loadValidFixtures()[0];
    const file = getSandbox().write('preflight', probe.inputText);
    const res = runCli({ file: path.resolve(supplied) }, ['replay', file]);
    assert.equal(res.error, undefined, `binary could not be started (${res.error?.code})`);
    assert.equal(res.signal, null, 'binary was ended by a signal');
  });
}

const cases = binaryCases();
const groups = [...new Set(cases.map((c) => c.group))];
for (const group of groups) {
  describe(`binary ${group}`, () => {
    for (const item of cases.filter((c) => c.group === group)) {
      const options = binaryRequested ? {} : { skip: SKIP_REASON };
      test(item.title, options, () => item.run({ bin: { file: path.resolve(supplied ?? '.') }, sandbox: getSandbox() }));
    }
  });
}
