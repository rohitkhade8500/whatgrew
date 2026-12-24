// Independent product contract. No app imports, drive enumeration, clock or network.
// Node 20+. Emit inputs only, then compare an engineer's actual JSON report.
import assert from 'node:assert/strict'
import { readFileSync, writeFileSync } from 'node:fs'

const from = 1700000000000
const until = from + 3600000
const current = from + 1000
const old = from - 1
const file = (id, allocated, birth = null, modified = current, extra = {}) => ({
  id, kind: 'regular', allocated: String(allocated), birth, modified, ...extra
})
const result = (created, modified, rows, status = 'complete', unknownTime = 0) => ({
  status, created: String(created), modified: String(modified), rows, unknownTime
})
const created = id => [id, 'created']
const modified = id => [id, 'modified']
const cases = []
function add(name, entries, expected, options = {}) {
  cases.push({input: {name, from, until, limit: 20, entries, ...options}, expected})
}

add('empty', [], result(0, 0, []))
add('virtual-disk', [file('vm', '50000000000', old)],
    result(0, '50000000000', [modified('vm')]))
add('one-bucket', [file('both', 8192, current), file('preserved-mtime', 4096, current, old)],
    result(12288, 0, [created('both'), created('preserved-mtime')]))
add('half-open', [
  file('birth-start', 4096, from, old), file('birth-end', 8192, until, old),
  file('mtime-start', 16384, null, from), file('mtime-end', 32768, old, until),
  file('future', 65536, until + 1, until + 1), file('old', 128, old, old)
], result(4096, 16384, [modified('mtime-start'), created('birth-start')]))
add('no-birthtime', [
  file('unix', 4096, null, current), file('ctime-only', 8192, null, old, {ctime: current}),
  file('neither', 512, null, null), file('birth-only', 1024, current, null)
], result(1024, 4096, [modified('unix'), created('birth-only')], 'partial', 1))
add('sparse', [file('sparse', 0, current, current, {logical: '9000000000'}),
  file('tiny', 4096, null, current, {logical: '1'})],
  result(0, 4096, [modified('tiny'), created('sparse')]))
const links = ['b', 'a'].map(id => file(id, 8192, current, current, {links: 2, identity: 'v1:i7'}))
// Test adapter normalizes all aliases of a hard link to its synthetic identity.
for (const [i, pair] of [links, [...links].reverse()].entries()) {
  add('links-' + i, [...pair, file('independent', 4096)],
      result(8192, 4096, [created('v1:i7'), modified('independent')]))
}
add('excluded', ['symlink','junction','placeholder','mount','special'].map(
  kind => file(kind, 8192, current, current, {kind})), result(0, 0, []))
add('read-error', [file('ok', 512), {id:'denied', kind:'unreadable'}],
    result(0, 512, [modified('ok')], 'partial'))
add('time-budget', [file('ok', 512)], result(0,512,[modified('ok')],'partial'), {stop:'budget'})
add('cancel', [file('ok', 512)], {status:'cancelled'}, {stop:'cancel'})
add('wide-integer', [file('large', '9007199254740993'), file('small', 2)],
    result(0,'9007199254740995',[modified('large'), modified('small')]))
add('overflow', [file('max', '18446744073709551615'), file('one', 1)],
    {status:'unavailable'})
add('inconsistent-links', [links[0], {...links[1], allocated:'4096'}], {status:'unavailable'})
add('top-k', [file('b', 10), file('c', 10), file('a', 10), file('large', 25, current)],
    result(25,30,[created('large'),modified('a')]), {limit:2})

function verify(report) {
  assert.deepStrictEqual(Object.keys(report).sort(), cases.map(c => c.input.name).sort(), 'Case list differs')
  for (const {input, expected} of cases) {
    try { assert.deepStrictEqual(report[input.name], expected) }
    catch (err) { throw new Error(input.name + '\n' + err.message) }
  }
}
const [mode, path] = process.argv.slice(2)
if (mode === 'inputs' && path) {
  writeFileSync(path, JSON.stringify(cases.map(c => c.input), null, 2) + '\n', {flag:'wx'})
  console.log('Wrote ' + cases.length + ' synthetic input cases')
} else if (mode === 'check' && path) {
  verify(JSON.parse(readFileSync(path, 'utf8').replace(/^\uFEFF/, '')))
  console.log('PASS ' + cases.length + ' activity results')
} else if (mode === 'selftest') {
  const good = Object.fromEntries(cases.map(c => [c.input.name, c.expected]))
  verify(good)
  const mutations = [
    r => delete r.empty,
    r => r.empty.path = '/personal',
    r => r['virtual-disk'].growth = '50000000000',
    r => r['one-bucket'].modified = '8192',
    r => r['links-1'].created = '16384',
    r => r['wide-integer'].modified = '9007199254740996',
    r => r['read-error'].status = 'complete',
    r => r['top-k'].rows.reverse(),
    r => r.cancel = r.empty,
    r => r.overflow = r.empty
  ]
  for (const mutate of mutations) {
    const report = structuredClone(good)
    mutate(report)
    assert.throws(() => verify(report))
  }
  console.log('Oracle only: ' + cases.length + ' cases, ' + mutations.length + ' deliberate failures detected. App not tested.')
} else {
  throw new Error('Usage: node m23-acceptance.mjs selftest | inputs NEW.json | check ACTUAL.json')
}
