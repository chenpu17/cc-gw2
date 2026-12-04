export default {
  title: 'Request Logs',
  description: 'Search and filter recent traffic by provider, model, session, status, and date.',
  views: {
    requests: 'Requests',
    sessions: 'Sessions'
  },
  sessions: {
    title: 'Sessions',
    description: 'Token, cache, cost, and failures rolled up per session; open one to replay its requests.',
    range: {
      '1d': '24 hours',
      '7d': '7 days',
      '30d': '30 days'
    },
    searchPlaceholder: 'Search session ID',
    refresh: 'Refresh',
    refreshing: 'Refreshing',
    summary: {
      sessions: 'Sessions',
      requests: 'Page requests',
      failures: 'Page failures',
      cost: 'Page cost'
    },
    table: {
      session: 'Session',
      lastSeen: 'Last seen',
      clients: 'Clients',
      models: 'Models',
      requests: 'Requests',
      tokens: 'Input / output',
      cacheRead: 'Cache read',
      cost: 'Cost',
      viewRequests: 'View requests'
    },
    unpriced: 'Unpriced requests: {{count}}',
    unknownUsage: '—',
    empty: {
      title: 'No requests with a session ID yet',
      description: 'Clients such as Claude Code send a session ID with each request; one-off calls are not grouped.'
    },
    error: {
      title: 'Unable to load sessions',
      retry: 'Retry'
    },
    pagination: {
      perPage: 'Per page',
      previous: 'Previous',
      next: 'Next',
      pageLabel: 'Page {{page}} / {{total}}'
    }
  },
  filtersTitle: 'Filters',
  filtersDescription: 'Combine conditions to zero in on the requests you care about.',
  summary: {
    total: 'Total records: {{value}}'
  },
  filters: {
    search: 'Search',
    searchPlaceholder: 'Search provider / model / error',
    clearSearch: 'Clear search',
    more: 'More filters',
    less: 'Fewer filters',
    timePreset: 'Time range',
    provider: 'Provider',
    providerAll: 'All providers',
    endpoint: 'Endpoint',
    endpointAll: 'All endpoints',
    endpointAnthropic: 'anthropic',
    endpointOpenAI: 'openai',
    apiKey: 'API Key',
    apiKeyHint: 'Select one or more keys; leave empty to include all.',
    modelId: 'Model ID',
    modelPlaceholder: 'e.g. deepseek-chat',
    clientKind: 'Client',
    clientKindAll: 'All clients',
    session: 'Session ID',
    sessionPlaceholder: 'Paste a full session ID for an exact match',
    status: 'Status',
    statusAll: 'All',
    statusSuccess: 'Success',
    statusError: 'Error',
    startDate: 'Start date',
    endDate: 'End date',
    apiKeyAll: 'All keys',
    apiKeySelected: '{{count}} selected'
  },
  actions: {
    columns: 'Columns',
    manualRefresh: 'Manual refresh',
    autoRefresh: 'Auto refresh',
    refreshing: 'Refreshing...',
    export: 'Export ZIP',
    exporting: 'Exporting...',
    detail: 'Detail'
  },
  quickViews: {
    all: 'All traffic',
    errors: 'Errors only',
    today: 'Today',
    anthropic: 'Anthropic',
    openai: 'OpenAI'
  },
  timePresets: {
    all: 'All time',
    today: 'Today',
    last24h: 'Last 24 hours',
    last7d: 'Last 7 days',
    custom: 'Custom'
  },
  table: {
    loading: 'Loading logs...',
    empty: 'No records match the current filters.',
    density: {
      comfortable: 'Comfortable',
      compact: 'Compact'
    },
    requestedModelFallback: 'Not specified',
    apiKeyUnknown: 'Unknown key',
    tokensNoUsage: 'no usage from upstream',
    costUnpricedHint: 'Unpriced: no price matched this model',
    visibleColumns_one: '{{count}} column shown',
    visibleColumns_other: '{{count}} columns shown',
    autoHiddenColumns_one: '{{count}} column hidden',
    autoHiddenColumns_other: '{{count}} columns hidden',
    autoHiddenHint: 'Hidden to fit this window: {{columns}}',
    autoHiddenNote: 'Secondary columns hide automatically on narrow windows.',
    narrowHiddenPill: 'Auto-hidden',
    tokensHeaderHint: 'Line 1: in · out; line 2: cache read · cache write (hover a row for full labels)',
    durationHeaderHint: 'Total latency; line 2 shows TTFT and TPOT (ms / ms per token)',
    columns: {
      time: 'Time',
      endpoint: 'Endpoint',
      provider: 'Provider',
      client: 'Client',
      requestedModel: 'Requested model',
      routedModel: 'Routed model',
      apiKey: 'API Key',
      tokens: 'Tokens',
      cost: 'Cost',
      duration: 'Latency',
      tokenIn: 'In',
      tokenOut: 'Out',
      tokenInShort: 'In',
      tokenOutShort: 'Out',
      tokenCache: 'Cache',
      tokenCacheRead: 'Cache read',
      tokenCacheWrite: 'Cache write',
      tokenCacheReadShort: 'R',
      tokenCacheWriteShort: 'W',
      latencyTtft: 'TTFT',
      latencyTpot: 'TPOT',
      status: 'Status',
      error: 'Error',
      actions: 'Actions'
    },
    pagination: {
      perPage: 'per page',
      unit: 'items',
      previous: 'Previous',
      next: 'Next',
      pageLabel: 'Page {{page}} / {{total}}'
    }
  },
  empty: {
    title: 'Logs have not accumulated yet',
    subtitle: 'Send a real request and this page will start showing routes, latency, and statuses.',
    filteredTitle: 'No logs match the current filters',
    filteredSubtitle: 'Reset the filters or widen the time range, endpoint, or status selection.',
    actions: {
      reset: 'Reset filters',
      apiKeys: 'Open API Keys'
    }
  },
  endpointAnthropic: 'anthropic',
  endpointOpenAI: 'openai',
  stream: {
    streaming: 'Streaming',
    single: 'Non-streaming'
  },
  toast: {
    listError: {
      title: 'Failed to fetch logs',
      desc: 'Error: {{message}}'
    },
    providerError: {
      title: 'Failed to fetch providers',
      desc: 'Error: {{message}}'
    },
    exportSuccess: {
      title: 'Export ready',
      desc: 'The ZIP archive is downloading now and contains `logs.json`.'
    },
    exportError: {
      title: 'Export failed',
      desc: 'Error: {{message}}'
    }
  },
  detail: {
    title: 'Log Detail',
    id: 'ID #{{id}}',
    infoSection: 'Overview',
    info: {
      time: 'Time',
      sessionId: 'Session ID',
      endpoint: 'Endpoint',
      provider: 'Provider',
      client: 'Client',
      userAgent: 'User-Agent',
      requestedModel: 'Requested model',
      noRequestedModel: 'Not specified',
      model: 'Routed model',
      latency: 'Latency',
      status: 'Status',
      inputTokens: 'Input Tokens',
      cacheReadTokens: 'Cache Read',
      cacheCreationTokens: 'Cache Creation',
      cacheWrite30mTokens: 'Cache Write (30m)',
      cacheWrite12hTokens: 'Cache Write (12h)',
      reasoningTokens: 'Reasoning Tokens',
      outputTokens: 'Output Tokens',
      ttft: 'TTFT (first token latency)',
      tpot: 'TPOT (avg ms/token)',
      error: 'Error',
      errorSource: 'Error source',
      cost: 'Cost'
    },
    errorSource: {
      none: 'None',
      client: 'Client disconnected',
      gateway: 'Gateway error',
      upstream: 'Backend provider error',
      unknown: 'Unknown'
    },
    errorDetail: {
      title: 'Error details',
      attemptsCount_one: '{{count}} failover attempt',
      attemptsCount_other: '{{count}} failover attempts',
      upstreamBody: 'Upstream response body (truncated)',
      attemptBackend: 'Backend',
      attemptOutcome: 'Outcome',
      attemptStatus: 'Status',
      attemptLatency: 'Latency',
      stages: {
        transport: 'Transport failure',
        upstream: 'Upstream error',
        gateway: 'Gateway error'
      }
    },
    summary: {
      route: '{{from}} → {{to}}'
    },
    payload: {
      title: 'Payloads',
      helperWithUpstream: 'Client and upstream payloads are shown separately.',
      helperClientOnly: 'No upstream rewrite was recorded, so only client-side payloads are shown.',
      clientRequest: 'Client request',
      upstreamRequest: 'Upstream request',
      upstreamResponse: 'Upstream response',
      clientResponse: 'Client response',
      emptyRequest: 'No request content',
      emptyResponse: 'No response content',
      truncated: 'Showing the first {{shown}} of {{total}} characters. Copy still includes the full payload.'
    },
    apiKey: {
      title: 'API key',
      name: 'Key name',
      identifier: 'Key ID',
      masked: 'Masked form',
      maskedUnavailable: 'No mask available',
      raw: 'Raw key',
      rawUnavailable: 'Raw key not stored',
      rawMasked: 'Raw key (masked)',
      rawMaskedHint: 'For security, only the prefix and suffix are shown. Regenerate the key upstream if you need the full value.',
      missing: 'Not recorded',
      lastUsed: 'Last used'
    },
    copy: {
      requestSuccess: 'Request body copied to clipboard.',
      responseSuccess: 'Response body copied to clipboard.',
      keySuccess: 'API key copied to clipboard.',
      empty: 'Cannot copy empty {{label}}.',
      failure: 'Copy failed',
      failureFallback: 'Unable to copy content. Please try again later.'
    },
    trace: {
      title: 'Request trace',
      arrived: 'Client request arrived',
      ttft: 'Upstream first token (TTFT)',
      complete: 'Request complete',
      pending: 'Request in progress…',
      streamOn: 'stream',
      streamOff: 'single',
      tpot: 'TPOT',
      degraded: 'No per-step timing recorded; derived from total latency and TTFT.'
    },
    inline: {
      copyRequest: 'Copy request body',
      copySession: 'Copy session ID',
      viewRule: 'View routing rule',
      sessionCopied: 'Session ID copied to clipboard.',
      expand: 'Expand inline preview',
      collapse: 'Collapse inline preview'
    },
    loadError: 'Unable to load log detail.',
    tokensNoUsageHint: 'Upstream returned no usage; token counts are unknown (not zero).',
    cost: {
      title: 'Cost',
      input: 'Cost · input',
      output: 'Cost · output',
      cacheRead: 'Cost · cache read',
      cacheCreation: 'Cost · cache write',
      cacheWrite30m: 'Cost · cache write 30m',
      cacheWrite12h: 'Cost · cache write 12h',
      unpricedHint: 'No price matched this model (shown as —). Add a price override under Settings → Billing.'
    }
  }
}
