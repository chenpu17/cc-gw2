import type { AxiosRequestConfig } from 'axios'

export type UsageDimensionId = 'providers' | 'endpoints' | 'clients'

/** Usage grouped by provider / endpoint / agent client kind (v0.14 dimension stats). */
export interface DimensionUsageMetric {
  key: string
  requests: number
  inputTokens: number
  outputTokens: number
  cacheReadTokens: number
  cacheCreationTokens: number
  avgLatencyMs: number
  /** Sum of priced requests' cost (display currency); null = nothing priced (v0.16). */
  cost: number | null
  unpricedRequests: number
}

/** Window-wide denominators for the group tables. Server-computed over every
 * group before Top-N truncation, so shares never use a truncated sum. */
export interface UsageTotalsSummary {
  totalGroupCount: number
  totalRequests: number
  totalInputTokens: number
  totalOutputTokens: number
  totalCacheReadTokens: number
  /** Sum of priced rows in the window; null = nothing priced. */
  totalCost: number | null
  unpricedRequests: number
}

export interface UsagePage<T> {
  items: T[]
  totals: UsageTotalsSummary
}

export type UsageSort = 'requests' | 'cost' | 'input' | 'output' | 'cacheRead'

export const statsApi = {
  /** All-time/today/yesterday overview; `days` adds the rolling window section. */
  overviewRequest({ days, endpoint }: { days?: number; endpoint?: string } = {}) {
    return {
      url: '/api/stats/overview',
      method: 'GET' as const,
      params: {
        ...(days ? { days } : {}),
        ...(endpoint && endpoint !== 'all' ? { endpoint } : {})
      }
    } satisfies AxiosRequestConfig
  },

  /** Per-day request/token/cost rows (local-day aligned), ascending by date. */
  dailyRequest({ days = 7, endpoint }: { days?: number; endpoint?: string } = {}) {
    return {
      url: '/api/stats/daily',
      method: 'GET' as const,
      params: {
        days,
        ...(endpoint && endpoint !== 'all' ? { endpoint } : {})
      }
    } satisfies AxiosRequestConfig
  },

  /** Per (provider, model) usage rows — bare array by default, or a page with
   * full-window totals when `withTotals` is set. The server aggregates every
   * group before sorting, so a cost ranking cannot drop low-volume models. */
  modelRequest({
    days = 7,
    limit = 50,
    sort,
    withTotals
  }: { days?: number; limit?: number; sort?: UsageSort; withTotals?: boolean } = {}) {
    return {
      url: '/api/stats/model',
      method: 'GET' as const,
      params: {
        days,
        limit,
        ...(sort ? { sort } : {}),
        ...(withTotals ? { withTotals: '1' } : {})
      }
    } satisfies AxiosRequestConfig
  },

  dimensionRequest(
    dimension: UsageDimensionId,
    days: number,
    limit: number,
    endpoint?: string,
    options: { sort?: UsageSort; withTotals?: boolean } = {}
  ) {
    return {
      url: `/api/stats/${dimension}`,
      method: 'GET' as const,
      params: {
        days,
        limit,
        ...(endpoint ? { endpoint } : {}),
        ...(options.sort ? { sort: options.sort } : {}),
        ...(options.withTotals ? { withTotals: '1' } : {})
      }
    } satisfies AxiosRequestConfig
  }
}
