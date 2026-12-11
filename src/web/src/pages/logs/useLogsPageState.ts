import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate, useSearchParams } from 'react-router-dom'
import { currentHistoryIdx } from '../../lib/history'
import { useQueryClient } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'
import { useToast } from '@/providers/ToastProvider'
import { useApiQuery } from '@/hooks/useApiQuery'
import { usePersistentState } from '@/hooks/usePersistentState'
import { type ApiError } from '@/services/api'
import { gatewayApi, type ProviderSummary } from '@/services/gateway'
import { logsApi } from '@/services/logs'
import { queryKeys } from '@/services/queryKeys'
import { storageKeys } from '@/services/storageKeys'
import type { LogListResponse } from '@/types/logs'
import type { ApiKeySummary } from '@/types/apiKeys'
import type { CustomEndpointsResponse } from '@/types/endpoints'
import type { GatewayConfig } from '@/types/providers'
import { useLogExport } from './useLogExport'
import { useLogsTablePreferences } from './useLogsTablePreferences'
import {
  LOG_COLUMN_ORDER,
  PAGE_SIZE_OPTIONS,
  dateStringDaysAgo,
  deriveTimePreset,
  loadStoredPageSize,
  localDateTimeString,
  toTimestamp,
  isSameDateFilter,
  type DateInput,
  type QuickView,
  type StatusFilter,
  type TimePreset
} from './shared'

const AUTO_REFRESH_INTERVAL_MS = 3_000
// Only auto-scroll back to the top when the user is already near the top,
// so polling never yanks the page away from someone reading older rows.
const AUTO_SCROLL_TOP_THRESHOLD_PX = 200

/** URL params that describe the logs scope (never secrets or payloads). */
const URL_FILTER_KEYS = [
  'status',
  'endpoint',
  'provider',
  'model',
  'clientKind',
  'session',
  'apiKeys',
  'from',
  'to',
  'q'
] as const

/** Every param, verbatim and order-independent; includes unknown keys. */
function rawParamSignature(params: URLSearchParams): string {
  const entries: string[] = []
  for (const [key, value] of params) entries.push(`${key}=${value}`)
  return entries.sort().join('&')
}

/** Same normalisation the URL writer uses, so both sides can be compared. */
function stateScopeSignature(state: {
  providerFilter: string
  endpointFilter: string
  modelFilter: string
  clientKindFilter: string
  sessionFilter: string
  statusFilter: StatusFilter
  searchFilter: string
  fromDate: DateInput
  toDate: DateInput
  selectedApiKeys: number[]
  page: number
}): string {
  const params = new URLSearchParams()
  if (state.providerFilter !== 'all') params.set('provider', state.providerFilter)
  if (state.endpointFilter !== 'all') params.set('endpoint', state.endpointFilter)
  if (state.modelFilter.trim()) params.set('model', state.modelFilter.trim())
  if (state.clientKindFilter !== 'all') params.set('clientKind', state.clientKindFilter)
  if (state.sessionFilter.trim()) params.set('session', state.sessionFilter.trim())
  if (state.statusFilter !== 'all') params.set('status', state.statusFilter)
  if (state.searchFilter.trim()) params.set('q', state.searchFilter.trim())
  if (state.fromDate) params.set('from', state.fromDate)
  if (state.toDate) params.set('to', state.toDate)
  if (state.selectedApiKeys.length > 0) {
    params.set('apiKeys', [...state.selectedApiKeys].sort((left, right) => left - right).join(','))
  }
  if (state.page > 1) params.set('page', String(state.page))
  return rawParamSignature(params)
}

interface LogsScopeState {
  providerFilter: string
  endpointFilter: string
  modelFilter: string
  clientKindFilter: string
  sessionFilter: string
  statusFilter: StatusFilter
  searchFilter: string
  fromDate: DateInput
  toDate: DateInput
  selectedApiKeys: number[]
  page: number
}

function parsePage(value: string | null): number {
  const parsed = Number(value)
  return Number.isInteger(parsed) && parsed > 0 ? parsed : 1
}


/**
 * Read the scope out of the URL into *expressible* state.
 *
 * The old code fed the raw query string into the pending-signature and waited
 * for the state to match it. A malformed value the state cannot represent
 * (`?status=bogus`, `?status=`, `?provider=`) therefore never matched: the
 * pending scope stayed set forever and every later filter edit stopped
 * writing back to the URL. Normalizing here means the signature is always one
 * the state can catch up to, and the writer then drops the bad params.
 */
function readUrlScope(params: URLSearchParams): { state: LogsScopeState; signature: string } {
  const status = params.get('status')
  const apiKeys = params
    .getAll('apiKeys')
    .flatMap((value) => value.split(','))
    .map((value) => Number(value))
    .filter((value) => Number.isInteger(value) && value > 0)
  const state: LogsScopeState = {
    providerFilter: params.get('provider') || 'all',
    endpointFilter: params.get('endpoint') || 'all',
    modelFilter: params.get('model') || '',
    clientKindFilter: params.get('clientKind') || 'all',
    sessionFilter: params.get('session') || '',
    statusFilter: status === 'success' || status === 'error' ? status : 'all',
    searchFilter: params.get('q') || '',
    fromDate: params.get('from') || '',
    toDate: params.get('to') || '',
    selectedApiKeys: apiKeys,
    page: parsePage(params.get('page'))
  }
  return { state, signature: stateScopeSignature(state) }
}

export function useLogsPageState() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { pushToast } = useToast()
  const queryClient = useQueryClient()
  // Scope filters live in the URL, not localStorage: a copied address, a
  // reload and browser back/forward must all restore the same view, and two
  // drill-downs in one mount (session A → session B) must not inherit A.
  // localStorage keeps only view preferences (density, columns, page size).
  const [providerFilter, setProviderFilter] = useState<string>('all')
  const [endpointFilter, setEndpointFilter] = useState<string>('all')
  const [modelFilter, setModelFilter] = useState('')
  const [clientKindFilter, setClientKindFilter] = useState<string>('all')
  const [sessionFilter, setSessionFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all')
  const [fromDate, setFromDate] = useState<DateInput>('')
  const [toDate, setToDate] = useState<DateInput>('')
  const [page, setPage] = useState(1)
  // Free-text search is a transient "what am I looking at right now" input,
  // not a long-lived scope like the persisted filters: it resets on reload.
  const [searchFilter, setSearchFilter] = useState('')
  const [autoRefresh, setAutoRefresh] = usePersistentState<boolean>(
    storageKeys.logs.autoRefresh,
    true
  )
  const [pageSize, setPageSize] = usePersistentState<number>(
    storageKeys.logs.pageSize,
    loadStoredPageSize,
    {
      serialize: (value) => String(value),
      deserialize: (raw) => {
        const next = Number(raw)
        return PAGE_SIZE_OPTIONS.includes(next) ? next : PAGE_SIZE_OPTIONS[0]
      }
    }
  )
  const [selectedLogId, setSelectedLogId] = useState<number | null>(null)
  const [isDetailOpen, setIsDetailOpen] = useState(false)
  /** History index the row click pushed the inspector onto, if any. */
  const openedDetailIdxRef = useRef<number | null>(null)
  /** A close already stepped back and is waiting for that popstate. */
  const closeBackPendingRef = useRef(false)
  const [expandedLogId, setExpandedLogId] = useState<number | null>(null)
  // Auto-refresh only while the user is at the top of the list: prepending
  // rows mid-read shifts content under the cursor every 3s.
  const [scrolledAwayFromTop, setScrolledAwayFromTop] = useState(false)

  useEffect(() => {
    // The console scrolls inside the app shell (`app-scroll`), not the window:
    // window.scrollY stays 0 there, so listening to it never paused refresh.
    const scroller = document.querySelector<HTMLElement>('[data-testid="app-scroll"]')
    const scrollTop = () => (scroller ? scroller.scrollTop : window.scrollY)
    const onScroll = () => {
      setScrolledAwayFromTop(scrollTop() >= AUTO_SCROLL_TOP_THRESHOLD_PX)
    }
    onScroll()
    const target: EventTarget = scroller ?? window
    target.addEventListener('scroll', onScroll, { passive: true })
    return () => target.removeEventListener('scroll', onScroll)
  }, [])
  const [selectedApiKeys, setSelectedApiKeys] = useState<number[]>([])
  // Advanced filters start collapsed on every screen: the compact bar (search,
  // status, client) answers most questions. The toggle is session-only.
  const [filtersExpanded, setFiltersExpanded] = useState(false)
  const {
    resetVisibleColumns,
    rowDensity,
    setRowDensity,
    showScrollHint,
    tableScrollRef,
    toggleColumn,
    visibleColumnCount,
    visibleColumns,
    visibleColumnSet,
    autoHiddenColumns,
    effectiveVisibleColumns,
    effectiveVisibleColumnCount,
    effectiveVisibleColumnSet
  } = useLogsTablePreferences()
  const [searchParams, setSearchParams] = useSearchParams()
  // Two-way sync between the URL scope and the filter state. The URL is
  // authoritative whenever it carries scope params (deep link, reload,
  // browser back/forward, a second drill-down in the same mount); edits made
  // in the UI are written back with `replace` so history stays about
  // navigation, not keystrokes. `requestId` is handled separately so the
  // drawer can be opened and closed without touching the filters.
  const urlScope = readUrlScope(searchParams).signature
  const lastSeenUrlScope = useRef<string | null>(null)
  /** Scope the URL effect has applied but the state has not caught up with. */
  const pendingScope = useRef<string | null>(null)
  /** Scope the URL effect applied last; the page-reset effect must not undo it. */
  const urlAppliedScope = useRef<LogsScopeState | null>(null)
  useEffect(() => {
    const { state, signature } = readUrlScope(searchParams)
    if (lastSeenUrlScope.current === signature) return
    lastSeenUrlScope.current = signature
    pendingScope.current = signature
    urlAppliedScope.current = state

    // A deep link (and an empty URL after back/forward) describes a complete
    // scope, so start from a clean slate instead of intersecting with
    // whatever filters are currently open.
    setProviderFilter(state.providerFilter)
    setEndpointFilter(state.endpointFilter)
    setModelFilter(state.modelFilter)
    setClientKindFilter(state.clientKindFilter)
    setSessionFilter(state.sessionFilter)
    setStatusFilter(state.statusFilter)
    setFromDate(state.fromDate)
    setToDate(state.toDate)
    setSelectedApiKeys(state.selectedApiKeys)
    setSearchFilter(state.searchFilter)
    setPage(state.page)
  }, [searchParams, urlScope])

  // UI state → URL. Waits until the state matches what the URL effect applied,
  // otherwise the first render after a deep link would immediately replace the
  // incoming scope with the still-default state. `view` and `requestId` are
  // preserved so switching tabs or opening the inspector never drops scope.
  useEffect(() => {
    const currentStateScope = stateScopeSignature({
      providerFilter,
      endpointFilter,
      modelFilter,
      clientKindFilter,
      sessionFilter,
      statusFilter,
      searchFilter,
      fromDate,
      toDate,
      selectedApiKeys,
      page
    })
    if (pendingScope.current !== null) {
      if (currentStateScope !== pendingScope.current) return
      pendingScope.current = null
    }

    const next = new URLSearchParams(searchParams)
    for (const key of URL_FILTER_KEYS) next.delete(key)

    if (providerFilter !== 'all') next.set('provider', providerFilter)
    if (endpointFilter !== 'all') next.set('endpoint', endpointFilter)
    if (modelFilter.trim()) next.set('model', modelFilter.trim())
    if (clientKindFilter !== 'all') next.set('clientKind', clientKindFilter)
    if (sessionFilter.trim()) next.set('session', sessionFilter.trim())
    if (statusFilter !== 'all') next.set('status', statusFilter)
    if (searchFilter.trim()) next.set('q', searchFilter.trim())
    if (fromDate) next.set('from', fromDate)
    if (toDate) next.set('to', toDate)
    if (selectedApiKeys.length > 0) next.set('apiKeys', selectedApiKeys.join(','))
    if (page > 1) next.set('page', String(page))
    else next.delete('page')

    // Compare the *raw* params so unrepresentable leftovers (`?status=bogus`)
    // get cleaned instead of surviving because the normalized scope matches.
    if (rawParamSignature(next) === rawParamSignature(searchParams)) return
    lastSeenUrlScope.current = currentStateScope
    setSearchParams(next, { replace: true })
  }, [
    clientKindFilter,
    endpointFilter,
    fromDate,
    modelFilter,
    page,
    providerFilter,
    searchFilter,
    searchParams,
    selectedApiKeys,
    sessionFilter,
    setSearchParams,
    statusFilter,
    toDate,
    urlScope
  ])

  const deferredModelFilter = useDeferredValue(modelFilter)
  const appliedModelFilter = modelFilter === '' ? '' : deferredModelFilter
  const deferredSessionFilter = useDeferredValue(sessionFilter)
  const appliedSessionFilter = sessionFilter === '' ? '' : deferredSessionFilter
  const deferredSearchFilter = useDeferredValue(searchFilter)
  const appliedSearchFilter = searchFilter === '' ? '' : deferredSearchFilter

  const filterResetDeps = [
    providerFilter,
    endpointFilter,
    appliedModelFilter,
    clientKindFilter,
    appliedSessionFilter,
    appliedSearchFilter,
    statusFilter,
    fromDate,
    toDate,
    pageSize,
    selectedApiKeys
  ] as const

  useEffect(() => {
    setExpandedLogId(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, filterResetDeps)

  useEffect(() => {
    // A URL application (deep link, back/forward, a shared page link) sets the
    // page itself — resetting it here would immediately undo `?page=3` and
    // make the address unresumable. Two things decide whether this run is
    // that application catching up or a real user edit:
    //   - the patch matching the URL scope exactly means the state has caught
    //     up, so the URL's page stays,
    //   - a still-pending write-back means the state is one render behind the
    //     URL effect (the defaults are not a user edit).
    // Anything else is a filter the user changed, which repositions to page 1.
    const applied = urlAppliedScope.current
    if (applied) {
      if (
        applied.providerFilter === providerFilter &&
        applied.endpointFilter === endpointFilter &&
        applied.modelFilter === modelFilter &&
        applied.clientKindFilter === clientKindFilter &&
        applied.sessionFilter === sessionFilter &&
        applied.statusFilter === statusFilter &&
        applied.searchFilter === searchFilter &&
        applied.fromDate === fromDate &&
        applied.toDate === toDate &&
        applied.selectedApiKeys.join(',') === selectedApiKeys.join(',')
      ) {
        // Keep the marker: `useDeferredValue` re-fires this effect once the
        // deferred filter catches up, and that run must still recognise the
        // URL application rather than reset its page.
        return
      }
      if (pendingScope.current !== null) return
      urlAppliedScope.current = null
    }
    setPage(1)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, filterResetDeps)

  // Page size is not part of the URL scope, so the URL-application check above
  // cannot tell this change apart from the defaults — and when its marker is
  // still set (a deep link was just applied) it returns early. Changing the
  // page size is always a user edit, so reposition to the first page here.
  // The out-of-range clamp below also reacts to the same commit; the ref tells
  // it to skip, otherwise its (later) setPage(totalPages) would win.
  const previousPageSize = useRef(pageSize)
  const pageResetBySize = useRef(false)
  useEffect(() => {
    if (previousPageSize.current === pageSize) return
    previousPageSize.current = pageSize
    pageResetBySize.current = true
    setPage(1)
  }, [pageSize])

  const queryParams = useMemo(() => {
    const params: Record<string, unknown> = {
      limit: pageSize,
      offset: (page - 1) * pageSize
    }

    if (providerFilter !== 'all') {
      params.provider = providerFilter
    }
    if (endpointFilter !== 'all') {
      params.endpoint = endpointFilter
    }
    if (appliedModelFilter.trim().length > 0) {
      params.model = appliedModelFilter.trim()
    }
    if (clientKindFilter !== 'all') {
      params.clientKind = clientKindFilter
    }
    if (appliedSessionFilter.trim().length > 0) {
      params.session = appliedSessionFilter.trim()
    }
    if (statusFilter !== 'all') {
      params.status = statusFilter
    }
    if (appliedSearchFilter.trim().length > 0) {
      params.q = appliedSearchFilter.trim()
    }

    const fromTs = toTimestamp(fromDate)
    const toTs = toTimestamp(toDate, true)
    if (fromTs !== undefined) {
      params.from = fromTs
    }
    if (toTs !== undefined) {
      params.to = toTs
    }
    if (selectedApiKeys.length > 0) {
      params.apiKeys = selectedApiKeys.join(',')
    }

    return params
  }, [appliedModelFilter, appliedSearchFilter, appliedSessionFilter, clientKindFilter, endpointFilter, fromDate, page, pageSize, providerFilter, selectedApiKeys, statusFilter, toDate])

  const logsQuery = useApiQuery<LogListResponse, ApiError>(
    queryKeys.logs.list(queryParams),
    logsApi.listRequest(queryParams),
    {
      gcTime: 60_000,
      // Poll only on the first page (newest logs live there); paging through
      // history stays stable instead of jumping on every refresh. Pause while
      // a row is expanded or the detail drawer is open so the panel under the
      // user does not shift mid-read.
      refetchInterval:
        autoRefresh && page === 1 && expandedLogId === null && !isDetailOpen && !scrolledAwayFromTop
          ? AUTO_REFRESH_INTERVAL_MS
          : false
    }
  )
  const providersQuery = useApiQuery<ProviderSummary[], ApiError>(
    queryKeys.providers.all(),
    gatewayApi.providersRequest()
  )
  const apiKeysQuery = useApiQuery<ApiKeySummary[], ApiError>(
    queryKeys.apiKeys.all(),
    { url: '/api/keys', method: 'GET' }
  )
  const customEndpointsQuery = useApiQuery<CustomEndpointsResponse, ApiError>(
    queryKeys.customEndpoints.all(),
    { url: '/api/custom-endpoints', method: 'GET' }
  )
  const exportConfigQuery = useApiQuery<GatewayConfig, ApiError>(
    queryKeys.config.exportTimeout(),
    gatewayApi.configRequest()
  )

  useEffect(() => {
    if (!logsQuery.isError || !logsQuery.error) return
    pushToast({
      title: t('logs.toast.listError.title'),
      description: t('logs.toast.listError.desc', { message: logsQuery.error.message }),
      variant: 'error'
    })
  }, [logsQuery.error, logsQuery.isError, pushToast, t])

  useEffect(() => {
    if (!providersQuery.isError || !providersQuery.error) return
    pushToast({
      title: t('logs.toast.providerError.title'),
      description: t('logs.toast.providerError.desc', { message: providersQuery.error.message }),
      variant: 'error'
    })
  }, [providersQuery.error, providersQuery.isError, pushToast, t])

  const total = logsQuery.data?.total ?? 0
  const totalPages = total > 0 ? Math.ceil(total / pageSize) : 0
  const items = logsQuery.data?.items ?? []
  /** Display currency of per-record cost fields (billing, v0.16). */
  const costCurrency = logsQuery.data?.cost_currency
  const exportTimeoutMs = useMemo(() => {
    const timeoutSeconds = exportConfigQuery.data?.logExportTimeoutSeconds
    if (typeof timeoutSeconds === 'number' && Number.isFinite(timeoutSeconds)) {
      const boundedSeconds = Math.min(Math.max(Math.round(timeoutSeconds), 5), 600)
      return boundedSeconds * 1000
    }
    return 60_000
  }, [exportConfigQuery.data?.logExportTimeoutSeconds])

  useEffect(() => {
    // The page-size reset above already repositioned this commit; clamping the
    // stale page against the new total would overwrite it (page 3 of 3 -> 50
    // per page used to settle on page 2 instead of page 1). Keep `pageSize` in
    // the deps so this branch always clears the marker.
    if (pageResetBySize.current) {
      pageResetBySize.current = false
      return
    }
    if (totalPages > 0 && page > totalPages) {
      setPage(totalPages)
    }
  }, [page, pageSize, totalPages])

  const providerOptions = providersQuery.data ?? []
  const providerLabelMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const provider of providerOptions) {
      if (provider.id) {
        map.set(provider.id, provider.label ?? provider.id)
      }
    }
    return map
  }, [providerOptions])

  const endpointLabelMap = useMemo(() => {
    const map = new Map<string, string>()
    map.set('anthropic', t('logs.filters.endpointAnthropic'))
    map.set('openai', t('logs.filters.endpointOpenAI'))
    for (const endpoint of customEndpointsQuery.data?.endpoints ?? []) {
      map.set(endpoint.id, endpoint.label || endpoint.id)
    }
    return map
  }, [customEndpointsQuery.data?.endpoints, t])

  const activeFilters = useMemo(() => {
    const filters: Array<{ key: string; label: string; onRemove: () => void }> = []
    // Timestamp-form values come from the hour-granularity presets; show them
    // as "date time" instead of a raw ISO string.
    const formatDateFilter = (value: string) =>
      value.includes('T') ? value.slice(0, 16).replace('T', ' ') : value
    if (appliedSearchFilter.trim()) {
      filters.push({
        key: 'search',
        label: `${t('logs.filters.search')}: ${appliedSearchFilter.trim()}`,
        onRemove: () => setSearchFilter('')
      })
    }
    if (providerFilter !== 'all') {
      const providerLabel = providerLabelMap.get(providerFilter) ?? providerFilter
      filters.push({
        key: 'provider',
        label: `${t('logs.filters.provider')}: ${providerLabel}`,
        onRemove: () => setProviderFilter('all')
      })
    }
    if (endpointFilter !== 'all') {
      const endpointLabel = endpointLabelMap.get(endpointFilter) ?? endpointFilter
      filters.push({
        key: 'endpoint',
        label: `${t('logs.filters.endpoint')}: ${endpointLabel}`,
        onRemove: () => setEndpointFilter('all')
      })
    }
    if (appliedModelFilter.trim()) {
      filters.push({
        key: 'model',
        label: `${t('logs.filters.modelId')}: ${appliedModelFilter.trim()}`,
        onRemove: () => setModelFilter('')
      })
    }
    if (clientKindFilter !== 'all') {
      filters.push({
        key: 'clientKind',
        label: `${t('logs.filters.clientKind')}: ${t(`dashboard.usage.clientKinds.${clientKindFilter}`, { defaultValue: clientKindFilter })}`,
        onRemove: () => setClientKindFilter('all')
      })
    }
    if (appliedSessionFilter.trim()) {
      filters.push({
        key: 'session',
        label: `${t('logs.filters.session')}: ${appliedSessionFilter.trim()}`,
        onRemove: () => setSessionFilter('')
      })
    }
    if (statusFilter !== 'all') {
      const statusLabel = statusFilter === 'success'
        ? t('logs.filters.statusSuccess')
        : t('logs.filters.statusError')
      filters.push({
        key: 'status',
        label: `${t('logs.filters.status')}: ${statusLabel}`,
        onRemove: () => setStatusFilter('all')
      })
    }
    if (fromDate) {
      filters.push({
        key: 'from',
        label: `${t('logs.filters.startDate')}: ${formatDateFilter(fromDate)}`,
        onRemove: () => setFromDate('')
      })
    }
    if (toDate) {
      filters.push({
        key: 'to',
        label: `${t('logs.filters.endDate')}: ${formatDateFilter(toDate)}`,
        onRemove: () => setToDate('')
      })
    }
    if (selectedApiKeys.length > 0) {
      filters.push({
        key: 'apiKeys',
        label: t('logs.filters.apiKeySelected', { count: selectedApiKeys.length }),
        onRemove: () => setSelectedApiKeys([])
      })
    }
    return filters
  }, [appliedModelFilter, appliedSearchFilter, appliedSessionFilter, clientKindFilter, endpointFilter, endpointLabelMap, fromDate, providerFilter, providerLabelMap, selectedApiKeys.length, statusFilter, t, toDate])

  const apiKeys = apiKeysQuery.data ?? []
  const apiKeyMap = useMemo(() => {
    const map = new Map<number, ApiKeySummary>()
    for (const key of apiKeys) {
      map.set(key.id, key)
    }
    return map
  }, [apiKeys])

  const columnOptions = useMemo(
    () => LOG_COLUMN_ORDER.map((id) => ({
      id,
      label: t(`logs.table.columns.${id}` as const)
    })),
    [t]
  )
  // Local-calendar "today" so the quick view matches what a native
  // <input type="date"> would select in this timezone. toISOString() would
  // shift non-UTC users onto yesterday around midnight.
  const todayString = useMemo(() => {
    const now = new Date()
    return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`
  }, [])

  // The compact time selector is a view over fromDate/toDate: presets write
  // that scope, and an explicit "custom" click only reveals the date inputs.
  const [timePreset, setTimePreset] = useState<TimePreset>(() =>
    deriveTimePreset(fromDate, toDate, todayString)
  )
  useEffect(() => {
    setTimePreset(deriveTimePreset(fromDate, toDate, todayString))
  }, [fromDate, toDate, todayString])

  // "Last 24 hours" is stored as an absolute timestamp (the date scope is what
  // deep links, exports and the advanced date inputs share). Roll the anchor
  // forward so an open tab or a next-day reload does not keep a stale window
  // while the selector still claims "last 24 hours".
  useEffect(() => {
    if (timePreset !== 'last24h') return
    const rollWindow = () => {
      setFromDate(localDateTimeString(new Date(Date.now() - 24 * 60 * 60 * 1000)))
    }
    // Re-anchor on mount/selection too: a reload starts from a persisted
    // timestamp that may be hours old.
    rollWindow()
    const timer = window.setInterval(rollWindow, 60_000)
    return () => window.clearInterval(timer)
  }, [timePreset, setFromDate])

  const applyTimePreset = useCallback((preset: TimePreset) => {
    setTimePreset(preset)
    if (preset === 'all') {
      setFromDate('')
      setToDate('')
      return
    }
    if (preset === 'today') {
      setFromDate(todayString)
      setToDate(todayString)
      return
    }
    if (preset === 'last24h') {
      setFromDate(localDateTimeString(new Date(Date.now() - 24 * 60 * 60 * 1000)))
      setToDate('')
      return
    }
    if (preset === 'last7d') {
      setFromDate(dateStringDaysAgo(todayString, 6))
      setToDate(todayString)
    }
    // `custom`: leave the existing scope untouched; the card expands and
    // focuses the advanced date inputs.
  }, [setFromDate, setToDate, todayString])

  const activeQuickView = useMemo<QuickView | null>(() => {
    // Client-kind, session and free-text search filters are orthogonal to
    // every preset; while any is set no quick view can claim the current state.
    const hasExtras =
      clientKindFilter !== 'all' ||
      appliedSessionFilter.trim() !== '' ||
      appliedSearchFilter.trim() !== ''
    if (hasExtras) {
      return null
    }
    if (
      providerFilter === 'all' &&
      endpointFilter === 'all' &&
      appliedModelFilter.trim() === '' &&
      statusFilter === 'all' &&
      fromDate === '' &&
      toDate === '' &&
      selectedApiKeys.length === 0
    ) {
      return 'all'
    }
    if (
      statusFilter === 'error' &&
      endpointFilter === 'all' &&
      providerFilter === 'all' &&
      appliedModelFilter.trim() === '' &&
      fromDate === '' &&
      toDate === '' &&
      selectedApiKeys.length === 0
    ) {
      return 'errors'
    }
    if (
      isSameDateFilter(fromDate, toDate, todayString) &&
      endpointFilter === 'all' &&
      providerFilter === 'all' &&
      appliedModelFilter.trim() === '' &&
      statusFilter === 'all' &&
      selectedApiKeys.length === 0
    ) {
      return 'today'
    }
    if (
      endpointFilter === 'anthropic' &&
      providerFilter === 'all' &&
      appliedModelFilter.trim() === '' &&
      statusFilter === 'all' &&
      fromDate === '' &&
      toDate === '' &&
      selectedApiKeys.length === 0
    ) {
      return 'anthropic'
    }
    if (
      endpointFilter === 'openai' &&
      providerFilter === 'all' &&
      appliedModelFilter.trim() === '' &&
      statusFilter === 'all' &&
      fromDate === '' &&
      toDate === '' &&
      selectedApiKeys.length === 0
    ) {
      return 'openai'
    }
    return null
  }, [appliedModelFilter, appliedSearchFilter, appliedSessionFilter, clientKindFilter, endpointFilter, fromDate, providerFilter, selectedApiKeys.length, statusFilter, toDate, todayString])

  const handleResetFilters = useCallback(() => {
    setProviderFilter('all')
    setModelFilter('')
    setClientKindFilter('all')
    setSessionFilter('')
    setEndpointFilter('all')
    setStatusFilter('all')
    setFromDate('')
    setToDate('')
    setSelectedApiKeys([])
    setSearchFilter('')
    // The derive effect only fires when the dates change; resetting an already
    // empty "custom" scope must still put the selector back on 全部时间.
    setTimePreset('all')
  }, [])

  const applyQuickView = useCallback((view: QuickView) => {
    setPage(1)
    handleResetFilters()

    if (view === 'all') return
    if (view === 'errors') {
      setStatusFilter('error')
      return
    }
    if (view === 'today') {
      setFromDate(todayString)
      setToDate(todayString)
      return
    }
    if (view === 'anthropic') {
      setEndpointFilter('anthropic')
      return
    }
    if (view === 'openai') {
      setEndpointFilter('openai')
    }
  }, [handleResetFilters, todayString])

  const { exporting, handleExport } = useLogExport({
    exportTimeoutMs,
    queryParams,
    total
  })

  // The inspector is addressable too: `?requestId=<id>` opens it, closing
  // removes the param, and browser back/forward reopens or dismisses it
  // without disturbing the filtered list behind it.
  const requestIdParam = searchParams.get('requestId')
  useEffect(() => {
    // Any address change (popstate, forward, a new open) ends the pending close.
    closeBackPendingRef.current = false
    if (requestIdParam === null) {
      setIsDetailOpen(false)
      return
    }
    const id = Number(requestIdParam)
    if (!Number.isInteger(id) || id <= 0) {
      // `?requestId=abc` matches nothing; leaving it in place would keep a
      // broken param alive across every scope write-back. Drop it in place.
      setSearchParams(
        (previous) => {
          const next = new URLSearchParams(previous)
          next.delete('requestId')
          return next
        },
        { replace: true }
      )
      return
    }
    queryClient.removeQueries({ queryKey: ['logs', 'detail'], type: 'inactive' })
    setSelectedLogId(id)
    setIsDetailOpen(true)
  }, [queryClient, requestIdParam, setSearchParams])

  const handleOpenDetail = useCallback(
    (id: number) => {
      setSelectedLogId(id)
      setIsDetailOpen(true)
      // Opening from the list pushes one addressable entry; switching rows
      // while the inspector is already open replaces it so the history does
      // not accumulate one entry per click. Remember which history index the
      // push landed on so closing it (including after a back-then-forward
      // revisit) steps back instead of leaving a duplicate list entry.
      if (!isDetailOpen) {
        const idx = currentHistoryIdx()
        openedDetailIdxRef.current = idx === null ? null : idx + 1
      }
      setSearchParams(
        (previous) => {
          const next = new URLSearchParams(previous)
          next.set('requestId', String(id))
          return next
        },
        { replace: isDetailOpen }
      )
    },
    [isDetailOpen, setSearchParams]
  )

  const handleCloseDetail = useCallback(() => {
    setIsDetailOpen(false)
    // A drawer that was opened from the list lives one history entry deeper
    // than the list. `replace`-ing it away left a dead "back" (same URL, no
    // visible change) that needed two presses to leave the page; stepping
    // back restores the list URL exactly, without a new entry. The index is
    // kept after closing so a forward revisit of the same entry still steps
    // back. Deep links never pushed anything, so they close by replacing.
    if (openedDetailIdxRef.current !== null && currentHistoryIdx() === openedDetailIdxRef.current) {
      // A second close before the popstate lands would step back twice and
      // skip the list entry.
      if (closeBackPendingRef.current) return
      closeBackPendingRef.current = true
      navigate(-1)
      return
    }
    openedDetailIdxRef.current = null
    setSearchParams(
      (previous) => {
        const next = new URLSearchParams(previous)
        next.delete('requestId')
        return next
      },
      { replace: true }
    )
  }, [navigate, setSearchParams])

  const handleToggleExpand = useCallback((id: number) => {
    setExpandedLogId((current) => (current === id ? null : id))
  }, [])

  useEffect(() => {
    if (isDetailOpen || selectedLogId === null) {
      return
    }

    queryClient.removeQueries({ queryKey: queryKeys.logs.detail(selectedLogId), exact: true })
    setSelectedLogId(null)
  }, [isDetailOpen, queryClient, selectedLogId])

  return {
    activeFilters,
    activeQuickView,
    apiKeyMap,
    apiKeys,
    apiKeysQuery,
    applyQuickView,
    autoRefresh,
    applyTimePreset,
    clientKindFilter,
    columnOptions,
    customEndpoints: customEndpointsQuery.data?.endpoints,
    endpointFilter,
    exporting,
    expandedLogId,
    filtersExpanded,
    fromDate,
    handleCloseDetail,
    handleExport,
    handleOpenDetail,
    handleResetFilters,
    handleToggleExpand,
    isDetailOpen,
    items,
    costCurrency,
    logsQuery,
    modelFilter,
    page,
    pageSize,
    providerFilter,
    providerLabelMap,
    providerOptions,
    rowDensity,
    resetVisibleColumns,
    searchFilter,
    selectedApiKeys,
    selectedLogId,
    sessionFilter,
    setAutoRefresh,
    setClientKindFilter,
    setEndpointFilter,
    setFiltersExpanded,
    setFromDate,
    setModelFilter,
    setPage,
    setPageSize,
    setProviderFilter,
    setRowDensity,
    setSearchFilter,
    setSelectedApiKeys,
    setSessionFilter,
    setStatusFilter,
    setToDate,
    showScrollHint,
    statusFilter,
    tableScrollRef,
    timePreset,
    toDate,
    toggleColumn,
    total,
    totalPages,
    autoHiddenColumns,
    effectiveVisibleColumns,
    effectiveVisibleColumnCount,
    effectiveVisibleColumnSet,
    visibleColumnCount,
    visibleColumns,
    visibleColumnSet
  }
}
