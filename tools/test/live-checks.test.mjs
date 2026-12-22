import test from 'node:test'
import assert from 'node:assert/strict'
import {
  DEFAULT_LIVE_TOLERANCE_BYTES,
  availableBytesFromStatfs,
  checkLiveSession,
  parseToleranceBytes,
  validateLiveSession,
} from '../live-checks.mjs'

const GIB = 1024n * 1024n * 1024n
const BASE = 100n * GIB

function makeRawSession(timestamps, byteValues) {
  assert.equal(timestamps.length, byteValues.length)
  const samples = timestamps.map((ms, i) => ({
    elapsed_ms: ms,
    available_bytes: byteValues[i] === null ? null : String(byteValues[i]),
  }))
  const start = byteValues[0]
  let minimum = start
  let peakAtMs = 0
  let incomplete = false
  for (let i = 1; i < byteValues.length; i++) {
    const value = byteValues[i]
    if (value === null) {
      incomplete = true
      continue
    }
    if (value < minimum) {
      minimum = value
      peakAtMs = timestamps[i]
    }
  }
  const end = byteValues.at(-1)
  return {
    version: 1,
    samples,
    summary: {
      peak_bytes: String(start - minimum),
      peak_at_ms: peakAtMs,
      net_bytes: end === null ? null : String(start - end),
      returned_bytes: end === null ? null : String(end - minimum),
      incomplete,
    },
  }
}

function exactSecondTimestamps(count = 16) {
  return Array.from({length: count}, (_, i) => i * 1000)
}

test('plausible session with exact 1000 ms gaps passes', () => {
  const timestamps = exactSecondTimestamps(16)
  const values = timestamps.map((_, i) => BASE - BigInt(i) * 1024n * 1024n)
  const raw = makeRawSession(timestamps, values)

  const summary = checkLiveSession(raw, {
    beforeBytes: BASE,
    afterBytes: BASE - 15n * 1024n * 1024n,
  })
  assert.deepEqual(summary, {sampleCount: 16, durationMs: 15_000})
})

test('session with baseline 5 GiB away from statfs readings fails', () => {
  const timestamps = exactSecondTimestamps(16)
  const valuesAbove = timestamps.map(() => BASE + 5n * GIB)
  const rawAbove = makeRawSession(timestamps, valuesAbove)

  assert.throws(
    () => checkLiveSession(rawAbove, {beforeBytes: BASE, afterBytes: BASE}),
    (err) => {
      assert.match(err.message, /tolerance/i)
      assert.ok(!err.message.includes(String(BASE)))
      assert.ok(!err.message.includes(String(BASE + 5n * GIB)))
      return true
    }
  )

  const valuesBelow = timestamps.map(() => BASE - 5n * GIB)
  const rawBelow = makeRawSession(timestamps, valuesBelow)
  assert.throws(
    () => checkLiveSession(rawBelow, {beforeBytes: BASE, afterBytes: BASE}),
    /tolerance/i
  )
})

test('session with final value 5 GiB away from after-reading fails', () => {
  const timestamps = exactSecondTimestamps(16)
  const valuesAbove = timestamps.map((_, i) => (i === 15 ? BASE + 5n * GIB : BASE))
  assert.throws(
    () => checkLiveSession(makeRawSession(timestamps, valuesAbove), {beforeBytes: BASE, afterBytes: BASE}),
    (err) => {
      assert.match(err.message, /tolerance/i)
      assert.ok(!err.message.includes(String(BASE)))
      assert.ok(!err.message.includes(String(BASE + 5n * GIB)))
      return true
    }
  )

  const valuesBelow = timestamps.map((_, i) => (i === 15 ? BASE - 5n * GIB : BASE))
  assert.throws(
    () => checkLiveSession(makeRawSession(timestamps, valuesBelow), {beforeBytes: BASE, afterBytes: BASE}),
    /tolerance/i
  )
})

test('session with a 3000 ms gap fails', () => {
  const timestamps = [
    0, 1000, 2000, 3000, 4000, 5000, 8000, 9000,
    10000, 11000, 12000, 13000, 14000, 15000,
  ]
  const values = timestamps.map(() => BASE)
  const raw = makeRawSession(timestamps, values)

  assert.throws(
    () => checkLiveSession(raw, {beforeBytes: BASE, afterBytes: BASE}),
    /gap/i
  )
})

test('session with a gap below 500 ms fails', () => {
  const timestamps = [
    0, 300, 1300, 2300, 3300, 4300, 5300, 6300,
    7300, 8300, 9300, 10300, 11300, 12300, 13300, 14500,
  ]
  const values = timestamps.map(() => BASE)
  const raw = makeRawSession(timestamps, values)

  assert.throws(
    () => checkLiveSession(raw, {beforeBytes: BASE, afterBytes: BASE}),
    /gap/i
  )
})

test('existing sample count, duration, and incomplete checks stay enforced', () => {
  const shortTimestamps = exactSecondTimestamps(13)
  assert.throws(
    () => checkLiveSession(makeRawSession(shortTimestamps, shortTimestamps.map(() => BASE)), {
      beforeBytes: BASE,
      afterBytes: BASE,
    }),
    /sample count/i
  )

  const lateTimestamps = exactSecondTimestamps(16)
  lateTimestamps[15] = 18_001
  assert.throws(
    () => checkLiveSession(makeRawSession(lateTimestamps, lateTimestamps.map(() => BASE)), {
      beforeBytes: BASE,
      afterBytes: BASE,
    }),
    /duration/i
  )

  const gapTimestamps = exactSecondTimestamps(16)
  const gapValues = gapTimestamps.map((_, i) => (i === 5 ? null : BASE))
  assert.throws(
    () => checkLiveSession(makeRawSession(gapTimestamps, gapValues), {
      beforeBytes: BASE,
      afterBytes: BASE,
    }),
    /incomplete/i
  )

  assert.throws(
    () => validateLiveSession(null, {beforeBytes: BASE, afterBytes: BASE}),
    /invalid live session/i
  )
})

test('statfs helper and tolerance parser enforce exact bigint inputs', () => {
  assert.equal(
    availableBytesFromStatfs({bavail: 20n, bsize: 4096n}),
    81_920n
  )
  assert.throws(() => availableBytesFromStatfs({bavail: 20, bsize: 4096}))
  assert.throws(() => availableBytesFromStatfs({bavail: -1n, bsize: 4096n}))
  assert.throws(() => availableBytesFromStatfs({bavail: 1n, bsize: 0n}))

  assert.equal(parseToleranceBytes(undefined), DEFAULT_LIVE_TOLERANCE_BYTES)
  assert.equal(parseToleranceBytes(''), DEFAULT_LIVE_TOLERANCE_BYTES)
  assert.equal(parseToleranceBytes('0'), 0n)
  assert.equal(parseToleranceBytes('1048576'), 1_048_576n)
  assert.throws(() => parseToleranceBytes('-1'))
  assert.throws(() => parseToleranceBytes('01'))
  assert.throws(() => parseToleranceBytes('10 MiB'))
})
