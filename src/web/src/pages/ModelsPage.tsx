import { Boxes } from 'lucide-react'
import { PageState } from '@/components/PageState'
import { PageToolbar } from '@/components/PageToolbar'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { useWorkbenchConfig } from './workbench/useWorkbenchConfig'
import { ModelsFilters } from './models/ModelsFilters'
import { ModelsTable } from './models/ModelsTable'
import { ModelDetailPanel } from './models/ModelDetailPanel'
import { WorkspaceTabs } from './models/WorkspaceTabs'
import { useModelsPageState } from './models/useModelsPageState'

/**
 * Models workspace (default view of the models/providers pair). The catalog is
 * built from config (one row per provider:model) and enriched with 7-day
 * stats; stats failures never hide configured models. Selecting a row opens
 * the connection, routing-reference and observation detail panel.
 */
export default function ModelsPage() {
  const base = useWorkbenchConfig()
  const state = useModelsPageState(base)
  const { t } = state

  const emptyState =
    (state.config?.providers.length ?? 0) === 0 ? (
      <PageState
        inline
        icon={<Boxes className="h-3.5 w-3.5" aria-hidden="true" />}
        title={t('models.empty.noProviders')}
        description={t('models.empty.noProvidersHint')}
      />
    ) : state.rows.length === 0 ? (
      <PageState
        inline
        icon={<Boxes className="h-3.5 w-3.5" aria-hidden="true" />}
        title={t('models.empty.noModels')}
        description={t('models.empty.noModelsHint')}
      />
    ) : (
      <PageState inline title={t('models.filters.empty')} />
    )

  return (
    <div className="flex flex-col gap-6" data-testid="models-workspace">
      <WorkspaceTabs active="models" />

      <PageToolbar
        status={
          <span className="flex flex-wrap items-center gap-2">
            <Badge variant="secondary">
              {t('models.toolbar.rowCount', { count: state.rows.length })}
            </Badge>
            {state.statsPending ? <span>{t('models.toolbar.statsLoading')}</span> : null}
            {state.statsStale ? <span>{t('models.toolbar.statsStale')}</span> : null}
          </span>
        }
      />

      {state.configError ? (
        <PageState
          tone="danger"
          title={t('common.status.error')}
          description={state.configError}
          action={
            <Button variant="outline" onClick={state.retryConfig}>
              {t('common.actions.retry')}
            </Button>
          }
        />
      ) : (
        <>
          {state.statsError ? (
            <div
              data-testid="models-stats-error"
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-error/20 bg-error-bg px-3 py-2 text-xs text-error"
            >
              <span>{t('models.toolbar.statsError')}</span>
              <Button variant="outline" size="sm" onClick={state.retryStats}>
                {t('models.toolbar.retry')}
              </Button>
            </div>
          ) : null}

          <ModelsFilters
            filters={state.filters}
            providerOptions={state.providerOptions}
            resultCount={state.filteredRows.length}
            onFilterChange={state.updateFilter}
            onReset={state.resetFilters}
          />

          {state.missingSelection ? (
            <PageState
              inline
              title={t('models.deepLink.missing')}
              description={t('models.deepLink.missingHint')}
              action={
                <Button variant="outline" size="sm" onClick={() => state.selectRow(null)}>
                  {t('models.deepLink.dismiss')}
                </Button>
              }
            />
          ) : null}

          {/* Full width until a row is selected: reserving the 360px detail
              column while nothing is selected squeezed TTFT/TPOT/cost out of
              the 1280–1440 workbench. */}
          <div
            data-testid="models-workspace-grid"
            data-detail-open={state.selectedRow ? 'true' : 'false'}
            className={cn(
              'grid items-start gap-4',
              state.selectedRow && 'lg:grid-cols-[minmax(0,1fr)_360px]'
            )}
          >
            <ModelsTable
              rows={state.filteredRows}
              loading={state.configPending && !state.config}
              emptyState={emptyState}
              selectedKey={state.selectedKey}
              costCurrency={state.costCurrency}
              sortByRequests={state.sortByRequests}
              onSelect={state.selectRow}
              onToggleSort={state.toggleSortByRequests}
              registerRow={state.registerRow}
            />

            {/* Below lg the detail sits under the list. Nothing renders while
                no row is selected, so the catalog owns the full width. */}
            {state.selectedRow ? (
              <div className="min-w-0" data-testid="models-detail-column">
                <ModelDetailPanel
                  row={state.selectedRow}
                  provider={state.selectedProvider}
                  config={state.config}
                  references={state.references}
                  aggregateMemberships={state.aggregateMemberships}
                  customEndpoints={state.customEndpoints}
                  costCurrency={state.costCurrency}
                  onClose={() => state.selectRow(null)}
                />
              </div>
            ) : null}
          </div>
        </>
      )}
    </div>
  )
}
