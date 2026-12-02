import { useTranslation } from 'react-i18next'
import { Badge } from '@/components/ui/badge'
import type { ProviderConfig } from '@/types/providers'
import type { ModelCatalogRow } from './types'
import { DetailRow } from './ModelDetailRow'

function CapabilityValue({ enabled }: { enabled?: boolean | null }) {
  const { t } = useTranslation()

  if (enabled === undefined || enabled === null) {
    return <span className="text-muted-foreground">{t('models.detail.configuration.unset')}</span>
  }
  if (!enabled) {
    return <span className="text-muted-foreground">{t('models.detail.configuration.disabled')}</span>
  }
  return (
    <span className="flex flex-wrap items-center gap-1.5">
      <span>{t('models.detail.configuration.enabled')}</span>
      <Badge variant="outline" className="text-[10px] font-normal">
        {t('models.detail.configuration.unverified')}
      </Badge>
    </span>
  )
}

const BALANCE_ADAPTER_LABELS: Record<string, string> = {
  deepseek: 'DeepSeek',
  moonshot: 'Moonshot / Kimi',
  siliconflow: 'SiliconFlow',
  openrouter: 'OpenRouter'
}

/**
 * Provider/model capability & failover configuration. Values come straight
 * from config, so enabled capabilities are marked "unverified" — the gateway
 * has not probed them against the upstream.
 */
export function ModelDetailConfiguration({
  row,
  provider
}: {
  row: ModelCatalogRow
  provider: ProviderConfig
}) {
  const { t } = useTranslation()
  const aggregate = row.aggregate
  const model = provider.models?.find((item) => item.id === row.modelId)
  // The API serializes "no override" as `null`, so normalize before probing
  // individual fields.
  const failover = model?.failover ?? undefined
  const hasFailover =
    failover !== undefined &&
    (failover.consecutiveFailures !== undefined ||
      failover.cooldownSeconds !== undefined ||
      failover.failureWindowSeconds !== undefined ||
      (failover.triggerStatusCodes?.length ?? 0) > 0)
  const headerCount = Object.keys(provider.extraHeaders ?? {}).length

  return (
    <section data-testid="model-detail-configuration" className="space-y-1.5">
      <h3 className="text-sm font-semibold text-foreground">
        {t('models.detail.configuration.title')}
      </h3>
      <dl className="divide-y divide-border/60">
        <DetailRow label={t('models.detail.configuration.nonStreamViaStream')}>
          {aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.aggregateUnsupported')}
            </span>
          ) : (
            <CapabilityValue enabled={provider.nonStreamViaStream} />
          )}
        </DetailRow>

        <DetailRow label={t('models.detail.configuration.streamUsage')}>
          {aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.aggregateUnsupported')}
            </span>
          ) : (
            <CapabilityValue enabled={provider.streamUsage} />
          )}
        </DetailRow>

        <DetailRow label={t('models.detail.configuration.rpmLimit')}>
          {aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.aggregateUnsupported')}
            </span>
          ) : provider.rpmLimit && provider.rpmLimit > 0 ? (
            provider.rpmLimit.toLocaleString()
          ) : (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.unlimited')}
            </span>
          )}
        </DetailRow>

        <DetailRow label={t('models.detail.configuration.failover')}>
          {!aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.failoverAggregateOnly')}
            </span>
          ) : !hasFailover ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.failoverDefault')}
            </span>
          ) : (
            <span className="space-y-0.5">
              <span className="block">
                {t('models.detail.configuration.failoverSummary', {
                  failures: failover?.consecutiveFailures ?? 3,
                  cooldown: failover?.cooldownSeconds ?? 900
                })}
              </span>
              {failover?.failureWindowSeconds !== undefined ||
              (failover?.triggerStatusCodes?.length ?? 0) > 0 ? (
                <span className="block text-[11px] text-muted-foreground">
                  {t('models.detail.configuration.failoverWindow', {
                    seconds: failover?.failureWindowSeconds ?? '—',
                    codes: failover?.triggerStatusCodes?.join(', ') || '—'
                  })}
                </span>
              ) : null}
            </span>
          )}
        </DetailRow>

        <DetailRow label={t('models.detail.configuration.extraHeaders')}>
          {aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.aggregateUnsupported')}
            </span>
          ) : headerCount > 0 ? (
            t('models.detail.configuration.headersCount', { count: headerCount })
          ) : (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.noHeaders')}
            </span>
          )}
        </DetailRow>

        <DetailRow label={t('models.detail.configuration.balance')}>
          {aggregate ? (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.aggregateUnsupported')}
            </span>
          ) : provider.balanceAdapter ? (
            t('models.detail.configuration.balanceAdapter', {
              adapter: BALANCE_ADAPTER_LABELS[provider.balanceAdapter] ?? provider.balanceAdapter
            })
          ) : (
            <span className="text-muted-foreground">
              {t('models.detail.configuration.balanceNone')}
            </span>
          )}
        </DetailRow>
      </dl>
    </section>
  )
}
