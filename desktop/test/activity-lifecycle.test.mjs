import assert from 'node:assert/strict'
import test from 'node:test'
import {createScanLifecycle} from '../src/activity-lifecycle.mjs'

test('1. completion arriving before start response is accepted once and late start ignored', () => {
  const lc = createScanLifecycle('req')
  lc.setListenersReady(true)
  const reqId = lc.beginRequest()
  assert.equal(reqId, 'req-1')
  assert.equal(lc.acceptProgress(reqId), true)
  assert.equal(lc.acceptTerminal(reqId), true)
  // Duplicate terminal dropped.
  assert.equal(lc.acceptTerminal(reqId), false)
  // Late invoke resolution ignored cleanly.
  assert.deepEqual(lc.handleStartResolved(reqId, {job_id: 42, cancelled: false}), {
    accepted: false,
    cancelled: false,
  })
  assert.equal(lc.getActiveRequestId(), null)
})

test('2. failure arriving before start response terminates cleanly and late start ignored', () => {
  const lc = createScanLifecycle('req')
  lc.setListenersReady(true)
  const reqId = lc.beginRequest()
  assert.equal(lc.acceptTerminal(reqId), true)
  assert.equal(lc.handleStartRejected(reqId), false)
  assert.deepEqual(lc.handleStartResolved(reqId, {job_id: 7, cancelled: false}), {
    accepted: false,
    cancelled: false,
  })
})

test('3-5. cancel while start pending drops late start response and late events', () => {
  const lc = createScanLifecycle('req')
  lc.setListenersReady(true)
  const reqId = lc.beginRequest()
  assert.equal(lc.cancelActive(), reqId)
  assert.equal(lc.acceptProgress(reqId), false)
  assert.equal(lc.acceptTerminal(reqId), false)
  assert.deepEqual(lc.handleStartResolved(reqId, {job_id: 9, cancelled: false}), {
    accepted: false,
    cancelled: false,
  })
})

test('6-7. rapid repeated scans ignore stale events from older request IDs', () => {
  const lc = createScanLifecycle('req')
  lc.setListenersReady(true)
  const r1 = lc.beginRequest()
  const r2 = lc.beginRequest()
  assert.notEqual(r1, r2)
  assert.equal(lc.acceptProgress(r1), false)
  assert.equal(lc.acceptTerminal(r1), false)
  assert.deepEqual(lc.handleStartResolved(r1, {job_id: 1, cancelled: false}), {
    accepted: false,
    cancelled: false,
  })
  assert.equal(lc.acceptProgress(r2), true)
  assert.deepEqual(lc.handleStartResolved(r2, {job_id: 2, cancelled: false}), {
    accepted: true,
    cancelled: false,
  })
  assert.equal(lc.getActiveJobId(), 2)
  assert.equal(lc.acceptTerminal(r2), true)
})

test('8-10. unmount disposes cleanly and blocks requests before listeners are ready', () => {
  const lc = createScanLifecycle('req')
  assert.equal(lc.beginRequest(), null)
  lc.setListenersReady(true)
  const r1 = lc.beginRequest()
  assert.equal(lc.dispose(), r1)
  assert.equal(lc.acceptTerminal(r1), false)
  assert.equal(lc.beginRequest(), null)
})
