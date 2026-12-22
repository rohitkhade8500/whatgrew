import { loadValidFixtures, loadInvalidFixtures } from '../fixtures.mjs';
import { assertAccepted, assertRejected, assertNoLeak } from '../checks.mjs';
import { runReplay } from './support.mjs';

export function validFixtureCases() {
  return loadValidFixtures().map((fixture) => ({
    group: 'valid',
    id: fixture.id,
    title: `${fixture.id}: ${fixture.title}`,
    run(ctx) {
      const { res, tokens } = runReplay(ctx, fixture.inputText, fixture.id);
      assertAccepted(res, fixture.expected, fixture.id);
      assertNoLeak(res.stdout, tokens, `${fixture.id} stdout`);
      assertNoLeak(res.stderr, tokens, `${fixture.id} stderr`);
    },
  }));
}

export function invalidFixtureCases() {
  return loadInvalidFixtures().map((fixture) => ({
    group: fixture.id.startsWith('privacy-') ? 'privacy' : 'invalid',
    id: fixture.id,
    title: `${fixture.id} (${fixture.reason}): ${fixture.why}`,
    run(ctx) {
      const { res, tokens } = runReplay(ctx, fixture.bytes, fixture.id, { canaries: fixture.canaries });
      assertRejected(res, tokens, fixture.id);
    },
  }));
}
