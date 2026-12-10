import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import {
  AlertTriangle,
  Check,
  Copy,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  PlugZap,
  RotateCcw
} from 'lucide-react'
import { PageToolbar } from '@/components/PageToolbar'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { useApiQuery } from '@/hooks/useApiQuery'
import { useAppMutation } from '@/hooks/useAppMutation'
import { usePersistentState } from '@/hooks/usePersistentState'
import { toApiError } from '@/services/api'
import { apiKeysApi, type RevealApiKeyResponse } from '@/services/apiKeys'
import { gatewayApi } from '@/services/gateway'
import { queryKeys } from '@/services/queryKeys'
import { storageKeys } from '@/services/storageKeys'
import type { ApiKeySummary } from '@/types/apiKeys'
import type {
  ConfigInfoResponse,
  CustomEndpointConfig,
  EndpointRoutingConfig,
  GatewayConfig,
  GatewayEndpoint,
  ProviderConfig
} from '@/types/providers'
import { copyToClipboard } from '@/utils/clipboard'

type ClientId =
  | 'claude-code'
  | 'codex'
  | 'openai-sdk'
  | 'anthropic-sdk'
  | 'gemini'
  | 'curl'

/** Wire protocol a gateway path speaks. `openai-auto` accepts both OpenAI
 * dialects on the same base URL. */
type PathProtocol = 'anthropic' | 'openai-chat' | 'openai-responses' | 'openai-auto' | 'gemini'
/** Concrete protocol a snippet actually sends. */
type EffectiveProtocol = Exclude<PathProtocol, 'openai-auto'>
/** Route lookup family: Chat Completions and Responses share `openai` routes. */
type RouteFamily = 'anthropic' | 'openai' | 'gemini'
type RouteKind = 'native' | 'converted' | 'aggregate' | 'unresolved'

interface ClientDefinition {
  id: ClientId
  labelKey: string
  descriptionKey: string
}

const CLIENTS: ClientDefinition[] = [
  {
    id: 'claude-code',
    labelKey: 'access.snippets.clients.claudeCode.label',
    descriptionKey: 'access.snippets.clients.claudeCode.description'
  },
  {
    id: 'codex',
    labelKey: 'access.snippets.clients.codex.label',
    descriptionKey: 'access.snippets.clients.codex.description'
  },
  {
    id: 'openai-sdk',
    labelKey: 'access.snippets.clients.openaiSdk.label',
    descriptionKey: 'access.snippets.clients.openaiSdk.description'
  },
  {
    id: 'anthropic-sdk',
    labelKey: 'access.snippets.clients.anthropicSdk.label',
    descriptionKey: 'access.snippets.clients.anthropicSdk.description'
  },
  {
    id: 'gemini',
    labelKey: 'access.snippets.clients.gemini.label',
    descriptionKey: 'access.snippets.clients.gemini.description'
  },
  {
    id: 'curl',
    labelKey: 'access.snippets.clients.curl.label',
    descriptionKey: 'access.snippets.clients.curl.description'
  }
]

const KEY_PLACEHOLDER = '<YOUR_GATEWAY_KEY>'
const MODEL_PLACEHOLDER = '<MODEL_NAME>'

interface SnippetBlock {
  id: string
  language: string
  code: string
}

interface AccessPath {
  path: string
  protocol: PathProtocol
}

interface AccessEndpoint {
  id: string
  label?: string
  labelKey?: string
  source: 'builtin' | 'custom'
  paths: AccessPath[]
}

interface ModelOption {
  value: string
  target: string | null
  kind: RouteKind
}

interface TestState {
  status: 'idle' | 'running' | 'ok' | 'error'
  message?: string
  latencyMs?: number
  httpStatus?: number
}

/**
 * The console is normally served by the gateway itself, so its origin is the
 * address clients should use. Under the Vite dev server the UI runs on :5173
 * while only `/api` and `/v1` are proxied — the proxy endpoints (`/anthropic`,
 * `/openai`, `/gemini`) live on the gateway, so snippets must not inherit the
 * dev-server port.
 */
function resolveGatewayOrigin(): string {
  if (typeof window === 'undefined') return 'http://127.0.0.1:4100'
  if (import.meta.env.DEV) return 'http://127.0.0.1:4100'
  return window.location.origin
}

function normalizeBaseUrl(value: string): string {
  return value.trim().replace(/\/+$/, '')
}

function joinUrl(base: string, path: string): string {
  if (!path) return base
  return `${base}${path.startsWith('/') ? path : `/${path}`}`
}

/** OpenAI SDKs and Codex append `/chat/completions` or `/responses` to the
 * base URL, so a custom endpoint path needs the gateway's `/v1` prefix. */
function openAiApiBase(base: string): string {
  return /\/v1$/.test(base) ? base : `${base}/v1`
}

function normalizePathProtocol(value: string | undefined): PathProtocol {
  switch (value) {
    case 'anthropic':
      return 'anthropic'
    case 'openai-responses':
      return 'openai-responses'
    case 'openai-auto':
      return 'openai-auto'
    case 'gemini':
      return 'gemini'
    default:
      return 'openai-chat'
  }
}

function endpointPaths(endpoint: CustomEndpointConfig): AccessPath[] {
  const rows = endpoint.paths?.length
    ? endpoint.paths
    : endpoint.path && endpoint.protocol
      ? [{ path: endpoint.path, protocol: endpoint.protocol }]
      : []
  return rows.map((row) => ({
    path: row.path,
    protocol: normalizePathProtocol(row.protocol)
  }))
}

function buildEndpoints(config: GatewayConfig | undefined): AccessEndpoint[] {
  const endpoints: AccessEndpoint[] = [
    {
      id: 'anthropic',
      labelKey: 'access.endpoints.anthropic.label',
      source: 'builtin',
      paths: [{ path: '/anthropic', protocol: 'anthropic' }]
    },
    {
      id: 'openai',
      labelKey: 'access.endpoints.openai.label',
      source: 'builtin',
      paths: [{ path: '/openai/v1', protocol: 'openai-auto' }]
    },
    {
      id: 'gemini',
      labelKey: 'access.endpoints.gemini.label',
      source: 'builtin',
      paths: [{ path: '/gemini', protocol: 'gemini' }]
    }
  ]

  for (const endpoint of config?.customEndpoints ?? []) {
    if (endpoint.enabled === false) continue
    const paths = endpointPaths(endpoint)
    if (!paths.length) continue
    endpoints.push({
      id: endpoint.id,
      label: endpoint.label || endpoint.id,
      source: 'custom',
      paths
    })
  }

  return endpoints
}

function clientSupports(path: AccessPath, client: ClientId): boolean {
  switch (client) {
    case 'claude-code':
    case 'anthropic-sdk':
      return path.protocol === 'anthropic'
    case 'codex':
      return path.protocol === 'openai-auto' || path.protocol === 'openai-responses'
    case 'openai-sdk':
      return path.protocol === 'openai-auto' || path.protocol === 'openai-chat'
    case 'gemini':
      return path.protocol === 'gemini'
    case 'curl':
      return true
  }
}

function selectClientPath(endpoint: AccessEndpoint, client: ClientId): AccessPath | null {
  return endpoint.paths.find((path) => clientSupports(path, client)) ?? null
}

function clientProtocol(client: ClientId, path: AccessPath): EffectiveProtocol {
  if (client === 'anthropic-sdk' || client === 'claude-code') return 'anthropic'
  if (client === 'codex') return 'openai-responses'
  if (client === 'openai-sdk') return 'openai-chat'
  if (client === 'gemini') return 'gemini'
  return path.protocol === 'openai-auto' ? 'openai-chat' : path.protocol
}

function snippetBase(
  connectionBase: string,
  path: AccessPath,
  protocol: EffectiveProtocol
): string {
  const base = joinUrl(connectionBase, path.path)
  return protocol === 'openai-chat' || protocol === 'openai-responses'
    ? openAiApiBase(base)
    : base
}

function routeFamily(protocol: EffectiveProtocol): RouteFamily {
  if (protocol === 'anthropic') return 'anthropic'
  if (protocol === 'gemini') return 'gemini'
  return 'openai'
}

function providerSpeaks(provider: ProviderConfig, protocol: EffectiveProtocol): boolean {
  if (provider.type === 'aggregate') return false
  const endpointProtocols = new Set(
    (provider.endpoints ?? []).map((endpoint) =>
      endpoint.protocol === 'openai' ? 'openai-chat' : endpoint.protocol
    )
  )
  if (endpointProtocols.has(protocol)) return true
  switch (protocol) {
    case 'anthropic':
      return provider.type === 'anthropic'
    case 'gemini':
      return provider.type === 'gemini'
    case 'openai-responses':
      return provider.type === 'openai-responses'
    case 'openai-chat':
      return (
        provider.type === 'openai' ||
        provider.type === 'deepseek' ||
        provider.type === 'kimi' ||
        provider.type === 'huawei' ||
        provider.type === 'custom'
      )
  }
}

function splitTarget(target: string): { providerId?: string; model?: string } {
  const separator = target.indexOf(':')
  if (separator < 0) return { model: target }
  return {
    providerId: target.slice(0, separator),
    model: target.slice(separator + 1)
  }
}

function findTargetProvider(
  config: GatewayConfig | undefined,
  target: string
): ProviderConfig | undefined {
  const providers = config?.providers ?? []
  const { providerId, model } = splitTarget(target)
  if (providerId) {
    const provider = providers.find((entry) => entry.id === providerId)
    if (provider) return provider
  }
  if (!model) return undefined
  return providers.find(
    (provider) =>
      provider.defaultModel === model ||
      (provider.models ?? []).some((entry) => entry.id === model)
  )
}

function classifyRoute(
  config: GatewayConfig | undefined,
  target: string | null,
  protocol: EffectiveProtocol
): RouteKind {
  if (!target) return 'unresolved'
  const provider = findTargetProvider(config, target)
  if (!provider) return 'unresolved'
  if (provider.type === 'aggregate') return 'aggregate'
  return providerSpeaks(provider, protocol) ? 'native' : 'converted'
}

function routingForEndpoint(
  config: GatewayConfig | undefined,
  endpoint: AccessEndpoint
): EndpointRoutingConfig | undefined {
  if (endpoint.source === 'builtin') {
    return config?.endpointRouting?.[endpoint.id as GatewayEndpoint]
  }
  return config?.customEndpoints?.find((entry) => entry.id === endpoint.id)?.routing
}

function resolveRouteTarget(
  config: GatewayConfig | undefined,
  routing: EndpointRoutingConfig | undefined,
  family: RouteFamily,
  model: string
): string | undefined {
  return (
    routing?.modelRoutesByProtocol?.[family]?.[model] ??
    routing?.modelRoutes?.[model] ??
    config?.modelRoutes?.[model]
  )
}

function buildModelOptions(
  config: GatewayConfig | undefined,
  routing: EndpointRoutingConfig | undefined,
  family: RouteFamily,
  protocol: EffectiveProtocol
): ModelOption[] {
  const options = new Map<string, ModelOption>()
  const add = (value: string, target: string | null) => {
    const trimmed = value.trim()
    if (!trimmed || options.has(trimmed)) return
    options.set(trimmed, {
      value: trimmed,
      target,
      kind: classifyRoute(config, target, protocol)
    })
  }

  const aliases = new Set([
    ...Object.keys(config?.modelRoutes ?? {}),
    ...Object.keys(routing?.modelRoutes ?? {}),
    ...Object.keys(routing?.modelRoutesByProtocol?.[family] ?? {})
  ])
  for (const alias of aliases) {
    add(alias, resolveRouteTarget(config, routing, family, alias) ?? null)
  }

  for (const provider of config?.providers ?? []) {
    for (const model of provider.models ?? []) {
      add(model.id, `${provider.id}:${model.id}`)
    }
    if (provider.defaultModel) {
      add(provider.defaultModel, `${provider.id}:${provider.defaultModel}`)
    }
  }

  return [...options.values()].filter((option) => {
    // A route alias pointing at a missing provider cannot serve traffic.
    if (option.kind === 'unresolved') return false
    // Gemini ingress only forwards natively; conversion to non-Gemini
    // providers is rejected by routing, so never offer it as runnable.
    if (family === 'gemini' && option.kind !== 'native') return false
    return true
  })
}

function buildClientSnippets(
  client: ClientId,
  base: string,
  protocol: EffectiveProtocol,
  model: string,
  keyValue: string
): SnippetBlock[] {
  const envBlock = (id: string, label: string): SnippetBlock => ({
    id,
    language: 'bash',
    code: [`# ${label}`, `export CC_GW_API_KEY="${keyValue}"`].join('\n')
  })

  switch (client) {
    case 'claude-code':
      return [
        {
          id: 'claude-code-env',
          language: 'bash',
          code: [
            '# 写入 ~/.zshrc 或 ~/.bashrc 后重开终端',
            `export ANTHROPIC_BASE_URL="${base}"`,
            `export ANTHROPIC_API_KEY="${keyValue}"`,
            '',
            `claude --model "${model}" "你好，请简短回应"`
          ].join('\n')
        }
      ]
    case 'codex':
      return [
        {
          id: 'codex-config',
          language: 'toml',
          code: [
            '# ~/.codex/config.toml',
            `model = "${model}"`,
            'model_provider = "cc_gw"',
            'disable_response_storage = true',
            '',
            '[model_providers.cc_gw]',
            'name = "cc_gw"',
            `base_url = "${base}"`,
            'wire_api = "responses"',
            'env_key = "CC_GW_API_KEY"'
          ].join('\n')
        },
        envBlock('codex-env', '~/.zshrc 或 ~/.bashrc')
      ]
    case 'openai-sdk':
      return [
        envBlock('openai-sdk-env', '~/.zshrc 或 ~/.bashrc'),
        {
          id: 'openai-sdk-ts',
          language: 'ts',
          code: [
            "import OpenAI from 'openai'",
            '',
            'const client = new OpenAI({',
            `  baseURL: '${base}',`,
            '  apiKey: process.env.CC_GW_API_KEY',
            '})',
            '',
            'const completion = await client.chat.completions.create({',
            `  model: '${model}',`,
            "  messages: [{ role: 'user', content: '你好' }]",
            '})',
            '',
            "console.log(completion.choices[0]?.message?.content)"
          ].join('\n')
        }
      ]
    case 'anthropic-sdk':
      return [
        envBlock('anthropic-sdk-env', '~/.zshrc 或 ~/.bashrc'),
        {
          id: 'anthropic-sdk-ts',
          language: 'ts',
          code: [
            "import Anthropic from '@anthropic-ai/sdk'",
            '',
            'const client = new Anthropic({',
            `  baseURL: '${base}',`,
            '  apiKey: process.env.CC_GW_API_KEY',
            '})',
            '',
            'const message = await client.messages.create({',
            `  model: '${model}',`,
            '  max_tokens: 1024,',
            "  messages: [{ role: 'user', content: '你好' }]",
            '})',
            '',
            'console.log(message.content)'
          ].join('\n')
        }
      ]
    case 'gemini':
      return [
        {
          id: 'gemini-env',
          language: 'bash',
          code: [
            '# ~/.zshrc 或 ~/.bashrc',
            `export GEMINI_API_KEY="${keyValue}"`,
            `export GOOGLE_GEMINI_BASE_URL="${base}"`
          ].join('\n')
        },
        {
          id: 'gemini-ts',
          language: 'ts',
          code: [
            "import { GoogleGenAI } from '@google/genai'",
            '',
            'const ai = new GoogleGenAI({',
            '  apiKey: process.env.GEMINI_API_KEY,',
            `  httpOptions: { baseUrl: '${base}' }`,
            '})',
            '',
            'const response = await ai.models.generateContent({',
            `  model: '${model}',`,
            "  contents: '你好'",
            '})',
            '',
            'console.log(response.text)'
          ].join('\n')
        }
      ]
    case 'curl':
      return [
        {
          id: 'curl',
          language: 'bash',
          code:
            protocol === 'anthropic'
              ? [
                  `export CC_GW_API_KEY="${keyValue}"`,
                  '',
                  `curl ${base}/v1/messages \\`,
                  '  -H "x-api-key: $CC_GW_API_KEY" \\',
                  '  -H "anthropic-version: 2023-06-01" \\',
                  '  -H "Content-Type: application/json" \\',
                  `  -d '{"model":"${model}","max_tokens":256,"messages":[{"role":"user","content":"你好"}]}'`
                ].join('\n')
              : protocol === 'gemini'
                ? [
                    `export GEMINI_API_KEY="${keyValue}"`,
                    '',
                    `curl "${base}/v1beta/models/${model}:generateContent" \\`,
                    '  -H "x-goog-api-key: $GEMINI_API_KEY" \\',
                    '  -H "Content-Type: application/json" \\',
                    "  -d '{\"contents\":[{\"role\":\"user\",\"parts\":[{\"text\":\"你好\"}]}]}'"
                  ].join('\n')
                : protocol === 'openai-responses'
                  ? [
                      `export CC_GW_API_KEY="${keyValue}"`,
                      '',
                      `curl ${base}/responses \\`,
                      '  -H "Authorization: Bearer $CC_GW_API_KEY" \\',
                      '  -H "Content-Type: application/json" \\',
                      `  -d '{"model":"${model}","input":"你好"}'`
                    ].join('\n')
                  : [
                      `export CC_GW_API_KEY="${keyValue}"`,
                      '',
                      `curl ${base}/chat/completions \\`,
                      '  -H "Authorization: Bearer $CC_GW_API_KEY" \\',
                      '  -H "Content-Type: application/json" \\',
                      `  -d '{"model":"${model}","messages":[{"role":"user","content":"你好"}]}'`
                    ].join('\n')
        }
      ]
  }
}

function testEndpointUrl(
  base: string,
  protocol: EffectiveProtocol,
  model: string
): string {
  switch (protocol) {
    case 'anthropic':
      return `${base}/v1/messages`
    case 'openai-chat':
      return `${base}/chat/completions`
    case 'openai-responses':
      return `${base}/responses`
    case 'gemini':
      return `${base}/v1beta/models/${model.replace(/^models\//, '')}:generateContent`
  }
}

function testRequestBody(protocol: EffectiveProtocol, model: string): unknown {
  switch (protocol) {
    case 'anthropic':
      return {
        model,
        max_tokens: 1,
        messages: [{ role: 'user', content: 'ping' }]
      }
    case 'openai-chat':
      return {
        model,
        max_tokens: 1,
        messages: [{ role: 'user', content: 'ping' }]
      }
    case 'openai-responses':
      return { model, input: 'ping', max_output_tokens: 1 }
    case 'gemini':
      return {
        contents: [{ role: 'user', parts: [{ text: 'ping' }] }],
        generationConfig: { maxOutputTokens: 1 }
      }
  }
}

function SnippetBlockView({
  block,
  copied,
  onCopy
}: {
  block: SnippetBlock
  copied: boolean
  onCopy: (block: SnippetBlock) => void
}) {
  const { t } = useTranslation()

  return (
    <div
      className="overflow-hidden rounded-md border border-border/55 bg-secondary"
      data-testid={`access-snippet-${block.id}`}
    >
      <div className="flex items-center justify-between gap-2 border-b border-border/55 px-3 py-1.5">
        <span className="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
          {block.language}
        </span>
        <Button
          variant="ghost"
          size="sm"
          className="h-6 rounded px-2 text-[11px]"
          onClick={() => onCopy(block)}
          aria-label={t('common.actions.copy')}
          data-testid={`access-copy-${block.id}`}
        >
          {copied ? <Check className="h-3 w-3" aria-hidden="true" /> : <Copy className="h-3 w-3" aria-hidden="true" />}
          {copied ? t('common.actions.copied') : t('common.actions.copy')}
        </Button>
      </div>
      <pre className="overflow-x-auto px-3 py-2.5 font-mono text-[12px] leading-6 text-foreground">
        {/* Snippets embed the runtime address (and an optional revealed key):
            transparent text keeps the layout stable across runs without
            snapshotting ephemeral ports or secrets. */}
        <code className="block min-w-full whitespace-pre" data-visual-volatile="text">
          {block.code}
        </code>
      </pre>
    </div>
  )
}

export default function AccessPage() {
  const { t } = useTranslation()
  const detectedOrigin = resolveGatewayOrigin()

  const [baseUrlOverride, setBaseUrlOverride] = usePersistentState(
    storageKeys.access.baseUrl,
    ''
  )
  const connectionBase = normalizeBaseUrl(baseUrlOverride) || detectedOrigin

  const [client, setClient] = useState<ClientId>('claude-code')
  const [endpointId, setEndpointId] = useState('anthropic')
  const [selectedKeyId, setSelectedKeyId] = useState<string | null>(null)
  const [model, setModel] = useState('')
  const [revealed, setRevealed] = useState<{ keyId: number; value: string } | null>(null)
  const [copied, setCopied] = useState<string | null>(null)
  const [testState, setTestState] = useState<TestState>({ status: 'idle' })

  const keysQuery = useApiQuery<ApiKeySummary[]>(
    queryKeys.apiKeys.all(),
    apiKeysApi.listRequest()
  )
  const configQuery = useApiQuery<ConfigInfoResponse>(
    queryKeys.config.info(),
    gatewayApi.configInfoRequest()
  )
  const config = configQuery.data?.config

  const endpoints = useMemo(() => buildEndpoints(config), [config])
  const endpoint = endpoints.find((entry) => entry.id === endpointId) ?? endpoints[0]

  useEffect(() => {
    if (endpoint && endpoint.id !== endpointId) {
      setEndpointId(endpoint.id)
    }
  }, [endpoint, endpointId])

  const clientsForEndpoint = useMemo(
    () =>
      endpoint
        ? CLIENTS.filter((definition) =>
            endpoint.paths.some((path) => clientSupports(path, definition.id))
          )
        : [],
    [endpoint]
  )

  useEffect(() => {
    if (!clientsForEndpoint.some((definition) => definition.id === client)) {
      const next = clientsForEndpoint[0]
      if (next) setClient(next.id)
    }
  }, [client, clientsForEndpoint])

  const routing = useMemo(
    () => routingForEndpoint(config, endpoint),
    [config, endpoint]
  )

  const namedKeys = useMemo(
    () => (keysQuery.data ?? []).filter((key) => !key.isWildcard && key.enabled),
    [keysQuery.data]
  )
  const authorizedKeys = useMemo(
    () =>
      namedKeys.filter(
        (key) =>
          key.allowedEndpoints === null ||
          key.allowedEndpoints.includes(endpoint?.id ?? '')
      ),
    [namedKeys, endpoint?.id]
  )
  const hiddenKeyCount = namedKeys.length - authorizedKeys.length
  const hasEnabledWildcard = useMemo(
    () => (keysQuery.data ?? []).some((key) => key.isWildcard && key.enabled),
    [keysQuery.data]
  )
  const activeKey = useMemo(
    () =>
      authorizedKeys.find((key) => String(key.id) === selectedKeyId) ??
      authorizedKeys[0] ??
      null,
    [authorizedKeys, selectedKeyId]
  )

  const revealMutation = useAppMutation<RevealApiKeyResponse, { id: number }>({
    mutationFn: ({ id }) => apiKeysApi.reveal(id),
    errorToast: (error) => ({
      title: t('access.snippets.revealFailure'),
      description: error.message
    })
  })

  const revealedValue =
    revealed && activeKey && revealed.keyId === activeKey.id ? revealed.value : undefined
  const keyValue = revealedValue ?? KEY_PLACEHOLDER

  const activePath = useMemo(
    () =>
      endpoint
        ? selectClientPath(endpoint, client) ?? endpoint.paths[0] ?? null
        : null,
    [client, endpoint]
  )
  const effectiveProtocol = useMemo(
    () => (activePath ? clientProtocol(client, activePath) : null),
    [activePath, client]
  )
  const family = effectiveProtocol ? routeFamily(effectiveProtocol) : 'anthropic'

  const modelOptions = useMemo(
    () =>
      effectiveProtocol
        ? buildModelOptions(config, routing, family, effectiveProtocol)
        : [],
    [config, effectiveProtocol, family, routing]
  )

  useEffect(() => {
    if (!modelOptions.length) {
      if (model !== '') setModel('')
      return
    }
    if (modelOptions.some((option) => option.value === model)) return
    const preferred = routing?.defaults?.completion ?? config?.defaults?.completion
    const next =
      (preferred && modelOptions.find((option) => option.value === preferred)?.value) ||
      modelOptions[0].value
    setModel(next)
  }, [config?.defaults?.completion, model, modelOptions, routing?.defaults?.completion])

  const selectedOption = modelOptions.find((option) => option.value === model) ?? null
  const snippetModel = model || MODEL_PLACEHOLDER

  // A revealed secret belongs to one (endpoint, key) pair: switching either
  // hides it instead of leaving a copyable credential from the previous view.
  useEffect(() => {
    setRevealed(null)
  }, [activeKey?.id, endpoint?.id])

  useEffect(() => {
    setTestState({ status: 'idle' })
  }, [activeKey?.id, client, endpoint?.id, model])

  const snippets = useMemo(() => {
    const result = {} as Record<ClientId, SnippetBlock[]>
    if (!endpoint) return result
    for (const definition of CLIENTS) {
      const path = selectClientPath(endpoint, definition.id)
      if (!path) continue
      const protocol = clientProtocol(definition.id, path)
      result[definition.id] = buildClientSnippets(
        definition.id,
        snippetBase(connectionBase, path, protocol),
        protocol,
        snippetModel,
        keyValue
      )
    }
    return result
  }, [connectionBase, endpoint, keyValue, snippetModel])

  const endpointLabel = endpoint
    ? endpoint.labelKey
      ? t(endpoint.labelKey)
      : endpoint.label ?? endpoint.id
    : ''

  const blocker: 'noKeys' | 'unauthorized' | null =
    authorizedKeys.length === 0 && !hasEnabledWildcard
      ? namedKeys.length > 0
        ? 'unauthorized'
        : 'noKeys'
      : null

  const keyHint = blocker
    ? blocker === 'unauthorized'
      ? t('access.snippets.unauthorizedKeys', { endpoint: endpointLabel })
      : t('access.snippets.noKeys')
    : hasEnabledWildcard
      ? t('access.snippets.wildcardHint')
      : null

  const testBlockedReason = !activeKey
    ? t('access.test.noKey')
    : !revealedValue
      ? t('access.test.requiresKey')
      : !model
        ? t('access.test.requiresModel')
        : null
  const canTest =
    Boolean(activeKey && revealedValue && model && activePath) &&
    testState.status !== 'running'

  const flashCopied = (id: string) => {
    setCopied(id)
    window.setTimeout(() => setCopied((current) => (current === id ? null : current)), 1500)
  }

  const handleCopy = async (id: string, text: string) => {
    try {
      await copyToClipboard(text)
      flashCopied(id)
    } catch {
      // Clipboard blocked (insecure context and legacy fallback both failed):
      // leave the button unchanged rather than claim a copy that did not happen.
    }
  }

  const handleReveal = async () => {
    const key = activeKey
    if (!key) return
    try {
      const response = await revealMutation.mutateAsync({ id: key.id })
      setRevealed({ keyId: key.id, value: response.key })
    } catch {
      // The mutation already surfaced the failure as a toast.
    }
  }

  const handleHide = () => setRevealed(null)

  const handleTestConnection = async () => {
    if (!activeKey || !revealedValue || !model || !activePath || !effectiveProtocol) return
    const base = snippetBase(connectionBase, activePath, effectiveProtocol)
    const headers: Record<string, string> = { 'content-type': 'application/json' }
    if (effectiveProtocol === 'anthropic') {
      headers['x-api-key'] = revealedValue
      headers['anthropic-version'] = '2023-06-01'
    } else if (effectiveProtocol === 'gemini') {
      headers['x-goog-api-key'] = revealedValue
    } else {
      headers.authorization = `Bearer ${revealedValue}`
    }

    setTestState({ status: 'running' })
    const started = performance.now()
    const controller = new AbortController()
    const timeout = window.setTimeout(() => controller.abort(), 20_000)
    try {
      const response = await fetch(
        testEndpointUrl(base, effectiveProtocol, model),
        {
          method: 'POST',
          headers,
          body: JSON.stringify(testRequestBody(effectiveProtocol, model)),
          signal: controller.signal
        }
      )
      const latencyMs = Math.round(performance.now() - started)
      if (response.ok) {
        setTestState({
          status: 'ok',
          httpStatus: response.status,
          latencyMs
        })
      } else {
        const text = (await response.text()).slice(0, 200)
        setTestState({
          status: 'error',
          httpStatus: response.status,
          latencyMs,
          message: `HTTP ${response.status}${text ? `: ${text}` : ''}`
        })
      }
    } catch (error) {
      setTestState({ status: 'error', message: toApiError(error).message })
    } finally {
      window.clearTimeout(timeout)
    }
  }

  return (
    <div className="flex flex-col gap-4" data-testid="access-page">
      <PageToolbar />

      <div className="grid min-w-0 gap-4 xl:grid-cols-[minmax(0,1fr)_22rem]">
        <Card variant="solid" className="min-w-0">
          <CardHeader className="space-y-3 p-4 sm:p-5">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="min-w-0 space-y-1">
                <CardTitle>{t('access.snippets.title')}</CardTitle>
                <CardDescription>{t('access.snippets.description')}</CardDescription>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {activeKey ? (
                  <Select
                    value={String(activeKey.id)}
                    onValueChange={(value) => {
                      setSelectedKeyId(value)
                      setTestState({ status: 'idle' })
                    }}
                  >
                    <SelectTrigger
                      className="h-8 w-[180px] text-xs"
                      aria-label={t('access.snippets.keyLabel')}
                      data-testid="access-key-select"
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {authorizedKeys.map((key) => (
                        <SelectItem key={key.id} value={String(key.id)}>
                          {key.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : null}
                {activeKey ? (
                  revealedValue ? (
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-8"
                      onClick={handleHide}
                      data-testid="access-key-hide"
                    >
                      <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                      {t('access.snippets.hide')}
                    </Button>
                  ) : (
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-8"
                      onClick={() => void handleReveal()}
                      disabled={revealMutation.isPending}
                      data-testid="access-key-reveal"
                    >
                      {revealMutation.isPending ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                      ) : (
                        <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      {t('access.snippets.reveal')}
                    </Button>
                  )
                ) : null}
                <Button asChild variant="ghost" size="sm" className="h-8">
                  <Link to="/api-keys" data-testid="access-manage-keys">
                    <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
                    {t('access.snippets.manageKeys')}
                  </Link>
                </Button>
              </div>
            </div>
            {keyHint ? (
              <p className="text-xs leading-5 text-muted-foreground" data-testid="access-key-hint">
                {keyHint}
              </p>
            ) : null}
            {hiddenKeyCount > 0 ? (
              <p className="text-xs leading-5 text-muted-foreground" data-testid="access-key-hidden">
                {t('access.snippets.hiddenKeys', {
                  count: hiddenKeyCount,
                  endpoint: endpointLabel
                })}
              </p>
            ) : null}
          </CardHeader>
          <CardContent className="space-y-4 px-4 pb-4 pt-0 sm:px-5 sm:pb-5">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="space-y-1.5 sm:col-span-2">
                <span className="text-xs font-medium text-muted-foreground">
                  {t('access.connection.baseUrl')}
                </span>
                <div className="flex gap-2">
                  <Input
                    value={baseUrlOverride}
                    placeholder={detectedOrigin}
                    onChange={(event) => setBaseUrlOverride(event.target.value)}
                    className="h-8 font-mono text-xs"
                    data-testid="access-base-url"
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-8 shrink-0"
                    onClick={() => setBaseUrlOverride('')}
                    disabled={!baseUrlOverride}
                    aria-label={t('access.connection.resetBaseUrl')}
                    data-testid="access-base-url-reset"
                  >
                    <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                </div>
                <span className="block text-[11px] leading-4 text-muted-foreground">
                  {t('access.connection.baseUrlHint')}
                </span>
              </label>

              <label className="space-y-1.5">
                <span className="text-xs font-medium text-muted-foreground">
                  {t('access.connection.endpoint')}
                </span>
                <Select
                  value={endpoint?.id ?? ''}
                  onValueChange={(value) => {
                    setEndpointId(value)
                    setSelectedKeyId(null)
                  }}
                >
                  <SelectTrigger
                    className="h-8 text-xs"
                    aria-label={t('access.connection.endpoint')}
                    data-testid="access-endpoint-select"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {endpoints.map((entry) => (
                      <SelectItem key={entry.id} value={entry.id}>
                        {entry.labelKey ? t(entry.labelKey) : entry.label ?? entry.id}
                        {entry.source === 'custom' ? (
                          <span className="ml-2 text-[10px] text-muted-foreground">
                            {t('access.connection.customTag')}
                          </span>
                        ) : null}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>

              <label className="space-y-1.5">
                <span className="text-xs font-medium text-muted-foreground">
                  {t('access.connection.model')}
                </span>
                {modelOptions.length ? (
                  <Select value={model} onValueChange={setModel}>
                    <SelectTrigger
                      className="h-8 text-xs"
                      aria-label={t('access.connection.model')}
                      data-testid="access-model-select"
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {modelOptions.map((option) => (
                        <SelectItem key={option.value} value={option.value}>
                          <span className="flex items-center gap-2">
                            <span>{option.value}</span>
                            {option.target && option.target !== option.value ? (
                              <span className="text-[10px] text-muted-foreground">
                                → {option.target}
                              </span>
                            ) : null}
                            <span
                              className={
                                option.kind === 'native'
                                  ? 'rounded bg-emerald-500/10 px-1.5 py-0.5 text-[10px] text-emerald-600'
                                  : option.kind === 'aggregate'
                                    ? 'rounded bg-sky-500/10 px-1.5 py-0.5 text-[10px] text-sky-600'
                                    : option.kind === 'converted'
                                      ? 'rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] text-amber-600'
                                      : 'rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground'
                              }
                            >
                              {t(`access.routeKinds.${option.kind}`)}
                            </span>
                          </span>
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : (
                  <Input
                    value={model}
                    placeholder={MODEL_PLACEHOLDER}
                    onChange={(event) => setModel(event.target.value)}
                    className="h-8 font-mono text-xs"
                    data-testid="access-model-input"
                  />
                )}
              </label>
            </div>

            {selectedOption ? (
              <p className="text-[11px] leading-5 text-muted-foreground">
                {t('access.connection.routeKind', {
                  kind: t(`access.routeKinds.${selectedOption.kind}`),
                  target: selectedOption.target ?? '—'
                })}
              </p>
            ) : (
              <p
                className="flex items-start gap-1.5 text-[11px] leading-5 text-amber-600"
                data-testid="access-model-placeholder"
              >
                <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" aria-hidden="true" />
                {t('access.connection.modelPlaceholder')}
              </p>
            )}

            {blocker ? (
              <div
                className="flex items-start gap-2 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs leading-5 text-amber-700 dark:text-amber-300"
                data-testid="access-key-blocker"
              >
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <div className="space-y-1">
                  <p className="font-medium">
                    {blocker === 'unauthorized'
                      ? t('access.blocker.unauthorizedTitle')
                      : t('access.blocker.noKeysTitle')}
                  </p>
                  <p>
                    {blocker === 'unauthorized'
                      ? t('access.blocker.unauthorizedBody', { endpoint: endpointLabel })
                      : t('access.blocker.noKeysBody')}
                  </p>
                  <Link to="/api-keys" className="underline underline-offset-2">
                    {t('access.snippets.manageKeys')}
                  </Link>
                </div>
              </div>
            ) : null}

            <div className="flex flex-wrap items-center justify-between gap-2">
              <Tabs
                value={client}
                onValueChange={(value) => setClient(value as ClientId)}
                className="min-w-0 flex-1"
              >
                <TabsList className="w-full justify-start overflow-x-auto">
                  {clientsForEndpoint.map((item) => (
                    <TabsTrigger
                      key={item.id}
                      value={item.id}
                      className="shrink-0"
                      data-testid={`access-tab-${item.id}`}
                    >
                      {t(item.labelKey)}
                    </TabsTrigger>
                  ))}
                </TabsList>
                {clientsForEndpoint.map((item) => (
                  <TabsContent key={item.id} value={item.id} className="space-y-3 pt-2">
                    <p className="text-xs leading-5 text-muted-foreground">
                      {t(item.descriptionKey)}
                    </p>
                    <span
                      className={
                        revealedValue
                          ? 'inline-flex rounded-full bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-600'
                          : 'inline-flex rounded-full bg-secondary px-2 py-0.5 text-[11px] font-medium text-muted-foreground'
                      }
                      data-testid="access-snippet-mode"
                    >
                      {revealedValue
                        ? t('access.snippets.modeLive')
                        : t('access.snippets.modeTemplate')}
                    </span>
                    {snippets[item.id]?.map((block) => (
                      <SnippetBlockView
                        key={block.id}
                        block={block}
                        copied={copied === block.id}
                        onCopy={(next) => void handleCopy(next.id, next.code)}
                      />
                    ))}
                  </TabsContent>
                ))}
              </Tabs>
            </div>

            <div className="rounded-md border border-border/60 p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="min-w-0 space-y-0.5">
                  <p className="text-xs font-medium text-foreground">
                    {t('access.test.title')}
                  </p>
                  <p className="text-[11px] leading-4 text-muted-foreground">
                    {t('access.test.note')}
                  </p>
                </div>
                <Button
                  variant="outline"
                  size="sm"
                  className="h-8 shrink-0"
                  onClick={() => void handleTestConnection()}
                  disabled={!canTest}
                  data-testid="access-test-connection"
                >
                  {testState.status === 'running' ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  {testState.status === 'running'
                    ? t('access.test.running')
                    : t('access.test.action')}
                </Button>
              </div>
              {testState.status === 'idle' && testBlockedReason ? (
                <p
                  className="mt-1.5 text-[11px] leading-4 text-muted-foreground"
                  data-testid="access-test-hint"
                >
                  {testBlockedReason}
                </p>
              ) : null}
              {testState.status === 'ok' ? (
                <p
                  className="mt-1.5 text-[11px] leading-4 text-emerald-600"
                  data-testid="access-test-result"
                >
                  {t('access.test.success', {
                    status: testState.httpStatus,
                    latency: testState.latencyMs
                  })}
                </p>
              ) : null}
              {testState.status === 'error' ? (
                <p
                  className="mt-1.5 break-all text-[11px] leading-4 text-destructive"
                  data-testid="access-test-result"
                >
                  {t('access.test.failure', { message: testState.message ?? '' })}
                </p>
              ) : null}
            </div>

            <p className="text-[11px] leading-5 text-muted-foreground">
              {t('access.snippets.codeHint')}
            </p>
          </CardContent>
        </Card>

        <div className="flex min-w-0 flex-col gap-4">
          <Card variant="solid">
            <CardHeader className="space-y-1 p-4 sm:p-5">
              <CardTitle>{t('access.endpoints.title')}</CardTitle>
              <CardDescription>{t('access.endpoints.description')}</CardDescription>
            </CardHeader>
            <CardContent className="px-4 pb-4 pt-0 sm:px-5 sm:pb-5">
              <ul className="divide-y divide-border/60">
                {endpoints.map((entry) => {
                  const path = entry.paths[0]
                  if (!path) return null
                  const url = joinUrl(connectionBase, path.path)
                  return (
                    <li
                      key={entry.id}
                      className="space-y-1.5 py-3 first:pt-0 last:pb-0"
                      data-testid={`access-endpoint-${entry.id}`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0">
                          <p className="text-sm font-medium text-foreground">
                            {entry.labelKey ? t(entry.labelKey) : entry.label ?? entry.id}
                          </p>
                          <p className="text-[11px] text-muted-foreground">
                            {t(`access.protocols.${path.protocol}`)}
                          </p>
                        </div>
                        <Button
                          variant="ghost"
                          size="sm"
                          className="h-7 shrink-0 rounded px-2 text-[11px]"
                          onClick={() => void handleCopy(entry.id, url)}
                          aria-label={t('common.actions.copy')}
                        >
                          {copied === entry.id ? (
                            <Check className="h-3 w-3" aria-hidden="true" />
                          ) : (
                            <Copy className="h-3 w-3" aria-hidden="true" />
                          )}
                          {copied === entry.id
                            ? t('common.actions.copied')
                            : t('common.actions.copy')}
                        </Button>
                      </div>
                      <code className="block break-all rounded-md bg-secondary px-2 py-1.5 font-mono text-[11px] text-muted-foreground">
                        <span data-visual-volatile="text">{url}</span>
                      </code>
                    </li>
                  )
                })}
              </ul>
              <p className="mt-3 text-[11px] leading-5 text-muted-foreground">
                {t('access.endpoints.hint')}
              </p>
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  )
}
