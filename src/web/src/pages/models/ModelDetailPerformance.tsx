import { useTranslation } from 'react-i18next'
import { formatLatencyValue } from '@/pages/dashboard/types'
import { formatCost } from '@/utils/currency'
import { cn } from '@/lib/utils'
import type { ModelCatalogRow } from './types'

function MetricCell({ label, value, className }: { label: string; value: string; className?: string }) {
  return (
    <div className="min-w-0 border border-border/60 bg-secondary/20 px-2.5 py-2">
      <dt className="truncate text-[10px] uppercase tracking-wide text-muted-foreground">{label}</dt>
      <dd className={cn('mt-0.5 truncate text-sm font-medium tabular-nums text-foreground', className)}>
        {value}
      </dd>
    </div>
  )
}

/** 7-day observed metrics for the selected model (aggregate rows have none). */
export function ModelDetailPerformance({
  row,
  costCurrency
}: {
  row: ModelCatalogRow
  costCurrency?: string
}) {
  const { t } = useTranslation()
  const stats = row.stats
  const msSuffix = t('common.units.ms')

  return (
    <section data-testid="model-detail-performance" className="space-y-2">
      <h3 className="text-sm font-semibold text-foreground">
        {t('models.detail.performance.title')}
      </h3>

      {row.aggregate ? (
        <p className="border border-dashed border-border px-3 py-3 text-xs text-muted-foreground">
          {t('models.detail.performance.aggregate')}
        </p>
      ) : !stats ? (
        <p className="border border-dashed border-border px-3 py-3 text-xs text-muted-foreground">
          {t('models.detail.performance.noStats')}
        </p>
      ) : (
        <>
          <dl className="grid grid-cols-2 gap-1.5">
            <MetricCell
              label={t('models.detail.performance.requests')}
              value={stats.requests.toLocaleString()}
            />
            <MetricCell
              label={t('models.detail.performance.ok')}
              value={stats.okRequests?.toLocaleString() ?? '—'}
            />
            <MetricCell
              label={t('models.detail.performance.rateLimited')}
              value={stats.rateLimitedRequests?.toLocaleString() ?? '—'}
            />
            <MetricCell
              label={t('models.detail.performance.failed')}
              value={stats.failedRequests?.toLocaleString() ?? '—'}
            />
            <MetricCell
              label={t('models.detail.performance.pending')}
              value={stats.pendingRequests?.toLocaleString() ?? '—'}
            />
            <MetricCell
              label={t('models.detail.performance.latency')}
              value={formatLatencyValue(stats.avgLatencyMs, msSuffix, { maximumFractionDigits: 0 })}
            />
            <MetricCell
              label={t('models.detail.performance.ttft')}
              value={formatLatencyValue(stats.avgTtftMs, msSuffix, { maximumFractionDigits: 0 })}
            />
            <MetricCell
              label={t('models.detail.performance.tpot')}
              value={formatLatencyValue(stats.avgTpotMs, `${msSuffix}/${t('common.units.token')}`, {
                maximumFractionDigits: 2
              })}
            />
            <MetricCell
              label={t('models.detail.performance.inputTokens')}
              value={stats.inputTokens.toLocaleString()}
            />
            <MetricCell
              label={t('models.detail.performance.outputTokens')}
              value={stats.outputTokens.toLocaleString()}
            />
            <MetricCell
              label={t('models.detail.performance.cost')}
              value={formatCost(stats.cost, costCurrency)}
            />
          </dl>
          {stats.unpricedRequests > 0 ? (
            <p className="text-[11px] text-muted-foreground">
              {t('models.detail.performance.unpriced', { count: stats.unpricedRequests })}
            </p>
          ) : null}
        </>
      )}
    </section>
  )
}
