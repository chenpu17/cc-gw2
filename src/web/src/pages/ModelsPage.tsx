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

          {/* Full width until a row is selected, and side-by-side only when
              the workbench can actually hold both: a 360px detail plus the
              table's intrinsic columns needs ~1216px of content width, which
              a 1280/1440 window with the 236px rail does not have. Squeezing
              it in pushed TTFT/TPOT/cost behind a horizontal scroll, so below
              `2xl` the catalog keeps its full width and the detail opens as a
              right-hand drawer instead. Stacking it under the table would
              bury the panel below a long catalog and scroll the list out of
              view. */}
          <div
            data-testid="models-workspace-grid"
            data-detail-open={state.selectedRow ? 'true' : 'false'}
            className={cn(
              'grid items-start gap-4',
              state.selectedRow && '2xl:grid-cols-[minmax(0,1fr)_minmax(320px,360px)]'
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

            {/* Below 2xl the detail floats over the right edge, so opening a
                row never reflows or narrows the catalog. Nothing renders
                while no row is selected. */}
            {state.selectedRow ? (
              <div
                className="min-w-0 max-2xl:fixed max-2xl:inset-y-0 max-2xl:right-0 max-2xl:z-40 max-2xl:w-[min(420px,92vw)] max-2xl:overflow-y-auto max-2xl:border-l max-2xl:border-border max-2xl:bg-background max-2xl:p-3"
                data-testid="models-detail-column"
              >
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
