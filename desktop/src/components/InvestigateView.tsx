import {useMemo, useRef, useState, type KeyboardEvent} from 'react'
import {formatElapsedMs, formatUsageGb} from '../format.mjs'
import {
  formatExactBytes,
  summarizeSkipReasons,
  type ActivityRow,
  type ActivityView,
} from '../activity.mjs'
import {
  formatLocalTimestamp,
  getLocalTimeZone,
  resolveLocalDateTime,
  validateCustomWindow,
  type ResolvedDateTimeOption,
  type TimeWindowPreset,
} from '../time.mjs'

export type WindowChoice = TimeWindowPreset | 'custom'
export type ActivityFilterTab = 'all' | 'created' | 'modified'

export interface ActivityScopeOption {
  id: string
  label: string
  scope_description: string
  can_reveal: boolean
}

export interface InvestigateProgressState {
  entriesExamined: number
  elapsedMs: number
}

interface InvestigateViewProps {
  scope: ActivityScopeOption | null
  windowChoice: WindowChoice
  customStart: string
  customEnd: string
  startAmbiguousPick: number | null
  endAmbiguousPick: number | null
  onWindowChoiceChange: (next: WindowChoice) => void
  onCustomStartChange: (next: string) => void
  onCustomEndChange: (next: string) => void
  onStartAmbiguousPickChange: (next: number | null) => void
  onEndAmbiguousPickChange: (next: number | null) => void
  onPickFolder: () => void
  onStartScan: (spec: {kind: 'preset'; preset: TimeWindowPreset} | {kind: 'custom'; from_ms: number; until_ms: number}) => void
  onCancelScan: () => void
  onRevealRow: (scanId: number, token: string) => void
  onSwitchToRecorder: () => void
  onRememberFolder?: () => void
  onShareSummary?: () => void
  scanning: boolean
  listenersReady?: boolean
  progress: InvestigateProgressState
  result: ActivityView | null
  cancelledNotice: boolean
  error: string | null
  revealError: string | null
  revealingToken: string | null
  timeZone?: string
  nowMs: number
}

const WINDOW_CHOICES: Array<{value: WindowChoice; label: string}> = [
  {value: '1h', label: 'Last hour'},
  {value: '24h', label: 'Last 24 hours'},
  {value: '7d', label: 'Last 7 days'},
  {value: 'custom', label: 'Custom'},
]

const FILTER_CHOICES: Array<{value: ActivityFilterTab; label: string}> = [
  {value: 'all', label: 'All'},
  {value: 'created', label: 'Created'},
  {value: 'modified', label: 'Modified'},
]

function pickOption(
  options: ResolvedDateTimeOption[],
  pickedIndex: number | null
): ResolvedDateTimeOption | null {
  if (pickedIndex === null) return null
  return options[pickedIndex] ?? null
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

function ExternalIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
      <path
        d="M6.5 3.5h-2.5a1 1 0 0 0-1 1v7.5a1 1 0 0 0 1 1h7.5a1 1 0 0 0 1-1V9.5M9.5 3h3.5v3.5M13 3L7 9"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

export function InvestigateView({
  scope,
  windowChoice,
  customStart,
  customEnd,
  startAmbiguousPick,
  endAmbiguousPick,
  onWindowChoiceChange,
  onCustomStartChange,
  onCustomEndChange,
  onStartAmbiguousPickChange,
  onEndAmbiguousPickChange,
  onPickFolder,
  onStartScan,
  onCancelScan,
  onRevealRow,
  onSwitchToRecorder,
  onRememberFolder,
  onShareSummary,
  scanning,
  listenersReady = true,
  progress,
  result,
  cancelledNotice,
  error,
  revealError,
  revealingToken,
  timeZone,
  nowMs,
}: InvestigateViewProps) {
  const tz = useMemo(() => timeZone || getLocalTimeZone(), [timeZone])
  const [filterTab, setFilterTab] = useState<ActivityFilterTab>('all')
  const [selectedRowKey, setSelectedRowKey] = useState<string | null>(null)
  const rowRefs = useRef<Array<HTMLButtonElement | null>>([])

  const startResolved = useMemo(
    () => (windowChoice === 'custom' ? resolveLocalDateTime(customStart, tz) : null),
    [windowChoice, customStart, tz]
  )
  const endResolved = useMemo(
    () => (windowChoice === 'custom' ? resolveLocalDateTime(customEnd, tz) : null),
    [windowChoice, customEnd, tz]
  )

  const customValidation = useMemo(() => {
    if (windowChoice !== 'custom') {
      const durationMs = windowChoice === '1h' ? 3_600_000 : windowChoice === '7d' ? 604_800_000 : 86_400_000
      const matchesResult =
        !scanning && result !== null && result.untilMs - result.fromMs === durationMs
      const rangeStart = matchesResult ? result.fromMs : nowMs - durationMs
      const rangeEnd = matchesResult ? result.untilMs : nowMs
      return {
        error: null,
        spec: {kind: 'preset' as const, preset: windowChoice},
        summary: `${formatLocalTimestamp(rangeStart, tz)} to ${formatLocalTimestamp(rangeEnd, tz)} (${tz})`,
      }
    }

    let fromMs: number | null = null
    if (startResolved?.status === 'ok') {
      fromMs = startResolved.utcMs
    } else if (startResolved?.status === 'ambiguous') {
      fromMs = pickOption(startResolved.options, startAmbiguousPick)?.utcMs ?? null
      if (fromMs === null) {
        return {
          error: 'Choose which offset applies to the ambiguous start time.',
          spec: null,
          summary: null,
        }
      }
    } else if (startResolved?.status === 'nonexistent') {
      return {
        error: 'Start time does not exist due to a daylight saving transition.',
        spec: null,
        summary: null,
      }
    } else {
      return {error: 'Enter a valid start date and time.', spec: null, summary: null}
    }

    let untilMs: number | null = null
    if (endResolved?.status === 'ok') {
      untilMs = endResolved.utcMs
    } else if (endResolved?.status === 'ambiguous') {
      untilMs = pickOption(endResolved.options, endAmbiguousPick)?.utcMs ?? null
      if (untilMs === null) {
        return {
          error: 'Choose which offset applies to the ambiguous end time.',
          spec: null,
          summary: null,
        }
      }
    } else if (endResolved?.status === 'nonexistent') {
      return {
        error: 'End time does not exist due to a daylight saving transition.',
        spec: null,
        summary: null,
      }
    } else {
      return {error: 'Enter a valid end date and time.', spec: null, summary: null}
    }

    const rangeErr = validateCustomWindow(fromMs, untilMs, Date.now())
    if (rangeErr) {
      return {error: rangeErr, spec: null, summary: null}
    }
    return {
      error: null,
      spec: {kind: 'custom' as const, from_ms: fromMs, until_ms: untilMs},
      summary: `${formatLocalTimestamp(fromMs, tz)} to ${formatLocalTimestamp(untilMs, tz)} (${tz})`,
    }
  }, [windowChoice, startResolved, endResolved, startAmbiguousPick, endAmbiguousPick, nowMs, tz])

  const activeRows: ActivityRow[] = useMemo(() => {
    if (!result) return []
    if (filterTab === 'created') return result.createdRows
    if (filterTab === 'modified') return result.modifiedRows
    return result.allRows
  }, [result, filterTab])

  const totalMatchesForTab = useMemo(() => {
    if (!result) return 0
    if (filterTab === 'created') return result.createdCount
    if (filterTab === 'modified') return result.modifiedCount
    return result.createdCount + result.modifiedCount
  }, [result, filterTab])

  const selectedRow = useMemo(() => {
    if (activeRows.length === 0) return null
    return activeRows.find((r) => `${r.bucket}:${r.id}` === selectedRowKey) ?? activeRows[0]
  }, [activeRows, selectedRowKey])

  const skipItems = useMemo(() => (result ? summarizeSkipReasons(result.skips) : []), [result])

  const handleWindowKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const idx = WINDOW_CHOICES.findIndex((c) => c.value === windowChoice)
    if (idx === -1) return
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      event.preventDefault()
      onWindowChoiceChange(WINDOW_CHOICES[(idx + 1) % WINDOW_CHOICES.length].value)
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      event.preventDefault()
      onWindowChoiceChange(WINDOW_CHOICES[(idx - 1 + WINDOW_CHOICES.length) % WINDOW_CHOICES.length].value)
    }
  }

  const handleFilterKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const idx = FILTER_CHOICES.findIndex((c) => c.value === filterTab)
    if (idx === -1) return
    if (event.key === 'ArrowRight') {
      event.preventDefault()
      setFilterTab(FILTER_CHOICES[(idx + 1) % FILTER_CHOICES.length].value)
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault()
      setFilterTab(FILTER_CHOICES[(idx - 1 + FILTER_CHOICES.length) % FILTER_CHOICES.length].value)
    }
  }

  const handleRowKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      const next = Math.min(index + 1, activeRows.length - 1)
      rowRefs.current[next]?.focus()
      const r = activeRows[next]
      if (r) setSelectedRowKey(`${r.bucket}:${r.id}`)
    } else if (event.key === 'ArrowUp') {
      event.preventDefault()
      const prev = Math.max(index - 1, 0)
      rowRefs.current[prev]?.focus()
      const r = activeRows[prev]
      if (r) setSelectedRowKey(`${r.bucket}:${r.id}`)
    } else if (event.key === 'Home') {
      event.preventDefault()
      rowRefs.current[0]?.focus()
      const r = activeRows[0]
      if (r) setSelectedRowKey(`${r.bucket}:${r.id}`)
    } else if (event.key === 'End') {
      event.preventDefault()
      const last = activeRows.length - 1
      rowRefs.current[last]?.focus()
      const r = activeRows[last]
      if (r) setSelectedRowKey(`${r.bucket}:${r.id}`)
    }
  }

  const handleSubmit = () => {
    if (!scope || !customValidation.spec || scanning || !listenersReady) return
    onStartScan(customValidation.spec)
  }

  const canStart = Boolean(scope && customValidation.spec && !scanning && listenersReady)

  return (
    <section className="space-y-4 py-2" aria-labelledby="investigate-heading">
      <div className="space-y-1">
        <h1
          id="investigate-heading"
          className="text-2xl font-semibold tracking-tight leading-snug"
          style={{textWrap: 'balance'}}
        >
          Where did your disk space go?
        </h1>
        <p className="text-sm max-w-[65ch]" style={{color: 'var(--muted)'}}>
          Checks file dates and space used on disk. File contents stay unread.
        </p>
      </div>

      {/* Single flat control bar: folder scope, time window, primary action */}
      <div
        className="rounded-xl border p-4 space-y-3.5"
        style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
      >
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3 min-w-0">
            <button
              type="button"
              onClick={onPickFolder}
              disabled={scanning}
              className="wg-control wg-btn-secondary inline-flex items-center gap-2 rounded-lg px-3.5 py-2 text-sm font-medium disabled:opacity-45 cursor-pointer shrink-0"
            >
              <FolderIcon />
              <span>{scope ? 'Change folder' : 'Choose folder'}</span>
            </button>
            <div className="min-w-0">
              {scope ? (
                <>
                  <p className="text-sm font-semibold truncate">{scope.label}</p>
                  <p className="text-xs" style={{color: 'var(--dim)'}}>
                    {scope.scope_description} · selected folder only
                  </p>
                </>
              ) : (
                <p className="text-xs" style={{color: 'var(--dim)'}}>
                  Pick one local folder to inspect. Whole drives are never scanned automatically.
                </p>
              )}
            </div>
          </div>

          <button
            type="button"
            onClick={handleSubmit}
            disabled={!canStart}
            className="wg-control wg-btn-primary rounded-lg px-4 py-2 text-sm font-semibold disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer shrink-0"
          >
            Find recent changes
          </button>
        </div>

        <div
          className="pt-3 border-t flex flex-wrap items-center justify-between gap-3"
          style={{borderColor: 'var(--border)'}}
        >
          <div
            role="radiogroup"
            aria-label="Time window"
            onKeyDown={handleWindowKeyDown}
            className="inline-flex flex-wrap items-center gap-0.5 rounded-lg p-0.5"
            style={{backgroundColor: 'var(--panel-alt)'}}
          >
            {WINDOW_CHOICES.map((choice) => {
              const active = windowChoice === choice.value
              return (
                <button
                  key={choice.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  tabIndex={active ? 0 : -1}
                  disabled={scanning}
                  onClick={() => onWindowChoiceChange(choice.value)}
                  className="wg-control wg-seg-btn rounded-md border px-2.5 py-1 text-xs font-medium disabled:opacity-45 cursor-pointer"
                >
                  {choice.label}
                </button>
              )
            })}
          </div>
          {customValidation.summary && (
            <p className="text-xs tabular-nums" style={{color: 'var(--dim)'}}>
              {customValidation.summary}
            </p>
          )}
        </div>

        {windowChoice === 'custom' && (
          <div
            className="pt-3 border-t grid grid-cols-1 sm:grid-cols-2 gap-3"
            style={{borderColor: 'var(--border)'}}
          >
            <div className="space-y-1.5">
              <label htmlFor="custom-start" className="block text-xs font-medium" style={{color: 'var(--muted)'}}>
                Start ({tz})
              </label>
              <input
                id="custom-start"
                name="custom-start"
                type="datetime-local"
                autoComplete="off"
                disabled={scanning}
                value={customStart}
                onChange={(e) => {
                  onCustomStartChange(e.target.value)
                  onStartAmbiguousPickChange(null)
                }}
                aria-invalid={startResolved?.status === 'nonexistent' || startResolved?.status === 'invalid'}
                className="w-full rounded-lg border px-2.5 py-1.5 text-sm tabular-nums"
                style={{
                  backgroundColor: 'var(--bg)',
                  borderColor: 'var(--border)',
                  color: 'var(--text)',
                }}
              />
              {startResolved?.status === 'ambiguous' && (
                <fieldset className="space-y-1">
                  <legend className="text-xs font-medium" style={{color: 'var(--warn)'}}>
                    Choose daylight saving offset for start:
                  </legend>
                  <div className="flex flex-wrap gap-2">
                    {startResolved.options.map((opt, idx) => (
                      <label key={opt.utcMs} className="inline-flex items-center gap-1.5 text-xs cursor-pointer">
                        <input
                          type="radio"
                          name="start-dst-offset"
                          checked={startAmbiguousPick === idx}
                          onChange={() => onStartAmbiguousPickChange(idx)}
                        />
                        <span>{opt.label}</span>
                      </label>
                    ))}
                  </div>
                </fieldset>
              )}
            </div>

            <div className="space-y-1.5">
              <label htmlFor="custom-end" className="block text-xs font-medium" style={{color: 'var(--muted)'}}>
                End ({tz})
              </label>
              <input
                id="custom-end"
                name="custom-end"
                type="datetime-local"
                autoComplete="off"
                disabled={scanning}
                value={customEnd}
                onChange={(e) => {
                  onCustomEndChange(e.target.value)
                  onEndAmbiguousPickChange(null)
                }}
                aria-invalid={endResolved?.status === 'nonexistent' || endResolved?.status === 'invalid'}
                className="w-full rounded-lg border px-2.5 py-1.5 text-sm tabular-nums"
                style={{
                  backgroundColor: 'var(--bg)',
                  borderColor: 'var(--border)',
                  color: 'var(--text)',
                }}
              />
              {endResolved?.status === 'ambiguous' && (
                <fieldset className="space-y-1">
                  <legend className="text-xs font-medium" style={{color: 'var(--warn)'}}>
                    Choose daylight saving offset for end:
                  </legend>
                  <div className="flex flex-wrap gap-2">
                    {endResolved.options.map((opt, idx) => (
                      <label key={opt.utcMs} className="inline-flex items-center gap-1.5 text-xs cursor-pointer">
                        <input
                          type="radio"
                          name="end-dst-offset"
                          checked={endAmbiguousPick === idx}
                          onChange={() => onEndAmbiguousPickChange(idx)}
                        />
                        <span>{opt.label}</span>
                      </label>
                    ))}
                  </div>
                </fieldset>
              )}
            </div>
          </div>
        )}

        {customValidation.error && (
          <p role="alert" className="text-xs font-medium" style={{color: 'var(--danger)'}}>
            {customValidation.error}
          </p>
        )}
      </div>

      {/* Inline explanation before results */}
      {!result && !scanning && !cancelledNotice && !error && (
        <p className="text-xs max-w-[70ch]" style={{color: 'var(--dim)'}}>
          A 50 GB file edited today may only have changed by a few megabytes. Previous sizes are
          unknown without an earlier recording.
        </p>
      )}

      {/* Active scanning state */}
      {scanning && (
        <div
          role="status"
          aria-live="polite"
          className="rounded-xl border px-4 py-3.5 space-y-2.5"
          style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <p className="text-sm font-medium">Checking file metadata…</p>
              <p className="text-xs font-mono-num" style={{color: 'var(--muted)'}}>
                {new Intl.NumberFormat().format(progress.entriesExamined)} entries examined ·{' '}
                {formatElapsedMs(progress.elapsedMs)} elapsed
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
          className="rounded-lg border px-4 py-2.5 text-sm flex flex-wrap items-center justify-between gap-2"
          style={{
            backgroundColor: 'var(--panel)',
            borderColor: 'var(--border)',
            color: 'var(--muted)',
          }}
        >
          <span>Scan cancelled. No partial results were kept.</span>
          {scope && (
            <button
              type="button"
              onClick={handleSubmit}
              className="text-xs font-medium underline underline-offset-2 cursor-pointer"
              style={{color: 'var(--text)'}}
            >
              Scan again
            </button>
          )}
        </div>
      )}

      {revealError && (
        <div
          role="alert"
          className="rounded-lg border px-4 py-2.5 text-sm"
          style={{
            backgroundColor: 'var(--danger-bg)',
            borderColor: 'var(--danger)',
            color: 'var(--danger)',
          }}
        >
          {revealError}
        </div>
      )}

      {/* Results section */}
      {result && !scanning && (
        <div className="space-y-3">
          {result.status === 'unavailable' && (
            <div
              role="alert"
              className="rounded-xl border px-4 py-3 text-sm space-y-1.5"
              style={{
                backgroundColor: 'var(--danger-bg)',
                borderColor: 'var(--danger)',
                color: 'var(--danger)',
              }}
            >
              <p className="font-semibold">Totals could not be verified reliably</p>
              <p className="text-xs" style={{color: 'var(--text)'}}>
                An inconsistent hard link, unresolved multi-link identity, memory cap, or byte
                overflow occurred. Totals are hidden rather than showing a misleading figure.
              </p>
              <div className="pt-1 flex flex-wrap gap-3">
                <button
                  type="button"
                  onClick={handleSubmit}
                  disabled={!canStart}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                >
                  Retry scan
                </button>
                <button
                  type="button"
                  onClick={onPickFolder}
                  className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                >
                  Change folder
                </button>
              </div>
            </div>
          )}

          {result.status === 'partial' && (
            <div
              role="status"
              className="rounded-lg border px-3.5 py-2 text-xs font-medium"
              style={{
                backgroundColor: 'var(--warn-bg)',
                borderColor: 'var(--border)',
                color: 'var(--warn)',
              }}
            >
              Partial results — totals cover inspected items only.
              {result.skips.unreadable > 0
                ? ` ${new Intl.NumberFormat().format(result.skips.unreadable)} unreadable.`
                : ''}
              {result.unknownTime > 0
                ? ` ${new Intl.NumberFormat().format(result.unknownTime)} missing both dates.`
                : ''}
              {result.budgetHit ? ' Scan limit reached.' : ''}
              {result.skips.depthLimit > 0 ? ' Maximum folder depth reached.' : ''}
            </div>
          )}

          {(result.status === 'complete' || result.status === 'partial') && (
            <>
              {/* Two separate totals (never summed into growth) */}
              <div
                className="rounded-xl border grid grid-cols-1 sm:grid-cols-2"
                style={{
                  backgroundColor: 'var(--panel)',
                  borderColor: 'var(--border)',
                }}
              >
                <div className="px-4 py-3">
                  <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                    Created in this period
                  </p>
                  <p className="mt-0.5 text-xl font-semibold tracking-tight tabular-nums leading-tight">
                    {formatUsageGb(result.createdBytes)}
                  </p>
                  <p className="mt-0.5 text-xs tabular-nums" style={{color: 'var(--dim)'}}>
                    Current space on disk · {new Intl.NumberFormat().format(result.createdCount)}{' '}
                    {result.createdCount === 1 ? 'file' : 'files'}
                  </p>
                </div>

                <div
                  className="px-4 py-3 border-t sm:border-t-0 sm:border-l"
                  style={{borderColor: 'var(--border)'}}
                >
                  <p className="text-xs font-medium" style={{color: 'var(--muted)'}}>
                    Modified in this period
                  </p>
                  <p className="mt-0.5 text-xl font-semibold tracking-tight tabular-nums leading-tight">
                    {formatUsageGb(result.modifiedBytes)}
                  </p>
                  <p className="mt-0.5 text-xs tabular-nums" style={{color: 'var(--dim)'}}>
                    Current space on disk · {new Intl.NumberFormat().format(result.modifiedCount)}{' '}
                    {result.modifiedCount === 1 ? 'file' : 'files'}
                  </p>
                </div>
              </div>

              <div className="space-y-1">
                <p className="text-xs max-w-[75ch]" style={{color: 'var(--dim)'}}>
                  Modified files may already have been this large. Previous sizes are unknown.
                  Creation timestamps can reflect a copy or move. Later deletions or edits can hide
                  earlier activity.
                  {result.hadUnavailableBirth
                    ? ' Some files did not report a creation date (Unix ctime is never substituted).'
                    : ''}
                </p>
                {skipItems.length > 0 && (
                  <details className="text-xs" style={{color: 'var(--muted)'}}>
                    <summary className="cursor-pointer select-none font-medium">
                      {new Intl.NumberFormat().format(result.totalSkips)} skipped exclusions
                    </summary>
                    <ul className="mt-1.5 flex flex-wrap gap-x-5 gap-y-1 list-none pl-0">
                      {skipItems.map((item) => (
                        <li key={item.label} className="tabular-nums">
                          {item.label}: {new Intl.NumberFormat().format(item.count)}
                        </li>
                      ))}
                    </ul>
                  </details>
                )}
              </div>

              {/* Filter + match count + recorder handoff */}
              <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
                <div className="flex flex-wrap items-center gap-3">
                  <div
                    role="tablist"
                    aria-label="Filter recent files"
                    onKeyDown={handleFilterKeyDown}
                    className="inline-flex items-center gap-0.5 rounded-lg p-0.5"
                    style={{backgroundColor: 'var(--panel-alt)'}}
                  >
                    {FILTER_CHOICES.map((choice) => {
                      const active = filterTab === choice.value
                      const count =
                        choice.value === 'all'
                          ? result.createdCount + result.modifiedCount
                          : choice.value === 'created'
                            ? result.createdCount
                            : result.modifiedCount
                      return (
                        <button
                          key={choice.value}
                          type="button"
                          role="tab"
                          aria-selected={active}
                          tabIndex={active ? 0 : -1}
                          onClick={() => {
                            setFilterTab(choice.value)
                            setSelectedRowKey(null)
                          }}
                          className="wg-control wg-seg-btn rounded-md border px-2.5 py-1 text-xs font-medium tabular-nums cursor-pointer"
                        >
                          {choice.label} ({new Intl.NumberFormat().format(count)})
                        </button>
                      )
                    })}
                  </div>
                  <span className="text-xs tabular-nums" style={{color: 'var(--dim)'}}>
                    Showing {activeRows.length} of {new Intl.NumberFormat().format(totalMatchesForTab)}{' '}
                    {totalMatchesForTab === 1 ? 'match' : 'matches'}
                  </span>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  {onShareSummary && (
                    <button
                      type="button"
                      onClick={onShareSummary}
                      className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                    >
                      Share summary
                    </button>
                  )}
                  {onRememberFolder && scope && (
                    <button
                      type="button"
                      onClick={onRememberFolder}
                      className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                    >
                      Remember this folder
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={onSwitchToRecorder}
                    className="wg-control wg-btn-secondary rounded-lg px-3 py-1.5 text-xs font-medium cursor-pointer"
                  >
                    Record a task
                  </button>
                </div>
              </div>

              {/* Compact aligned results table */}
              <div
                className="rounded-xl border overflow-hidden"
                style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
              >
                {activeRows.length === 0 ? (
                  <div className="px-4 py-8 text-center space-y-1.5">
                    <p className="text-sm font-medium">
                      {result.createdCount + result.modifiedCount === 0
                        ? result.status === 'partial'
                          ? 'No matching files in inspected items'
                          : 'No matching files in this period'
                        : filterTab === 'created'
                          ? 'No files created in this period'
                          : 'No files modified in this period'}
                    </p>
                    <p className="text-xs" style={{color: 'var(--dim)'}}>
                      {result.totalSkips > 0
                        ? 'Some items were skipped by safety rules (see skipped exclusions above).'
                        : 'Try a wider time window or choose another folder.'}
                    </p>
                  </div>
                ) : (
                  <div className="overflow-x-auto">
                    <table className="w-full text-xs border-collapse">
                      <thead>
                        <tr
                          className="text-left text-[11px] border-b"
                          style={{color: 'var(--muted)', borderColor: 'var(--border)'}}
                        >
                          <th className="py-2 px-3.5 font-medium">File</th>
                          <th className="py-2 px-3 font-medium whitespace-nowrap">Evidence</th>
                          <th className="py-2 px-3 font-medium whitespace-nowrap">Time</th>
                          <th className="py-2 px-3 font-medium text-right whitespace-nowrap">
                            Space on disk
                          </th>
                          <th className="py-2 px-3.5 font-medium text-right whitespace-nowrap">
                            Location
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        {activeRows.map((row, idx) => {
                          const rowKey = `${row.bucket}:${row.id}`
                          const isSelected = selectedRow?.id === row.id && selectedRow?.bucket === row.bucket
                          const canRevealRow = Boolean(result.canReveal && row.revealToken)
                          const isRevealing = revealingToken === row.revealToken
                          return (
                            <tr
                              key={rowKey}
                              className={`border-b last:border-b-0 ${isSelected ? 'wg-row-selected' : ''}`}
                              style={{borderColor: 'var(--border)'}}
                            >
                              <td className="py-1.5 px-3.5 max-w-[280px]">
                                <button
                                  ref={(el) => {
                                    rowRefs.current[idx] = el
                                  }}
                                  type="button"
                                  aria-pressed={isSelected}
                                  onClick={() => setSelectedRowKey(rowKey)}
                                  onKeyDown={(e) => handleRowKeyDown(e, idx)}
                                  className="wg-row-btn rounded px-0.5 py-0.5 min-w-0"
                                >
                                  <span
                                    className="block font-medium truncate leading-snug"
                                    title={row.label}
                                  >
                                    {row.label}
                                  </span>
                                  <span
                                    className="block text-[11px] truncate"
                                    style={{color: 'var(--dim)'}}
                                  >
                                    {row.relParent ? `${row.relParent} · ` : ''}
                                    {row.category.label}
                                  </span>
                                </button>
                              </td>
                              <td className="py-2 px-3 whitespace-nowrap" style={{color: 'var(--muted)'}}>
                                {row.bucket === 'created' ? 'Created' : 'Modified'}
                              </td>
                              <td
                                className="py-2 px-3 whitespace-nowrap tabular-nums"
                                style={{color: 'var(--muted)'}}
                              >
                                {formatLocalTimestamp(row.relevantMs, tz)}
                              </td>
                              <td className="py-2 px-3 text-right font-mono-num whitespace-nowrap">
                                {formatUsageGb(row.allocatedBytes)}
                              </td>
                              <td className="py-2 px-3.5 text-right whitespace-nowrap">
                                <button
                                  type="button"
                                  disabled={!canRevealRow || isRevealing}
                                  onClick={() => {
                                    if (row.revealToken) {
                                      onRevealRow(result.scanId, row.revealToken)
                                    }
                                  }}
                                  aria-label={
                                    !result.canReveal
                                      ? `Show in folder unsupported for ${row.label}`
                                      : !row.revealToken
                                        ? `Location unavailable for ${row.label}`
                                        : `Show ${row.label} in folder`
                                  }
                                  title={
                                    !result.canReveal
                                      ? 'Show in folder is not yet supported on this platform'
                                      : !row.revealToken
                                        ? 'Location unavailable'
                                        : `Show ${row.label} in folder`
                                  }
                                  className="wg-control wg-btn-secondary inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer"
                                >
                                  <ExternalIcon />
                                  <span>{isRevealing ? 'Opening…' : 'Show'}</span>
                                </button>
                              </td>
                            </tr>
                          )
                        })}
                      </tbody>
                    </table>
                  </div>
                )}

                {selectedRow && (
                  <div
                    className="px-3.5 py-2.5 border-t text-xs space-y-0.5"
                    style={{backgroundColor: 'var(--bg)', borderColor: 'var(--border)'}}
                  >
                    <p className="font-medium break-words">
                      {selectedRow.label} · {selectedRow.category.label} ·{' '}
                      <span className="font-mono-num">{formatExactBytes(selectedRow.allocatedBytes)}</span>
                    </p>
                    <p style={{color: 'var(--muted)'}}>{selectedRow.category.hint}</p>
                    <p className="text-[11px]" style={{color: 'var(--dim)'}}>
                      Likely type based on path and file extension only. Does not prove which app
                      wrote this file or that it is safe to delete.
                    </p>
                  </div>
                )}
              </div>

              <p className="text-[11px] tabular-nums" style={{color: 'var(--dim)'}}>
                Examined {new Intl.NumberFormat().format(result.entriesExamined)} entries inside{' '}
                <span className="font-medium">{result.scopeLabel}</span> ({result.scopeDescription}
                ) · {formatLocalTimestamp(result.fromMs, tz)} to{' '}
                {formatLocalTimestamp(result.untilMs, tz)}. Not a full search of the computer.
              </p>
            </>
          )}
        </div>
      )}
    </section>
  )
}
