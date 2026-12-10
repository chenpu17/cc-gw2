export default {
  title: 'Access',
  description:
    'Build runnable client configs from the real endpoint, routed model, and key permissions; mismatches are blocked with a reason.',
  snippets: {
    title: 'Config snippets',
    description:
      'Pick an endpoint and model first, then a key authorized for that endpoint; the address and model in each snippet follow the current selection.',
    keyLabel: 'Gateway key',
    reveal: 'Reveal key',
    hide: 'Hide key',
    revealFailure: 'Unable to read the key',
    manageKeys: 'Manage keys',
    noKeys: 'No dedicated key yet. Snippets stay a placeholder template until you create one.',
    unauthorizedKeys:
      'No key is authorized for endpoint {{endpoint}}, so snippets never borrow a key from another endpoint.',
    wildcardHint:
      'The wildcard key is enabled: any non-empty string works as a key. Create a dedicated key to tell clients apart, track usage, and revoke access independently.',
    hiddenKeys_one: '{{count}} other key is not authorized for {{endpoint}} and is hidden.',
    hiddenKeys_other: '{{count}} other keys are not authorized for {{endpoint}} and are hidden.',
    codeHint:
      'Model names come from the route aliases or provider models configured for this endpoint; without one, snippets keep the <MODEL_NAME> placeholder.',
    modeTemplate: 'Placeholder template (no secret)',
    modeLive: 'Live config (contains the real key)',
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
        description: 'Use the official openai package with baseURL set to the gateway’s OpenAI Chat endpoint.'
      },
      anthropicSdk: {
        label: 'Anthropic SDK',
        description: 'Use the official @anthropic-ai/sdk with baseURL set to the gateway’s Anthropic endpoint.'
      },
      gemini: {
        label: 'Gemini',
        description:
          'Gemini API key mode: @google/genai points at the gateway through httpOptions.baseUrl.'
      },
      curl: {
        label: 'cURL',
        description:
          'No SDK required — a minimal request shaped for the current endpoint protocol, ideal for a quick connectivity check.'
      }
    }
  },
  connection: {
    baseUrl: 'Public base URL',
    baseUrlHint:
      'Defaults to this console origin. Override it for a reverse-proxy subpath or custom port; snippets and endpoint addresses update together.',
    resetBaseUrl: 'Reset to detected address',
    endpoint: 'Endpoint',
    customTag: 'custom',
    model: 'Request model',
    modelPlaceholder:
      'This endpoint has no route alias or model yet, so snippets keep the <MODEL_NAME> placeholder. Configure one on the Models or Routing page first.',
    routeKind: 'Current route: {{kind}} → {{target}}'
  },
  routeKinds: {
    native: 'native',
    converted: 'converted',
    aggregate: 'aggregate',
    unresolved: 'unrouted'
  },
  blocker: {
    unauthorizedTitle: 'No key for this endpoint',
    unauthorizedBody:
      'None of the existing keys is authorized for endpoint {{endpoint}}. Choose another endpoint or grant permission in key management.',
    noKeysTitle: 'No usable key',
    noKeysBody:
      'The wildcard key is disabled and no dedicated key exists. Snippets are placeholder templates and cannot send requests.'
  },
  test: {
    title: 'Test connection',
    note: 'Sends one real max_tokens=1 request with the current endpoint, model, and revealed key; it is logged and counted in usage.',
    action: 'Test connection',
    running: 'Testing…',
    success: 'Connected (HTTP {{status}}, {{latency}} ms)',
    failure: 'Connection failed: {{message}}',
    noKey: 'No key is authorized for this endpoint, so the connection cannot be tested.',
    requiresKey: 'Reveal the key first, then test with that same key and a low token count.',
    requiresModel: 'Choose a concrete model before testing the connection.'
  },
  endpoints: {
    title: 'Endpoint addresses',
    description:
      'Built-in and custom endpoints are listed here; keys are authorized per endpoint through allowedEndpoints.',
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
    hint: 'For a remote deployment, override the public address above; a key only works on the endpoints it is authorized for.'
  },
  protocols: {
    anthropic: 'Anthropic Messages',
    'openai-chat': 'OpenAI Chat Completions',
    'openai-responses': 'OpenAI Responses',
    'openai-auto': 'OpenAI Chat · Responses',
    gemini: 'Native Gemini'
  }
}
