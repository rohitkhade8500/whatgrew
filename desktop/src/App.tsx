import {lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent} from 'react'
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
import {normalizeActivityResult, type ActivityView} from './activity.mjs'
import {createScanLifecycle, type ScanLifecycle} from './activity-lifecycle.mjs'
import {createSelectionGuard, type SelectionGuard} from './compare-selection.mjs'
import {
  normalizeHistorySeries,
  rangeDurationMs,
  type HistoryRange,
  type HistorySeriesView,
} from './history.mjs'
import {
  normalizeScopeSummary,
  normalizeSnapshotComparison,
  normalizeSnapshotRecord,
  type SavedScopeSummaryView,
  type SnapshotComparisonView,
  type SnapshotRecordView,
} from './snapshot.mjs'
import {formatLocalInputValue, type TimeWindowPreset} from './time.mjs'
import {
  buildComparisonReport,
  buildInvestigationReport,
  buildRecordingReport,
} from './report.mjs'
import {ShareReportDialog} from './components/ShareReportDialog'
import {
  InvestigateView,
  type ActivityScopeOption,
  type InvestigateProgressState,
  type WindowChoice,
} from './components/InvestigateView'
import {
  CompareView,
  type HistoryProtectionInfo,
  type MismatchNotice,
  type PendingSnapshotFolder,
  type SnapshotProgressState,
} from './components/CompareView'

const LazySpaceChart = lazy(() =>
  import('./components/SpaceChart').then((mod) => ({default: mod.SpaceChart}))
)

type PrimaryMode = 'investigate' | 'compare' | 'record'
type Screen = 'idle' | 'recording' | 'result'

interface SampleEvent {
  elapsed_ms: number
  available_bytes: string | null
}

interface ScanStatusEvent {
  active: boolean
  finishing: boolean
}

interface ActivityProgressEvent {
  request_id: string
  job_id: number
  entries_examined: number
  elapsed_ms: number
}

interface ActivityFailedEvent {
  request_id: string
  job_id: number
  message: string
}

interface ActivityCancelledEvent {
  request_id: string
  job_id: number
}

interface StartScanResponse {
  request_id: string
  job_id: number
  cancelled: boolean
}

interface SnapshotProgressEvent {
  request_id: string
  job_id: number
  entries_examined: number
  elapsed_ms: number
}

interface SnapshotSavedEvent {
  request_id: string
  job_id: number
  scope_id: string
  record: unknown
}

interface BindScopeResult {
  matched: boolean
  mismatch_reason: string | null
  new_baseline_pick: PendingSnapshotFolder | null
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

const DURATION_PRESETS: Array<{seconds: number; label: string}> = [
  {seconds: 30, label: '30 s'},
  {seconds: 60, label: '1 min'},
  {seconds: 300, label: '5 min'},
]

const MODE_TABS: Array<{value: PrimaryMode; label: string}> = [
  {value: 'investigate', label: 'Investigate'},
  {value: 'compare', label: 'Compare'},
  {value: 'record', label: 'Record a task'},
]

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

  // Primary navigation: default to Investigate with no scan on startup.
  const [mode, setMode] = useState<PrimaryMode>('investigate')
  const [screen, setScreen] = useState<Screen>('idle')
  const [isSampleSession, setIsSampleSession] = useState<boolean>(false)

  // Shared platform / feedback state.
  const [platform, setPlatform] = useState<PlatformInfo>({mode: 'windows', can_pick_volume: false})
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

  // Investigation state (preserved when switching idle tabs).
  const [activityScope, setActivityScope] = useState<ActivityScopeOption | null>(null)
  const [windowChoice, setWindowChoice] = useState<WindowChoice>('24h')
  const [customStart, setCustomStart] = useState<string>(() =>
    formatLocalInputValue(Date.now() - 86_400_000)
  )
  const [customEnd, setCustomEnd] = useState<string>(() => formatLocalInputValue(Date.now()))
  const [startAmbiguousPick, setStartAmbiguousPick] = useState<number | null>(null)
  const [endAmbiguousPick, setEndAmbiguousPick] = useState<number | null>(null)
  const [nowMs, setNowMs] = useState<number>(() => Date.now())
  const [scanning, setScanning] = useState<boolean>(false)
  const [listenersReady, setListenersReady] = useState<boolean>(false)
  const [activityProgress, setActivityProgress] = useState<InvestigateProgressState>({
    entriesExamined: 0,
    elapsedMs: 0,
  })
  const [activityResult, setActivityResult] = useState<ActivityView | null>(null)
  const [activityCancelled, setActivityCancelled] = useState<boolean>(false)
  const [revealError, setRevealError] = useState<string | null>(null)
  const [revealingToken, setRevealingToken] = useState<string | null>(null)

  // Manual folder snapshot state (lazy DB: zero creation before explicit consent).
  const [snapshotScopes, setSnapshotScopes] = useState<SavedScopeSummaryView[]>([])
  const [selectedScopeId, setSelectedScopeId] = useState<string | null>(null)
  const [scopeSnapshots, setScopeSnapshots] = useState<SnapshotRecordView[]>([])
  const [scopeComparison, setScopeComparison] = useState<SnapshotComparisonView | null>(null)
  const [selectedPreviousId, setSelectedPreviousId] = useState<number | null>(null)
  const [pendingConsent, setPendingConsent] = useState<PendingSnapshotFolder | null>(null)
  const [mismatchNotice, setMismatchNotice] = useState<MismatchNotice | null>(null)
  const [snapshotScanning, setSnapshotScanning] = useState<boolean>(false)
  const [snapshotProgress, setSnapshotProgress] = useState<SnapshotProgressState>({
    entriesExamined: 0,
    elapsedMs: 0,
  })
  const [snapshotCancelled, setSnapshotCancelled] = useState<boolean>(false)
  const [snapshotLoading, setSnapshotLoading] = useState<boolean>(false)
  const [historySeries, setHistorySeries] = useState<HistorySeriesView | null>(null)
  const [historyRange, setHistoryRange] = useState<HistoryRange>('7d')
  const [protectionInfo, setProtectionInfo] = useState<HistoryProtectionInfo>({
    mode: 'session_only',
    persistent: false,
  })
  const [cleanupWarning, setCleanupWarning] = useState<string | null>(null)
  const [shareKind, setShareKind] = useState<'recording' | 'investigation' | 'comparison' | null>(null)
  const [shareIncludeAttribution, setShareIncludeAttribution] = useState<boolean>(true)

  // Existing recorder state (preserved when switching idle tabs).
  const [volumes, setVolumes] = useState<VolumeOption[]>([])
  const [selectedVolumeId, setSelectedVolumeId] = useState<string>('')
  const [durationInput, setDurationInput] = useState<string>('15')
  const [watchedFolders, setWatchedFolders] = useState<PickedFolder[]>([])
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
  const activityLifecycleRef = useRef<ScanLifecycle | null>(null)
  const snapshotLifecycleRef = useRef<ScanLifecycle | null>(null)
  const compareGuardRef = useRef<SelectionGuard | null>(null)
  const selectedScopeIdRef = useRef<string | null>(null)
  const historyRangeRef = useRef<HistoryRange>('7d')
  const refreshSnapshotScopesRef = useRef<(focusScopeId?: string | null) => Promise<void>>(
    async () => {}
  )
  const discardDialogRef = useRef<HTMLDialogElement | null>(null)

  useEffect(() => {
    selectedScopeIdRef.current = selectedScopeId
  }, [selectedScopeId])

  useEffect(() => {
    historyRangeRef.current = historyRange
  }, [historyRange])
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([])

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

  useEffect(() => {
    if (windowChoice === 'custom' || scanning) return
    setNowMs(Date.now())
  }, [windowChoice, scanning])

  const cancelActiveInvestigation = useCallback(async () => {
    const requestId = activityLifecycleRef.current?.cancelActive() ?? null
    setScanning(false)
    setActivityProgress({entriesExamined: 0, elapsedMs: 0})
    try {
      await invoke('cancel_activity_scan', {requestId})
    } catch {
      // Ignore if no scan is running.
    }
  }, [])

  const cancelActiveSnapshot = useCallback(async (showNotice = false) => {
    const requestId = snapshotLifecycleRef.current?.cancelActive() ?? null
    setSnapshotScanning(false)
    setSnapshotProgress({entriesExamined: 0, elapsedMs: 0})
    if (showNotice) {
      setSnapshotCancelled(true)
    }
    try {
      await invoke('cancel_snapshot_scan', {requestId})
    } catch {
      // Ignore if no snapshot is running.
    }
  }, [])

  const loadScopeDetails = useCallback(
    async (
      scopeId: string | null,
      preferredPrevId: number | null = null,
      rangeOverride?: HistoryRange,
      parentToken?: number | null
    ) => {
      const guard = compareGuardRef.current
      const token = parentToken !== undefined ? parentToken : guard ? guard.begin() : null
      if (guard && token === null) return
      if (!scopeId) {
        if (!guard || guard.isCurrent(token)) {
          setScopeSnapshots([])
          setScopeComparison(null)
          setHistorySeries(null)
          setSelectedPreviousId(null)
        }
        return
      }
      const range = rangeOverride ?? historyRangeRef.current
      const untilMs = Date.now()
      const fromMs = untilMs - rangeDurationMs(range)
      try {
        const [rawList, rawHistory] = await Promise.all([
          invoke<unknown[]>('list_scope_snapshots', {scopeId}),
          invoke<unknown>('query_scope_history', {scopeId, fromMs, untilMs}).catch(() => null),
        ])
        if (guard && !guard.isCurrent(token)) return
        const list = Array.isArray(rawList) ? rawList.map(normalizeSnapshotRecord) : []
        setScopeSnapshots(list)
        setHistorySeries(rawHistory ? normalizeHistorySeries(rawHistory) : null)
        if (list.length >= 2) {
          const validPrev =
            preferredPrevId !== null && list.some((s, idx) => idx > 0 && s.id === preferredPrevId)
              ? preferredPrevId
              : list[1].id
          setSelectedPreviousId(validPrev)
          const rawCmp = await invoke<unknown | null>('compare_scope_snapshots', {
            scopeId,
            previousId: validPrev,
            currentId: list[0].id,
          })
          if (guard && !guard.isCurrent(token)) return
          setScopeComparison(rawCmp ? normalizeSnapshotComparison(rawCmp) : null)
        } else {
          setSelectedPreviousId(null)
          setScopeComparison(null)
        }
      } catch (err) {
        if (guard && !guard.isCurrent(token)) return
        setError(typeof err === 'string' && err ? err : 'Snapshot history could not be read')
      }
    },
    []
  )

  const refreshSnapshotScopes = useCallback(
    async (focusScopeId?: string | null) => {
      const guard = compareGuardRef.current
      const token = guard ? guard.begin() : null
      if (guard && token === null) return
      setSnapshotLoading(true)
      try {
        const [raw, prot, warn] = await Promise.all([
          invoke<unknown[]>('list_snapshot_scopes'),
          invoke<HistoryProtectionInfo>('get_history_protection_info').catch(() => null),
          invoke<string | null>('get_location_cleanup_warning').catch(() => null),
        ])
        if (guard && !guard.isCurrent(token)) return
        if (prot) setProtectionInfo(prot)
        setCleanupWarning(warn)
        const scopes = Array.isArray(raw) ? raw.map(normalizeScopeSummary) : []
        setSnapshotScopes(scopes)
        const currentSelected = selectedScopeIdRef.current
        const targetId =
          focusScopeId && scopes.some((s) => s.scopeId === focusScopeId)
            ? focusScopeId
            : currentSelected && scopes.some((s) => s.scopeId === currentSelected)
              ? currentSelected
              : scopes[0]?.scopeId ?? null
        setSelectedScopeId(targetId)
        await loadScopeDetails(targetId, null, undefined, token)
      } catch (err) {
        if (guard && !guard.isCurrent(token)) return
        setError(typeof err === 'string' && err ? err : 'Snapshot history could not be read')
      } finally {
        if (!guard || guard.isCurrent(token)) {
          setSnapshotLoading(false)
        }
      }
    },
    [loadScopeDetails]
  )

  useEffect(() => {
    refreshSnapshotScopesRef.current = refreshSnapshotScopes
  }, [refreshSnapshotScopes])

  const loadValidatedSession = useCallback((rawJson: string, isSample = false): boolean => {
    setShareKind(null)
    try {
      const parsed = JSON.parse(rawJson)
      const view = readSession(parsed)
      setResultView(view)
      setIsSampleSession(isSample)
      setMode('record')
      setScreen('result')
      setError(null)
      setNotice(null)
      return true
    } catch {
      setResultView(null)
      setIsSampleSession(false)
      setScreen('idle')
      setNotice(null)
      setError(INVALID_SESSION_MESSAGE)
      return false
    }
  }, [])

  useEffect(() => {
    const unlisteners: Array<() => void> = []
    let disposed = false
    const lifecycle = createScanLifecycle('act')
    const snapLifecycle = createScanLifecycle('snap')
    const compareGuard = createSelectionGuard()
    activityLifecycleRef.current = lifecycle
    snapshotLifecycleRef.current = snapLifecycle
    compareGuardRef.current = compareGuard
    setListenersReady(false)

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
        if (
          !payload ||
          typeof payload.active !== 'boolean' ||
          typeof payload.finishing !== 'boolean'
        ) {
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
        loadValidatedSession(event.payload, false)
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

      const unlistenActProgress = await listen<ActivityProgressEvent>(
        'activity-progress',
        (event) => {
          const p = event.payload
          if (!p || !lifecycle.acceptProgress(p.request_id)) {
            return
          }
          setActivityProgress({
            entriesExamined: Number(p.entries_examined ?? 0),
            elapsedMs: Number(p.elapsed_ms ?? 0),
          })
        }
      )

      const unlistenActFinished = await listen<unknown>('activity-finished', (event) => {
        try {
          const view = normalizeActivityResult(event.payload)
          if (!view.requestId || !lifecycle.acceptTerminal(view.requestId)) {
            return
          }
          setScanning(false)
          setActivityCancelled(false)
          setRevealError(null)
          setActivityResult(view)
        } catch {
          const rawReq =
            event.payload &&
            typeof event.payload === 'object' &&
            typeof (event.payload as {request_id?: unknown}).request_id === 'string'
              ? (event.payload as {request_id: string}).request_id
              : null
          if (!rawReq || !lifecycle.acceptTerminal(rawReq)) return
          setScanning(false)
          setError('Investigation results could not be read.')
        }
      })

      const unlistenActFailed = await listen<ActivityFailedEvent>('activity-failed', (event) => {
        const p = event.payload
        if (!p || !lifecycle.acceptTerminal(p.request_id)) {
          return
        }
        setScanning(false)
        setActivityResult(null)
        setError(typeof p.message === 'string' && p.message ? p.message : 'Investigation failed')
      })

      const unlistenActCancelled = await listen<ActivityCancelledEvent>(
        'activity-cancelled',
        (event) => {
          const p = event.payload
          if (!p || !lifecycle.acceptTerminal(p.request_id)) {
            return
          }
          setScanning(false)
          setActivityResult(null)
          setActivityCancelled(true)
        }
      )

      const unlistenSnapProgress = await listen<SnapshotProgressEvent>(
        'snapshot-progress',
        (event) => {
          const p = event.payload
          if (!p || !snapLifecycle.acceptProgress(p.request_id)) return
          setSnapshotProgress({
            entriesExamined: Number(p.entries_examined ?? 0),
            elapsedMs: Number(p.elapsed_ms ?? 0),
          })
        }
      )

      const unlistenSnapFinished = await listen<SnapshotSavedEvent>(
        'snapshot-finished',
        (event) => {
          const p = event.payload
          if (!p || !snapLifecycle.acceptTerminal(p.request_id)) return
          setSnapshotScanning(false)
          setSnapshotCancelled(false)
          setMismatchNotice(null)
          setSelectedScopeId(p.scope_id)
          void refreshSnapshotScopesRef.current(p.scope_id)
        }
      )

      const unlistenSnapFailed = await listen<ActivityFailedEvent>('snapshot-failed', (event) => {
        const p = event.payload
        if (!p || !snapLifecycle.acceptTerminal(p.request_id)) return
        setSnapshotScanning(false)
        setError(typeof p.message === 'string' && p.message ? p.message : 'Snapshot failed')
      })

      const unlistenSnapCancelled = await listen<ActivityCancelledEvent>(
        'snapshot-cancelled',
        (event) => {
          const p = event.payload
          if (!p || !snapLifecycle.acceptTerminal(p.request_id)) return
          setSnapshotScanning(false)
          setSnapshotCancelled(true)
        }
      )

      const unlistenHistoryUpdated = await listen<{scope_id: string}>(
        'history-updated',
        () => {
          void refreshSnapshotScopesRef.current(selectedScopeIdRef.current)
        }
      )

      if (disposed) {
        unlistenSample()
        unlistenScan()
        unlistenFinished()
        unlistenFailed()
        unlistenActProgress()
        unlistenActFinished()
        unlistenActFailed()
        unlistenActCancelled()
        unlistenSnapProgress()
        unlistenSnapFinished()
        unlistenSnapFailed()
        unlistenSnapCancelled()
        unlistenHistoryUpdated()
        return
      }
      unlisteners.push(
        unlistenSample,
        unlistenScan,
        unlistenFinished,
        unlistenFailed,
        unlistenActProgress,
        unlistenActFinished,
        unlistenActFailed,
        unlistenActCancelled,
        unlistenSnapProgress,
        unlistenSnapFinished,
        unlistenSnapFailed,
        unlistenSnapCancelled,
        unlistenHistoryUpdated
      )
      lifecycle.setListenersReady(true)
      snapLifecycle.setListenersReady(true)
      setListenersReady(true)
    }

    void setup()
    return () => {
      disposed = true
      compareGuard.dispose()
      const cancelledReqId = lifecycle.dispose()
      if (cancelledReqId !== null) {
        void invoke('cancel_activity_scan', {requestId: cancelledReqId}).catch(() => {})
      }
      const cancelledSnapId = snapLifecycle.dispose()
      if (cancelledSnapId !== null) {
        void invoke('cancel_snapshot_scan', {requestId: cancelledSnapId}).catch(() => {})
      }
      if (activityLifecycleRef.current === lifecycle) {
        activityLifecycleRef.current = null
      }
      if (snapshotLifecycleRef.current === snapLifecycle) {
        snapshotLifecycleRef.current = null
      }
      if (compareGuardRef.current === compareGuard) {
        compareGuardRef.current = null
      }
      for (const unlisten of unlisteners) {
        unlisten()
      }
    }
  }, [loadValidatedSession])

  const selectedVolume = useMemo(
    () => volumes.find((item) => item.id === selectedVolumeId) ?? null,
    [volumes, selectedVolumeId]
  )

  const handleSwitchMode = (nextMode: PrimaryMode) => {
    if (screen === 'recording') return
    if (nextMode === mode && screen === 'idle') return
    setShareKind(null)
    setError(null)
    setNotice(null)
    setRevealError(null)
    if (nextMode !== 'investigate' && scanning) {
      void cancelActiveInvestigation()
      setActivityCancelled(false)
    }
    if (nextMode !== 'compare' && snapshotScanning) {
      void cancelActiveSnapshot()
    }
    if (nextMode !== mode) {
      setSnapshotCancelled(false)
    }
    if (screen === 'result' && nextMode !== 'record') {
      setResultView(null)
      setIsSampleSession(false)
      setScreen('idle')
    }
    setMode(nextMode)
    if (nextMode === 'compare') {
      void refreshSnapshotScopes()
    }
  }

  const handleModeTabKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (screen === 'recording') return
    const idx = MODE_TABS.findIndex((t) => t.value === mode)
    if (idx === -1) return
    if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
      event.preventDefault()
      const delta = event.key === 'ArrowRight' ? 1 : -1
      const nextIdx = (idx + delta + MODE_TABS.length) % MODE_TABS.length
      handleSwitchMode(MODE_TABS[nextIdx].value)
      tabRefs.current[nextIdx]?.focus()
    }
  }

  const handlePickActivityFolder = async () => {
    setError(null)
    setNotice(null)
    setRevealError(null)
    setActivityCancelled(false)
    try {
      const picked = await invoke<ActivityScopeOption | null>('pick_activity_folder')
      if (!picked) return
      setActivityScope(picked)
      setActivityResult(null)
      await invoke('clear_activity_results').catch(() => {})
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Folder could not be read')
    }
  }

  const handleStartActivityScan = async (
    spec:
      | {kind: 'preset'; preset: TimeWindowPreset}
      | {kind: 'custom'; from_ms: number; until_ms: number}
  ) => {
    if (!activityScope || scanning || screen === 'recording') return
    const lifecycle = activityLifecycleRef.current
    if (!lifecycle) return
    const requestId = lifecycle.beginRequest()
    if (!requestId) return
    setError(null)
    setNotice(null)
    setRevealError(null)
    setActivityCancelled(false)
    setActivityResult(null)
    setActivityProgress({entriesExamined: 0, elapsedMs: 0})
    setNowMs(Date.now())
    setScanning(true)
    try {
      const response = await invoke<StartScanResponse>('start_activity_scan', {
        requestId,
        scopeId: activityScope.id,
        windowSpec: spec,
        limit: 50,
      })
      const handled = lifecycle.handleStartResolved(requestId, response)
      if (handled.accepted && handled.cancelled) {
        setScanning(false)
        setActivityResult(null)
        setActivityCancelled(true)
      }
    } catch (err) {
      if (!lifecycle.handleStartRejected(requestId)) {
        return
      }
      setScanning(false)
      setError(typeof err === 'string' && err ? err : 'Could not start investigation')
    }
  }

  const handleCancelActivityScan = async () => {
    await cancelActiveInvestigation()
    setActivityResult(null)
    setRevealError(null)
    setActivityCancelled(true)
  }

  const handleRevealRow = async (scanId: number, token: string) => {
    setRevealError(null)
    setRevealingToken(token)
    try {
      await invoke('reveal_activity_entry', {scanId, token})
    } catch (err) {
      setRevealError(
        typeof err === 'string' && err ? err : 'Could not open location in file manager'
      )
    } finally {
      setRevealingToken(null)
    }
  }

  const handlePickSnapshotFolder = async () => {
    setError(null)
    setNotice(null)
    setMismatchNotice(null)
    setSnapshotCancelled(false)
    try {
      const picked = await invoke<PendingSnapshotFolder | null>('pick_snapshot_folder')
      if (!picked) return
      setPendingConsent(picked)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Folder could not be read')
    }
  }

  const handleRememberFromInvestigate = async () => {
    if (!activityScope || screen === 'recording') return
    if (scanning) {
      await cancelActiveInvestigation()
    }
    setError(null)
    setNotice(null)
    setMismatchNotice(null)
    setSnapshotCancelled(false)
    try {
      const staged = await invoke<PendingSnapshotFolder>('seed_snapshot_from_activity', {
        scopeId: activityScope.id,
      })
      setMode('compare')
      setPendingConsent(staged)
      void refreshSnapshotScopes()
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Selected folder is no longer available')
    }
  }

  const startSnapshotRequest = async (
    target:
      | {kind: 'new_scope'; pick_id: string; label: string; consented: boolean}
      | {kind: 'existing_scope'; scope_id: string}
  ) => {
    if (snapshotScanning || scanning || screen === 'recording') return
    const snapLifecycle = snapshotLifecycleRef.current
    if (!snapLifecycle) return
    const requestId = snapLifecycle.beginRequest()
    if (!requestId) return
    setError(null)
    setNotice(null)
    setSnapshotCancelled(false)
    setSnapshotProgress({entriesExamined: 0, elapsedMs: 0})
    setSnapshotScanning(true)
    try {
      const response = await invoke<StartScanResponse>('start_snapshot_scan', {
        requestId,
        target,
      })
      const handled = snapLifecycle.handleStartResolved(requestId, response)
      if (handled.accepted && handled.cancelled) {
        setSnapshotScanning(false)
        setSnapshotCancelled(true)
      }
    } catch (err) {
      if (!snapLifecycle.handleStartRejected(requestId)) return
      setSnapshotScanning(false)
      setError(typeof err === 'string' && err ? err : 'Could not start snapshot')
    }
  }

  const handleConfirmSnapshotConsent = async (pickId: string, label: string) => {
    setPendingConsent(null)
    await startSnapshotRequest({kind: 'new_scope', pick_id: pickId, label, consented: true})
  }

  const handleCheckSnapshotAgain = async (scopeId: string) => {
    await startSnapshotRequest({kind: 'existing_scope', scope_id: scopeId})
  }

  const handleReselectSnapshotFolder = async (scopeId: string) => {
    setError(null)
    setNotice(null)
    setMismatchNotice(null)
    const scope = snapshotScopes.find((s) => s.scopeId === scopeId)
    try {
      const res = await invoke<BindScopeResult | null>('bind_snapshot_folder', {scopeId})
      if (!res) return
      if (res.matched) {
        setSnapshotScopes((prev) =>
          prev.map((s) => (s.scopeId === scopeId ? {...s, needsFolderSelection: false} : s))
        )
        setNotice('Folder identity verified. Ready to check again.')
      } else {
        setMismatchNotice({
          scopeLabel: scope?.label ?? 'saved location',
          reason: res.mismatch_reason ?? 'The selected folder does not match the saved baseline.',
          newBaselinePick: res.new_baseline_pick,
        })
      }
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Folder could not be read')
    }
  }

  const handleSelectSnapshotScope = (scopeId: string) => {
    setSelectedScopeId(scopeId)
    setMismatchNotice(null)
    setSnapshotCancelled(false)
    void loadScopeDetails(scopeId)
  }

  const handleSelectSnapshotPrevious = (previousId: number) => {
    if (!selectedScopeId) return
    setSelectedPreviousId(previousId)
    void loadScopeDetails(selectedScopeId, previousId)
  }

  const handleHistoryRangeChange = (nextRange: HistoryRange) => {
    setHistoryRange(nextRange)
    if (selectedScopeId) {
      void loadScopeDetails(selectedScopeId, selectedPreviousId, nextRange)
    }
  }

  const handleEnableMonitoring = async (scopeId: string, retentionDays: 7 | 30) => {
    setError(null)
    setNotice(null)
    try {
      await invoke('enable_automatic_history', {scopeId, retentionDays, consented: true})
      setNotice('Automatic history enabled while WhatGrew is open.')
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not enable automatic history')
    }
  }

  const handlePauseMonitoring = async (scopeId: string) => {
    setError(null)
    try {
      await invoke('set_history_paused', {scopeId, paused: true})
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not pause automatic history')
    }
  }

  const handleResumeMonitoring = async (scopeId: string) => {
    setError(null)
    try {
      await invoke('set_history_paused', {scopeId, paused: false})
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not resume automatic history')
    }
  }

  const handleCheckHistoryNow = async (scopeId: string) => {
    setError(null)
    try {
      await invoke('check_history_now', {scopeId})
      setNotice('Automatic check queued.')
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not start automatic check')
    }
  }

  const handleChangeRetention = async (scopeId: string, retentionDays: 7 | 30) => {
    setError(null)
    try {
      await invoke('set_history_retention', {scopeId, retentionDays})
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not update retention')
    }
  }

  const handleStopMonitoring = async (scopeId: string) => {
    setError(null)
    setNotice(null)
    try {
      await invoke('stop_automatic_history', {scopeId})
      setNotice('Automatic history stopped. Manual baselines were kept.')
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not stop automatic history')
      await refreshSnapshotScopes(scopeId)
    }
  }

  const handleRetryCleanup = async () => {
    setError(null)
    setNotice(null)
    try {
      await invoke('retry_location_cleanup')
      setCleanupWarning(null)
      setNotice('Saved folder reference cleanup completed.')
      await refreshSnapshotScopes(selectedScopeIdRef.current)
    } catch (err) {
      setCleanupWarning(typeof err === 'string' && err ? err : 'Cleanup could not complete yet.')
    }
  }

  const handleDeleteAutomaticHistory = async (scopeId: string) => {
    compareGuardRef.current?.invalidate()
    setError(null)
    setNotice(null)
    try {
      await invoke('delete_automatic_history', {scopeId})
      setNotice('Automatic history deleted. Manual baselines were kept.')
      await refreshSnapshotScopes(scopeId)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not delete automatic history')
    }
  }

  const handleForgetSnapshotScope = async (scopeId: string) => {
    compareGuardRef.current?.invalidate()
    setError(null)
    setNotice(null)
    try {
      await invoke('forget_snapshot_scope', {scopeId})
      setMismatchNotice(null)
      setHistorySeries(null)
      setNotice('Location forgotten. Files on disk were not touched.')
      await refreshSnapshotScopes(null)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not forget saved location')
      await refreshSnapshotScopes(null)
    }
  }

  const handleDeleteAllSnapshotHistory = async () => {
    compareGuardRef.current?.invalidate()
    setError(null)
    setNotice(null)
    try {
      await invoke('delete_all_snapshot_history')
      setMismatchNotice(null)
      setSnapshotScopes([])
      setSelectedScopeId(null)
      setScopeSnapshots([])
      setScopeComparison(null)
      setHistorySeries(null)
      setSelectedPreviousId(null)
      setSnapshotLoading(false)
      setNotice('Snapshot history deleted. Files on disk were not touched.')
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Could not delete snapshot history')
      await refreshSnapshotScopes(null)
    }
  }

  const handleTrySample = async () => {
    if (screen === 'recording') return
    if (scanning) {
      await cancelActiveInvestigation()
    }
    if (snapshotScanning) {
      await cancelActiveSnapshot()
    }
    setError(null)
    setNotice(null)
    try {
      const json = await invoke<string>('open_sample_session')
      loadValidatedSession(json, true)
    } catch (err) {
      setError(typeof err === 'string' && err ? err : 'Sample session could not be loaded')
    }
  }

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
      setError(
        typeof err === 'string' && err
          ? err
          : 'Target filesystem is not supported for local recording'
      )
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
    if (scanning || snapshotScanning) {
      setError('Another scan or recording is already running')
      return
    }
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
    setIsSampleSession(false)
    isRecordingRef.current = true
    setMode('record')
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
    if (screen === 'recording') return
    if (scanning) {
      await cancelActiveInvestigation()
    }
    if (snapshotScanning) {
      await cancelActiveSnapshot()
    }
    setError(null)
    setNotice(null)
    try {
      const json = await invoke<string | null>('open_session')
      if (json === null) {
        return
      }
      loadValidatedSession(json, false)
    } catch {
      setResultView(null)
      setIsSampleSession(false)
      setScreen('idle')
      setError(INVALID_SESSION_MESSAGE)
    }
  }

  const handleSaveSession = async () => {
    if (!resultView || saving || isSampleSession) return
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
    setShareKind(null)
    setResultView(null)
    setIsSampleSession(false)
    setError(null)
    setNotice(null)
    setMode('record')
    setScreen('idle')
    void refreshVolumes()
  }

  const handleBackToInvestigate = () => {
    setShareKind(null)
    setResultView(null)
    setIsSampleSession(false)
    setError(null)
    setNotice(null)
    setMode('investigate')
    setScreen('idle')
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

  const shareReportMeta = useMemo(() => {
    if (shareKind === 'recording' && resultView) {
      return {
        title: 'Share task recording summary',
        showSessionPrivacyNote: true,
        text: buildRecordingReport(
          {
            version: resultView.version,
            timeline: resultView.timeline,
            peak: resultView.peak,
            returned: resultView.returned,
            net: resultView.net,
            incomplete: resultView.incomplete,
            hasIncompleteFolderScan: resultView.folders.some((f) => f.incomplete),
          },
          {includeAttribution: shareIncludeAttribution}
        ),
      }
    }
    if (shareKind === 'investigation' && activityResult) {
      return {
        title: 'Share investigation summary',
        showSessionPrivacyNote: false,
        text: buildInvestigationReport(activityResult, {
          includeAttribution: shareIncludeAttribution,
        }),
      }
    }
    if (shareKind === 'comparison' && scopeComparison) {
      return {
        title: 'Share folder comparison summary',
        showSessionPrivacyNote: false,
        text: buildComparisonReport(scopeComparison, {
          includeAttribution: shareIncludeAttribution,
        }),
      }
    }
    return null
  }, [shareKind, resultView, activityResult, scopeComparison, shareIncludeAttribution])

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
      <a href="#main-content" className="skip-link">
        Skip to content
      </a>

      <header
        className="flex items-center justify-between gap-2 px-3 sm:px-6 h-11 border-b shrink-0"
        style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
      >
        <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
          <AppMark />
          <span className="font-semibold tracking-tight text-sm sm:text-[15px]" translate="no">
            WhatGrew
          </span>
        </div>

        <nav aria-label="Workspace mode" className="flex items-center shrink-0">
          <div
            role="tablist"
            aria-label="WhatGrew mode"
            onKeyDown={handleModeTabKeyDown}
            className="inline-flex items-center gap-0.5 rounded-lg p-0.5"
            style={{backgroundColor: 'var(--panel-alt)'}}
          >
            {MODE_TABS.map((tab, idx) => {
              const active = mode === tab.value
              return (
                <button
                  key={tab.value}
                  ref={(el) => {
                    tabRefs.current[idx] = el
                  }}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  tabIndex={active ? 0 : -1}
                  disabled={screen === 'recording'}
                  onClick={() => handleSwitchMode(tab.value)}
                  className="wg-control wg-seg-btn rounded-md border px-2 py-1 text-xs font-medium whitespace-nowrap disabled:opacity-45 cursor-pointer"
                >
                  {tab.label}
                </button>
              )
            })}
          </div>
        </nav>

        <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
          {screen === 'recording' ? (
            <div className="flex items-center gap-2 text-xs font-medium" style={{color: 'var(--muted)'}}>
              <span
                aria-hidden="true"
                className={reducedMotion ? 'w-2 h-2 rounded-full' : 'w-2 h-2 rounded-full animate-pulse'}
                style={{backgroundColor: 'var(--accent)'}}
              />
              <span className="whitespace-nowrap">Recording {activeVolumeLabel}</span>
            </div>
          ) : (
            <>
              <button
                type="button"
                onClick={() => void handleOpenSession()}
                className="wg-control rounded-md px-2 py-1 text-xs font-medium whitespace-nowrap hover:underline underline-offset-2 cursor-pointer"
                style={{color: 'var(--muted)'}}
              >
                Open session
              </button>
              <button
                type="button"
                onClick={() => void handleTrySample()}
                className="wg-control rounded-md px-2 py-1 text-xs font-medium whitespace-nowrap hover:underline underline-offset-2 cursor-pointer"
                style={{color: 'var(--accent)'}}
              >
                Try a sample
              </button>
            </>
          )}
        </div>
      </header>

      <main id="main-content" className="flex-1 w-full max-w-4xl mx-auto px-4 sm:px-6 py-3">
        {error && (
          <div
            role="alert"
            className="mb-4 rounded-lg border px-4 py-2.5 text-sm"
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
            className="mb-4 rounded-lg border px-4 py-2.5 text-sm"
            style={{
              backgroundColor: 'var(--accent-tint)',
              borderColor: 'var(--border)',
              color: 'var(--text)',
            }}
          >
            {notice}
          </div>
        )}

        {screen === 'idle' && mode === 'investigate' && (
          <InvestigateView
            scope={activityScope}
            windowChoice={windowChoice}
            customStart={customStart}
            customEnd={customEnd}
            startAmbiguousPick={startAmbiguousPick}
            endAmbiguousPick={endAmbiguousPick}
            onWindowChoiceChange={setWindowChoice}
            onCustomStartChange={setCustomStart}
            onCustomEndChange={setCustomEnd}
            onStartAmbiguousPickChange={setStartAmbiguousPick}
            onEndAmbiguousPickChange={setEndAmbiguousPick}
            onPickFolder={() => void handlePickActivityFolder()}
            onStartScan={(spec) => void handleStartActivityScan(spec)}
            onCancelScan={() => void handleCancelActivityScan()}
            onRevealRow={(scanId, token) => void handleRevealRow(scanId, token)}
            onSwitchToRecorder={() => handleSwitchMode('record')}
            onRememberFolder={() => void handleRememberFromInvestigate()}
            onShareSummary={() => setShareKind('investigation')}
            scanning={scanning}
            listenersReady={listenersReady}
            progress={activityProgress}
            result={activityResult}
            cancelledNotice={activityCancelled}
            error={error}
            revealError={revealError}
            revealingToken={revealingToken}
            nowMs={nowMs}
          />
        )}

        {screen === 'idle' && mode === 'compare' && (
          <CompareView
            scopes={snapshotScopes}
            selectedScopeId={selectedScopeId}
            snapshots={scopeSnapshots}
            comparison={scopeComparison}
            historySeries={historySeries}
            historyRange={historyRange}
            protectionInfo={protectionInfo}
            selectedPreviousId={selectedPreviousId}
            pendingConsent={pendingConsent}
            mismatchNotice={mismatchNotice}
            scanning={snapshotScanning}
            listenersReady={listenersReady}
            progress={snapshotProgress}
            cancelledNotice={snapshotCancelled}
            loading={snapshotLoading}
            isDark={isDark}
            reducedMotion={reducedMotion}
            onSelectScope={handleSelectSnapshotScope}
            onSelectPrevious={handleSelectSnapshotPrevious}
            onHistoryRangeChange={handleHistoryRangeChange}
            onPickFolder={() => void handlePickSnapshotFolder()}
            onConfirmConsent={(pickId, label) => void handleConfirmSnapshotConsent(pickId, label)}
            onCancelConsent={() => setPendingConsent(null)}
            onCheckAgain={(scopeId) => void handleCheckSnapshotAgain(scopeId)}
            onReselectFolder={(scopeId) => void handleReselectSnapshotFolder(scopeId)}
            onStartNewBaselineFromMismatch={(pick) => {
              setMismatchNotice(null)
              setPendingConsent(pick)
            }}
            onDismissMismatch={() => setMismatchNotice(null)}
            onCancelScan={() => void cancelActiveSnapshot(true)}
            onEnableMonitoring={(scopeId, days) => void handleEnableMonitoring(scopeId, days)}
            onPauseMonitoring={(scopeId) => void handlePauseMonitoring(scopeId)}
            onResumeMonitoring={(scopeId) => void handleResumeMonitoring(scopeId)}
            onCheckHistoryNow={(scopeId) => void handleCheckHistoryNow(scopeId)}
            onChangeRetention={(scopeId, days) => void handleChangeRetention(scopeId, days)}
            onStopMonitoring={(scopeId) => void handleStopMonitoring(scopeId)}
            onDeleteAutomaticHistory={(scopeId) => void handleDeleteAutomaticHistory(scopeId)}
            onForgetScope={(scopeId) => void handleForgetSnapshotScope(scopeId)}
            onDeleteAllHistory={() => void handleDeleteAllSnapshotHistory()}
            cleanupWarning={cleanupWarning}
            onRetryCleanup={() => void handleRetryCleanup()}
            onShareSummary={() => setShareKind('comparison')}
          />
        )}

        {screen === 'idle' && mode === 'record' && (
          <section className="max-w-lg mx-auto py-4">
            <h1 className="text-2xl font-semibold tracking-tight">Record disk space change</h1>
            <p className="mt-1.5 text-sm" style={{color: 'var(--muted)'}}>
              {platform.mode === 'unsupported'
                ? 'Live recording is not supported on this platform. You can still open and inspect saved sessions.'
                : 'Reads available space on one local volume. Read-only, no network requests.'}
            </p>

            <div
              className="mt-5 rounded-xl border p-5 space-y-4"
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
                      className="wg-control wg-btn-secondary rounded-lg px-2.5 py-1 text-xs font-medium cursor-pointer"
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

              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <label htmlFor="duration-input" className="block text-sm font-medium">
                    Duration (seconds)
                  </label>
                  <div
                    role="group"
                    aria-label="Quick duration choices"
                    className="inline-flex items-center gap-0.5 rounded-lg p-0.5"
                    style={{backgroundColor: 'var(--panel-alt)'}}
                  >
                    {DURATION_PRESETS.map((preset) => {
                      const active = durationInput.trim() === String(preset.seconds)
                      return (
                        <button
                          key={preset.seconds}
                          type="button"
                          aria-pressed={active}
                          onClick={() => setDurationInput(String(preset.seconds))}
                          className="wg-control rounded-md border px-2 py-0.5 text-xs font-medium tabular-nums cursor-pointer"
                          style={
                            active
                              ? {
                                  backgroundColor: 'var(--panel)',
                                  borderColor: 'var(--border)',
                                  color: 'var(--text)',
                                }
                              : {
                                  backgroundColor: 'transparent',
                                  borderColor: 'transparent',
                                  color: 'var(--muted)',
                                }
                          }
                        >
                          {preset.label}
                        </button>
                      )
                    })}
                  </div>
                </div>
                <input
                  id="duration-input"
                  name="duration-seconds"
                  type="number"
                  inputMode="numeric"
                  autoComplete="off"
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
                <p className="text-xs" style={{color: 'var(--dim)'}}>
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
                    className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium disabled:opacity-45 cursor-pointer"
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
                  className="wg-control wg-btn-primary rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer"
                >
                  Record
                </button>
                <button
                  type="button"
                  onClick={() => void handleOpenSession()}
                  className="wg-control wg-btn-secondary rounded-lg px-4 py-2 text-sm font-medium cursor-pointer"
                >
                  Open session
                </button>
              </div>
            </div>
          </section>
        )}

        {screen === 'recording' && (
          <section className="space-y-5 py-2">
            <div className="flex flex-wrap items-end justify-between gap-4">
              <div>
                <h1 className="text-2xl font-semibold tracking-tight">
                  Recording on {activeVolumeLabel}
                </h1>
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
                  className="wg-control wg-btn-secondary rounded-lg px-4 py-2 text-sm font-medium disabled:opacity-45 cursor-pointer"
                >
                  Discard
                </button>
                <button
                  type="button"
                  onClick={() => void handleStop()}
                  disabled={stopping}
                  className="wg-control wg-btn-primary rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 cursor-pointer"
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
              <Suspense
                fallback={
                  <div
                    className="h-56 w-full flex items-center justify-center rounded-lg border text-xs"
                    style={{borderColor: 'var(--border)', color: 'var(--muted)'}}
                  >
                    Loading chart…
                  </div>
                }
              >
                <LazySpaceChart
                  points={liveChartPoints}
                  isDark={isDark}
                  reducedMotion={reducedMotion}
                  ariaLabel="Live chart showing disk space change from baseline in decimal gigabytes"
                />
              </Suspense>
            </div>
          </section>
        )}

        {screen === 'result' && resultView && stillUsed && (
          <section className="space-y-2.5 py-1">
            {isSampleSession && (
              <div
                role="status"
                className="rounded-lg border px-3.5 py-2 text-xs font-medium"
                style={{
                  backgroundColor: 'var(--accent-tint)',
                  borderColor: 'var(--border)',
                  color: 'var(--text)',
                }}
              >
                Sample session — offline example recording loaded without scanning your disk.
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h1 className="text-xl font-semibold tracking-tight leading-tight">
                  {isSampleSession ? 'Sample session' : 'Session result'}
                </h1>
                <p className="mt-0.5 text-xs font-mono-num" style={{color: 'var(--muted)'}}>
                  {formatElapsedMs(resultView.timeline.at(-1)?.ms ?? 0)} duration ·{' '}
                  {resultView.timeline.length} readings
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={() => setShareKind('recording')}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-sm font-medium cursor-pointer"
                >
                  Share summary
                </button>
                {isSampleSession ? (
                  <>
                    <button
                      type="button"
                      onClick={handleBackToInvestigate}
                      className="wg-control wg-btn-secondary rounded-lg px-3.5 py-1.5 text-sm font-medium cursor-pointer"
                    >
                      Back to Investigate
                    </button>
                    <button
                      type="button"
                      onClick={handleNewRecording}
                      className="wg-control wg-btn-primary rounded-lg px-3.5 py-1.5 text-sm font-semibold cursor-pointer"
                    >
                      Record a task
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      onClick={handleNewRecording}
                      className="wg-control wg-btn-secondary rounded-lg px-3.5 py-1.5 text-sm font-medium cursor-pointer"
                    >
                      New recording
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleSaveSession()}
                      disabled={saving}
                      className="wg-control wg-btn-primary rounded-lg px-3.5 py-1.5 text-sm font-semibold disabled:opacity-45 cursor-pointer"
                    >
                      {saving ? 'Saving…' : 'Save session'}
                    </button>
                  </>
                )}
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
              <Suspense
                fallback={
                  <div
                    className="h-56 w-full flex items-center justify-center rounded-lg border text-xs"
                    style={{borderColor: 'var(--border)', color: 'var(--muted)'}}
                  >
                    Loading chart…
                  </div>
                }
              >
                <LazySpaceChart
                  points={resultChartPoints}
                  peak={{ms: resultView.peakAtMs, bytes: resultView.peak}}
                  scanIntervals={resultView.scanIntervals}
                  isDark={isDark}
                  reducedMotion={reducedMotion}
                  ariaLabel="Session chart showing disk space change from baseline in decimal gigabytes"
                />
              </Suspense>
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
                  <div className="overflow-x-auto">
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
                  </div>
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
            className="wg-control wg-btn-secondary rounded-lg px-4 py-2 text-sm font-medium cursor-pointer"
          >
            Keep recording
          </button>
          <button
            type="button"
            onClick={() => void confirmDiscard()}
            className="wg-control rounded-lg px-4 py-2 text-sm font-semibold cursor-pointer"
            style={{
              backgroundColor: 'var(--danger)',
              color: isDark ? '#0c0e12' : '#ffffff',
            }}
          >
            Discard
          </button>
        </div>
      </dialog>
      <ShareReportDialog
        open={shareReportMeta !== null}
        title={shareReportMeta?.title ?? 'Share summary'}
        includeAttribution={shareIncludeAttribution}
        onToggleAttribution={setShareIncludeAttribution}
        reportText={shareReportMeta?.text ?? ''}
        showSessionPrivacyNote={shareReportMeta?.showSessionPrivacyNote ?? false}
        onClose={() => setShareKind(null)}
      />
    </div>
  )
}
