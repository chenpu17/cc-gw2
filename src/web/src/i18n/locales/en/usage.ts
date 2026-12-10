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
    costDescription: 'Priced cost per day (bars) and requests (line); unpriced days stay empty.',
    tokensDescription:
      'Input/output tokens per day; input already includes cache reads and writes, never double-counted.',
    empty: 'No requests in this window yet',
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
  models: {
    title: 'By model',
    description:
      'Sorted by cost; percentages use full-window requests and cost. Aggregated over every model before the top 50 are shown.',
    total: 'Showing {{shown}} of {{total}} models',
    empty: 'No model usage in this window',
    error: 'Unable to load model usage',
    unpriced_one: '{{count}} request unpriced',
    unpriced_other: '{{count}} requests unpriced',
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
