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
  assert.throws(()=>readSession({...base,version:2}),/version/)
  assert.throws(()=>readSession({...base,drive:'unrequested field'}),/fields/)
  assert.throws(()=>readSession({...base,summary:{...base.summary,net_bytes:'0'}}),/net_bytes/)
  base.samples[1].elapsed_ms=0
  assert.throws(()=>readSession(base),/time/)
})
