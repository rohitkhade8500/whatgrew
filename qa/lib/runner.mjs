import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

// bin = { file, prefixArgs?, env? }. The file is executed directly, never through a shell.
export function runCli(bin, args, options = {}) {
  const result = spawnSync(bin.file, [...(bin.prefixArgs ?? []), ...args], {
    shell: false,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
    timeout: options.timeoutMs ?? 30000,
    maxBuffer: 64 * 1024 * 1024,
    cwd: options.cwd,
    env: { ...process.env, ...(bin.env ?? {}), ...(options.env ?? {}) },
  });
  return {
    status: result.status,
    signal: result.signal,
    error: result.error,
    timedOut: result.error?.code === 'ETIMEDOUT',
    stdout: result.stdout ? result.stdout.toString('utf8') : '',
    stderr: result.stderr ? result.stderr.toString('utf8') : '',
  };
}

// Temp area whose directory names contain spaces and synthetic canary words.
export function createSandbox() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'what grew qa '));
  const dir = path.join(root, 'canary-dir-qa7 with spaces');
  fs.mkdirSync(dir);
  let counter = 0;
  return {
    root,
    dir,
    write(name, data) {
      const file = path.join(dir, `canary-file-qa7 ${String(++counter).padStart(3, '0')} ${name}.json`);
      fs.writeFileSync(file, data);
      return file;
    },
    listing() {
      return fs.readdirSync(root, { recursive: true }).sort();
    },
    cleanup() {
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}

// Strings that must never appear in stdout or stderr of a run on this file.
// Includes machine identifiers read from this machine. They are never written to disk.
export function pathLeakTokens(file, sandbox) {
  const paths = [file, sandbox.dir, sandbox.root, os.tmpdir(), os.homedir(), process.cwd()];
  const names = [path.basename(file), path.basename(sandbox.dir), path.basename(sandbox.root)];
  const machine = [os.userInfo().username, os.hostname()].filter((value) => value.length >= 4);
  return {
    pathLike: [...paths, ...paths.map((value) => value.replaceAll('\\', '/')), ...names],
    machine,
  };
}
