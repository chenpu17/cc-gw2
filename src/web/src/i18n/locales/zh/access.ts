export default {
  title: '接入',
  description:
    '把 Claude Code、Codex CLI 或任意 SDK 指向网关：复制端点地址与配置片段，填入网关密钥即可。',
  snippets: {
    title: '配置片段',
    description: '片段按当前控制台地址生成；显示密钥后可直接复制使用。',
    keyLabel: '网关密钥',
    reveal: '显示密钥',
    hide: '隐藏密钥',
    revealFailure: '无法读取密钥',
    manageKeys: '管理密钥',
    noKeys: '还没有独立密钥，片段中使用占位符 <YOUR_GATEWAY_KEY>。',
    wildcardHint:
      '通配符密钥已启用：任意非空字符串都可作为密钥。建议创建独立密钥，便于区分客户端、统计用量和单独吊销。',
    codeHint:
      '代码块中的 <MODEL_NAME> 填客户端请求的模型名；实际转发到哪个上游由「路由」页的映射决定。',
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
        description: '使用官方 openai 包，把 baseURL 换成网关的 OpenAI 兼容入口。'
      },
      anthropicSdk: {
        label: 'Anthropic SDK',
        description: '使用官方 @anthropic-ai/sdk，把 baseURL 换成网关的 Anthropic 入口。'
      },
      curl: {
        label: 'cURL',
        description: '不依赖 SDK，适合快速验证连通性。'
      }
    }
  },
  endpoints: {
    title: '端点地址',
    description: '所有入口共用同一套 API 密钥。',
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
    hint: '部署到远端时，把 127.0.0.1 换成实际主机或域名，并在「设置」中确认端口与登录保护。'
  }
}
