export default {
  title: '模型',
  description: '查看已配置模型、提供商归属、路由引用与近 7 天观测指标。',
  tabs: {
    models: '模型',
    providers: '提供商'
  },
  toolbar: {
    rowCount: '{{count}} 个模型',
    statsLoading: '正在加载近 7 天统计…',
    statsStale: '统计刷新中…',
    statsError: '近 7 天统计加载失败，列表仍按配置展示。',
    retry: '重试'
  },
  filters: {
    searchPlaceholder: '搜索模型 ID、名称或提供商',
    toggle: '筛选',
    provider: '提供商',
    providerAll: '全部提供商',
    protocol: '协议',
    protocolAll: '全部协议',
    protocolAnthropic: 'Anthropic',
    protocolOpenai: 'OpenAI',
    protocolGemini: 'Gemini',
    status: '观测状态',
    statusAll: '全部',
    statusTraffic: '有流量',
    statusFailed: '有失败',
    reset: '清除筛选',
    empty: '当前筛选条件下没有模型。',
    resultCount: '{{count}} 个结果'
  },
  protocols: {
    anthropic: 'Anthropic',
    openai: 'OpenAI',
    openaiResponses: 'Responses',
    gemini: 'Gemini'
  },
  table: {
    model: '模型',
    provider: '提供商',
    protocol: '协议',
    status: '观测状态',
    requests: '近 7 天请求',
    ttft: '平均 TTFT',
    tpot: '平均 TPOT',
    cost: '成本',
    defaultTag: '默认',
    aggregateTag: '聚合',
    members: '{{count}} 个成员',
    sortByRequests: '按近 7 天请求数排序',
    sortReset: '恢复默认排序',
    aggregateHint: '聚合模型的流量记在成员后端',
    costUnpriced: '未计价',
    noStats: '未采样'
  },
  status: {
    ok: '成功',
    rateLimited: '限流',
    failed: '失败',
    pending: '待定',
    unsampled: '未采样',
    noTraffic: '无流量'
  },
  empty: {
    noProviders: '暂无提供商配置。',
    noProvidersHint: '先到「提供商」页添加第一个上游提供商。',
    noModels: '提供商已配置，但还没有模型。',
    noModelsHint: '在「提供商」页为提供商添加模型，或直接在路由规则中引用模型 ID。'
  },
  deepLink: {
    missing: '地址中的模型已不存在。',
    missingHint: '它可能已被删除或改名。可继续浏览模型目录。',
    dismiss: '查看模型目录'
  },
  detail: {
    empty: '选择左侧模型查看连接、路由引用与观测指标。',
    close: '关闭详情',
    copyId: '复制模型 ID',
    connection: {
      title: '连接',
      provider: '提供商',
      type: '类型',
      protocols: '协议',
      baseUrl: 'Base URL',
      authMode: '鉴权方式',
      keys: '密钥',
      keyCount: '{{count}} 个命名密钥',
      legacyKey: '使用旧版单一密钥',
      noKey: '未配置密钥',
      members: '成员链',
      memberPriority: '优先级 {{index}}',
      aggregateNoUpstream: '聚合提供商没有自己的上游地址与密钥。'
    },
    configuration: {
      title: '能力与配置',
      nonStreamViaStream: '非流式请求走上游流式',
      streamUsage: '流式用量统计',
      rpmLimit: 'RPM 限制',
      unlimited: '未限制',
      failover: '故障转移策略',
      failoverDefault: '使用网关默认策略',
      failoverSummary: '连续失败 {{failures}} 次 · 冷却 {{cooldown}} 秒',
      failoverWindow: '失败窗口 {{seconds}} 秒 · 触发状态码 {{codes}}',
      failoverAggregateOnly: '仅聚合模型配置',
      extraHeaders: '额外请求头',
      headersCount: '{{count}} 个（值已隐藏）',
      noHeaders: '无',
      balance: '余额查询',
      balanceAdapter: '已接入：{{adapter}}',
      balanceNone: '未接入余额查询',
      enabled: '已启用',
      disabled: '已禁用',
      unset: '未设置',
      unverified: '未验证',
      aggregateUnsupported: '聚合模型不直接连接上游'
    },
    references: {
      title: '路由引用',
      endpoint: '端点',
      source: '来源',
      scope: '范围',
      target: '目标',
      count: '{{count}} 处引用',
      defaultSlot: '{{slot}} 兜底',
      goRouting: '在路由中查看',
      empty: '未被路由规则引用；请求可按模型 ID 直接匹配或走端点默认兜底。',
      emptyAggregate: '未被路由规则引用。',
      aggregateMembership: '作为聚合模型 {{model}} 的成员（优先级 {{index}}）',
      systemEndpoints: {
        anthropic: 'Anthropic 端点',
        openai: 'OpenAI 端点',
        gemini: 'Gemini 端点'
      },
      slots: {
        completion: 'completion',
        reasoning: 'reasoning',
        background: 'background'
      }
    },
    performance: {
      title: '近 7 天表现',
      requests: '请求数',
      ok: '成功 (2xx)',
      rateLimited: '限流 (429)',
      failed: '失败',
      pending: '待定',
      latency: '平均延迟',
      ttft: '平均 TTFT',
      tpot: '平均 TPOT',
      inputTokens: '输入 Tokens',
      outputTokens: '输出 Tokens',
      cost: '成本',
      unpriced: '{{count}} 条请求未计价，成本仅为已计价部分',
      aggregate: '聚合模型的流量记在成员后端，虚拟模型本身没有观测指标。',
      noStats: '近 7 天没有观测数据。'
    },
    requests: {
      title: '请求与操作',
      viewLogs: '查看匹配请求',
      manageProvider: '在 Providers 中管理',
      aggregateHint: '流量记在成员后端，日志按成员提供商与模型记录。'
    }
  }
}
