import type { ChartTheme } from '@/components/chartTheme'
import type { EChartOption } from '@/components/EChart'

/**
 * Shared daily-trend grammar for Dashboard and Usage.
 *
 * Contract (both pages must render the same dataset identically):
 *   cost     → accent bar on the left cost axis
 *   requests → neutral line on the right request axis
 *   input    → accent solid line with circle markers
 *   output   → neutral dashed line with triangle markers
 *   latency  → neutral dashed line
 *
 * Charts never smooth day-level points (`smooth: false`), never connect across
 * a date the gateway has no row for (`connectNulls: false`), and keep symbols
 * visible when only one day is observed so a sparse window still reads.
 */
export interface TrendDay {
  date: string
  requestCount: number
  inputTokens: number
  outputTokens: number
  avgLatencyMs?: number
  cost: number | null
}

export interface TrendSeries {
  dates: string[]
  /** `null` = the gateway has no row for that date, which is not the same as 0. */
  points: Array<TrendDay | null>
  observed: number
  gaps: number
}

function nextDate(date: string): string {
  const [year, month, day] = date.split('-').map(Number)
  const next = new Date(year, (month ?? 1) - 1, (day ?? 1) + 1)
  return `${next.getFullYear()}-${String(next.getMonth() + 1).padStart(2, '0')}-${String(
    next.getDate()
  ).padStart(2, '0')}`
}

/**
 * Expands observed days into a continuous date axis between the first and the
 * last observed day. Interior gaps stay `null` so the chart shows a break
 * instead of inventing zero traffic. Days before the first or after the last
 * observation are not padded — the window edge is not an observed gap.
 */
export function buildTrendSeries(daily: TrendDay[]): TrendSeries {
  if (daily.length === 0) return { dates: [], points: [], observed: 0, gaps: 0 }

  const sorted = [...daily].sort((left, right) => left.date.localeCompare(right.date))
  const byDate = new Map(sorted.map((entry) => [entry.date, entry]))
  const last = sorted[sorted.length - 1].date
  const dates: string[] = []
  const points: Array<TrendDay | null> = []

  let cursor = sorted[0].date
  for (let guard = 0; guard < 400; guard += 1) {
    dates.push(cursor)
    points.push(byDate.get(cursor) ?? null)
    if (cursor === last) break
    cursor = nextDate(cursor)
  }

  return {
    dates,
    points,
    observed: sorted.length,
    gaps: Math.max(0, dates.length - sorted.length)
  }
}

/** Axis labels stay short; tooltips keep the exact absolute value. */
export function compactAxisValue(value: number): string {
  const abs = Math.abs(value)
  if (abs >= 1_000_000) {
    return `${(value / 1_000_000).toFixed(abs >= 10_000_000 ? 0 : 1)}M`
  }
  if (abs >= 1_000) {
    return `${(value / 1_000).toFixed(abs >= 10_000 ? 0 : 1)}k`
  }
  return `${value}`
}

function categoryAxis(chart: ChartTheme, dates: string[]) {
  return {
    type: 'category' as const,
    data: dates.map((date) => date.slice(5)),
    axisLabel: { color: chart.axis },
    axisLine: { lineStyle: { color: chart.splitLine } }
  }
}

function valueAxis(chart: ChartTheme, name: string, options: { right?: boolean; compact?: boolean } = {}) {
  return {
    type: 'value' as const,
    name,
    position: options.right ? ('right' as const) : undefined,
    // Anchor the axis caption to the axis instead of centering it over the
    // first label: on a narrow card a centered `费用 (CNY)` used to run past
    // the canvas edge and render as `用 (CNY)`.
    nameTextStyle: { color: chart.axis, align: options.right ? ('right' as const) : ('left' as const) },
    axisLabel: {
      color: chart.axis,
      ...(options.compact ? { formatter: compactAxisValue } : {})
    },
    splitLine: { lineStyle: { color: chart.splitLine }, show: !options.right }
  }
}

function lineSeries(chart: ChartTheme, options: {
  name: string
  data: Array<number | null>
  color: string
  dashed?: boolean
  yAxisIndex?: number
  sparse: boolean
  symbol?: 'circle' | 'triangle'
}) {
  return {
    name: options.name,
    type: 'line' as const,
    ...(options.yAxisIndex ? { yAxisIndex: options.yAxisIndex } : {}),
    smooth: false,
    connectNulls: false,
    showSymbol: options.sparse,
    symbol: options.symbol ?? 'circle',
    symbolSize: 6,
    data: options.data,
    itemStyle: { color: options.color },
    lineStyle: {
      width: 2,
      color: options.color,
      ...(options.dashed ? { type: 'dashed' as const } : {})
    }
  }
}

export function buildCostTrendOption({
  chart,
  daily,
  costLabel,
  requestLabel,
  currencyLabel
}: {
  chart: ChartTheme
  daily: TrendDay[]
  costLabel: string
  requestLabel: string
  currencyLabel?: string | null
}): EChartOption {
  const trend = buildTrendSeries(daily)
  const sparse = trend.dates.length <= 1 || trend.gaps > 0

  return {
    ...chart.base,
    color: chart.palette,
    tooltip: { trigger: 'axis', ...chart.base.tooltip },
    legend: { data: [costLabel, requestLabel], ...chart.base.legend },
    grid: chart.base.grid,
    xAxis: categoryAxis(chart, trend.dates),
    yAxis: [
      valueAxis(chart, currencyLabel ? `${costLabel} (${currencyLabel})` : costLabel, { compact: true }),
      valueAxis(chart, requestLabel, { right: true, compact: true })
    ],
    series: [
      {
        name: costLabel,
        type: 'bar',
        data: trend.points.map((point) => point?.cost ?? null),
        itemStyle: { color: chart.series.cost, borderRadius: [3, 3, 0, 0] },
        barMaxWidth: 20
      },
      lineSeries(chart, {
        name: requestLabel,
        data: trend.points.map((point) => point?.requestCount ?? null),
        color: chart.series.requests,
        yAxisIndex: 1,
        sparse: sparse
      })
    ]
  }
}

export function buildTokenTrendOption({
  chart,
  daily,
  inputLabel,
  outputLabel,
  axisLabel
}: {
  chart: ChartTheme
  daily: TrendDay[]
  inputLabel: string
  outputLabel: string
  axisLabel: string
}): EChartOption {
  const trend = buildTrendSeries(daily)
  const sparse = trend.dates.length <= 1 || trend.gaps > 0

  return {
    ...chart.base,
    color: chart.palette,
    tooltip: { trigger: 'axis', ...chart.base.tooltip },
    legend: { data: [inputLabel, outputLabel], ...chart.base.legend },
    grid: chart.base.grid,
    xAxis: categoryAxis(chart, trend.dates),
    yAxis: valueAxis(chart, axisLabel, { compact: true }),
    series: [
      lineSeries(chart, {
        name: inputLabel,
        data: trend.points.map((point) => point?.inputTokens ?? null),
        color: chart.series.input,
        sparse: sparse
      }),
      lineSeries(chart, {
        name: outputLabel,
        data: trend.points.map((point) => point?.outputTokens ?? null),
        color: chart.series.output,
        dashed: true,
        symbol: 'triangle',
        sparse: sparse
      })
    ]
  }
}

export function buildTrafficTrendOption({
  chart,
  daily,
  requestLabel,
  latencyLabel
}: {
  chart: ChartTheme
  daily: TrendDay[]
  requestLabel: string
  latencyLabel: string
}): EChartOption {
  const trend = buildTrendSeries(daily)
  const sparse = trend.dates.length <= 1 || trend.gaps > 0

  return {
    ...chart.base,
    color: chart.palette,
    tooltip: { trigger: 'axis', ...chart.base.tooltip },
    legend: { data: [requestLabel, latencyLabel], ...chart.base.legend },
    grid: chart.base.grid,
    xAxis: categoryAxis(chart, trend.dates),
    yAxis: [
      valueAxis(chart, requestLabel, { compact: true }),
      valueAxis(chart, latencyLabel, { right: true })
    ],
    series: [
      // Requests are a neutral line in every mode. This view used to draw
      // them as accent bars, so the same metric changed shape *and* color
      // between Dashboard modes — the one thing the shared grammar forbids.
      lineSeries(chart, {
        name: requestLabel,
        data: trend.points.map((point) => point?.requestCount ?? null),
        color: chart.series.requests,
        sparse: sparse
      }),
      lineSeries(chart, {
        name: latencyLabel,
        data: trend.points.map((point) =>
          point?.avgLatencyMs != null ? Math.round(point.avgLatencyMs) : null
        ),
        color: chart.series.latency,
        dashed: true,
        yAxisIndex: 1,
        sparse: sparse
      })
    ]
  }
}
