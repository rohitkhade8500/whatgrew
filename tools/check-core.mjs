import {spawnSync} from 'node:child_process'
import {readFileSync, statfsSync} from 'node:fs'
import {join} from 'node:path'
import {fileURLToPath} from 'node:url'
import assert from 'node:assert/strict'
import {readSession} from '../desktop/src/session.mjs'
import {
  availableBytesFromStatfs,
  checkLiveSession,
  parseToleranceBytes,
} from './live-checks.mjs'

const root = fileURLToPath(new URL('../', import.meta.url))
const args = process.argv.slice(2)

if (
  args.length &&
  (args.length !== 2 || args[0] !== '--live' || !/^[a-z]:$/i.test(args[1]) || process.platform !== 'win32')
) {
  console.error('Usage: node tools/check-core.mjs [--live C:] (live mode requires Windows)')
  process.exit(1)
}

function buildCore() {
  const build = spawnSync(
    'cargo',
    ['build', '--manifest-path', 'core/Cargo.toml', '--bin', 'whatgrew'],
    {cwd: root, stdio: 'ignore', timeout: 180000, windowsHide: true}
  )
  if (build.error || build.status !== 0) {
    console.error('Rust build failed. Run cargo build to see details.')
    process.exit(1)
  }
}

function binaryPath() {
  if (process.env.WHATGREW_BIN) {
    return process.env.WHATGREW_BIN
  }
  const exe = process.platform === 'win32' ? 'whatgrew.exe' : 'whatgrew'
  return join(root, 'core', 'target', 'debug', exe)
}

function runBinary(bin, action) {
  const result = spawnSync(bin, action, {
    cwd: root,
    encoding: 'utf8',
    timeout: 180000,
    maxBuffer: 4194304,
    windowsHide: true,
  })
  if (result.error) {
    console.error('Recorder failed to start.')
    process.exit(1)
  }
  if (result.status !== 0) {
    const stderr = (result.stderr || '').trim().slice(0, 500)
    console.error(stderr || 'Recorder failed.')
    process.exit(1)
  }
  try {
    return JSON.parse(result.stdout)
  } catch {
    console.error('Recorder output was not valid JSON.')
    process.exit(1)
  }
}

function load(file) {
  return JSON.parse(readFileSync(new URL('../contracts/' + file, import.meta.url), 'utf8'))
}

buildCore()
const bin = binaryPath()

const replay = runBinary(bin, ['replay', 'contracts/export.input.json'])
assert.deepEqual(replay, {...load('export.input.json'), summary: load('export.summary.json')})
const sample = readSession(replay)
console.log('Rust replay passed the desktop check.', sample.timeline.length, 'observations.')

if (args.length) {
  try {
    const toleranceBytes = parseToleranceBytes(process.env.WHATGREW_LIVE_TOLERANCE_BYTES)
    const driveRoot = args[1].toUpperCase() + '\\'
    const beforeBytes = availableBytesFromStatfs(statfsSync(driveRoot, {bigint: true}))
    const rawLive = runBinary(bin, ['record', '--drive', args[1], '--seconds', '15'])
    const afterBytes = availableBytesFromStatfs(statfsSync(driveRoot, {bigint: true}))
    const {sampleCount, durationMs} = checkLiveSession(rawLive, {
      beforeBytes,
      afterBytes,
      toleranceBytes,
    })
    console.log('Live run passed.', sampleCount, 'readings in', durationMs, 'ms.')
  } catch (err) {
    const message = err instanceof Error ? err.message : 'Live run failed.'
    console.error('Live run failed:', message)
    process.exit(1)
  }
}
