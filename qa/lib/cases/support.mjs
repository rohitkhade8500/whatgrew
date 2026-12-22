import { runCli, pathLeakTokens } from '../runner.mjs';

export const ENV_CANARY = 'canary_env_qa7';

// Writes `data` into the sandbox and runs `replay <absolute path>`.
export function runReplay(ctx, data, name, options = {}) {
  const file = ctx.sandbox.write(name, data);
  const res = runCli(ctx.bin, ['replay', file], { env: { WHATGREW_QA_ENV_CANARY: ENV_CANARY }, ...options });
  const leaks = pathLeakTokens(file, ctx.sandbox);
  return { file, res, tokens: { ...leaks, canaries: [ENV_CANARY, ...(options.canaries ?? [])] } };
}
