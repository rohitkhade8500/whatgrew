import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const FIXTURES_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'fixtures');

const S0 = '{"elapsed_ms":0,"available_bytes":"100"}';
const S1 = '{"elapsed_ms":1000,"available_bytes":"90"}';
const S2 = '{"elapsed_ms":2000,"available_bytes":"80"}';
const sample = (elapsed, bytes) => `{"elapsed_ms":${elapsed},"available_bytes":${bytes}}`;
const doc = (version, samples) => `{"version":${version},"samples":${samples}}`;

// Templates for invalid files: one raw JSON value `v` is dropped into an otherwise valid v1 document.
export const TEMPLATES = {
  'bytes@0': (v) => doc(1, `[${sample(0, v)},${S1}]`),
  'bytes@1': (v) => doc(1, `[${S0},${sample(1000, v)},${S2}]`),
  'elapsed@1': (v) => doc(1, `[${S0},${sample(v, '"90"')},${sample(2000000, '"80"')}]`),
  'sample@1': (v) => doc(1, `[${S0},${v}]`),
  version: (v) => doc(v, `[${S0},${S1}]`),
  samples: (v) => doc(1, v),
};

function readJsonFiles(dir) {
  return fs
    .readdirSync(dir)
    .filter((name) => name.endsWith('.json'))
    .sort()
    .flatMap((name) => JSON.parse(fs.readFileSync(path.join(dir, name), 'utf8')).map((entry) => ({ ...entry, file: name })));
}

export function loadValidFixtures() {
  return readJsonFiles(path.join(FIXTURES_DIR, 'valid')).map((entry) => {
    const version = entry.version ?? 1;
    const samples = entry.samples.map(([elapsed_ms, available_bytes]) => ({ elapsed_ms, available_bytes }));
    const payload =
      version === 3
        ? {
            version: 3,
            folder_metric: entry.folder_metric,
            samples,
            folders: entry.folders,
            watched_allocated_bytes: entry.watched_allocated_bytes,
          }
        : version === 2
          ? { version: 2, samples, folders: entry.folders }
          : { version: 1, samples };
    const inputText = entry.inputRaw ?? JSON.stringify(payload, null, 2) + '\n';
    const expected =
      version === 3
        ? {
            version: 3,
            folder_metric: entry.folder_metric,
            samples,
            folders: entry.folders,
            watched_allocated_bytes: entry.watched_allocated_bytes,
            summary: entry.summary,
          }
        : version === 2
          ? { version: 2, samples, folders: entry.folders, summary: entry.summary }
          : { version: 1, samples, summary: entry.summary };
    return {
      id: entry.id,
      file: entry.file,
      title: entry.title,
      derivation: entry.derivation,
      inputText,
      isRaw: entry.inputRaw !== undefined,
      expected,
    };
  });
}

// Tokens usable inside "text" and "latin1": a valid two-sample document and its samples.
const BASE = doc(1, `[${S0},${S1}]`);
const expandTokens = (text) => text.replaceAll('@B@', BASE).replaceAll('@S0@', S0).replaceAll('@S1@', S1).replaceAll('@S2@', S2);

export function loadInvalidFixtures() {
  return readJsonFiles(path.join(FIXTURES_DIR, 'invalid')).map((entry) => {
    let bytes;
    if (entry.template) bytes = Buffer.from(TEMPLATES[entry.template](expandTokens(entry.value)), 'utf8');
    else if (entry.latin1 !== undefined) bytes = Buffer.from(expandTokens(entry.latin1), 'latin1');
    else bytes = Buffer.from(expandTokens(entry.text), 'utf8');
    return { id: entry.id, file: entry.file, reason: entry.reason, why: entry.why, canaries: entry.canaries ?? [], bytes };
  });
}
