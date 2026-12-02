import { storageKeys } from '@/services/storageKeys'

export const PAGE_SIZE_OPTIONS = [20, 50, 100]

export type StatusFilter = 'all' | 'success' | 'error'
export type RowDensity = 'comfortable' | 'compact'
export type QuickView = 'all' | 'errors' | 'today' | 'anthropic' | 'openai'
/** Display order of the quick-view segmented control. */
export const QUICK_VIEWS: QuickView[] = ['all', 'errors', 'today', 'anthropic', 'openai']
/**
 * Compact-bar time presets. Presets write the existing `fromDate` / `toDate`
 * scope (so exports, deep links and the advanced date inputs all agree);
 * `custom` only reveals those inputs.
 */
export type TimePreset = 'all' | 'today' | 'last24h' | 'last7d' | 'custom'
export const TIME_PRESET_OPTIONS: TimePreset[] = ['all', 'today', 'last24h', 'last7d', 'custom']
export type LogColumnId =
  | 'endpoint'
  | 'provider'
  | 'client'
  | 'requestedModel'
  | 'routedModel'
  | 'apiKey'
  | 'tokens'
  | 'cost'
  | 'duration'
  | 'status'
  | 'error'

export type DateInput = string

/**
 * Client kinds the gateway can infer (see `infer_client_kind` in the Rust
 * server). Labels reuse `dashboard.usage.clientKinds` so the logs filter and
 * the dashboard client card never disagree about what a kind is called.
 */
export const CLIENT_KIND_OPTIONS = [
  'claude-code',
  'codex',
  'opencode',
  'gemini-cli',
  'cline',
  'roo-code',
  'cursor',
  'crush',
  'aider',
  'kilo-code',
  'droid',
  'copilot',
  'anthropic-compatible',
  'openai-compatible'
] as const

/**
 * Key columns shown out of the box. A request list is read top-down for
 * "who called, what did we route it to, how slow, did it work, what did it
 * cost"; endpoint/provider/requested model/tokens/error stay one toggle away
 * in the column picker. The time column is always rendered and is not listed.
 */
export const DEFAULT_VISIBLE_COLUMNS: LogColumnId[] = [
  'client',
  'routedModel',
  'cost',
  'duration',
  'status'
]

export const LOG_COLUMN_ORDER: LogColumnId[] = [
  'endpoint',
  'provider',
  'client',
  'requestedModel',
  'routedModel',
  'apiKey',
  'tokens',
  'cost',
  'duration',
  'status',
  'error'
]

export function loadStoredDensity(): RowDensity {
  if (typeof window === 'undefined') return 'comfortable'
  const raw = window.localStorage.getItem(storageKeys.logs.density)
  return raw === 'compact' ? 'compact' : 'comfortable'
}

export function loadStoredPageSize(): number {
  if (typeof window === 'undefined') return PAGE_SIZE_OPTIONS[0]
  const raw = window.localStorage.getItem(storageKeys.logs.pageSize)
  const next = Number(raw)
  return PAGE_SIZE_OPTIONS.includes(next) ? next : PAGE_SIZE_OPTIONS[0]
}

export function toTimestamp(value: DateInput, endOfDay = false): number | undefined {
  if (!value) return undefined
  // Relative presets (e.g. "last 24 hours") write a full local date-time
  // (`YYYY-MM-DDTHH:mm:ss`); parse it as-is instead of appending a time.
  if (value.includes('T')) {
    const timestamp = Date.parse(value)
    return Number.isFinite(timestamp) ? timestamp : undefined
  }
  const base = endOfDay ? `${value}T23:59:59.999` : `${value}T00:00:00.000`
  const timestamp = Date.parse(base)
  return Number.isFinite(timestamp) ? timestamp : undefined
}

/** Local calendar day (`YYYY-MM-DD`), matching a native date input. */
export function localDateString(date: Date): string {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
}

/** Local date-time (`YYYY-MM-DDTHH:mm:ss`) for hour-granularity presets. */
export function localDateTimeString(date: Date): string {
  const hours = String(date.getHours()).padStart(2, '0')
  const minutes = String(date.getMinutes()).padStart(2, '0')
  const seconds = String(date.getSeconds()).padStart(2, '0')
  return `${localDateString(date)}T${hours}:${minutes}:${seconds}`
}

/** Calendar day `daysAgo` days before `today` (local). */
export function dateStringDaysAgo(today: string, daysAgo: number): string {
  const date = new Date(`${today}T00:00:00`)
  date.setDate(date.getDate() - daysAgo)
  return localDateString(date)
}

/**
 * Reverse-map the persisted date scope onto the compact preset selector.
 * Timestamp-form `from` means a relative preset (currently only 24h).
 */
export function deriveTimePreset(fromDate: DateInput, toDate: DateInput, today: string): TimePreset {
  if (!fromDate && !toDate) return 'all'
  if (fromDate.includes('T') && !toDate) return 'last24h'
  if (fromDate === today && toDate === today) return 'today'
  if (fromDate === dateStringDaysAgo(today, 6) && toDate === today) return 'last7d'
  return 'custom'
}

export function isSameDateFilter(fromDate: DateInput, toDate: DateInput, date: string): boolean {
  return fromDate === date && toDate === date
}
