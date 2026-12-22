import {
  largeVShape, largeFlat, largeWithGaps, paddedDocument, MAX_FILE, tooManySamples, tooManyObservationsV2,
  deepNesting, unclosedDeepArray, hugeByteString, prng, randomPairs, docText,
} from '../generators.mjs';
import { validateReplay, expectedResult } from '../model.mjs';
import { assertAccepted, assertRejected } from '../checks.mjs';
import { runReplay } from './support.mjs';

const accepted = (id, title, build) => ({
  group: 'generated',
  id,
  title: `${id}: ${title}`,
  run(ctx) {
    const { text, expected } = build();
    const { res } = runReplay(ctx, text, id, { timeoutMs: 60000 });
    assertAccepted(res, expected, id);
  },
});

const rejected = (id, title, makeData) => ({
  group: 'limits',
  id,
  title: `${id}: ${title}`,
  run(ctx) {
    const { res, tokens } = runReplay(ctx, makeData(), id, { timeoutMs: 60000 });
    assertRejected(res, tokens, id);
  },
});

export function generatedCases() {
  const cases = [
    accepted('gen-10000-v-shape', 'maximum sample count, hand-derived V shape', largeVShape),
    accepted('gen-10000-flat', 'maximum sample count, no change', largeFlat),
    accepted('gen-10000-gaps-valid-final', 'every third reading missing, final valid', () => largeWithGaps(false)),
    accepted('gen-10000-gaps-missing-final', 'every third reading missing, final missing', () => largeWithGaps(true)),
    {
      group: 'generated',
      id: 'gen-boundary-2mib-exact',
      title: 'gen-boundary-2mib-exact: [interpretation] a file of exactly 2,097,152 bytes is within the 2 MiB bound',
      run(ctx) {
        const { buffer, summary } = paddedDocument(MAX_FILE);
        const expected = { version: 1, samples: [{ elapsed_ms: 0, available_bytes: '100' }, { elapsed_ms: 1000, available_bytes: '40' }], summary };
        assertAccepted(runReplay(ctx, buffer, 'exact-2mib').res, expected, 'exact 2 MiB');
      },
    },
    rejected('limit-10001-samples', 'one sample over the maximum', tooManySamples),
    rejected('limit-v2-10001-observations', 'one folder observation over the v2 maximum', tooManyObservationsV2),
    rejected('limit-file-2mib-plus-1', 'one byte over 2 MiB, otherwise valid', () => paddedDocument(MAX_FILE + 1).buffer),
    rejected('limit-file-8mib', '8 MiB of padding, otherwise valid', () => paddedDocument(4 * MAX_FILE).buffer),
    rejected('limit-deep-nesting-100k', '100,000 nested arrays in an extra field', () => deepNesting(100000)),
    rejected('limit-unclosed-nesting-1m', '1,000,000 unclosed brackets', () => unclosedDeepArray(1000000)),
    rejected('limit-byte-string-100k-digits', 'a 100,000-digit byte count', () => hugeByteString(100000)),
  ];
  // Property-style cases: the oracle is the QA model, which the fixture checks validate.
  for (let seed = 1; seed <= 40; seed++) {
    cases.push({
      group: 'random',
      id: `random-seed-${seed}`,
      title: `random-seed-${seed}: seeded session with ties, gaps and values near 2^53 and 2^64`,
      run(ctx) {
        const text = docText(randomPairs(prng(seed)));
        const parsed = validateReplay(Buffer.from(text));
        if (!parsed.ok) throw new Error(`QA generator produced an invalid session (${parsed.reason})`);
        assertAccepted(runReplay(ctx, text, `random-${seed}`).res, expectedResult(parsed.session), `seed ${seed}`);
      },
    });
  }
  return cases;
}
