export default {
  title: 'Providers',
  description: 'Manage upstream model services, API keys and balances.',
  emptyState: 'No providers yet. Click "Add provider" to get started.',
  emptyStateSub: 'Click the button above to add your first provider.',
  emptyFiltered: 'No providers match the current filters.',
  groupCount: '{{count}} providers',
  filters: {
    searchPlaceholder: 'Search by name, ID, or Base URL',
    typeAll: 'All types'
  },
  list: {
    sortLabel: 'Sort providers',
    sortUsage: 'By usage',
    sortName: 'By name',
    requests7d: '{{count}} requests in the last 7 days',
    testOk: 'Last connection test succeeded',
    testFailed: 'Last connection test failed',
    untested: 'Not tested yet'
  },
  table: {
    status: 'Status',
    name: 'Name',
    type: 'Type',
    baseUrl: 'Base URL',
    models: 'Models',
    defaultModel: 'Default model',
    requests7d: 'Requests (7d)',
    viewDetail: 'View details'
  },
  status: {
    ready: 'Ready',
    needsDefault: 'Needs default model'
  },
  toast: {
    createSuccess: 'Provider added: {{name}}',
    updateSuccess: 'Provider updated: {{name}}',
    testSuccess: 'Connection test succeeded.',
    testSuccessDesc: 'HTTP {{status}} · {{duration}} elapsed',
    testFailure: 'Connection test failed: {{message}}',
    loadFailure: 'Failed to load config: {{message}}',
    deleteSuccess: 'Provider removed: {{name}}',
    deleteFailure: 'Failed to remove provider: {{message}}'
  },
  actions: {
    add: 'Add provider',
    refresh: 'Refresh',
    refreshing: 'Refreshing...',
    edit: 'Edit',
    delete: 'Delete',
    test: 'Test connection'
  },
  testDialog: {
    title: 'Connection Test Options',
    subtitle: 'Test request for {{name}}',
    description: 'Some Claude-compatible providers expect additional headers before accepting diagnostic calls. Select the headers to include; leave unchecked to send none.',
    headerValue: 'Header value: {{value}}',
    presetLabel: 'Simulate Claude Code request (recommended)',
    presetDescription: 'Adds the headers Claude CLI normally sends (anthropic-beta, x-app, user-agent, etc.) for maximum compatibility.',
    presetPreviewSummary: 'Show headers that will be attached',
    preservedInfo: 'Headers below are always included from the saved configuration:',
    cancel: 'Cancel',
    primary: 'Run Test',
    options: {
      beta: {
        label: '`anthropic-beta` header',
        description: 'Enables Claude Code experimental capabilities like fine-grained tool streaming. Services such as fox code_cc typically require it.'
      },
      browser: {
        label: '`anthropic-dangerous-direct-browser-access` header',
        description: 'Marks the request as coming from a trusted client. Claude Code includes this header by default.'
      },
      xApp: {
        label: '`x-app` header',
        description: 'Identifies the client as Claude CLI (cli).'
      },
      userAgent: {
        label: '`user-agent` header',
        description: 'Imitates the Claude CLI user agent string.'
      },
      accept: {
        label: '`accept` header',
        description: 'Declares JSON as the expected response format.'
      },
      acceptLanguage: {
        label: '`accept-language` header',
        description: 'Provides language information for providers that require it.'
      },
      secFetchMode: {
        label: '`sec-fetch-mode` header',
        description: 'Matches browser/CLI fetch metadata.'
      },
      acceptEncoding: {
        label: '`accept-encoding` header',
        description: 'Allows gzip/deflate compressed responses.'
      },
      stainlessHelper: {
        label: '`x-stainless-helper-method` header',
        description: 'Indicates the Claude CLI stream helper.'
      },
      stainlessRetry: {
        label: '`x-stainless-retry-count` header',
        description: 'Carries Claude CLI retry metadata.'
      },
      stainlessTimeout: {
        label: '`x-stainless-timeout` header',
        description: 'Specifies the CLI timeout window in seconds.'
      },
      stainlessLang: {
        label: '`x-stainless-lang` header',
        description: 'Reports the implementation language (js).'
      },
      stainlessPackage: {
        label: '`x-stainless-package-version` header',
        description: 'Provides the Claude CLI package version.'
      },
      stainlessOs: {
        label: '`x-stainless-os` header',
        description: 'Reports the operating system of the caller.'
      },
      stainlessArch: {
        label: '`x-stainless-arch` header',
        description: 'Reports the CPU architecture of the caller.'
      },
      stainlessRuntime: {
        label: '`x-stainless-runtime` header',
        description: 'Specifies the runtime environment (e.g. node).'
      },
      stainlessRuntimeVersion: {
        label: '`x-stainless-runtime-version` header',
        description: 'Specifies the runtime version number.'
      }
    }
  },
  noModelDialog: {
    title: 'No Model Configured',
    subtitle: 'Provider “{{name}}” has no model available for testing',
    description: 'The connection test needs a target model before it can call the upstream API. Add at least one model or set a default model first.',
    hint: 'Pass-through mode is still supported for real requests or route mappings, but the diagnostic test cannot guess the upstream model ID.',
    primary: 'Configure models'
  },
  card: {
    baseUrl: 'Base URL',
    defaultModelLabel: 'Default model',
    defaultModel: 'Default model: {{model}}',
    noDefault: 'No default model',
    modelsTitle: 'Supported models',
    noModels: 'No models configured yet.',
    authMode: 'Auth mode',
    modelCount: '{{count}} models',
    passthrough: 'Pass-through',
    statModels: 'Models',
    statRequests24h: '24h requests',
    statAvgLatency: 'Avg latency',
    routeCount_one: 'Referenced by {{count}} route rule',
    routeCount_other: 'Referenced by {{count}} route rules',
    health: { ok: 'Healthy', fail: 'Error', untested: 'Untested' }
  },
  aggregate: {
    typeLabel: 'Aggregate',
    card: {
      statAggregateModels: 'Aggregated',
      statMembers: 'Member backends',
      allHealthy: 'All member backends healthy',
      coolingBadge: 'Degraded · retries in {{minutes}} min',
      degradedBadge_one: '{{count}} consecutive failure',
      degradedBadge_other: '{{count}} consecutive failures',
      noMembers: 'No aggregated models yet'
    },
    drawer: {
      explainerTitle: 'About aggregate providers',
      explainerBody: 'An aggregate provider has no upstream URL or key of its own. Each of its aggregated models is a virtual model name mapped to an ordered set of real backends (across providers and model names). Requests try members in order: after consecutive failures the gateway switches to lower-priority backends and recovers automatically once the cooldown expires.',
      stepTitle: 'Aggregated models',
      modelsDescription: 'Each aggregated model is a virtual name exposed to clients, backed by an ordered list of real member backends.',
      modelIdLabel: 'Aggregated model ID',
      modelIdPlaceholder: 'e.g. glm-5.1',
      modelIdHint: 'The model name clients send; route rules may target aggregateProvider:modelId directly.',
      membersTitle: 'Member backends (by priority)',
      memberTarget: 'Member backend',
      memberPlaceholder: 'Pick providerId:modelId',
      memberEmptyHint: 'No members yet. Pick at least one real backend model below.',
      memberHint: 'Drag the handle to reorder (tried top-down); you can also type providerId:* for the same-named model on a provider.',
      addMember: 'Add member',
      primaryBadge: 'Primary',
      failoverTitle: 'Failover policy (advanced)',
      consecutiveFailures: 'Consecutive-failure threshold',
      consecutiveFailuresHint: 'Default 3',
      cooldownSeconds: 'Cooldown (seconds)',
      cooldownSecondsHint: 'Default 900',
      failureWindowSeconds: 'Failure window (seconds)',
      failureWindowSecondsHint: 'Default 600',
      triggerStatusCodes: 'Status codes that trigger failover',
      triggerStatusCodesHint: 'Default 429, 5xx; transport errors always trigger',
      defaultsHint: 'Leave empty to use defaults. For exhausted daily quotas, raise the cooldown (up to 86400s = 24h).',
      noModelsTitle: 'No aggregated models yet',
      noModelsHint: 'Add an aggregated model (e.g. glm-5.1), then pick its member backends.',
      summaryMembers: 'Member backends',
      checkMembers: 'Every aggregated model needs at least one member backend.',
      checkPriority: 'Member order is the failover priority — primary on top.',
      checkFailover: 'Tune the failure threshold and cooldown as needed.'
    },
    errors: {
      memberRequired: 'Each aggregated model needs at least one member backend',
      memberInvalid: 'Member format must be providerId:modelId',
      memberDangling: 'Member references a missing provider: {{provider}}',
      memberNested: 'Member must not point at an aggregate provider: {{provider}}',
      memberDuplicate: 'Duplicate member backend: {{target}}',
      failoverInvalid: 'Failover values out of range (threshold ≥1, cooldown 1-86400s, window ≥1s)',
      triggerCodesInvalid: 'Invalid status-code tokens (use 1xx-5xx classes or 100-599 codes, comma-separated)'
    },
    simulator: {
      candidatesTitle: 'Failover candidates (by priority)',
      primaryBadge: 'Primary'
    }
  },
  drawer: {
    quickStart: 'Quick setup',
    description: 'Configure base settings and model list.',
    formSummary: 'Current draft',
    modelsDescription: 'Maintain supported models.',
    defaultHint: 'Current default model: {{model}}',
    sections: {
      type: 'Choose provider type',
      basic: 'Basic information',
      auth: 'Authentication',
      checklist: 'Pre-flight checks'
    },
    steps: {
      basics: 'Basics & Auth',
      modelsVerify: 'Models & Verify',
      aggregateModels: 'Aggregated Models'
    },
    hints: {
      type: 'Start from a provider template to prefill the recommended Base URL.',
      typeVendorPinned: 'Vendor type from preset creation; switching to a protocol template drops it.',
      basic: 'The ID is used by routing rules; the display name is used in the UI.',
      checkAuth: 'Make sure the key matches the selected auth header mode.',
      checkModels: 'Add models if you want route suggestions and a default model.',
      advancedTitle: 'About advanced mode',
      advancedBody: 'Advanced mode lets you manage display names and model aliases separately. Keep the default sync if you only need a fast integration.'
    },
    fields: {
      id: 'Provider ID',
      idPlaceholder: 'e.g. openai',
      label: 'Display name',
      labelPlaceholder: 'e.g. OpenAI Official',
      baseUrl: 'Base URL',
      baseUrlPrimary: 'Primary endpoint URL',
      baseUrlPlaceholder: 'https://api.example.com/v1',
      apiKey: 'API Key (optional)',
      apiKeyPlaceholder: 'Leave blank to read from environment',
      apiKeyConfiguredPlaceholder: 'Configured — leave blank to keep',
      apiKeyConfiguredHint: 'A key is stored. Leave blank to keep it, or type a new value to replace it.',
      apiKeyClear: 'Clear key',
      apiKeyWillClear: 'Saving will remove the stored key',
      apiKeyClearedPlaceholder: 'The stored key will be removed on save',
      authMode: 'Authentication mode',
      authModeHint: 'Select the API authentication method and fill in the corresponding key.',
      authModeApiKey: 'X-API-Key',
      authModeProviderDefault: 'Provider default',
      authModeAuthToken: 'Authorization: Bearer',
      authModeXAuthToken: 'X-Auth-Token',
      authModeXGoogApiKey: 'x-goog-api-key',
      nonStreamViaStream: 'Send non-stream requests upstream as streams',
      nonStreamViaStreamHint: 'Only applies when the client request is non-streaming. The gateway sends a streaming upstream request, reads the full SSE response, then returns JSON once.',
      useAbsoluteUrl: 'Use absolute URL',
      useAbsoluteUrlHint: 'When on, the Base URL is used verbatim as the upstream URL; the gateway will not append any suffix (e.g. /v1/messages, /v1/chat/completions). Use this for providers that expose a fully-qualified endpoint. The protocol (request body format) is still determined by the provider type and is unaffected.',
      streamUsage: 'Request usage stats on streams (default off)',
      streamUsageHint: '⚠️ Compatibility risk: when on, the gateway sends the stream_options.include_usage parameter upstream. Some OpenAI-compatible model services do not recognize it and may return errors or empty streams. Off by default; if requests start failing after enabling, turn this off. Most upstreams already return usage on their own and do not need this.',
      promptCacheKey: 'Inject a stable prompt cache key (default off)',
      promptCacheKeyHint: 'When on, Responses requests without their own prompt_cache_key get a hashed, stable key derived from the downstream API key, provider, model and upstream credential. Enable only when the upstream supports the field; compatible services that do not may reject it. A client-supplied key is never overridden.',
      models: 'Model configuration',
      showAdvanced: 'Show advanced options',
      hideAdvanced: 'Hide advanced options',
      advancedOptions: 'Advanced options',
      addModel: 'Add model',
      modelId: 'Model ID',
      modelIdPlaceholder: 'e.g. claude-sonnet-4-5-20250929',
      modelLabel: 'Display name (optional)',
      modelLabelPlaceholder: 'e.g. GPT-4 Flagship',
      modelNonStreamViaStream: 'Non-stream via stream',
      modelNonStreamViaStreamInherit: 'Use provider default',
      modelNonStreamViaStreamEnabled: 'Enabled',
      modelNonStreamViaStreamDisabled: 'Disabled',
      setDefault: 'Set as default',
      removeModel: 'Remove model',
      rpmLimitSection: 'RPM rate limit (queue & hold)',
      rpmLimitHint: 'Once the per-minute request cap is reached, new requests are held in a gateway queue until a slot frees up, avoiding upstream 429s and client retry storms; requests held past the max wait are rejected with 429 + Retry-After. Leave both empty to disable limiting.',
      rpmLimit: 'Requests per minute (RPM)',
      rpmLimitPlaceholder: 'e.g. 60',
      rpmMaxWaitSeconds: 'Max wait (seconds)',
      rpmMaxWaitPlaceholder: 'Default 30',
      extraHeaders: 'Custom request headers',
      extraHeadersHint: 'Appended to upstream requests for this provider and override any same-named headers sent by the client. Authentication headers (Authorization, x-api-key, etc.) are set by the gateway from the API key and cannot be overridden here.',
      addHeader: 'Add header',
      headerName: 'Name',
      headerValue: 'Value',
      headerNamePlaceholder: 'e.g. X-App-Id',
      headerValuePlaceholder: 'e.g. my-app',
      headerValueConfiguredPlaceholder: 'Configured — leave blank to keep',
      removeHeader: 'Remove header'
    },
    probe: {
      button: 'Probe models',
      needsBaseUrl: 'Fill in the Base URL first',
      title: 'Probe available models',
      subtitle: 'Fetch the model list from "{{name}}" upstream and import your selection.',
      loading: 'Probing the upstream for models…',
      failedTitle: 'Probe failed',
      failedHint: 'This provider may not expose a model-list endpoint — add models manually instead.',
      failedFallback: 'The upstream did not return a usable model list',
      searchPlaceholder: 'Search model ID or name',
      totalCount_one: '{{count}} model',
      totalCount_other: '{{count}} models',
      selectAll: 'Select all',
      clearSelection: 'Clear',
      selectedCount_one: '{{count}} selected',
      selectedCount_other: '{{count}} selected',
      emptyResult: 'No matching models',
      imported: 'Imported',
      importAction_one: 'Import {{count}} model',
      importAction_other: 'Import {{count}} models',
      importSuccess_one: 'Imported {{count}} model',
      importSuccess_other: 'Imported {{count}} models'
    },
    errors: {
      idRequired: 'Provider ID is required',
      idDuplicate: 'Provider ID already exists',
      baseUrlInvalid: 'Invalid Base URL',
      modelsRequired: 'Configure at least one model',
      modelInvalid: 'Model IDs must be unique and non-empty',
      defaultInvalid: 'Default model must exist in the list',
      headerNameInvalid: 'Header names may only contain letters, digits, and - _ . * + characters (no spaces or colons)',
      headerNameDuplicate: 'Each header name must be unique',
      rpmLimitInvalid: 'RPM limit must be an integer between 1 and 1000000',
      rpmMaxWaitInvalid: 'Max wait must be an integer between 1 and 3600 seconds'
    },
    toast: {
      saveFailure: 'Save failed: {{message}}'
    },
    noModelsTitle: 'Pass-through Mode Enabled',
    noModelsHint: 'No models are defined. This provider will run in pass-through mode—map routes in model routing or specify models directly in requests.',
    routeExample: 'Route Mapping Example:'
  },
  endpoints: {
    title: 'Extra protocol endpoints',
    hint: 'Supplement the primary endpoint above with additional protocol surfaces for the same upstream (they share the keys below). Requests whose protocol matches one of these are forwarded natively; others fall back to the primary endpoint with cross-protocol conversion.',
    add: 'Add endpoint',
    id: 'Endpoint ID',
    idPlaceholder: 'e.g. openai-surface',
    protocol: 'Protocol',
    baseUrl: 'Endpoint Base URL',
    baseUrlPlaceholder: 'https://api.example.com/v1',
    label: 'Note',
    labelPlaceholder: 'Note (optional)',
    empty: 'Only the primary endpoint is used. Add one to expose more protocol surfaces.',
    errors: {
      idRequired: 'Endpoint ID is required',
      idDuplicate: 'Endpoint IDs must be unique',
      baseUrlInvalid: 'Endpoint Base URL must be a valid http(s) URL'
    }
  },
  keys: {
    title: 'Named keys',
    hint: 'Keep several keys for the same provider; the “active” one authenticates every upstream request. Named keys take precedence over the basic API key above.',
    add: 'Add key',
    active: 'Active',
    id: 'Key ID',
    idPlaceholder: 'e.g. main',
    label: 'Note',
    labelPlaceholder: 'Note (optional)',
    value: 'Key value',
    valuePlaceholder: 'sk-...',
    valueConfiguredPlaceholder: 'Configured — leave blank to keep',
    configuredHint: 'This key is stored. Leave blank to keep it, or type a new value to replace it.',
    reveal: 'Show key',
    hide: 'Hide key',
    empty: 'No named keys — the basic API key above is used.',
    errors: {
      idRequired: 'Key ID is required',
      idDuplicate: 'Key IDs must be unique',
      valueRequired: 'Key value is required'
    }
  },
  balance: {
    title: 'Balance',
    hint: 'Some providers expose a balance endpoint. Pick an adapter (saved with the config) and refresh manually; snapshots live in gateway runtime state and are lost on restart.',
    adapter: 'Balance adapter',
    adapterNone: 'Do not query',
    refresh: 'Refresh balance',
    refreshing: 'Refreshing…',
    refreshSuccess: 'Balance refreshed',
    refreshFailure: 'Balance refresh failed: {{message}}',
    unsavedAdapter: 'Save the adapter change before refreshing',
    noAdapter: 'No balance adapter configured',
    neverRefreshed: 'Never refreshed',
    snapshotLabel: 'Latest snapshot',
    fetchedAt: 'Fetched {{time}}',
    rawTitle: 'Raw response',
    displayEmpty: 'Could not parse the balance (see raw data)'
  },
  masterDetail: {
    emptyDetailTitle: 'Select a provider',
    emptyDetailHint: 'Pick a provider from the rail to view and edit it, or click "Add provider" above.',
    backToList: 'Back to list',
    modelsMeta_one: '{{count}} model',
    modelsMeta_other: '{{count}} models',
    keysMeta_one: '{{count}} key',
    keysMeta_other: '{{count}} keys',
    singleKeyMeta: 'API key configured',
    noKeysMeta: 'no keys',
    dirtyHint: 'Unsaved changes',
    save: 'Save changes',
    discard: 'Discard changes',
    unsavedTitle: 'Discard unsaved changes?',
    unsavedBody: 'The detail panel has unsaved changes that will be lost when you switch away.',
    unsavedConfirm: 'Discard and leave',
    testOkShort: 'Connected',
    testFailedShort: 'Test failed',
    testBadgeHint: 'Result of the connection test (current credentials and network); not proof of sustained availability, and not real-request observation.',
    authNotRequired: 'Aggregate — no upstream auth',
    observationSuccess_one: '{{count}} request in 7d',
    observationSuccess_other: '{{count}} requests in 7d',
    observationFailure_one: 'Failures in 7d · {{count}} request',
    observationFailure_other: 'Failures in 7d · {{count}} requests',
    observationUnknown: 'No request samples',
    observationHint: 'From real forwarded requests over the last 7 days; configured keys and connection tests are not proof of sustained availability.',
    moreActions: 'More actions'
  },
  profile: {
    edit: 'Edit',
    cancelEdit: 'Stop editing',
    editingTag: 'Editing',
    connection: 'Connection',
    primaryEndpoint: 'Primary',
    protocolEndpoint: 'Endpoint',
    advanced: 'Advanced',
    namedKeys_one: '{{count}} named key · active: {{id}}',
    namedKeys_other: '{{count}} named keys · active: {{id}}',
    singleKey: 'API key set',
    noKey: 'no key configured',
    rpmWait: 'queue up to {{seconds}}s',
    headers_one: '{{count}} custom header',
    headers_other: '{{count}} custom headers',
    defaultIs: 'Default: {{model}}',
    defaultTag: 'Default',
    noModelsHint: 'No models yet. Click "Edit" to add some, or probe the upstream list.',
    copy: 'Copy',
    typeFootnote: 'Vendor type: {{type}}',
    trafficObservation: 'Real-request observation',
    observationNote: 'Actual forwarded traffic only; a connection test proves one attempt, not sustained availability.'
  },
  presets: {
    title: 'Add provider',
    description: 'Start from a preset template, or configure manually.',
    template: 'Template',
    templatePlaceholder: 'Pick a template or configure manually',
    groupPresets: 'Preset templates',
    groupManual: 'Manual setup',
    manualOpenAiCompatible: 'OpenAI compatible',
    manualOpenAiResponsesCompatible: 'OpenAI Responses',
    manualAnthropicCompatible: 'Anthropic compatible',
    manualGeminiNative: 'Gemini native',
    geminiNotice: 'The Gemini endpoint only supports native passthrough (generateContent / streamGenerateContent / countTokens). It never converts to or from Anthropic/OpenAI, and aggregate providers cannot be routing targets.',
    noModelProbeNote: 'This service has no model-list endpoint; fill in models manually after creation.',
    endpointsHint: 'This vendor also serves the protocol endpoints below (keys shared with the primary). They are saved with the provider and can be edited.',
    endpointBaseUrl: '{{protocol}} endpoint base URL',
    createAction: 'Create',
    catalog: {
      'openai': 'OpenAI official platform; Claude Code connects through the Responses API, and OpenAI Chat/Responses clients are supported natively.',
      'opencode-zen': 'Anthropic-compatible endpoint with curated models for coding agents (often includes a free tier).',
      'volcano-coding': 'Volcano Ark Coding plan, Anthropic-compatible endpoint.',
      'zhipu': 'Zhipu open platform, Anthropic-compatible endpoint.',
      'aliyun-bailian': 'Alibaba Cloud Bailian, Anthropic-compatible endpoint; no model-list API, fill models manually.',
      'kimi': 'Moonshot AI open platform, OpenAI-compatible endpoint with balance query.',
      'deepseek': 'DeepSeek open platform, OpenAI-compatible endpoint with balance query.',
      'siliconflow': 'SiliconFlow aggregation platform, OpenAI-compatible endpoint with balance query.',
      'openrouter': 'OpenRouter aggregation platform, OpenAI-compatible endpoint with quota query.'
    }
  },
  confirm: {
    delete: 'Remove provider “{{name}}”?',
    deleteImpact_one: 'This will also clean up {{count}} routing rule that references this provider.',
    deleteImpact_other: 'This will also clean up {{count}} routing rules that reference this provider.',
    deleteDefaultsImpact_one: 'This will also clear {{count}} default forwarding target that points at it.',
    deleteDefaultsImpact_other: 'This will also clear {{count}} default forwarding targets that point at it.',
    deleteAggregateImpact_one: 'This will also remove it from {{count}} aggregate-model member chain.',
    deleteAggregateImpact_other: 'This will also remove it from {{count}} aggregate-model member chains.'
  }
}
