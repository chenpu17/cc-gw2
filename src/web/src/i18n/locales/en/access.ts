export default {
  title: 'Access',
  description:
    'Point Claude Code, Codex CLI, or any SDK at the gateway: copy an endpoint and a config snippet, then paste your gateway key.',
  snippets: {
    title: 'Config snippets',
    description: 'Snippets are generated from this console address; reveal a key to copy a ready-to-use config.',
    keyLabel: 'Gateway key',
    reveal: 'Reveal key',
    hide: 'Hide key',
    revealFailure: 'Unable to read the key',
    manageKeys: 'Manage keys',
    noKeys: 'No dedicated key yet, so snippets use the <YOUR_GATEWAY_KEY> placeholder.',
    wildcardHint:
      'The wildcard key is enabled: any non-empty string works as a key. Create a dedicated key to tell clients apart, track usage, and revoke access independently.',
    codeHint:
      'Replace <MODEL_NAME> with the model name your client sends; the route to an upstream is defined on the Routing page.',
    clients: {
      claudeCode: {
        label: 'Claude Code',
        description: 'Write the shell config and reopen the terminal; claude requests then go through the gateway.'
      },
      codex: {
        label: 'Codex CLI',
        description:
          'config.toml points at the OpenAI Responses endpoint; the key comes from the CC_GW_API_KEY environment variable.'
      },
      openaiSdk: {
        label: 'OpenAI SDK',
        description: 'Use the official openai package with baseURL set to the gateway’s OpenAI-compatible endpoint.'
      },
      anthropicSdk: {
        label: 'Anthropic SDK',
        description: 'Use the official @anthropic-ai/sdk with baseURL set to the gateway’s Anthropic endpoint.'
      },
      curl: {
        label: 'cURL',
        description: 'No SDK required — the quickest way to verify connectivity.'
      }
    }
  },
  endpoints: {
    title: 'Endpoint addresses',
    description: 'Every endpoint shares the same API keys.',
    anthropic: {
      label: 'Anthropic Messages',
      usage: 'Claude Code · Anthropic SDK'
    },
    openai: {
      label: 'OpenAI-compatible',
      usage: 'OpenAI SDK · Chat Completions · Responses'
    },
    gemini: {
      label: 'Native Gemini',
      usage: 'Gemini SDK · REST'
    },
    hint: 'When the gateway runs on another host, replace 127.0.0.1 with its host or domain, and check the port and login protection in Settings.'
  }
}
