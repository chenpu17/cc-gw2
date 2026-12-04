import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import { Check, Copy, Eye, EyeOff, KeyRound, Loader2 } from 'lucide-react'
import { PageToolbar } from '@/components/PageToolbar'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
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
import { apiKeysApi, type RevealApiKeyResponse } from '@/services/apiKeys'
import { queryKeys } from '@/services/queryKeys'
import type { ApiKeySummary } from '@/types/apiKeys'
import { copyToClipboard } from '@/utils/clipboard'

type ClientId = 'claude-code' | 'codex' | 'openai-sdk' | 'anthropic-sdk' | 'curl'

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
    id: 'curl',
    labelKey: 'access.snippets.clients.curl.label',
    descriptionKey: 'access.snippets.clients.curl.description'
  }
]

const KEY_PLACEHOLDER = '<YOUR_GATEWAY_KEY>'

interface SnippetBlock {
  id: string
  language: string
  code: string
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

function buildSnippets(
  anthropicBase: string,
  openaiBase: string,
  keyValue: string
): Record<ClientId, SnippetBlock[]> {
  const envBlock = (id: string): SnippetBlock => ({
    id,
    language: 'bash',
    code: ['# ~/.zshrc 或 ~/.bashrc', `export CC_GW_API_KEY="${keyValue}"`].join('\n')
  })

  return {
    'claude-code': [
      {
        id: 'claude-code-env',
        language: 'bash',
        code: [
          '# 写入 ~/.zshrc 或 ~/.bashrc 后重开终端',
          `export ANTHROPIC_BASE_URL="${anthropicBase}"`,
          `export ANTHROPIC_API_KEY="${keyValue}"`,
          '',
          'claude "你好，请简短回应"'
        ].join('\n')
      }
    ],
    codex: [
      {
        id: 'codex-config',
        language: 'toml',
        code: [
          '# ~/.codex/config.toml',
          'model = "<MODEL_NAME>"',
          'model_provider = "cc_gw"',
          'disable_response_storage = true',
          '',
          '[model_providers.cc_gw]',
          'name = "cc_gw"',
          `base_url = "${openaiBase}"`,
          'wire_api = "responses"',
          'env_key = "CC_GW_API_KEY"'
        ].join('\n')
      },
      envBlock('codex-env')
    ],
    'openai-sdk': [
      envBlock('openai-sdk-env'),
      {
        id: 'openai-sdk-ts',
        language: 'ts',
        code: [
          "import OpenAI from 'openai'",
          '',
          'const client = new OpenAI({',
          `  baseURL: '${openaiBase}',`,
          '  apiKey: process.env.CC_GW_API_KEY',
          '})',
          '',
          'const completion = await client.chat.completions.create({',
          "  model: '<MODEL_NAME>',",
          "  messages: [{ role: 'user', content: '你好' }]",
          '})',
          '',
          "console.log(completion.choices[0]?.message?.content)"
        ].join('\n')
      }
    ],
    'anthropic-sdk': [
      envBlock('anthropic-sdk-env'),
      {
        id: 'anthropic-sdk-ts',
        language: 'ts',
        code: [
          "import Anthropic from '@anthropic-ai/sdk'",
          '',
          'const client = new Anthropic({',
          `  baseURL: '${anthropicBase}',`,
          '  apiKey: process.env.CC_GW_API_KEY',
          '})',
          '',
          'const message = await client.messages.create({',
          "  model: '<MODEL_NAME>',",
          '  max_tokens: 1024,',
          "  messages: [{ role: 'user', content: '你好' }]",
          '})',
          '',
          'console.log(message.content)'
        ].join('\n')
      }
    ],
    curl: [
      {
        id: 'curl',
        language: 'bash',
        code: [
          `export CC_GW_API_KEY="${keyValue}"`,
          '',
          `curl ${openaiBase}/chat/completions \\`,
          '  -H "Authorization: Bearer $CC_GW_API_KEY" \\',
          '  -H "Content-Type: application/json" \\',
          '  -d \'{"model":"<MODEL_NAME>","messages":[{"role":"user","content":"你好"}]}\''
        ].join('\n')
      }
    ]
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
  const gatewayOrigin = resolveGatewayOrigin()
  const anthropicBase = `${gatewayOrigin}/anthropic`
  const openaiBase = `${gatewayOrigin}/openai/v1`
  const geminiBase = `${gatewayOrigin}/gemini`

  const [client, setClient] = useState<ClientId>('claude-code')
  const [copied, setCopied] = useState<string | null>(null)
  const [selectedKeyId, setSelectedKeyId] = useState<string | null>(null)
  const [revealedKeys, setRevealedKeys] = useState<Record<number, string>>({})

  const keysQuery = useApiQuery<ApiKeySummary[]>(
    queryKeys.apiKeys.all(),
    apiKeysApi.listRequest()
  )

  const namedKeys = useMemo(
    () => (keysQuery.data ?? []).filter((key) => !key.isWildcard && key.enabled),
    [keysQuery.data]
  )
  const hasEnabledWildcard = useMemo(
    () => (keysQuery.data ?? []).some((key) => key.isWildcard && key.enabled),
    [keysQuery.data]
  )
  const activeKey = useMemo(
    () => namedKeys.find((key) => String(key.id) === selectedKeyId) ?? namedKeys[0] ?? null,
    [namedKeys, selectedKeyId]
  )

  const revealMutation = useAppMutation<RevealApiKeyResponse, { id: number }>({
    mutationFn: ({ id }) => apiKeysApi.reveal(id),
    errorToast: (error) => ({
      title: t('access.snippets.revealFailure'),
      description: error.message
    })
  })

  const revealedValue = activeKey ? revealedKeys[activeKey.id] : undefined
  const keyValue = revealedValue ?? KEY_PLACEHOLDER

  const snippets = useMemo(
    () => buildSnippets(anthropicBase, openaiBase, keyValue),
    [anthropicBase, openaiBase, keyValue]
  )

  const endpoints = useMemo(
    () => [
      {
        id: 'anthropic',
        url: anthropicBase,
        labelKey: 'access.endpoints.anthropic.label',
        usageKey: 'access.endpoints.anthropic.usage'
      },
      {
        id: 'openai',
        url: openaiBase,
        labelKey: 'access.endpoints.openai.label',
        usageKey: 'access.endpoints.openai.usage'
      },
      {
        id: 'gemini',
        url: geminiBase,
        labelKey: 'access.endpoints.gemini.label',
        usageKey: 'access.endpoints.gemini.usage'
      }
    ],
    [anthropicBase, openaiBase, geminiBase]
  )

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
      setRevealedKeys((previous) => ({ ...previous, [key.id]: response.key }))
    } catch {
      // The mutation already surfaced the failure as a toast.
    }
  }

  const handleHide = () => {
    if (!activeKey) return
    setRevealedKeys((previous) => {
      const next = { ...previous }
      delete next[activeKey.id]
      return next
    })
  }

  const keyHint = !activeKey && !hasEnabledWildcard
    ? t('access.snippets.noKeys')
    : hasEnabledWildcard
      ? t('access.snippets.wildcardHint')
      : null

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
                    onValueChange={setSelectedKeyId}
                  >
                    <SelectTrigger
                      className="h-8 w-[180px] text-xs"
                      aria-label={t('access.snippets.keyLabel')}
                      data-testid="access-key-select"
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {namedKeys.map((key) => (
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
          </CardHeader>
          <CardContent className="px-4 pb-4 pt-0 sm:px-5 sm:pb-5">
            <Tabs value={client} onValueChange={(value) => setClient(value as ClientId)}>
              <TabsList className="w-full justify-start overflow-x-auto">
                {CLIENTS.map((item) => (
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
              {CLIENTS.map((item) => (
                <TabsContent key={item.id} value={item.id} className="space-y-3 pt-2">
                  <p className="text-xs leading-5 text-muted-foreground">
                    {t(item.descriptionKey)}
                  </p>
                  {snippets[item.id].map((block) => (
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
            <p className="mt-3 text-[11px] leading-5 text-muted-foreground">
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
                {endpoints.map((endpoint) => (
                  <li
                    key={endpoint.id}
                    className="space-y-1.5 py-3 first:pt-0 last:pb-0"
                    data-testid={`access-endpoint-${endpoint.id}`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <p className="text-sm font-medium text-foreground">
                          {t(endpoint.labelKey)}
                        </p>
                        <p className="text-[11px] text-muted-foreground">{t(endpoint.usageKey)}</p>
                      </div>
                      <Button
                        variant="ghost"
                        size="sm"
                        className="h-7 shrink-0 rounded px-2 text-[11px]"
                        onClick={() => void handleCopy(endpoint.id, endpoint.url)}
                        aria-label={t('common.actions.copy')}
                      >
                        {copied === endpoint.id ? (
                          <Check className="h-3 w-3" aria-hidden="true" />
                        ) : (
                          <Copy className="h-3 w-3" aria-hidden="true" />
                        )}
                        {copied === endpoint.id
                          ? t('common.actions.copied')
                          : t('common.actions.copy')}
                      </Button>
                    </div>
                    <code className="block break-all rounded-md bg-secondary px-2 py-1.5 font-mono text-[11px] text-muted-foreground">
                      <span data-visual-volatile="text">{endpoint.url}</span>
                    </code>
                  </li>
                ))}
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
