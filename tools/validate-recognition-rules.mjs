#!/usr/bin/env node
/**
 * Offline validator for WhatGrew's declarative storage recognition rule catalog
 * (`core/data/recognition-rules.json`). Zero dependencies, never executes rule data.
 */

import fs from 'node:fs'
import path from 'node:path'
import {fileURLToPath} from 'node:url'

const ALLOWED_PLATFORMS = new Set(['windows', 'macos', 'linux'])
const ALLOWED_CATEGORIES = new Set(['development', 'local-ai', 'games', 'archives', 'media'])
const ALLOWED_MATCH_KINDS = new Set(['anchored_parent', 'parent_sequence', 'parent_segment', 'extension'])
const ALLOWED_RULE_KEYS = new Set([
  'id',
  'display_name',
  'category',
  'platforms',
  'priority',
  'match',
  'explanation',
  'positive_examples',
  'negative_examples',
])
const FORBIDDEN_EXECUTABLE_KEYS = new Set([
  'script',
  'command',
  'exec',
  'regex',
  'pattern',
  'url',
  'shell',
  'eval',
  'download',
])
const GENERIC_BROAD_SEGMENTS = new Set([
  'models',
  'chrome',
  'target',
  'cache',
  'caches',
  'downloads',
  'temp',
  'tmp',
  'data',
  'files',
  'build',
  'dist',
  'games',
  'media',
  'logs',
  'app',
  'steam',
])
const REGEX_META_RE = /[*?[\]()^$+|]/
const CAUSAL_OR_DELETE_RE = /\b(caused by|written by|safe to delete|delete safely|definitely)\b/i
const RULE_ID_RE = /^[a-z0-9]+(?:-[a-z0-9]+)*$/

function isCleanComponent(seg) {
  if (typeof seg !== 'string' || seg.trim().length === 0) return false
  if (seg === '.' || seg === '..') return false
  if (seg.includes('/') || seg.includes('\\') || seg.includes(':')) return false
  if (REGEX_META_RE.test(seg)) return false
  return true
}

export function validateRecognitionCatalog(catalog) {
  const errors = []
  if (!catalog || typeof catalog !== 'object' || Array.isArray(catalog)) {
    return ['Catalog must be a JSON object']
  }
  if (catalog.schema_version !== 1) {
    errors.push(`Unsupported schema_version: ${String(catalog.schema_version)}`)
  }
  if (!Array.isArray(catalog.rules) || catalog.rules.length === 0) {
    errors.push('Catalog must contain a non-empty rules array')
    return errors
  }

  const seenIds = new Set()
  const precedenceKeys = new Map()

  for (let i = 0; i < catalog.rules.length; i += 1) {
    const rule = catalog.rules[i]
    const prefix = `rules[${i}]`
    if (!rule || typeof rule !== 'object' || Array.isArray(rule)) {
      errors.push(`${prefix}: rule must be an object`)
      continue
    }
    for (const key of Object.keys(rule)) {
      if (FORBIDDEN_EXECUTABLE_KEYS.has(key)) {
        errors.push(`${prefix}: forbidden executable/remote field "${key}"`)
      } else if (!ALLOWED_RULE_KEYS.has(key)) {
        errors.push(`${prefix}: unknown field "${key}"`)
      }
    }

    if (typeof rule.id !== 'string' || !RULE_ID_RE.test(rule.id)) {
      errors.push(`${prefix}: invalid rule id "${String(rule.id)}"`)
    } else if (seenIds.has(rule.id)) {
      errors.push(`${prefix}: duplicate rule id "${rule.id}"`)
    } else {
      seenIds.add(rule.id)
    }

    if (typeof rule.display_name !== 'string' || rule.display_name.trim().length < 2) {
      errors.push(`${prefix}: missing display_name`)
    }
    if (!ALLOWED_CATEGORIES.has(rule.category)) {
      errors.push(`${prefix}: invalid category "${String(rule.category)}"`)
    }
    if (!Array.isArray(rule.platforms) || rule.platforms.length === 0) {
      errors.push(`${prefix}: platforms must be a non-empty array`)
    } else {
      for (const p of rule.platforms) {
        if (!ALLOWED_PLATFORMS.has(p)) {
          errors.push(`${prefix}: unknown platform "${String(p)}"`)
        }
      }
    }
    if (typeof rule.priority !== 'number' || !Number.isInteger(rule.priority) || rule.priority < 1 || rule.priority > 1000) {
      errors.push(`${prefix}: priority must be an integer in 1..=1000`)
    }

    if (typeof rule.explanation !== 'string' || rule.explanation.trim().length < 10) {
      errors.push(`${prefix}: missing or too-short explanation`)
    } else if (rule.explanation.length > 160) {
      errors.push(`${prefix}: explanation exceeds 160 characters`)
    } else if (CAUSAL_OR_DELETE_RE.test(rule.explanation)) {
      errors.push(`${prefix}: explanation must not claim causation or safe deletion`)
    }

    const m = rule.match
    if (!m || typeof m !== 'object' || Array.isArray(m) || !ALLOWED_MATCH_KINDS.has(m.kind)) {
      errors.push(`${prefix}: invalid match specification`)
    } else {
      for (const mk of Object.keys(m)) {
        if (FORBIDDEN_EXECUTABLE_KEYS.has(mk)) {
          errors.push(`${prefix}.match: forbidden executable/remote field "${mk}"`)
        }
      }
      if (m.kind === 'extension') {
        if (!Array.isArray(m.extensions) || m.extensions.length === 0) {
          errors.push(`${prefix}: extension rule requires non-empty extensions`)
        } else {
          for (const ext of m.extensions) {
            if (typeof ext !== 'string' || !/^[a-z0-9]+(?:\.[a-z0-9]+)*$/.test(ext)) {
              errors.push(`${prefix}: invalid extension "${String(ext)}"`)
            }
          }
        }
      } else {
        if (!Array.isArray(m.components) || m.components.length === 0) {
          errors.push(`${prefix}: match.components must be a non-empty array`)
        } else {
          for (const seg of m.components) {
            if (!isCleanComponent(seg)) {
              errors.push(`${prefix}: invalid path component "${String(seg)}"`)
            }
          }
          if (m.kind === 'parent_segment' && m.components.length === 1) {
            if (GENERIC_BROAD_SEGMENTS.has(m.components[0].toLowerCase())) {
              errors.push(`${prefix}: excessively broad single segment "${m.components[0]}"`)
            }
          }
          if (m.kind === 'parent_sequence' && m.components.length < 2) {
            errors.push(`${prefix}: parent_sequence requires at least 2 components`)
          }
        }
        // Check ambiguous exact duplicate match signature at same priority
        const sig = `${rule.priority}|${m.kind}|${(m.components || []).join('/').toLowerCase()}|${m.anchor || ''}`
        if (precedenceKeys.has(sig)) {
          errors.push(`${prefix}: ambiguous precedence collision with rule "${precedenceKeys.get(sig)}"`)
        } else {
          precedenceKeys.set(sig, rule.id || prefix)
        }
      }
    }

    if (!Array.isArray(rule.positive_examples) || rule.positive_examples.length === 0) {
      errors.push(`${prefix}: requires at least one positive_examples entry`)
    }
    if (!Array.isArray(rule.negative_examples) || rule.negative_examples.length === 0) {
      errors.push(`${prefix}: requires at least one negative_examples entry`)
    }
  }

  return errors
}

const isMain =
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))

if (isMain) {
  const defaultPath = path.resolve(
    path.dirname(fileURLToPath(import.meta.url)),
    '..',
    'core',
    'data',
    'recognition-rules.json'
  )
  const target = process.argv[2] ? path.resolve(process.argv[2]) : defaultPath
  const raw = fs.readFileSync(target, 'utf8')
  const parsed = JSON.parse(raw)
  const errors = validateRecognitionCatalog(parsed)
  if (errors.length > 0) {
    for (const err of errors) console.error(`ERROR: ${err}`)
    process.exit(1)
  }
  console.log(`PASS ${parsed.rules.length} recognition rules validated`)
}
