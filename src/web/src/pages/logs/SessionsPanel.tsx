import { useDeferredValue, useMemo, useState } from 'react'
import { Link } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { ChevronLeft, ChevronRight, MessagesSquare, RefreshCw, Search } from 'lucide-react'
import { PageState } from '@/components/PageState'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { SegmentedControl } from '@/components/ui/segmented-control'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { useApiQuery } from '@/hooks/useApiQuery'
import { cn } from '@/lib/utils'
import type { ApiError } from '@/services/api'
import { queryKeys } from '@/services/queryKeys'
import { sessionsApi } from '@/services/sessions'
import type { SessionSummary, SessionsResponse } from '@/types/sessions'
import { formatCost } from '@/utils/currency'
import { formatRelativeTime } from '@/utils/date'
import { formatNumber, getSessionRowTone } from './utils'

type RangeKey = '1d' | '7d' | '30d'

const RANGE_MS: Record<RangeKey, number> = {
  '1d': 24 * 60 * 60 * 1000,
  '7d': 7 * 24 * 60 * 60 * 1000,
  '30d': 30 * 24 * 60 * 60 * 1000
}

const PAGE_SIZE_OPTIONS = [20, 50] as const

function sessionRowKey(session: SessionSummary): string {
  return `${session.apiKeyId ?? 0}:${session.sessionId}`
}

/** Drill-down carries the owning key too: the same client session id can
 * exist under two named keys, and the log filter must not merge them. */
function sessionHref(session: SessionSummary): string {
  const params = new URLSearchParams({ session: session.sessionId })
  if (session.apiKeyId != null) {
    params.set('apiKeys', String(session.apiKeyId))
  }
  return `/logs?${params.toString()}`
}

function SessionBadges({ clients }: { clients: string[] }) {
  if (clients.length === 0) {
    return <span className="text-muted-foreground">—</span>
  }
  return (
    <span className="flex flex-wrap gap-1">
      {clients.map((client) => (
        <Badge key={client} variant="secondary" className="font-mono text-[10.5px]">
          {client}
        </Badge>
      ))}
    </span>
  )
}

function ModelsCell({ models }: { models: string[] }) {
  if (models.length === 0) {
    return <span className="text-muted-foreground">—</span>
  }
  return (
    <span className="flex min-w-0 items-center gap-1.5" title={models.join(', ')}>
      <span className="truncate font-mono text-[11.5px]">{models[0]}</span>
      {models.length > 1 ? (
        <span className="shrink-0 text-[11px] text-muted-foreground">
          +{models.length - 1}
        </span>
      ) : null}
    </span>
  )
}

function TokensCell({ session }: { session: SessionSummary }) {
  return (
    <span className="whitespace-nowrap tabular-nums">
      {formatNumber(session.inputTokens)}
      <span className="mx-1 text-muted-foreground/60">/</span>
      {formatNumber(session.outputTokens)}
    </span>
  )
}

/**
 * Session rollup for the Traces area. The gateway only knows request gaps, so
 * this view deliberately presents per-session request/token/cost aggregates and
 * links back to the filtered request list — it never claims tool spans.
 */
export function SessionsPanel() {
  const { t } = useTranslation()
  const [range, setRange] = useState<RangeKey>('7d')
  const [search, setSearch] = useState('')
  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState<number>(20)
  const [refreshTick, setRefreshTick] = useState(0)
  const deferredSearch = useDeferredValue(search.trim())

  // Recomputed only when the window or an explicit refresh changes, so a
  // render does not move `from` and restart the query on every keystroke.
  const from = useMemo(
    () => Date.now() - RANGE_MS[range],
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [range, refreshTick]
  )

  const params = useMemo(
    () => ({
      limit: pageSize,
      offset: (page - 1) * pageSize,
      from,
      ...(deferredSearch ? { q: deferredSearch } : {})
    }),
    [deferredSearch, from, page, pageSize]
  )

  const sessionsQuery = useApiQuery<SessionsResponse, ApiError>(
    queryKeys.sessions.list(params),
    sessionsApi.listRequest(params)
  )

  const items = sessionsQuery.data?.items ?? []
  const total = sessionsQuery.data?.total ?? 0
  const currency = sessionsQuery.data?.costCurrency
  const totalPages = Math.max(1, Math.ceil(total / pageSize))
  const pageRequests = items.reduce((sum, item) => sum + item.requests, 0)
  const pageFailures = items.reduce((sum, item) => sum + item.failures, 0)
  const pricedItems = items.filter((item) => item.cost !== null)
  const pageCost =
    pricedItems.length > 0
      ? pricedItems.reduce((sum, item) => sum + (item.cost ?? 0), 0)
      : null

  const handleRange = (next: RangeKey) => {
    setRange(next)
    setPage(1)
  }
  const handleSearch = (value: string) => {
    setSearch(value)
    setPage(1)
  }
  const handlePageSize = (value: number) => {
    setPageSize(value)
    setPage(1)
  }
  const handleRefresh = () => {
    setRefreshTick((tick) => tick + 1)
  }

  const summary = [
    { label: t('logs.sessions.summary.sessions'), value: formatNumber(total) },
    { label: t('logs.sessions.summary.requests'), value: formatNumber(pageRequests) },
    { label: t('logs.sessions.summary.failures'), value: formatNumber(pageFailures) },
    { label: t('logs.sessions.summary.cost'), value: formatCost(pageCost, currency) }
  ]

  return (
    <Card variant="solid" className="overflow-hidden" data-testid="sessions-panel">
      <div className="flex flex-col gap-3 border-b border-border/60 p-4 lg:flex-row lg:items-center lg:justify-between">
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl<RangeKey>
            value={range}
            onChange={handleRange}
            options={(['1d', '7d', '30d'] as const).map((key) => ({
              value: key,
              label: t(`logs.sessions.range.${key}`)
            }))}
            aria-label={t('logs.sessions.range.7d')}
          />
          <div className="relative min-w-[180px] flex-1 sm:max-w-xs">
            <Search
              className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground"
              aria-hidden="true"
            />
            <Input
              value={search}
              onChange={(event) => handleSearch(event.target.value)}
              placeholder={t('logs.sessions.searchPlaceholder')}
              className="h-8 pl-8"
              aria-label={t('logs.sessions.searchPlaceholder')}
            />
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={handleRefresh}
            disabled={sessionsQuery.isFetching}
          >
            <RefreshCw
              className={cn('mr-1.5 h-4 w-4', sessionsQuery.isFetching && 'animate-spin')}
              aria-hidden="true"
            />
            {sessionsQuery.isFetching
              ? t('logs.sessions.refreshing')
              : t('logs.sessions.refresh')}
          </Button>
        </div>
      </div>

      <div
        className="grid grid-cols-2 gap-px bg-border/60 sm:grid-cols-4"
        data-testid="sessions-summary"
      >
        {summary.map((item) => (
          <div key={item.label} className="bg-card px-4 py-3">
            <div className="text-[11px] text-muted-foreground">{item.label}</div>
            <div className="metric-number mt-1 text-lg text-foreground">{item.value}</div>
          </div>
        ))}
      </div>

      <CardContent className="p-0">
        {sessionsQuery.isPending ? (
          <div className="space-y-2 p-4" aria-busy="true">
            {Array.from({ length: 4 }).map((_, index) => (
              <div key={index} className="h-12 animate-pulse rounded-lg bg-secondary/60" />
            ))}
          </div>
        ) : sessionsQuery.isError && items.length === 0 ? (
          <div className="p-4">
            <PageState
              tone="danger"
              icon={<MessagesSquare className="h-5 w-5" />}
              title={t('logs.sessions.error.title')}
              description={sessionsQuery.error?.message}
              action={
                <Button variant="outline" size="sm" onClick={() => void sessionsQuery.refetch()}>
                  {t('logs.sessions.error.retry')}
                </Button>
              }
            />
          </div>
        ) : items.length === 0 ? (
          <div className="p-4">
            <PageState
              inline
              icon={<MessagesSquare className="h-5 w-5" />}
              title={t('logs.sessions.empty.title')}
              description={t('logs.sessions.empty.description')}
            />
          </div>
        ) : (
          <>
            <div className="hidden overflow-x-auto md:block">
              <table className="w-full text-left text-sm">
                <thead className="bg-secondary/50 text-[11px] uppercase tracking-wide text-muted-foreground">
                  <tr>
                    <th className="px-4 py-2 font-medium">{t('logs.sessions.table.session')}</th>
                    <th className="px-4 py-2 font-medium">{t('logs.sessions.table.lastSeen')}</th>
                    <th className="px-4 py-2 font-medium">{t('logs.sessions.table.clients')}</th>
                    <th className="px-4 py-2 font-medium">{t('logs.sessions.table.models')}</th>
                    <th className="px-4 py-2 text-right font-medium">{t('logs.sessions.table.requests')}</th>
                    <th className="px-4 py-2 text-right font-medium">{t('logs.sessions.table.tokens')}</th>
                    <th className="px-4 py-2 text-right font-medium">{t('logs.sessions.table.cacheRead')}</th>
                    <th className="px-4 py-2 text-right font-medium">{t('logs.sessions.table.cost')}</th>
                    <th className="px-4 py-2" />
                  </tr>
                </thead>
                <tbody>
                  {items.map((session) => {
                    const tone = getSessionRowTone(sessionRowKey(session))
                    return (
                      <tr
                        key={sessionRowKey(session)}
                        data-session-row={sessionRowKey(session)}
                        className="border-t border-border/50 transition-colors hover:bg-muted/40"
                      >
                        <td className="max-w-[220px] px-4 py-2.5" style={tone?.accentStyle}>
                          <Link
                            to={sessionHref(session)}
                            className="block truncate font-mono text-[11.5px] text-foreground underline-offset-4 hover:underline"
                            title={session.sessionId}
                          >
                            {session.sessionId}
                          </Link>
                          <span className="block truncate text-[10.5px] text-muted-foreground">
                            {session.apiKeyName ?? t('apiKeys.wildcard')}
                          </span>
                        </td>
                        <td className="whitespace-nowrap px-4 py-2.5 text-xs text-muted-foreground">
                          {/* Fixed width: the masked relative timestamp changes
                              between visual runs ("1 second ago" vs "12
                              seconds ago"), and an auto-width cell would shift
                              every following column. */}
                          <span className="inline-block w-24">
                            <span data-visual-volatile="true">
                              {formatRelativeTime(session.lastSeen)}
                            </span>
                          </span>
                        </td>
                        <td className="px-4 py-2.5">
                          <SessionBadges clients={session.clients} />
                        </td>
                        <td className="max-w-[200px] px-4 py-2.5 text-xs">
                          <ModelsCell models={session.models} />
                        </td>
                        <td className="whitespace-nowrap px-4 py-2.5 text-right tabular-nums">
                          {formatNumber(session.requests)}
                          {session.failures > 0 ? (
                            <span className="ml-1.5 text-destructive">({session.failures})</span>
                          ) : null}
                        </td>
                        <td className="whitespace-nowrap px-4 py-2.5 text-right text-xs">
                          <TokensCell session={session} />
                        </td>
                        <td className="whitespace-nowrap px-4 py-2.5 text-right text-xs tabular-nums">
                          {formatNumber(session.cacheReadTokens)}
                        </td>
                        <td
                          className="whitespace-nowrap px-4 py-2.5 text-right text-xs tabular-nums"
                          title={t('logs.sessions.unpriced', {
                            count: session.unpricedRequests
                          })}
                        >
                          {formatCost(session.cost, currency)}
                        </td>
                        <td className="px-3 py-2.5 text-right">
                          <Link
                            to={sessionHref(session)}
                            className="inline-flex items-center gap-1 whitespace-nowrap text-[11px] text-muted-foreground hover:text-foreground"
                          >
                            {t('logs.sessions.table.viewRequests')}
                            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                          </Link>
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>

            <div className="divide-y divide-border/50 md:hidden">
              {items.map((session) => {
                const tone = getSessionRowTone(sessionRowKey(session))
                return (
                  <Link
                    key={sessionRowKey(session)}
                    to={sessionHref(session)}
                    data-session-row={sessionRowKey(session)}
                    className="block space-y-2 px-4 py-3 transition-colors hover:bg-muted/40"
                    style={tone?.accentStyle}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="min-w-0">
                        <span
                          className="block truncate font-mono text-[11.5px]"
                          title={session.sessionId}
                        >
                          {session.sessionId}
                        </span>
                        <span className="block truncate text-[10.5px] text-muted-foreground">
                          {session.apiKeyName ?? t('apiKeys.wildcard')}
                        </span>
                      </span>
                      <Badge variant="secondary" className="shrink-0 text-[10.5px]">
                        <span data-visual-volatile="true">
                          {formatRelativeTime(session.lastSeen)}
                        </span>
                      </Badge>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <SessionBadges clients={session.clients} />
                      <ModelsCell models={session.models} />
                    </div>
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground tabular-nums">
                      <span>
                        {t('logs.sessions.table.requests')} {formatNumber(session.requests)}
                        {session.failures > 0 ? (
                          <span className="ml-1 text-destructive">({session.failures})</span>
                        ) : null}
                      </span>
                      <span>
                        {t('logs.sessions.table.tokens')} {formatNumber(session.inputTokens)} /{' '}
                        {formatNumber(session.outputTokens)}
                      </span>
                      <span>
                        {t('logs.sessions.table.cacheRead')} {formatNumber(session.cacheReadTokens)}
                      </span>
                      <span className="text-foreground">{formatCost(session.cost, currency)}</span>
                    </div>
                  </Link>
                )
              })}
            </div>
          </>
        )}
      </CardContent>

      <div className="flex flex-col gap-3 border-t border-border/60 px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <span>{t('logs.sessions.pagination.perPage')}</span>
          <Select value={String(pageSize)} onValueChange={(value) => handlePageSize(Number(value))}>
            <SelectTrigger className="h-8 w-[80px] bg-background">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {PAGE_SIZE_OPTIONS.map((size) => (
                <SelectItem key={size} value={String(size)}>
                  {size}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => setPage((prev) => Math.max(prev - 1, 1))}
            disabled={page <= 1}
          >
            <ChevronLeft className="mr-1 h-4 w-4" aria-hidden="true" />
            {t('logs.sessions.pagination.previous')}
          </Button>
          <span className="metric-number px-1 text-sm text-muted-foreground">
            {t('logs.sessions.pagination.pageLabel', {
              page: totalPages === 0 ? 0 : page,
              total: totalPages
            })}
          </span>
          <Button
            variant="outline"
            size="sm"
            onClick={() => setPage((prev) => (totalPages === 0 ? prev : Math.min(prev + 1, totalPages)))}
            disabled={totalPages === 0 || page >= totalPages}
          >
            {t('logs.sessions.pagination.next')}
            <ChevronRight className="ml-1 h-4 w-4" aria-hidden="true" />
          </Button>
        </div>
      </div>
    </Card>
  )
}
