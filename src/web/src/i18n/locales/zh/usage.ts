export default {
  title: '用量',
  description: '按 1/7/30 天窗口查看费用、请求、Token、缓存与成功率，并下钻到模型、提供商、客户端和端点。',
  windowLabel: '统计窗口',
  window: {
    '1d': '今天',
    '7d': '近 7 天',
    '30d': '近 30 天'
  },
  error: {
    title: '无法加载用量统计'
  },
  kpi: {
    cost: '费用',
    costHint: '按已配置价格估算',
    costUnpriced: '{{count}} 条请求未计价',
    requests: '请求',
    requestsHint: '成功 {{ok}} · 限流 {{limited}} · 失败 {{failed}}',
    successRate: '成功率',
    successRateHint: '仅统计有终态的请求',
    inputTokens: '输入 Token',
    outputTokensHint: '输出 {{output}}',
    cacheRatio: '缓存读取比例',
    cacheRatioHint: '读取 {{tokens}} · 写入 {{written}}',
    unpriced: '未计价请求',
    unpricedHint: '无匹配价格，费用显示为 —'
  },
  trend: {
    title: '每日趋势',
    costDescription: '费用（强调色柱）与请求（中性线，右轴）；未计价或缺失日期留空，不做平滑。',
    tokensDescription: '输入（实线圆点）与输出（虚线三角）Token；输入已包含缓存读写，不重复相加。',
    empty: '所选窗口内还没有请求',
    emptyCost: '窗口内有请求，但没有已计价费用；未计价请求单列，不用 0 代替。',
    sparseOneDay: '仅 1 天有数据：保留当日数据点，出现第 2 天数据后自动展开趋势。',
    summary:
      '数据日期 {{days}} 天（缺失 {{gaps}} 天留空），请求 {{requests}} 次，费用 {{cost}}。',
    summaryNoGaps: '数据日期 {{days}} 天，请求 {{requests}} 次，费用 {{cost}}。',
    summaryTokens:
      '数据日期 {{days}} 天（缺失 {{gaps}} 天留空），输入 {{input}} tokens，输出 {{output}} tokens。',
    summaryTokensNoGaps: '数据日期 {{days}} 天，输入 {{input}} tokens，输出 {{output}} tokens。',
    modeLabel: '趋势模式',
    modeCost: '费用',
    modeTokens: 'Token',
    seriesCost: '费用',
    seriesRequests: '请求',
    seriesInput: '输入',
    seriesOutput: '输出',
    axisCost: '费用',
    axisTokens: 'Token'
  },
  insight: {
    title: '费用来源',
    description: '按模型聚合的已计价费用，占比以完整窗口为分母。',
    empty: '窗口内暂无已计价费用',
    emptyHint: '请求命中价格后，这里会列出主要费用来源。',
    unpricedOnly: '{{count}} 条请求未计价，暂时无法排名。',
    other: '其他 {{count}} 个模型',
    otherTruncated: '其他模型（列表已截断）',
    unpriced: '{{count}} 条请求未计价，未计入占比。',
    error: '费用来源加载失败'
  },
  models: {
    title: '按模型',
    description: '按费用降序；百分比为完整窗口内请求与费用占比，先全量聚合再取前 50。',
    total: '显示 {{shown}} / {{total}} 个模型',
    empty: '所选窗口内还没有模型用量',
    error: '模型用量加载失败',
    unpriced: '{{count}} 条请求未计价',
    viewRequests: '查看请求',
    modelDetail: '模型详情',
    columns: {
      model: '模型',
      requests: '请求',
      tokens: '输入 / 输出',
      cacheRead: '缓存读取',
      cost: '费用'
    }
  },
  dimensions: {
    title: '按维度',
    description: '同一窗口内的用量拆分，用于定位费用来源。',
    label: '维度',
    providers: '提供商',
    clients: '客户端',
    endpoints: '端点',
    provider: '提供商',
    client: '客户端',
    endpoint: '端点',
    total: '显示 {{shown}} / {{total}} 项',
    empty: '所选窗口内还没有数据',
    error: '维度用量加载失败',
    viewRequests: '查看请求',
    columns: {
      requests: '请求',
      tokens: '输入 / 输出',
      cacheRead: '缓存读取',
      cost: '费用'
    }
  },
  footnote:
    '统计口径：窗口按本地自然日对齐；输入 Token 已包含缓存读写，不重复计费；只有命中价格的请求计入费用，未计价请求单列，不用 0 代替。'
}
