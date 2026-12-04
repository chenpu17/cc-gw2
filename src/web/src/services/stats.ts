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

  /** Per (provider, model) usage rows — bare array of `ModelUsageMetric`. */
  modelRequest({ days = 7, limit = 50 }: { days?: number; limit?: number } = {}) {
    return {
      url: '/api/stats/model',
      method: 'GET' as const,
      params: { days, limit }
    } satisfies AxiosRequestConfig
  },

  dimensionRequest(dimension: UsageDimensionId, days: number, limit: number, endpoint?: string) {
    return {
      url: `/api/stats/${dimension}`,
      method: 'GET' as const,
      params: {
        days,
        limit,
        ...(endpoint ? { endpoint } : {})
      }
    } satisfies AxiosRequestConfig
  }
}
