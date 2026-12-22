// Harness self-check. Not product evidence.
//   node --test qa/selftest/harness.test.mjs
// 1. A correct stand-in CLI must pass every binary case.
// 2. Each deliberately faulty stand-in must fail the cases listed for it.
import { describe, test, after } from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createSandbox } from '../lib/runner.mjs';
import { binaryCases } from '../lib/cases/index.mjs';
import { MUTANTS } from './mutants.mjs';

const REFERENCE = path.join(path.dirname(fileURLToPath(import.meta.url)), 'reference-cli.mjs');
const standIn = (mutant) => ({ file: process.execPath, prefixArgs: [REFERENCE], env: mutant ? { QA_MUTANT: mutant } : { QA_MUTANT: '' } });

const sandbox = createSandbox();
after(() => sandbox.cleanup());
const cases = binaryCases();

describe('harness: a correct stand-in passes every case', () => {
  for (const item of cases) {
    test(item.title, () => item.run({ bin: standIn(''), sandbox }));
  }
});

describe('harness: faulty stand-ins are caught', () => {
  for (const [mutant, ids] of Object.entries(MUTANTS)) {
    test(`fault "${mutant}" fails ${ids.join(', ')}`, () => {
      for (const id of ids) {
        const item = cases.find((c) => c.id === id);
        assert.ok(item, `no case with id ${id}`);
        assert.throws(() => item.run({ bin: standIn(mutant), sandbox }), `fault "${mutant}" survived case ${id}`);
      }
    });
  }

  test('every listed case id exists', () => {
    const known = new Set(cases.map((c) => c.id));
    const unknown = Object.values(MUTANTS).flat().filter((id) => !known.has(id));
    assert.deepEqual(unknown, []);
  });
});
