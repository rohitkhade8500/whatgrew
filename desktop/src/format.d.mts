export const BYTES_PER_GB: bigint
export function formatDecimalGb(bytes: bigint, decimals?: number): string
export function formatUsageGb(bytes: bigint): string
export function bytesToDecimalGbNumber(bytes: bigint): number
export function formatElapsedMs(ms: number): string
export function classifyStillUsed(netBytes: bigint | null): {
  label: string
  value: string
  moreFree: boolean
}
export function formatReturned(returnedBytes: bigint | null): string
export function formatSignedUsageGb(bytes: bigint | null): string
export function buildChartPoints(
  timeline: Array<{ms: number; change: bigint | null}>
): Array<[number, number | null]>
export function formatFolderCoverage(folder: {
  observations: Array<{
    complete: boolean
    unreadableDirs: number
    cloudOnlyFiles: number
  }>
}): string
export function validateDurationInput(raw: string): number | null
