import assert from 'node:assert/strict'
import {execFileSync} from 'node:child_process'
import {existsSync, readFileSync} from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import {fileURLToPath} from 'node:url'
import {
  normalizeActivityResult,
  parseU64String,
  summarizeSkipReasons,
} from '../src/activity.mjs'
import {readSession} from '../src/session.mjs'
import {formatReturned, formatUsageGb} from '../src/format.mjs'

test('parseU64String preserves precision beyond MAX_SAFE_INTEGER and rejects bad values', () => {
  assert.equal(parseU64String('9007199254740993'), 9007199254740993n)
  assert.equal(parseU64String('18446744073709551615'), 18446744073709551615n)
  assert.equal(parseU64String('0'), 0n)
  for (const bad of ['', '01', '-1', '1.5', ' 10', '18446744073709551616']) {
    assert.throws(() => parseU64String(bad))
  }
})

test('normalizeActivityResult preserves wide bytes and separates skip reasons', () => {
  const view = normalizeActivityResult({
    scan_id: 7,
    status: 'partial',
    from_ms: 1000,
    until_ms: 2000,
    scope_label: 'Downloads',
    scope_description: 'Local fixed folder',
    created_bytes: '9007199254740993',
    modified_bytes: '4096',
    created_count: 1,
    modified_count: 1,
    unknown_time: 1,
    entries_examined: 10,
    skips: {
      symlinks: 2,
      junctions: 1,
      redirects: 0,
      placeholders: 3,
      mounts: 0,
      special: 0,
      unreadable: 1,
      depth_limit: 0,
    },
    limit: 50,
    all_rows: [
      {
        id: 'large.bin',
        label: 'large.bin',
        rel_parent: 'sub',
        bucket: 'created',
        relevant_ms: 1500,
        allocated_bytes: '9007199254740993',
        category: {id: 'other', label: 'Other files', hint: 'Unclassified local file.'},
        reveal_token: 'act-7-1',
      },
    ],
    created_rows: [],
    modified_rows: [],
    budget_hit: false,
    had_unavailable_birth: false,
    can_reveal: true,
  })
  assert.equal(view.createdBytes, 9007199254740993n)
  assert.equal(view.modifiedBytes, 4096n)
  assert.equal(view.totalSkips, 7)
  assert.deepEqual(summarizeSkipReasons(view.skips), [
    {label: 'Symlinks', count: 2},
    {label: 'Junctions', count: 1},
    {label: 'Cloud-only placeholders', count: 3},
    {label: 'Unreadable items', count: 1},
  ])
})

test('tracked sample demo-session.json matches M23 acceptance values exactly', (t) => {
  const here = path.dirname(fileURLToPath(import.meta.url))
  const demoPath = path.resolve(here, '../../docs/demo/demo-session.json')
  const raw = JSON.parse(readFileSync(demoPath, 'utf8'))
  assert.equal(raw.version, 2)
  assert.equal(raw.samples.length, 158)

  const defaultBin = path.resolve(
    here,
    process.platform === 'win32'
      ? '../../core/target/debug/whatgrew.exe'
      : '../../core/target/debug/whatgrew'
  )
  const bin = process.env.WHATGREW_BIN || (existsSync(defaultBin) ? defaultBin : null)
  if (!bin) {
    t.skip('Build core/bin/whatgrew or set WHATGREW_BIN to verify full replay summary output')
    return
  }
  const replayed = execFileSync(bin, ['replay', demoPath], {encoding: 'utf8'})
  const view = readSession(JSON.parse(replayed))
  assert.equal(view.timeline.length, 158)
  assert.equal(view.peak, 2_427_092_992n)
  assert.equal(view.returned, 1_970_331_648n)
  assert.equal(view.net, 456_761_344n)
  assert.equal(formatUsageGb(view.peak), '2.43 GB')
  assert.equal(formatReturned(view.returned), '1.97 GB')
  assert.equal(formatUsageGb(view.net), '0.46 GB')
})
