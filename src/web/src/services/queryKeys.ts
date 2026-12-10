export const queryKeys = {
  auth: {
    session: () => ['auth', 'session'] as const,
    web: () => ['auth', 'web'] as const
  },
  config: {
    full: () => ['config', 'full'] as const,
    info: () => ['config', 'info'] as const,
    exportTimeout: () => ['config', 'export-timeout'] as const
  },
  customEndpoints: {
    all: () => ['custom-endpoints'] as const
  },
  providers: {
    all: () => ['providers', 'all'] as const,
    backendsHealth: () => ['providers', 'backends-health'] as const,
    presets: () => ['providers', 'presets'] as const,
    balances: () => ['providers', 'balances'] as const
  },
  stats: {
    overview: (endpoint = 'all') => ['stats', 'overview', endpoint] as const,
    overviewWindow: (days: number, endpoint = 'all') =>
      ['stats', 'overview-window', days, endpoint] as const,
    daily: (days: number, endpoint = 'all') => ['stats', 'daily', days, endpoint] as const,
    // `variant` separates the bare array (catalog/providers) from the ranked
    // page-with-totals (usage): same endpoint, different response shape, so
    // they must never share a cache entry.
    model: (
      days: number,
      limit: number,
      endpoint = 'all',
      variant: 'bare' | 'ranked' = 'bare'
    ) => ['stats', 'model', days, limit, endpoint, variant] as const,
    usageDimension: (dimension: string, days: number, limit: number, endpoint = 'all') =>
      ['stats', 'usage', dimension, days, limit, endpoint] as const
  },
  status: {
    byEndpoint: (endpoint = 'all') => ['status', endpoint] as const,
    gateway: () => ['status', 'gateway'] as const
  },
  upgrade: {
    status: () => ['upgrade', 'status'] as const
  },
  db: {
    info: () => ['db', 'info'] as const
  },
  dashboard: {
    summary: (endpoint = 'all') => ['dashboard', 'summary', endpoint] as const
  },
  billing: {
    prices: () => ['billing', 'prices'] as const
  },
  logs: {
    list: (params: Record<string, unknown>) => ['logs', params] as const,
    recent: (endpoint = 'all') => ['logs', 'recent', endpoint] as const,
    detail: (id: number | string | null) => ['logs', 'detail', id] as const
  },
  sessions: {
    list: (params: Record<string, unknown>) => ['sessions', params] as const
  },
  events: {
    list: (params: { limit?: number; cursor?: number; level?: string; type?: string }) => ['events', params] as const,
    stats: () => ['events', 'stats'] as const
  },
  apiKeys: {
    all: () => ['api-keys'] as const,
    overview: (days: number) => ['api-keys', 'overview', days] as const,
    usage: (days: number, endpoint = 'all') => ['api-keys', 'usage', days, endpoint] as const
  }
}
