import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useNavigate, useSearchParams } from 'react-router-dom'
import { currentHistoryIdx } from '@/lib/history'
import { useApiQuery } from '@/hooks/useApiQuery'
import type { ModelUsageMetric } from '@/pages/dashboard/types'
import type { WorkbenchConfigState } from '@/pages/workbench/useWorkbenchConfig'
import type { ApiError } from '@/services/api'
import { queryKeys } from '@/services/queryKeys'
import { statsApi } from '@/services/stats'
import type { ProviderConfig } from '@/types/providers'
import {
  buildModelReferences,
  filterCatalogRows,
  findAggregateMemberships,
  sortCatalogRows,
  useCatalogRows
} from './useModelsCatalog'
import type { ModelFilters } from './types'

export const MODEL_STATS_DAYS = 7
export const MODEL_STATS_LIMIT = 50

const EMPTY_FILTERS: ModelFilters = {
  search: '',
  providerId: 'all',
  protocol: 'all',
  status: 'all'
}

/**
 * State of the models catalog: config-derived rows, optional 7-day stats,
 * client-side filters, one-shot deep-link selection and the selected row's
 * routing references. Stats never block the catalog — config rows render even
 * while the stats query is loading or failing.
 */
export function useModelsPageState(base: WorkbenchConfigState) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const [searchParams, setSearchParams] = useSearchParams()
  const providerParam = searchParams.get('provider')
  const modelParam = searchParams.get('model')

  const statsQuery = useApiQuery<ModelUsageMetric[], ApiError>(
    queryKeys.stats.model(MODEL_STATS_DAYS, MODEL_STATS_LIMIT),
    statsApi.modelRequest({ days: MODEL_STATS_DAYS, limit: MODEL_STATS_LIMIT }),
    { retry: false, refetchOnWindowFocus: false }
  )

  const rows = useCatalogRows(base.config?.providers, statsQuery.data)

  const [filters, setFilters] = useState<ModelFilters>(EMPTY_FILTERS)
  const [sortByRequests, setSortByRequests] = useState(false)
  const [selectedKey, setSelectedKey] = useState<string | null>(null)
  /** History index a row click pushed the detail onto, if any. */
  const openedDetailIdxRef = useRef<number | null>(null)
  /** A close already stepped back and is waiting for that popstate. */
  const closeBackPendingRef = useRef(false)

  const updateFilter = useCallback(<K extends keyof ModelFilters>(key: K, value: ModelFilters[K]) => {
    setFilters((previous) => ({ ...previous, [key]: value }))
  }, [])

  const resetFilters = useCallback(() => setFilters(EMPTY_FILTERS), [])

  // `/models?provider=<id>&model=<id>` is the shareable address of a model
  // detail: every query change (row click, copy, reload, back/forward)
  // selects the same row, and an id that no longer exists clears the panel
  // instead of silently showing an unrelated model.
  const appliedParamRef = useRef<string | null>(null)
  useEffect(() => {
    if (!base.config) return
    const signature = `${providerParam ?? ''}\u0000${modelParam ?? ''}`
    if (appliedParamRef.current === signature) return
    appliedParamRef.current = signature
    // Any address change (popstate, forward, a palette jump) ends a pending close.
    closeBackPendingRef.current = false

    if (!providerParam && !modelParam) {
      setSelectedKey(null)
      return
    }
    const match = rows.find(
      (row) =>
        (!providerParam || row.providerId === providerParam) &&
        (!modelParam || row.modelId === modelParam)
    )
    setSelectedKey(match?.key ?? null)
  }, [base.config, modelParam, providerParam, rows])

  const setSelection = useCallback(
    (key: string | null, options?: { replace?: boolean }) => {
      // Closing a detail that a row click pushed steps back to the catalog
      // instead of replacing the entry (which left a same-URL "back" press
      // that did nothing). The index is remembered (not cleared) so a forward
      // revisit of the same entry still steps back; deep links never pushed,
      // so they close by replacing the params away.
      if (
        key === null &&
        !options?.replace &&
        selectedKey !== null &&
        openedDetailIdxRef.current !== null &&
        currentHistoryIdx() === openedDetailIdxRef.current
      ) {
        if (closeBackPendingRef.current) return
        closeBackPendingRef.current = true
        setSelectedKey(null)
        navigate(-1)
        return
      }
      if (key !== null && selectedKey === null) {
        // The push lands on the next index.
        const idx = currentHistoryIdx()
        openedDetailIdxRef.current = idx === null ? null : idx + 1
      }
      setSelectedKey(key)
      const row = key ? rows.find((candidate) => candidate.key === key) : null
      setSearchParams(
        (previous) => {
          const next = new URLSearchParams(previous)
          next.delete('provider')
          next.delete('model')
          if (row) {
            next.set('provider', row.providerId)
            next.set('model', row.modelId)
          }
          return next
        },
        // Closing (key === null) replaces too: the deep link was the entry we
        // landed on, so leaving a same-URL history entry behind only creates a
        // dead Back press that reopens the panel.
        { replace: options?.replace ?? (key === null || selectedKey !== null) }
      )
    },
    [navigate, rows, selectedKey, setSearchParams]
  )

  // Drop a selection that disappeared after a config refetch.
  useEffect(() => {
    if (selectedKey && !rows.some((row) => row.key === selectedKey)) {
      setSelectedKey(null)
    }
  }, [rows, selectedKey])

  // Scroll a deep-linked row into view once it has been selected.
  const rowRefs = useRef(new Map<string, HTMLTableRowElement>())
  const registerRow = useCallback((key: string, node: HTMLTableRowElement | null) => {
    if (node) rowRefs.current.set(key, node)
    else rowRefs.current.delete(key)
  }, [])
  useEffect(() => {
    if (!selectedKey) return
    rowRefs.current.get(selectedKey)?.scrollIntoView({ block: 'nearest' })
  }, [selectedKey])

  const filteredRows = useMemo(
    () => sortCatalogRows(filterCatalogRows(rows, filters), sortByRequests),
    [rows, filters, sortByRequests]
  )

  const selectedRow = useMemo(
    () => rows.find((row) => row.key === selectedKey) ?? null,
    [rows, selectedKey]
  )

  const selectedProvider: ProviderConfig | null = useMemo(
    () => base.config?.providers.find((provider) => provider.id === selectedRow?.providerId) ?? null,
    [base.config, selectedRow]
  )

  const references = useMemo(
    () => buildModelReferences(base.config, base.customEndpoints, selectedRow),
    [base.config, base.customEndpoints, selectedRow]
  )

  const aggregateMemberships = useMemo(
    () => findAggregateMemberships(base.config, selectedRow),
    [base.config, selectedRow]
  )

  const providerOptions = useMemo(
    () =>
      (base.config?.providers ?? []).map((provider) => ({
        value: provider.id,
        label: provider.label || provider.id
      })),
    [base.config]
  )

  const configError =
    !base.config && base.configQuery.isError
      ? base.configQuery.error?.message ?? t('common.status.error')
      : null

  return {
    t,
    config: base.config,
    customEndpoints: base.customEndpoints,
    costCurrency: base.config?.billing?.displayCurrency ?? 'CNY',
    configPending: base.configQuery.isPending || (!base.config && base.configQuery.isFetching),
    configError,
    retryConfig: () => void base.configQuery.refetch(),
    statsPending: statsQuery.isPending,
    statsStale: !statsQuery.isPending && statsQuery.isFetching,
    statsError: statsQuery.isError ? statsQuery.error?.message ?? t('common.status.error') : null,
    retryStats: () => void statsQuery.refetch(),
    rows,
    filteredRows,
    providerOptions,
    filters,
    updateFilter,
    resetFilters,
    sortByRequests,
    toggleSortByRequests: () => setSortByRequests((previous) => !previous),
    selectedRow,
    selectedProvider,
    selectedKey,
    selectRow: setSelection,
    missingSelection:
      Boolean(providerParam || modelParam) && rows.length > 0 && selectedKey === null,
    references,
    aggregateMemberships,
    registerRow
  }
}

export type ModelsPageState = ReturnType<typeof useModelsPageState>
