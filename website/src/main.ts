import './styles.css'
import rawSeries from './generated/demo-series.json'
import {
  PLAYBACK_SPEED,
  buildAccessibleSessionSummary,
  clampIndex,
  findNearestIndexByMs,
  parseDemoSeries,
  summarizeAtIndex,
  type DemoSession,
  type RawDemoSeries,
} from './demo.ts'
import { bytesToGbNumber, formatElapsedMs, formatUsageGb } from './format.ts'
import { RELEASE_CONFIG, resolvePublicDownloadUrl } from './release.ts'
import {
  CHART_GEOMETRY,
  buildTimelineTicks,
  chartXToMs,
  msToRatio,
  selectVisibleTicks,
} from './timeline.ts'

const SVG_NS = 'http://www.w3.org/2000/svg'
const CHART_W = CHART_GEOMETRY.width
const CHART_H = CHART_GEOMETRY.height
const PAD = {
  top: CHART_GEOMETRY.padTop,
  right: CHART_GEOMETRY.padRight,
  bottom: CHART_GEOMETRY.padBottom,
  left: CHART_GEOMETRY.padLeft,
}
const PLOT_W = CHART_GEOMETRY.plotWidth
const PLOT_H = CHART_GEOMETRY.plotHeight

function el<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs: Record<string, string | number>,
): SVGElementTagNameMap[K] {
  const node = document.createElementNS(SVG_NS, tag)
  for (const [k, v] of Object.entries(attrs)) {
    node.setAttribute(k, String(v))
  }
  return node
}

function mustGet<T extends HTMLElement | SVGElement>(id: string): T {
  const node = document.getElementById(id)
  if (!node) {
    throw new Error(`Missing required element: #${id}`)
  }
  return node as T
}

function initHeaderScrollState(): void {
  const header = mustGet<HTMLElement>('site-header')
  const update = () => {
    header.classList.toggle('is-scrolled', window.scrollY > 8)
  }
  update()
  window.addEventListener('scroll', update, { passive: true })
}

function renderAvailability(): void {
  const list = mustGet<HTMLDivElement>('platform-status-list')
  list.replaceChildren()

  for (const platform of RELEASE_CONFIG.platforms) {
    const row = document.createElement('div')
    row.className = 'platform-row'

    const name = document.createElement('h3')
    name.className = 'platform-name'
    name.textContent = platform.name

    const body = document.createElement('div')
    const status = document.createElement('p')
    status.className = 'platform-status'
    status.textContent = platform.statusLabel
    const detail = document.createElement('p')
    detail.className = 'platform-detail'
    detail.textContent = platform.detail
    body.append(status, detail)

    const meta = document.createElement('div')
    meta.className = 'platform-meta'
    const format = document.createElement('span')
    format.className = 'platform-format'
    format.textContent = platform.expectedFormat
    meta.append(format)

    const verifiedUrl = resolvePublicDownloadUrl(RELEASE_CONFIG, platform)
    if (verifiedUrl && RELEASE_CONFIG.publicVersion) {
      const link = document.createElement('a')
      link.className = 'platform-dl-link'
      link.href = verifiedUrl
      link.rel = 'noopener noreferrer'
      link.textContent = `Download v${RELEASE_CONFIG.publicVersion}`
      meta.append(link)
    } else {
      const pending = document.createElement('span')
      pending.textContent = 'No public download yet'
      meta.append(pending)
    }

    row.append(name, body, meta)
    list.append(row)
  }
}

function initMobileNav(): void {
  const btn = mustGet<HTMLButtonElement>('mobile-menu-btn')
  const nav = mustGet<HTMLElement>('mobile-nav')

  const setOpen = (open: boolean) => {
    btn.setAttribute('aria-expanded', String(open))
    btn.setAttribute('aria-label', open ? 'Close navigation menu' : 'Open navigation menu')
    nav.hidden = !open
  }

  btn.addEventListener('click', () => {
    setOpen(Boolean(nav.hidden))
  })

  for (const link of nav.querySelectorAll('a')) {
    link.addEventListener('click', () => setOpen(false))
  }

  window.addEventListener('resize', () => {
    if (window.innerWidth > 640 && !nav.hidden) {
      setOpen(false)
    }
  })

  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !nav.hidden) {
      setOpen(false)
      btn.focus()
    }
  })
}

function initScreenshotSwitcher(): void {
  const img = mustGet<HTMLImageElement>('hero-screenshot')
  const zoomBtn = mustGet<HTMLButtonElement>('hero-zoom-btn')
  const group = zoomBtn.closest('.showcase-figure')?.querySelector<HTMLElement>('.theme-switch')
  const buttons = Array.from(document.querySelectorAll<HTMLButtonElement>('[data-theme-shot]'))
  let swapTimer: number | null = null

  const views = {
    dark: {
      index: 0,
      src: './screenshots/result-dark.png',
      alt: 'WhatGrew desktop result window in dark theme showing Peak usage 2.43 GB at 1:59, Returned 1.97 GB, Still used 0.46 GB, and folder scan intervals over 2:36',
      caption: 'WhatGrew desktop app: session result (dark theme)',
    },
    light: {
      index: 1,
      src: './screenshots/result-light.png',
      alt: 'WhatGrew desktop result window in light theme showing Peak usage 2.43 GB at 1:59, Returned 1.97 GB, Still used 0.46 GB, and folder scan intervals over 2:36',
      caption: 'WhatGrew desktop app: session result (light theme)',
    },
  } as const

  for (const button of buttons) {
    button.addEventListener('click', () => {
      const mode = button.dataset.themeShot === 'light' ? 'light' : 'dark'
      const view = views[mode]
      const alreadyActive = group?.dataset.activeIndex === String(view.index)
      if (alreadyActive) return

      const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches
      if (swapTimer !== null) {
        window.clearTimeout(swapTimer)
        swapTimer = null
      }

      if (!reduced) {
        img.classList.add('is-swapping')
      }
      img.src = view.src
      img.alt = view.alt
      zoomBtn.dataset.zoomSrc = view.src
      zoomBtn.dataset.zoomAlt = view.alt
      zoomBtn.dataset.zoomCaption = view.caption

      if (group) {
        group.dataset.activeIndex = String(view.index)
      }
      for (const other of buttons) {
        const active = other === button
        other.classList.toggle('is-active', active)
        other.setAttribute('aria-pressed', String(active))
      }

      if (!reduced) {
        swapTimer = window.setTimeout(() => {
          img.classList.remove('is-swapping')
          swapTimer = null
        }, 120)
      } else {
        img.classList.remove('is-swapping')
      }
    })
  }
}

function initLightbox(): void {
  const dialog = mustGet<HTMLDialogElement>('lightbox')
  const body = mustGet<HTMLDivElement>('lightbox-body')
  const img = mustGet<HTMLImageElement>('lightbox-img')
  const caption = mustGet<HTMLParagraphElement>('lightbox-caption')
  const zoomToggle = mustGet<HTMLButtonElement>('lightbox-zoom')
  const closeBtn = mustGet<HTMLButtonElement>('lightbox-close')
  let lastTrigger: HTMLElement | null = null

  const setZoomed = (zoomed: boolean) => {
    body.classList.toggle('is-zoomed', zoomed)
    zoomToggle.setAttribute('aria-pressed', String(zoomed))
    zoomToggle.textContent = zoomed ? 'Fit view' : 'Zoom 2×'
    zoomToggle.setAttribute(
      'aria-label',
      zoomed ? 'Fit screenshot to screen' : 'Zoom screenshot to 200 percent',
    )
    if (!zoomed) {
      body.scrollTo({ top: 0, left: 0 })
    }
  }

  const open = (trigger: HTMLElement, returnFocusTarget?: HTMLElement) => {
    const src = trigger.dataset.zoomSrc
    if (!src) return
    lastTrigger = returnFocusTarget || trigger
    img.src = src
    img.alt = trigger.dataset.zoomAlt || ''
    caption.textContent = trigger.dataset.zoomCaption || ''
    setZoomed(false)
    if (typeof dialog.showModal === 'function') {
      dialog.showModal()
    } else {
      dialog.setAttribute('open', '')
    }
    closeBtn.focus()
  }

  const close = () => {
    setZoomed(false)
    if (typeof dialog.close === 'function' && dialog.open) {
      dialog.close()
    } else {
      dialog.removeAttribute('open')
    }
  }

  for (const trigger of document.querySelectorAll<HTMLElement>('[data-zoom-src]')) {
    trigger.addEventListener('click', () => open(trigger))
  }

  for (const proxy of document.querySelectorAll<HTMLButtonElement>('[data-zoom-proxy]')) {
    proxy.addEventListener('click', () => {
      const targetId = proxy.dataset.zoomProxy
      const target = targetId ? document.getElementById(targetId) : null
      if (target) {
        open(target, proxy)
      }
    })
  }

  zoomToggle.addEventListener('click', () => {
    setZoomed(!body.classList.contains('is-zoomed'))
  })

  img.addEventListener('click', () => {
    setZoomed(!body.classList.contains('is-zoomed'))
  })

  closeBtn.addEventListener('click', close)

  dialog.addEventListener('click', (event) => {
    if (event.target === dialog) {
      close()
    }
  })

  dialog.addEventListener('close', () => {
    setZoomed(false)
    if (lastTrigger) {
      lastTrigger.focus()
      lastTrigger = null
    }
  })
}

function initInteractiveDemo(session: DemoSession): void {
  const svg = mustGet<SVGSVGElement>('demo-chart')
  const scrubberWrap = mustGet<HTMLElement>('scrubber-wrap')
  const scrubber = mustGet<HTMLInputElement>('demo-scrubber')
  const ticksEl = mustGet<HTMLElement>('demo-ticks')
  const elapsedEl = mustGet<HTMLElement>('demo-elapsed')
  const currentChangeEl = mustGet<HTMLElement>('demo-current-change')
  const metaEl = mustGet<HTMLElement>('demo-moment-meta')
  const peakEl = mustGet<HTMLElement>('demo-total-peak')
  const peakAtEl = mustGet<HTMLElement>('demo-total-peak-at')
  const returnedEl = mustGet<HTMLElement>('demo-total-returned')
  const netEl = mustGet<HTMLElement>('demo-total-net')
  const summaryEl = mustGet<HTMLElement>('demo-accessible-summary')
  const liveEl = mustGet<HTMLElement>('demo-live-status')
  const playBtn = mustGet<HTMLButtonElement>('demo-play-btn')
  const playLabel = mustGet<HTMLElement>('demo-play-label')
  const playIcon = mustGet<SVGSVGElement>('demo-play-icon')
  const restartBtn = mustGet<HTMLButtonElement>('demo-restart-btn')
  const peakBtn = mustGet<HTMLButtonElement>('demo-peak-btn')
  const finishBtn = mustGet<HTMLButtonElement>('demo-finish-btn')
  const heroReplayBtn = mustGet<HTMLButtonElement>('hero-replay-btn')

  // Apply the exact plot margins to the shared timeline track wrapper
  const plotLeftPct = (PAD.left / CHART_W) * 100
  const plotRightPct = (PAD.right / CHART_W) * 100
  scrubberWrap.style.setProperty('--plot-left-pct', `${plotLeftPct.toFixed(5)}%`)
  scrubberWrap.style.setProperty('--plot-right-pct', `${plotRightPct.toFixed(5)}%`)
  scrubberWrap.style.setProperty('--thumb-size', `${CHART_GEOMETRY.thumbSize}px`)

  peakEl.textContent = formatUsageGb(session.peakBytes)
  peakAtEl.textContent = `at ${formatElapsedMs(session.peakAtMs)}`
  returnedEl.textContent = session.returnedBytes === null ? 'Unknown' : formatUsageGb(session.returnedBytes)
  netEl.textContent = session.netBytes === null ? 'Unknown' : formatUsageGb(session.netBytes)
  summaryEl.textContent = buildAccessibleSessionSummary(session)

  // Scrubber uses exact elapsed ms so thumb center matches SVG plot & ticks
  scrubber.min = '0'
  scrubber.max = String(session.durationMs)
  scrubber.setAttribute('aria-valuemin', '0')
  scrubber.setAttribute('aria-valuemax', String(session.durationMs))

  const allTicks = buildTimelineTicks(session.durationMs, session.peakAtMs)
  const renderTicks = () => {
    const plotWidthPx = ticksEl.getBoundingClientRect().width || PLOT_W
    const visible = selectVisibleTicks(allTicks, plotWidthPx)
    ticksEl.replaceChildren()
    for (const tick of visible) {
      const span = document.createElement('span')
      span.className = 'timeline-tick'
      span.dataset.kind = tick.kind
      span.dataset.align = tick.align
      span.dataset.ms = String(tick.ms)
      span.style.setProperty('--tick-pct', tick.percent.toFixed(5))
      span.textContent = tick.displayLabel
      ticksEl.append(span)
    }

    // Refine with actual rendered DOM widths in case browser font metrics differ
    const peakNode = ticksEl.querySelector<HTMLElement>('[data-kind="peak"]')
    const endNode = ticksEl.querySelector<HTMLElement>('[data-kind="end"]')
    if (peakNode && endNode) {
      const peakRect = peakNode.getBoundingClientRect()
      const endRect = endNode.getBoundingClientRect()
      if (peakRect.right + 6 > endRect.left) {
        const peakTick = visible.find((t) => t.kind === 'peak')
        if (peakTick) {
          peakNode.textContent = peakTick.compactLabel
        }
      }
    }
    const secondaryNodes = Array.from(ticksEl.querySelectorAll<HTMLElement>('[data-kind="secondary"]'))
    const primaryRects = Array.from(ticksEl.querySelectorAll<HTMLElement>('[data-kind="start"],[data-kind="peak"],[data-kind="end"]'))
      .map((n) => n.getBoundingClientRect())
    for (const node of secondaryNodes) {
      const r = node.getBoundingClientRect()
      if (primaryRects.some((p) => r.left < p.right + 8 && p.left < r.right + 8)) {
        node.remove()
      } else {
        primaryRects.push(r)
      }
    }
  }

  renderTicks()
  if (typeof ResizeObserver === 'function') {
    const ro = new ResizeObserver(renderTicks)
    ro.observe(ticksEl)
  } else {
    window.addEventListener('resize', renderTicks)
  }

  const yMin = 0
  const yMax = 2.6
  const xOf = (ms: number) => PAD.left + msToRatio(ms, session.durationMs) * PLOT_W
  const yOf = (gb: number) => PAD.top + (1 - (gb - yMin) / (yMax - yMin)) * PLOT_H

  // Build static SVG chart scaffold
  const defs = el('defs', {})
  const grad = el('linearGradient', { id: 'wg-area-fill', x1: '0', y1: '0', x2: '0', y2: '1' })
  grad.append(
    el('stop', { offset: '0%', 'stop-color': '#64edc1', 'stop-opacity': '0.18' }),
    el('stop', { offset: '100%', 'stop-color': '#64edc1', 'stop-opacity': '0.0' }),
  )
  const clip = el('clipPath', { id: 'wg-progress-clip' })
  const clipRect = el('rect', { x: PAD.left, y: 0, width: PLOT_W, height: CHART_H })
  clip.append(clipRect)
  defs.append(grad, clip)
  svg.append(defs)

  // Grid lines and Y labels (kept references so narrow widths enlarge key labels)
  const yLabelNodes: Array<{ gb: number; node: SVGTextElement }> = []
  for (const gb of [0, 0.5, 1.0, 1.5, 2.0, 2.5]) {
    const y = yOf(gb)
    svg.append(
      el('line', {
        x1: PAD.left,
        x2: CHART_W - PAD.right,
        y1: y,
        y2: y,
        stroke: gb === 0 ? 'rgba(255,255,255,0.16)' : 'rgba(255,255,255,0.075)',
        'stroke-width': 1,
      }),
    )
    const label = el('text', {
      x: PAD.left - 10,
      y: y + 4,
      'text-anchor': 'end',
      fill: '#8b95a6',
      'font-size': 11,
      'font-family': 'ui-monospace, Cascadia Mono, SFMono-Regular, Menlo, Consolas, monospace',
    })
    label.textContent = `${gb.toFixed(1)}`
    yLabelNodes.push({ gb, node: label })
    svg.append(label)
  }

  const unit = el('text', {
    x: PAD.left - 10,
    y: PAD.top - 10,
    'text-anchor': 'end',
    fill: '#8b95a6',
    'font-size': 10,
    'font-family': 'ui-monospace, Cascadia Mono, SFMono-Regular, Menlo, Consolas, monospace',
  })
  unit.textContent = 'GB'
  svg.append(unit)

  // Full dimmed reference line + clipped active line/area
  const fullCoords: string[] = []
  const areaCoords: string[] = []
  const baseY = yOf(0)
  for (const pt of session.points) {
    if (pt.deltaBytes === null) continue
    const x = xOf(pt.ms)
    const y = yOf(bytesToGbNumber(pt.deltaBytes))
    fullCoords.push(`${x.toFixed(1)},${y.toFixed(1)}`)
    areaCoords.push(`${x.toFixed(1)},${y.toFixed(1)}`)
  }

  const refPath = `M ${fullCoords.join(' L ')}`
  const lastPt = session.points.at(-1)!
  const areaPath = `M ${xOf(0).toFixed(1)},${baseY.toFixed(1)} L ${areaCoords.join(' L ')} L ${xOf(lastPt.ms).toFixed(1)},${baseY.toFixed(1)} Z`

  svg.append(
    el('path', {
      d: refPath,
      fill: 'none',
      stroke: 'rgba(255,255,255,0.16)',
      'stroke-width': 1.6,
      'stroke-linejoin': 'round',
    }),
  )

  const activeGroup = el('g', { 'clip-path': 'url(#wg-progress-clip)' })
  activeGroup.append(
    el('path', { d: areaPath, fill: 'url(#wg-area-fill)' }),
    el('path', {
      d: refPath,
      fill: 'none',
      stroke: '#64edc1',
      'stroke-width': 2.2,
      'stroke-linejoin': 'round',
    }),
  )
  svg.append(activeGroup)

  // Peak guide + dot (badge drawn above cursor layer so cursor never cuts through text)
  const peakX = xOf(session.peakAtMs)
  const peakY = yOf(bytesToGbNumber(session.peakBytes))
  svg.append(
    el('line', {
      id: 'demo-peak-guide',
      x1: peakX.toFixed(2),
      x2: peakX.toFixed(2),
      y1: peakY.toFixed(2),
      y2: baseY.toFixed(2),
      stroke: 'rgba(100,237,193,0.3)',
      'stroke-width': 1,
      'stroke-dasharray': '3 3',
    }),
    el('circle', {
      id: 'demo-peak-marker',
      cx: peakX.toFixed(2),
      cy: peakY.toFixed(2),
      r: 4,
      fill: '#0b0d11',
      stroke: '#64edc1',
      'stroke-width': 1.8,
    }),
  )

  // Dynamic cursor
  const cursorLine = el('line', {
    id: 'demo-cursor-line',
    x1: PAD.left,
    x2: PAD.left,
    y1: PAD.top,
    y2: baseY,
    stroke: 'rgba(255,255,255,0.42)',
    'stroke-width': 1,
  })
  const cursorHalo = el('circle', {
    cx: PAD.left,
    cy: baseY,
    r: 8,
    fill: 'rgba(100,237,193,0.2)',
  })
  const cursorDot = el('circle', {
    id: 'demo-cursor-dot',
    cx: PAD.left,
    cy: baseY,
    r: 4.5,
    fill: '#64edc1',
    stroke: '#0b0d11',
    'stroke-width': 2,
  })
  const peakBadge = el('g', {})
  const peakRect = el('rect', {
    x: peakX - 44,
    y: Math.max(2, peakY - 29),
    width: 88,
    height: 18,
    rx: 4,
    fill: '#11141a',
    stroke: 'rgba(100,237,193,0.28)',
    'stroke-width': 1,
  })
  const peakLabel = el('text', {
    x: peakX,
    y: Math.max(15, peakY - 16),
    'text-anchor': 'middle',
    fill: '#aab3c2',
    'font-size': 10.5,
    'font-family': 'ui-monospace, Cascadia Mono, SFMono-Regular, Menlo, Consolas, monospace',
  })
  peakLabel.textContent = `Peak · ${formatElapsedMs(session.peakAtMs)}`
  peakBadge.append(peakRect, peakLabel)
  svg.append(cursorLine, cursorHalo, cursorDot, peakBadge)

  const syncResponsiveChartLabels = () => {
    const chartPx = svg.getBoundingClientRect().width || CHART_W
    const compact = chartPx < 520
    const visibleCompact = new Set([0, 1.0, 2.5])
    for (const { gb, node } of yLabelNodes) {
      if (compact) {
        const show = visibleCompact.has(gb)
        node.style.display = show ? '' : 'none'
        node.setAttribute('font-size', '18')
        node.setAttribute('y', String(yOf(gb) + 6))
        node.textContent = gb === 2.5 ? '2.5' : String(gb)
      } else {
        node.style.display = ''
        node.setAttribute('font-size', '11')
        node.setAttribute('y', String(yOf(gb) + 4))
        node.textContent = gb.toFixed(1)
      }
    }
    unit.setAttribute('font-size', compact ? '16' : '10')
    unit.setAttribute('y', String(PAD.top - (compact ? 11 : 10)))

    const badgeW = compact ? 132 : 88
    const badgeH = compact ? 25 : 18
    const badgeX = Math.min(CHART_W - PAD.right - badgeW, Math.max(PAD.left, peakX - badgeW / 2))
    const badgeY = Math.max(1, peakY - (compact ? 36 : 29))
    peakRect.setAttribute('x', badgeX.toFixed(1))
    peakRect.setAttribute('y', badgeY.toFixed(1))
    peakRect.setAttribute('width', String(badgeW))
    peakRect.setAttribute('height', String(badgeH))
    peakLabel.setAttribute('x', (badgeX + badgeW / 2).toFixed(1))
    peakLabel.setAttribute('y', (badgeY + (compact ? 18 : 13)).toFixed(1))
    peakLabel.setAttribute('font-size', compact ? '15.5' : '10.5')
  }

  syncResponsiveChartLabels()
  if (typeof ResizeObserver === 'function') {
    const labelRo = new ResizeObserver(syncResponsiveChartLabels)
    labelRo.observe(svg)
  } else {
    window.addEventListener('resize', syncResponsiveChartLabels)
  }

  let currentIndex = 0
  let playing = false
  let rafId: number | null = null
  let playbackAnchorPerf = 0
  let playbackAnchorMs = 0

  const setPlayButtonUi = (isPlaying: boolean) => {
    playLabel.textContent = isPlaying ? 'Pause' : currentIndex >= session.points.length - 1 ? 'Replay' : 'Play'
    playBtn.setAttribute('aria-pressed', String(isPlaying))
    playIcon.innerHTML = isPlaying
      ? '<rect x="2.5" y="1.8" width="2.6" height="8.4" rx="0.5"/><rect x="6.9" y="1.8" width="2.6" height="8.4" rx="0.5"/>'
      : '<path d="M2.5 1.8v8.4L10 6 2.5 1.8Z"/>'
  }

  const announce = (text: string) => {
    liveEl.textContent = text
  }

  const renderAt = (rawIndex: number, announceDiscrete = false) => {
    const state = summarizeAtIndex(session, rawIndex)
    currentIndex = state.index
    const ratio = msToRatio(state.ms, session.durationMs)

    elapsedEl.textContent = state.elapsedText
    currentChangeEl.textContent = state.valueText
    metaEl.textContent = `Reading ${state.readingLabel} · ${state.momentTag}`

    scrubber.value = String(state.ms)
    scrubber.setAttribute('aria-valuenow', String(state.ms))
    scrubber.setAttribute('aria-valuetext', state.announcement)
    scrubber.style.setProperty('--scrub-ratio', ratio.toFixed(6))

    const cx = xOf(state.ms)
    const cy = state.deltaBytes === null ? baseY : yOf(bytesToGbNumber(state.deltaBytes))
    clipRect.setAttribute('width', String(Math.max(0, cx - PAD.left)))
    cursorLine.setAttribute('x1', cx.toFixed(2))
    cursorLine.setAttribute('x2', cx.toFixed(2))
    cursorHalo.setAttribute('cx', cx.toFixed(2))
    cursorHalo.setAttribute('cy', cy.toFixed(2))
    cursorDot.setAttribute('cx', cx.toFixed(2))
    cursorDot.setAttribute('cy', cy.toFixed(2))

    if (!playing) {
      setPlayButtonUi(false)
    }
    if (announceDiscrete) {
      announce(state.announcement)
    }
  }

  const stopPlayback = (announceText?: string) => {
    playing = false
    if (rafId !== null) {
      cancelAnimationFrame(rafId)
      rafId = null
    }
    setPlayButtonUi(false)
    if (announceText) {
      announce(announceText)
    }
  }

  const tick = (now: number) => {
    if (!playing) return
    const elapsedWall = now - playbackAnchorPerf
    const targetMs = playbackAnchorMs + elapsedWall * PLAYBACK_SPEED
    if (targetMs >= session.durationMs) {
      renderAt(session.points.length - 1, false)
      stopPlayback('Playback finished. ' + summarizeAtIndex(session, session.points.length - 1).announcement)
      return
    }
    const nextIdx = findNearestIndexByMs(session, targetMs)
    if (nextIdx !== currentIndex) {
      renderAt(nextIdx, false)
    }
    rafId = requestAnimationFrame(tick)
  }

  const startPlayback = () => {
    if (currentIndex >= session.points.length - 1) {
      renderAt(0, false)
    }
    playing = true
    playbackAnchorPerf = performance.now()
    playbackAnchorMs = session.points[currentIndex].ms
    setPlayButtonUi(true)
    announce('Playing saved session at 12 times speed.')
    rafId = requestAnimationFrame(tick)
  }

  playBtn.addEventListener('click', () => {
    if (playing) {
      stopPlayback('Paused. ' + summarizeAtIndex(session, currentIndex).announcement)
    } else {
      startPlayback()
    }
  })

  restartBtn.addEventListener('click', () => {
    stopPlayback()
    renderAt(0, true)
  })

  peakBtn.addEventListener('click', () => {
    stopPlayback()
    renderAt(session.peakIndex, true)
  })

  finishBtn.addEventListener('click', () => {
    stopPlayback()
    renderAt(session.points.length - 1, true)
  })

  // Step reading-by-reading on keyboard while preserving exact elapsed ms thumb scale
  scrubber.addEventListener('keydown', (event) => {
    let targetIndex: number | null = null
    switch (event.key) {
      case 'ArrowRight':
      case 'ArrowUp':
        targetIndex = clampIndex(session, currentIndex + 1)
        break
      case 'ArrowLeft':
      case 'ArrowDown':
        targetIndex = clampIndex(session, currentIndex - 1)
        break
      case 'PageUp':
        targetIndex = clampIndex(session, currentIndex + 10)
        break
      case 'PageDown':
        targetIndex = clampIndex(session, currentIndex - 10)
        break
      case 'Home':
        targetIndex = 0
        break
      case 'End':
        targetIndex = session.points.length - 1
        break
      default:
        return
    }
    event.preventDefault()
    stopPlayback()
    renderAt(targetIndex, true)
  })

  scrubber.addEventListener('input', () => {
    stopPlayback()
    const targetMs = Number(scrubber.value)
    renderAt(findNearestIndexByMs(session, targetMs), false)
  })

  scrubber.addEventListener('change', () => {
    announce(summarizeAtIndex(session, currentIndex).announcement)
  })

  // Direct pointer/touch scrubbing on the SVG plot area using shared geometry
  let scrubbingPlot = false
  const seekFromClientX = (clientX: number) => {
    const rect = svg.getBoundingClientRect()
    if (rect.width <= 0) return
    const viewX = ((clientX - rect.left) / rect.width) * CHART_W
    const targetMs = chartXToMs(viewX, CHART_W, session.durationMs, PAD.left, PAD.right)
    renderAt(findNearestIndexByMs(session, targetMs), false)
  }

  svg.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 && event.pointerType === 'mouse') return
    scrubbingPlot = true
    stopPlayback()
    svg.setPointerCapture(event.pointerId)
    seekFromClientX(event.clientX)
  })

  svg.addEventListener('pointermove', (event) => {
    if (!scrubbingPlot) return
    seekFromClientX(event.clientX)
  })

  const endScrub = (event: PointerEvent) => {
    if (!scrubbingPlot) return
    scrubbingPlot = false
    if (svg.hasPointerCapture(event.pointerId)) {
      svg.releasePointerCapture(event.pointerId)
    }
    announce(summarizeAtIndex(session, currentIndex).announcement)
  }

  svg.addEventListener('pointerup', endScrub)
  svg.addEventListener('pointercancel', endScrub)

  heroReplayBtn.addEventListener('click', () => {
    const section = mustGet<HTMLElement>('demo')
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches
    section.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'start' })
    renderAt(0, false)
    if (!reduced) {
      startPlayback()
    } else {
      playBtn.focus({ preventScroll: true })
      announce('Jumped to saved session demo. Press Play to advance or use the slider.')
    }
  })

  // Initial resting frame at the baseline (no autoplay)
  renderAt(0, false)
}

function main(): void {
  initHeaderScrollState()
  renderAvailability()
  initMobileNav()
  initScreenshotSwitcher()
  initLightbox()
  const session = parseDemoSeries(rawSeries as RawDemoSeries)
  initInteractiveDemo(session)
}

main()
