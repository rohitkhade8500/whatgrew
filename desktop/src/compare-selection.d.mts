export interface SelectionGuard {
  currentVersion(): number
  begin(): number | null
  invalidate(): number
  isCurrent(token: number | null): boolean
  dispose(): void
}

export function createSelectionGuard(): SelectionGuard
