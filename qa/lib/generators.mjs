// Cases built in memory so no large fixture file sits in the repository.
const MIB = 1024 * 1024;

export const docText = (pairs) =>
  JSON.stringify({ version: 1, samples: pairs.map(([elapsed_ms, available_bytes]) => ({ elapsed_ms, available_bytes })) });

const asSamples = (pairs) => pairs.map(([elapsed_ms, available_bytes]) => ({ elapsed_ms, available_bytes }));

// Hand derivation, 10,000 samples at 1000 ms spacing.
// Samples 0..4999: free = 1,000,000,000,000 - i * 1,000,000. The lowest is i=4999:
//   1,000,000,000,000 - 4,999,000,000 = 995,001,000,000, at 4,999,000 ms.
// Samples 5000..9999: free = lowest + (i - 4999) * 500,000. Final i=9999 adds 5000 * 500,000 = 2,500,000,000:
//   995,001,000,000 + 2,500,000,000 = 997,501,000,000.
// peak = 4,999,000,000. net = 1,000,000,000,000 - 997,501,000,000 = 2,499,000,000. returned = 2,500,000,000.
export function largeVShape() {
  const pairs = [];
  for (let i = 0; i < 10000; i++) {
    const free = i <= 4999 ? 1_000_000_000_000 - i * 1_000_000 : 995_001_000_000 + (i - 4999) * 500_000;
    pairs.push([i * 1000, String(free)]);
  }
  const summary = { peak_bytes: '4999000000', peak_at_ms: 4999000, net_bytes: '2499000000', returned_bytes: '2500000000', incomplete: false };
  return { text: docText(pairs), expected: { version: 1, samples: asSamples(pairs), summary } };
}

// All 10,000 readings equal 5,000,000,000,000. Peak 0 at the earliest time. Everything else 0.
export function largeFlat() {
  const pairs = Array.from({ length: 10000 }, (_, i) => [i * 10, '5000000000000']);
  const summary = { peak_bytes: '0', peak_at_ms: 0, net_bytes: '0', returned_bytes: '0', incomplete: false };
  return { text: docText(pairs), expected: { version: 1, samples: asSamples(pairs), summary } };
}

// Readings with i % 3 == 1 are missing. Valid ones fall by 1000 per index from 2,000,000,000,000.
// finalMissing=false: last index 9999 (9999 % 3 == 0) is valid, so it is the lowest.
//   free = 2,000,000,000,000 - 9,999,000 = 1,999,990,001,000. peak = net = 9,999,000 at 99,990 ms. returned = 0.
// finalMissing=true: index 9999 is missing. The lowest valid reading is index 9998 (9998 % 3 == 2).
//   peak = 9,998,000 at 99,980 ms. net and returned are null.
export function largeWithGaps(finalMissing) {
  const pairs = [];
  for (let i = 0; i < 10000; i++) {
    const missing = i % 3 === 1 || (finalMissing && i === 9999);
    pairs.push([i * 10, missing ? null : String(2_000_000_000_000 - i * 1000)]);
  }
  const summary = finalMissing
    ? { peak_bytes: '9998000', peak_at_ms: 99980, net_bytes: null, returned_bytes: null, incomplete: true }
    : { peak_bytes: '9999000', peak_at_ms: 99990, net_bytes: '9999000', returned_bytes: '0', incomplete: true };
  return { text: docText(pairs), expected: { version: 1, samples: asSamples(pairs), summary } };
}

// A valid two-sample document padded with trailing spaces to exactly `size` bytes.
export function paddedDocument(size) {
  const base = docText([[0, '100'], [1000, '40']]);
  return { buffer: Buffer.from(base + ' '.repeat(size - base.length), 'utf8'), summary: { peak_bytes: '60', peak_at_ms: 1000, net_bytes: '60', returned_bytes: '0', incomplete: false } };
}

export const MAX_FILE = 2 * MIB;

export const tooManySamples = () => docText(Array.from({ length: 10001 }, (_, i) => [i, '100']));

export const tooManyObservationsV2 = () =>
  JSON.stringify({
    version: 2,
    samples: [{ elapsed_ms: 0, available_bytes: '100' }, { elapsed_ms: 1000, available_bytes: '90' }],
    folders: [
      {
        label: 'cache',
        observations: Array.from({ length: 10001 }, (_, i) => ({
          started_ms: i,
          finished_ms: i,
          bytes: '100',
          files: 1,
          unreadable_dirs: 0,
          cloud_only_files: 0,
          complete: true,
        })),
      },
    ],
  });

export const deepNesting = (depth) =>
  `{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"100"},{"elapsed_ms":1,"available_bytes":"90"}],"x":${'['.repeat(depth)}${']'.repeat(depth)}}`;

export const unclosedDeepArray = (depth) => '['.repeat(depth);

export const hugeByteString = (digits) =>
  `{"version":1,"samples":[{"elapsed_ms":0,"available_bytes":"100"},{"elapsed_ms":1,"available_bytes":"${'9'.repeat(digits)}"}]}`;

// mulberry32 for reproducible pseudo-random sessions.
export function prng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const U64_MAX = 18446744073709551615n;

// Sessions with frequent ties, gaps and values near the u64 and 2^53 limits.
export function randomPairs(rand) {
  const count = 2 + Math.floor(rand() * 39);
  const anchors = [0n, 1n, 9007199254740991n, 9007199254740992n, 123456789012345678n, U64_MAX - 3n, U64_MAX];
  const base = anchors[Math.floor(rand() * anchors.length)];
  const palette = Array.from({ length: 4 }, () => {
    const delta = BigInt(Math.floor(rand() * 4));
    const value = rand() < 0.5 ? base + delta : base - delta;
    return value < 0n ? 0n : value > U64_MAX ? U64_MAX : value;
  });
  const pairs = [];
  let elapsed = 0;
  for (let i = 0; i < count; i++) {
    if (i > 0) elapsed += 1 + Math.floor(rand() * 5000);
    const missingChance = i === count - 1 ? 0.3 : 0.2;
    const missing = i > 0 && rand() < missingChance;
    pairs.push([elapsed, missing ? null : String(palette[Math.floor(rand() * palette.length)])]);
  }
  return pairs;
}
