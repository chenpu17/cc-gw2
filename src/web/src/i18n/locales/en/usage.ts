export default {
  title: 'Usage',
  description:
    'Cost, requests, tokens, cache, and success rate over 1/7/30-day windows, broken down by model, provider, client, and endpoint.',
  windowLabel: 'Time window',
  window: {
    '1d': 'Today',
    '7d': 'Last 7 days',
    '30d': 'Last 30 days'
  },
  error: {
    title: 'Unable to load usage stats'
  },
  kpi: {
    cost: 'Cost',
    costHint: 'Estimated from configured prices',
    costUnpriced_one: '{{count}} request unpriced',
    costUnpriced_other: '{{count}} requests unpriced',
    requests: 'Requests',
    requestsHint: '{{ok}} ok · {{limited}} limited · {{failed}} failed',
    successRate: 'Success rate',
    successRateHint: 'Completed requests only',
    inputTokens: 'Input tokens',
    outputTokensHint: '{{output}} output',
    cacheRatio: 'Cache read ratio',
    cacheRatioHint: 'Read {{tokens}} · written {{written}}',
    unpriced: 'Unpriced requests',
    unpricedHint: 'No matching price; cost shows —'
  },
  trend: {
    title: 'Daily trend',
    costDescription:
      'Priced cost (accent bars) and requests (neutral line, right axis); unpriced or missing days stay blank and are never smoothed.',
    tokensDescription:
      'Input (solid line, circle markers) and output (dashed line, triangle markers) tokens; input already includes cache reads and writes.',
    empty: 'No requests in this window yet',
    emptyCost: 'Requests exist in this window but none are priced; unpriced requests stay separate instead of showing 0.',
    sparseOneDay:
      'Only one day with data: the bar and data point stay visible until a second day arrives.',
    summary:
      'Data days: {{days}} ({{gaps}} missing, left blank), requests: {{requests}}, cost: {{cost}}.',
    summaryNoGaps: 'Data days: {{days}}, requests: {{requests}}, cost: {{cost}}.',
    summaryTokens:
      'Data days: {{days}} ({{gaps}} missing, left blank), input: {{input}} tokens, output: {{output}} tokens.',
    summaryTokensNoGaps: 'Data days: {{days}}, input: {{input}} tokens, output: {{output}} tokens.',
    modeLabel: 'Trend mode',
    modeCost: 'Cost',
    modeTokens: 'Tokens',
    seriesCost: 'Cost',
    seriesRequests: 'Requests',
    seriesInput: 'Input',
    seriesOutput: 'Output',
    axisCost: 'Cost',
    axisTokens: 'Tokens'
  },
  insight: {
    title: 'Cost sources',
    description: 'Priced cost by model; shares use the full window as the denominator.',
    empty: 'No priced cost in this window',
    emptyHint: 'Cost sources appear here once requests match a configured price.',
    unpricedOnly_one: '{{count}} request is unpriced, so nothing can be ranked yet.',
    unpricedOnly_other: '{{count}} requests are unpriced, so nothing can be ranked yet.',
    other_one: 'Other {{count}} model',
    other_other: 'Other {{count}} models',
    otherTruncated: 'Other models (list truncated)',
    unpriced_one: '{{count}} request unpriced, excluded from shares.',
    unpriced_other: '{{count}} requests unpriced, excluded from shares.',
    error: 'Unable to load cost sources'
  },
  models: {
    title: 'By model',
    description:
      'Sorted by cost; percentages use full-window requests and cost. Aggregated over every model before the top 50 are shown.',
    total: 'Showing {{shown}} of {{total}} models',
    empty: 'No model usage in this window',
    error: 'Unable to load model usage',
    unpriced_one: '{{count}} request unpriced',
    unpriced_other: '{{count}} requests unpriced',
    viewRequests: 'View requests',
    modelDetail: 'Model details',
    columns: {
      model: 'Model',
      requests: 'Requests',
      tokens: 'Input / output',
      cacheRead: 'Cache read',
      cost: 'Cost'
    }
  },
  dimensions: {
    title: 'By dimension',
    description: 'Usage split inside the same window, to locate where the cost comes from.',
    label: 'Dimension',
    providers: 'Providers',
    clients: 'Clients',
    endpoints: 'Endpoints',
    provider: 'Provider',
    client: 'Client',
    endpoint: 'Endpoint',
    total: 'Showing {{shown}} of {{total}}',
    empty: 'No data in this window',
    error: 'Unable to load dimension usage',
    viewRequests: 'View requests',
    columns: {
      requests: 'Requests',
      tokens: 'Input / output',
      cacheRead: 'Cache read',
      cost: 'Cost'
    }
  },
  footnote:
    'Method: windows align to local calendar days; input tokens already include cache reads and writes, so nothing is billed twice; only priced requests contribute to cost, unpriced requests stay separate instead of showing 0.'
}
