// QA-owned stand-in for `whatgrew replay <path>`, built on the QA oracle.
// Used only by qa/selftest to prove that the acceptance suite passes a correct CLI
// and fails broken ones. It is not the product and not evidence about the Rust engine.
// QA_MUTANT selects a deliberate fault from mutants.mjs.
import fs from 'node:fs';
import { validateReplay } from '../lib/model.mjs';
import { LENIENT, computeSummary, computeSummaryV2, computeSummaryV3 } from './mutants.mjs';

const mutant = process.env.QA_MUTANT ?? '';
const [command, file, ...extra] = process.argv.slice(2);

function fail(message, status = 1) {
  process.stderr.write(`${message}\n`);
  process.exit(mutant === 'exit-zero-on-error' ? 0 : status);
}

// Stand-in for `record` argument parsing only. It never samples a disk.
// Valid arguments reach a 6 s wait, which models a recorder that started and trips the 3 s test timeout.
function recordStub(args) {
  const isWin = process.platform === 'win32';
  const isUnix = process.platform === 'linux' || process.platform === 'darwin';
  const given = new Map();
  for (let i = 0; i < args.length; i += 2) {
    const [flag, value] = [args[i], args[i + 1]];
    const allowed = flag === '--seconds' || (flag === '--drive' && isWin) || (flag === '--volume' && isUnix);
    if (!allowed || value === undefined || given.has(flag)) fail('error: invalid arguments', 2);
    given.set(flag, value);
  }
  const drive = given.get('--drive');
  const volume = given.get('--volume');
  const seconds = given.get('--seconds');
  if ((isWin && drive === undefined) || (isUnix && volume === undefined) || seconds === undefined) {
    fail('error: invalid arguments', 2);
  }
  const targetOk = isWin
    ? /^[A-Za-z]:$/.test(drive) || mutant === 'record-lenient-drive'
    : volume.length > 0 && volume.startsWith('/') && !volume.includes('\0');
  const strict = /^[1-9][0-9]{0,2}$/.test(seconds) && Number(seconds) <= 300;
  const secondsOk = strict || (mutant === 'record-lenient-seconds' && /^[0-9]+$/.test(seconds));
  if (!targetOk || !secondsOk) {
    const leak = mutant === 'record-leaks-drive' ? (drive ?? volume) : '';
    fail(leak ? `error: invalid target ${leak}` : 'error: invalid arguments', 2);
  }
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 6000);
  fail('error: unsupported platform', 1);
}

if (command === 'record') recordStub(process.argv.slice(3));
if (command !== 'replay' || !file || extra.length > 0) fail('usage: whatgrew replay <path>', 2);

let bytes;
try {
  bytes = fs.readFileSync(file);
} catch {
  fail(mutant === 'leak-path' ? `error: cannot read ${file}` : 'error: cannot read input');
}

// A faulty variant accepts some inputs that the spec rejects.
function lenient(outcome) {
  if (!LENIENT[mutant]?.includes(outcome.reason)) return undefined;
  try {
    const document = JSON.parse(bytes.toString('utf8'));
    const samples = document.samples.map((s) => ({
      elapsed_ms: s.elapsed_ms,
      available_bytes: s.available_bytes === null ? null : String(s.available_bytes),
    }));
    if (document.version === 3 && Array.isArray(document.folders)) {
      return {
        ok: true,
        session: {
          version: 3,
          folder_metric: document.folder_metric,
          samples,
          folders: document.folders,
          watched_allocated_bytes: document.watched_allocated_bytes,
        },
      };
    }
    if (document.version === 2 && Array.isArray(document.folders)) {
      return { ok: true, session: { version: 2, samples, folders: document.folders } };
    }
    return { ok: true, session: { version: 1, samples } };
  } catch {
    return undefined;
  }
}

let outcome = validateReplay(bytes);
if (!outcome.ok) outcome = lenient(outcome) ?? outcome;
if (!outcome.ok) {
  if (mutant === 'panic' && outcome.reason === 'syntax.depth') fail("thread 'main' panicked at src/main.rs:1:1:\nstack overflow", 101);
  fail(mutant === 'leak-input' ? `error: invalid input near ${bytes.toString('utf8').slice(0, 150)}` : 'error: invalid input');
}

const { samples, version, folders, folder_metric, watched_allocated_bytes } = outcome.session;
if (mutant === 'waits' && samples.at(-1).elapsed_ms > 1e9) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 7000);
if (mutant === 'writes-file') fs.writeFileSync(`${file}.cache`, 'x');

const outSamples = mutant === 'drop-null-samples' ? samples.filter((s) => s.available_bytes !== null) : samples;
const result =
  version === 3
    ? {
        version: 3,
        folder_metric,
        samples: outSamples,
        folders,
        watched_allocated_bytes,
        summary: computeSummaryV3(mutant, samples, folders, watched_allocated_bytes),
      }
    : version === 2
      ? { version: 2, samples: outSamples, folders, summary: computeSummaryV2(mutant, samples, folders) }
      : { version: 1, samples: outSamples, summary: computeSummary(mutant, samples) };
process.stdout.write(`${mutant === 'banner' ? 'whatgrew replay\n' : ''}${JSON.stringify(result)}\n`);
