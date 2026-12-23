import {useEffect, useRef, useState} from 'react'
import {copyReportText, createReportCopyGuard} from '../report.mjs'

interface ShareReportDialogProps {
  open: boolean
  title: string
  includeAttribution: boolean
  onToggleAttribution: (next: boolean) => void
  reportText: string
  onClose: () => void
  showSessionPrivacyNote?: boolean
}

export function ShareReportDialog({
  open,
  title,
  includeAttribution,
  onToggleAttribution,
  reportText,
  onClose,
  showSessionPrivacyNote = false,
}: ShareReportDialogProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null)
  const textRef = useRef<HTMLTextAreaElement | null>(null)
  const copyGuardRef = useRef(createReportCopyGuard())
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'error'>('idle')
  const [copyError, setCopyError] = useState<string | null>(null)

  useEffect(() => {
    const dialog = dialogRef.current
    copyGuardRef.current.reset(open)
    setCopyState('idle')
    setCopyError(null)
    if (!dialog) return
    if (open) {
      if (!dialog.open) dialog.showModal()
    } else if (dialog.open) {
      dialog.close()
    }
  }, [open])

  useEffect(() => {
    copyGuardRef.current.invalidate()
    setCopyState('idle')
    setCopyError(null)
  }, [reportText])

  useEffect(() => {
    const guard = copyGuardRef.current
    return () => {
      guard.reset(false)
    }
  }, [])

  const handleCopy = async () => {
    const token = copyGuardRef.current.beginCopy()
    if (token === null) return
    const result = await copyReportText(reportText)
    if (!copyGuardRef.current.isCurrent(token)) return
    if (result.ok) {
      setCopyState('copied')
      setCopyError(null)
    } else {
      setCopyState('error')
      setCopyError(result.error)
      textRef.current?.select()
      textRef.current?.setSelectionRange(0, reportText.length)
      if (textRef.current) textRef.current.scrollTop = 0
    }
  }

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby="share-report-title"
      onCancel={(e) => {
        e.preventDefault()
        onClose()
      }}
      className="m-auto w-full max-w-xl max-h-[calc(100vh-1.5rem)] overflow-y-auto rounded-xl border p-4 space-y-2.5"
      style={{
        backgroundColor: 'var(--panel)',
        borderColor: 'var(--border)',
        color: 'var(--text)',
      }}
    >
      <div className="space-y-0.5">
        <h2 id="share-report-title" className="text-base font-semibold">
          {title}
        </h2>
        <p className="text-xs" style={{color: 'var(--muted)'}}>
          Preview the exact plain text below. Nothing is copied until you select Copy summary.
        </p>
      </div>

      <div className="space-y-1">
        <label htmlFor="share-report-preview" className="block text-xs font-medium">
          Redacted summary preview
        </label>
        <textarea
          ref={textRef}
          id="share-report-preview"
          readOnly
          spellCheck={false}
          value={reportText}
          rows={8}
          className="w-full rounded-lg border px-3 py-2 text-xs font-mono-num leading-snug resize-y"
          style={{
            backgroundColor: 'var(--bg)',
            borderColor: 'var(--border)',
            color: 'var(--text)',
          }}
        />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="inline-flex items-center gap-2 text-xs cursor-pointer" style={{color: 'var(--muted)'}}>
          <input
            type="checkbox"
            checked={includeAttribution}
            onChange={(e) => onToggleAttribution(e.target.checked)}
          />
          <span>Include WhatGrew attribution link</span>
        </label>
        <span className="text-[11px]" style={{color: 'var(--dim)'}}>
          Plain text only · No paths, names, or IDs
        </span>
      </div>

      <div
        className="rounded-lg border px-3 py-1.5 text-[11px] space-y-0.5"
        style={{
          backgroundColor: 'var(--bg)',
          borderColor: 'var(--border)',
          color: 'var(--dim)',
        }}
      >
        <p>
          Redaction applies to this plain-text summary only; screenshots may still show folder
          labels or file names. Clipboard history and synced clipboards are controlled by your
          operating system. Review before pasting into public channels.
        </p>
        {showSessionPrivacyNote && (
          <p>
            Saved session JSON files are separate and may contain watched folder base names that
            differ from this redacted summary.
          </p>
        )}
      </div>

      {copyState === 'copied' && (
        <p role="status" aria-live="polite" className="text-xs font-medium" style={{color: 'var(--accent)'}}>
          Summary copied to your clipboard.
        </p>
      )}
      {copyState === 'error' && copyError && (
        <p role="alert" className="text-xs font-medium" style={{color: 'var(--danger)'}}>
          {copyError}
        </p>
      )}

      <div className="flex justify-end gap-2 pt-0.5">
        <button
          type="button"
          onClick={onClose}
          className="wg-control wg-btn-secondary rounded-lg px-3.5 py-1.5 text-sm font-medium cursor-pointer"
        >
          {copyState === 'copied' ? 'Done' : 'Cancel'}
        </button>
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="wg-control wg-btn-primary rounded-lg px-4 py-1.5 text-sm font-semibold cursor-pointer"
        >
          Copy summary
        </button>
      </div>
    </dialog>
  )
}
