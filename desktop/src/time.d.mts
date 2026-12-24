export type TimeWindowPreset = '1h' | '24h' | '7d'

export interface ResolvedDateTimeOption {
  utcMs: number
  offsetMinutes: number
  label: string
}

export type LocalDateTimeResult =
  | {status: 'invalid'}
  | {status: 'nonexistent'}
  | {status: 'ambiguous'; options: ResolvedDateTimeOption[]}
  | ({status: 'ok'} & ResolvedDateTimeOption)

export const PRESET_DURATIONS_MS: Record<TimeWindowPreset, number>
export function getLocalTimeZone(): string
export function formatOffsetLabel(offsetMinutes: number): string
export function formatLocalInputValue(utcMs: number, timeZone?: string): string
export function formatLocalTimestamp(utcMs: number, timeZone?: string): string
export function resolveLocalDateTime(raw: string, timeZone?: string): LocalDateTimeResult
export function resolvePresetWindow(
  preset: TimeWindowPreset,
  nowMs?: number
): {fromMs: number; untilMs: number} | null
export function validateCustomWindow(
  fromMs: number,
  untilMs: number,
  nowMs?: number
): string | null
