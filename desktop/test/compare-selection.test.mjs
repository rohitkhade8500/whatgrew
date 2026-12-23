import assert from 'node:assert/strict'
import test from 'node:test'
import {createSelectionGuard} from '../src/compare-selection.mjs'

function createDeferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return {promise, resolve, reject}
}

function createHarness() {
  const guard = createSelectionGuard()
  const state = {
    scopeId: null,
    previousId: null,
    snapshots: [],
    comparison: null,
    history: null,
    loading: false,
    error: null,
  }
  const load = async (scopeId, previousId, pending) => {
    const token = guard.begin()
    if (token === null) return
    state.scopeId = scopeId
    state.previousId = previousId
    state.loading = true
    state.error = null
    try {
      const data = await pending.promise
      if (!guard.isCurrent(token)) return
      state.snapshots = data.snapshots
      state.comparison = data.comparison
      state.history = data.history
      state.loading = false
    } catch (err) {
      if (!guard.isCurrent(token)) return
      state.error = err.message
      state.loading = false
    }
  }
  const clearAll = () => {
    guard.invalidate()
    state.scopeId = null
    state.previousId = null
    state.snapshots = []
    state.comparison = null
    state.history = null
    state.loading = false
    state.error = null
  }
  return {guard, state, load, clearAll}
}

test('A21 1. folder A response arriving after folder B is discarded', async () => {
  const h = createHarness()
  const reqA = createDeferred()
  const reqB = createDeferred()
  const pA = h.load('scope-A', 1, reqA)
  const pB = h.load('scope-B', 2, reqB)

  reqB.resolve({snapshots: ['b1', 'b2'], comparison: 'cmp-B', history: 'hist-B'})
  await pB
  reqA.resolve({snapshots: ['a1', 'a2'], comparison: 'cmp-A', history: 'hist-A'})
  await pA

  assert.equal(h.state.scopeId, 'scope-B')
  assert.deepEqual(h.state.snapshots, ['b1', 'b2'])
  assert.equal(h.state.comparison, 'cmp-B')
  assert.equal(h.state.history, 'hist-B')
  assert.equal(h.state.loading, false)
})

test('2. older baseline response arriving after newer selection is ignored', async () => {
  const h = createHarness()
  const oldReq = createDeferred()
  const newReq = createDeferred()
  const p1 = h.load('scope-A', 10, oldReq)
  const p2 = h.load('scope-A', 20, newReq)

  newReq.resolve({snapshots: ['s1', 's20'], comparison: 'cmp-20', history: 'hist-A'})
  await p2
  oldReq.resolve({snapshots: ['s1', 's10'], comparison: 'cmp-10', history: 'hist-A'})
  await p1

  assert.equal(h.state.previousId, 20)
  assert.equal(h.state.comparison, 'cmp-20')
})

test('3. late failure after successful selection never overwrites error or loading', async () => {
  const h = createHarness()
  const reqFail = createDeferred()
  const reqOk = createDeferred()
  const p1 = h.load('scope-A', 1, reqFail)
  const p2 = h.load('scope-B', 2, reqOk)

  reqOk.resolve({snapshots: ['b'], comparison: 'cmp-B', history: 'hist-B'})
  await p2
  reqFail.reject(new Error('late error'))
  await p1

  assert.equal(h.state.error, null)
  assert.equal(h.state.comparison, 'cmp-B')
})

test('4 & 7. deleting history during outstanding request prevents resurrection', async () => {
  const h = createHarness()
  const inflight = createDeferred()
  const p = h.load('scope-A', 1, inflight)

  h.clearAll()
  inflight.resolve({snapshots: ['ghost'], comparison: 'ghost-cmp', history: 'ghost-hist'})
  await p

  assert.equal(h.state.scopeId, null)
  assert.deepEqual(h.state.snapshots, [])
  assert.equal(h.state.comparison, null)
  assert.equal(h.state.history, null)
  assert.equal(h.state.loading, false)
})

test('5. rapid repeated selection commits only the final selection', async () => {
  const h = createHarness()
  const reqs = Array.from({length: 5}, () => createDeferred())
  const promises = reqs.map((r, i) => h.load(`scope-${i}`, i, r))

  // Resolve out of order: 2, 0, 4, 3, 1
  for (const idx of [2, 0, 4, 3, 1]) {
    reqs[idx].resolve({
      snapshots: [`s-${idx}`],
      comparison: `cmp-${idx}`,
      history: `hist-${idx}`,
    })
  }
  await Promise.all(promises)

  assert.equal(h.state.scopeId, 'scope-4')
  assert.equal(h.state.comparison, 'cmp-4')
})

test('6. component unmount invalidates pending reads and rejects new ones', async () => {
  const h = createHarness()
  const inflight = createDeferred()
  const p = h.load('scope-A', 1, inflight)

  h.guard.dispose()
  inflight.resolve({snapshots: ['late'], comparison: 'late', history: 'late'})
  await p

  assert.deepEqual(h.state.snapshots, [])
  assert.equal(h.guard.begin(), null)
})
