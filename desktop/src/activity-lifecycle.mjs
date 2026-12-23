/**
 * Deterministic request-correlation lifecycle for asynchronous scans
 * (recent-activity investigation and manual snapshots).
 *
 * Guarantees:
 * - Request ID is registered synchronously BEFORE invoking the backend.
 * - Terminal events arriving before the `start_*` invoke promise resolves are accepted.
 * - Exactly one terminal outcome is accepted per request ID.
 * - Late start responses or late events from cancelled/superseded requests are dropped.
 */

export function createScanLifecycle(prefix = 'req') {
  let seq = 0
  let activeRequestId = null
  let activeJobId = null
  let terminalSeen = false
  let listenersReady = false
  let disposed = false

  return {
    setListenersReady(ready) {
      listenersReady = Boolean(ready)
    },
    isListenersReady() {
      return listenersReady && !disposed
    },
    getActiveRequestId() {
      return activeRequestId
    },
    getActiveJobId() {
      return activeJobId
    },
    beginRequest() {
      if (disposed || !listenersReady) return null
      seq += 1
      activeRequestId = `${prefix}-${seq}`
      activeJobId = null
      terminalSeen = false
      return activeRequestId
    },
    acceptProgress(requestId) {
      return !disposed && activeRequestId !== null && requestId === activeRequestId && !terminalSeen
    },
    acceptTerminal(requestId) {
      if (disposed || activeRequestId === null || requestId !== activeRequestId || terminalSeen) {
        return false
      }
      terminalSeen = true
      activeRequestId = null
      activeJobId = null
      return true
    },
    handleStartResolved(requestId, response) {
      if (disposed || activeRequestId !== requestId || terminalSeen) {
        return {accepted: false, cancelled: false}
      }
      if (response && response.cancelled) {
        terminalSeen = true
        activeRequestId = null
        activeJobId = null
        return {accepted: true, cancelled: true}
      }
      activeJobId = response && typeof response.job_id === 'number' ? response.job_id : null
      return {accepted: true, cancelled: false}
    },
    handleStartRejected(requestId) {
      return this.acceptTerminal(requestId)
    },
    cancelActive() {
      const cancelledId = activeRequestId
      activeRequestId = null
      activeJobId = null
      terminalSeen = true
      return cancelledId
    },
    dispose() {
      const cancelledId = activeRequestId
      disposed = true
      activeRequestId = null
      activeJobId = null
      terminalSeen = true
      listenersReady = false
      return cancelledId
    },
  }
}
