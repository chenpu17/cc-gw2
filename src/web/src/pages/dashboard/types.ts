/** Cost fields carried by every overview section (billing, v0.16). */
interface OverviewCostFields {
  /** Sum of priced requests' cost in the display currency; null = nothing priced. */
  cost: number | null
  unpricedRequests: number
}

export interface OverviewStats {
  totals: OverviewStatsSection
  today: OverviewStatsSection
  yesterday?: OverviewStatsSection
  /** Rolling local-day window returned when the request carried `?days=`. */
  window?: OverviewStatsSection
  windowDays?: number
  /** Display currency of all cost fields ("CNY" | "USD"). */
  costCurrency?: string
}

export type OverviewStatsSection = {
  requests: number
  inputTokens: number
  outputTokens: number
  cachedTokens: number
  cacheReadTokens: number
  cacheCreationTokens: number
  cacheWrite30mTokens?: number
  cacheWrite12hTokens?: number
  reasoningTokens?: number
  avgLatencyMs: number
  errorCount: number
  /** Observed 2xx / 429 / terminal-failure counts over the window (v0.18+). */
  okRequests?: number
  rateLimitedRequests?: number
  failedRequests?: number
  /** No status and no error yet: in flight, excluded from successRate. */
  pendingRequests?: number
  /** Backend-defined completed success rate (0..1); null when no determinate
   * request. Optional for backward compatibility with older gateways. */
  successRate?: number | null
  /** Backend-defined cache read / canonical total input (0..1); null when
   * input usage is unknown. Optional for older gateways. */
  cacheReadRatio?: number | null
} & OverviewCostFields

export interface DailyMetric {
  date: string
  requestCount: number
  inputTokens: number
  outputTokens: number
  cachedTokens: number
  cacheReadTokens: number
  cacheCreationTokens: number
  cacheWrite30mTokens?: number
  cacheWrite12hTokens?: number
  reasoningTokens?: number
  avgLatencyMs: number
  /** Sum of priced requests' cost (display currency); null = nothing priced (v0.16). */
  cost: number | null
  unpricedRequests: number
}

export interface ModelUsageMetric {
  model: string
  provider: string
  requests: number
  inputTokens: number
  outputTokens: number
  /** Cache split per model (v0.18 Usage workspace); absent on older gateways. */
  cacheReadTokens?: number
  cacheCreationTokens?: number
  avgLatencyMs: number
  avgTtftMs: number | null
  avgTpotMs: number | null
  /** Row cost (display currency); null = unpriced (v0.16). */
  cost: number | null
  unpricedRequests: number
  /** Observed status counts over the same window (v0.18). Optional for
   * backward compatibility: older gateways omit them entirely. */
  okRequests?: number
  rateLimitedRequests?: number
  failedRequests?: number
  pendingRequests?: number
}

export interface ServiceStatus {
  port: number
  host?: string
  providers: number
  activeRequests?: number
  requestsPerMinute?: number
  outputTokensPerMinute?: number
  cpuUsagePercent?: number
  networkIngressBytesPerSecond?: number
  networkEgressBytesPerSecond?: number
  activeClientAddresses?: number
  activeClientSessions?: number
  /** In-flight request count per identified agent client kind. */
  activeByClientKind?: Record<string, number>
  uniqueClientAddressesLastHour?: number
  uniqueClientSessionsLastHour?: number
}

/** Rolling token throughput over a fixed window (see /api/dashboard/summary
 * `recentThroughput`): raw window sums already divided by windowMinutes. */
export interface RecentThroughput {
  windowMinutes: number
  requests: number
  inputTokensPerMinute: number
  outputTokensPerMinute: number
}

export interface DatabaseInfo {
  pageCount: number
  pageSize: number
  sizeBytes: number
  freelistPages?: number
  fileSizeBytes?: number
  walSizeBytes?: number
  totalBytes?: number
  memoryRssBytes?: number
  memoryHeapBytes?: number
  memoryExternalBytes?: number
}

/** 14-day trend chart modes: traffic / cost / token volume. */
export type TrendMode = 'traffic' | 'cost' | 'tokens'

export const LIVE_REFRESH_MS = 15_000
export const TREND_REFRESH_MS = 60_000

export function formatLatencyValue(
  value: number | null | undefined,
  suffix: string,
  options?: Intl.NumberFormatOptions
): string {
  if (value === null || value === undefined) {
    return '—'
  }

  return `${value.toLocaleString(undefined, options)} ${suffix}`
}

export function formatBytes(value: number | null | undefined): string {
  if (value === null || value === undefined) {
    return '-'
  }
  if (value < 1024) {
    return `${value} B`
  }

  const units = ['KB', 'MB', 'GB', 'TB'] as const
  let bytes = value / 1024
  let unitIndex = 0

  while (bytes >= 1024 && unitIndex < units.length - 1) {
    bytes /= 1024
    unitIndex += 1
  }

  return `${bytes.toFixed(bytes >= 100 ? 0 : bytes >= 10 ? 1 : 2)} ${units[unitIndex]}`
}

export function formatByteRate(value: number | null | undefined): string {
  if (value === null || value === undefined) {
    return '-'
  }

  const normalized = value < 1 ? 0 : value
  if (normalized < 1024) {
    return `${normalized.toLocaleString(undefined, {
      maximumFractionDigits: normalized >= 100 ? 0 : normalized >= 10 ? 1 : 2
    })} B/s`
  }

  return `${formatBytes(normalized)}/s`
}

export function formatPercent(value: number | null | undefined): string {
  if (value === null || value === undefined) {
    return '-'
  }

  return `${value.toLocaleString(undefined, {
    maximumFractionDigits: value >= 10 ? 0 : 1
  })}%`
}
