import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import {
  buildAccessibleSessionSummary,
  findNearestIndexByMs,
  parseDemoSeries,
  summarizeAtIndex,
} from '../src/demo.ts'
import { formatElapsedMs, formatSignedUsageGb, formatUsageGb } from '../src/format.ts'
import { RELEASE_CONFIG, resolvePublicDownloadUrl } from '../src/release.ts'

const websiteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const seriesPath = path.join(websiteRoot, 'src', 'generated', 'demo-series.json')
const rawSeries = JSON.parse(fs.readFileSync(seriesPath, 'utf8'))

test('sanitized demo series matches verified 2:36 build recording figures exactly', () => {
  const session = parseDemoSeries(rawSeries)
  assert.equal(session.sampleCount, 158)
  assert.equal(session.points.length, 158)
  assert.equal(formatElapsedMs(session.durationMs), '2:36')
  assert.equal(formatUsageGb(session.peakBytes), '2.43 GB')
  assert.equal(formatElapsedMs(session.peakAtMs), '1:59')
  assert.equal(formatUsageGb(session.returnedBytes!), '1.97 GB')
  assert.equal(formatUsageGb(session.netBytes!), '0.46 GB')
  assert.equal(session.incomplete, false)
  assert.equal(session.points[0].ms, 0)
  assert.equal(session.points[0].deltaBytes, 0n)

  const peakState = summarizeAtIndex(session, session.peakIndex)
  assert.equal(peakState.elapsedText, '1:59')
  assert.equal(peakState.valueText, '+2.43 GB')
  assert.equal(peakState.isAtPeak, true)

  const endState = summarizeAtIndex(session, session.points.length - 1)
  assert.equal(endState.elapsedText, '2:36')
  assert.equal(endState.valueText, '+0.46 GB')
  assert.equal(endState.isAtFinish, true)

  const summary = buildAccessibleSessionSummary(session)
  assert.match(summary, /158 readings/)
  assert.match(summary, /2 minutes 36 seconds/)
  assert.match(summary, /2\.43 GB/)
  assert.match(summary, /1 minute 59 seconds/)
  assert.match(summary, /1\.97 GB/)
  assert.match(summary, /0\.46 GB/)
})

test('seeking clamps bounds and uses earlier reading on tie', () => {
  const session = parseDemoSeries(rawSeries)
  assert.equal(findNearestIndexByMs(session, -500), 0)
  assert.equal(findNearestIndexByMs(session, session.durationMs + 5_000), 157)
  assert.equal(findNearestIndexByMs(session, session.peakAtMs), session.peakIndex)

  const midpoint = Math.floor((session.points[0].ms + session.points[1].ms) / 2)
  if ((session.points[0].ms + session.points[1].ms) % 2 === 0) {
    assert.equal(findNearestIndexByMs(session, midpoint), 0)
  }

  assert.equal(summarizeAtIndex(session, -10).index, 0)
  assert.equal(summarizeAtIndex(session, 9999).index, 157)
  assert.equal(formatSignedUsageGb(0n), '0.00 GB')
  assert.equal(formatSignedUsageGb(-456_761_344n), '-0.46 GB')
})

test('release config disables public downloads and rejects unverified URLs', () => {
  assert.equal(RELEASE_CONFIG.downloadsEnabled, false)
  assert.equal(RELEASE_CONFIG.publicVersion, null)
  for (const platform of RELEASE_CONFIG.platforms) {
    assert.equal(resolvePublicDownloadUrl(RELEASE_CONFIG, platform), null)
  }

  const fakeEnabled = { ...RELEASE_CONFIG, downloadsEnabled: true, publicVersion: '0.1.0' }
  const digest = 'a'.repeat(64)

  // Local path rejected
  assert.equal(
    resolvePublicDownloadUrl(fakeEnabled, {
      ...RELEASE_CONFIG.platforms[0],
      downloadUrl: 'file:///C:/tmp/WhatGrew_0.1.0_x64-setup.exe',
      sha256: digest,
    }),
    null,
  )

  // Private GitHub Actions artifact URL rejected
  assert.equal(
    resolvePublicDownloadUrl(fakeEnabled, {
      ...RELEASE_CONFIG.platforms[0],
      downloadUrl: 'https://github.com/rohitkhade8500/whatgrew/actions/artifacts/123',
      sha256: digest,
    }),
    null,
  )

  // Non-HTTPS URL rejected
  assert.equal(
    resolvePublicDownloadUrl(fakeEnabled, {
      ...RELEASE_CONFIG.platforms[0],
      downloadUrl: 'http://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/app.exe',
      sha256: digest,
    }),
    null,
  )

  // Missing checksum rejected
  assert.equal(
    resolvePublicDownloadUrl(fakeEnabled, {
      ...RELEASE_CONFIG.platforms[0],
      downloadUrl: 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe',
      sha256: null,
    }),
    null,
  )

  // Codex M11 regression: version tag and filename mismatch must be rejected
  assert.equal(
    resolvePublicDownloadUrl(
      { ...RELEASE_CONFIG, downloadsEnabled: true, publicVersion: '1.0.0' },
      {
        ...RELEASE_CONFIG.platforms[0],
        downloadUrl: 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.0.1/wrong.zip',
        sha256: digest,
      },
    ),
    null,
    'mismatched version tag and wrong.zip must be rejected',
  )

  const casesRejected: Array<[string, string, string | null, number]> = [
    ['wrong version tag for valid filename', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.0.9/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['filename version mismatch', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.2.0_x64-setup.exe', digest, 0],
    ['wrong platform format on windows', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_amd64.deb', digest, 0],
    ['wrong arch on windows', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_arm64-setup.exe', digest, 0],
    ['wrong format on linux', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 1],
    ['wrong format on macos', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_amd64.AppImage', digest, 2],
    ['wrong repository', 'https://github.com/someone-else/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['wrong host suffix', 'https://github.com.evil.example/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['userinfo in URL', 'https://user:pass@github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['explicit port in URL', 'https://github.com:443/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['extra path segment', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/extra/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['dot-dot traversal', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/../v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['encoded slash %2F', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/foo%2FWhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['encoded slash %2f', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/..%2fWhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['encoded backslash %5C', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/..%5CWhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['raw backslash', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0\\WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['query string', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe?raw=1', digest, 0],
    ['empty query marker', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe?', digest, 0],
    ['fragment', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe#sig', digest, 0],
    ['empty fragment marker', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe#', digest, 0],
    ['leading/trailing whitespace', ' https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', digest, 0],
    ['uppercase SHA-256', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', 'A'.repeat(64), 0],
    ['short SHA-256', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', 'a'.repeat(63), 0],
    ['long SHA-256', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', 'a'.repeat(65), 0],
    ['non-hex SHA-256', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe', 'g'.repeat(64), 0],
  ]

  for (const [label, url, sha256, idx] of casesRejected) {
    assert.equal(
      resolvePublicDownloadUrl(fakeEnabled, {
        ...RELEASE_CONFIG.platforms[idx],
        downloadUrl: url,
        sha256,
      }),
      null,
      `expected rejection for: ${label}`,
    )
  }

  // Malformed publicVersion values rejected
  for (const badVersion of ['v0.1.0', '0.1.0/../0.2.0', '0.1.0?x=1', '0.1.0 ', '']) {
    assert.equal(
      resolvePublicDownloadUrl(
        { ...RELEASE_CONFIG, downloadsEnabled: true, publicVersion: badVersion },
        {
          ...RELEASE_CONFIG.platforms[0],
          downloadUrl: `https://github.com/rohitkhade8500/whatgrew/releases/download/v${badVersion}/WhatGrew_${badVersion}_x64-setup.exe`,
          sha256: digest,
        },
      ),
      null,
      `expected rejection for bad publicVersion: ${JSON.stringify(badVersion)}`,
    )
  }

  // Verified HTTPS GitHub Release assets for each supported platform/arch/format pass
  const validFixtures: Array<[number, string, string]> = [
    [0, '1.0.0', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.0.0/WhatGrew_1.0.0_x64-setup.exe'],
    [1, '1.0.0', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.0.0/WhatGrew_1.0.0_amd64.deb'],
    [1, '1.0.0', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.0.0/WhatGrew_1.0.0_amd64.AppImage'],
    [2, '1.0.0', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.0.0/WhatGrew_1.0.0_aarch64.dmg'],
    [2, '1.0.0', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.0.0/WhatGrew_1.0.0_x64.dmg'],
    [0, '1.2.3-rc.1', 'https://github.com/rohitkhade8500/whatgrew/releases/download/v1.2.3-rc.1/WhatGrew_1.2.3-rc.1_x64-setup.exe'],
  ]
  for (const [idx, version, okUrl] of validFixtures) {
    assert.equal(
      resolvePublicDownloadUrl(
        { ...RELEASE_CONFIG, downloadsEnabled: true, publicVersion: version },
        {
          ...RELEASE_CONFIG.platforms[idx],
          downloadUrl: okUrl,
          sha256: '0123456789abcdef'.repeat(4),
        },
      ),
      okUrl,
      `expected acceptance for valid asset: ${okUrl}`,
    )
  }

  // Tampered repositoryUrl config rejected
  assert.equal(
    resolvePublicDownloadUrl(
      {
        ...fakeEnabled,
        repositoryUrl: 'https://github.com/other/repo',
      },
      {
        ...RELEASE_CONFIG.platforms[0],
        downloadUrl: 'https://github.com/rohitkhade8500/whatgrew/releases/download/v0.1.0/WhatGrew_0.1.0_x64-setup.exe',
        sha256: digest,
      },
    ),
    null,
  )
})
