export default {
  title: '接入',
  description:
    '按真实端点、路由模型和密钥授权生成可直接运行的客户端配置；不匹配的组合会被明确拦截。',
  snippets: {
    title: '配置片段',
    description: '先选端点与模型，再选已授权该端点的密钥；片段中的地址与模型名都来自当前选择。',
    keyLabel: '网关密钥',
    reveal: '显示密钥',
    hide: '隐藏密钥',
    revealFailure: '无法读取密钥',
    manageKeys: '管理密钥',
    noKeys: '还没有独立密钥。片段只会生成占位模板，复制前请先创建密钥。',
    unauthorizedKeys: '当前没有授权端点 {{endpoint}} 的密钥，片段不会带入其他端点的密钥。',
    wildcardHint:
      '通配符密钥已启用：任意非空字符串都可作为密钥。建议创建独立密钥，便于区分客户端、统计用量和单独吊销。',
    hiddenKeys: '另有 {{count}} 个密钥未授权当前端点（{{endpoint}}），未列出。',
    codeHint:
      '模型名来自当前端点已配置的路由别名或提供商模型；未配置时使用 <MODEL_NAME> 占位符。',
    modeTemplate: '占位模板（未包含密钥）',
    modeLive: '已包含真实密钥（复制即可用）',
    clients: {
      claudeCode: {
        label: 'Claude Code',
        description: '写入 shell 配置后重新打开终端，claude 的请求会经过网关。'
      },
      codex: {
        label: 'Codex CLI',
        description: 'config.toml 指向 OpenAI Responses 入口，密钥由 CC_GW_API_KEY 环境变量提供。'
      },
      openaiSdk: {
        label: 'OpenAI SDK',
        description: '使用官方 openai 包，把 baseURL 换成网关的 OpenAI Chat 入口。'
      },
      anthropicSdk: {
        label: 'Anthropic SDK',
        description: '使用官方 @anthropic-ai/sdk，把 baseURL 换成网关的 Anthropic 入口。'
      },
      gemini: {
        label: 'Gemini',
        description: 'Gemini API Key 模式：@google/genai 通过 httpOptions.baseUrl 指向网关。'
      },
      curl: {
        label: 'cURL',
        description: '不依赖 SDK，按当前端点的协议生成最小请求，适合快速验证连通性。'
      }
    }
  },
  connection: {
    baseUrl: '对外访问地址',
    baseUrlHint: '默认取当前控制台地址；反代子路径或自定义端口请在此覆盖，片段与端点列表会同步更新。',
    resetBaseUrl: '恢复默认地址',
    endpoint: '端点',
    customTag: '自定义',
    model: '请求模型',
    modelPlaceholder: '当前端点没有可用的路由别名或模型，片段会保留 <MODEL_NAME>；请先在模型或路由页配置。',
    routeKind: '当前路由：{{kind}} → {{target}}'
  },
  routeKinds: {
    native: '原生',
    converted: '转换',
    aggregate: '聚合',
    unresolved: '未路由'
  },
  blocker: {
    unauthorizedTitle: '密钥未授权当前端点',
    unauthorizedBody: '现有密钥都没有授权端点 {{endpoint}}。请选择其他端点，或在密钥管理中授权后重试。',
    noKeysTitle: '没有可用密钥',
    noKeysBody: '通配符密钥已关闭且没有独立密钥。片段仅为占位模板，无法直接发起请求。'
  },
  test: {
    title: '测试连接',
    note: '使用当前端点、模型和已显示的密钥发送一条 max_tokens=1 的真实请求，会计入请求日志与用量。',
    action: '测试连接',
    running: '测试中…',
    success: '连接成功（HTTP {{status}}，{{latency}} ms）',
    failure: '连接失败：{{message}}',
    noKey: '没有授权当前端点的密钥，无法测试。',
    requiresKey: '先显示密钥，再用同一密钥发起低 token 测试。',
    requiresModel: '选择具体模型后才能测试连接。'
  },
  endpoints: {
    title: '端点地址',
    description: '内置与自定义端点都在这里列出；密钥按 allowedEndpoints 授权到具体端点。',
    anthropic: {
      label: 'Anthropic Messages',
      usage: 'Claude Code · Anthropic SDK'
    },
    openai: {
      label: 'OpenAI 兼容',
      usage: 'OpenAI SDK · Chat Completions · Responses'
    },
    gemini: {
      label: 'Gemini 原生',
      usage: 'Gemini SDK · REST'
    },
    hint: '部署到远端时，在上方覆盖对外地址；密钥只在其授权端点内可用。'
  },
  protocols: {
    anthropic: 'Anthropic Messages',
    'openai-chat': 'OpenAI Chat Completions',
    'openai-responses': 'OpenAI Responses',
    'openai-auto': 'OpenAI Chat · Responses',
    gemini: 'Gemini 原生'
  }
}
