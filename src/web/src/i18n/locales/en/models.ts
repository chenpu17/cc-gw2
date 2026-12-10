export default {
  title: 'Models',
  description: 'Browse configured models, provider ownership, routing references and 7-day observations.',
  tabs: {
    models: 'Models',
    providers: 'Providers'
  },
  toolbar: {
    rowCount_one: '{{count}} model',
    rowCount_other: '{{count}} models',
    statsLoading: 'Loading 7-day stats…',
    statsStale: 'Refreshing stats…',
    statsError: 'Failed to load 7-day stats; the catalog still renders from config.',
    retry: 'Retry'
  },
  filters: {
    searchPlaceholder: 'Search model ID, label, or provider',
    toggle: 'Filters',
    provider: 'Provider',
    providerAll: 'All providers',
    protocol: 'Protocol',
    protocolAll: 'All protocols',
    protocolAnthropic: 'Anthropic',
    protocolOpenai: 'OpenAI',
    protocolGemini: 'Gemini',
    status: 'Observation status',
    statusAll: 'All',
    statusTraffic: 'Has traffic',
    statusFailed: 'Has failures',
    reset: 'Clear filters',
    empty: 'No models match the current filters.',
    resultCount_one: '{{count}} result',
    resultCount_other: '{{count}} results'
  },
  protocols: {
    anthropic: 'Anthropic',
    openai: 'OpenAI',
    openaiResponses: 'Responses',
    gemini: 'Gemini'
  },
  table: {
    model: 'Model',
    provider: 'Provider',
    protocol: 'Protocol',
    status: 'Observation status',
    requests: 'Requests (7d)',
    ttft: 'Avg TTFT',
    tpot: 'Avg TPOT',
    cost: 'Cost',
    defaultTag: 'Default',
    aggregateTag: 'Aggregate',
    members_one: '{{count}} member',
    members_other: '{{count}} members',
    sortByRequests: 'Sort by 7-day requests',
    sortReset: 'Restore default order',
    aggregateHint: 'Aggregate traffic is recorded on member backends',
    costUnpriced: 'Unpriced',
    noStats: 'Not sampled'
  },
  status: {
    ok: 'OK',
    rateLimited: 'Rate limited',
    failed: 'Failed',
    pending: 'Pending',
    unsampled: 'Not sampled',
    noTraffic: 'No traffic'
  },
  empty: {
    noProviders: 'No providers configured yet.',
    noProvidersHint: 'Add your first upstream provider on the Providers page.',
    noModels: 'Providers are configured but have no models yet.',
    noModelsHint: 'Add models on the Providers page, or reference model IDs directly in routing rules.'
  },
  deepLink: {
    missing: 'The model in this address no longer exists.',
    missingHint: 'It may have been deleted or renamed. You can keep browsing the catalog.',
    dismiss: 'Show catalog'
  },
  detail: {
    empty: 'Select a model to inspect its connection, routing references and observations.',
    close: 'Close details',
    copyId: 'Copy model ID',
    connection: {
      title: 'Connection',
      provider: 'Provider',
      type: 'Type',
      protocols: 'Protocols',
      baseUrl: 'Base URL',
      authMode: 'Auth mode',
      keys: 'Keys',
      keyCount_one: '{{count}} named key',
      keyCount_other: '{{count}} named keys',
      legacyKey: 'Uses the legacy single key',
      noKey: 'No key configured',
      members: 'Member chain',
      memberPriority: 'Priority {{index}}',
      aggregateNoUpstream: 'Aggregate providers have no upstream URL or key of their own.'
    },
    configuration: {
      title: 'Capabilities & configuration',
      nonStreamViaStream: 'Send non-stream requests upstream as streams',
      streamUsage: 'Request usage stats on streams',
      rpmLimit: 'RPM limit',
      unlimited: 'Unlimited',
      failover: 'Failover policy',
      failoverDefault: 'Gateway default policy',
      failoverSummary: '{{failures}} consecutive failures · {{cooldown}}s cooldown',
      failoverWindow: '{{seconds}}s failure window · trigger codes {{codes}}',
      failoverAggregateOnly: 'Configured on aggregate models only',
      extraHeaders: 'Extra headers',
      headersCount_one: '{{count}} (values hidden)',
      headersCount_other: '{{count}} (values hidden)',
      noHeaders: 'None',
      balance: 'Balance query',
      balanceAdapter: 'Connected: {{adapter}}',
      balanceNone: 'Balance query not connected',
      enabled: 'Enabled',
      disabled: 'Disabled',
      unset: 'Not set',
      unverified: 'Unverified',
      aggregateUnsupported: 'Aggregate models do not connect upstream directly'
    },
    references: {
      title: 'Routing references',
      endpoint: 'Endpoint',
      source: 'Source',
      scope: 'Scope',
      target: 'Target',
      count_one: '{{count}} reference',
      count_other: '{{count}} references',
      defaultSlot: '{{slot}} fallback',
      goRouting: 'View in routing',
      empty: 'Not referenced by routing rules; requests can still match the model ID directly or fall through endpoint defaults.',
      emptyAggregate: 'Not referenced by routing rules.',
      aggregateMembership: 'Member of aggregate model {{model}} (priority {{index}})',
      systemEndpoints: {
        anthropic: 'Anthropic endpoint',
        openai: 'OpenAI endpoint',
        gemini: 'Gemini endpoint'
      },
      slots: {
        completion: 'completion',
        reasoning: 'reasoning',
        background: 'background'
      }
    },
    performance: {
      title: '7-day performance',
      requests: 'Requests',
      ok: 'OK (2xx)',
      rateLimited: 'Rate limited (429)',
      failed: 'Failed',
      pending: 'Pending',
      latency: 'Avg latency',
      ttft: 'Avg TTFT',
      tpot: 'Avg TPOT',
      inputTokens: 'Input tokens',
      outputTokens: 'Output tokens',
      cost: 'Cost',
      unpriced_one: '{{count}} request unpriced; cost covers priced requests only',
      unpriced_other: '{{count}} requests unpriced; cost covers priced requests only',
      aggregate: 'Aggregate traffic is recorded on member backends; the virtual model itself has no observations.',
      noStats: 'No observations in the last 7 days.'
    },
    requests: {
      title: 'Requests & actions',
      viewLogs: 'View matching requests',
      manageProvider: 'Manage in Providers',
      aggregateHint: 'Traffic is recorded on member backends, so logs carry the member provider and model.'
    }
  }
}
