import assert from 'node:assert/strict'
import test from 'node:test'
import fs from 'node:fs'
import {validateRecognitionCatalog} from '../validate-recognition-rules.mjs'

const catalogUrl = new URL('../../core/data/recognition-rules.json', import.meta.url)

test('bundled recognition rules catalog passes strict validation', () => {
  const catalog = JSON.parse(fs.readFileSync(catalogUrl, 'utf8'))
  const errors = validateRecognitionCatalog(catalog)
  assert.deepEqual(errors, [])
  assert.equal(catalog.rules.length, 16)
})

test('P21 rejects invalid community rules without executing anything', () => {
  const bad = {
    schema_version: 1,
    rules: [
      {
        id: 'dup-rule',
        display_name: 'Dup A',
        category: 'bogus',
        platforms: ['plan9'],
        priority: 50,
        script: 'rm -rf /',
        match: {kind: 'parent_segment', components: ['cache']},
        explanation: 'This file is safe to delete and caused by DemoApp.',
        positive_examples: [],
        negative_examples: [],
      },
      {
        id: 'dup-rule',
        display_name: 'Dup B',
        category: 'development',
        platforms: ['linux'],
        priority: 50,
        match: {kind: 'parent_segment', components: ['a*b/c']},
        explanation: 'Short',
        positive_examples: [{platform: 'linux', path: '/home/alex/x'}],
        negative_examples: [{platform: 'linux', path: '/home/alex/y'}],
      },
      {
        id: 'collision-a',
        display_name: 'Col A',
        category: 'development',
        platforms: ['linux'],
        priority: 40,
        match: {kind: 'parent_segment', components: ['my_unique_cache']},
        explanation: 'Valid synthetic test description for A.',
        positive_examples: [{platform: 'linux', path: '/home/alex/my_unique_cache/a'}],
        negative_examples: [{platform: 'linux', path: '/home/alex/other/a'}],
      },
      {
        id: 'collision-b',
        display_name: 'Col B',
        category: 'development',
        platforms: ['linux'],
        priority: 40,
        match: {kind: 'parent_segment', components: ['my_unique_cache']},
        explanation: 'Valid synthetic test description for B.',
        positive_examples: [{platform: 'linux', path: '/home/alex/my_unique_cache/a'}],
        negative_examples: [{platform: 'linux', path: '/home/alex/other/a'}],
      },
    ],
  }
  const errors = validateRecognitionCatalog(bad)
  assert.ok(errors.some((e) => e.includes('forbidden executable')))
  assert.ok(errors.some((e) => e.includes('invalid category')))
  assert.ok(errors.some((e) => e.includes('unknown platform')))
  assert.ok(errors.some((e) => e.includes('duplicate rule id')))
  assert.ok(errors.some((e) => e.includes('excessively broad')))
  assert.ok(errors.some((e) => e.includes('invalid path component')))
  assert.ok(errors.some((e) => e.includes('must not claim causation or safe deletion')))
  assert.ok(errors.some((e) => e.includes('positive_examples')))
  assert.ok(errors.some((e) => e.includes('negative_examples')))
  assert.ok(errors.some((e) => e.includes('ambiguous precedence collision')))
})
