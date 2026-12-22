import {useCallback, useEffect, useMemo, useRef, useState} from 'react'
import {invoke} from '@tauri-apps/api/core'
import {listen} from '@tauri-apps/api/event'
import {readSession, type SessionView} from './session.mjs'
import {
  buildChartPoints,
  classifyStillUsed,
  formatElapsedMs,
  formatFolderCoverage,
  formatReturned,
  formatSignedUsageGb,
  formatUsageGb,
  validateDurationInput,
} from './format.mjs'
import {SpaceChart} from './components/SpaceChart'

type Screen = 'idle' | 'recording' | 'result'

interface SampleEvent {
  elapsed_ms: number
  available_bytes: string | null
}

interface ScanStatusEvent {
  active: boolean
  finishing: boolean
}

interface PlatformInfo {
  mode: 'windows' | 'unix' | 'unsupported'
  can_pick_volume: boolean
}

interface VolumeOption {
  id: string
  label: string
}

interface PickedFolder {
  id: number
  label: string
}

interface LiveTimelinePoint {
  ms: number
  change: bigint | null
}

const INVALID_SESSION_MESSAGE = 'This session file is not valid'
const MAX_FOLDERS = 8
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
  const samples = view.timeline.map((point) => ({
    elapsed_ms: point.ms,
    available_bytes: point.available === null ? null : point.available.toString(),
  }))
  if (view.version === 2 || view.version === 3) {
    const folders = view.folders.map((folder) => ({
      label: folder.label,
      observations: folder.observations.map((obs) => ({
        started_ms: obs.startedMs,
        finished_ms: obs.finishedMs,
        bytes: obs.bytes === null ? null : obs.bytes.toString(),
        files: obs.files,
        unreadable_dirs: obs.unreadableDirs,
        cloud_only_files: obs.cloudOnlyFiles,
        complete: obs.complete,
      })),
    }))
    if (view.version === 3) {
      return JSON.stringify({
        version: 3,
        folder_metric: 'allocated_unique',
        samples,
        folders,
        watched_allocated_bytes: view.watchedAllocatedBytes.map((b) =>
          b === null ? null : b.toString()
        ),
      })
    }
    return JSON.stringify({version: 2, samples, folders})
  }
  return JSON.stringify({version: 1, samples})
}

function formatDisplayLabels(labels: string[]): string[] {
  const seen = new Map<string, number>()
  return labels.map((label) => {
    const count = (seen.get(label) ?? 0) + 1
    seen.set(label, count)
    return count === 1 ? label : `${label} (${count})`
  })
}

export function App() {
  const isDark = useMediaPreference('(prefers-color-scheme: dark)')
  const reducedMotion = useMediaPreference('(prefers-reduced-motion: reduce)')

  const [screen, setScreen] = useState<Screen>('idle')
  const [platform, setPlatform] = useState<PlatformInfo>({mode: 'windows', can_pick_volume: false})
  const [volumes, setVolumes] = useState<VolumeOption[]>([])
  const [selectedVolumeId, setSelectedVolumeId] = useState<string>('')
  const [durationInput, setDurationInput] = useState<string>('15')
  const [watchedFolders, setWatchedFolders] = useState<PickedFolder[]>([])
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

  const [activeVolumeLabel, setActiveVolumeLabel] = useState<string>('')
  const [targetSeconds, setTargetSeconds] = useState<number>(15)
  const [livePoints, setLivePoints] = useState<LiveTimelinePoint[]>([])
  const [liveElapsedMs, setLiveElapsedMs] = useState<number>(0)
  const [scanActive, setScanActive] = useState<boolean>(false)
  const [scanFinishing, setScanFinishing] = useState<boolean>(false)
  const [stopping, setStopping] = useState<boolean>(false)
  const [saving, setSaving] = useState<boolean>(false)
  const [hasFoldersInRun, setHasFoldersInRun] = useState<boolean>(false)

  const [resultView, setResultView] = useState<SessionView | null>(null)

  const liveBaselineRef = useRef<bigint | null>(null)
  const isRecordingRef = useRef<boolean>(false)
  const discardDialogRef = useRef<HTMLDialogElement | null>(null)

  const refreshVolumes = useCallback(async () => {
    try {
      const info = await invoke<PlatformInfo>('get_platform_info')
      setPlatform(info)
    } catch {
      // Keep default mode if platform metadata call fails.
    }
    try {
      const list = await invoke<VolumeOption[]>('list_volumes')
      setVolumes(list)
      setSelectedVolumeId((current) =>
        current && list.some((item) => item.id === current) ? current : list[0]?.id ?? ''
      )
    } catch {
      setVolumes([])
      setSelectedVolumeId('')
    }
  }, [])

  useEffect(() => {
    void refreshVolumes()
  }, [refreshVolumes])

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
        if (
          !payload ||
          typeof payload.elapsed_ms !== 'number' ||
          !Number.isSafeInteger(payload.elapsed_ms)
        ) {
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

      const unlistenScan = await listen<ScanStatusEvent>('recording-scan-status', (event) => {
        if (!isRecordingRef.current) return
        const payload = event.payload
        if (!payload || typeof payload.active !== 'boolean' || typeof payload.finishing !== 'boolean') {
          return
        }
        setScanActive(payload.active)
        setScanFinishing(payload.finishing)
      })

      const unlistenFinished = await listen<string>('recording-finished', (event) => {
        if (!isRecordingRef.current) return
        isRecordingRef.current = false
        setStopping(false)
        setScanActive(false)
        setScanFinishing(false)
        discardDialogRef.current?.close()
        loadValidatedSession(event.payload)
      })

      const unlistenFailed = await listen<string>('recording-failed', (event) => {
        if (!isRecordingRef.current) return
        isRecordingRef.current = false
        setStopping(false)
        setScanActive(false)
        setScanFinishing(false)
        discardDialogRef.current?.close()
        setScreen('idle')
        setNotice(null)
        setError(
          typeof event.payload === 'string' && event.payload ? event.payload : 'Recording failed'
        )
      })

      if (disposed) {
        unlistenSample()
        unlistenScan()
        unlistenFinished()
        unlistenFailed()
        return
      }
      unlisteners.push(unlistenSample, unlistenScan, unlistenFinished, unlistenFailed)
    }

    void setup()
    return () => {
      disposed = true
      for (const unlisten of unlisteners) {
        unlisten()
      }
    }
  }, [loadValidatedSession])

  const selectedVolume = useMemo(
    () => volumes.find((item) => item.id === selectedVolumeId) ?? null,
    [volumes, selectedVolumeId]
  )

  const handleVolumeChange = async (nextVolumeId: string) => {
    setError(null)
    if (nextVolumeId === selectedVolumeId) return
    setSelectedVolumeId(nextVolumeId)
    if (watchedFolders.length > 0) {
      setWatchedFolders([])
      setNotice(
        platform.mode === 'windows'
          ? 'Folders were cleared because the drive changed.'
          : 'Folders were cleared because the volume changed.'
      )
      try {
        await invoke('clear_folders')
      } catch {
        // Keep the UI cleared and still surface the volume-change notice.
      }
    } else {
      setNotice(null)
    }
  }

  const handlePickVolume = async () => {
    setError(null)
    setNotice(null)
    try {
      const picked = await invoke<VolumeOption | null>('pick_volume')
      if (!picked) return
      setVolumes((prev) => (prev.some((item) => item.id === picked.id) ? prev : [...prev, picked]))
      await handleVolumeChange(picked.id)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Target filesystem is not supported for local recording')
    }
  }

  const handleAddFolder = async () => {
    setError(null)
    setNotice(null)
    if (!selectedVolumeId) {
      setError(
        platform.mode === 'windows'
          ? 'No local fixed drive selected'
          : 'No supported local volume selected'
      )
      return
    }
    try {
      const added = await invoke<PickedFolder | null>('pick_folder', {volumeId: selectedVolumeId})
      if (added) {
        setWatchedFolders((prev) => [...prev, added])
      }
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Folder could not be read')
    }
  }

  const handleRemoveFolder = async (id: number) => {
    setError(null)
    try {
      await invoke('remove_folder', {id})
      setWatchedFolders((prev) => prev.filter((folder) => folder.id !== id))
    } catch {
      setError('Folder could not be read')
    }
  }

  const handleStart = async () => {
    setError(null)
    setNotice(null)
    if (!selectedVolume) {
      setError(
        platform.mode === 'windows'
          ? 'No local fixed drive selected'
          : 'No supported local volume selected'
      )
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
    setScanActive(false)
    setScanFinishing(false)
    setStopping(false)
    setHasFoldersInRun(watchedFolders.length > 0)
    setActiveVolumeLabel(selectedVolume.label)
    setTargetSeconds(seconds)
    isRecordingRef.current = true
    setScreen('recording')

    try {
      await invoke('start_recording', {volumeId: selectedVolume.id, seconds})
    } catch (err) {
      isRecordingRef.current = false
      setScreen('idle')
      setError(typeof err === 'string' && err ? err : 'Could not start recording')
      void refreshVolumes()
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
    setScanActive(false)
    setScanFinishing(false)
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
    void refreshVolumes()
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

  const watchedDisplayLabels = useMemo(
    () => formatDisplayLabels(watchedFolders.map((folder) => folder.label)),
    [watchedFolders]
  )
  const resultDisplayLabels = useMemo(
    () => formatDisplayLabels((resultView?.folders ?? []).map((folder) => folder.label)),
    [resultView]
  )

  const recordingStatusText =
    stopping || scanFinishing
      ? hasFoldersInRun || scanFinishing
        ? 'Finishing folder scan…'
        : 'Taking final reading…'
      : scanActive
        ? 'Measuring folders…'
        : 'Live updates'

  return (
    <div className="min-h-screen flex flex-col">
      <header
        className="flex items-center justify-between px-6 h-11 border-b"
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
            <span>Recording on {activeVolumeLabel}</span>
          </div>
        )}
      </header>

      <main className="flex-1 w-full max-w-4xl mx-auto px-6 py-3">
        {error && (
          <div
            role="alert"
            className="mb-5 rounded-lg border px-4 py-3 text-sm"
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
            className="mb-5 rounded-lg border px-4 py-3 text-sm"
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
          <section className="max-w-lg mx-auto py-6">
            <h1 className="text-2xl font-semibold tracking-tight">Record disk space change</h1>
            <p className="mt-2 text-sm" style={{color: 'var(--muted)'}}>
              {platform.mode === 'unsupported'
                ? 'Live recording is not supported on this platform. You can still open and inspect saved sessions.'
                : 'Reads available space on one local volume. Read-only, no network requests.'}
            </p>

            <div
              className="mt-6 rounded-xl border p-5 space-y-4"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div>
                <div className="flex items-center justify-between gap-2 mb-1.5">
                  <label htmlFor="drive-select" className="block text-sm font-medium">
                    {platform.mode === 'windows' ? 'Drive' : 'Volume'}
                  </label>
                  {platform.can_pick_volume && (
                    <button
                      type="button"
                      onClick={() => void handlePickVolume()}
                      className="rounded-lg border px-2.5 py-1 text-xs font-medium cursor-pointer"
                      style={{
                        backgroundColor: 'var(--panel-alt)',
                        borderColor: 'var(--border)',
                        color: 'var(--text)',
                      }}
                    >
                      Choose volume…
                    </button>
                  )}
                </div>
                <select
                  id="drive-select"
                  value={selectedVolumeId}
                  onChange={(event) => void handleVolumeChange(event.target.value)}
                  disabled={volumes.length === 0}
                  className="w-full rounded-lg border px-3 py-2 text-sm"
                  style={{
                    backgroundColor: 'var(--bg)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  {volumes.length === 0 ? (
                    <option value="">
                      {platform.mode === 'windows'
                        ? 'No local fixed drives detected'
                        : platform.mode === 'unix'
                          ? 'Choose a folder on a supported local volume'
                          : 'Live recording unavailable'}
                    </option>
                  ) : (
                    volumes.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.label}
                      </option>
                    ))
                  )}
                </select>
                {platform.mode === 'unix' && (
                  <p className="mt-1.5 text-xs" style={{color: 'var(--dim)'}}>
                    Choosing a folder here selects its local volume only. Watching a folder below is
                    a separate opt-in.
                  </p>
                )}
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

              <div className="pt-2 border-t" style={{borderColor: 'var(--border)'}}>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm font-medium">Watch folders (optional)</span>
                  <button
                    type="button"
                    onClick={() => void handleAddFolder()}
                    disabled={volumes.length === 0 || watchedFolders.length >= MAX_FOLDERS}
                    className="rounded-lg border px-3 py-1.5 text-xs font-medium disabled:opacity-45 cursor-pointer"
                    style={{
                      backgroundColor: 'var(--panel-alt)',
                      borderColor: 'var(--border)',
                      color: 'var(--text)',
                    }}
                  >
                    Add folder
                  </button>
                </div>
                {watchedFolders.length > 0 ? (
                  <ul className="mt-2.5 space-y-1.5">
                    {watchedFolders.map((folder, index) => {
                      const displayLabel = watchedDisplayLabels[index] ?? folder.label
                      return (
                        <li
                          key={folder.id}
                          className="flex items-center justify-between gap-2 rounded-lg border px-3 py-1.5 text-xs"
                          style={{backgroundColor: 'var(--bg)', borderColor: 'var(--border)'}}
                        >
                          <span className="truncate font-medium">{displayLabel}</span>
                          <button
                            type="button"
                            onClick={() => void handleRemoveFolder(folder.id)}
                            aria-label={`Remove ${displayLabel}`}
                            className="shrink-0 underline underline-offset-2 cursor-pointer"
                            style={{color: 'var(--muted)'}}
                          >
                            Remove
                          </button>
                        </li>
                      )
                    })}
                  </ul>
                ) : (
                  <p className="mt-1.5 text-xs" style={{color: 'var(--dim)'}}>
                    Only folder names are shown and saved (review them before sharing). No full
                    paths leave the backend.
                  </p>
                )}
              </div>

              <div className="pt-2 flex flex-wrap items-center gap-3">
                <button
                  type="button"
                  onClick={() => void handleStart()}
                  disabled={volumes.length === 0}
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
                <h1 className="text-2xl font-semibold tracking-tight">Recording on {activeVolumeLabel}</h1>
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
                  disabled={stopping && !hasFoldersInRun}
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
              className="rounded-xl border p-4"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div className="mb-3 flex items-center justify-between gap-2">
                <h2 className="text-sm font-medium" style={{color: 'var(--muted)'}}>
                  Change from start (GB)
                </h2>
                <span className="text-xs" aria-live="polite" style={{color: 'var(--dim)'}}>
                  {recordingStatusText}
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
          <section className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h1 className="text-xl font-semibold tracking-tight leading-tight">Session result</h1>
                <p className="mt-0.5 text-xs font-mono-num" style={{color: 'var(--muted)'}}>
                  {formatElapsedMs(resultView.timeline.at(-1)?.ms ?? 0)} duration ·{' '}
                  {resultView.timeline.length} readings
                </p>
              </div>
              <div className="flex items-center gap-2.5">
                <button
                  type="button"
                  onClick={handleNewRecording}
                  className="rounded-lg border px-3.5 py-1.5 text-sm font-medium cursor-pointer"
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
                  className="rounded-lg px-3.5 py-1.5 text-sm font-semibold disabled:opacity-45 cursor-pointer"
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
                className="rounded-lg border px-3.5 py-2 text-xs font-medium"
                style={{
                  backgroundColor: 'var(--warn-bg)',
                  borderColor: 'var(--border)',
                  color: 'var(--warn)',
                }}
              >
                Some readings are missing
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
              <div
                className="rounded-xl border px-3.5 py-2.5"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  Peak usage
                </p>
                <p
                  className="mt-0.5 text-xl font-semibold tracking-tight tabular-nums leading-tight"
                  style={{color: 'var(--accent)'}}
                >
                  {formatUsageGb(resultView.peak)}
                </p>
                <p className="mt-0.5 text-xs font-mono-num" style={{color: 'var(--dim)'}}>
                  at {formatElapsedMs(resultView.peakAtMs)}
                </p>
              </div>

              <div
                className="rounded-xl border px-3.5 py-2.5"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  Returned
                </p>
                <p className="mt-0.5 text-xl font-semibold tracking-tight tabular-nums leading-tight">
                  {formatReturned(resultView.returned)}
                </p>
                <p className="mt-0.5 text-xs" style={{color: 'var(--dim)'}}>
                  From lowest free point
                </p>
              </div>

              <div
                className="rounded-xl border px-3.5 py-2.5"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  {stillUsed.label}
                </p>
                <p className="mt-0.5 text-xl font-semibold tracking-tight tabular-nums leading-tight">
                  {stillUsed.value}
                </p>
                <p className="mt-0.5 text-xs" style={{color: 'var(--dim)'}}>
                  {stillUsed.moreFree ? 'Compared with start' : 'Change at finish'}
                </p>
              </div>
            </div>

            <div
              className="rounded-xl border px-3.5 py-2.5"
              style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
            >
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <h2 className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                  Change from start (GB)
                </h2>
                <span className="text-xs" style={{color: 'var(--dim)'}}>
                  {resultView.scanIntervals.length > 0
                    ? 'Shaded bands show folder scan intervals'
                    : 'Decimal GB (1 GB = 1,000,000,000 bytes)'}
                </span>
              </div>
              <SpaceChart
                points={resultChartPoints}
                peak={{ms: resultView.peakAtMs, bytes: resultView.peak}}
                scanIntervals={resultView.scanIntervals}
                isDark={isDark}
                reducedMotion={reducedMotion}
                ariaLabel="Session chart showing disk space change from baseline in decimal gigabytes"
              />
            </div>

            {(resultView.version === 2 || resultView.version === 3) &&
              resultView.folders.length > 0 && (
              <div
                className="rounded-xl border overflow-hidden"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                <div
                  className="px-3.5 py-1.5 border-b flex items-center justify-between gap-2"
                  style={{borderColor: 'var(--border)'}}
                >
                  <h2 className="text-xs font-medium">What grew</h2>
                  <span className="text-[11px]" style={{color: 'var(--dim)'}}>
                    {resultView.version === 3
                      ? 'Allocated file sizes (deduplicated)'
                      : 'Logical file sizes (legacy v2)'}
                  </span>
                </div>
                <table className="w-full text-xs border-collapse">
                  <thead>
                    <tr
                      className="text-left text-[11px] border-b"
                      style={{color: 'var(--muted)', borderColor: 'var(--border)'}}
                    >
                      <th className="py-1.5 px-3.5 font-medium">Folder</th>
                      <th className="py-1.5 px-3.5 font-medium text-right whitespace-nowrap">
                        Change at low point
                      </th>
                      <th className="py-1.5 px-3.5 font-medium text-right whitespace-nowrap">
                        Change at finish
                      </th>
                      <th className="py-1.5 px-3.5 font-medium">Coverage</th>
                    </tr>
                  </thead>
                  <tbody>
                    {resultView.folders.map((folder, index) => (
                      <tr
                        key={`${folder.label}-${index}`}
                        className="border-b"
                        style={{borderColor: 'var(--border)'}}
                      >
                        <td className="py-1.5 px-3.5 font-medium break-all max-w-[240px]">
                          {resultDisplayLabels[index] ?? folder.label}
                        </td>
                        <td className="py-1.5 px-3.5 text-right font-mono-num whitespace-nowrap">
                          {formatSignedUsageGb(folder.peakChange)}
                        </td>
                        <td className="py-1.5 px-3.5 text-right font-mono-num whitespace-nowrap">
                          {formatSignedUsageGb(folder.finalChange)}
                        </td>
                        <td className="py-1.5 px-3.5 text-[11px]" style={{color: 'var(--muted)'}}>
                          {formatFolderCoverage(folder)}
                        </td>
                      </tr>
                    ))}
                    {resultView.version === 3 && (
                      <tr className="border-b" style={{borderColor: 'var(--border)'}}>
                        <td className="py-1.5 px-3.5 font-medium whitespace-nowrap">
                          Watched total (deduplicated)
                        </td>
                        <td
                          className="py-1.5 px-3.5 text-right font-mono-num"
                          style={{color: 'var(--dim)'}}
                        >
                          —
                        </td>
                        <td className="py-1.5 px-3.5 text-right font-mono-num whitespace-nowrap">
                          {formatSignedUsageGb(resultView.watchedFinalChange)}
                        </td>
                        <td className="py-1.5 px-3.5 text-[11px]" style={{color: 'var(--dim)'}}>
                          Shared hard links counted once across folders
                        </td>
                      </tr>
                    )}
                    <tr>
                      <td className="py-1.5 px-3.5 font-medium whitespace-nowrap">
                        Unexplained change
                      </td>
                      <td
                        className="py-1.5 px-3.5 text-right font-mono-num"
                        style={{color: 'var(--dim)'}}
                      >
                        —
                      </td>
                      <td className="py-1.5 px-3.5 text-right font-mono-num whitespace-nowrap">
                        {formatSignedUsageGb(resultView.unexplainedFinal)}
                      </td>
                      <td className="py-1.5 px-3.5 text-[11px]" style={{color: 'var(--dim)'}}>
                        {resultView.version === 3
                          ? 'Volume change minus deduplicated watched total'
                          : 'Volume change minus watched logical totals'}
                      </td>
                    </tr>
                  </tbody>
                </table>
                <p
                  className="px-3.5 py-1.5 text-[11px] border-t"
                  style={{color: 'var(--dim)', borderColor: 'var(--border)'}}
                >
                  {resultView.version === 3
                    ? 'Estimated OS-reported file allocation across each scan interval, not one instant. Rows may overlap for shared hard links; the watched total counts each file once. Sparse/compressed files, clones, snapshots, quotas, or links outside watched roots can differ from volume change. Cloud-only/dataless files are excluded. Cannot identify processes or guaranteed recoverable bytes.'
                    : 'Logical file sizes (hard links may be counted more than once) across each scan interval, not one instant. Cloud-only files are excluded.'}
                </p>
              </div>
            )}

            <p className="text-[11px]" style={{color: 'var(--dim)'}}>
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
