import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { getRouteScopeLabel } from '@/pages/workbench/shared'
import type { CustomEndpoint } from '@/types/endpoints'
import type { AggregateMembershipReference, ModelCatalogRow, ModelRouteReference } from './types'

/**
 * Everything that points at this model: route rules and endpoint default
 * slots that resolve to it, plus aggregate virtual models that list it as a
 * member. Empty states are honest about why nothing matched.
 */
export function ModelDetailReferences({
  row,
  references,
  aggregateMemberships,
  customEndpoints
}: {
  row: ModelCatalogRow
  references: ModelRouteReference[]
  aggregateMemberships: AggregateMembershipReference[]
  customEndpoints: CustomEndpoint[]
}) {
  const { t } = useTranslation()

  const endpointLabel = (endpoint: string): string => {
    if (endpoint === 'anthropic') return t('models.detail.references.systemEndpoints.anthropic')
    if (endpoint === 'openai') return t('models.detail.references.systemEndpoints.openai')
    if (endpoint === 'gemini') return t('models.detail.references.systemEndpoints.gemini')
    return customEndpoints.find((item) => item.id === endpoint)?.label || endpoint
  }

  const sourceLabel = (reference: ModelRouteReference): string => {
    if (reference.kind === 'default') {
      const slotKey = `models.detail.references.slots.${reference.source}`
      return t('models.detail.references.defaultSlot', { slot: t(slotKey) })
    }
    return reference.source
  }

  const isEmpty = references.length === 0 && aggregateMemberships.length === 0

  return (
    <section data-testid="model-detail-references" className="space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-sm font-semibold text-foreground">
          {t('models.detail.references.title')}
        </h3>
        {references.length > 0 ? (
          <Badge variant="secondary" className="text-[10px]">
            {t('models.detail.references.count', { count: references.length })}
          </Badge>
        ) : null}
      </div>

      {isEmpty ? (
        <p className="border border-dashed border-border px-3 py-3 text-xs text-muted-foreground">
          {row.aggregate
            ? t('models.detail.references.emptyAggregate')
            : t('models.detail.references.empty')}
        </p>
      ) : (
        <ul className="space-y-1.5">
          {references.map((reference) => (
            <li key={`${reference.endpoint}:${reference.source}:${reference.scope}:${reference.target}`}>
              <Link
                to={`/routing?endpoint=${encodeURIComponent(reference.endpoint)}`}
                className="block rounded-md border border-border bg-secondary/30 px-2.5 py-2 transition-colors hover:bg-secondary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                title={t('models.detail.references.goRouting')}
              >
                <span className="flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                  <span className="font-medium text-foreground">{endpointLabel(reference.endpoint)}</span>
                  <Badge variant="outline" className="text-[10px] font-normal">
                    {getRouteScopeLabel(reference.scope, t)}
                  </Badge>
                </span>
                <span className="mt-1 flex flex-wrap items-center gap-1 text-xs">
                  <span className="truncate font-mono">{sourceLabel(reference)}</span>
                  <span className="text-muted-foreground" aria-hidden="true">
                    →
                  </span>
                  <span className="truncate font-mono text-foreground">{reference.target}</span>
                </span>
              </Link>
            </li>
          ))}

          {aggregateMemberships.map((membership) => (
            <li key={`${membership.providerId}:${membership.modelId}:${membership.index}`}>
              <Link
                to={`/models?provider=${encodeURIComponent(membership.providerId)}&model=${encodeURIComponent(membership.modelId)}`}
                className="block rounded-md border border-border bg-secondary/30 px-2.5 py-2 text-xs transition-colors hover:bg-secondary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                {t('models.detail.references.aggregateMembership', {
                  model: membership.modelLabel
                    ? `${membership.modelLabel} (${membership.modelId})`
                    : membership.modelId,
                  index: membership.index
                })}
                <span className="mt-0.5 block text-[11px] text-muted-foreground">
                  {membership.providerLabel}
                </span>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}
