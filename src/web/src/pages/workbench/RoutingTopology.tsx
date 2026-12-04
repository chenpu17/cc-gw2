import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import { ArrowRight, ChevronDown, ChevronRight } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent } from '@/components/ui/card'
import type { GatewayConfig } from '@/types/providers'
import { resolveRouteTarget, type ModelRouteEntry } from './shared'
import type { RoutingState } from './useRoutingState'

/** Keep the projection dense; the full list lives in the editable rules card. */
const MAX_VISIBLE_RULES = 6

function scrollToRulesCard() {
  document
    .querySelector('[data-testid="routing-rules-card"]')
    ?.scrollIntoView({ behavior: 'smooth', block: 'start' })
}

/**
 * Read-only topology projection of the routing config: client → endpoint →
 * rule/alias match, then each configured rule and default with the backends it
 * resolves to. This is a projection over the same saved targets the rule table
 * edits — it is NOT a second matching implementation. Actual hit semantics
 * (alias expansion, protocol priority, wildcards, fallback) belong to the
 * backend resolver and are surfaced by the hit simulator.
 */
export function RoutingTopology({
  routing,
  endpoint,
  endpointPath,
  config
}: {
  routing: RoutingState
  endpoint: string
  endpointPath: string
  config: GatewayConfig | null
}) {
  const { t } = useTranslation()
  // Below lg the projection is read-only context, so it starts compact and the
  // editable rules keep the first screen. Desktop opens it as before.
  const [expanded, setExpanded] = useState(() =>
    typeof window === 'undefined' ? true : window.matchMedia('(min-width: 1024px)').matches
  )
  const rules = routing.routesByEndpoint[endpoint] ?? []
  const defaults = routing.defaultsByEndpoint[endpoint]
  const visibleRules = rules.slice(0, MAX_VISIBLE_RULES)
  const hiddenRuleCount = Math.max(0, rules.length - visibleRules.length)
  const fallbackEnabled = Boolean(config?.enableRoutingFallback)

  const defaultRows: Array<{ key: string; labelKey: string; target: string }> = []
  if (defaults?.completion?.trim()) {
    defaultRows.push({
      key: 'completion',
      labelKey: 'workbench.topology.defaultCompletion',
      target: defaults.completion.trim()
    })
  }
  if (defaults?.reasoning?.trim()) {
    defaultRows.push({
      key: 'reasoning',
      labelKey: 'workbench.topology.defaultReasoning',
      target: defaults.reasoning.trim()
    })
  }
  if (defaults?.background?.trim()) {
    defaultRows.push({
      key: 'background',
      labelKey: 'workbench.topology.defaultBackground',
      target: defaults.background.trim()
    })
  }

  const scopeLabel = (scope: ModelRouteEntry['scope']) => {
    if (scope === 'anthropic') return t('workbench.routing.scopeAnthropic')
    if (scope === 'openai') return t('workbench.routing.scopeOpenai')
    if (scope === 'gemini') return t('workbench.routing.scopeGemini')
    return t('workbench.topology.scopeShared')
  }

  return (
    <Card data-testid="routing-topology" className="shadow-[var(--surface-shadow)]">
      <CardContent className="space-y-3 p-4">
        <button
          type="button"
          onClick={() => setExpanded((open) => !open)}
          aria-expanded={expanded}
          aria-controls="routing-topology-body"
          aria-label={t('workbench.topology.toggle')}
          data-testid="routing-topology-toggle"
          className="flex w-full items-start justify-between gap-3 rounded-md text-left outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
        >
          <div className="min-w-0">
            <h2 className="text-[13px] font-semibold text-foreground">
              {t('workbench.topology.title')}
            </h2>
            <p className="mt-0.5 text-[11px] text-muted-foreground">
              {t('workbench.topology.subtitle')}
            </p>
          </div>
          <span className="flex shrink-0 items-center gap-2">
            <Badge variant="outline" className="text-[10px] font-normal">
              {t('workbench.topology.readOnlyBadge')}
            </Badge>
            {expanded ? (
              <ChevronDown className="h-4 w-4 text-muted-foreground" aria-hidden="true" />
            ) : (
              <ChevronRight className="h-4 w-4 text-muted-foreground" aria-hidden="true" />
            )}
          </span>
        </button>

        <div
          id="routing-topology-body"
          data-testid="routing-topology-body"
          hidden={!expanded}
          className="space-y-3"
        >

        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
          <span className="border border-border bg-secondary px-2 py-0.5 text-muted-foreground">
            {t('workbench.topology.flowClient')}
          </span>
          <ArrowRight className="h-3 w-3 text-muted-foreground" aria-hidden />
          <span className="border border-border bg-secondary px-2 py-0.5 text-muted-foreground">
            {t('workbench.topology.flowEndpoint')}{' '}
            <span className="font-mono text-foreground">{endpointPath}</span>
          </span>
          <ArrowRight className="h-3 w-3 text-muted-foreground" aria-hidden />
          <span className="border border-foreground bg-secondary px-2 py-0.5 font-semibold text-foreground">
            {t('workbench.topology.flowMatch')}
          </span>
        </div>

        <div className="border-t border-border pt-3">
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
            <h3 className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
              {t('workbench.topology.rulesTitle')}
            </h3>
            <Badge variant="outline" className="text-[10px] font-normal tabular-nums">
              {rules.length}
            </Badge>
          </div>
          <p className="mt-0.5 text-[10.5px] text-muted-foreground">
            {t('workbench.topology.rulesOrderNote')}
          </p>

          {rules.length === 0 ? (
            <div className="mt-2 border border-dashed border-border bg-secondary px-3 py-2.5">
              <p className="text-[11px] font-medium text-foreground">
                {t('workbench.topology.emptyTitle')}
              </p>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                {t('workbench.topology.emptyDescription')}
              </p>
              <button
                type="button"
                onClick={scrollToRulesCard}
                className="mt-1.5 text-[11px] font-medium text-foreground underline-offset-2 transition-colors hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
              >
                {t('workbench.topology.emptyAction')}
              </button>
            </div>
          ) : (
            <ul className="mt-1 divide-y divide-border">
              {visibleRules.map((entry) => (
                <li
                  key={entry.id}
                  className="grid gap-1.5 py-2 sm:grid-cols-[minmax(0,0.9fr)_auto_minmax(0,1.1fr)] sm:items-start sm:gap-2"
                >
                  <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                    <code className="min-w-0 truncate font-mono text-[11px] text-foreground">
                      {entry.source.trim() || '—'}
                    </code>
                    <Badge variant="outline" className="text-[10px] font-normal">
                      {scopeLabel(entry.scope)}
                    </Badge>
                  </div>
                  <ArrowRight
                    className="hidden h-3.5 w-3.5 text-muted-foreground sm:mt-0.5 sm:block"
                    aria-hidden
                  />
                  <div className="min-w-0">
                    {entry.target.trim() ? (
                      <>
                        <code className="block truncate font-mono text-[11px] text-foreground">
                          {entry.target.trim()}
                        </code>
                        <ResolvedTargets target={entry.target} config={config} />
                      </>
                    ) : (
                      <span className="text-[11px] text-muted-foreground">
                        {t('workbench.topology.targetEmpty')}
                      </span>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          )}

          {hiddenRuleCount > 0 ? (
            <button
              type="button"
              onClick={scrollToRulesCard}
              className="mt-1.5 text-[11px] font-medium text-muted-foreground underline-offset-2 transition-colors hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
            >
              {t('workbench.topology.moreRules', { count: hiddenRuleCount })}
            </button>
          ) : null}
        </div>

        <div className="border-t border-border pt-3">
          <h3 className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
            {t('workbench.topology.defaultsTitle')}
          </h3>
          {defaultRows.length === 0 && !fallbackEnabled ? (
            <p className="mt-1 text-[11px] text-muted-foreground">
              {t('workbench.topology.defaultsEmpty')}
            </p>
          ) : (
            <ul className="mt-1 space-y-2">
              {defaultRows.map((row) => (
                <li
                  key={row.key}
                  className="grid gap-1 sm:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)] sm:gap-2"
                >
                  <span className="text-[11px] text-muted-foreground">{t(row.labelKey)}</span>
                  <div className="min-w-0">
                    <code className="block truncate font-mono text-[11px] text-foreground">
                      {row.target}
                    </code>
                    <ResolvedTargets target={row.target} config={config} />
                  </div>
                </li>
              ))}
              {fallbackEnabled ? (
                <li className="grid gap-1 sm:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)] sm:gap-2">
                  <span className="text-[11px] text-muted-foreground">
                    {t('workbench.topology.globalFallback')}
                  </span>
                  <span className="text-[11px] text-muted-foreground">
                    {t('workbench.topology.globalFallbackNote')}
                  </span>
                </li>
              ) : null}
            </ul>
          )}
        </div>
        </div>
      </CardContent>
    </Card>
  )
}

/**
 * Resolve one configured target into the backends it names. Aggregates stay a
 * single row (with a member count) because the virtual model is what was
 * configured; the resolver expands the real members at request time.
 */
function ResolvedTargets({ target, config }: { target: string; config: GatewayConfig | null }) {
  const { t } = useTranslation()
  // Rendering targets before the config loads would falsely report "unmatched".
  if (!config) return null

  const resolved = resolveRouteTarget(target, config)
  if (resolved.length === 0) {
    return (
      <p className="mt-1 text-[10.5px] font-medium text-warning">
        {t('workbench.topology.unresolvedTarget')}
      </p>
    )
  }

  return (
    <ul className="mt-1 space-y-1">
      {resolved.map((item) => {
        const label = `${item.providerLabel}:${item.modelId}`
        return (
          <li
            key={`${item.providerId}:${item.modelId}`}
            className="flex flex-wrap items-center gap-x-2 gap-y-1"
          >
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              <span className="min-w-0 truncate font-mono text-[11px] text-foreground">{label}</span>
              {item.aggregate ? (
                <Badge variant="secondary" className="text-[10px] font-normal">
                  {t('workbench.topology.aggregateBadge')}
                </Badge>
              ) : null}
              {item.aggregate ? (
                <span className="text-[10.5px] text-muted-foreground">
                  {t('workbench.topology.memberCount', { count: item.members.length })}
                </span>
              ) : null}
              {item.missingProvider ? (
                <span className="text-[10.5px] font-medium text-warning">
                  {t('workbench.topology.unknownProvider')}
                </span>
              ) : null}
            </div>
            {item.missingProvider ? null : (
              <div className="flex items-center gap-2 text-[10.5px] sm:ml-auto">
                <Link
                  to={`/models?provider=${encodeURIComponent(item.providerId)}&model=${encodeURIComponent(item.modelId)}`}
                  aria-label={t('workbench.topology.openModelAria', { target: label })}
                  className="text-muted-foreground underline-offset-2 transition-colors hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
                >
                  {t('workbench.topology.openModel')}
                </Link>
                <Link
                  to={`/logs?provider=${encodeURIComponent(item.providerId)}&model=${encodeURIComponent(item.modelId)}`}
                  aria-label={t('workbench.topology.openLogsAria', { target: label })}
                  className="text-muted-foreground underline-offset-2 transition-colors hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
                >
                  {t('workbench.topology.openLogs')}
                </Link>
              </div>
            )}
          </li>
        )
      })}
    </ul>
  )
}
