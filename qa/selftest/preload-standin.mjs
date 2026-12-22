// Lets `node.exe replay <path>` behave like the CLI, so WHATGREW_BIN can point at node.exe in self-tests.
// Used via NODE_OPTIONS=--import <this file>. QA-only. It is not the product.
// It activates only when node's entry script does not exist, which is true for `node replay <path>`
// and bare `node`, and false for the node --test runner and test files that inherit NODE_OPTIONS.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REFERENCE = path.join(path.dirname(fileURLToPath(import.meta.url)), 'reference-cli.mjs');
const entry = process.argv[1];

if (entry === undefined || !fs.existsSync(entry)) {
  // The first token is resolved to an absolute path by node, so only its base name is the command.
  const command = entry === undefined ? [] : [path.basename(entry)];
  process.argv = [process.argv[0], REFERENCE, ...command, ...process.argv.slice(2)];
  await import(pathToFileURL(REFERENCE).href);
  // Flush stdout, then stop before node tries to load "replay" as the main script.
  await new Promise((resolve) => process.stdout.write('', resolve));
  process.exit(0);
}
