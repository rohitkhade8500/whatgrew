import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFileSync} from 'node:fs'
import {readSession} from '../src/session.mjs'

function fixture(part) {
  return JSON.parse(readFileSync(new URL('../../contracts/export.'+part+'.json',import.meta.url),'utf8'))
}

function session(values, peak, at, net, returned, incomplete) {
  return {
    version:1, samples:values.map((available_bytes,elapsed_ms) => ({elapsed_ms,available_bytes})),
    summary:{peak_bytes:peak, peak_at_ms:at, net_bytes:net, returned_bytes:returned, incomplete}
  }
}

test('export keeps the real peak time and the 21 GB recovery', () => {
  const view = readSession({...fixture('input'),summary:fixture('summary')})
  assert.deepEqual([view.start,view.minimum,view.end],[40000000000n,16000000000n,37000000000n])
  assert.deepEqual([view.peak,view.peakAtMs,view.net,view.returned],[24000000000n,540000,3000000000n,21000000000n])
  assert.equal(view.segments[0].length,25)
})
test('the earliest tied minimum wins and the end can show a gain', () => {
  const view=readSession(session(['40','16','16','42'],'24',1,'-2','26',false))
  assert.equal(view.peakAtMs,1)
  assert.equal(view.timeline.at(-1).change,-2n)
})
test('a gap splits the plot and a missing end stays unknown', () => {
  const view=readSession(session(['40',null,'28',null],'12',2,null,null,true))
  assert.equal(view.net,null)
  assert.equal(view.returned,null)
  assert.deepEqual(view.segments.map(s=>s.map(p=>p.ms)),[[0],[2]])
})
test('a recovered reading still leaves a gap in the chart', () => {
  const view=readSession(session(['0',null,'1'],'0',0,'-1','1',true))
  assert.equal(view.segments.length,2)
  assert.equal(view.net,-1n)
})
test('one byte near the u64 limit is preserved', () => {
  const v=readSession(session(['18446744073709551615','18446744073709551614'],'1',1,'1','0',false))
  assert.equal(v.peak,1n)
})
test('invalid wire data cannot reach the chart', () => {
  const base=session(['40','16'],'24',1,'24','0',false)
  for(const value of [null,'01','-1','1.2','4e1',40,'18446744073709551616']) {
    const invalid=structuredClone(base)
    invalid.samples[0].available_bytes=value
    assert.throws(()=>readSession(invalid),/byte|baseline/i)
  }
  assert.throws(()=>readSession({...base,version:4}),/version/)
  assert.throws(()=>readSession({...base,version:3}),/fields/)
  assert.throws(()=>readSession({...base,version:2}),/fields/)
  assert.throws(()=>readSession({...base,drive:'unrequested field'}),/fields/)
  assert.throws(()=>readSession({...base,summary:{...base.summary,net_bytes:'0'}}),/net_bytes/)
  base.samples[1].elapsed_ms=0
  assert.throws(()=>readSession(base),/time/)
})

function obs(started_ms, finished_ms, bytes, extra = {}) {
  const complete = bytes !== null
  return {
    started_ms,
    finished_ms,
    bytes,
    files: complete ? 2 : 0,
    unreadable_dirs: complete ? 0 : 1,
    cloud_only_files: 0,
    complete,
    ...extra,
  }
}

test('v2 session computes folder peak/final changes, ties, and unexplained bytes', () => {
  const v2 = {
    version: 2,
    samples: [
      {elapsed_ms: 0, available_bytes: '1000'},
      {elapsed_ms: 5000, available_bytes: '960'},
      {elapsed_ms: 10000, available_bytes: '985'},
    ],
    folders: [
      {
        label: 'build',
        observations: [
          obs(0, 500, '100'),
          obs(4000, 5000, '130'),
          obs(5000, 6000, '140'),
          obs(9500, 10000, '120', {cloud_only_files: 2}),
        ],
      },
      {
        label: 'cache',
        observations: [
          obs(0, 200, '500'),
          obs(9800, 10000, '490'),
        ],
      },
    ],
    summary: {
      peak_bytes: '40',
      peak_at_ms: 5000,
      net_bytes: '15',
      returned_bytes: '25',
      incomplete: false,
      folders: [
        {peak_change_bytes: '30', final_change_bytes: '20'},
        {peak_change_bytes: '0', final_change_bytes: '-10'},
      ],
      unexplained_final_bytes: '5',
    },
  }

  const view = readSession(v2)
  assert.equal(view.version, 2)
  assert.equal(view.folders.length, 2)
  assert.equal(view.folders[0].peakChange, 30n)
  assert.equal(view.folders[0].finalChange, 20n)
  assert.equal(view.folders[0].cloudOnlyFiles, 2)
  assert.equal(view.folders[1].peakChange, 0n)
  assert.equal(view.folders[1].finalChange, -10n)
  assert.equal(view.unexplainedFinal, 5n)
  assert.deepEqual(view.scanIntervals, [
    {startMs: 0, endMs: 500},
    {startMs: 4000, endMs: 6000},
    {startMs: 9500, endMs: 10000},
  ])
})

test('v2 session propagates nulls for incomplete folder observations and rejects mismatches', () => {
  const base = {
    version: 2,
    samples: [
      {elapsed_ms: 0, available_bytes: '100'},
      {elapsed_ms: 1000, available_bytes: '80'},
      {elapsed_ms: 2000, available_bytes: '90'},
    ],
    folders: [
      {
        label: 'logs',
        observations: [obs(0, 100, '10'), obs(900, 1100, '28'), obs(1900, 2000, null)],
      },
    ],
    summary: {
      peak_bytes: '20',
      peak_at_ms: 1000,
      net_bytes: '10',
      returned_bytes: '10',
      incomplete: false,
      folders: [{peak_change_bytes: '18', final_change_bytes: null}],
      unexplained_final_bytes: null,
    },
  }

  const view = readSession(base)
  assert.equal(view.folders[0].incomplete, true)
  assert.equal(view.folders[0].peakChange, 18n)
  assert.equal(view.folders[0].finalChange, null)
  assert.equal(view.unexplainedFinal, null)

  // Summary mismatch rejected.
  const badSummary = structuredClone(base)
  badSummary.summary.folders[0].peak_change_bytes = '0'
  assert.throws(() => readSession(badSummary), /peak_change_bytes/)

  // Overlapping observations rejected.
  const overlap = structuredClone(base)
  overlap.folders[0].observations[1].started_ms = 50
  assert.throws(() => readSession(overlap), /Overlapping/)

  // complete=false with non-null bytes rejected.
  const badComplete = structuredClone(base)
  badComplete.folders[0].observations[2].bytes = '1'
  assert.throws(() => readSession(badComplete), /complete/)

  // complete=true with unreadable_dirs > 0 rejected.
  const badUnreadable = structuredClone(base)
  badUnreadable.folders[0].observations[0].unreadable_dirs = 1
  assert.throws(() => readSession(badUnreadable), /unreadable/)

  // Path-like label rejected.
  const badLabel = structuredClone(base)
  badLabel.folders[0].label = 'a/b'
  assert.throws(() => readSession(badLabel), /label/)

  // v1 with folders field rejected.
  assert.throws(() => readSession({...session(['40', '16'], '24', 1, '24', '0', false), folders: []}), /fields/)
})

test('v3 session computes deduplicated union totals and enforces strict invariants', () => {
  const mkObs = (started_ms, finished_ms, bytes, extra = {}) => ({
    started_ms,
    finished_ms,
    bytes,
    files: bytes === null ? 0 : bytes === '0' ? 0 : 1,
    unreadable_dirs: 0,
    cloud_only_files: 0,
    complete: bytes !== null,
    ...extra,
  })

  const v3 = {
    version: 3,
    folder_metric: 'allocated_unique',
    samples: [
      {elapsed_ms: 0, available_bytes: '10000'},
      {elapsed_ms: 1000, available_bytes: '4880'},
      {elapsed_ms: 2000, available_bytes: '4880'},
    ],
    folders: [
      {
        label: 'root-a',
        observations: [mkObs(0, 10, '0'), mkObs(990, 1010, '4096'), mkObs(1990, 2010, '0')],
      },
      {
        label: 'root-b',
        observations: [mkObs(10, 20, '0'), mkObs(1010, 1020, '4096'), mkObs(2010, 2020, '4096')],
      },
    ],
    watched_allocated_bytes: ['0', '4096', '4096'],
    summary: {
      peak_bytes: '5120',
      peak_at_ms: 1000,
      net_bytes: '5120',
      returned_bytes: '0',
      incomplete: false,
      folders: [
        {peak_change_bytes: '4096', final_change_bytes: '0'},
        {peak_change_bytes: '4096', final_change_bytes: '4096'},
      ],
      watched_final_change_bytes: '4096',
      unexplained_final_bytes: '1024',
    },
  }

  const view = readSession(v3)
  assert.equal(view.version, 3)
  assert.equal(view.folderMetric, 'allocated_unique')
  assert.equal(view.watchedFinalChange, 4096n)
  assert.equal(view.unexplainedFinal, 1024n)
  assert.deepEqual(view.watchedAllocatedBytes, [0n, 4096n, 4096n])

  // v2-shaped object with only version changed to 3 fails.
  assert.throws(
    () =>
      readSession({
        version: 3,
        samples: v3.samples,
        folders: v3.folders,
        summary: {
          peak_bytes: '5120',
          peak_at_ms: 1000,
          net_bytes: '5120',
          returned_bytes: '0',
          incomplete: false,
          folders: v3.summary.folders,
          unexplained_final_bytes: '1024',
        },
      }),
    /fields/
  )

  // Wrong folder_metric rejected.
  const badMetric = structuredClone(v3)
  badMetric.folder_metric = 'logical'
  assert.throws(() => readSession(badMetric), /folder_metric/)

  // Union below max or above sum rejected.
  const tooLow = structuredClone(v3)
  tooLow.watched_allocated_bytes[1] = '4095'
  assert.throws(() => readSession(tooLow), /bounds/)
  const tooHigh = structuredClone(v3)
  tooHigh.watched_allocated_bytes[1] = '8193'
  assert.throws(() => readSession(tooHigh), /bounds/)

  // Mismatched observation length rejected.
  const badLen = structuredClone(v3)
  badLen.watched_allocated_bytes.pop()
  assert.throws(() => readSession(badLen), /length|count/i)

  // Null union while complete rejected; non-null union while incomplete rejected.
  const nullComplete = structuredClone(v3)
  nullComplete.watched_allocated_bytes[1] = null
  assert.throws(() => readSession(nullComplete), /null/)

  const nonNullInc = structuredClone(v3)
  nonNullInc.folders[0].observations[1] = mkObs(990, 1010, null)
  nonNullInc.summary.folders[0].peak_change_bytes = '0'
  assert.throws(() => readSession(nonNullInc), /null/)

  // Summary mismatches for watched_final_change_bytes and unexplained_final_bytes rejected.
  const badWatchedFinal = structuredClone(v3)
  badWatchedFinal.summary.watched_final_change_bytes = '8192'
  assert.throws(() => readSession(badWatchedFinal), /watched_final_change_bytes/)
  const badUnexplained = structuredClone(v3)
  badUnexplained.summary.unexplained_final_bytes = '0'
  assert.throws(() => readSession(badUnexplained), /unexplained_final_bytes/)

  // complete=true with unreadable_dirs > 0 rejected in v3.
  const badUnreadableV3 = structuredClone(v3)
  badUnreadableV3.folders[0].observations[0].unreadable_dirs = 1
  assert.throws(() => readSession(badUnreadableV3), /unreadable/)
})
