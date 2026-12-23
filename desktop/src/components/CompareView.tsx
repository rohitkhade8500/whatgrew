import {lazy, Suspense, useEffect, useMemo, useRef, useState} from 'react'
import {formatLocalTimestamp, getLocalTimeZone} from '../time.mjs'
import {
  computeBarPercentages,
  directionLabel,
  formatExactSignedBytes,
  formatExactUnsignedBytes,
  formatSmartSignedBytes,
  formatSmartUnsignedBytes,
  formatSpanDuration,
  type DeltaDirection,
  type SavedScopeSummaryView,
  type SnapshotComparisonView,
  type SnapshotRecordView,
} from '../snapshot.mjs'
import {
  describeMonitorStatus,
  type HistoryRange,
  type HistorySeriesView,
} from '../history.mjs'

const LazyHistoryChart = lazy(() =>
  import('./HistoryChart').then((mod) => ({default: mod.HistoryChart}))
)

export interface PendingSnapshotFolder {
  pick_id: string
  label: string
  scope_description: string
}

export interface SnapshotProgressState {
  entriesExamined: number
  elapsedMs: number
}

export interface MismatchNotice {
  scopeLabel: string
  reason: string
  newBaselinePick: PendingSnapshotFolder | null
}

export interface HistoryProtectionInfo {
  mode: 'windows_dpapi' | 'session_only'
  persistent: boolean
}

interface CompareViewProps {
  scopes: SavedScopeSummaryView[]
  selectedScopeId: string | null
  snapshots: SnapshotRecordView[]
  comparison: SnapshotComparisonView | null
  historySeries: HistorySeriesView | null
  historyRange: HistoryRange
  protectionInfo: HistoryProtectionInfo
  selectedPreviousId: number | null
  pendingConsent: PendingSnapshotFolder | null
  mismatchNotice: MismatchNotice | null
  scanning: boolean
  listenersReady?: boolean
  progress: SnapshotProgressState
  cancelledNotice: boolean
  loading: boolean
  isDark: boolean
  reducedMotion: boolean
  onSelectScope: (scopeId: string) => void
  onSelectPrevious: (previousId: number) => void
  onHistoryRangeChange: (next: HistoryRange) => void
  onPickFolder: () => void
  onConfirmConsent: (pickId: string, label: string) => void
  onCancelConsent: () => void
  onCheckAgain: (scopeId: string) => void
  onReselectFolder: (scopeId: string) => void
  onStartNewBaselineFromMismatch: (pick: PendingSnapshotFolder) => void
  onDismissMismatch: () => void
  onCancelScan: () => void
  onEnableMonitoring: (scopeId: string, retentionDays: 7 | 30) => void
  onPauseMonitoring: (scopeId: string) => void
  onResumeMonitoring: (scopeId: string) => void
  onCheckHistoryNow: (scopeId: string) => void
  onChangeRetention: (scopeId: string, retentionDays: 7 | 30) => void
  onStopMonitoring: (scopeId: string) => void
  onDeleteAutomaticHistory: (scopeId: string) => void
  onForgetScope: (scopeId: string) => void
  onDeleteAllHistory: () => void
  cleanupWarning?: string | null
  onRetryCleanup?: () => void
  onShareSummary?: () => void
  timeZone?: string
}

function FolderIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
      <path
        d="M2 4.25C2 3.56 2.56 3 3.25 3H6.2l1.3 1.5h5.25c.69 0 1.25.56 1.25 1.25v6c0 .69-.56 1.25-1.25 1.25H3.25C2.56 13 2 12.44 2 11.75v-7.5Z"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function DirectionIcon({direction}: {direction: DeltaDirection | null}) {
  if (direction === 'increased') {
    return (
      <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
        <path
          d="M8 12.5V3.5M4.5 7L8 3.5L11.5 7"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    )
  }
  if (direction === 'decreased') {
    return (
      <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
        <path
          d="M8 3.5v9M4.5 9L8 12.5L11.5 9"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    )
  }
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
      <path d="M3.5 8h9" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
    </svg>
  )
}

function failureLabel(code: string | null): string {
  switch (code) {
    case 'unreadable_entries':
      return 'Some items could not be read'
    case 'unsafe_redirect_or_placeholder':
      return 'Unsafe directory or cloud placeholder'
    case 'depth_limit':
      return 'Maximum folder depth reached'
    case 'budget_exhausted':
      return 'Scan safety limit reached'
    case 'identity_limit':
      return 'Too many hard-linked files'
    case 'inconsistent_hard_link':
      return 'Hard-link allocation changed during scan'
    case 'overflow':
      return 'Reported size exceeded numeric limits'
    case 'root_missing_or_changed':
      return 'Folder moved or became unavailable'
    default:
      return 'Coverage incomplete'
  }
}

function formatShortElapsed(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000))
  const m = Math.floor(secs / 60)
  const s = secs % 60
  return `${m}:${String(s).padStart(2, '0')}`
}

function volumeUsedFromSnapshot(snap: SnapshotRecordView): bigint | null {
  if (snap.volumeAvailableBytes === null || snap.volumeTotalBytes === null) return null
  if (snap.volumeTotalBytes < snap.volumeAvailableBytes) return null
  return snap.volumeTotalBytes - snap.volumeAvailableBytes
}

export function CompareView({
  scopes,
  selectedScopeId,
  snapshots,
  comparison,
  historySeries,
  historyRange,
  protectionInfo,
  selectedPreviousId,
  pendingConsent,
  mismatchNotice,
  scanning,
  listenersReady = true,
  progress,
  cancelledNotice,
  loading,
  isDark,
  reducedMotion,
  onSelectScope,
  onSelectPrevious,
  onHistoryRangeChange,
  onPickFolder,
  onConfirmConsent,
  onCancelConsent,
  onCheckAgain,
  onReselectFolder,
  onStartNewBaselineFromMismatch,
  onDismissMismatch,
  onCancelScan,
  onEnableMonitoring,
  onPauseMonitoring,
  onResumeMonitoring,
  onCheckHistoryNow,
  onChangeRetention,
  onStopMonitoring,
  onDeleteAutomaticHistory,
  onForgetScope,
  onDeleteAllHistory,
  cleanupWarning = null,
  onRetryCleanup,
  onShareSummary,
  timeZone,
}: CompareViewProps) {
  const tz = useMemo(() => timeZone || getLocalTimeZone(), [timeZone])
  const [labelDraft, setLabelDraft] = useState<string>('')
  const [labelError, setLabelError] = useState<string | null>(null)
  const [manageOpen, setManageOpen] = useState<boolean>(false)
  const [autoConsentOpen, setAutoConsentOpen] = useState<boolean>(false)
  const [retentionChoice, setRetentionChoice] = useState<7 | 30>(30)
  const [confirmDelete, setConfirmDelete] = useState<'scope' | 'auto' | 'all' | null>(null)

  const consentDialogRef = useRef<HTMLDialogElement | null>(null)
  const autoDialogRef = useRef<HTMLDialogElement | null>(null)
  const confirmDialogRef = useRef<HTMLDialogElement | null>(null)

  useEffect(() => {
    const dialog = consentDialogRef.current
    if (!dialog) return
    if (pendingConsent) {
      setLabelDraft(pendingConsent.label.slice(0, 64))
      setLabelError(null)
      if (!dialog.open) dialog.showModal()
    } else if (dialog.open) {
      dialog.close()
    }
  }, [pendingConsent])

  useEffect(() => {
    const dialog = autoDialogRef.current
    if (!dialog) return
    if (autoConsentOpen) {
      if (!dialog.open) dialog.showModal()
    } else if (dialog.open) {
      dialog.close()
    }
  }, [autoConsentOpen])

  useEffect(() => {
    const dialog = confirmDialogRef.current
    if (!dialog) return
    if (confirmDelete) {
      if (!dialog.open) dialog.showModal()
    } else if (dialog.open) {
      dialog.close()
    }
  }, [confirmDelete])

  const activeScope = useMemo(
    () => scopes.find((s) => s.scopeId === selectedScopeId) ?? scopes[0] ?? null,
    [scopes, selectedScopeId]
  )

  const monitor = activeScope?.monitor ?? null
  const monitorEnabled = Boolean(monitor && monitor.enabled && monitor.consentGranted)
  const statusInfo = useMemo(
    () => describeMonitorStatus(monitor, activeScope?.hasRetainedLocation ?? false),
    [monitor, activeScope?.hasRetainedLocation]
  )

  const latest = snapshots[0] ?? activeScope?.latestSnapshot ?? null
  const earlierOptions = useMemo(
    () => (latest ? snapshots.filter((s) => s.id !== latest.id) : []),
    [snapshots, latest]
  )

  const bars = useMemo(() => {
    if (
      !comparison?.comparable ||
      comparison.previous.allocatedBytes === null ||
      comparison.current.allocatedBytes === null
    ) {
      return null
    }
    return computeBarPercentages(
      comparison.previous.allocatedBytes,
      comparison.current.allocatedBytes
    )
  }, [comparison])

  const handleConsentSubmit = (event: React.FormEvent) => {
    event.preventDefault()
    if (!pendingConsent) return
    const cleaned = labelDraft
      .replace(/[/\\:\u0000-\u001f\u007f]/g, '')
      .trim()
      .slice(0, 64)
    if (!cleaned) {
      setLabelError('Enter a short label (1 to 64 characters).')
      return
    }
    setLabelError(null)
    onConfirmConsent(pendingConsent.pick_id, cleaned)
  }

  const handleConfirmAutoConsent = () => {
    if (!activeScope) return
    setAutoConsentOpen(false)
    onEnableMonitoring(activeScope.scopeId, retentionChoice)
  }

  const handleConfirmDestructive = () => {
    const action = confirmDelete
    setConfirmDelete(null)
    setManageOpen(false)
    if (action === 'scope' && activeScope) {
      onForgetScope(activeScope.scopeId)
    } else if (action === 'auto' && activeScope) {
      onDeleteAutomaticHistory(activeScope.scopeId)
    } else if (action === 'all') {
      onDeleteAllHistory()
    }
  }

  const deltaColor = (dir: DeltaDirection | null) => {
    if (dir === 'increased') return 'var(--warn)'
    if (dir === 'decreased') return 'var(--accent)'
    return 'var(--text)'
  }

  const toneColor = (tone: 'accent' | 'warn' | 'danger' | 'muted') => {
    if (tone === 'accent') return 'var(--accent)'
    if (tone === 'warn') return 'var(--warn)'
    if (tone === 'danger') return 'var(--danger)'
    return 'var(--muted)'
  }

  const latestVolUsed = latest ? volumeUsedFromSnapshot(latest) : null

  return (
    <section className="space-y-4 py-2" aria-labelledby="compare-heading">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="space-y-1">
          <h1
            id="compare-heading"
            className="text-2xl font-semibold tracking-tight leading-snug"
            style={{textWrap: 'balance'}}
          >
            Compare folder changes
          </h1>
          <p className="text-sm max-w-[65ch]" style={{color: 'var(--muted)'}}>
            Manual snapshots by default. Optional automatic checks run only while WhatGrew is open.
          </p>
        </div>

        {scopes.length > 0 && (
          <button
            type="button"
            onClick={onPickFolder}
            disabled={scanning || !listenersReady}
            className="wg-control wg-btn-secondary inline-flex items-center gap-2 rounded-lg px-3.5 py-2 text-sm font-medium disabled:opacity-45 cursor-pointer shrink-0"
          >
            <FolderIcon />
            <span>Save a folder snapshot</span>
          </button>
        )}
      </div>

      {cleanupWarning && (
        <div
          role="alert"
          className="rounded-xl border px-4 py-3.5 flex flex-wrap items-center justify-between gap-3"
          style={{
            backgroundColor: 'var(--warn-bg)',
            borderColor: 'var(--warn)',
          }}
        >
          <p className="text-xs max-w-[65ch]" style={{color: 'var(--text)'}}>
            {cleanupWarning}
          </p>
          {onRetryCleanup && (
            <button
              type="button"
              onClick={onRetryCleanup}
              className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer shrink-0"
            >
              Retry cleanup
            </button>
          )}
        </div>
      )}

      {mismatchNotice && (
        <div
          role="alert"
          className="rounded-xl border px-4 py-3.5 space-y-2"
          style={{
            backgroundColor: 'var(--danger-bg)',
            borderColor: 'var(--danger)',
          }}
        >
          <p className="text-sm font-semibold" style={{color: 'var(--danger)'}}>
            Selected folder does not match “{mismatchNotice.scopeLabel}”
          </p>
          <p className="text-xs max-w-[70ch]" style={{color: 'var(--text)'}}>
            {mismatchNotice.reason} Numeric comparison is suppressed so unrelated folders are never
            merged.
          </p>
          <div className="pt-1 flex flex-wrap gap-2.5">
            {mismatchNotice.newBaselinePick && (
              <button
                type="button"
                disabled={scanning || !listenersReady}
                onClick={() => {
                  if (mismatchNotice.newBaselinePick) {
                    onStartNewBaselineFromMismatch(mismatchNotice.newBaselinePick)
                  }
                }}
                className="wg-control wg-btn-primary rounded-lg px-3 py-1.5 text-xs font-semibold disabled:opacity-45 cursor-pointer"
              >
                Start a new baseline
              </button>
            )}
            <button
              type="button"
              onClick={onDismissMismatch}
              className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
            >
              Dismiss
            </button>
          </div>
        </div>
      )}

      {scanning && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-xl border px-4 py-3.5 space-y-2.5"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <p className="text-sm font-medium">Measuring complete folder snapshot…</p>
              <p className="text-xs font-mono-num" style={{color: 'var(--muted)'}}>
                {new Intl.NumberFormat().format(progress.entriesExamined)} entries examined ·{' '}
                {formatShortElapsed(progress.elapsedMs)} elapsed
              </p>
            </div>
            <button
              type="button"
              onClick={onCancelScan}
              className="wg-control wg-btn-secondary rounded-lg px-3.5 py-1.5 text-sm font-medium cursor-pointer"
            >
              Cancel
            </button>
          </div>
          <div className="wg-progress-track" aria-hidden="true">
            <div className="wg-progress-bar" />
          </div>
        </div>
      )}

      {cancelledNotice && !scanning && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-lg border px-4 py-2.5 text-sm"
          style={{
            backgroundColor: 'var(--panel)',
            borderColor: 'var(--border)',
            color: 'var(--muted)',
          }}
        >
          Snapshot cancelled. Any previous baseline remains intact.
        </div>
      )}

      {!loading && scopes.length === 0 && !scanning && (
        <div
          className="rounded-xl border px-5 py-8 text-center space-y-3"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <h2 className="text-base font-semibold">No saved folder baselines yet</h2>
          <p className="text-sm max-w-[54ch] mx-auto" style={{color: 'var(--muted)'}}>
            Choose one local folder to record its full allocated size now. Later, check again to
            measure the exact net change.
          </p>
          <div className="pt-1">
            <button
              type="button"
              onClick={onPickFolder}
              disabled={!listenersReady}
              className="wg-control wg-btn-primary inline-flex items-center gap-2 rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 cursor-pointer"
            >
              <FolderIcon />
              <span>Choose folder</span>
            </button>
          </div>
          <p className="text-xs max-w-[58ch] mx-auto" style={{color: 'var(--dim)'}}>
            No snapshot database is created until you confirm saving a baseline.
          </p>
        </div>
      )}

      {/* 1. Location selector bar */}
      {activeScope && (
        <div
          className="rounded-xl border p-4 space-y-3"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-3 min-w-0">
              {scopes.length > 1 ? (
                <div className="min-w-0">
                  <label htmlFor="saved-scope-select" className="sr-only">
                    Saved location
                  </label>
                  <select
                    id="saved-scope-select"
                    value={activeScope.scopeId}
                    disabled={scanning}
                    onChange={(e) => onSelectScope(e.target.value)}
                    className="rounded-lg border px-2.5 py-1.5 text-sm font-semibold"
                    style={{
                      backgroundColor: 'var(--bg)',
                      borderColor: 'var(--border)',
                      color: 'var(--text)',
                    }}
                  >
                    {scopes.map((s) => (
                      <option key={s.scopeId} value={s.scopeId}>
                        {s.label}
                      </option>
                    ))}
                  </select>
                </div>
              ) : (
                <h2 className="text-base font-semibold truncate">{activeScope.label}</h2>
              )}
              <span className="text-xs tabular-nums" style={{color: 'var(--dim)'}}>
                {activeScope.scopeDescription} · {activeScope.manualSnapshotCount} manual
                {activeScope.autoSnapshotCount > 0
                  ? ` · ${activeScope.autoSnapshotCount} automatic`
                  : ''}
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={scanning}
                onClick={() => setManageOpen((v) => !v)}
                aria-expanded={manageOpen}
                className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium disabled:opacity-45 cursor-pointer"
              >
                Manage snapshots
              </button>
              {activeScope.needsFolderSelection ? (
                <button
                  type="button"
                  disabled={scanning || !listenersReady}
                  onClick={() => onReselectFolder(activeScope.scopeId)}
                  className="wg-control wg-btn-primary rounded-lg px-3.5 py-1.5 text-xs font-semibold disabled:opacity-45 cursor-pointer"
                >
                  Reselect folder to check again
                </button>
              ) : (
                <button
                  type="button"
                  disabled={scanning || !listenersReady}
                  onClick={() => onCheckAgain(activeScope.scopeId)}
                  className="wg-control wg-btn-primary rounded-lg px-3.5 py-1.5 text-xs font-semibold disabled:opacity-45 cursor-pointer"
                >
                  Check again
                </button>
              )}
            </div>
          </div>

          {activeScope.needsFolderSelection && (
            <p className="text-xs" style={{color: 'var(--muted)'}}>
              Raw folder paths are not saved for manual-only locations. Reselect the folder to
              verify its identity before checking again or enabling automatic history.
            </p>
          )}
        </div>
      )}

      {/* 2–4. Baseline confirmation OR Prominent signed change comparison */}
      {activeScope && latest && !comparison && !scanning && (
        <div
          className="rounded-xl border p-4 space-y-3"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <div className="flex flex-wrap items-baseline justify-between gap-3">
            <div>
              <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                {latest.complete ? 'Baseline snapshot saved' : 'Incomplete snapshot recorded'}
              </p>
              <p className="mt-0.5 text-2xl font-semibold tracking-tight tabular-nums leading-tight">
                {latest.allocatedBytes !== null
                  ? formatSmartUnsignedBytes(latest.allocatedBytes)
                  : 'Total unavailable'}
              </p>
              <p className="mt-0.5 text-xs font-mono-num" style={{color: 'var(--dim)'}}>
                {latest.allocatedBytes !== null
                  ? `${formatExactUnsignedBytes(latest.allocatedBytes)} · `
                  : ''}
                {new Intl.NumberFormat().format(latest.fileCount)}{' '}
                {latest.fileCount === 1 ? 'file' : 'files'} ·{' '}
                {formatLocalTimestamp(latest.finishedMs, tz)}
              </p>
            </div>
            <span
              className="text-xs font-medium"
              style={{color: latest.complete ? 'var(--accent)' : 'var(--warn)'}}
            >
              {latest.complete ? 'Complete coverage' : failureLabel(latest.failureReason)}
            </span>
          </div>

          {latestVolUsed !== null && latest.volumeTotalBytes !== null && (
            <div
              className="pt-2.5 border-t text-xs flex flex-wrap items-baseline justify-between gap-2"
              style={{borderColor: 'var(--border)', color: 'var(--muted)'}}
            >
              <span>Whole volume used (independent reading)</span>
              <span className="font-mono-num">
                {formatSmartUnsignedBytes(latestVolUsed)} of{' '}
                {formatSmartUnsignedBytes(latest.volumeTotalBytes)}
              </span>
            </div>
          )}
        </div>
      )}

      {activeScope && comparison && !scanning && (
        <div className="space-y-3">
          {earlierOptions.length > 0 && (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <label
                  htmlFor="compare-prev-select"
                  className="text-xs font-medium whitespace-nowrap"
                  style={{color: 'var(--muted)'}}
                >
                  Compare latest against
                </label>
                <select
                  id="compare-prev-select"
                  value={selectedPreviousId ?? comparison.previous.id}
                  onChange={(e) => onSelectPrevious(Number(e.target.value))}
                  className="rounded-lg border px-2.5 py-1 text-xs tabular-nums"
                  style={{
                    backgroundColor: 'var(--panel)',
                    borderColor: 'var(--border)',
                    color: 'var(--text)',
                  }}
                >
                  {earlierOptions.map((snap) => (
                    <option key={snap.id} value={snap.id}>
                      {formatLocalTimestamp(snap.finishedMs, tz)} ({snap.origin}) ·{' '}
                      {snap.allocatedBytes !== null
                        ? formatSmartUnsignedBytes(snap.allocatedBytes)
                        : 'Incomplete'}
                    </option>
                  ))}
                </select>
              </div>
              <span className="inline-flex items-center gap-2.5 text-xs tabular-nums" style={{color: 'var(--dim)'}}>
                <span>Span: {formatSpanDuration(comparison.elapsedMs)}</span>
                {onShareSummary && (
                  <button
                    type="button"
                    onClick={onShareSummary}
                    className="wg-control wg-btn-secondary rounded-lg px-2.5 py-1 text-xs font-medium cursor-pointer"
                  >
                    Share summary
                  </button>
                )}
              </span>
            </div>
          )}

          {!comparison.comparable && (
            <div
              role="alert"
              className="rounded-xl border px-4 py-3.5 space-y-2"
              style={{
                backgroundColor: 'var(--danger-bg)',
                borderColor: 'var(--danger)',
              }}
            >
              <p className="text-sm font-semibold" style={{color: 'var(--danger)'}}>
                Comparison unavailable
              </p>
              <ul className="space-y-1 text-xs list-none pl-0" style={{color: 'var(--text)'}}>
                {comparison.incompatibilities.map((item) => (
                  <li key={item.code}>{item.message}</li>
                ))}
              </ul>
              <p className="text-xs" style={{color: 'var(--muted)'}}>
                Numeric deltas are hidden rather than showing a misleading comparison.
              </p>
              <div className="pt-1">
                <button
                  type="button"
                  disabled={!listenersReady}
                  onClick={onPickFolder}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                >
                  Start a new baseline
                </button>
              </div>
            </div>
          )}

          {comparison.comparable &&
            comparison.previous.allocatedBytes !== null &&
            comparison.current.allocatedBytes !== null &&
            comparison.folderDeltaBytes !== null && (
              <div
                className="rounded-xl border overflow-hidden"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                {/* Prominent measured net change lead + previous/current context */}
                <div className="px-4 py-3.5 flex flex-wrap items-center justify-between gap-4">
                  <div className="space-y-0.5">
                    <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                      Measured net change
                    </p>
                    <p
                      className="inline-flex items-center gap-1.5 text-2xl font-semibold tracking-tight tabular-nums leading-tight"
                      style={{color: deltaColor(comparison.folderDirection)}}
                    >
                      <DirectionIcon direction={comparison.folderDirection} />
                      <span>{formatSmartSignedBytes(comparison.folderDeltaBytes)}</span>
                    </p>
                    <p
                      className="flex flex-wrap items-baseline gap-x-1.5 text-xs font-mono-num"
                      style={{color: 'var(--dim)'}}
                    >
                      <span className="whitespace-nowrap">
                        {directionLabel(comparison.folderDirection)}
                      </span>
                      <span className="whitespace-nowrap">
                        {formatExactSignedBytes(comparison.folderDeltaBytes)}
                      </span>
                    </p>
                  </div>

                  <div className="flex flex-wrap items-baseline gap-6">
                    <div>
                      <p className="text-[11px]" style={{color: 'var(--muted)'}}>
                        Earlier baseline
                      </p>
                      <p className="text-base font-semibold tabular-nums">
                        {formatSmartUnsignedBytes(comparison.previous.allocatedBytes)}
                      </p>
                      <p className="text-[11px] font-mono-num" style={{color: 'var(--dim)'}}>
                        {formatLocalTimestamp(comparison.previous.finishedMs, tz)}
                      </p>
                    </div>
                    <div>
                      <p className="text-[11px]" style={{color: 'var(--muted)'}}>
                        Current snapshot
                      </p>
                      <p className="text-base font-semibold tabular-nums">
                        {formatSmartUnsignedBytes(comparison.current.allocatedBytes)}
                      </p>
                      <p className="text-[11px] font-mono-num" style={{color: 'var(--dim)'}}>
                        {formatLocalTimestamp(comparison.current.finishedMs, tz)}
                      </p>
                    </div>
                  </div>
                </div>

                {bars && (
                  <div
                    className="px-4 py-2.5 border-t space-y-2"
                    style={{borderColor: 'var(--border)', backgroundColor: 'var(--bg)'}}
                  >
                    <div className="space-y-1">
                      <div className="flex items-center justify-between text-[11px]" style={{color: 'var(--muted)'}}>
                        <span>Earlier</span>
                        <span className="font-mono-num">
                          {formatExactUnsignedBytes(comparison.previous.allocatedBytes)}
                        </span>
                      </div>
                      <div
                        className="h-2 w-full rounded-sm overflow-hidden"
                        style={{backgroundColor: 'var(--panel-alt)'}}
                      >
                        <div
                          className="h-full rounded-sm"
                          style={{
                            width: `${Math.max(bars.previousPct, comparison.previous.allocatedBytes > 0n ? 1 : 0)}%`,
                            backgroundColor: 'var(--dim)',
                          }}
                        />
                      </div>
                    </div>

                    <div className="space-y-1">
                      <div className="flex items-center justify-between text-[11px]" style={{color: 'var(--muted)'}}>
                        <span>Current</span>
                        <span className="font-mono-num">
                          {formatExactUnsignedBytes(comparison.current.allocatedBytes)}
                        </span>
                      </div>
                      <div
                        className="h-2 w-full rounded-sm overflow-hidden"
                        style={{backgroundColor: 'var(--panel-alt)'}}
                      >
                        <div
                          className="h-full rounded-sm"
                          style={{
                            width: `${Math.max(bars.currentPct, comparison.current.allocatedBytes > 0n ? 1 : 0)}%`,
                            backgroundColor: 'var(--accent)',
                          }}
                        />
                      </div>
                    </div>
                  </div>
                )}

                {comparison.volumeUsedDeltaBytes !== null && (
                  <div
                    className="px-4 py-3 border-t flex flex-wrap items-center justify-between gap-3"
                    style={{borderColor: 'var(--border)'}}
                  >
                    <div className="space-y-0.5">
                      <p className="text-xs font-medium">Volume-wide change (separate reading)</p>
                      <p className="text-[11px] max-w-[60ch]" style={{color: 'var(--dim)'}}>
                        Measured independently across the whole volume. Other apps and files can
                        cause it to rise or fall differently from this folder.
                      </p>
                    </div>
                    <div className="text-right shrink-0">
                      <p
                        className="inline-flex items-center gap-1 text-sm font-semibold tabular-nums"
                        style={{color: deltaColor(comparison.volumeDirection)}}
                      >
                        <DirectionIcon direction={comparison.volumeDirection} />
                        <span>{formatSmartSignedBytes(comparison.volumeUsedDeltaBytes)}</span>
                      </p>
                      <p className="text-[11px] font-mono-num" style={{color: 'var(--dim)'}}>
                        {directionLabel(comparison.volumeDirection)}{' '}
                        {formatExactSignedBytes(comparison.volumeUsedDeltaBytes)}
                      </p>
                    </div>
                  </div>
                )}

                <div
                  className="px-4 py-2 border-t text-[11px] space-y-0.5"
                  style={{borderColor: 'var(--border)', color: 'var(--dim)'}}
                >
                  <p>
                    Complete all-files comparison using{' '}
                    <span translate="no">{comparison.current.allocationMetric}</span> (hard links
                    counted once inside this folder). Does not attribute changes to specific apps or
                    processes.
                  </p>
                  {comparison.cloudOnlyChanged && (
                    <p style={{color: 'var(--warn)'}}>
                      Cloud-only placeholder count changed between snapshots (placeholders are
                      excluded from allocated totals).
                    </p>
                  )}
                  {comparison.clockMovedBackwards && (
                    <p style={{color: 'var(--warn)'}}>
                      System clock moved backwards between these two snapshots.
                    </p>
                  )}
                </div>
              </div>
            )}
        </div>
      )}

      {/* 5–6. Interactive storage history chart (lazy-loaded ECharts) */}
      {activeScope && historySeries && !scanning && (
        <Suspense
          fallback={
            <div
              className="rounded-xl border h-48 flex items-center justify-center text-xs"
              style={{
                backgroundColor: 'var(--panel)',
                borderColor: 'var(--border)',
                color: 'var(--muted)',
              }}
            >
              Loading storage timeline…
            </div>
          }
        >
          <LazyHistoryChart
            history={historySeries}
            range={historyRange}
            onRangeChange={onHistoryRangeChange}
            isDark={isDark}
            reducedMotion={reducedMotion}
            timeZone={tz}
          />
        </Suspense>
      )}

      {/* 7. Automatic history monitoring controls */}
      {activeScope && (
        <div
          className="rounded-xl border p-4 space-y-3"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="space-y-0.5 min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-semibold">Automatic history</h3>
                <span
                  className="text-xs font-medium"
                  style={{color: toneColor(statusInfo.tone)}}
                >
                  {statusInfo.label}
                </span>
              </div>
              <p className="text-xs max-w-[65ch]" style={{color: 'var(--muted)'}}>
                {statusInfo.detail}
              </p>
              {monitorEnabled && (
                <p className="text-[11px] tabular-nums" style={{color: 'var(--dim)'}}>
                  Last folder check:{' '}
                  {monitor?.lastFolderRunMs
                    ? formatLocalTimestamp(monitor.lastFolderRunMs, tz)
                    : 'Not yet'}
                  {monitor?.nextFolderDueMs && !monitor.paused
                    ? ` · Next: ${formatLocalTimestamp(monitor.nextFolderDueMs, tz)}`
                    : ''}
                  {' · '}Retention: {monitor?.retentionDays ?? 30} days
                </p>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              {!monitorEnabled ? (
                <button
                  type="button"
                  disabled={scanning || !listenersReady}
                  onClick={() => {
                    if (activeScope.needsFolderSelection) {
                      onReselectFolder(activeScope.scopeId)
                    } else {
                      setRetentionChoice(30)
                      setAutoConsentOpen(true)
                    }
                  }}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium disabled:opacity-45 cursor-pointer"
                >
                  {activeScope.needsFolderSelection
                    ? 'Reselect to enable automatic history'
                    : 'Enable automatic history'}
                </button>
              ) : (
                <>
                  {activeScope.hasRetainedLocation ? (
                    <>
                      <button
                        type="button"
                        disabled={scanning || !listenersReady}
                        onClick={() => onCheckHistoryNow(activeScope.scopeId)}
                        className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                      >
                        Check now
                      </button>
                      {monitor?.paused ? (
                        <button
                          type="button"
                          onClick={() => onResumeMonitoring(activeScope.scopeId)}
                          className="wg-control wg-btn-primary rounded-lg px-3 py-1.5 text-xs font-semibold cursor-pointer"
                        >
                          Resume
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => onPauseMonitoring(activeScope.scopeId)}
                          className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                        >
                          Pause
                        </button>
                      )}
                    </>
                  ) : (
                    <button
                      type="button"
                      onClick={() => onReselectFolder(activeScope.scopeId)}
                      className="wg-control wg-btn-primary rounded-lg px-3 py-1.5 text-xs font-semibold cursor-pointer"
                    >
                      Reselect folder
                    </button>
                  )}
                  <label htmlFor="auto-retention-select" className="sr-only">
                    Automatic history retention
                  </label>
                  <select
                    id="auto-retention-select"
                    value={monitor?.retentionDays ?? 30}
                    onChange={(e) =>
                      onChangeRetention(
                        activeScope.scopeId,
                        Number(e.target.value) === 7 ? 7 : 30
                      )
                    }
                    className="rounded-lg border px-2 py-1 text-xs"
                    style={{
                      backgroundColor: 'var(--bg)',
                      borderColor: 'var(--border)',
                      color: 'var(--text)',
                    }}
                  >
                    <option value={7}>Keep 7 days</option>
                    <option value={30}>Keep 30 days</option>
                  </select>
                  <button
                    type="button"
                    onClick={() => onStopMonitoring(activeScope.scopeId)}
                    className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                  >
                    Stop monitoring
                  </button>
                </>
              )}
            </div>
          </div>

          {/* 8. Manage snapshots & privacy */}
          {manageOpen && (
            <div
              className="pt-3 border-t flex flex-wrap items-center justify-between gap-3"
              style={{borderColor: 'var(--border)'}}
            >
              <p className="text-xs max-w-[56ch]" style={{color: 'var(--dim)'}}>
                Deleting history removes saved totals only. Files on disk and exported session
                files are untouched. Manual baselines are kept separate from automatic history.
              </p>
              <div className="flex flex-wrap items-center gap-2">
                {activeScope.autoSnapshotCount > 0 && (
                  <button
                    type="button"
                    disabled={scanning}
                    onClick={() => setConfirmDelete('auto')}
                    className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                  >
                    Delete automatic history
                  </button>
                )}
                <button
                  type="button"
                  disabled={scanning}
                  onClick={() => setConfirmDelete('scope')}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                >
                  Forget location
                </button>
                <button
                  type="button"
                  disabled={scanning}
                  onClick={() => setConfirmDelete('all')}
                  className="wg-control rounded-lg border px-3 py-1.5 text-xs font-semibold cursor-pointer"
                  style={{
                    backgroundColor: 'var(--danger-bg)',
                    borderColor: 'var(--danger)',
                    color: 'var(--danger)',
                  }}
                >
                  Delete all history
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Manual baseline consent dialog */}
      <dialog
        ref={consentDialogRef}
        aria-labelledby="consent-title"
        onCancel={(e) => {
          e.preventDefault()
          onCancelConsent()
        }}
        className="m-auto w-full max-w-md rounded-xl border p-6 space-y-4"
        style={{
          backgroundColor: 'var(--panel)',
          borderColor: 'var(--border)',
          color: 'var(--text)',
        }}
      >
        <form onSubmit={handleConsentSubmit} className="space-y-4">
          <div className="space-y-1">
            <h2 id="consent-title" className="text-base font-semibold">
              Save a folder baseline?
            </h2>
            <p className="text-xs" style={{color: 'var(--muted)'}}>
              WhatGrew will measure all files in this folder right now (not just recent results) so
              future manual checks can measure net change.
            </p>
          </div>

          <div className="space-y-1.5">
            <label htmlFor="snapshot-label-input" className="block text-xs font-medium">
              Short folder label
            </label>
            <input
              id="snapshot-label-input"
              name="snapshot-label"
              type="text"
              autoComplete="off"
              spellCheck={false}
              maxLength={64}
              value={labelDraft}
              onChange={(e) => {
                setLabelDraft(e.target.value)
                setLabelError(null)
              }}
              aria-invalid={Boolean(labelError)}
              className="w-full rounded-lg border px-3 py-2 text-sm"
              style={{
                backgroundColor: 'var(--bg)',
                borderColor: 'var(--border)',
                color: 'var(--text)',
              }}
            />
            {labelError && (
              <p role="alert" className="text-xs" style={{color: 'var(--danger)'}}>
                {labelError}
              </p>
            )}
          </div>

          <div
            className="rounded-lg border p-3 text-xs space-y-1.5"
            style={{
              backgroundColor: 'var(--bg)',
              borderColor: 'var(--border)',
              color: 'var(--muted)',
            }}
          >
            <p className="font-medium" style={{color: 'var(--text)'}}>
              What is saved locally
            </p>
            <ul className="space-y-1 list-none pl-0">
              <li>Saved: your label, date, coverage, allocated total, volume space, salted IDs.</li>
              <li>Not saved: full folder paths, file names, file lists, or file contents.</li>
              <li>Manual snapshots stay separate from optional automatic history.</li>
              <li>Location labels and timing can still reveal personal habits.</li>
            </ul>
          </div>

          <div className="flex justify-end gap-2.5 pt-1">
            <button
              type="button"
              onClick={onCancelConsent}
              className="wg-control wg-btn-secondary rounded-lg px-3.5 py-2 text-sm font-medium cursor-pointer"
            >
              Cancel
            </button>
            <button
              type="submit"
              className="wg-control wg-btn-primary rounded-lg px-4 py-2 text-sm font-semibold cursor-pointer"
            >
              Save snapshot
            </button>
          </div>
        </form>
      </dialog>

      {/* Separate explicit consent dialog for automatic history */}
      <dialog
        ref={autoDialogRef}
        aria-labelledby="auto-consent-title"
        onCancel={(e) => {
          e.preventDefault()
          setAutoConsentOpen(false)
        }}
        className="m-auto w-full max-w-md rounded-xl border p-6 space-y-4"
        style={{
          backgroundColor: 'var(--panel)',
          borderColor: 'var(--border)',
          color: 'var(--text)',
        }}
      >
        <div className="space-y-2">
          <h2 id="auto-consent-title" className="text-base font-semibold">
            Remember this folder and check its storage while WhatGrew is open.
          </h2>
          <p className="text-xs" style={{color: 'var(--muted)'}}>
            Folder sizes are checked every 6 hours. Drive space is checked every 5 minutes.
            Everything stays on this computer.
          </p>
          <p className="text-xs" style={{color: 'var(--muted)'}}>
            Closing WhatGrew stops automatic checks.
          </p>
        </div>

        <fieldset className="space-y-1.5">
          <legend className="text-xs font-medium">Keep automatic history for</legend>
          <div className="flex gap-4 text-xs">
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="radio"
                name="auto-retention"
                checked={retentionChoice === 7}
                onChange={() => setRetentionChoice(7)}
              />
              <span>7 days</span>
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="radio"
                name="auto-retention"
                checked={retentionChoice === 30}
                onChange={() => setRetentionChoice(30)}
              />
              <span>30 days (recommended)</span>
            </label>
          </div>
        </fieldset>

        <div
          className="rounded-lg border p-3 text-xs space-y-1"
          style={{
            backgroundColor: 'var(--bg)',
            borderColor: 'var(--border)',
            color: 'var(--muted)',
          }}
        >
          <p className="font-medium" style={{color: 'var(--text)'}}>
            How this folder reference is stored
          </p>
          <p>
            {protectionInfo.persistent
              ? 'Stored separately from snapshot totals and protected with Windows DPAPI encryption tied to your user account. Stopping monitoring deletes this reference.'
              : 'Kept in memory for this session only on this platform. After restarting WhatGrew, you will need to reselect the folder to resume checks.'}
          </p>
          <p>
            Pause or turn off automatic history anytime. Manual baselines remain untouched unless
            you delete them.
          </p>
        </div>

        <div className="flex justify-end gap-2.5">
          <button
            type="button"
            onClick={() => setAutoConsentOpen(false)}
            className="wg-control wg-btn-secondary rounded-lg px-3.5 py-2 text-sm font-medium cursor-pointer"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={handleConfirmAutoConsent}
            className="wg-control wg-btn-primary rounded-lg px-4 py-2 text-sm font-semibold cursor-pointer"
          >
            Enable automatic history
          </button>
        </div>
      </dialog>

      {/* Destructive confirmation dialog */}
      <dialog
        ref={confirmDialogRef}
        aria-labelledby="confirm-delete-title"
        onCancel={(e) => {
          e.preventDefault()
          setConfirmDelete(null)
        }}
        className="m-auto w-full max-w-sm rounded-xl border p-6 space-y-4"
        style={{
          backgroundColor: 'var(--panel)',
          borderColor: 'var(--border)',
          color: 'var(--text)',
        }}
      >
        <div className="space-y-1.5">
          <h2 id="confirm-delete-title" className="text-base font-semibold">
            {confirmDelete === 'all'
              ? 'Delete all snapshot history?'
              : confirmDelete === 'auto'
                ? 'Delete automatic history?'
                : `Forget “${activeScope?.label ?? 'this location'}”?`}
          </h2>
          <p className="text-sm" style={{color: 'var(--muted)'}}>
            {confirmDelete === 'all'
              ? 'All saved baselines, automatic history, and remembered folder references will be removed.'
              : confirmDelete === 'auto'
                ? 'Automatic folder snapshots and drive samples will be removed. Your manual baselines will remain.'
                : 'Saved baselines and any remembered reference for this location will be removed.'}{' '}
            Your files on disk and exported sessions will not be touched.
          </p>
        </div>
        <div className="flex justify-end gap-2.5">
          <button
            type="button"
            onClick={() => setConfirmDelete(null)}
            className="wg-control wg-btn-secondary rounded-lg px-3.5 py-2 text-sm font-medium cursor-pointer"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={handleConfirmDestructive}
            className="wg-control rounded-lg px-4 py-2 text-sm font-semibold cursor-pointer"
            style={{
              backgroundColor: 'var(--danger)',
              color: isDark ? '#0c0e12' : '#ffffff',
            }}
          >
            {confirmDelete === 'scope' ? 'Forget' : 'Delete history'}
          </button>
        </div>
      </dialog>
    </section>
  )
}
