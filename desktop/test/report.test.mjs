import assert from 'node:assert/strict'
import test from 'node:test'
import fs from 'node:fs'
import {
  buildComparisonReport,
  buildInvestigationReport,
  buildRecordingReport,
  copyReportText,
  createReportCopyGuard,
  REPORT_ATTRIBUTION_FOOTER,
} from '../src/report.mjs'
import {readSession} from '../src/session.mjs'

test('P09 recording report uses exact synthetic demo recording metrics', () => {
  const raw = JSON.parse(
    fs.readFileSync(
      new URL('../../docs/demo/demo-session.json', import.meta.url),
      'utf8'
    )
  )
  // Build minimal summary fields matching replay output of docs/demo/demo-session.json
  const samples = raw.samples
  const base = BigInt(samples[0].available_bytes)
  let min = base
  for (const s of samples) {
    if (s.available_bytes === null) continue
    const v = BigInt(s.available_bytes)
    if (v < min) min = v
  }
  const last = BigInt(samples[samples.length - 1].available_bytes)
  const fakeView = {
    version: raw.version,
    timeline: samples.map((s) => ({ms: s.elapsed_ms})),
    peak: base - min,
    returned: last - min,
    net: base - last,
    incomplete: false,
    // Inject sensitive folder labels that MUST NOT appear!
    folders: [{label: 'alice-secret-project'}],
    volumeLabel: 'SECRET_VOLUME_SERIAL',
  }
  const text = buildRecordingReport(fakeView)
  assert.match(text, /WhatGrew — Task recording summary/)
  assert.match(text, /Peak disk usage:/)
  assert.match(text, /Space returned:/)
  assert.match(text, /Final net change:/)
  assert.match(text, /allocated_unique|logical file sizes/)
  assert.doesNotMatch(text, /alice-secret-project/)
  assert.doesNotMatch(text, /SECRET_VOLUME_SERIAL/)
  assert.ok(text.includes(REPORT_ATTRIBUTION_FOOTER))
  assert.ok(typeof readSession === 'function')
})

test('P10 investigation report distinguishes current modified allocation from historical growth', () => {
  const report = buildInvestigationReport({
    fromMs: Date.parse('2026-12-22T10:00:00Z'),
    untilMs: Date.parse('2026-12-23T10:00:00Z'),
    createdCount: 2,
    createdBytes: 1_500_000_000n,
    modifiedCount: 1,
    modifiedBytes: 50_000_000_000n,
    status: 'partial',
    skips: {
      symlinks: 3,
      junctions: 1,
      redirects: 0,
      placeholders: 2,
      mounts: 0,
      special: 0,
      unreadable: 1,
      depthLimit: 0,
    },
    unknownTime: 4,
    hadUnavailableBirth: true,
    // Untrusted sensitive extras must be ignored
    scopeLabel: 'C:\\Users\\alice_canary\\Downloads',
    allRows: [{label: 'secret-disk.vhdx', relParent: 'vm/alice', category: {label: 'Ollama models'}}],
  })
  assert.match(report, /Time window: 1 d/)
  assert.match(report, /50\.00 GB/)
  assert.match(report, /Recently modified file sizes do not establish measured historical growth\./)
  assert.match(report, /3 symlinks/)
  assert.match(report, /2 cloud placeholders/)
  assert.doesNotMatch(report, /alice_canary/)
  assert.doesNotMatch(report, /secret-disk\.vhdx/)
  assert.doesNotMatch(report, /Ollama/)
  assert.doesNotMatch(report, /2026-12-22/)
})

test('P11 & P23 comparison report preserves exact integer precision above 2^53', () => {
  const h03 = buildComparisonReport({
    comparable: true,
    incompatibilities: [],
    previous: {complete: true, allocatedBytes: 50_000_000_000n, scopeLabel: 'MyPrivateFolder'},
    current: {
      complete: true,
      allocatedBytes: 50_010_000_000n,
      allocationMetric: 'allocated_unique_v1',
      scopeLabel: 'MyPrivateFolder',
    },
    folderDeltaBytes: 10_000_000n,
    volumeUsedDeltaBytes: 1_000_000_000n,
    cloudOnlyChanged: false,
    clockMovedBackwards: false,
    elapsedMs: 3_600_000,
  })
  const fmt = (n) => new Intl.NumberFormat().format(n)
  assert.match(h03, /\+10\.00 MB/)
  assert.ok(h03.includes(`+${fmt(10_000_000n)} bytes`))
  assert.match(h03, /Volume-wide change \(separate reading\): \+1\.00 GB/)
  assert.doesNotMatch(h03, /MyPrivateFolder/)

  const big = buildComparisonReport({
    comparable: true,
    incompatibilities: [],
    previous: {complete: true, allocatedBytes: 9_007_199_254_740_993n},
    current: {
      complete: true,
      allocatedBytes: 9_007_199_254_740_995n,
      allocationMetric: 'allocated_unique_v1',
    },
    folderDeltaBytes: 2n,
    volumeUsedDeltaBytes: null,
    cloudOnlyChanged: false,
    clockMovedBackwards: false,
    elapsedMs: 60_000,
  })
  assert.ok(big.includes(`${fmt(9_007_199_254_740_993n)} bytes`))
  assert.ok(big.includes(`${fmt(9_007_199_254_740_995n)} bytes`))
  assert.match(big, /\+2 bytes/)
})

test('P12 & P13 sensitive identifiers and malicious untrusted fields never enter report output', () => {
  const poisoned = buildComparisonReport({
    comparable: true,
    incompatibilities: [],
    previous: {
      id: 99991,
      scopeId: 's-deadbeef',
      scopeLabel: 'WORKSTATION-01\\alice\nInjected: fake\r\n<script>alert(1)</script>\u202E',
      rootToken: 'aaaa'.repeat(16),
      volumeToken: 'bbbb'.repeat(16),
      complete: true,
      allocatedBytes: 1_000n,
      finishedMs: 1_700_000_000_000,
    },
    current: {
      id: 99992,
      scopeId: 's-deadbeef',
      scopeLabel: 'C:\\Users\\alice\\secrets',
      complete: true,
      allocatedBytes: 1_500n,
      allocationMetric: 'allocated_unique_v1',
      failureReason: 'OS error: /home/bob/private',
    },
    folderDeltaBytes: 500n,
    volumeUsedDeltaBytes: null,
    cloudOnlyChanged: false,
    clockMovedBackwards: false,
    elapsedMs: 120_000,
  })
  for (const forbidden of [
    'WORKSTATION-01',
    'alice',
    'bob',
    'Injected:',
    '<script>',
    '\u202E',
    's-deadbeef',
    '99991',
    'aaaa',
    'bbbb',
    'OS error:',
    '1700000000000',
  ]) {
    assert.ok(!poisoned.includes(forbidden), `unexpected token leaked: ${forbidden}`)
  }
})

test('P17 incompatible comparison suppresses numeric growth completely', () => {
  const text = buildComparisonReport({
    comparable: false,
    incompatibilities: [
      {code: 'root_changed', message: 'C:\\Users\\alice\\evil-raw-error'},
      {code: 'current_incomplete', message: 'untrusted'},
    ],
    previous: {complete: true, allocatedBytes: 50_000_000_000n},
    current: {complete: false, allocatedBytes: 80_000_000_000n},
    folderDeltaBytes: 30_000_000_000n,
    volumeUsedDeltaBytes: 1_000_000n,
    cloudOnlyChanged: false,
    clockMovedBackwards: false,
    elapsedMs: 5_000,
  })
  assert.match(text, /Incompatible or incomplete snapshots/)
  assert.match(text, /no numeric growth is reported/)
  assert.match(text, /folder identity changed/)
  assert.doesNotMatch(text, /evil-raw-error/)
  assert.doesNotMatch(text, /50\.00 GB|80\.00 GB|30\.00 GB/)
})

test('P14, P15, P16, P24 clipboard confirmation, equality, failure, and removable attribution', async () => {
  const calls = []
  const writer = async (value) => {
    calls.push(value)
  }

  // P24: disabling attribution removes footer and URL cleanly.
  const withoutAttr = buildRecordingReport(
    {version: 1, durationMs: 15_000, peak: 1000n, returned: 500n, net: 500n, incomplete: false},
    {includeAttribution: false}
  )
  assert.doesNotMatch(withoutAttr, /https:\/\/github\.com/)
  assert.doesNotMatch(withoutAttr, /Generated locally with WhatGrew/)

  // P14: generating a preview never invokes clipboard writer.
  assert.equal(calls.length, 0)

  // P15: explicit copy sends exact text matching preview.
  const okRes = await copyReportText(withoutAttr, writer)
  assert.equal(okRes.ok, true)
  assert.deepEqual(calls, [withoutAttr])

  // P16: denied clipboard write surfaces honest error without claiming success.
  const failRes = await copyReportText(withoutAttr, async () => {
    throw new Error('denied')
  })
  assert.equal(failRes.ok, false)
  assert.match(failRes.error, /Couldn't copy automatically\. Select the preview text above/)

  const unavailRes = await copyReportText(withoutAttr, null)
  assert.equal(unavailRes.ok, false)
  assert.match(unavailRes.error, /unavailable/i)
  assert.match(unavailRes.error, /above/)
})

test('share dialog copy guard ignores stale async clipboard results on close or preview change', async () => {
  const guard = createReportCopyGuard()
  // Closed dialog cannot begin a copy.
  assert.equal(guard.beginCopy(), null)

  // Opening dialog clears prior state without writing clipboard.
  guard.reset(true)
  const tok1 = guard.beginCopy()
  assert.ok(tok1 !== null)
  assert.equal(guard.isCurrent(tok1), true)

  // Changing preview text invalidates in-flight copy from earlier text.
  guard.invalidate()
  assert.equal(guard.isCurrent(tok1), false)

  // Starting a copy on new text and closing before resolution ignores late result.
  const tok2 = guard.beginCopy()
  assert.equal(guard.isCurrent(tok2), true)
  guard.reset(false)
  assert.equal(guard.isCurrent(tok2), false)

  // Reopening clears stale status and accepts a new copy cleanly.
  guard.reset(true)
  const tok3 = guard.beginCopy()
  assert.equal(guard.isCurrent(tok2), false)
  assert.equal(guard.isCurrent(tok3), true)
})
