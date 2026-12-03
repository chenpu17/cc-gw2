import { useTranslation } from 'react-i18next'
import { Badge } from '@/components/ui/badge'
import type { ModelCatalogRow } from './types'
import type { GatewayConfig, ProviderConfig } from '@/types/providers'
import { resolveRouteTarget } from '@/pages/workbench/shared'
import { defaultAuthModeForType, describeAuthMode, providerTypeLabel } from '@/pages/workbench/ProviderDrawerSteps'
import { DetailRow } from './ModelDetailRow'

function keySummary(provider: ProviderConfig, t: ReturnType<typeof useTranslation>['t']) {
  const namedKeys = provider.keys?.length ?? 0
  if (namedKeys > 0) return t('models.detail.connection.keyCount', { count: namedKeys })
  if (provider.apiKeyConfigured ?? Boolean(provider.apiKey)) {
    return t('models.detail.connection.legacyKey')
  }
  return t('models.detail.connection.noKey')
}

export function ModelDetailConnection({
  row,
  provider,
  config
}: {
  row: ModelCatalogRow
  provider: ProviderConfig
  config: GatewayConfig | null
}) {
  const { t } = useTranslation()
  const aggregate = row.aggregate
  const members = aggregate
    ? (resolveRouteTarget(row.key, config)[0]?.members ?? []).map((member) => ({
        ...member,
        // `providerId:*` reuses the aggregate model's own id on that provider.
        modelId: member.modelId === '*' ? row.modelId : member.modelId
      }))
    : []
  const authMode = provider.authMode ?? defaultAuthModeForType(provider.type)

  return (
    <section data-testid="model-detail-connection" className="space-y-1.5">
      <h3 className="text-sm font-semibold text-foreground">{t('models.detail.connection.title')}</h3>
      <dl className="divide-y divide-border/60">
        <DetailRow label={t('models.detail.connection.provider')}>
          <span className="flex min-w-0 flex-wrap items-center gap-1.5">
            <span className="truncate">{provider.label || provider.id}</span>
            {provider.label && provider.label !== provider.id ? (
              <span className="font-mono text-[11px] text-muted-foreground">{provider.id}</span>
            ) : null}
          </span>
        </DetailRow>

        <DetailRow label={t('models.detail.connection.type')}>
          <span className="flex flex-wrap items-center gap-1.5">
            <span>{providerTypeLabel(provider.type, t)}</span>
            {row.protocols.length > 0 ? (
              <span className="flex flex-wrap items-center gap-1">
                {row.protocols.map((protocol) => (
                  <Badge key={protocol} variant="outline" className="text-[10px] font-normal">
                    {protocol === 'anthropic'
                      ? t('models.protocols.anthropic')
                      : protocol === 'openai'
                        ? t('models.protocols.openai')
                        : t('models.protocols.openaiResponses')}
                  </Badge>
                ))}
              </span>
            ) : null}
          </span>
        </DetailRow>

        {aggregate ? (
          <DetailRow label={t('models.detail.connection.members')}>
            {members.length === 0 ? (
              <span className="text-muted-foreground">{t('models.detail.connection.aggregateNoUpstream')}</span>
            ) : (
              <ol className="space-y-1">
                {members.map((member, index) => (
                  <li key={`${member.providerId}:${member.modelId}`} className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[10px] font-medium text-muted-foreground">
                      {t('models.detail.connection.memberPriority', { index: index + 1 })}
                    </span>
                    <span className="truncate">{member.providerLabel}</span>
                    <span className="font-mono text-[11px] text-muted-foreground">{member.modelId}</span>
                  </li>
                ))}
              </ol>
            )}
          </DetailRow>
        ) : (
          <DetailRow label={t('models.detail.connection.baseUrl')}>
            <span className="block truncate font-mono text-[11px]" title={provider.baseUrl}>
              {provider.baseUrl || '—'}
            </span>
          </DetailRow>
        )}

        <DetailRow label={t('models.detail.connection.authMode')}>
          {aggregate ? '—' : describeAuthMode(provider.type, authMode, t)}
        </DetailRow>

        <DetailRow label={t('models.detail.connection.keys')}>
          {aggregate ? '—' : keySummary(provider, t)}
        </DetailRow>
      </dl>
    </section>
  )
}
