import { useMemo } from 'react'
import type { ModelUsageMetric } from '@/pages/dashboard/types'
import {
  getSavedDefaultsFromConfig,
  getSavedRouteMapsFromConfig,
  ROUTE_SCOPES,
  resolveRouteTarget
} from '@/pages/workbench/shared'
import type { CustomEndpoint } from '@/types/endpoints'
import type { GatewayConfig, ProviderConfig, ProviderEndpointProtocol } from '@/types/providers'
import type {
  AggregateMembershipReference,
  ModelCatalogRow,
  ModelFilters,
  ModelRouteReference
} from './types'

const PRIMARY_PROTOCOL: Record<NonNullable<ProviderConfig['type']>, ProviderEndpointProtocol> = {
  anthropic: 'anthropic',
  openai: 'openai',
  'openai-responses': 'openai-responses',
  deepseek: 'openai',
  kimi: 'openai',
  huawei: 'openai',
  gemini: 'gemini',
  custom: 'openai',
  aggregate: 'openai'
}

/** Native protocol surfaces of a provider: its type's primary protocol plus
 * every extra `endpoints[]` surface. Aggregate providers have none. */
export function providerProtocols(provider: ProviderConfig): ProviderEndpointProtocol[] {
  if (provider.type === 'aggregate') return []

  const protocols = new Set<ProviderEndpointProtocol>()
  protocols.add(PRIMARY_PROTOCOL[provider.type ?? 'custom'] ?? 'openai')
  for (const endpoint of provider.endpoints ?? []) {
    protocols.add(endpoint.protocol)
  }
  return [...protocols]
}

export function catalogRowKey(providerId: string, modelId: string): string {
  return `${providerId}:${modelId}`
}

/**
 * One row per configured model per provider, plus the provider's `defaultModel`
 * when the models array omits it. Aggregate virtual models get their own rows
 * (no stats — traffic is recorded on the member backends).
 */
export function buildCatalogRows(
  providers: ProviderConfig[] | undefined,
  statsRows: ModelUsageMetric[] | undefined
): ModelCatalogRow[] {
  const statsByKey = new Map<string, ModelUsageMetric>()
  for (const item of statsRows ?? []) {
    statsByKey.set(catalogRowKey(item.provider, item.model), item)
  }

  const rows: ModelCatalogRow[] = []
  for (const provider of providers ?? []) {
    const aggregate = provider.type === 'aggregate'
    const protocols = providerProtocols(provider)
    const makeRow = (modelId: string, modelLabel: string | undefined, memberCount: number): ModelCatalogRow => {
      const key = catalogRowKey(provider.id, modelId)
      return {
        key,
        providerId: provider.id,
        providerLabel: provider.label || provider.id,
        providerType: provider.type,
        modelId,
        modelLabel: modelLabel?.trim() || undefined,
        isDefault: provider.defaultModel === modelId,
        aggregate,
        memberCount,
        protocols,
        stats: aggregate ? null : statsByKey.get(key) ?? null
      }
    }

    const seen = new Set<string>()
    for (const model of provider.models ?? []) {
      if (!model.id || seen.has(model.id)) continue
      seen.add(model.id)
      rows.push(makeRow(model.id, model.label, model.members?.length ?? 0))
    }

    const defaultModel = provider.defaultModel?.trim()
    if (defaultModel && !seen.has(defaultModel)) {
      rows.push(makeRow(defaultModel, undefined, 0))
    }
  }
  return rows
}

export function hasStatusBreakdown(stats: ModelUsageMetric | null | undefined): boolean {
  if (!stats) return false
  return (
    stats.okRequests !== undefined &&
    stats.rateLimitedRequests !== undefined &&
    stats.failedRequests !== undefined &&
    stats.pendingRequests !== undefined
  )
}

export function rowHasTraffic(row: ModelCatalogRow): boolean {
  return (row.stats?.requests ?? 0) > 0
}

export function rowHasFailures(row: ModelCatalogRow): boolean {
  return (row.stats?.failedRequests ?? 0) > 0
}

function rowMatchesProtocol(row: ModelCatalogRow, protocol: ModelFilters['protocol']): boolean {
  if (protocol === 'all') return true
  if (protocol === 'anthropic') return row.protocols.includes('anthropic')
  if (protocol === 'gemini') return row.protocols.includes('gemini')
  return row.protocols.includes('openai') || row.protocols.includes('openai-responses')
}

export function filterCatalogRows(rows: ModelCatalogRow[], filters: ModelFilters): ModelCatalogRow[] {
  const search = filters.search.trim().toLowerCase()
  return rows.filter((row) => {
    if (filters.providerId !== 'all' && row.providerId !== filters.providerId) return false
    if (!rowMatchesProtocol(row, filters.protocol)) return false
    if (filters.status === 'traffic' && !rowHasTraffic(row)) return false
    if (filters.status === 'failed' && !rowHasFailures(row)) return false
    if (search) {
      const haystack = [row.modelId, row.modelLabel, row.providerId, row.providerLabel]
        .filter(Boolean)
        .join(' ')
        .toLowerCase()
      if (!haystack.includes(search)) return false
    }
    return true
  })
}

/** Requests-sorted view; ties keep the configured provider/model order. */
export function sortCatalogRows(rows: ModelCatalogRow[], byRequests: boolean): ModelCatalogRow[] {
  if (!byRequests) return rows
  return [...rows].sort((a, b) => (b.stats?.requests ?? 0) - (a.stats?.requests ?? 0))
}

function resolvesToRow(target: string, config: GatewayConfig, row: ModelCatalogRow): boolean {
  return resolveRouteTarget(target, config).some(
    (resolved) => resolved.providerId === row.providerId && resolved.modelId === row.modelId
  )
}

/** Every route rule and endpoint default slot that resolves to this model. */
export function buildModelReferences(
  config: GatewayConfig | null,
  customEndpoints: CustomEndpoint[],
  row: ModelCatalogRow | null
): ModelRouteReference[] {
  if (!config || !row) return []

  const endpointIds = [
    'anthropic',
    'openai',
    'gemini',
    ...customEndpoints.map((endpoint) => endpoint.id)
  ]
  const references: ModelRouteReference[] = []

  for (const endpoint of endpointIds) {
    const maps = getSavedRouteMapsFromConfig(config, customEndpoints, endpoint)
    for (const scope of ROUTE_SCOPES) {
      for (const [source, target] of Object.entries(maps[scope])) {
        if (resolvesToRow(target, config, row)) {
          references.push({ endpoint, source, scope, target, kind: 'route' })
        }
      }
    }

    const defaults = getSavedDefaultsFromConfig(config, customEndpoints, endpoint)
    for (const slot of ['completion', 'reasoning', 'background'] as const) {
      const target = defaults[slot]
      if (target && resolvesToRow(target, config, row)) {
        references.push({ endpoint, source: slot, scope: 'all', target, kind: 'default' })
      }
    }
  }

  return references
}

function aggregateMemberMatches(
  target: string,
  aggregateModelId: string,
  row: ModelCatalogRow
): boolean {
  const trimmed = target.trim()
  if (!trimmed) return false

  const separator = trimmed.indexOf(':')
  if (separator <= 0) {
    return trimmed === row.modelId
  }

  const providerId = trimmed.slice(0, separator)
  const modelId = trimmed.slice(separator + 1)
  if (providerId !== row.providerId || !modelId) return false
  // `providerId:*` reuses the aggregate model's own id on that provider.
  return modelId === '*' ? row.modelId === aggregateModelId : modelId === row.modelId
}

/** Aggregate virtual models that list the selected backend as a member. */
export function findAggregateMemberships(
  config: GatewayConfig | null,
  row: ModelCatalogRow | null
): AggregateMembershipReference[] {
  if (!config || !row) return []

  const memberships: AggregateMembershipReference[] = []
  for (const provider of config.providers ?? []) {
    if (provider.type !== 'aggregate') continue
    for (const model of provider.models ?? []) {
      const members = model.members ?? []
      members.forEach((member, index) => {
        if (!aggregateMemberMatches(member.target, model.id, row)) return
        memberships.push({
          providerId: provider.id,
          providerLabel: provider.label || provider.id,
          modelId: model.id,
          modelLabel: model.label,
          index: index + 1
        })
      })
    }
  }
  return memberships
}

export function useCatalogRows(
  providers: ProviderConfig[] | undefined,
  statsRows: ModelUsageMetric[] | undefined
): ModelCatalogRow[] {
  return useMemo(() => buildCatalogRows(providers, statsRows), [providers, statsRows])
}
