import { useRef } from 'react'
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { ApiKeySummary } from '@/types/apiKeys'
import type { CustomEndpointsResponse } from '@/types/endpoints'
import type { ProviderSummary } from '@/services/gateway'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { ApiKeyFilter } from './ApiKeyFilter'
import { QUICK_VIEWS, CLIENT_KIND_OPTIONS, TIME_PRESET_OPTIONS } from './shared'
import type { DateInput, QuickView, StatusFilter, TimePreset } from './shared'

interface LogsFiltersCardProps {
  activeFilters: Array<{ key: string; label: string; onRemove: () => void }>
  filtersExpanded: boolean
  setFiltersExpanded: (next: boolean | ((prev: boolean) => boolean)) => void
  handleResetFilters: () => void
  activeQuickView: QuickView | null
  applyQuickView: (view: QuickView) => void
  providerFilter: string
  setProviderFilter: (value: string) => void
  endpointFilter: string
  setEndpointFilter: (value: string) => void
  selectedApiKeys: number[]
  setSelectedApiKeys: (value: number[]) => void
  modelFilter: string
  setModelFilter: (value: string) => void
  searchFilter: string
  setSearchFilter: (value: string) => void
  timePreset: TimePreset
  applyTimePreset: (preset: TimePreset) => void
  clientKindFilter: string
  setClientKindFilter: (value: string) => void
  sessionFilter: string
  setSessionFilter: (value: string) => void
  statusFilter: StatusFilter
  setStatusFilter: (value: StatusFilter) => void
  fromDate: DateInput
  setFromDate: (value: DateInput) => void
  toDate: DateInput
  setToDate: (value: DateInput) => void
  providerOptions: ProviderSummary[]
  apiKeys: ApiKeySummary[]
  apiKeysLoading: boolean
  customEndpoints: CustomEndpointsResponse['endpoints'] | undefined
}

export function LogsFiltersCard(props: LogsFiltersCardProps) {
  const { t } = useTranslation()
  const {
    activeFilters,
    filtersExpanded,
    setFiltersExpanded,
    handleResetFilters,
    activeQuickView,
    applyQuickView,
    providerFilter,
    setProviderFilter,
    endpointFilter,
    setEndpointFilter,
    selectedApiKeys,
    setSelectedApiKeys,
    modelFilter,
    setModelFilter,
    searchFilter,
    setSearchFilter,
    timePreset,
    applyTimePreset,
    clientKindFilter,
    setClientKindFilter,
    sessionFilter,
    setSessionFilter,
    statusFilter,
    setStatusFilter,
    fromDate,
    setFromDate,
    toDate,
    setToDate,
    providerOptions,
    apiKeys,
    apiKeysLoading,
    customEndpoints
  } = props

  // `custom` opens the advanced date inputs instead of writing a scope of its
  // own. The select hands focus back to its trigger when it closes, so defer
  // the date-input focus to that close callback instead of racing it.
  const focusFromDateOnCloseRef = useRef(false)
  const handleTimePresetChange = (value: TimePreset) => {
    applyTimePreset(value)
    if (value === 'custom') {
      focusFromDateOnCloseRef.current = true
      setFiltersExpanded(true)
    }
  }

  // Relative presets can store a full local date-time; a native date input
  // only understands the date part.
  const toDateInputValue = (value: DateInput) => (value.includes('T') ? value.slice(0, 10) : value)

  return (
    <Card
      data-testid="logs-filters-card"
      className="overflow-hidden"
    >
      <CardContent className="space-y-3 p-4">
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <p className="text-sm font-semibold text-foreground">{t('logs.filtersTitle')}</p>
                {activeFilters.length > 0 && (
                  <Badge variant="outline" className="border-transparent bg-secondary px-2.5 py-0.5 text-[11px] font-semibold text-foreground">
                    {t('common.filters.activeCount', { count: activeFilters.length })}
                  </Badge>
                )}
              </div>
              <p className="text-xs text-muted-foreground">{t('logs.filtersDescription')}</p>
            </div>
            <div className="flex items-center gap-1.5">
              {activeFilters.length > 0 && (
                <Button variant="ghost" size="sm" onClick={handleResetFilters} className="h-8 px-3 text-xs">
                  {t('common.actions.reset')}
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setFiltersExpanded((prev) => !prev)}
                className="h-8 px-3 text-xs"
                data-testid="logs-filters-toggle"
                aria-expanded={filtersExpanded}
              >
                {filtersExpanded ? (
                  <>
                    {t('logs.filters.less')}
                    <ChevronUp className="ml-1 h-4 w-4" />
                  </>
                ) : (
                  <>
                    {t('logs.filters.more')}
                    <ChevronDown className="ml-1 h-4 w-4" />
                  </>
                )}
              </Button>
            </div>
          </div>

          {/* Always-visible compact bar: free-text search plus the four
              decisions people make most often (when / did it fail / which
              client). Everything else lives behind the advanced toggle. */}
          <div className="flex flex-col gap-2 lg:flex-row lg:items-center">
            <div className="relative min-w-0 flex-1 lg:max-w-md">
              <Search
                className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                value={searchFilter}
                onChange={(e) => setSearchFilter(e.target.value)}
                placeholder={t('logs.filters.searchPlaceholder')}
                aria-label={t('logs.filters.search')}
                data-testid="logs-search-input"
                className="pl-9 pr-9"
              />
              {searchFilter ? (
                <button
                  type="button"
                  onClick={() => setSearchFilter('')}
                  aria-label={t('logs.filters.clearSearch')}
                  className="absolute right-2 top-1/2 inline-flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              ) : null}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Select value={timePreset} onValueChange={(v) => handleTimePresetChange(v as TimePreset)}>
                <SelectTrigger className="w-[136px]" aria-label={t('logs.filters.timePreset')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent
                  onCloseAutoFocus={(event) => {
                    if (!focusFromDateOnCloseRef.current) return
                    focusFromDateOnCloseRef.current = false
                    event.preventDefault()
                    document.getElementById('logs-from-date-filter')?.focus()
                  }}
                >
                  {TIME_PRESET_OPTIONS.map((preset) => (
                    <SelectItem key={preset} value={preset}>
                      {t(`logs.timePresets.${preset}` as const)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Select value={statusFilter} onValueChange={(v) => setStatusFilter(v as StatusFilter)}>
                <SelectTrigger className="w-[132px]" aria-label={t('logs.filters.status')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('logs.filters.statusAll')}</SelectItem>
                  <SelectItem value="success">{t('logs.filters.statusSuccess')}</SelectItem>
                  <SelectItem value="error">{t('logs.filters.statusError')}</SelectItem>
                </SelectContent>
              </Select>
              <Select value={clientKindFilter} onValueChange={setClientKindFilter}>
                <SelectTrigger className="w-[168px]" aria-label={t('logs.filters.clientKind')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('logs.filters.clientKindAll')}</SelectItem>
                  {CLIENT_KIND_OPTIONS.map((kind) => (
                    <SelectItem key={kind} value={kind}>
                      {t(`dashboard.usage.clientKinds.${kind}`, { defaultValue: kind })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>

          {/* Rendered only when there is something to summarise: an empty
              state here was a full-width gray bar reading "全部请求", which
              looked like an unused input and said nothing the selects below
              (all set to 全部…) did not already say. */}
          {activeFilters.length > 0 ? (
            <div className="flex min-h-10 flex-wrap items-center gap-2 rounded-lg bg-secondary px-3 py-2">
              {activeFilters.map((f) => (
                <Badge
                  key={f.key}
                  variant="outline"
                  role="button"
                  tabIndex={0}
                  className="flex cursor-pointer items-center gap-1 border border-border bg-card px-2.5 py-1 text-[11px] font-semibold text-foreground/90 transition hover:bg-secondary"
                  onClick={f.onRemove}
                  onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); f.onRemove() } }}
                >
                  {f.label}
                  <X className="h-3 w-3" aria-hidden="true" />
                </Badge>
              ))}
            </div>
          ) : null}

          <SegmentedControl<QuickView>
            value={activeQuickView}
            onChange={applyQuickView}
            className="flex-wrap"
            aria-label={t('logs.filtersTitle')}
            options={QUICK_VIEWS.map((view) => ({
              value: view,
              label: t(`logs.quickViews.${view}` as const)
            }))}
          />
        </div>
        {filtersExpanded && (
          <div className="mt-3 grid gap-3 rounded-xl bg-secondary p-3 md:grid-cols-2 xl:grid-cols-4 animate-in fade-in slide-in-from-top-2 duration-200">
            <div className="space-y-2">
              <Label>{t('logs.filters.provider')}</Label>
              <Select value={providerFilter} onValueChange={setProviderFilter}>
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('logs.filters.providerAll')}</SelectItem>
                  {providerOptions.map((provider) => (
                    <SelectItem key={provider.id} value={provider.id}>
                      {provider.label ?? provider.id}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>

            <div className="space-y-2">
              <Label>{t('logs.filters.endpoint')}</Label>
              <Select value={endpointFilter} onValueChange={setEndpointFilter}>
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('logs.filters.endpointAll')}</SelectItem>
                  <SelectItem value="anthropic">{t('logs.filters.endpointAnthropic')}</SelectItem>
                  <SelectItem value="openai">{t('logs.filters.endpointOpenAI')}</SelectItem>
                  {customEndpoints?.map((ep) => (
                    <SelectItem key={ep.id} value={ep.id}>
                      {ep.label || ep.id}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>

            <ApiKeyFilter
              className="md:col-span-2"
              apiKeys={apiKeys}
              selected={selectedApiKeys}
              disabled={apiKeysLoading}
              onChange={setSelectedApiKeys}
            />

            <div className="space-y-2">
              <Label>{t('logs.filters.modelId')}</Label>
              <Input
                value={modelFilter}
                onChange={(e) => setModelFilter(e.target.value)}
                placeholder={t('logs.filters.modelPlaceholder')}
              />
            </div>

            <div className="space-y-2">
              <Label htmlFor="logs-from-date-filter">{t('logs.filters.startDate')}</Label>
              <Input
                id="logs-from-date-filter"
                type="date"
                value={toDateInputValue(fromDate)}
                onChange={(e) => setFromDate(e.target.value)}
              />
            </div>

            <div className="space-y-2">
              <Label htmlFor="logs-to-date-filter">{t('logs.filters.endDate')}</Label>
              <Input
                id="logs-to-date-filter"
                type="date"
                value={toDateInputValue(toDate)}
                onChange={(e) => setToDate(e.target.value)}
              />
            </div>

            {/* Sessions tie one client conversation's turns together; the id
                is opaque, so this is a paste-in exact match rather than a
                picker. */}
            <div className="space-y-2 md:col-span-2">
              <Label htmlFor="logs-session-filter">{t('logs.filters.session')}</Label>
              <Input
                id="logs-session-filter"
                value={sessionFilter}
                onChange={(e) => setSessionFilter(e.target.value)}
                placeholder={t('logs.filters.sessionPlaceholder')}
                className="font-mono"
              />
            </div>
          </div>
        )}
      </CardContent>
    </Card>
  )
}
