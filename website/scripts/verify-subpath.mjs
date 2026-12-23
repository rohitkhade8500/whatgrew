import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const websiteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const base = process.env.SITE_BASE || '/whatgrew/'
const normalizedBase = base.endsWith('/') ? base : `${base}/`
const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'whatgrew-website-subpath-'))

try {
  execFileSync(
    process.execPath,
    [path.join(websiteRoot, 'node_modules', 'vite', 'bin', 'vite.js'), 'build', '--outDir', tempDir],
    {
      cwd: websiteRoot,
      env: { ...process.env, SITE_BASE: normalizedBase },
      stdio: 'inherit',
    },
  )

  const htmlPath = path.join(tempDir, 'index.html')
  assert.ok(fs.existsSync(htmlPath), 'subpath index.html missing')
  const html = fs.readFileSync(htmlPath, 'utf8')

  const escapedBase = normalizedBase.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  assert.match(html, new RegExp(`src="${escapedBase}assets/`), `expected script asset under ${normalizedBase}assets/`)
  assert.match(html, new RegExp(`href="${escapedBase}assets/`), `expected stylesheet asset under ${normalizedBase}assets/`)
  assert.match(html, /href="\.\/favicon-32\.png"|href="\/whatgrew\/favicon-32\.png"/, 'favicon missing valid path')

  // Verify every static asset & zoom image referenced from index.html exists in built output
  const refs = new Set()
  for (const match of html.matchAll(/(?:src|href|data-zoom-src)="([^"]+)"/g)) {
    const ref = match[1]
    if (ref.startsWith('#') || /^https?:\/\//i.test(ref)) continue
    refs.add(ref)
  }

  assert.ok(refs.size >= 7, `expected static asset references, got ${refs.size}`)
  for (const ref of refs) {
    let relPath
    if (ref.startsWith(normalizedBase)) {
      relPath = ref.slice(normalizedBase.length)
    } else if (ref.startsWith('./')) {
      relPath = ref.slice(2)
    } else {
      assert.fail(`unexpected root-escaped or unprefixed asset path for SITE_BASE=${normalizedBase}: ${ref}`)
    }
    const diskPath = path.join(tempDir, relPath)
    assert.ok(fs.existsSync(diskPath), `missing built asset for ref "${ref}" at ${diskPath}`)
  }

  // Ensure dynamically switched light screenshot exists and JS avoids root-only /screenshots/
  assert.ok(
    fs.existsSync(path.join(tempDir, 'screenshots', 'result-light.png')),
    'missing screenshots/result-light.png in subpath build',
  )
  const assetsDir = path.join(tempDir, 'assets')
  let foundLightRef = false
  for (const file of fs.readdirSync(assetsDir)) {
    if (!file.endsWith('.js')) continue
    const js = fs.readFileSync(path.join(assetsDir, file), 'utf8')
    if (js.includes('./screenshots/result-light.png')) foundLightRef = true
    assert.equal(
      /["'`]\/screenshots\//.test(js),
      false,
      `root-relative /screenshots/ path found in ${file}`,
    )
  }
  assert.ok(foundLightRef, 'expected ./screenshots/result-light.png reference in JS bundle')

  // Verify key section anchor IDs exist
  for (const id of ['main', 'top', 'demo', 'how-it-works', 'measurements', 'use-cases', 'availability', 'faq', 'lightbox']) {
    assert.match(html, new RegExp(`id="${id}"`), `missing anchor id="${id}"`)
  }

  console.log(`PASS: verified SITE_BASE=${normalizedBase} build (${refs.size} static refs, 0 broken paths)`)
} finally {
  fs.rmSync(tempDir, { recursive: true, force: true })
}
