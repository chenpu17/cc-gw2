export default {
  routingTitle: '路由',
  routingDescription: '配置各端点的路由规则、默认转发与命中模拟。',
  templates: '模板',
  endpointSwitcher: {
    label: '端点',
    ruleCount: '{{count}} 条'
  },
  endpointRail: {
    title: '端点',
    subtitle: '每个端点一套独立规则',
    ruleCount: '{{count}} 条'
  },
  topology: {
    title: '路由拓扑',
    subtitle: '根据当前已保存配置计算的只读投影；真实命中以模拟器与后端 resolver 为准。',
    readOnlyBadge: '只读',
    flowClient: '客户端',
    flowEndpoint: '端点',
    flowMatch: '命中规则 / 别名',
    rulesTitle: '规则投影',
    rulesOrderNote: '按配置顺序展示。后端先看协议专属规则，再精确匹配，最后按通配符的具体程度匹配；只有具体程度相同的规则才按此顺序。别名 / 直接匹配 / 默认由后端 resolver 决定。',
    scopeShared: '共享',
    aggregateBadge: '聚合',
    memberCount_other: '{{count}} 个成员',
    unknownProvider: '未知 Provider',
    targetEmpty: '尚未填写转发目标',
    unresolvedTarget: '未匹配到已配置 Provider',
    openModel: '查看模型',
    openLogs: '查看请求',
    openModelAria: '在模型页查看 {{target}}',
    openLogsAria: '在日志页查看 {{target}} 的请求',
    moreRules_other: '再显示 {{count}} 条，查看全部规则',
    defaultsTitle: '默认转发投影',
    defaultCompletion: '补全默认',
    defaultReasoning: '思考默认',
    defaultBackground: '长上下文默认',
    defaultsEmpty: '未设置默认转发；未命中规则的请求按模型名直接匹配 Provider。',
    globalFallback: '全局兜底',
    globalFallbackNote: '已启用；请求时由后端按协议优先选择已配置的 Provider，具体目标以模拟器结果为准。',
    emptyTitle: '暂无路由规则',
    emptyDescription: '该端点没有配置模型路由：请求将走端点默认转发，或按模型名直接匹配 Provider。',
    emptyAction: '去添加路由规则',
    toggle: '展开或收起路由拓扑'
  },
  breadcrumb: {
    rules_other: '{{count}} 条规则',
    defaultTarget: '默认 {{target}}',
    defaultEmpty: '无默认转发'
  },
  endpointConfig: {
    title: '端点配置'
  },
  hitSim: {
    title: '命中模拟',
    subtitle: '输入客户端模型名，实时预览会命中哪条规则',
    endpointLabel: '端点',
    protocolLabel: '协议',
    modelPlaceholder: '如 claude-sonnet-4-5-20250929',
    thinking: '思考',
    anyModel: '（任意模型名）',
    empty: '输入模型名后会在此显示命中的路由',
    errorPrefix: '无法解析路由',
    reasonModelRoute: '命中模型路由规则',
    reasonModelRouteAlias: '命中模型路由规则（经别名展开）',
    reasonDirectMatch: '直接匹配提供商',
    reasonThinkingDefault: '命中思考默认',
    reasonCompletionDefault: '命中补全默认',
    reasonLongContext: '命中长上下文默认',
    longContextDetail: '估算约 {{estimate}} tokens，超过阈值 {{threshold}}',
    reasonFallback: '未命中规则 · 全局兜底',
    fallbackHint: '没有规则匹配该模型，将走全局兜底转发。',
    unsavedNotice: '模拟结果按已保存配置计算，未保存的路由修改暂不参与。',
    readonlyNote: '模拟仅评估路由，不会调用上游 API。',
    protocolModeDirect: '同族直通',
    protocolModeConvert: '跨协议转换',
    protocolDerived: '按已保存的提供商配置推导'
  },
  defaults: {
    title: '默认转发',
    cardSubtitle: '没有命中规则的请求都会走这里',
    completionLabel: '转发目标（provider:model）',
    moreLabel: '更多默认设置',
    reasoningLabel: '思考模型（reasoning）',
    backgroundLabel: '长上下文模型（background）',
    thresholdLabel: '长上下文阈值（tokens）',
    targetPlaceholder: '如 openai:gpt-4o',
    save: '保存默认设置',
    saveSuccess: '默认转发已保存。',
    saveFailure: '默认转发保存失败：{{message}}'
  },
  routing: {
    rulesTitle: '路由规则',
    rulesSubtitle: '精确匹配优先，通配符按具体程度匹配；同等具体程度才按从上到下顺序，拖动左侧手柄调整该顺序',
    rulesSubtitleUnified: '统一端点可按协议分流：同一模型 ID 可分别指向 Anthropic 与 OpenAI 目标；协议规则优先，未命中时回退「全部协议」',
    scopeLabel: '生效协议',
    scopeAll: '全部协议',
    scopeAnthropic: 'Anthropic',
    scopeOpenai: 'OpenAI',
    scopeGemini: 'Gemini',
    geminiNotice: 'Gemini 端点仅支持原生透传：路由目标必须是原生 Gemini Provider，不支持跨协议转换，也不能使用聚合 Provider。',
    dragHandle: '拖动排序',
    sourceLabel: '客户端请求的模型',
    targetLabel: '转发到（provider:model）',
    emptyTitle: '还没有路由规则',
    emptyDescription: '客户端按模型名发起请求，在这里配置它应该转发给哪个提供商的模型。例如把 claude-sonnet-4 映射到你刚添加的提供商；未列出的模型名走上方「默认转发」。',
    addFirst: '添加第一条规则'
  },
  list: {
    emptyHint: '先添加一个上游模型服务（如 Anthropic、OpenAI 或兼容端点），再去「路由」页把客户端模型映射过去。'
  },
  endpoints: {
    create: '新建端点'
  },
  testResult: {
    title: '最近一次测试',
    success: '连接成功',
    failure: '连接失败',
    status: '状态 {{status}}',
    duration: '耗时 {{duration}}',
    never: '尚未测试'
  },
  drawer: {
    verifyTitle: '连接验证',
    verifyHint: '对当前配置发起一次真实请求，确认认证与网络可用（未保存的草稿也可测试）。',
    verifySaveFirst: '保存提供商后才能进行连接测试。',
    verifyRun: '测试连接'
  }
}
