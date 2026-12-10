import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { RefreshCw } from 'lucide-react'
import { useChartTheme } from '@/components/chartTheme'
import type { EChartOption } from '@/components/EChart'
import { PageLoadingState, PageState } from '@/components/PageState'
import { PageToolbar } from '@/components/PageToolbar'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { SegmentedControl } from '@/components/ui/segmented-control'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow
} from '@/components/ui/table'
import { useApiQuery } from '@/hooks/useApiQuery'
import { cn } from '@/lib/utils'
import { ChartCard } from '@/pages/dashboard/DashboardSections'
import type { DailyMetric, ModelUsageMetric, OverviewStats } from '@/pages/dashboard/types'
import { formatNumber } from '@/pages/logs/utils'
import { queryKeys } from '@/services/queryKeys'
import {
  type DimensionUsageMetric,
  type UsageDimensionId,
  type UsagePage,
  statsApi
} from '@/services/stats'
import { formatCost } from '@/utils/currency'

type WindowKey = '1d' | '7d' | '30d'

const WINDOW_DAYS: Record<WindowKey, number> = {
  '1d': 1,
  '7d': 7,
  '30d': 30
}

type TrendMode = 'cost' | 'tokens'

function percent(value: number | null | undefined): string {
  if (value === null || value === undefined) return '—'
  return `${(value * 100).toLocaleString(undefined, { maximumFractionDigits: 1 })}%`
}

function KpiTile({
  label,
  value,
  hint,
  testId
}: {
  label: string
  value: string
  hint?: string
  testId?: string
}) {
  return (
    <div
      data-testid={testId}
      className="rounded-lg border border-border bg-card px-4 py-3"
    >
      <div className="text-[10.5px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
        {label}
      </div>
      <div className="metric-number mt-2 truncate text-lg font-bold tracking-tight tabular-nums text-foreground">
        {value}
      </div>
      {hint ? (
        <div className="mt-0.5 truncate text-[11px] text-muted-foreground">{hint}</div>
      ) : null}
    </div>
  )
}

function ShareBar({ ratio }: { ratio: number | null }) {
  if (ratio === null || ratio <= 0) return null
  return (
    <div className="mt-1 h-1 w-full overflow-hidden rounded-full bg-muted">
      <div
        className="h-full rounded-full bg-primary"
        style={{ width: `${Math.min(ratio * 100, 100)}%` }}
      />
    </div>
  )
}

export default function UsagePage() {
  const { t } = useTranslation()
  const chart = useChartTheme()
  const [windowKey, setWindowKey] = useState<WindowKey>('7d')
  const [trendMode, setTrendMode] = useState<TrendMode>('cost')
  const [dimension, setDimension] = useState<UsageDimensionId>('providers')
  const days = WINDOW_DAYS[windowKey]

  const overviewQuery = useApiQuery<OverviewStats>(
    queryKeys.stats.overviewWindow(days),
    statsApi.overviewRequest({ days })
  )
  const dailyQuery = useApiQuery<DailyMetric[]>(
    queryKeys.stats.daily(days),
    statsApi.dailyRequest({ days })
  )
  const modelsQuery = useApiQuery<UsagePage<ModelUsageMetric>>(
    queryKeys.stats.model(days, 50),
    statsApi.modelRequest({ days, limit: 50, sort: 'cost', withTotals: true })
  )
  const dimensionQuery = useApiQuery<UsagePage<DimensionUsageMetric>>(
    queryKeys.stats.usageDimension(dimension, days, 50),
    statsApi.dimensionRequest(dimension, days, 50, undefined, {
      sort: 'cost',
      withTotals: true
    })
  )

  const windowStats = overviewQuery.data?.window
  const currency = overviewQuery.data?.costCurrency
  const daily = useMemo(() => dailyQuery.data ?? [], [dailyQuery.data])

  // The server aggregates the whole window before Top-N truncation; keep its
  // cost ordering (unpriced rows last) instead of re-sorting a truncated slice.
  const models = useMemo(() => modelsQuery.data?.items ?? [], [modelsQuery.data])
  const modelTotals = modelsQuery.data?.totals
  const totalModelRequests = modelTotals?.totalRequests ?? 0
  const totalModelGroups = modelTotals?.totalGroupCount ?? models.length
  const modelCostDenominator = modelTotals?.totalCost ?? windowStats?.cost ?? null

  const trendOption = useMemo<EChartOption>(() => {
    const costLabel = t('usage.trend.seriesCost')
    const requestLabel = t('usage.trend.seriesRequests')
    const inputLabel = t('usage.trend.seriesInput')
    const outputLabel = t('usage.trend.seriesOutput')
    const dates = daily.map((item) => item.date.slice(5))
    const axisBase = {
      axisLabel: { color: chart.axis },
      axisLine: { lineStyle: { color: chart.splitLine } }
    }

    if (trendMode === 'tokens') {
      return {
        ...chart.base,
        color: chart.palette,
        tooltip: { trigger: 'axis', ...chart.base.tooltip },
        legend: { data: [inputLabel, outputLabel], ...chart.base.legend },
        grid: chart.base.grid,
        xAxis: { type: 'category', data: dates, ...axisBase },
        yAxis: {
          type: 'value',
          name: t('usage.trend.axisTokens'),
          nameTextStyle: { color: chart.axis },
          axisLabel: { color: chart.axis },
          splitLine: { lineStyle: { color: chart.splitLine } }
        },
        series: [
          {
            name: inputLabel,
            type: 'line',
            smooth: true,
            showSymbol: daily.length <= 1,
            data: daily.map((item) => item.inputTokens),
            itemStyle: { color: chart.palette[1] },
            lineStyle: { width: 2 }
          },
          {
            name: outputLabel,
            type: 'line',
            smooth: true,
            showSymbol: daily.length <= 1,
            data: daily.map((item) => item.outputTokens),
            itemStyle: { color: chart.palette[2] },
            lineStyle: { width: 2 }
          }
        ]
      }
    }

    return {
      ...chart.base,
      color: chart.palette,
      tooltip: { trigger: 'axis', ...chart.base.tooltip },
      legend: { data: [costLabel, requestLabel], ...chart.base.legend },
      grid: chart.base.grid,
      xAxis: { type: 'category', data: dates, ...axisBase },
      yAxis: [
        {
          type: 'value',
          name: currency ?? t('usage.trend.axisCost'),
          nameTextStyle: { color: chart.axis },
          axisLabel: { color: chart.axis },
          splitLine: { lineStyle: { color: chart.splitLine } }
        },
        {
          type: 'value',
          name: requestLabel,
          nameTextStyle: { color: chart.axis },
          axisLabel: { color: chart.axis },
          splitLine: { show: false }
        }
      ],
      series: [
        {
          name: costLabel,
          type: 'bar',
          data: daily.map((item) => item.cost),
          itemStyle: { color: chart.palette[0], borderRadius: [4, 4, 0, 0] },
          barMaxWidth: 24
        },
        {
          name: requestLabel,
          type: 'line',
          yAxisIndex: 1,
          smooth: true,
          showSymbol: daily.length <= 1,
          data: daily.map((item) => item.requestCount),
          itemStyle: { color: chart.palette[1] },
          lineStyle: { width: 2 }
        }
      ]
    }
  }, [chart, currency, daily, t, trendMode])

  const refreshAll = () => {
    void overviewQuery.refetch()
    void dailyQuery.refetch()
    void modelsQuery.refetch()
    void dimensionQuery.refetch()
  }

  const refreshing =
    overviewQuery.isFetching ||
    dailyQuery.isFetching ||
    modelsQuery.isFetching ||
    dimensionQuery.isFetching

  const unpriced = windowStats?.unpricedRequests ?? 0
  const failed = windowStats?.failedRequests ?? 0
  const rateLimited = windowStats?.rateLimitedRequests ?? 0
  const windowCost = windowStats?.cost ?? null
  const dimensionRows = dimensionQuery.data?.items ?? []
  const dimensionTotals = dimensionQuery.data?.totals
  const dimensionTotalRequests = dimensionTotals?.totalRequests ?? 0
  const dimensionTotalGroups = dimensionTotals?.totalGroupCount ?? dimensionRows.length

  return (
    <div className="flex flex-col gap-4">
      <PageToolbar
        title={t('usage.title')}
        description={t('usage.description')}
        actions={
          <>
            <SegmentedControl<WindowKey>
              value={windowKey}
              onChange={setWindowKey}
              aria-label={t('usage.windowLabel')}
              options={[
                { value: '1d', label: t('usage.window.1d') },
                { value: '7d', label: t('usage.window.7d') },
                { value: '30d', label: t('usage.window.30d') }
              ]}
            />
            <Button variant="outline" size="sm" onClick={refreshAll} disabled={refreshing}>
              <RefreshCw
                className={cn('mr-2 h-4 w-4', refreshing && 'animate-spin')}
                aria-hidden="true"
              />
              {refreshing ? t('common.actions.refreshing') : t('common.actions.refresh')}
            </Button>
          </>
        }
      />

      {overviewQuery.isPending ? (
        <PageLoadingState compact label={t('common.loadingShort')} />
      ) : overviewQuery.isError ? (
        <PageState
          inline
          icon={<RefreshCw className="h-4 w-4" />}
          title={t('usage.error.title')}
          description={overviewQuery.error?.message}
          action={
            <Button variant="outline" size="sm" onClick={refreshAll}>
              {t('common.actions.retry')}
            </Button>
          }
        />
      ) : (
        <>
          <div
            className="grid grid-cols-2 gap-3 lg:grid-cols-3 2xl:grid-cols-6"
            data-testid="usage-kpis"
          >
            <KpiTile
              testId="usage-kpi-cost"
              label={t('usage.kpi.cost')}
              value={formatCost(windowCost, currency)}
              hint={
                unpriced > 0
                  ? t('usage.kpi.costUnpriced', { count: unpriced })
                  : t('usage.kpi.costHint')
              }
            />
            <KpiTile
              testId="usage-kpi-requests"
              label={t('usage.kpi.requests')}
              value={formatNumber(windowStats?.requests)}
              hint={t('usage.kpi.requestsHint', {
                ok: formatNumber(windowStats?.okRequests),
                failed: formatNumber(failed),
                limited: formatNumber(rateLimited)
              })}
            />
            <KpiTile
              testId="usage-kpi-success"
              label={t('usage.kpi.successRate')}
              value={percent(windowStats?.successRate)}
              hint={t('usage.kpi.successRateHint')}
            />
            <KpiTile
              testId="usage-kpi-tokens"
              label={t('usage.kpi.inputTokens')}
              value={formatNumber(windowStats?.inputTokens)}
              hint={t('usage.kpi.outputTokensHint', {
                output: formatNumber(windowStats?.outputTokens)
              })}
            />
            <KpiTile
              testId="usage-kpi-cache"
              label={t('usage.kpi.cacheRatio')}
              value={percent(windowStats?.cacheReadRatio)}
              hint={t('usage.kpi.cacheRatioHint', {
                tokens: formatNumber(windowStats?.cacheReadTokens),
                written: formatNumber(windowStats?.cacheCreationTokens)
              })}
            />
            <KpiTile
              testId="usage-kpi-unpriced"
              label={t('usage.kpi.unpriced')}
              value={formatNumber(unpriced)}
              hint={t('usage.kpi.unpricedHint')}
            />
          </div>

          <div data-testid="usage-trend">
            <ChartCard
              title={t('usage.trend.title')}
              description={
                trendMode === 'cost'
                  ? t('usage.trend.costDescription')
                  : t('usage.trend.tokensDescription')
              }
              loading={dailyQuery.isPending}
              empty={daily.length === 0}
              emptyText={t('usage.trend.empty')}
              option={trendOption}
              actions={
                <SegmentedControl<TrendMode>
                  value={trendMode}
                  onChange={setTrendMode}
                  aria-label={t('usage.trend.modeLabel')}
                  options={[
                    { value: 'cost', label: t('usage.trend.modeCost') },
                    { value: 'tokens', label: t('usage.trend.modeTokens') }
                  ]}
                />
              }
            />
          </div>

          <Card variant="solid" data-testid="usage-model-table">
            <CardContent className="pt-5">
              <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
                <div>
                  <p className="text-sm font-semibold">{t('usage.models.title')}</p>
                  <p className="mt-0.5 text-xs text-muted-foreground/70">
                    {t('usage.models.description')}
                  </p>
                </div>
                <span className="text-[11px] text-muted-foreground">
                  {t('usage.models.total', {
                    shown: models.length,
                    total: totalModelGroups
                  })}
                </span>
              </div>

              {modelsQuery.isPending ? (
                <PageLoadingState compact label={t('common.loadingShort')} />
              ) : modelsQuery.isError ? (
                <PageState
                  inline
                  icon={<RefreshCw className="h-4 w-4" />}
                  title={t('usage.models.error')}
                  description={modelsQuery.error?.message}
                  action={
                    <Button variant="outline" size="sm" onClick={() => void modelsQuery.refetch()}>
                      {t('common.actions.retry')}
                    </Button>
                  }
                />
              ) : models.length === 0 ? (
                <PageState inline title={t('usage.models.empty')} />
              ) : (
                <>
                  <div className="hidden overflow-x-auto md:block">
                    <Table>
                      <TableHeader>
                        <TableRow>
                          <TableHead>{t('usage.models.columns.model')}</TableHead>
                          <TableHead className="text-right">
                            {t('usage.models.columns.requests')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.models.columns.tokens')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.models.columns.cacheRead')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.models.columns.cost')}
                          </TableHead>
                        </TableRow>
                      </TableHeader>
                      <TableBody>
                        {models.map((item) => {
                          const requestShare =
                            totalModelRequests > 0 ? item.requests / totalModelRequests : null
                          const costShare =
                            item.cost != null &&
                            modelCostDenominator != null &&
                            modelCostDenominator > 0
                              ? item.cost / modelCostDenominator
                              : null
                          return (
                            <TableRow key={`${item.provider}/${item.model}`}>
                              <TableCell>
                                <div className="flex flex-col">
                                  <span className="font-medium">{item.model}</span>
                                  <span className="font-mono text-[11px] text-muted-foreground">
                                    {item.provider}
                                  </span>
                                </div>
                              </TableCell>
                              <TableCell className="text-right tabular-nums">
                                <div>{formatNumber(item.requests)}</div>
                                <div className="text-[11px] text-muted-foreground">
                                  {percent(requestShare)}
                                </div>
                                <ShareBar ratio={requestShare} />
                              </TableCell>
                              <TableCell className="text-right tabular-nums">
                                {formatNumber(item.inputTokens)} /{' '}
                                {formatNumber(item.outputTokens)}
                              </TableCell>
                              <TableCell className="text-right tabular-nums">
                                {formatNumber(item.cacheReadTokens)}
                              </TableCell>
                              <TableCell
                                className="text-right tabular-nums"
                                title={
                                  item.unpricedRequests > 0
                                    ? t('usage.models.unpriced', {
                                        count: item.unpricedRequests
                                      })
                                    : undefined
                                }
                              >
                                <div>{formatCost(item.cost, currency)}</div>
                                <div className="text-[11px] text-muted-foreground">
                                  {percent(costShare)}
                                </div>
                                <ShareBar ratio={costShare} />
                              </TableCell>
                            </TableRow>
                          )
                        })}
                      </TableBody>
                    </Table>
                  </div>

                  <div className="divide-y divide-border/50 md:hidden">
                    {models.map((item) => {
                      const requestShare =
                        totalModelRequests > 0 ? item.requests / totalModelRequests : null
                      return (
                        <div key={`${item.provider}/${item.model}`} className="space-y-1.5 py-3">
                          <div className="flex items-center justify-between gap-2">
                            <div className="min-w-0">
                              <div className="truncate text-sm font-medium">{item.model}</div>
                              <div className="truncate font-mono text-[11px] text-muted-foreground">
                                {item.provider}
                              </div>
                            </div>
                            <span className="shrink-0 text-sm font-semibold tabular-nums">
                              {formatCost(item.cost, currency)}
                            </span>
                          </div>
                          <div className="flex flex-wrap gap-x-3 gap-y-1 text-[11px] text-muted-foreground tabular-nums">
                            <span>
                              {t('usage.models.columns.requests')} {formatNumber(item.requests)} ·{' '}
                              {percent(requestShare)}
                            </span>
                            <span>
                              {t('usage.models.columns.tokens')} {formatNumber(item.inputTokens)}{' '}
                              / {formatNumber(item.outputTokens)}
                            </span>
                            <span>
                              {t('usage.models.columns.cacheRead')}{' '}
                              {formatNumber(item.cacheReadTokens)}
                            </span>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                </>
              )}
            </CardContent>
          </Card>

          <Card variant="solid" data-testid="usage-dimension-table">
            <CardContent className="pt-5">
              <div className="mb-3 flex flex-wrap items-start justify-between gap-2">
                <div>
                  <p className="text-sm font-semibold">{t('usage.dimensions.title')}</p>
                  <p className="mt-0.5 text-xs text-muted-foreground/70">
                    {t('usage.dimensions.description')}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[11px] text-muted-foreground">
                    {t('usage.dimensions.total', {
                      shown: dimensionRows.length,
                      total: dimensionTotalGroups
                    })}
                  </span>
                  <SegmentedControl<UsageDimensionId>
                    value={dimension}
                    onChange={setDimension}
                    aria-label={t('usage.dimensions.label')}
                    options={[
                      { value: 'providers', label: t('usage.dimensions.providers') },
                      { value: 'clients', label: t('usage.dimensions.clients') },
                      { value: 'endpoints', label: t('usage.dimensions.endpoints') }
                    ]}
                  />
                </div>
              </div>

              {dimensionQuery.isPending ? (
                <PageLoadingState compact label={t('common.loadingShort')} />
              ) : dimensionQuery.isError ? (
                <PageState
                  inline
                  icon={<RefreshCw className="h-4 w-4" />}
                  title={t('usage.dimensions.error')}
                  description={dimensionQuery.error?.message}
                  action={
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => void dimensionQuery.refetch()}
                    >
                      {t('common.actions.retry')}
                    </Button>
                  }
                />
              ) : dimensionRows.length === 0 ? (
                <PageState inline title={t('usage.dimensions.empty')} />
              ) : (
                <>
                  <div className="hidden overflow-x-auto md:block">
                    <Table>
                      <TableHeader>
                        <TableRow>
                          <TableHead>
                            {dimension === 'providers'
                              ? t('usage.dimensions.provider')
                              : dimension === 'clients'
                                ? t('usage.dimensions.client')
                                : t('usage.dimensions.endpoint')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.dimensions.columns.requests')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.dimensions.columns.tokens')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.dimensions.columns.cacheRead')}
                          </TableHead>
                          <TableHead className="text-right">
                            {t('usage.dimensions.columns.cost')}
                          </TableHead>
                        </TableRow>
                      </TableHeader>
                      <TableBody>
                        {dimensionRows.map((row) => {
                          const share =
                            dimensionTotalRequests > 0
                              ? row.requests / dimensionTotalRequests
                              : null
                          return (
                            <TableRow key={row.key}>
                              <TableCell className="font-medium">{row.key}</TableCell>
                              <TableCell className="text-right tabular-nums">
                                <div>{formatNumber(row.requests)}</div>
                                <div className="text-[11px] text-muted-foreground">
                                  {percent(share)}
                                </div>
                              </TableCell>
                              <TableCell className="text-right tabular-nums">
                                {formatNumber(row.inputTokens)} / {formatNumber(row.outputTokens)}
                              </TableCell>
                              <TableCell className="text-right tabular-nums">
                                {formatNumber(row.cacheReadTokens)}
                              </TableCell>
                              <TableCell
                                className="text-right tabular-nums"
                                title={
                                  row.unpricedRequests > 0
                                    ? t('usage.models.unpriced', {
                                        count: row.unpricedRequests
                                      })
                                    : undefined
                                }
                              >
                                {formatCost(row.cost, currency)}
                              </TableCell>
                            </TableRow>
                          )
                        })}
                      </TableBody>
                    </Table>
                  </div>

                  <div className="divide-y divide-border/50 md:hidden">
                    {dimensionRows.map((row) => {
                      const share =
                        dimensionTotalRequests > 0
                          ? row.requests / dimensionTotalRequests
                          : null
                      return (
                        <div key={row.key} className="space-y-1.5 py-3">
                          <div className="flex items-center justify-between gap-2">
                            <span className="min-w-0 truncate font-medium">{row.key}</span>
                            <span className="shrink-0 text-sm font-semibold tabular-nums">
                              {formatCost(row.cost, currency)}
                            </span>
                          </div>
                          <div className="flex flex-wrap gap-x-3 gap-y-1 text-[11px] text-muted-foreground tabular-nums">
                            <span>
                              {t('usage.dimensions.columns.requests')}{' '}
                              {formatNumber(row.requests)} · {percent(share)}
                            </span>
                            <span>
                              {t('usage.dimensions.columns.tokens')}{' '}
                              {formatNumber(row.inputTokens)} / {formatNumber(row.outputTokens)}
                            </span>
                            <span>
                              {t('usage.dimensions.columns.cacheRead')}{' '}
                              {formatNumber(row.cacheReadTokens)}
                            </span>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                </>
              )}
            </CardContent>
          </Card>

          <p className="text-[11px] leading-relaxed text-muted-foreground">
            {t('usage.footnote')}
          </p>
        </>
      )}
    </div>
  )
}
