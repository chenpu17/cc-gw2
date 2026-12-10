import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import { Copy, FileText, Layers, X } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { copyToClipboard } from '@/utils/clipboard'
import { logsScopeHref } from '@/utils/workspaceLinks'
import type { CustomEndpoint } from '@/types/endpoints'
import type { GatewayConfig, ProviderConfig } from '@/types/providers'
import { ModelDetailConfiguration } from './ModelDetailConfiguration'
import { ModelDetailConnection } from './ModelDetailConnection'
import { ModelDetailPerformance } from './ModelDetailPerformance'
import { ModelDetailReferences } from './ModelDetailReferences'
import type {
  AggregateMembershipReference,
  ModelCatalogRow,
  ModelRouteReference
} from './types'

interface ModelDetailPanelProps {
  row: ModelCatalogRow | null
  provider: ProviderConfig | null
  config: GatewayConfig | null
  references: ModelRouteReference[]
  aggregateMemberships: AggregateMembershipReference[]
  customEndpoints: CustomEndpoint[]
  costCurrency?: string
  onClose: () => void
}

export function ModelDetailPanel({
  row,
  provider,
  config,
  references,
  aggregateMemberships,
  customEndpoints,
  costCurrency,
  onClose
}: ModelDetailPanelProps) {
  const { t } = useTranslation()

  if (!row || !provider) {
    return (
      <Card variant="solid" data-testid="models-detail">
        <CardContent className="flex min-h-[160px] items-center justify-center p-4 text-center text-sm text-muted-foreground">
          {t('models.detail.empty')}
        </CardContent>
      </Card>
    )
  }

  return (
    <Card variant="solid" className="h-fit lg:sticky lg:top-4" data-testid="models-detail">
      <CardContent className="space-y-4 p-4">
        <header className="flex items-start justify-between gap-2">
          <div className="min-w-0 space-y-0.5">
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              <span
                className="truncate font-mono text-sm font-semibold text-foreground"
                title={row.modelId}
              >
                {row.modelId}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="h-6 w-6 shrink-0"
                onClick={() => void copyToClipboard(row.modelId)}
                aria-label={t('models.detail.copyId')}
                title={t('models.detail.copyId')}
              >
                <Copy className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
              {row.isDefault ? (
                <Badge variant="secondary" className="text-[10px]">
                  {t('models.table.defaultTag')}
                </Badge>
              ) : null}
              {row.aggregate ? (
                <Badge variant="outline" className="text-[10px]">
                  {t('models.table.aggregateTag')}
                </Badge>
              ) : null}
            </div>
            <p className="truncate text-[11px] text-muted-foreground">
              {row.modelLabel ? `${row.modelLabel} · ` : ''}
              {provider.label || provider.id}
            </p>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-7 w-7 shrink-0"
            onClick={onClose}
            aria-label={t('models.detail.close')}
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </Button>
        </header>

        <ModelDetailConnection row={row} provider={provider} config={config} />
        <div className="h-px bg-border" />
        <ModelDetailConfiguration row={row} provider={provider} />
        <div className="h-px bg-border" />
        <ModelDetailReferences
          row={row}
          references={references}
          aggregateMemberships={aggregateMemberships}
          customEndpoints={customEndpoints}
        />
        <div className="h-px bg-border" />
        <ModelDetailPerformance row={row} costCurrency={costCurrency} />

        <section data-testid="model-detail-requests" className="space-y-2">
          <h3 className="text-sm font-semibold text-foreground">
            {t('models.detail.requests.title')}
          </h3>
          <div className="flex flex-col gap-1.5">
            <Button asChild variant="outline" size="sm" className="w-full justify-start">
              <Link
                to={logsScopeHref({ provider: row.providerId, model: row.modelId })}
              >
                <FileText aria-hidden="true" />
                {t('models.detail.requests.viewLogs')}
              </Link>
            </Button>
            <Button asChild variant="outline" size="sm" className="w-full justify-start">
              <Link to={`/providers?provider=${encodeURIComponent(row.providerId)}`}>
                <Layers aria-hidden="true" />
                {t('models.detail.requests.manageProvider')}
              </Link>
            </Button>
          </div>
          {row.aggregate ? (
            <p className="text-[11px] text-muted-foreground">
              {t('models.detail.requests.aggregateHint')}
            </p>
          ) : null}
        </section>
      </CardContent>
    </Card>
  )
}
