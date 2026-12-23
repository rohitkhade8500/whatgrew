import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const websiteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const rawDemoPath = path.resolve(websiteRoot, '..', 'docs', 'demo', 'demo-session.json')
const generatedPath = path.join(websiteRoot, 'src', 'generated', 'demo-series.json')
const distDir = path.join(websiteRoot, 'dist')

function collectTextFiles(dir) {
  const files = []
  const stack = [dir]
  while (stack.length > 0) {
    const cur = stack.pop()
    for (const entry of fs.readdirSync(cur, { withFileTypes: true })) {
      const full = path.join(cur, entry.name)
      if (entry.isDirectory()) {
        stack.push(full)
      } else if (/\.(html|js|mjs|css|json|svg)$/i.test(entry.name)) {
        files.push(full)
      }
    }
  }
  return files
}

test('generated demo data excludes raw capacity, folder names, and paths', () => {
  const rawDemo = JSON.parse(fs.readFileSync(rawDemoPath, 'utf8'))
  const generatedText = fs.readFileSync(generatedPath, 'utf8')

  for (const sample of rawDemo.samples) {
    if (sample.available_bytes !== null) {
      assert.equal(generatedText.includes(sample.available_bytes), false, 'raw available_bytes leaked')
    }
  }
  for (const folder of rawDemo.folders || []) {
    assert.equal(generatedText.includes(folder.label), false, 'folder label leaked')
  }
  assert.equal(generatedText.includes('available_bytes'), false)
  assert.equal(generatedText.includes('observations'), false)
  assert.equal(/C:\\|\/Users\/|\\\\\?\\Volume/i.test(generatedText), false)
})

test('production dist omits raw demo data, installers, local paths, and remote font/analytics hosts', () => {
  if (!fs.existsSync(distDir)) {
    throw new Error('website/dist does not exist; run npm run build before verifying output')
  }

  const rawDemo = JSON.parse(fs.readFileSync(rawDemoPath, 'utf8'))
  const allEntries = []
  const stack = [distDir]
  while (stack.length > 0) {
    const cur = stack.pop()
    for (const entry of fs.readdirSync(cur, { withFileTypes: true })) {
      const full = path.join(cur, entry.name)
      if (entry.isDirectory()) stack.push(full)
      else allEntries.push(full)
    }
  }

  // No installers or raw session JSON in dist/
  for (const file of allEntries) {
    assert.equal(/\.(exe|msi|deb|AppImage|dmg)$/i.test(file), false, `installer found in dist: ${file}`)
    assert.equal(path.basename(file) === 'demo-session.json', false)
  }

  const textFiles = collectTextFiles(distDir)
  assert.ok(textFiles.length >= 2)

  for (const file of textFiles) {
    const text = fs.readFileSync(file, 'utf8')
    assert.equal(text.includes(rawDemo.samples[0].available_bytes), false, `raw baseline leaked in ${file}`)
    assert.equal(text.includes(rawDemo.samples.at(-1).available_bytes), false, `raw final leaked in ${file}`)
    assert.equal(text.includes('wg-demo-target'), false, `folder label leaked in ${file}`)
    assert.equal(/C:\\Users|\\\\\?\\Volume|localhost:417|https?:\/\/[^\s"'`]*\/actions\/artifacts/i.test(text), false, `private ref leaked in ${file}`)
    assert.equal(/fonts\.googleapis|fonts\.gstatic|plausible\.io|googletagmanager|google-analytics/i.test(text), false, `remote font/analytics leaked in ${file}`)
  }

  const html = fs.readFileSync(path.join(distDir, 'index.html'), 'utf8')
  assert.match(html, /Where did your disk space go\?/)
  assert.match(html, /src="\.\/assets\//)
  // M11 hygiene checks: no hardcoded space-between ticks, no repeated hero logo, no eyebrows
  assert.equal(html.includes('<span>0:45</span>'), false, 'hardcoded 0:45 tick must be replaced with dynamic timeline scale')
  assert.equal(html.includes('class="hero-mark"'), false, 'repeated standalone hero W logo should stay removed')
  assert.equal(html.includes('class="eyebrow"'), false, 'eyebrow kickers must stay removed')
  assert.equal(html.includes('Built for finite tasks'), false, 'legacy heading must stay replaced')
  assert.equal(/property="og:url"|property="og:image"|application\/ld\+json/i.test(html), false, 'no invented domain/version/rating metadata')
})
