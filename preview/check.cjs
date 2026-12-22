'use strict'
const assert = require('node:assert/strict')
const { readFileSync, statSync } = require('node:fs')
const path = require('node:path')
const root = path.join(__dirname, 'dist')
const read = file => readFileSync(path.join(root, file), 'utf8')
const sources = ['shared/icons.js','desktop/data.js','desktop/app.js','site.js']
for (const file of sources) new Function(read(file))
const { scenarios, fileChanges, clock, shapes } = new Function(
  read('desktop/data.js') + '\n' + read('shared/icons.js') +
  '\nreturn {scenarios, fileChanges, clock, shapes}'
)()
const expected = [
  [40,24,'09:00',3,12.8,3], [26,14.2,'05:00',7.2,9.1,4.1], [22,18.2,'05:45',17.8,.9,.8]
]
assert.equal(scenarios.length, expected.length)
let count = 0
for (const [i,s] of scenarios.entries()) {
  const peak = Math.max(...s.previous)
  const timestamp = clock(s.previous.indexOf(peak)*s.duration/24)
  assert.deepEqual([s.free,peak,timestamp,s.previous.at(-1),Math.max(...s.next),s.next.at(-1)],expected[i])
  assert.ok(read('site.js').includes("['"+s.name+"',"+peak+","+s.previous.at(-1)+","))
  assert.ok(shapes[s.icon])
  for (const repeat of [false,true]) {
    const run = repeat ? s.next : s.previous
    const rows = fileChanges(s,repeat)
    assert.equal(run.length,25)
    assert.equal(run[0],0)
    assert.equal(rows.length,run.length)
    for(const [j,values] of rows.entries()) {
      assert.ok(run[j] <= s.free)
      assert.ok(values.every(n => Number.isFinite(n) && n>=0))
      assert.ok(Math.abs(values.reduce((a,b)=>a+b,0)-run[j])<1e-6)
      count++
    }
  }
}
assert.deepEqual(fileChanges(scenarios[0])[18],[16.8,4.8,2.4])
assert.deepEqual(fileChanges(scenarios[0])[24],[0,.3,2.7])
let refs=0
for(const file of ['index.html','desktop/index.html','site.css','desktop/desktop.css','shared/base.css']) {
  const body=read(file)
  for (const [,icon] of body.matchAll(/data-icon="([^"]+)"/g)) assert.ok(shapes[icon],icon)
  for (const [,link] of body.matchAll(/(?:src="|href="|url\(["']?)([^"')]+)/g)) {
    if(link.startsWith('#')) {
      assert.ok(body.includes('id="'+link.slice(1)+'"'),link)
    } else {
      const asset=path.resolve(root,path.dirname(file),link.split(/[?#]/)[0])
      assert.ok(asset.startsWith(root+path.sep) && statSync(asset).isFile(),link)
    }
    refs++
  }
}
console.log('Passed. '+count+' simulated readings, '+refs+' local references, '+sources.length+' scripts.')
