// Process-level checks for `whatgrew record` inputs that must fail during argument parsing (review finding F11 + M7).
//
// Safety rule: no case passes a valid platform target together with valid seconds (1 to 300 in
// plain decimal). Every case uses an invalid target, invalid seconds, wrong-platform flag,
// conflicting flags, or omits a required flag. A correct binary fails during argument parsing
// and never samples a disk.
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
  const cases = [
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

  if (process.platform === 'win32') {
    cases.push(
      reject('record-wrong-platform-volume', 'record --volume /tmp --seconds 15 rejected on Windows', ['--volume', '/tmp', '--seconds', '15'], ['/tmp']),
      reject('record-conflicting-drive-volume', 'record --drive C: --volume /tmp --seconds 15 rejected', ['--drive', 'C:', '--volume', '/tmp', '--seconds', '15'], ['/tmp']),
    );
  } else if (process.platform === 'linux' || process.platform === 'darwin') {
    cases.push(
      reject('record-wrong-platform-drive', 'record --drive C: --seconds 15 rejected on Unix', ['--drive', 'C:', '--seconds', '15']),
      reject('record-conflicting-volume-drive', 'record --volume / --drive C: --seconds 15 rejected', ['--volume', '/', '--drive', 'C:', '--seconds', '15']),
      reject('record-volume-relative', 'record --volume relative/canary --seconds 15 rejected', ['--volume', 'relative/canary', '--seconds', '15'], ['relative/canary']),
      reject('record-volume-empty', 'record --volume "" --seconds 15 rejected', ['--volume', '', '--seconds', '15']),
      reject('record-volume-seconds-0', 'record --volume / --seconds 0 rejected', ['--volume', '/', '--seconds', '0']),
      reject('record-volume-seconds-301', 'record --volume / --seconds 301 rejected', ['--volume', '/', '--seconds', '301']),
      reject('record-volume-duplicate', 'record --volume / --volume / (no seconds) rejected', ['--volume', '/', '--volume', '/']),
    );
  }

  return cases;
}
