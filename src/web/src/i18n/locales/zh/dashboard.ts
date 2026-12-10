export default {
  description: '快速了解请求规模与实时运行状态。',
  refreshFailed: '刷新失败，正在显示上次成功的数据：{{message}}',
  labels: {
    activeClientAddresses: '活跃来源地址',
    activeClientSessions: '活跃会话',
    uniqueClientAddressesLastHour: '1小时活跃客户端 IP',
    uniqueClientSessionsLastHour: '1小时会话',
    todayRequests: '今日请求',
    activeRequests: '活跃转发连接',
    throughput: '实时吞吐',
    requestsPerMinute: 'RPM',
    outputTokensPerMinute: 'TPM',
    inputTpm10m: '输入 TPM（近{{value}}分钟）',
    outputTpm10m: '输出 TPM（近{{value}}分钟）',
    cpu: 'CPU 占用率',
    bandwidth: '网络带宽',
    networkIngress: '入口带宽',
    networkEgress: '出口带宽',
    database: '数据库',
    memory: '内存占用'
  },
  filters: {
    endpoint: '端点筛选',
    endpointAll: '全部端点',
    endpointAnthropic: 'anthropic',
    endpointOpenAI: 'openai'
  },
  status: {
    listeningLabel: '监听地址',
    listening: '监听：{{host}}:{{port}}',
    providers: '提供商数量：{{value}}',
    todayRequests: '今日请求：{{value}}',
    active: '活动请求：{{value}}',
    dbSize: '数据库：{{value}}',
    memory: '内存占用：{{value}}'
  },
  toast: {
    overviewError: '统计数据获取失败',
    dailyError: '趋势数据获取失败',
    modelError: '模型统计获取失败',
    statusError: '状态信息获取失败',
    dbError: '数据库信息获取失败',
    recentError: '最近请求获取失败'
  },
  cards: {
    todayRequests: '今日请求数',
    todayInput: '今日输入 Tokens',
    todayCacheRead: '今日缓存读取',
    todayCacheCreation: '今日缓存写入',
    todayOutput: '今日输出 Tokens',
    todayCached: '今日缓存 Tokens',
    todayErrorRate: '今日错误率',
    todaySuccessRate: '今日成功率',
    todayCacheHit: '今日缓存读取比例',
    cacheReadHint: '读取 {{value}} tokens',
    todayCost: '今日成本',
    unpricedHint: '{{count}} 条请求未计价',
    cacheHitHint: '命中率 {{value}}%',
    errorCountHint: '{{value}} 次错误',
    viewErrors: '查看失败请求',
    yesterdayHint: '昨日同期 {{value}}',
    avgLatency: '平均响应耗时',
    systemResources: '系统与基础设施'
  },
  charts: {
    trendTitle: '近 14 天趋势',
    trendDesc: '最近 14 天请求量与平均延迟走势',
    trendCostDesc: '最近 14 天成本走势（估算，未计价日断线）',
    trendTokensDesc: '最近 14 天输入与输出 Tokens 走势',
    trendTokensTotal: '14 天合计 输入 {{input}} · 输出 {{output}}',
    trendModeLabel: '趋势模式',
    trendModeTraffic: '流量',
    trendModeCost: '成本',
    trendModeTokens: 'Tokens',
    costLabel: '成本',
    latencyLabel: '平均延迟 (ms)',
    requestsTitle: '请求趋势',
    requestsDesc: '最近 14 天请求与 Token 走势',
    modelTitle: '模型调用分布',
    modelDesc: '近 7 天不同模型的调用次数与 Token 走势',
    barRequests: '请求数',
    lineInput: '输入 Tokens',
    lineOutput: '输出 Tokens',
    lineCached: '缓存 Tokens',
    lineCacheRead: '缓存读取',
    lineCacheCreation: '缓存写入',
    axisTokens: 'Tokens',
    ttftLabel: 'TTFT(ms)',
    tpotLabel: 'TPOT(ms/Token)',
    ttftTitle: 'TTFT 模型对比',
    ttftDesc: '比较不同模型的首 Token 耗时 (TTFT)',
    ttftEmpty: '暂无 TTFT 数据。',
    tpotTitle: 'TPOT 模型对比',
    tpotDesc: '比较不同模型的平均 Token 耗时 (TPOT)',
    tpotEmpty: '暂无 TPOT 数据。',
    ttftAxis: 'TTFT (ms)',
    tpotAxis: 'TPOT (ms/Token)',
    empty: '暂无数据',
    emptyCost: '窗口内有请求，但没有已计价费用',
    sparseOneDay: '仅 1 天有数据：保留当日数据点，出现第 2 天数据后自动展开趋势。',
    trendSummary:
      '数据日期 {{days}} 天（缺失 {{gaps}} 天留空），请求 {{requests}} 次，费用 {{cost}}，输入 {{input}} Tokens，输出 {{output}} Tokens。',
    trendSummaryNoGaps:
      '数据日期 {{days}} 天，请求 {{requests}} 次，费用 {{cost}}，输入 {{input}} Tokens，输出 {{output}} Tokens。'
  },
  insights: {
    totalRequests: '趋势期总请求',
    totalRequestsHint: '最近 14 天累计请求量',
    busiestDay: '最忙的一天',
    busiestDayHint: '{{value}} 次请求',
    topModel: '最高频模型',
    topModelHint: '{{value}} 次调用',
    fastestTtft: '最快 TTFT 模型',
    fastestTtftHint: '{{value}} ms 首 Token'
  },
  usage: {
    title: '用量分布',
    description: '近 {{value}} 天各维度的请求与 Token 消耗',
    empty: '该维度暂无用量数据',
    error: '用量统计获取失败',
    tabs: {
      providers: '提供商',
      endpoints: '端点',
      clients: '客户端',
      apiKeys: 'API Key'
    },
    columns: {
      dimension: '维度',
      requests: '请求数',
      input: '输入 Tokens',
      output: '输出 Tokens',
      cacheRead: '缓存读取',
      cacheCreation: '缓存写入',
      cost: '成本',
      latency: '平均耗时'
    },
    unpricedHint: '{{count}} 条请求未计价，成本仅为已计价部分',
    clientKinds: {
      unknown: '未识别',
      'claude-code': 'Claude Code',
      codex: 'Codex',
      opencode: 'OpenCode',
      'gemini-cli': 'Gemini CLI',
      cline: 'Cline',
      'roo-code': 'Roo Code',
      cursor: 'Cursor',
      crush: 'Crush',
      aider: 'Aider',
      'kilo-code': 'Kilo Code',
      droid: 'Droid',
      copilot: 'Copilot',
      'anthropic-compatible': 'Anthropic 兼容客户端',
      'openai-compatible': 'OpenAI 兼容客户端'
    }
  },
  clientActivity: {
    active: '活跃 {{value}}',
    requests: '近1小时请求',
    sessions: '近1小时会话',
    input: '输入 Tokens',
    output: '输出 Tokens'
  },
  recent: {
    title: '最新请求',
    subtitle: '仅展示最近 {{count}} 条记录',
    viewAll: '查看全部日志',
    loading: '加载中...',
    empty: '暂无请求记录',
    routePlaceholder: '未指定',
    columns: {
      time: '时间',
      endpoint: '端点',
      provider: '提供商',
      route: '路由',
      latency: '耗时(ms)',
      status: '状态'
    }
  },
  attention: {
    title: '需要关注',
    subtitle: '实时推送的警告与错误事件',
    live: '实时',
    reconnecting: '重连中…',
    failed: '连接失败 — 刷新以重试',
    allClear: '最近无网关告警',
    viewAll: '查看全部事件'
  },
  providerObserved: {
    title: '上游近期观测',
    subtitle: '最近请求观测，非健康探测',
    window: '窗口内最近 {{count}} 条请求',
    lastSeen: '最近观测',
    latestStatus: '最近状态码',
    success: '2xx',
    rateLimited: '429',
    failed: '其他失败',
    unknown: '无样本',
    unknownProvider: '未知提供商'
  },
  sections: {
    today: '今日',
    todayDesc: '今天的成本、成功率与用量',
    performance: '性能详情'
  },
  setupProgress: {
    label: '初始化 {{done}}/{{total}}',
    cta: '继续设置 →'
  },
  guide: {
    title: '先走通这三步',
    subtitle: '把提供商、路由和 API Key 配好后发起一条请求，仪表盘就会开始有数据。',
    collapsedSummary: '完成初始化引导',
    startWizard: '开始引导设置',
    step1Title: '先配置提供商',
    step1Desc: '先在「提供商」页接入至少 1 个上游模型服务。',
    step1DescDone: '当前已检测到 {{count}} 个提供商，可直接继续下一步。',
    step1Cta: '去提供商',
    step2Title: '确认默认路由入口',
    step2Desc: '在「路由」页为端点配置默认转发与模型规则，后续客户端就能稳定接入。',
    step2DescDone: '当前已有 {{count}} 个自定义端点，可继续检查默认映射是否合理。',
    step2Cta: '去路由',
    step3Title: '发起第一条真实请求',
    step3Desc: '创建 API Key，然后从常用客户端打进来一条请求，让日志、路由和延迟开始有数据。',
    step3Cta: '去 API 密钥'
  },
  modelTable: {
    title: '模型性能摘要',
    description: '统计每个后端模型的请求数、平均耗时、TTFT 与 TPOT。',
    empty: '暂无模型统计数据。',
    columns: {
      model: '提供商/模型',
      requests: '请求数',
      latency: '平均耗时',
      ttft: 'TTFT',
      tpot: 'TPOT'
    }
  }
}
