export interface ScanLifecycle {
  setListenersReady(ready: boolean): void
  isListenersReady(): boolean
  getActiveRequestId(): string | null
  getActiveJobId(): number | null
  beginRequest(): string | null
  acceptProgress(requestId: string): boolean
  acceptTerminal(requestId: string): boolean
  handleStartResolved(
    requestId: string,
    response: {job_id: number | null; cancelled: boolean} | null | undefined
  ): {accepted: boolean; cancelled: boolean}
  handleStartRejected(requestId: string): boolean
  cancelActive(): string | null
  dispose(): string | null
}

export function createScanLifecycle(prefix?: string): ScanLifecycle
