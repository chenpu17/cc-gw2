import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowDown } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent } from '@/components/ui/card'
import { Skeleton } from '@/components/Skeleton'
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import { formatCost } from '@/utils/currency'
import { formatLatencyValue } from '@/pages/dashboard/types'
import { cn } from '@/lib/utils'
import type { ProviderEndpointProtocol } from '@/types/providers'
import { ModelStatusBadges } from './ModelStatusBadges'
import type { ModelCatalogRow } from './types'

const PROTOCOL_LABEL_KEYS: Record<ProviderEndpointProtocol, string> = {
  anthropic: 'models.protocols.anthropic',
  openai: 'models.protocols.openai',
  'openai-responses': 'models.protocols.openaiResponses',
  gemini: 'models.protocols.gemini'
}

interface ModelsTableProps {
  rows: ModelCatalogRow[]
  loading: boolean
  emptyState: ReactNode
  selectedKey: string | null
  costCurrency?: string
  sortByRequests: boolean
  onSelect: (key: string) => void
  onToggleSort: () => void
  registerRow: (key: string, node: HTMLTableRowElement | null) => void
}

export function ModelsTable({
  rows,
  loading,
  emptyState,
  selectedKey,
  costCurrency,
  sortByRequests,
  onSelect,
  onToggleSort,
  registerRow
}: ModelsTableProps) {
  const { t } = useTranslation()
  const msSuffix = t('common.units.ms')

  return (
    <Card variant="solid" className="overflow-hidden">
      <CardContent className="p-0">
        {loading ? (
          <div className="space-y-2 p-4" aria-label={t('common.loading')} role="status">
            {Array.from({ length: 6 }).map((_, index) => (
              <Skeleton key={index} className="h-9 w-full rounded-md" />
            ))}
          </div>
        ) : rows.length === 0 ? (
          <div className="p-4">{emptyState}</div>
        ) : (
          // Below `md` the table keeps a readable minimum and scrolls
          // horizontally with the model column pinned. From `md` up the
          // intrinsic (nowrap) column widths already hold their minimum, so
          // forcing 880px would add a pointless horizontal scroll — on the
          // 1440px workbench it pushed the cost column out of the card.
          <Table data-testid="models-table" className="min-w-[880px] md:min-w-0">
            <TableHeader>
              <TableRow className="hover:bg-transparent">
                <TableHead className="sticky left-0 z-20 h-9 whitespace-nowrap bg-card">
                  {t('models.table.model')}
                </TableHead>
                <TableHead className="h-9 whitespace-nowrap">{t('models.table.provider')}</TableHead>
                <TableHead className="h-9 whitespace-nowrap">{t('models.table.protocol')}</TableHead>
                <TableHead className="h-9 whitespace-nowrap">{t('models.table.status')}</TableHead>
                <TableHead className="h-9 whitespace-nowrap text-right">
                  <button
                    type="button"
                    onClick={onToggleSort}
                    aria-pressed={sortByRequests}
                    title={
                      sortByRequests
                        ? t('models.table.sortReset')
                        : t('models.table.sortByRequests')
                    }
                    className="inline-flex items-center gap-1 rounded-sm text-xs font-medium text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {t('models.table.requests')}
                    {sortByRequests ? <ArrowDown className="h-3 w-3" aria-hidden="true" /> : null}
                  </button>
                </TableHead>
                <TableHead className="h-9 whitespace-nowrap text-right">{t('models.table.ttft')}</TableHead>
                <TableHead className="h-9 whitespace-nowrap text-right">{t('models.table.tpot')}</TableHead>
                <TableHead className="h-9 whitespace-nowrap text-right">{t('models.table.cost')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row) => {
                const selected = row.key === selectedKey
                const stats = row.stats
                return (
                  <TableRow
                    key={row.key}
                    ref={(node) => registerRow(row.key, node)}
                    data-testid={`model-row-${row.key}`}
                    data-state={selected ? 'selected' : undefined}
                    aria-current={selected ? 'true' : undefined}
                    tabIndex={0}
                    onClick={() => onSelect(row.key)}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' || event.key === ' ') {
                        event.preventDefault()
                        onSelect(row.key)
                      }
                    }}
                    className={cn(
                      'h-[46px] cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',
                      selected && 'bg-muted'
                    )}
                  >
                    <TableCell className="sticky left-0 z-10 bg-card py-2 group-hover:bg-muted/50 group-data-[state=selected]:bg-muted">
                      {/* Cap the identity column so a 40+ character model id
                          cannot push TTFT/TPOT/cost out of the 1280 workbench;
                          the full id stays available via title and the detail
                          panel's copy action. */}
                      <div className="flex min-w-0 max-w-[220px] flex-col gap-0.5">
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span
                            className="truncate font-mono text-[13px] font-medium text-foreground"
                            title={row.modelId}
                          >
                            {row.modelId}
                          </span>
                          {row.isDefault ? (
                            <Badge variant="secondary" className="shrink-0 text-[10px]">
                              {t('models.table.defaultTag')}
                            </Badge>
                          ) : null}
                          {row.aggregate ? (
                            <Badge variant="outline" className="shrink-0 text-[10px]">
                              {t('models.table.aggregateTag')}
                            </Badge>
                          ) : null}
                          {row.aggregate && row.memberCount > 0 ? (
                            <span className="shrink-0 text-[10px] text-muted-foreground">
                              {t('models.table.members', { count: row.memberCount })}
                            </span>
                          ) : null}
                        </div>
                        {row.modelLabel ? (
                          <span className="truncate text-[11px] text-muted-foreground">
                            {row.modelLabel}
                          </span>
                        ) : null}
                      </div>
                    </TableCell>

                    <TableCell className="py-2">
                      <div className="flex min-w-0 flex-col gap-0.5">
                        <span className="truncate text-[13px] text-foreground">{row.providerLabel}</span>
                        {row.providerLabel !== row.providerId ? (
                          <span className="truncate font-mono text-[11px] text-muted-foreground">
                            {row.providerId}
                          </span>
                        ) : null}
                      </div>
                    </TableCell>

                    <TableCell className="py-2">
                      {row.protocols.length === 0 ? (
                        <span className="text-[11px] text-muted-foreground">—</span>
                      ) : (
                        <span className="flex flex-wrap items-center gap-1">
                          {row.protocols.map((protocol) => (
                            <Badge
                              key={protocol}
                              variant="outline"
                              className="text-[10px] font-normal"
                            >
                              {t(PROTOCOL_LABEL_KEYS[protocol])}
                            </Badge>
                          ))}
                        </span>
                      )}
                    </TableCell>

                    <TableCell className="py-2">
                      <ModelStatusBadges stats={stats} aggregate={row.aggregate} />
                    </TableCell>

                    <TableCell className="py-2 text-right font-medium tabular-nums">
                      {row.aggregate ? (
                        <span
                          className="text-muted-foreground"
                          title={t('models.table.aggregateHint')}
                        >
                          —
                        </span>
                      ) : stats ? (
                        stats.requests.toLocaleString()
                      ) : (
                        <span className="text-muted-foreground">—</span>
                      )}
                    </TableCell>

                    <TableCell className="py-2 text-right tabular-nums">
                      {row.aggregate ? (
                        <span className="text-muted-foreground">—</span>
                      ) : (
                        formatLatencyValue(stats?.avgTtftMs, msSuffix, { maximumFractionDigits: 0 })
                      )}
                    </TableCell>

                    <TableCell className="py-2 text-right tabular-nums">
                      {row.aggregate ? (
                        <span className="text-muted-foreground">—</span>
                      ) : (
                        formatLatencyValue(stats?.avgTpotMs, `${msSuffix}/${t('common.units.token')}`, {
                          maximumFractionDigits: 2
                        })
                      )}
                    </TableCell>

                    <TableCell className="py-2 text-right tabular-nums">
                      {row.aggregate ? (
                        <span
                          className="text-muted-foreground"
                          title={t('models.table.aggregateHint')}
                        >
                          —
                        </span>
                      ) : stats ? (
                        stats.unpricedRequests > 0 ? (
                          <span
                            className="inline-flex items-baseline gap-0.5"
                            title={t('models.table.costUnpriced')}
                          >
                            {formatCost(stats.cost, costCurrency)}
                            <span aria-hidden="true">*</span>
                          </span>
                        ) : (
                          formatCost(stats.cost, costCurrency)
                        )
                      ) : (
                        <span className="text-muted-foreground">—</span>
                      )}
                    </TableCell>
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        )}
        {!loading && rows.some((row) => row.aggregate) ? (
          <p className="border-t border-border px-4 py-2 text-[11px] text-muted-foreground">
            {t('models.table.aggregateHint')}
          </p>
        ) : null}
      </CardContent>
    </Card>
  )
}
