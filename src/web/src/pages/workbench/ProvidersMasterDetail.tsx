import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowLeft } from 'lucide-react'
import { ConfirmDialog } from '@/components/ConfirmDialog'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { PageState } from '@/components/PageState'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import type { ProviderConfig } from '@/types/providers'
import { PROVIDER_TYPE_OPTIONS, providerTypeLabel } from './ProviderDrawerSteps'
import { ProviderDetailPanel } from './ProviderDetailPanel'
import {
  ENDPOINT_PROTOCOL_SHORT,
  providerProtocolSurfaces,
  summarizeProviderAuth
} from './shared'
import type { ProvidersState } from './useProvidersState'

interface ProvidersMasterDetailProps {
  providers: ProvidersState
  configPending: boolean
  /** Config load failure — rendered as an error state, never as "no providers". */
  configError?: string | null
  onRetryConfig?: () => void
  selectedProviderId: string | null
  onSelectProvider: (providerId: string) => void
  onTest: (provider: ProviderConfig) => void
  onRequestDelete: (provider: ProviderConfig) => void
  /** Draft dirtiness of the mounted detail panel (guarded navigation). */
  onDirtyChange?: (dirty: boolean) => void
  /** Provider id that should land in edit mode (just created / edit intent). */
  autoEditProviderId?: string | null
}

/**
 * Providers view: left rail (search + type filter + provider rows) and the
 * inline-editing detail panel on the right. Replaces the old card grid +
 * multi-step drawer.
 */
export function ProvidersMasterDetail({
  providers,
  configPending,
  configError,
  onRetryConfig,
  selectedProviderId,
  onSelectProvider,
  onTest,
  onRequestDelete,
  onDirtyChange,
  autoEditProviderId
}: ProvidersMasterDetailProps) {
  const { t } = useTranslation()
  const {
    filteredProviders,
    providerSearch,
    setProviderSearch,
    providerTypeFilter,
    setProviderTypeFilter
  } = providers
  const providersLength = providers.providers.length

  // Switching providers discards the inline draft — confirm first when dirty.
  const [panelDirty, setPanelDirty] = useState(false)
  const [pendingSelect, setPendingSelect] = useState<string | null>(null)
  // The panel reports dirtiness here; the workbench taps the same signal to
  // guard its view switch.
  const handleDirtyChange = useCallback(
    (dirty: boolean) => {
      setPanelDirty(dirty)
      onDirtyChange?.(dirty)
    },
    [onDirtyChange]
  )

  // Below lg the rail and the panel can't sit side by side, so the page acts
  // as a two-step drill-down: list → detail (with a back button). Start on the
  // list even when a selection was persisted, so mobile users can switch
  // providers.
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false)
  const firstSelectionRef = useRef(true)
  useEffect(() => {
    if (firstSelectionRef.current) {
      firstSelectionRef.current = false
      return
    }
    if (selectedProviderId) setMobileDetailOpen(true)
    else setMobileDetailOpen(false)
  }, [selectedProviderId])

  // Closing the tab / reloading with an unsaved draft deserves the browser's
  // own leave-confirmation prompt.
  useEffect(() => {
    if (!panelDirty) return
    const handler = (event: BeforeUnloadEvent) => {
      event.preventDefault()
      event.returnValue = ''
    }
    window.addEventListener('beforeunload', handler)
    return () => window.removeEventListener('beforeunload', handler)
  }, [panelDirty])

  const handleRailSelect = (providerId: string) => {
    if (panelDirty && providerId !== selectedProviderId) {
      setPendingSelect(providerId)
      return
    }
    onSelectProvider(providerId)
    setMobileDetailOpen(true)
  }

  const selectedProvider = providers.providers.find(
    (item) => item.id === selectedProviderId
  ) ?? null

  const renderRailAuthLabel = (provider: ProviderConfig) => {
    const auth = summarizeProviderAuth(provider)
    if (auth.kind === 'aggregate') return t('providers.masterDetail.authNotRequired')
    if (auth.kind === 'named') return t('providers.masterDetail.keysMeta', { count: auth.namedKeys })
    if (auth.kind === 'single') return t('providers.masterDetail.singleKeyMeta')
    return t('providers.masterDetail.noKeysMeta')
  }

  const renderRailObservation = (provider: ProviderConfig) => {
    const observation = providers.providerTraffic[provider.id] ?? {
      state: 'unknown' as const,
      requests: 0,
      failures: 0
    }
    const label =
      observation.state === 'success'
        ? t('providers.masterDetail.observationSuccess', { count: observation.requests })
        : observation.state === 'failure'
          ? t('providers.masterDetail.observationFailure', { count: observation.requests })
          : t('providers.masterDetail.observationUnknown')
    return { observation, label }
  }

  return (
    <div className="grid gap-4 lg:grid-cols-[300px_minmax(0,1fr)]">
      {configError ? (
        <PageState
          className="lg:col-span-2"
          tone="danger"
          title={t('common.status.error')}
          description={configError}
          action={onRetryConfig ? (
            <Button variant="outline" onClick={onRetryConfig}>
              {t('common.actions.refresh')}
            </Button>
          ) : undefined}
        />
      ) : (
        <>
      <Card className={cn('h-fit overflow-hidden lg:sticky lg:top-4', mobileDetailOpen && selectedProvider ? 'hidden lg:block' : '')}>
        <CardContent className="p-0">
          <div className="space-y-2 border-b border-border bg-secondary/50 px-3 py-3">
            <Input
              value={providerSearch}
              onChange={(event) => setProviderSearch(event.target.value)}
              placeholder={t('providers.filters.searchPlaceholder')}
              className="h-9"
            />
            <div className="flex items-center gap-2">
              <Select value={providerTypeFilter} onValueChange={setProviderTypeFilter}>
                <SelectTrigger className="h-9 flex-1 text-xs" aria-label={t('providers.table.type')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('providers.filters.typeAll')}</SelectItem>
                  {PROVIDER_TYPE_OPTIONS.map((option) => (
                    <SelectItem key={option.value ?? 'custom'} value={option.value ?? 'custom'}>
                      {option.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Badge variant="secondary" className="shrink-0 px-2.5 py-1 text-[11px]">
                {t('providers.groupCount', { count: filteredProviders.length })}
              </Badge>
            </div>
          </div>

          {configPending ? (
            <div className="flex min-h-[160px] items-center justify-center text-sm text-muted-foreground">
              {t('common.loading')}
            </div>
          ) : providersLength === 0 ? (
            <div className="p-4">
              <PageState
                compact
                title={t('providers.emptyState')}
                description={(
                  <>
                    <p>{t('providers.emptyStateSub')}</p>
                    <p className="mt-1">{t('workbench.list.emptyHint')}</p>
                  </>
                )}
              />
            </div>
          ) : filteredProviders.length === 0 ? (
            <div className="p-4">
              <PageState compact title={t('providers.emptyFiltered')} />
            </div>
          ) : (
            <ul className="max-h-[60vh] overflow-y-auto p-2 lg:max-h-[calc(100vh-320px)]">
              {filteredProviders.map((provider) => {
                const active = provider.id === selectedProviderId
                const testResult = providers.testResults[provider.id] ?? null
                const testFailed = testResult !== null && !testResult.ok
                const failTitle = testFailed
                  ? testResult.message
                    ? `${t('providers.masterDetail.testFailedShort')}: ${testResult.message}`
                    : t('providers.masterDetail.testFailedShort')
                  : undefined
                const surfaces = providerProtocolSurfaces(provider)
                const { observation, label: observationLabel } = renderRailObservation(provider)
                return (
                  <li key={provider.id}>
                    <button
                      type="button"
                      data-testid="provider-rail-row"
                      onClick={() => handleRailSelect(provider.id)}
                      aria-current={active ? 'true' : undefined}
                      className={cn(
                        'motion-surface w-full border border-transparent px-3 py-2.5 text-left',
                        active
                          ? 'border-foreground bg-secondary'
                          : 'hover:bg-muted/40'
                      )}
                    >
                      <span className="flex items-center justify-between gap-2">
                        <span className="flex min-w-0 flex-1 items-center gap-1.5 text-sm font-medium">
                          {testFailed ? (
                            <span
                              className="h-1.5 w-1.5 shrink-0 rounded-full bg-destructive"
                              title={failTitle}
                              aria-label={t('providers.masterDetail.testFailedShort')}
                            />
                          ) : null}
                          <span className="truncate">{provider.label || provider.id}</span>
                        </span>
                        <Badge variant={active ? 'default' : 'secondary'} className="shrink-0 text-[10px]">
                          {providerTypeLabel(provider.type, t)}
                        </Badge>
                      </span>
                      <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                        <span className="font-mono">{provider.id}</span>
                        {surfaces.length > 0 ? (
                          <span> · {surfaces.map((protocol) => ENDPOINT_PROTOCOL_SHORT[protocol]).join(' / ')}</span>
                        ) : null}
                      </span>
                      <span className="mt-0.5 flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                        <span className="min-w-0 truncate">
                          {t('providers.masterDetail.modelsMeta', {
                            count: provider.models?.length ?? 0
                          })}
                          {' · '}
                          {renderRailAuthLabel(provider)}
                        </span>
                        <span
                          data-testid="provider-rail-observation"
                          data-observation-state={observation.state}
                          title={t('providers.masterDetail.observationHint')}
                          className={cn(
                            'shrink-0',
                            observation.state === 'failure' ? 'text-warning' : 'text-muted-foreground'
                          )}
                        >
                          {observationLabel}
                        </span>
                      </span>
                    </button>
                  </li>
                )
              })}
            </ul>
          )}
        </CardContent>
      </Card>

      <div className={cn('min-w-0', mobileDetailOpen ? 'block' : 'hidden lg:block')}>
        {selectedProvider ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="mb-2 lg:hidden"
            onClick={() => setMobileDetailOpen(false)}
          >
            <ArrowLeft className="mr-1.5 h-4 w-4" aria-hidden="true" />
            {t('providers.masterDetail.backToList')}
          </Button>
        ) : null}
        {configPending ? (
          <Card>
            <CardContent className="flex min-h-[240px] items-center justify-center text-sm text-muted-foreground">
              {t('common.loading')}
            </CardContent>
          </Card>
        ) : selectedProvider ? (
          <ProviderDetailPanel
            key={selectedProvider.id}
            provider={selectedProvider}
            allProviders={providers.providers}
            testResult={providers.testResults[selectedProvider.id] ?? null}
            traffic={
              providers.providerTraffic[selectedProvider.id] ?? {
                state: 'unknown',
                requests: 0,
                failures: 0
              }
            }
            testing={providers.testingProviderId === selectedProvider.id}
            onTest={onTest}
            onRequestDelete={onRequestDelete}
            onSubmit={providers.handleUpdateProvider}
            onDirtyChange={handleDirtyChange}
            startInEdit={autoEditProviderId === selectedProvider.id}
          />
        ) : (
          <Card>
            <CardContent className="p-0">
              <PageState
                title={t('providers.masterDetail.emptyDetailTitle')}
                description={t('providers.masterDetail.emptyDetailHint')}
              />
            </CardContent>
          </Card>
        )}
      </div>

      <ConfirmDialog
        open={!!pendingSelect}
        onOpenChange={(open) => {
          if (!open) setPendingSelect(null)
        }}
        title={t('providers.masterDetail.unsavedTitle')}
        description={t('providers.masterDetail.unsavedBody')}
        confirmLabel={t('providers.masterDetail.unsavedConfirm')}
        cancelLabel={t('common.actions.cancel')}
        onConfirm={() => {
          if (pendingSelect) {
            onSelectProvider(pendingSelect)
            setMobileDetailOpen(true)
          }
          setPendingSelect(null)
        }}
      />
        </>
      )}
    </div>
  )
}
