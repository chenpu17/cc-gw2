import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { useApiQuery } from '@/hooks/useApiQuery'
import { routingApi } from '@/services/routing'
import type { GatewayConfig, ProviderConfig } from '@/types/providers'
import type { RouteMatchReason, RoutingSimulateResponse } from '@/types/routing'
import { getEndpointFamilies, type ManagementTab } from './shared'

const DEBOUNCE_MS = 350

type ProtocolFamily = 'anthropic' | 'openai' | 'gemini'
type ProtocolSurface = 'anthropic' | 'openai' | 'openai-responses' | 'gemini'

/** Family of the endpoint's first configured path — the backend's default
 * when the simulator does not name a family explicitly. */
function inferFirstPathFamily(protocols?: string[]): ProtocolFamily {
  const first = protocols?.[0]
  if (first === 'gemini') return 'gemini'
  if (first?.startsWith('openai')) return 'openai'
  return 'anthropic'
}

function firstPathSurface(protocols?: string[]): ProtocolSurface {
  const first = protocols?.[0]
  if (first === 'gemini') return 'gemini'
  if (first === 'anthropic') return 'anthropic'
  if (first === 'openai-responses') return 'openai-responses'
  if (first?.startsWith('openai')) return 'openai'
  return 'anthropic'
}

/** Wire surface a selected family speaks on this endpoint. OpenAI keeps its
 * chat vs Responses distinction because native passthrough depends on it. */
function familySurface(family: ProtocolFamily, protocols?: string[]): ProtocolSurface {
  if (family === 'gemini') return 'gemini'
  if (family === 'anthropic') return 'anthropic'
  const openaiPath = protocols?.find((protocol) => protocol.startsWith('openai'))
  return openaiPath === 'openai-responses' ? 'openai-responses' : 'openai'
}

/**
 * Protocol surfaces a provider serves natively — mirrors the backend's
 * `serves_protocol_natively`. The primary surface comes from `type`; extra
 * `endpoints[]` add surfaces without conversion.
 */
function providerSurfaces(provider: ProviderConfig): Set<ProtocolSurface> {
  const surfaces = new Set<ProtocolSurface>()
  const type = provider.type ?? 'openai'
  if (type === 'anthropic') surfaces.add('anthropic')
  else if (type === 'openai-responses') surfaces.add('openai-responses')
  else if (type === 'gemini') surfaces.add('gemini')
  else if (type !== 'aggregate') surfaces.add('openai')
  for (const surface of provider.endpoints ?? []) {
    surfaces.add(surface.protocol)
  }
  return surfaces
}

/**
 * Whether the simulated request can reach the target without cross-protocol
 * conversion. An aggregate (a multi-candidate plan) has no surface of its own:
 * it is native only when every real backend member natively serves the request
 * surface, since failover may land on any of them. Returns null when the config
 * cannot answer honestly (provider/model/member missing).
 */
function deriveProtocolMode(
  config: GatewayConfig | null,
  providerId: string,
  modelId: string,
  surface: ProtocolSurface,
  candidateProviderIds: string[] = []
): 'direct' | 'convert' | null {
  if (!config) return null

  if (candidateProviderIds.length > 1) {
    const candidateProviders: ProviderConfig[] = []
    for (const candidateId of candidateProviderIds) {
      const candidate = config.providers.find((item) => item.id === candidateId)
      if (!candidate) return null
      candidateProviders.push(candidate)
    }
    return candidateProviders.every((item) => providerSurfaces(item).has(surface))
      ? 'direct'
      : 'convert'
  }

  const provider = config.providers.find((item) => item.id === providerId)
  if (!provider) return null

  if (provider.type === 'aggregate') {
    const members = (provider.models ?? []).find((item) => item.id === modelId)?.members ?? []
    if (members.length === 0) return null
    const memberProviders: ProviderConfig[] = []
    for (const member of members) {
      const separator = member.target.indexOf(':')
      if (separator <= 0) return null
      const memberProvider = config.providers.find(
        (item) => item.id === member.target.slice(0, separator)
      )
      if (!memberProvider) return null
      memberProviders.push(memberProvider)
    }
    return memberProviders.every((item) => providerSurfaces(item).has(surface))
      ? 'direct'
      : 'convert'
  }

  return providerSurfaces(provider).has(surface) ? 'direct' : 'convert'
}

function getReasonMeta(
  reason: RouteMatchReason,
  t: TFunction
): { label: string; tone: 'hit' | 'fallback'; detail?: string } {
  switch (reason.kind) {
    case 'modelRoute':
      return {
        label: reason.viaAlias
          ? t('workbench.hitSim.reasonModelRouteAlias')
          : t('workbench.hitSim.reasonModelRoute'),
        tone: 'hit'
      }
    case 'directMatch':
      return { label: t('workbench.hitSim.reasonDirectMatch'), tone: 'hit' }
    case 'thinkingDefault':
      return { label: t('workbench.hitSim.reasonThinkingDefault'), tone: 'hit' }
    case 'completionDefault':
      return { label: t('workbench.hitSim.reasonCompletionDefault'), tone: 'hit' }
    case 'longContextDefault':
      return {
        label: t('workbench.hitSim.reasonLongContext'),
        tone: 'hit',
        detail: t('workbench.hitSim.longContextDetail', {
          estimate: reason.tokenEstimate.toLocaleString(),
          threshold: reason.threshold.toLocaleString()
        })
      }
    case 'fallback':
      return { label: t('workbench.hitSim.reasonFallback'), tone: 'fallback' }
  }
  // Exhaustiveness guard: if RouteMatchReason gains a variant the switch above
  // doesn't handle, the `never` assignment fails to compile, forcing an update.
  // The return below only runs for a malformed runtime payload (unknown kind).
  const _exhaustive: never = reason
  void _exhaustive
  return { label: t('workbench.hitSim.reasonFallback'), tone: 'fallback' }
}

/**
 * Routing hit-simulator: type a client model name and see, in real time, which
 * route rule the gateway would match and where the request would be forwarded.
 * Read-only. Mirrors the "命中模拟" panel in the redesign mockup.
 */
export function RoutingSimulator({
  tabs,
  endpoint: endpointProp,
  onEndpointChange,
  hasUnsavedChanges = false,
  config = null
}: {
  tabs: ManagementTab[]
  endpoint?: string
  onEndpointChange?: (endpointId: string) => void
  hasUnsavedChanges?: boolean
  config?: GatewayConfig | null
}) {
  const { t } = useTranslation()
  // `providers` is a workbench tab, not a routable endpoint.
  const endpointTabs = tabs.filter((tab) => tab.key !== 'providers')

  const [internalEndpoint, setInternalEndpoint] = useState(endpointTabs[0]?.key ?? 'anthropic')
  const endpoint = endpointProp ?? internalEndpoint
  const setEndpoint = (next: string) => {
    if (endpointProp && onEndpointChange) onEndpointChange(next)
    else setInternalEndpoint(next)
  }
  const [model, setModel] = useState('')
  const [thinking, setThinking] = useState(false)
  const [debouncedModel, setDebouncedModel] = useState('')
  const endpointProtocols = endpointTabs.find((tab) => tab.key === endpoint)?.protocols
  const families = getEndpointFamilies(endpointProtocols)
  // Which family the endpoint's first configured path belongs to. Used as the
  // simulator's default when several families are served; for single-family
  // endpoints the backend derives the protocol from the path itself.
  const firstPathFamily = inferFirstPathFamily(endpointProtocols)
  const [protocol, setProtocol] = useState<ProtocolFamily>(firstPathFamily)

  const isCustomEndpoint = endpoint !== 'anthropic' && endpoint !== 'openai'
  // Unified endpoints accept several families; the route table branches by
  // family, so the simulator must let the operator pick which one to test.
  const familyCount =
    (families.anthropic ? 1 : 0) + (families.openai ? 1 : 0) + (families.gemini ? 1 : 0)
  const showProtocol = isCustomEndpoint && familyCount > 1
  const simulatedProtocol = showProtocol ? protocol : undefined
  // The wire protocol the simulated request actually speaks: an explicit
  // selection on unified endpoints, otherwise the endpoint's first configured
  // path. Gemini is its own family — a `/v1beta` endpoint never converts.
  const simulatedSurface: ProtocolSurface =
    endpoint === 'gemini'
      ? 'gemini'
      : showProtocol
        ? familySurface(protocol, endpointProtocols)
        : firstPathSurface(endpointProtocols)

  // Switching between endpoints resets the simulator to that endpoint's first
  // path family. Guarded by a ref so a parent re-render with a new `tabs`
  // identity cannot clobber the operator's selection.
  const lastEndpointRef = useRef(endpoint)
  useEffect(() => {
    if (lastEndpointRef.current === endpoint) return
    lastEndpointRef.current = endpoint
    const pathProtocols = tabs.find((tab) => tab.key === endpoint)?.protocols
    setProtocol(inferFirstPathFamily(pathProtocols))
  }, [endpoint, tabs])

  // 实时预览: 输入停顿后再查询,避免每次按键都打后端。
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedModel(model.trim()), DEBOUNCE_MS)
    return () => clearTimeout(timer)
  }, [model])

  const { data, isFetching, error } = useApiQuery<RoutingSimulateResponse>(
    ['routing', 'simulate', endpoint, debouncedModel, thinking, simulatedProtocol ?? 'auto'],
    routingApi.simulateRequest({
      endpoint,
      model: debouncedModel || undefined,
      thinking,
      // Only unified endpoints need an explicit family; elsewhere the backend
      // mirrors the real proxy path (paths[0] / legacy protocol).
      protocol: simulatedProtocol
    }),
    { retry: false, refetchOnWindowFocus: false, staleTime: Infinity }
  )
  const protocolMode = data
    ? deriveProtocolMode(
        config,
        data.providerId,
        data.modelId,
        simulatedSurface,
        data.candidates?.map((candidate) => candidate.providerId)
      )
    : null

  return (
    <section
      data-testid="routing-hit-simulator"
      className="space-y-3 rounded-lg border border-border bg-card p-4"
    >
      <div>
        <h2 className="text-sm font-semibold text-foreground">{t('workbench.hitSim.title')}</h2>
        <p className="mt-0.5 text-xs text-muted-foreground">{t('workbench.hitSim.subtitle')}</p>
      </div>

      {/* Simulation only resolves routing; it never contacts the provider. */}
      <p data-testid="simulator-readonly-note" className="text-[11px] text-muted-foreground">
        {t('workbench.hitSim.readonlyNote')}
      </p>

      <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
        {endpointProp ? null : (
          <div className="flex items-center gap-2">
            <span className="text-xs text-muted-foreground">{t('workbench.hitSim.endpointLabel')}</span>
            <Select value={endpoint} onValueChange={setEndpoint}>
              <SelectTrigger className="h-8 w-[168px]">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {endpointTabs.map((tab) => (
                  <SelectItem key={tab.key} value={tab.key}>
                    {tab.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
        {showProtocol ? (
          <div className="flex items-center gap-2">
            <span className="text-xs text-muted-foreground">{t('workbench.hitSim.protocolLabel')}</span>
            <Select
              value={protocol}
              onValueChange={(value) => setProtocol(value as ProtocolFamily)}
            >
              <SelectTrigger
                data-testid="simulator-protocol"
                className="h-8 w-[128px]"
                aria-label={t('workbench.hitSim.protocolLabel')}
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {families.anthropic ? (
                  <SelectItem value="anthropic">{t('workbench.routing.scopeAnthropic')}</SelectItem>
                ) : null}
                {families.openai ? (
                  <SelectItem value="openai">{t('workbench.routing.scopeOpenai')}</SelectItem>
                ) : null}
                {families.gemini ? (
                  <SelectItem value="gemini">{t('workbench.routing.scopeGemini')}</SelectItem>
                ) : null}
              </SelectContent>
            </Select>
          </div>
        ) : null}
        <label className="flex items-center gap-2 text-xs text-muted-foreground">
          <Switch
            checked={thinking}
            onCheckedChange={setThinking}
            aria-label={t('workbench.hitSim.thinking')}
          />
          {t('workbench.hitSim.thinking')}
        </label>
      </div>

      <Input
        value={model}
        onChange={(event) => setModel(event.target.value)}
        placeholder={t('workbench.hitSim.modelPlaceholder')}
        className="h-9 text-xs"
        spellCheck={false}
        autoComplete="off"
        aria-label={t('workbench.hitSim.modelPlaceholder')}
      />

      {/* Simulation runs against the persisted config on the gateway, so unsaved
          draft edits here are invisible to it. Say so instead of silently
          showing a result that contradicts the editor above. */}
      {hasUnsavedChanges ? (
        <p data-testid="simulator-unsaved-notice" className="text-[11px] text-warning">
          {t('workbench.hitSim.unsavedNotice')}
        </p>
      ) : null}

      <ResultArea
        result={data}
        loading={isFetching}
        errorMessage={error?.message ?? null}
        requestedModel={debouncedModel}
        protocolMode={protocolMode}
      />
    </section>
  )
}

function ResultArea({
  result,
  loading,
  errorMessage,
  requestedModel,
  protocolMode
}: {
  result?: RoutingSimulateResponse
  loading: boolean
  errorMessage: string | null
  requestedModel: string
  protocolMode: 'direct' | 'convert' | null
}) {
  const { t } = useTranslation()

  if (errorMessage) {
    return (
      <p className="text-xs text-muted-foreground">
        {t('workbench.hitSim.errorPrefix')}: {errorMessage}
      </p>
    )
  }

  if (!result) {
    return loading ? (
      <div className="h-[72px] animate-pulse rounded-lg border border-border bg-secondary" />
    ) : (
      <p className="text-xs text-muted-foreground">{t('workbench.hitSim.empty')}</p>
    )
  }

  const meta = getReasonMeta(result.reason, t)
  const isFallback = meta.tone === 'fallback'
  const source = requestedModel || t('workbench.hitSim.anyModel')

  return (
    <div className="space-y-1.5">
      <div
        className={
          isFallback
            ? 'rounded-lg border border-border bg-secondary px-3 py-2.5'
            : 'rounded-lg border border-success bg-success-bg px-3 py-2.5'
        }
      >
        <div
          className={
            isFallback
              ? 'text-[11px] font-semibold text-warning'
              : 'text-[11px] font-semibold text-success'
          }
        >
          {meta.label}
        </div>
        <div className="mt-1 text-xs text-foreground">{source}</div>
        <div className="mt-1 text-xs text-muted-foreground">
          → {result.providerLabel}:{result.modelId}
        </div>
        {protocolMode ? (
          <div className="mt-1 flex flex-wrap items-center gap-1.5">
            <span
              data-testid="simulator-protocol-mode"
              className={
                protocolMode === 'direct'
                  ? 'inline-flex items-center border border-success bg-success-bg px-1.5 py-0.5 text-[10px] font-semibold text-success'
                  : 'inline-flex items-center border border-warning bg-warning-bg px-1.5 py-0.5 text-[10px] font-semibold text-warning'
              }
            >
              {protocolMode === 'direct'
                ? t('workbench.hitSim.protocolModeDirect')
                : t('workbench.hitSim.protocolModeConvert')}
            </span>
            <span className="text-[10.5px] text-muted-foreground">
              {t('workbench.hitSim.protocolDerived')}
            </span>
          </div>
        ) : null}
        {meta.detail ? (
          <div className="mt-1 text-[11px] text-muted-foreground">{meta.detail}</div>
        ) : null}
      </div>
      {(result.candidates?.length ?? 0) > 1 ? (
        <div className="rounded-lg border border-border bg-secondary/50 px-3 py-2.5">
          <div className="text-[11px] font-semibold text-muted-foreground">
            {t('providers.aggregate.simulator.candidatesTitle')}
          </div>
          <ol className="mt-1.5 space-y-1">
            {(result.candidates ?? []).map((candidate, index) => (
              <li key={`${candidate.providerId}:${candidate.modelId}`} className="flex items-center gap-2 text-xs">
                <span className="w-4 shrink-0 text-center text-[10.5px] tabular-nums text-muted-foreground">
                  {index + 1}
                </span>
                <span className="min-w-0 truncate font-mono text-foreground">
                  {candidate.providerLabel}:{candidate.modelId}
                </span>
                {index === 0 ? (
                  <span className="shrink-0 text-[10px] font-medium text-muted-foreground">
                    {t('providers.aggregate.simulator.primaryBadge')}
                  </span>
                ) : null}
              </li>
            ))}
          </ol>
        </div>
      ) : null}
      {isFallback ? (
        <p className="text-[11px] text-muted-foreground">{t('workbench.hitSim.fallbackHint')}</p>
      ) : null}
    </div>
  )
}
