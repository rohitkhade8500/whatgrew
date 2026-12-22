// Process-level checks for `whatgrew record` inputs that must fail during argument parsing (review finding F11).
//
// Safety rule: no case passes a valid drive together with valid seconds (valid per contracts/README.md:
// a drive letter and colon, and 1 to 300 seconds in plain decimal). Every case has an invalid drive,
// invalid seconds, or leaves a flag out. A correct binary fails during argument parsing and never
// samples a disk. A faulty parser that accepts the bad value would start a read-only recording,
// and the 3 s timeout kills it. assertRejected then fails the case with "process timed out".
//   seconds cases:  valid drive `C:`, invalid seconds, so the seconds rule alone must reject.
//   drive cases:    invalid drive, seconds 15, so the drive rule alone must reject.
//   missing and duplicate cases: the other flag is left out.
// Rust unit tests in core/src/main.rs check the parsed error values. This file checks the process
// exit status, stdout and stderr.
import { runCli, pathLeakTokens } from '../runner.mjs';
import { assertRejected } from '../checks.mjs';
import { ENV_CANARY } from './support.mjs';

export const RECORD_TIMEOUT_MS = 3000;

const UNC = '\\\\server\\share';

const reject = (id, title, args, canaries = []) => ({
  group: 'record-args',
  id,
  title: `${id}: ${title}`,
  args,
  run(ctx) {
    const res = runCli(ctx.bin, ['record', ...args], { timeoutMs: RECORD_TIMEOUT_MS, env: { WHATGREW_QA_ENV_CANARY: ENV_CANARY } });
    const tokens = { ...pathLeakTokens(ctx.sandbox.dir, ctx.sandbox), canaries: [ENV_CANARY, ...canaries] };
    assertRejected(res, tokens, id);
  },
});

export function recordArgCases() {
  return [
    reject('record-seconds-0', 'record --drive C: --seconds 0', ['--drive', 'C:', '--seconds', '0']),
    reject('record-seconds-301', 'record --drive C: --seconds 301', ['--drive', 'C:', '--seconds', '301']),
    reject('record-seconds-leading-zero', 'record --drive C: --seconds 015', ['--drive', 'C:', '--seconds', '015']),
    reject('record-drive-with-backslash', 'record --drive C:\\ --seconds 15 (a path, not a drive letter)', ['--drive', 'C:\\', '--seconds', '15']),
    reject('record-drive-unc-share', 'record --drive \\\\server\\share --seconds 15, and the share is not repeated', ['--drive', UNC, '--seconds', '15'], [UNC]),
    reject('record-missing-drive', 'record --seconds 15 with no --drive', ['--seconds', '15']),
    reject('record-missing-seconds', 'record --drive C: with no --seconds', ['--drive', 'C:']),
    reject('record-duplicate-drive', 'record --drive C: --drive C: (no seconds)', ['--drive', 'C:', '--drive', 'C:']),
    reject('record-duplicate-seconds', 'record --seconds 15 --seconds 15 (no drive)', ['--seconds', '15', '--seconds', '15']),
  ];
}
