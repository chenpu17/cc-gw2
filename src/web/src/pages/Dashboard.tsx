import { AlertTriangle, RefreshCw } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { PageToolbar } from '@/components/PageToolbar'
import { PageState } from '@/components/PageState'
import { Button } from '@/components/ui/button'
import { Disclosure } from '@/components/ui/disclosure'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import {
  AttentionAllClear,
  AttentionFeed,
  ClientActivityBand,
  DashboardGettingStarted,
  DashboardLoading,
  InfraDisclosure,
  InsightsGrid,
  PerformanceDisclosure,
  ProviderObservations,
  RecentRequestsTable,
  SetupProgressStrip,
  StatusBand,
  TodaySummaryBand,
  TrendChart,
  UsageDistributionSection
} from './dashboard/DashboardSections'
import { useDashboardPageState, SETUP_TOTAL_STEPS } from './dashboard/useDashboardPageState'
import { formatBytes } from './dashboard/types'

export default function DashboardPage() {
  const { t } = useTranslation()
  const state = useDashboardPageState()

  const dbSizeDisplay = state.dbInfo ? formatBytes(state.dbInfo.totalBytes ?? state.dbInfo.sizeBytes) : '-'
  const memoryDisplay = formatBytes(state.dbInfo?.memoryRssBytes)
  // Onboarding can stay incomplete (e.g. no API key yet) long after real traffic
  // exists — collapse the full guide then so it no longer owns the first screen.
  // Prefer the unfiltered server signal: a filter scoped to an idle endpoint
  // must not make an active deployment look like a fresh install.
  const hasTraffic =
    state.hasTraffic
    ?? ((state.overview?.today.requests ?? 0) > 0 || (state.overview?.totals.requests ?? 0) > 0)

  return (
    <div className="flex flex-col gap-6">
      <PageToolbar
        actions={
          <>
            <Select value={state.endpointFilter} onValueChange={state.setEndpointFilter}>
              <SelectTrigger className="h-8 w-[168px]">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t('dashboard.filters.endpointAll')}</SelectItem>
                <SelectItem value="anthropic">{t('dashboard.filters.endpointAnthropic')}</SelectItem>
                <SelectItem value="openai">{t('dashboard.filters.endpointOpenAI')}</SelectItem>
                {state.customEndpoints.map((endpoint) => (
                  <SelectItem key={endpoint.id} value={endpoint.id}>
                    {endpoint.label || endpoint.id}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button variant="outline" size="sm" onClick={() => void state.handleRefresh()} disabled={state.isRefreshing}>
              <RefreshCw className={cn('mr-2 h-4 w-4', state.isRefreshing && 'animate-spin')} aria-hidden="true" />
              {state.isRefreshing ? t('common.actions.refreshing') : t('common.actions.refresh')}
            </Button>
          </>
        }
      />

      {state.isBootstrapping ? (
        <DashboardLoading />
      ) : state.bootstrapError ? (
        <PageState
          icon={<AlertTriangle className="h-5 w-5" aria-hidden="true" />}
          tone="danger"
          title={t('common.status.error')}
          description={state.bootstrapError}
          action={(
            <Button variant="outline" onClick={() => void state.handleRefresh()}>
              {t('common.actions.refresh')}
            </Button>
          )}
        />
      ) : (
        <>
          {state.refreshError ? (
            <div className="flex flex-wrap items-center justify-between gap-2 border border-warning/30 bg-warning-bg px-3 py-2 text-xs text-warning">
              <span>{t('dashboard.refreshFailed', { message: state.refreshError })}</span>
              <Button variant="outline" size="sm" onClick={() => void state.handleRefresh()} disabled={state.isRefreshing}>
                {t('common.actions.refresh')}
              </Button>
            </div>
          ) : null}

          {/* Cold-start guide: visible until provider + route + API key + first
              request are all done. Once real traffic exists the full guide
              collapses to a single line — no progress strip below it, so the
              first screen belongs to today's KPIs. */}
          {!state.setupComplete ? (
            hasTraffic ? (
              <Disclosure
                variant="card"
                summaryClassName="px-4 py-3"
                contentClassName="border-t border-border px-4 py-4"
                summary={
                  <span className="text-sm font-medium text-foreground">
                    {t('dashboard.guide.collapsedSummary')}
                  </span>
                }
                badge={
                  <span className="text-xs tabular-nums text-muted-foreground">
                    {t('dashboard.setupProgress.label', {
                      done: state.setupDoneCount,
                      total: SETUP_TOTAL_STEPS
                    })}
                  </span>
                }
              >
                <DashboardGettingStarted
                  endpointCount={state.customEndpoints.length}
                  providerCount={state.status?.providers ?? 0}
                  embedded
                />
              </Disclosure>
            ) : (
              <div className="space-y-3">
                <DashboardGettingStarted
                  endpointCount={state.customEndpoints.length}
                  providerCount={state.status?.providers ?? 0}
                />
                <SetupProgressStrip doneCount={state.setupDoneCount} total={SETUP_TOTAL_STEPS} />
              </div>
            )
          ) : null}

          {/* 1 — today's KPIs (cost first), explicitly scoped to "today" so it
              is never confused with the 14-day trend below. */}
          <section className="space-y-3" aria-labelledby="dashboard-today-heading">
            <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
              <h2 id="dashboard-today-heading" className="text-sm font-semibold text-foreground">
                {t('dashboard.sections.today')}
              </h2>
              <span className="text-xs text-muted-foreground">{t('dashboard.sections.todayDesc')}</span>
            </div>
            <TodaySummaryBand overview={state.overview} endpointFilter={state.endpointFilter} />
          </section>

          {/* 2 — attention slot sits right below the KPIs so anomalies are
              visible before any charts. */}
          {state.attentionEvents.length > 0 ? (
            <AttentionFeed connected={state.liveConnected} failed={state.liveFailed} events={state.attentionEvents} />
          ) : (
            <AttentionAllClear connected={state.liveConnected} failed={state.liveFailed} />
          )}

          {/* 3 — desktop pairs the 14-day trend (2/3) with recent upstream
              observations (1/3) so trend + status share the first screen.
              Narrow screens stack them; the anomaly band above already comes
              before the long chart. */}
          <div
            className={cn(
              'grid items-start gap-4',
              state.recentLogs.length > 0 && 'xl:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]'
            )}
          >
            <TrendChart
              empty={state.trendEmpty}
              emptyText={state.trendEmptyText}
              loading={state.summaryPending}
              option={state.trendOption}
              mode={state.trendMode}
              onModeChange={state.setTrendMode}
              tokensTotal={state.trendTokensTotal}
              summary={state.trendSummary}
              sparse={state.trendSparse}
            />

            {/* 4 — recent upstream observations (request samples, not health) */}
            <ProviderObservations records={state.recentLogs} />
          </div>

          {/* 5 — live status */}
          <StatusBand status={state.status} recentThroughput={state.recentThroughput} />

          {/* 6 — latest requests */}
          <RecentRequestsTable
            records={state.recentLogs}
            loading={state.summaryPending}
            endpointFilter={state.endpointFilter}
          />

          {/* 7 — the rest: analysis & infrastructure */}
          <ClientActivityBand status={state.status} entries={state.clientActivity} />

          <InsightsGrid daily={state.daily} models={state.models} />

          <UsageDistributionSection
            dimension={state.usageDimension}
            onDimensionChange={state.setUsageDimension}
            rows={state.usageRows}
            loading={state.usageDimensionLoading}
            error={state.usageDimensionError}
            onRetry={state.refetchUsageDimension}
            customEndpoints={state.customEndpoints}
            costCurrency={state.overview?.costCurrency}
          />

          <PerformanceDisclosure
            modelRequestsOption={state.modelRequestsOption}
            models={state.models}
            ttftOption={state.ttftOption}
            tpotOption={state.tpotOption}
          />

          <InfraDisclosure
            dbInfo={state.dbInfo}
            dbSizeDisplay={dbSizeDisplay}
            memoryDisplay={memoryDisplay}
            status={state.status}
          />
        </>
      )}
    </div>
  )
}
