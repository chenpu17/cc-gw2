export const storageKeys = {
  themeMode: 'cc-gw-theme',
  // 风格家族(data-skin 轴),与明暗模式(cc-gw-theme)相互独立
  skin: 'cc-gw-skin',
  language: 'cc-gw-language',
  dashboard: {
    endpointFilter: 'cc-gw.dashboard.endpoint-filter',
    usageDimension: 'cc-gw.dashboard.usage-dimension',
    trendMode: 'cc-gw.dashboard.trend-mode'
  },
  logs: {
    // v3 = v2 + `cost` column (billing, v0.16); v2 value migrates on first read.
    visibleColumns: 'cc-gw.logs.visible-columns-v3',
    density: 'cc-gw.logs.density',
    pageSize: 'cc-gw.logs.page-size',
    // Scope filters live in the URL (`/logs?provider=&session=&from=…`), so
    // only view preferences are stored here.
    autoRefresh: 'cc-gw.logs.auto-refresh'
  },
  apiKeys: {
    rangeDays: 'cc-gw.api-keys.range-days',
    search: 'cc-gw.api-keys.search',
    statusFilter: 'cc-gw.api-keys.status-filter',
    viewMode: 'cc-gw.api-keys.inventory-view-mode',
    activeTab: 'cc-gw.api-keys.active-tab',
    quickStartDismissed: 'cc-gw.api-keys.quick-start-dismissed'
  },
  modelManagement: {
    recentRouteTargets: 'cc-gw.model-management.recent-route-targets'
  },
  access: {
    baseUrl: 'cc-gw.access.base-url'
  },
  shell: {
    // User-chosen desktop rail state; the md–lg breakpoint still collapses
    // on its own regardless of this preference.
    navCollapsed: 'cc-gw.shell.nav-collapsed',
    // Recently opened palette targets (labels + routes only, never payloads
    // or keys). Capped by the palette when it writes.
    recentCommands: 'cc-gw.shell.recent-commands'
  },
  workbench: {
    providerSelection: 'cc-gw.workbench.provider-selection'
  }
} as const
