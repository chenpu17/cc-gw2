import { useId } from 'react'
import { useTranslation } from 'react-i18next'
import { BarChart3 } from 'lucide-react'
import { EChart, echarts, type EChartOption } from '@/components/EChart'
import { PageLoadingState, PageState } from '@/components/PageState'
import { Card, CardContent } from '@/components/ui/card'

/**
 * Shared chart shell used by Dashboard and Usage.
 *
 * `variant="compact"` caps the plot height so a first screen can show the KPI
 * row plus the trend without a full-width, mostly-empty chart. `summary` is a
 * screen-reader description of the data (the chart is a canvas), exposed via
 * `aria-describedby` on the focusable plot region so keyboard users get the
 * same information as the tooltip.
 */
export function ChartCard({
  description,
  empty,
  emptyText,
  loading,
  option,
  title,
  actions,
  variant = 'standard',
  summary,
  sparse,
  sparseText,
  testId
}: {
  description: string
  empty?: boolean
  emptyText?: string
  loading?: boolean
  option: EChartOption
  title: string
  actions?: React.ReactNode
  variant?: 'standard' | 'compact'
  summary?: string
  sparse?: boolean
  sparseText?: string
  testId?: string
}) {
  const { t } = useTranslation()
  const summaryId = useId()
  const height =
    variant === 'compact'
      ? 'h-[200px] min-h-[180px] max-h-[240px]'
      : 'h-[30vh] min-h-[220px] max-h-[340px]'

  return (
    <Card data-testid={testId}>
      <CardContent className="space-y-4 pt-5">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0">
            <p className="text-sm font-semibold">{title}</p>
            <p className="mt-0.5 text-xs text-muted-foreground/70">{description}</p>
          </div>
          {actions}
        </div>
        {loading ? (
          <PageLoadingState compact className="min-h-[220px]" label={t('common.loadingShort')} />
        ) : empty ? (
          <PageState
            inline
            icon={<BarChart3 className="h-3.5 w-3.5" aria-hidden="true" />}
            title={emptyText ?? t('dashboard.charts.empty')}
          />
        ) : (
          <>
            {summary ? (
              <p id={summaryId} className="sr-only" data-testid="chart-summary">
                {summary}
              </p>
            ) : null}
            <div
              className="rounded-sm pt-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              role="img"
              aria-label={title}
              aria-describedby={summary ? summaryId : undefined}
              tabIndex={0}
            >
              <EChart
                echarts={echarts}
                option={option}
                className={height}
                notMerge
                lazyUpdate
              />
            </div>
            {sparse && sparseText ? (
              <p className="text-[11px] leading-relaxed text-muted-foreground" data-testid="chart-sparse-note">
                {sparseText}
              </p>
            ) : null}
          </>
        )}
      </CardContent>
    </Card>
  )
}
