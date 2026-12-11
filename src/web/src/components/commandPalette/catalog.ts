import type { LucideIcon } from 'lucide-react'
import {
  AlertTriangle,
  Boxes,
  Cable,
  FileText,
  Plug,
  Route,
  Search,
  Server
} from 'lucide-react'
import { storageKeys } from '@/services/storageKeys'
import type { GatewayConfig, ProviderConfig } from '@/types/providers'

type Translate = (key: string, options?: Record<string, unknown>) => string

/**
 * Local, read-only index for the ⌘K palette.
 *
 * Everything here comes from the already-cached gateway config plus the
 * browser's own recent list: no log bodies, payloads, or key material ever
 * enter a palette entry, and opening the palette never triggers a database
 * scan. Entries only describe *where* an object lives; selecting one
 * navigates to the page that owns it.
 */

export type PaletteEntryKind = 'model' | 'provider' | 'endpoint' | 'request' | 'route' | 'action'

export interface PaletteEntry {
  /** Stable identity, also used by the recent list. */
  key: string
  kind: PaletteEntryKind
  label: string
  /** Secondary line: provider:model, protocol, endpoint path, … */
  detail?: string
  /** Extra match tokens (ids, aliases) that should not be displayed. */
  keywords?: string
  path: string
  icon: LucideIcon
  /** Right-edge action hint. */
  hint: string
  /** A recent entry whose object no longer exists; rendered but disabled. */
  unavailable?: boolean
}

export interface PaletteCatalog {
  models: PaletteEntry[]
  providers: PaletteEntry[]
  endpoints: PaletteEntry[]
  diagnostics: PaletteEntry[]
}

const BUILTIN_ENDPOINTS = ['anthropic', 'openai', 'gemini'] as const

/** Endpoint tabs the routing page can select via `?endpoint=<id>`. */
function endpointEntries(config: GatewayConfig | undefined, t: Translate): PaletteEntry[] {
  const entries: PaletteEntry[] = []

  for (const id of BUILTIN_ENDPOINTS) {
    const routing = config?.endpointRouting?.[id]
    const routeCount = Object.keys(routing?.modelRoutes ?? {}).length
    entries.push({
      key: `endpoint:${id}`,
      kind: 'endpoint',
      label: t(`modelManagement.tabs.${id}`),
      detail: routeCount > 0 ? `${id} · ${routeCount} ${t('app.commandPalette.routeCount')}` : id,
      keywords: `endpoint ${id} ${t('app.commandPalette.builtinEndpoint')}`,
      path: `/routing?endpoint=${encodeURIComponent(id)}`,
      icon: Plug,
      hint: t('app.commandPalette.hints.endpoint')
    })
  }

  for (const endpoint of config?.customEndpoints ?? []) {
    const paths = endpoint.paths?.length
      ? endpoint.paths.map((item) => item.path).join(', ')
      : endpoint.path ?? ''
    entries.push({
      key: `endpoint:${endpoint.id}`,
      kind: 'endpoint',
      label: endpoint.label || endpoint.id,
      detail: paths ? `${endpoint.id} · ${paths}` : endpoint.id,
      keywords: `endpoint ${endpoint.id} ${paths}`,
      path: `/routing?endpoint=${encodeURIComponent(endpoint.id)}`,
      icon: Cable,
      hint: t('app.commandPalette.hints.endpoint')
    })
  }

  return entries
}

function providerEntries(providers: ProviderConfig[], t: Translate): PaletteEntry[] {
  return providers.map((provider) => ({
    key: `provider:${provider.id}`,
    kind: 'provider',
    label: provider.label || provider.id,
    detail: `${provider.id} · ${provider.type ?? 'openai'}`,
    keywords: `provider ${provider.id} ${provider.type ?? ''}`,
    path: `/providers?provider=${encodeURIComponent(provider.id)}`,
    icon: Server,
    hint: t('app.commandPalette.hints.provider')
  }))
}

function modelEntries(providers: ProviderConfig[], t: Translate): PaletteEntry[] {
  return providers.flatMap((provider) =>
    (provider.models ?? []).map((model) => ({
      key: `model:${provider.id}:${model.id}`,
      kind: 'model' as const,
      label: model.label || model.id,
      detail: `${provider.id}:${model.id} · ${provider.type ?? 'openai'}`,
      keywords: `model ${model.id} ${provider.id} ${provider.label ?? ''} ${provider.type ?? ''}`,
      path: `/models?provider=${encodeURIComponent(provider.id)}&model=${encodeURIComponent(model.id)}`,
      icon: Boxes,
      hint: t('app.commandPalette.hints.model')
    }))
  )
}

function diagnosticEntries(t: Translate): PaletteEntry[] {
  return [
    {
      key: 'diagnostic:failed-logs',
      kind: 'action',
      label: t('app.commandPalette.diagnostics.failedLogs'),
      detail: t('app.commandPalette.diagnostics.failedLogsDetail'),
      keywords: 'logs error failed status 失败 错误',
      path: '/logs?status=error',
      icon: AlertTriangle,
      hint: t('app.commandPalette.hints.open')
    },
    {
      key: 'diagnostic:events',
      kind: 'action',
      label: t('app.commandPalette.diagnostics.events'),
      detail: t('app.commandPalette.diagnostics.eventsDetail'),
      keywords: 'events alert warning 事件 告警',
      path: '/events',
      icon: AlertTriangle,
      hint: t('app.commandPalette.hints.open')
    },
    {
      key: 'diagnostic:routing-simulator',
      kind: 'action',
      label: t('app.commandPalette.diagnostics.routing'),
      detail: t('app.commandPalette.diagnostics.routingDetail'),
      keywords: 'routing route simulate 路由 模拟',
      path: '/routing',
      icon: Route,
      hint: t('app.commandPalette.hints.open')
    },
    {
      key: 'diagnostic:access',
      kind: 'action',
      label: t('app.commandPalette.diagnostics.access'),
      detail: t('app.commandPalette.diagnostics.accessDetail'),
      keywords: 'access connect base url key 接入 配置',
      path: '/access',
      icon: Search,
      hint: t('app.commandPalette.hints.open')
    }
  ]
}

export function buildPaletteCatalog(
  config: GatewayConfig | undefined,
  t: Translate
): PaletteCatalog {
  const providers = config?.providers ?? []
  return {
    models: modelEntries(providers, t),
    providers: providerEntries(providers, t),
    endpoints: endpointEntries(config, t),
    diagnostics: diagnosticEntries(t)
  }
}

/**
 * NFKC + lowercase, applied to both the query and every indexed field.
 *
 * An IME in Chinese/Japanese produces full-width Latin letters and digits
 * (`ｇｐｔ`, `１２３`); without normalization those never match the ASCII ids
 * the catalog is built from.
 */
export function normalizeSearch(value: string): string {
  return value.normalize('NFKC').toLowerCase()
}

/** `request #123` — a bare numeric id (optionally prefixed) is a deep link. */
export function parseRequestId(search: string): number | null {
  const match = normalizeSearch(search)
    .trim()
    .match(/^(?:req(?:uest)?[-\s#]*)?#?(\d{1,12})$/i)
  if (!match) return null
  const id = Number(match[1])
  return Number.isSafeInteger(id) && id > 0 ? id : null
}

export function requestEntry(id: number, t: Translate): PaletteEntry {
  return {
    key: `request:${id}`,
    kind: 'request',
    label: t('app.commandPalette.openRequest', { id }),
    detail: t('app.commandPalette.requestDetail'),
    keywords: `request req log id ${id}`,
    path: `/logs?requestId=${id}`,
    icon: FileText,
    hint: t('app.commandPalette.hints.request')
  }
}

/**
 * Explicit ranking: exact token > prefix > substring > subsequence, so typing
 * a full model/provider id always beats an incidental fuzzy match, and both
 * providers of a duplicated model id stay reachable (their own ids are
 * separate tokens).
 */
export function scoreCommand(value: string, search: string): number {
  const needle = normalizeSearch(search).trim()
  if (!needle) return 1
  const haystack = normalizeSearch(value)
  const parts = haystack.split(/\s+/).filter(Boolean)
  const tokens = needle.split(/\s+/).filter(Boolean)
  if (tokens.length === 0) return 1

  let total = 0
  for (const token of tokens) {
    let best = 0
    for (const part of parts) {
      best = Math.max(best, scorePart(part, token))
      if (best === 1) break
    }
    if (best === 0) return 0
    total += best
  }
  return total / tokens.length
}

/** exact > prefix > substring > subsequence, for one haystack word. */
function scorePart(part: string, token: string): number {
  if (part === token) return 1
  if (part.startsWith(token)) return 0.8
  if (part.includes(token)) return 0.6
  if (isSubsequence(token, part)) return 0.3
  return 0
}

/**
 * Field-weighted score for one palette entry.
 *
 * `scoreCommand` over a single blob treats a provider id repeated in its
 * models' keywords as just as "exact" as the provider row itself, which left
 * an exactly-typed `openai-lab` behind its own eight models. Weighting the
 * fields keeps identity (label) above incidental tokens (keywords/path):
 * typing an entity id surfaces the entity first, and the models that merely
 * mention it stay reachable below.
 */
const FIELD_WEIGHTS = [
  ['label', 1],
  ['detail', 0.85],
  ['keywords', 0.55],
  ['path', 0.4]
] as const

export function scoreEntry(entry: PaletteEntry, search: string): number {
  const needle = normalizeSearch(search).trim()
  if (!needle) return 1
  const tokens = needle.split(/\s+/).filter(Boolean)
  if (tokens.length === 0) return 1

  let total = 0
  for (const token of tokens) {
    let best = 0
    for (const [field, weight] of FIELD_WEIGHTS) {
      const raw = entry[field]
      if (!raw) continue
      let fieldScore = 0
      for (const part of normalizeSearch(raw).split(/[\s·,;/]+/)) {
        if (!part) continue
        fieldScore = Math.max(fieldScore, scorePart(part, token))
        if (fieldScore === 1) break
      }
      best = Math.max(best, fieldScore * weight)
      if (best === weight) break
    }
    if (best === 0) return 0
    total += best
  }
  return total / tokens.length
}

function isSubsequence(needle: string, haystack: string): boolean {
  let cursor = 0
  for (const char of haystack) {
    if (char === needle[cursor]) cursor += 1
    if (cursor === needle.length) return true
  }
  return false
}

// --- recent targets (local only: labels and routes, never payloads) --------

const RECENT_LIMIT = 6

export interface PaletteRecent {
  kind: PaletteEntryKind
  key: string
  label: string
  detail?: string
  path: string
  at: number
}

function isRecent(value: unknown): value is PaletteRecent {
  if (!value || typeof value !== 'object') return false
  const candidate = value as Record<string, unknown>
  return (
    typeof candidate.key === 'string' &&
    typeof candidate.label === 'string' &&
    typeof candidate.path === 'string' &&
    typeof candidate.at === 'number' &&
    ['model', 'provider', 'endpoint', 'request', 'route'].includes(String(candidate.kind))
  )
}

export function readRecentCommands(): PaletteRecent[] {
  try {
    const raw = window.localStorage.getItem(storageKeys.shell.recentCommands)
    if (!raw) return []
    const parsed: unknown = JSON.parse(raw)
    return Array.isArray(parsed) ? parsed.filter(isRecent).slice(0, RECENT_LIMIT) : []
  } catch {
    return []
  }
}

/** Records one selection and returns the new list (newest first, deduped). */
export function rememberCommand(entry: PaletteEntry): PaletteRecent[] {
  if (entry.kind === 'action') return readRecentCommands()
  const next: PaletteRecent[] = [
    {
      kind: entry.kind,
      key: entry.key,
      label: entry.label,
      ...(entry.detail ? { detail: entry.detail } : {}),
      path: entry.path,
      at: Date.now()
    },
    ...readRecentCommands().filter((item) => item.key !== entry.key)
  ].slice(0, RECENT_LIMIT)
  try {
    window.localStorage.setItem(storageKeys.shell.recentCommands, JSON.stringify(next))
  } catch {
    // Private-mode storage failures must not break navigation.
  }
  return next
}

const RECENT_ICONS: Record<string, LucideIcon> = {
  model: Boxes,
  provider: Server,
  endpoint: Plug,
  request: FileText,
  route: Route,
  action: Search
}

/**
 * Rehydrates stored recents. Objects that disappeared from the current config
 * are kept but marked `unavailable`, which is the honest answer for a deleted
 * model/provider; request ids cannot be validated without a query, so they
 * stay selectable and the logs drawer reports a missing record.
 */
export function recentEntries(
  recents: PaletteRecent[],
  catalog: PaletteCatalog,
  t: Translate,
  available: Set<string> | null
): PaletteEntry[] {
  return recents.map((recent) => {
    const checkable = recent.kind === 'model' || recent.kind === 'provider' || recent.kind === 'endpoint'
    const unavailable = Boolean(checkable && available && !available.has(recent.key))
    return {
      key: recent.key,
      kind: recent.kind,
      label: recent.label,
      ...(recent.detail ? { detail: recent.detail } : {}),
      path: recent.path,
      icon: RECENT_ICONS[recent.kind] ?? Search,
      hint: unavailable
        ? t('app.commandPalette.unavailable')
        : t(`app.commandPalette.hints.${recent.kind === 'route' ? 'open' : recent.kind}`),
      unavailable
    }
  })
}

/** Keys of every catalog entity, used to validate recent entries. */
export function catalogKeys(catalog: PaletteCatalog): Set<string> {
  return new Set(
    [...catalog.models, ...catalog.providers, ...catalog.endpoints].map((entry) => entry.key)
  )
}
