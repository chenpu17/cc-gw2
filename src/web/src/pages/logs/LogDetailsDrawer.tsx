import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { Copy, Download } from 'lucide-react'
import type { ApiKeySummary } from '@/types/apiKeys'
import { AppDialogBody, AppDialogContent, AppDialogHeader } from '@/components/DialogShell'
import { PageLoadingState, PageState } from '@/components/PageState'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Disclosure } from '@/components/ui/disclosure'
import {
  Dialog,
  DialogDescription,
  DialogTitle
} from '@/components/ui/dialog'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { useLogDetailState } from './useLogDetailState'
import { ErrorDetailBlock } from './ErrorDetailBlock'
import { formatCost } from '@/utils/currency'
import { buildPayloadDisplay, formatDateTime, formatLatency, formatNumber, hasMissingUsage, parseErrorDetail } from './utils'
import type { PayloadDisplay } from './utils'

interface LogDetailsDrawerProps {
  open: boolean
  logId: number | null
  onClose: () => void
  providerLabelMap: Map<string, string>
  apiKeyMap: Map<number, ApiKeySummary>
}

export function LogDetailsDrawer({
  open,
  logId,
  onClose,
  providerLabelMap,
  apiKeyMap
}: LogDetailsDrawerProps) {
  const { t } = useTranslation()
  const {
    apiKeyMeta,
    errorSourceMeta,
    errorMessage,
    handleCopy,
    handleDownloadPayload,
    isError,
    isPending,
    providerLabel,
    refetch,
    record,
    statusMeta
  } = useLogDetailState({
    apiKeyMap,
    logId,
    open,
    providerLabelMap
  })

  const payloadSections = useMemo(() => {
    if (!record) {
      return []
    }

    const sections = [
      {
        key: 'client-request',
        title: t('logs.detail.payload.clientRequest'),
        value: record.payload?.client_request ?? null,
        emptyLabel: t('logs.detail.payload.emptyRequest'),
        copyToast: 'logs.detail.copy.requestSuccess'
      },
      ...(record.payload?.upstream_request
        ? [{
            key: 'upstream-request',
            title: t('logs.detail.payload.upstreamRequest'),
            value: record.payload.upstream_request,
            emptyLabel: t('logs.detail.payload.emptyRequest'),
            copyToast: 'logs.detail.copy.requestSuccess'
          }]
        : []),
      ...(record.payload?.upstream_response
        ? [{
            key: 'upstream-response',
            title: t('logs.detail.payload.upstreamResponse'),
            value: record.payload.upstream_response,
            emptyLabel: t('logs.detail.payload.emptyResponse'),
            copyToast: 'logs.detail.copy.responseSuccess'
          }]
        : []),
      {
        key: 'client-response',
        title: t('logs.detail.payload.clientResponse'),
        value: record.payload?.client_response ?? null,
        emptyLabel: t('logs.detail.payload.emptyResponse'),
        copyToast: 'logs.detail.copy.responseSuccess'
      }
    ]

    return sections.map((section) => ({
      ...section,
      display: buildPayloadDisplay(section.value, section.emptyLabel)
    }))
  }, [record, t])

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => { if (!nextOpen) onClose() }}>
      {/* Desktop: a right-side inspector keeps the log list visible. Narrow
          screens fall back to a full-width sheet (the list is behind it). */}
      <AppDialogContent
        side="right"
        data-testid="log-details-inspector"
        className="sm:w-[min(92vw,760px)]"
      >
        <AppDialogHeader className="pr-14">
          <DialogTitle>{t('logs.detail.title')}</DialogTitle>
          <DialogDescription data-visual-volatile={record ? 'true' : undefined}>
            {record ? t('logs.detail.id', { id: record.id }) : t('logs.detail.loadError')}
          </DialogDescription>
        </AppDialogHeader>

        <AppDialogBody className="min-h-0 flex-1 px-5 py-4">
          {isPending ? (
            <PageLoadingState compact className="min-h-[240px]" label={t('common.loading')} />
          ) : isError ? (
            <PageState
              compact
              className="min-h-[240px]"
              tone="danger"
              title={t('logs.detail.loadError')}
              description={errorMessage ?? t('common.unknownError')}
              action={(
                <Button variant="outline" onClick={() => void refetch()}>
                  {t('common.actions.refresh')}
                </Button>
              )}
            />
          ) : !record ? (
            <PageState
              compact
              className="min-h-[240px]"
              title={t('logs.detail.loadError')}
              description={t('common.noData')}
            />
          ) : (
            <div className="space-y-4 text-sm">
              {(() => {
                const parsed = parseErrorDetail(record)
                if (!record.error && !parsed) return null
                return (
                  <section
                    data-testid="log-error-summary"
                    className="space-y-2 rounded-lg border border-destructive/40 bg-destructive/10 p-4"
                  >
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-destructive">
                      {t('logs.detail.info.error')}
                    </h3>
                    {record.error ? (
                      <p className="whitespace-pre-wrap break-all text-sm font-medium text-destructive">
                        {record.error}
                      </p>
                    ) : null}
                    {parsed ? (
                      'raw' in parsed ? (
                        <pre className="m-0 max-h-[180px] overflow-auto whitespace-pre-wrap rounded-lg border border-destructive/30 bg-card/60 p-3 font-mono text-[11px] leading-[1.6] text-foreground">
                          {parsed.raw}
                        </pre>
                      ) : (
                        <ErrorDetailBlock detail={parsed} />
                      )
                    ) : null}
                  </section>
                )
              })()}
              <section className="space-y-4 rounded-lg border bg-card p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="space-y-2">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                      {t('logs.detail.infoSection')}
                    </h3>
                    <div className="flex flex-wrap items-center gap-2 rounded-lg border bg-secondary p-3 text-xs">
                      <span className="font-medium">
                        {t('logs.detail.summary.route', {
                          from: record.client_model ?? t('logs.detail.info.noRequestedModel'),
                          to: record.model
                        })}
                      </span>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge variant={statusMeta?.variant}>
                      {statusMeta?.label ?? '—'}
                    </Badge>
                    <Badge variant="outline">
                      {record.stream ? t('logs.stream.streaming') : t('logs.stream.single')}
                    </Badge>
                  </div>
                </div>

                {/* Status and stream live in the badges above; this row is
                    latency + why-it-failed, so it does not repeat them. */}
                <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
                  <DetailStatCard label={t('logs.detail.info.latency')} value={formatLatency(record.latency_ms, t('common.units.ms'))} />
                  <DetailStatCard label={t('logs.detail.info.ttft')} value={formatLatency(record.ttft_ms, t('common.units.ms'))} />
                  <DetailStatCard label={t('logs.detail.info.tpot')} value={formatLatency(record.tpot_ms, t('common.units.msPerToken'))} />
                  <DetailStatCard label={t('logs.detail.info.errorSource')} value={errorSourceMeta?.label ?? '—'} />
                </div>

                <dl className="grid gap-x-4 gap-y-3 md:grid-cols-2 xl:grid-cols-4">
                  <DetailItem
                    label={t('logs.detail.info.time')}
                    value={formatDateTime(record.timestamp)}
                    volatile
                  />
                  <DetailItem label={t('logs.detail.info.sessionId')} value={record.session_id ?? '—'} />
                  <DetailItem label={t('logs.detail.info.endpoint')} value={record.endpoint || '—'} />
                  <DetailItem label={t('logs.detail.info.provider')} value={providerLabel} />
                  <DetailItem label={t('logs.detail.info.client')} value={record.client_kind ?? '—'} />
                  <DetailItem label={t('logs.detail.info.userAgent')} value={record.user_agent ?? '—'} />
                  <DetailItem label={t('logs.detail.info.requestedModel')} value={record.client_model ?? t('logs.detail.info.noRequestedModel')} />
                  <DetailItem label={t('logs.detail.info.model')} value={record.model} />
                </dl>

                <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
                  <DetailStatCard label={t('logs.detail.info.inputTokens')} value={formatNumber(record.input_tokens)} />
                  <DetailStatCard label={t('logs.detail.info.cacheReadTokens')} value={formatNumber(record.cache_read_tokens)} />
                  <DetailStatCard label={t('logs.detail.info.cacheCreationTokens')} value={formatNumber(record.cache_creation_tokens)} />
                  {record.cache_write_30m_tokens != null ? (
                    <DetailStatCard
                      label={t('logs.detail.info.cacheWrite30mTokens')}
                      value={formatNumber(record.cache_write_30m_tokens)}
                    />
                  ) : null}
                  {record.cache_write_12h_tokens != null ? (
                    <DetailStatCard
                      label={t('logs.detail.info.cacheWrite12hTokens')}
                      value={formatNumber(record.cache_write_12h_tokens)}
                    />
                  ) : null}
                  <DetailStatCard label={t('logs.detail.info.outputTokens')} value={formatNumber(record.output_tokens)} />
                  {record.reasoning_tokens != null ? (
                    <DetailStatCard
                      label={t('logs.detail.info.reasoningTokens')}
                      value={formatNumber(record.reasoning_tokens)}
                    />
                  ) : null}
                </div>

                {/* Cost breakdown (billing, v0.16): total + four components in
                    the display currency. Unpriced → the four components would
                    all be dashes, so show the total alone and let the hint
                    below explain why. */}
                <div className="grid grid-cols-2 gap-3 xl:grid-cols-5" data-testid="log-cost-breakdown">
                  <DetailStatCard
                    label={t('logs.detail.cost.title')}
                    value={formatCost(record.cost, record.cost_currency)}
                  />
                  {record.cost != null ? (
                    <>
                      <DetailStatCard
                        label={t('logs.detail.cost.input')}
                        value={formatCost(record.cost_breakdown?.input ?? null, record.cost_currency)}
                      />
                      <DetailStatCard
                        label={t('logs.detail.cost.output')}
                        value={formatCost(record.cost_breakdown?.output ?? null, record.cost_currency)}
                      />
                      <DetailStatCard
                        label={t('logs.detail.cost.cacheRead')}
                        value={formatCost(record.cost_breakdown?.cacheRead ?? null, record.cost_currency)}
                      />
                      <DetailStatCard
                        label={t('logs.detail.cost.cacheCreation')}
                        value={formatCost(record.cost_breakdown?.cacheCreation ?? null, record.cost_currency)}
                      />
                      {record.cost_breakdown?.cacheWrite30m ? (
                        <DetailStatCard
                          label={t('logs.detail.cost.cacheWrite30m')}
                          value={formatCost(record.cost_breakdown.cacheWrite30m, record.cost_currency)}
                        />
                      ) : null}
                      {record.cost_breakdown?.cacheWrite12h ? (
                        <DetailStatCard
                          label={t('logs.detail.cost.cacheWrite12h')}
                          value={formatCost(record.cost_breakdown.cacheWrite12h, record.cost_currency)}
                        />
                      ) : null}
                    </>
                  ) : null}
                </div>
                {record.cost == null && !hasMissingUsage(record) ? (
                  <p className="text-xs text-muted-foreground/70">{t('logs.detail.cost.unpricedHint')}</p>
                ) : null}
                {hasMissingUsage(record) ? (
                  <p className="text-xs text-muted-foreground/70">{t('logs.detail.tokensNoUsageHint')}</p>
                ) : null}
              </section>

              {/* Payloads are the reason this inspector exists; give them the
                  full width and keep key metadata collapsed below. */}
              <section
                data-testid="log-payload-inspector"
                className="space-y-4 rounded-lg border bg-card p-4"
              >
                <div className="space-y-1">
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    {t('logs.detail.payload.title')}
                  </h3>
                  <p className="text-xs text-muted-foreground">
                    {record.payload?.upstream_request || record.payload?.upstream_response
                      ? t('logs.detail.payload.helperWithUpstream')
                      : t('logs.detail.payload.helperClientOnly')}
                  </p>
                </div>
                <Tabs defaultValue={payloadSections[0]?.key}>
                  <TabsList className="w-full justify-start overflow-x-auto">
                    {payloadSections.map((section) => (
                      <TabsTrigger key={section.key} value={section.key}>
                        {section.title}
                      </TabsTrigger>
                    ))}
                  </TabsList>
                  {payloadSections.map((section) => (
                    <TabsContent key={section.key} value={section.key}>
                      <PayloadPanel
                        title={section.title}
                        display={section.display}
                        onCopy={() => handleCopy(section.title, section.value, section.copyToast)}
                        onDownload={() => handleDownloadPayload(section.title, section.value)}
                        panelKey={section.key}
                        t={t}
                      />
                    </TabsContent>
                  ))}
                </Tabs>
              </section>

              <Disclosure
                className="rounded-lg border bg-card px-4 py-3"
                summary={
                  <span className="flex flex-wrap items-baseline gap-2">
                    <span className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                      {t('logs.detail.apiKey.title')}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {record.api_key_id == null && !record.api_key_name
                        ? t('logs.detail.apiKey.missing')
                        : apiKeyMeta?.isWildcard
                          ? t('apiKeys.wildcard')
                          : apiKeyMeta?.name ?? record.api_key_name ?? t('logs.detail.apiKey.missing')}
                    </span>
                  </span>
                }
              >
                <div className="space-y-3 pt-3">
                  <dl className="grid gap-x-4 gap-y-3 sm:grid-cols-2">
                    <DetailItem
                      label={t('logs.detail.apiKey.name')}
                      value={
                        record.api_key_id == null && !record.api_key_name
                          ? t('logs.detail.apiKey.missing')
                          : apiKeyMeta?.isWildcard
                            ? t('apiKeys.wildcard')
                            : apiKeyMeta?.name ?? record.api_key_name ?? t('logs.detail.apiKey.missing')
                      }
                    />
                    <DetailItem label={t('logs.detail.apiKey.identifier')} value={record.api_key_id ?? t('common.noData')} />
                    <DetailItem
                      label={t('logs.detail.apiKey.masked')}
                      value={
                        apiKeyMeta?.isWildcard
                          ? t('apiKeys.wildcard')
                          : apiKeyMeta?.maskedKey ?? record.api_key_name ?? t('logs.detail.apiKey.maskedUnavailable')
                      }
                    />
                    <DetailItem
                      label={t('logs.detail.apiKey.lastUsed')}
                      value={apiKeyMeta?.lastUsedAt ? new Date(apiKeyMeta.lastUsedAt).toLocaleString() : t('common.noData')}
                      volatile
                    />
                  </dl>
                  <div className="rounded-lg border bg-secondary p-3 text-xs">
                    <p className="font-medium">{t('logs.detail.apiKey.rawMasked')}</p>
                    <p className="mt-1 break-all font-mono">
                      {record.api_key_value_available
                        ? record.api_key_value_masked ?? t('logs.detail.apiKey.rawUnavailable')
                        : t('logs.detail.apiKey.rawUnavailable')}
                    </p>
                    <p className="mt-2 text-[11px] text-muted-foreground">
                      {t('logs.detail.apiKey.rawMaskedHint')}
                    </p>
                  </div>
                </div>
              </Disclosure>
            </div>
          )}
        </AppDialogBody>
      </AppDialogContent>
    </Dialog>
  )
}

function DetailStatCard({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0 rounded-lg border bg-secondary px-3 py-3">
      <p className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">{label}</p>
      <p className="mt-2 break-all text-sm font-semibold leading-6">{value}</p>
    </div>
  )
}

function DetailItem({
  label,
  value,
  volatile
}: {
  label: string
  value: string | number | null
  /** Values that change every run (clock, auto-increment id) stay out of baselines. */
  volatile?: boolean
}) {
  return (
    <div className="min-w-0 space-y-1">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd
        className="min-w-0 break-all whitespace-pre-wrap text-sm font-medium leading-6 text-foreground"
        data-visual-volatile={volatile ? 'true' : undefined}
      >
        {value ?? '—'}
      </dd>
    </div>
  )
}

function PayloadPanel({
  display,
  onCopy,
  onDownload,
  panelKey,
  title,
  t
}: {
  display: PayloadDisplay
  onCopy: () => void
  onDownload: () => void
  panelKey: string
  title: string
  t: (key: string, options?: Record<string, unknown>) => string
}) {
  return (
    <div className="space-y-3 rounded-lg border bg-secondary/40 p-4" data-testid={`log-payload-${panelKey}`}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h4 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          {title}
        </h4>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={onCopy}>
            <Copy className="mr-2 h-3.5 w-3.5" />
            {t('common.actions.copy')}
          </Button>
          <Button variant="outline" size="sm" onClick={onDownload}>
            <Download className="mr-2 h-3.5 w-3.5" />
            {t('common.actions.download')}
          </Button>
        </div>
      </div>
      {display.isTruncated ? (
        <p className="rounded-lg border border-warning/30 bg-warning-bg px-3 py-2 text-xs text-warning">
          {t('logs.detail.payload.truncated', {
            shown: display.displayedLength.toLocaleString(),
            total: display.originalLength.toLocaleString()
          })}
        </p>
      ) : null}
      <pre className="max-h-[50vh] overflow-auto whitespace-pre rounded-lg border bg-secondary p-3 text-xs">
        {display.text}
      </pre>
    </div>
  )
}
