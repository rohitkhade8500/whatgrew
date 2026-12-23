/**
 * Deterministic request-correlation guard for asynchronous snapshot list,
 * comparison, and history reads.
 *
 * Prevents out-of-order responses from overwriting newer selections, reverting
 * loading/error states, or resurrecting deleted data after forget/clear/unmount.
 */

export function createSelectionGuard() {
  let version = 0
  let disposed = false

  return {
    currentVersion() {
      return version
    },
    begin() {
      if (disposed) return null
      version += 1
      return version
    },
    invalidate() {
      version += 1
      return version
    },
    isCurrent(token) {
      return !disposed && token !== null && token === version
    },
    dispose() {
      disposed = true
      version += 1
    },
  }
}
