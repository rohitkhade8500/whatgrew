import {useCallback, useEffect, useMemo, useRef, useState} from 'react'
import {invoke} from '@tauri-apps/api/core'
import {listen} from '@tauri-apps/api/event'
import {readSession, type SessionView} from './session.mjs'
import {
  buildChartPoints,
  classifyStillUsed,
  formatElapsedMs,
  formatReturned,
  formatUsageGb,
  validateDurationInput,
} from './format.mjs'
import {SpaceChart} from './components/SpaceChart'

type Screen = 'idle' | 'recording' | 'result'

interface SampleEvent {
  elapsed_ms: number
  available_bytes: string | null
}

interface LiveTimelinePoint {
  ms: number
  change: bigint | null
}

const INVALID_SESSION_MESSAGE = 'This session file is not valid'
const CANONICAL_U64_RE = /^(0|[1-9][0-9]*)$/
const U64_MAX = (1n << 64n) - 1n

function parseEventBytes(raw: string | null): bigint | null {
  if (raw === null) return null
  if (typeof raw !== 'string' || raw.length > 20 || !CANONICAL_U64_RE.test(raw)) {
    return null
  }
  const value = BigInt(raw)
  if (value > U64_MAX) return null
  return value
}

function useMediaPreference(query: string): boolean {
  const [matches, setMatches] = useState(() =>
    typeof window !== 'undefined' ? window.matchMedia(query).matches : false
  )

  useEffect(() => {
    const media = window.matchMedia(query)
    const onChange = (event: MediaQueryListEvent) => setMatches(event.matches)
    setMatches(media.matches)
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [query])

  return matches
}

function AppMark() {
  return (
    <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" className="shrink-0">
      <rect x="1" y="1" width="22" height="22" rx="6" fill="var(--panel-alt)" stroke="var(--border)" />
      <path
        d="M5 14.5H8.5L12 7.5L15.5 13H19"
        fill="none"
        stroke="var(--accent)"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function buildSessionInputJson(view: SessionView): string {
  return JSON.stringify({
    version: 1,
    samples: view.timeline.map((point) => ({
      elapsed_ms: point.ms,
      available_bytes: point.available === null ? null : point.available.toString(),
    })),
  })
}

export function App() {
  const isDark = useMediaPreference('(prefers-color-scheme: dark)')
  const reducedMotion = useMediaPreference('(prefers-reduced-motion: reduce)')

  const [screen, setScreen] = useState<Screen>('idle')
  const [drives, setDrives] = useState<string[]>([])
  const [selectedDrive, setSelectedDrive] = useState<string>('')
  const [durationInput, setDurationInput] = useState<string>('15')
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

  const [activeDrive, setActiveDrive] = useState<string>('')
  const [targetSeconds, setTargetSeconds] = useState<number>(15)
  const [livePoints, setLivePoints] = useState<LiveTimelinePoint[]>([])
  const [liveElapsedMs, setLiveElapsedMs] = useState<number>(0)
  const [stopping, setStopping] = useState<boolean>(false)
  const [saving, setSaving] = useState<boolean>(false)

  const [resultView, setResultView] = useState<SessionView | null>(null)

  const liveBaselineRef = useRef<bigint | null>(null)
  const isRecordingRef = useRef<boolean>(false)
  const discardDialogRef = useRef<HTMLDialogElement | null>(null)

  const refreshDrives = useCallback(async () => {
    try {
      const list = await invoke<string[]>('list_drives')
      setDrives(list)
      setSelectedDrive((current) => (current && list.includes(current) ? current : list[0] ?? ''))
    } catch {
      setDrives([])
      setSelectedDrive('')
    }
  }, [])

  useEffect(() => {
    void refreshDrives()
  }, [refreshDrives])

  const loadValidatedSession = useCallback((rawJson: string): boolean => {
    try {
      const parsed = JSON.parse(rawJson)
      const view = readSession(parsed)
      setResultView(view)
      setScreen('result')
      setError(null)
      setNotice(null)
      return true
    } catch {
      setResultView(null)
      setScreen('idle')
      setNotice(null)
      setError(INVALID_SESSION_MESSAGE)
      return false
    }
  }, [])

  useEffect(() => {
    const unlisteners: Array<() => void> = []
    let disposed = false

    const setup = async () => {
      const unlistenSample = await listen<SampleEvent>('recording-sample', (event) => {
        if (!isRecordingRef.current) return
        const payload = event.payload
        if (!payload || typeof payload.elapsed_ms !== 'number' || !Number.isSafeInteger(payload.elapsed_ms)) {
          return
        }
        const avail = parseEventBytes(payload.available_bytes)
        if (payload.elapsed_ms === 0 && avail !== null) {
          liveBaselineRef.current = avail
        }
        const baseline = liveBaselineRef.current
        const change = avail === null || baseline === null ? null : baseline - avail
        setLiveElapsedMs(payload.elapsed_ms)
        setLivePoints((prev) => [...prev, {ms: payload.elapsed_ms, change}])
      })

      const unlistenFinished = await listen<string>('recording-finished', (event) => {
        if (!isRecordingRef.current) return
        isRecordingRef.current = false
        setStopping(false)
        discardDialogRef.current?.close()
        loadValidatedSession(event.payload)
      })

      const unlistenFailed = await listen<string>('recording-failed', (event) => {
        if (!isRecordingRef.current) return
        isRecordingRef.current = false
        setStopping(false)
        discardDialogRef.current?.close()
        setScreen('idle')
        setNotice(null)
        setError(typeof event.payload === 'string' && event.payload ? event.payload : 'Recording failed')
      })

      if (disposed) {
        unlistenSample()
        unlistenFinished()
        unlistenFailed()
        return
      }
      unlisteners.push(unlistenSample, unlistenFinished, unlistenFailed)
    }

    void setup()
    return () => {
      disposed = true
      for (const unlisten of unlisteners) {
        unlisten()
      }
    }
  }, [loadValidatedSession])

  const handleStart = async () => {
    setError(null)
    setNotice(null)
    if (!selectedDrive) {
      setError('No local fixed drive selected')
      return
    }
    const seconds = validateDurationInput(durationInput)
    if (seconds === null) {
      setError('Duration must be an integer from 1 through 300 seconds')
      return
    }

    liveBaselineRef.current = null
    setLivePoints([])
    setLiveElapsedMs(0)
    setStopping(false)
    setActiveDrive(selectedDrive)
    setTargetSeconds(seconds)
    isRecordingRef.current = true
    setScreen('recording')

    try {
      await invoke('start_recording', {drive: selectedDrive, seconds})
    } catch (err) {
      isRecordingRef.current = false
      setScreen('idle')
      setError(typeof err === 'string' && err ? err : 'Could not start recording')
    }
  }

  const handleStop = async () => {
    if (stopping) return
    setStopping(true)
    setError(null)
    try {
      await invoke('stop_recording')
    } catch (err) {
      setStopping(false)
      setError(typeof err === 'string' && err ? err : 'Could not stop recording')
    }
  }

  const openDiscardConfirm = () => {
    discardDialogRef.current?.showModal()
  }

  const closeDiscardConfirm = () => {
    discardDialogRef.current?.close()
  }

  const confirmDiscard = async () => {
    discardDialogRef.current?.close()
    isRecordingRef.current = false
    setStopping(false)
    try {
      await invoke('cancel_recording')
    } catch {
      // Transition cleanly back to idle even if the run already ended.
    }
    liveBaselineRef.current = null
    setLivePoints([])
    setLiveElapsedMs(0)
    setNotice(null)
    setError(null)
    setScreen('idle')
  }

  const handleOpenSession = async () => {
    setError(null)
    setNotice(null)
    try {
      const json = await invoke<string | null>('open_session')
      if (json === null) {
        return
      }
      loadValidatedSession(json)
    } catch {
      setResultView(null)
      setScreen('idle')
      setError(INVALID_SESSION_MESSAGE)
    }
  }

  const handleSaveSession = async () => {
    if (!resultView || saving) return
    setSaving(true)
    setError(null)
    setNotice(null)
    try {
      const inputJson = buildSessionInputJson(resultView)
      const saved = await invoke<boolean>('save_session', {json: inputJson})
      if (saved) {
        setNotice('Session saved.')
      }
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not save session file')
    } finally {
      setSaving(false)
    }
  }

  const handleNewRecording = () => {
    setResultView(null)
    setError(null)
    setNotice(null)
    setScreen('idle')
    void refreshDrives()
  }

  const liveChartPoints = useMemo(() => buildChartPoints(livePoints), [livePoints])
  const resultChartPoints = useMemo(
    () => (resultView ? buildChartPoints(resultView.timeline) : []),
    [resultView]
  )
  const stillUsed = useMemo(
    () => (resultView ? classifyStillUsed(resultView.net) : null),
    [resultView]
  )

  return (
    <div className="min-h-screen flex flex-col">
      <header
        className="flex items-center justify-between px-6 h-14 border-b"
        style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
      >
        <div className="flex items-center gap-2.5">
          <AppMark />
          <span className="font-semibold tracking-tight text-[15px]">WhatGrew</span>
        </div>
        {screen === 'recording' && (
          <div className="flex items-center gap-2 text-xs font-medium" style={{color: 'var(--muted)'}}>
            <span
              aria-hidden="true"
              className={reducedMotion ? 'w-2 h-2 rounded-full' : 'w-2 h-2 rounded-full animate-pulse'}
              style={{backgroundColor: 'var(--accent)'}}
            />
            <span>Recording on {activeDrive}</span>
          </div>
        )}
      </header>

      <main className="flex-1 w-full max-w-4xl mx-auto px-6 py-6">
        {error && (
          <div
            role="alert"
            className="mb-6 rounded-lg border px-4 py-3 text-sm"
            style={{
              backgroundColor: 'var(--danger-bg)',
              borderColor: 'var(--danger)',
              color: 'var(--danger)',
            }}
          >
            {error}
          </div>
        )}

        {notice && !error && (
          <div
            role="status"
            aria-live="polite"
            className="mb-6 rounded-lg border px-4 py-3 text-sm"
            style={{
              backgroundColor: 'var(--accent-tint)',
              borderColor: 'var(--border)',
              color: 'var(--text)',
            }}
          >
            {notice}
          </div>
        )}

        {screen === 'idle' && (
          <section className="max-w-lg mx-auto py-8">
            <h1 className="text-2xl font-semibold tracking-tight">Record disk space change</h1>
            <p className="mt-2 text-sm" style={{color: 'var(--muted)'}}>
              Reads available space on one local fixed drive. Read-only, no file scanning, no network
              requests.
            </p>

            <div
              className="mt-6 rounded-xl border p-5 space-y-4"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div>
                <label htmlFor="drive-select" className="block text-sm font-medium mb-1.5">
                  Drive
                </label>
                <select
                  id="drive-select"
                  value={selectedDrive}
                  onChange={(event) => setSelectedDrive(event.target.value)}
                  disabled={drives.length === 0}
                  className="w-full rounded-lg border px-3 py-2 text-sm"
                  style={{
                    backgroundColor: 'var(--bg)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  {drives.length === 0 ? (
                    <option value="">No local fixed drives detected</option>
                  ) : (
                    drives.map((drive) => (
                      <option key={drive} value={drive}>
                        {drive}
                      </option>
                    ))
                  )}
                </select>
              </div>

              <div>
                <label htmlFor="duration-input" className="block text-sm font-medium mb-1.5">
                  Duration (seconds)
                </label>
                <input
                  id="duration-input"
                  type="number"
                  inputMode="numeric"
                  min={1}
                  max={300}
                  step={1}
                  value={durationInput}
                  onChange={(event) => setDurationInput(event.target.value)}
                  className="w-full rounded-lg border px-3 py-2 text-sm tabular-nums"
                  style={{
                    backgroundColor: 'var(--bg)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                />
                <p className="mt-1.5 text-xs" style={{color: 'var(--dim)'}}>
                  Enter a whole number from 1 to 300.
                </p>
              </div>

              <div className="pt-2 flex flex-wrap items-center gap-3">
                <button
                  type="button"
                  onClick={() => void handleStart()}
                  disabled={drives.length === 0}
                  className="rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
                  style={{
                    backgroundColor: 'var(--accent)',
                    color: 'var(--accent-ink)',
                  }}
                >
                  Record
                </button>
                <button
                  type="button"
                  onClick={() => void handleOpenSession()}
                  className="rounded-lg border px-4 py-2 text-sm font-medium cursor-pointer"
                  style={{
                    backgroundColor: 'var(--panel-alt)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  Open session
                </button>
              </div>
            </div>
          </section>
        )}

        {screen === 'recording' && (
          <section className="space-y-5">
            <div className="flex flex-wrap items-end justify-between gap-4">
              <div>
                <h1 className="text-2xl font-semibold tracking-tight">Recording on {activeDrive}</h1>
                <p
                  className="mt-1 text-sm font-mono-num"
                  aria-live="polite"
                  style={{color: 'var(--muted)'}}
                >
                  Elapsed {formatElapsedMs(liveElapsedMs)} of {formatElapsedMs(targetSeconds * 1000)}
                  {' · '}
                  {livePoints.length} {livePoints.length === 1 ? 'reading' : 'readings'}
                </p>
              </div>
              <div className="flex items-center gap-3">
                <button
                  type="button"
                  onClick={openDiscardConfirm}
                  disabled={stopping}
                  className="rounded-lg border px-4 py-2 text-sm font-medium disabled:opacity-45 cursor-pointer"
                  style={{
                    backgroundColor: 'var(--panel-alt)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  Discard
                </button>
                <button
                  type="button"
                  onClick={() => void handleStop()}
                  disabled={stopping}
                  className="rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 cursor-pointer"
                  style={{
                    backgroundColor: 'var(--accent)',
                    color: 'var(--accent-ink)',
                  }}
                >
                  {stopping ? 'Stopping…' : 'Stop'}
                </button>
              </div>
            </div>

            <div
              className="rounded-xl border p-5"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-sm font-medium" style={{color: 'var(--muted)'}}>
                  Change from start (GB)
                </h2>
                <span className="text-xs" style={{color: 'var(--dim)'}}>
                  {stopping ? 'Taking final reading…' : 'Live updates'}
                </span>
              </div>
              <SpaceChart
                points={liveChartPoints}
                isDark={isDark}
                reducedMotion={reducedMotion}
                ariaLabel="Live chart showing disk space change from baseline in decimal gigabytes"
              />
            </div>
          </section>
        )}

        {screen === 'result' && resultView && stillUsed && (
          <section className="space-y-5">
            <div className="flex flex-wrap items-center justify-between gap-4">
              <div>
                <h1 className="text-2xl font-semibold tracking-tight">Session result</h1>
                <p className="mt-1 text-sm font-mono-num" style={{color: 'var(--muted)'}}>
                  {formatElapsedMs(resultView.timeline.at(-1)?.ms ?? 0)} duration ·{' '}
                  {resultView.timeline.length} readings
                </p>
              </div>
              <div className="flex items-center gap-3">
                <button
                  type="button"
                  onClick={handleNewRecording}
                  className="rounded-lg border px-4 py-2 text-sm font-medium cursor-pointer"
                  style={{
                    backgroundColor: 'var(--panel-alt)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  New recording
                </button>
                <button
                  type="button"
                  onClick={() => void handleSaveSession()}
                  disabled={saving}
                  className="rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 cursor-pointer"
                  style={{
                    backgroundColor: 'var(--accent)',
                    color: 'var(--accent-ink)',
                  }}
                >
                  {saving ? 'Saving…' : 'Save session'}
                </button>
              </div>
            </div>

            {resultView.incomplete && (
              <div
                role="status"
                className="rounded-lg border px-4 py-2.5 text-sm font-medium"
                style={{
                  backgroundColor: 'var(--warn-bg)',
                  borderColor: 'var(--border)',
                  color: 'var(--warn)',
                }}
              >
                Some readings are missing
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-4">
              <div
                className="rounded-xl border p-4"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  Peak usage
                </p>
                <p
                  className="mt-1.5 text-2xl font-semibold tracking-tight tabular-nums"
                  style={{color: 'var(--accent)'}}
                >
                  {formatUsageGb(resultView.peak)}
                </p>
                <p className="mt-1 text-xs font-mono-num" style={{color: 'var(--dim)'}}>
                  at {formatElapsedMs(resultView.peakAtMs)}
                </p>
              </div>

              <div
                className="rounded-xl border p-4"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  Returned
                </p>
                <p className="mt-1.5 text-2xl font-semibold tracking-tight tabular-nums">
                  {formatReturned(resultView.returned)}
                </p>
                <p className="mt-1 text-xs" style={{color: 'var(--dim)'}}>
                  From lowest free point
                </p>
              </div>

              <div
                className="rounded-xl border p-4"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  {stillUsed.label}
                </p>
                <p className="mt-1.5 text-2xl font-semibold tracking-tight tabular-nums">
                  {stillUsed.value}
                </p>
                <p className="mt-1 text-xs" style={{color: 'var(--dim)'}}>
                  {stillUsed.moreFree ? 'Compared with start' : 'Change at finish'}
                </p>
              </div>
            </div>

            <div
              className="rounded-xl border p-4"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-sm font-medium" style={{color: 'var(--muted)'}}>
                  Change from start (GB)
                </h2>
                <span className="text-xs" style={{color: 'var(--dim)'}}>
                  Decimal GB (1 GB = 1,000,000,000 bytes)
                </span>
              </div>
              <SpaceChart
                points={resultChartPoints}
                peak={{ms: resultView.peakAtMs, bytes: resultView.peak}}
                isDark={isDark}
                reducedMotion={reducedMotion}
                ariaLabel="Session chart showing disk space change from baseline in decimal gigabytes"
              />
            </div>

            <p className="text-xs" style={{color: 'var(--dim)'}}>
              A shorter spike could have happened between samples.
            </p>
          </section>
        )}
      </main>

      <dialog
        ref={discardDialogRef}
        aria-labelledby="discard-title"
        className="m-auto w-full max-w-sm rounded-xl border p-6"
        style={{
          backgroundColor: 'var(--panel)',
          borderColor: 'var(--border)',
          color: 'var(--text)',
        }}
      >
        <h2 id="discard-title" className="text-base font-semibold">
          Discard this recording?
        </h2>
        <p className="mt-2 text-sm" style={{color: 'var(--muted)'}}>
          The readings collected so far will be discarded.
        </p>
        <div className="mt-5 flex justify-end gap-3">
          <button
            type="button"
            onClick={closeDiscardConfirm}
            className="rounded-lg border px-4 py-2 text-sm font-medium cursor-pointer"
            style={{
              backgroundColor: 'var(--panel-alt)',
              borderColor: 'var(--border)',
              color: 'var(--text)',
            }}
          >
            Keep recording
          </button>
          <button
            type="button"
            onClick={() => void confirmDiscard()}
            className="rounded-lg px-4 py-2 text-sm font-semibold cursor-pointer"
            style={{
              backgroundColor: 'var(--danger)',
              color: isDark ? '#0c0e12' : '#ffffff',
            }}
          >
            Discard
          </button>
        </div>
      </dialog>
    </div>
  )
}
