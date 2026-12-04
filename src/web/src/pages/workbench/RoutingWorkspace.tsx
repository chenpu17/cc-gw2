import { useTranslation } from 'react-i18next'
import { ChevronRight } from 'lucide-react'
import type { CustomEndpoint } from '@/types/endpoints'
import type { GatewayConfig } from '@/types/providers'
import { EndpointConfigCard } from './EndpointConfigCard'
import { RoutingDefaultsCard } from './RoutingDefaultsCard'
import { RoutingEndpointRail } from './RoutingEndpointRail'
import { RoutingRulesList } from './RoutingRulesList'
import { RoutingSimulator } from './RoutingSimulator'
import { RoutingTopology } from './RoutingTopology'
import type { RoutingState } from './useRoutingState'

/**
 * Routing page workspace. lg+: three columns — endpoint rail (1), main
 * (2fr) = default forwarding + draggable model-route rules, side (1fr,
 * sticky) = hit simulator + endpoint config. Below lg the rail is hidden and
 * the toolbar Select (EndpointSwitcher) is the fallback. Templates stay a
 * toolbar dialog on every viewport.
 */
export function RoutingWorkspace({
  routing,
  config,
  customEndpoints,
  routeCounts,
  selectedEndpointId,
  onSelectEndpoint,
  onEditEndpoint,
  onDeleteEndpoint
}: {
  routing: RoutingState
  config: GatewayConfig | null
  customEndpoints: CustomEndpoint[]
  routeCounts: Record<string, number>
  selectedEndpointId: string | null
  onSelectEndpoint: (endpointId: string) => void
  onEditEndpoint: (endpoint: CustomEndpoint) => void
  onDeleteEndpoint: (endpoint: CustomEndpoint) => void
}) {
  const { t } = useTranslation()
  const endpoint = selectedEndpointId ?? routing.endpointTabs[0]?.key ?? 'anthropic'
  const tabInfo = routing.endpointTabs.find((tab) => tab.key === endpoint)
  const isGeminiSurface = tabInfo?.protocols?.includes('gemini') ?? false
  const hasUnsavedChanges =
    Boolean(routing.isDirtyByEndpoint[endpoint]) || Boolean(routing.isDefaultsDirtyByEndpoint[endpoint])
  const endpointRuleCount = routing.routesByEndpoint[endpoint]?.length ?? 0
  const endpointDefaultTarget = routing.defaultsByEndpoint[endpoint]?.completion?.trim()
  const endpointLabel = tabInfo?.label ?? endpoint

  const endpointPath = (() => {
    if (endpoint === 'anthropic') return '/anthropic'
    if (endpoint === 'openai') return '/openai'
    if (endpoint === 'gemini') return '/v1beta'
    const custom = customEndpoints.find((item) => item.id === endpoint)
    if (custom?.paths?.length) return custom.paths[0].path
    if (custom?.path) return custom.path
    return `/${endpoint}`
  })()

  return (
    <div data-testid="routing-workspace" className="flex flex-col gap-3.5">
      {isGeminiSurface ? (
        <p
          data-testid="gemini-routing-notice"
          role="note"
          className="border border-border bg-secondary/50 px-3 py-2 text-xs leading-relaxed text-muted-foreground"
        >
          {t('workbench.routing.geminiNotice')}
        </p>
      ) : null}
      {/* Compact context strip: client → endpoint → saved rules → default.
          Breadcrumb, not a second topology: targets still resolve only through
          the backend resolver shown by the simulator below. */}
      <div
        data-testid="routing-breadcrumb"
        className="flex min-w-0 items-center gap-1 overflow-hidden text-[11px] text-muted-foreground"
      >
        <span className="shrink-0">{t('workbench.topology.flowClient')}</span>
        <ChevronRight className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="truncate font-medium text-foreground">{endpointLabel}</span>
        <code className="hidden truncate font-mono text-[10.5px] sm:inline">{endpointPath}</code>
        <ChevronRight className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="shrink-0">
          {t('workbench.breadcrumb.rules', { count: endpointRuleCount })}
        </span>
        <ChevronRight className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="truncate">
          {endpointDefaultTarget
            ? t('workbench.breadcrumb.defaultTarget', { target: endpointDefaultTarget })
            : t('workbench.breadcrumb.defaultEmpty')}
        </span>
      </div>
      <div className="grid items-start gap-3.5 lg:grid-cols-[210px_minmax(0,2fr)_minmax(0,1fr)]">
        <RoutingEndpointRail
          tabs={routing.endpointTabs}
          customEndpoints={customEndpoints}
          routeCounts={routeCounts}
          selectedEndpointId={selectedEndpointId}
          onSelect={onSelectEndpoint}
          onEditEndpoint={onEditEndpoint}
          onDeleteEndpoint={onDeleteEndpoint}
        />
        <div className="flex flex-col gap-3.5">
          <RoutingDefaultsCard routing={routing} endpoint={endpoint} />
          <RoutingRulesList routing={routing} endpoint={endpoint} tabInfo={tabInfo} />
        </div>

        <div className="flex flex-col gap-3.5 lg:sticky lg:top-4">
          <RoutingSimulator
            tabs={routing.endpointTabs}
            endpoint={endpoint}
            onEndpointChange={onSelectEndpoint}
            hasUnsavedChanges={hasUnsavedChanges}
            config={config}
          />
          <EndpointConfigCard routing={routing} endpoint={endpoint} tabInfo={tabInfo} config={config} customEndpoints={customEndpoints} />
        </div>
      </div>
      {/* Read-only projection sits after the editor: on narrow screens the
          editable rules/defaults must come first, not a full-height diagram. */}
      <RoutingTopology routing={routing} endpoint={endpoint} endpointPath={endpointPath} config={config} />
    </div>
  )
}
