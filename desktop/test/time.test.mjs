import assert from 'node:assert/strict'
import test from 'node:test'
import {
  formatLocalInputValue,
  resolveLocalDateTime,
  resolvePresetWindow,
  validateCustomWindow,
} from '../src/time.mjs'

test('presets compute exact elapsed durations independent of DST', () => {
  // 2024-03-10T10:00:00Z is right after America/New_York spring-forward.
  const now = Date.parse('2024-03-10T10:00:00.000Z')
  assert.deepEqual(resolvePresetWindow('1h', now), {fromMs: now - 3_600_000, untilMs: now})
  assert.deepEqual(resolvePresetWindow('24h', now), {fromMs: now - 86_400_000, untilMs: now})
  assert.deepEqual(resolvePresetWindow('7d', now), {fromMs: now - 604_800_000, untilMs: now})
  assert.equal(resolvePresetWindow('bad', now), null)
})

test('resolveLocalDateTime flags nonexistent spring-forward and ambiguous fall-back times', () => {
  // America/New_York 2024-03-10 02:30 does not exist (springs from 01:59 EST to 03:00 EDT).
  const gap = resolveLocalDateTime('2024-03-10T02:30', 'America/New_York')
  assert.equal(gap.status, 'nonexistent')

  // America/New_York 2024-11-03 01:30 occurs twice (EDT -04:00 then EST -05:00).
  const fold = resolveLocalDateTime('2024-11-03T01:30', 'America/New_York')
  assert.equal(fold.status, 'ambiguous')
  assert.equal(fold.options.length, 2)
  assert.equal(fold.options[0].offsetMinutes, -240)
  assert.equal(fold.options[1].offsetMinutes, -300)
  assert.equal(fold.options[1].utcMs - fold.options[0].utcMs, 3_600_000)

  // Normal time resolves uniquely.
  const normal = resolveLocalDateTime('2024-06-15T14:20', 'UTC')
  assert.equal(normal.status, 'ok')
  assert.equal(normal.utcMs, Date.parse('2024-06-15T14:20:00.000Z'))
  assert.equal(formatLocalInputValue(normal.utcMs, 'UTC'), '2024-06-15T14:20')

  // Invalid strings and calendar overflow rejected.
  assert.equal(resolveLocalDateTime('2024-02-30T10:00', 'UTC').status, 'invalid')
  assert.equal(resolveLocalDateTime('not-a-date', 'UTC').status, 'invalid')
})

test('validateCustomWindow rejects reversed, equal, invalid, and future intervals', () => {
  const now = Date.parse('2026-12-23T10:00:00.000Z')
  assert.equal(validateCustomWindow(now - 60_000, now, now), null)
  assert.match(validateCustomWindow(now, now, now) ?? '', /before end/i)
  assert.match(validateCustomWindow(now + 1, now, now) ?? '', /before end/i)
  assert.match(validateCustomWindow(now - 60_000, now + 1, now) ?? '', /future/i)
  assert.match(validateCustomWindow(Number.NaN, now, now) ?? '', /valid/i)
})
