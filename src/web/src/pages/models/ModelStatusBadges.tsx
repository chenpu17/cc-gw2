import { useTranslation } from 'react-i18next'
import type { ModelUsageMetric } from '@/pages/dashboard/types'
import { cn } from '@/lib/utils'
import { hasStatusBreakdown } from './useModelsCatalog'

function StatusChip({
  label,
  count,
  className
}: {
  label: string
  count: number
  className: string
}) {
  return (
    <span
      className={cn(
        'inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] font-medium tabular-nums whitespace-nowrap',
        className
      )}
    >
      {label}
      <span className="font-semibold">{count.toLocaleString()}</span>
    </span>
  )
}

/**
 * Observed 2xx / 429 / failed / pending counts for one model. Always renders
 * text plus the count — color is never the only signal. Aggregate virtual
 * models and rows without the (optional) breakdown render an honest "not
 * sampled" instead of inventing a status.
 */
export function ModelStatusBadges({
  stats,
  aggregate
}: {
  stats: ModelUsageMetric | null
  aggregate: boolean
}) {
  const { t } = useTranslation()

  if (aggregate || !hasStatusBreakdown(stats)) {
    return (
      <span className="whitespace-nowrap text-[11px] text-muted-foreground" data-testid="model-status-unsampled">
        {t('models.status.unsampled')}
      </span>
    )
  }

  const ok = stats?.okRequests ?? 0
  const rateLimited = stats?.rateLimitedRequests ?? 0
  const failed = stats?.failedRequests ?? 0
  const pending = stats?.pendingRequests ?? 0

  if (ok + rateLimited + failed + pending === 0) {
    return (
      <span className="whitespace-nowrap text-[11px] text-muted-foreground" data-testid="model-status-no-traffic">
        {t('models.status.noTraffic')}
      </span>
    )
  }

  return (
    <span className="flex flex-wrap items-center gap-1" data-testid="model-status-badges">
      {ok > 0 ? (
        <StatusChip label={t('models.status.ok')} count={ok} className="bg-success-bg text-success" />
      ) : null}
      {rateLimited > 0 ? (
        <StatusChip
          label={t('models.status.rateLimited')}
          count={rateLimited}
          className="bg-warning-bg text-warning"
        />
      ) : null}
      {failed > 0 ? (
        <StatusChip label={t('models.status.failed')} count={failed} className="bg-error-bg text-error" />
      ) : null}
      {pending > 0 ? (
        <StatusChip
          label={t('models.status.pending')}
          count={pending}
          className="bg-muted text-muted-foreground"
        />
      ) : null}
    </span>
  )
}
