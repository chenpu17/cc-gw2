import type { ModelUsageMetric } from '@/pages/dashboard/types'
import type { RouteScope } from '@/pages/workbench/shared'
import type { ProviderConfig, ProviderEndpointProtocol } from '@/types/providers'

/** One catalog row = one configured (provider, model) pair. */
export interface ModelCatalogRow {
  /** `providerId:modelId` — stable row identity. */
  key: string
  providerId: string
  providerLabel: string
  providerType?: ProviderConfig['type']
  modelId: string
  modelLabel?: string
  /** Matches the provider's `defaultModel`. */
  isDefault: boolean
  /** Virtual model of an `aggregate` provider (traffic lands on members). */
  aggregate: boolean
  memberCount: number
  /** Native protocol surfaces; empty for aggregate providers. */
  protocols: ProviderEndpointProtocol[]
  /** 7-day stats row; always null for aggregate virtual models. */
  stats: ModelUsageMetric | null
}

export type ModelProtocolFilter = 'all' | 'anthropic' | 'openai' | 'gemini'
export type ModelStatusFilter = 'all' | 'traffic' | 'failed'

export interface ModelFilters {
  search: string
  /** Provider id, or `all`. */
  providerId: string
  protocol: ModelProtocolFilter
  status: ModelStatusFilter
}

/** A route rule (or endpoint default slot) that resolves to the selected model. */
export interface ModelRouteReference {
  endpoint: string
  source: string
  scope: RouteScope
  target: string
  kind: 'route' | 'default'
}

/** An aggregate virtual model that lists the selected backend as a member. */
export interface AggregateMembershipReference {
  providerId: string
  providerLabel: string
  modelId: string
  modelLabel?: string
  /** 1-based priority in the member chain. */
  index: number
}
