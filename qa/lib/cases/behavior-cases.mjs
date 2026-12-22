import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import { loadValidFixtures } from '../fixtures.mjs';
import { runCli, pathLeakTokens } from '../runner.mjs';
import { assertAccepted, assertRejected, assertNoLeak } from '../checks.mjs';
import { runReplay, ENV_CANARY } from './support.mjs';

const fixture = (id) => loadValidFixtures().find((entry) => entry.id === id);
const sha256 = (file) => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');

export function behaviorCases() {
  const spike = fixture('normal-spike-recover');
  return [
    {
      group: 'behavior',
      id: 'behavior-spaces-and-non-ascii-path',
      title: 'behavior-spaces-and-non-ascii-path: absolute path with spaces and non-ASCII characters',
      run(ctx) {
        const { res, tokens } = runReplay(ctx, spike.inputText, 'caf\u00e9 \u30c6\u30b9\u30c8 spaces');
        assertAccepted(res, spike.expected, 'non-ASCII path');
        assertNoLeak(res.stdout, tokens, 'stdout');
      },
    },
    {
      group: 'behavior',
      id: 'behavior-relative-path',
      title: 'behavior-relative-path: relative file name resolved against the working directory, which has spaces',
      run(ctx) {
        const file = ctx.sandbox.write('relative', spike.inputText);
        const res = runCli(ctx.bin, ['replay', path.basename(file)], { cwd: ctx.sandbox.dir });
        assertAccepted(res, spike.expected, 'relative path');
        assertNoLeak(res.stdout, pathLeakTokens(file, ctx.sandbox), 'stdout');
      },
    },
    {
      group: 'behavior',
      id: 'behavior-read-only-input',
      title: 'behavior-read-only-input: a read-only input file is accepted',
      run(ctx) {
        const file = ctx.sandbox.write('readonly', spike.inputText);
        fs.chmodSync(file, 0o444);
        try {
          assertAccepted(runCli(ctx.bin, ['replay', file]), spike.expected, 'read-only input');
        } finally {
          fs.chmodSync(file, 0o666);
        }
      },
    },
    {
      group: 'behavior',
      id: 'behavior-no-file-changes',
      title: 'behavior-no-file-changes: replay leaves the input and its directory untouched',
      run(ctx) {
        const file = ctx.sandbox.write('untouched', spike.inputText);
        const hash = sha256(file);
        const before = ctx.sandbox.listing();
        const mtime = fs.statSync(file).mtimeMs;
        assertAccepted(runCli(ctx.bin, ['replay', file], { cwd: ctx.sandbox.dir }), spike.expected, 'untouched');
        assert.equal(sha256(file), hash, 'input content changed');
        assert.equal(fs.statSync(file).mtimeMs, mtime, 'input modification time changed');
        assert.deepEqual(ctx.sandbox.listing(), before, 'replay created or removed files');
      },
    },
    {
      group: 'behavior',
      id: 'behavior-deterministic-output',
      title: 'behavior-deterministic-output: two runs give byte-identical stdout',
      run(ctx) {
        const file = ctx.sandbox.write('twice', spike.inputText);
        const first = runCli(ctx.bin, ['replay', file]);
        const second = runCli(ctx.bin, ['replay', file]);
        assertAccepted(first, spike.expected, 'first run');
        assert.equal(second.stdout, first.stdout);
      },
    },
    {
      group: 'behavior',
      id: 'behavior-no-waiting',
      title: 'behavior-no-waiting: timestamps are data, replay does not sleep or wait between samples',
      run(ctx) {
        const far = fixture('normal-elapsed-max-safe');
        const started = Date.now();
        const { res } = runReplay(ctx, far.inputText, 'no-waiting', { timeoutMs: 5000 });
        assertAccepted(res, far.expected, 'no waiting');
        assert.ok(Date.now() - started < 5000, 'replay took 5 s or longer');
      },
    },
  ];
}

export function cliErrorCases() {
  const run = (ctx, args, file) => {
    const res = runCli(ctx.bin, args, { env: { WHATGREW_QA_ENV_CANARY: ENV_CANARY } });
    const tokens = { ...pathLeakTokens(file ?? ctx.sandbox.dir, ctx.sandbox), canaries: [ENV_CANARY] };
    return { res, tokens };
  };
  const rejects = (id, title, makeArgs, { file, brief = true } = {}) => ({
    group: 'privacy',
    id,
    title: `${id}: ${title}`,
    run(ctx) {
      const { res, tokens } = run(ctx, makeArgs(ctx), file?.(ctx));
      assertRejected(res, tokens, id, { brief });
    },
  });
  const missing = (ctx) => path.join(ctx.sandbox.dir, 'canary-missing-qa7 file.json');
  return [
    rejects('cli-missing-file', 'nonexistent input path is rejected without repeating the path', (c) => ['replay', missing(c)], { file: missing }),
    rejects('cli-directory-as-input', 'a directory is rejected without repeating the path', (c) => ['replay', c.sandbox.dir]),
    rejects('cli-no-arguments', 'no arguments (usage text allowed)', () => [], { brief: false }),
    rejects('cli-replay-without-path', 'replay with no path (usage text allowed)', () => ['replay'], { brief: false }),
    rejects('cli-unknown-command', 'unknown subcommand (usage text allowed)', () => ['frobnicate'], { brief: false }),
  ];
}
