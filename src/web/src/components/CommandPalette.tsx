import { Fragment, useEffect, useMemo, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { useNavigate } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { Languages, Moon, Palette, Sun } from 'lucide-react'
import { navGroups, navigationRoutes } from '@/app/routes'
import { SKINS, useTheme } from '@/providers/ThemeProvider'
import { useApiQuery } from '@/hooks/useApiQuery'
import { gatewayApi } from '@/services/gateway'
import type { ApiError } from '@/services/api'
import { queryKeys } from '@/services/queryKeys'
import type { GatewayConfig } from '@/types/providers'
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator
} from '@/components/ui/command'
import {
  buildPaletteCatalog,
  catalogKeys,
  parseRequestId,
  readRecentCommands,
  recentEntries,
  rememberCommand,
  requestEntry,
  scoreEntry,
  type PaletteEntry,
  type PaletteRecent
} from './commandPalette/catalog'

export interface CommandPaletteProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

/** Rows per group while the query is empty; searching widens the window but
 * still caps the DOM so a 100+ model catalog never renders in one pass. */
const EMPTY_QUERY_LIMITS = { models: 8, providers: 6, endpoints: 6 } as const
const SEARCH_QUERY_LIMITS = { models: 50, providers: 20, endpoints: 20 } as const

/**
 * ⌘K / Ctrl+K command palette.
 *
 * Three layers, all resolved locally against the cached gateway config and a
 * small localStorage list of recent targets:
 *   1. recent model/provider/endpoint/request targets (no payloads, no keys),
 *   2. diagnostics shortcuts (failed requests, events, routing simulator, access),
 *   3. the searchable catalog: models (`provider:model`), providers, endpoints,
 *      workspace pages, plus a bare numeric request id → `/logs?requestId=`.
 *
 * Selecting an entry only navigates to the page that owns the object. The
 * palette never mutates configuration, reveals API keys, or reads log bodies;
 * a request id is handed to the logs drawer, which reports a missing record.
 */
export function CommandPalette({ open, onOpenChange }: CommandPaletteProps) {
  const { t, i18n } = useTranslation()
  const navigate = useNavigate()
  const { resolved, setMode, skin, setSkin } = useTheme()
  const [search, setSearch] = useState('')
  const [recents, setRecents] = useState<PaletteRecent[]>(() => readRecentCommands())
  const composingRef = useRef(false)
  const returnFocusRef = useRef<HTMLElement | null>(null)

  const configQuery = useApiQuery<GatewayConfig, ApiError>(
    queryKeys.config.full(),
    gatewayApi.configRequest(),
    { enabled: open, retry: false, staleTime: 30_000 }
  )
  const config = configQuery.data

  const catalog = useMemo(() => buildPaletteCatalog(config, t), [config, t])
  const availableKeys = useMemo(() => (config ? catalogKeys(catalog) : null), [config, catalog])
  const recentRows = useMemo(
    () => recentEntries(recents, catalog, t, availableKeys),
    [recents, catalog, t, availableKeys]
  )

  // Re-reading storage on every open picks up targets opened in another tab
  // and matches the "recent" promise; a fresh open also starts from an empty
  // query so the previous search never leaks into the next session.
  //
  // Focus is restored by hand: the palette has no Radix Dialog.Trigger (it is
  // opened from a shortcut or the header button), and Radix's default
  // close-autofocus only knows how to return to a registered trigger.
  useEffect(() => {
    if (open) {
      const active = document.activeElement
      returnFocusRef.current = active instanceof HTMLElement ? active : null
      setRecents(readRecentCommands())
      return
    }
    setSearch('')
    const target = returnFocusRef.current
    returnFocusRef.current = null
    if (target?.isConnected) target.focus()
  }, [open])

  const groups = useMemo(
    () =>
      navGroups.map((group) => ({
        label: t(group.labelKey),
        items: navigationRoutes
          .filter((route) => group.paths.includes(route.path))
          .map((route) => ({
            path: route.path,
            label: t(route.nav.labelKey),
            description: t(route.nav.descriptionKey),
            Icon: route.nav.icon
          }))
      })),
    [t]
  )

  const query = search.trim()
  const emptyQuery = query.length === 0
  const searching = !emptyQuery
  const requestId = parseRequestId(query)
  const requestEntries = useMemo(
    () => (requestId ? [requestEntry(requestId, t)] : []),
    [requestId, t]
  )

  // cmdk can only filter rows that are mounted, so capping the catalog before
  // handing it over made every entry past the cap unreachable: with 100+
  // models, the 51st could not be found by any query, and the "keep typing to
  // search everything" hint was false. Rank the *whole* catalog here and cap
  // only the rendered rows, reporting the matches that stayed hidden.
  const rank = (entries: PaletteEntry[], cap: number) => {
    if (emptyQuery) return { entries: entries.slice(0, cap), matched: entries.length, best: 1 }
    const scored = entries
      .map((entry, index) => ({ entry, index, score: scoreEntry(entry, query) }))
      .filter((item) => item.score > 0)
      .sort((left, right) => right.score - left.score || left.index - right.index)
    return {
      entries: scored.slice(0, cap).map((item) => item.entry),
      matched: scored.length,
      best: scored[0]?.score ?? 0
    }
  }

  const limits = emptyQuery ? EMPTY_QUERY_LIMITS : SEARCH_QUERY_LIMITS
  const models = rank(catalog.models, limits.models)
  const providers = rank(catalog.providers, limits.providers)
  const endpoints = rank(catalog.endpoints, limits.endpoints)
  const diagnostics = rank(catalog.diagnostics, Number.POSITIVE_INFINITY)

  const close = () => onOpenChange(false)

  const run = (action: () => void) => {
    // An IME candidate window owns Enter; cmdk must not treat the composing
    // Enter as "open the highlighted row".
    if (composingRef.current) return
    close()
    action()
  }

  const openEntry = (entry: PaletteEntry) => {
    if (entry.unavailable) return
    if (entry.kind !== 'action') setRecents(rememberCommand(entry))
    run(() => navigate(entry.path))
  }

  const renderRow = (entry: PaletteEntry) => {
    const Icon = entry.icon
    return (
      <CommandItem
        key={entry.key}
        value={`${entry.label} ${entry.detail ?? ''} ${entry.keywords ?? ''} ${entry.path}`}
        disabled={entry.unavailable}
        onSelect={() => openEntry(entry)}
        data-testid={`command-item-${entry.kind}`}
        data-command-key={entry.key}
        data-unavailable={entry.unavailable ? 'true' : undefined}
      >
        <Icon className="mr-2 h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate">{highlight(entry.label, query)}</span>
          {entry.detail ? (
            <span className="truncate text-[11px] text-muted-foreground">
              {highlight(entry.detail, query)}
            </span>
          ) : null}
        </span>
        <span className="ml-3 shrink-0 text-[10px] text-muted-foreground">{entry.hint}</span>
      </CommandItem>
    )
  }

  const renderLimitHint = (kind: 'models' | 'providers' | 'endpoints', remaining: number) =>
    remaining > 0 ? (
      <CommandItem
        key={`limit-${kind}`}
        value={`__more_${kind}`}
        disabled
        data-testid={`command-more-${kind}`}
        className="text-[11px] text-muted-foreground"
      >
        {searching
          ? t('app.commandPalette.searchLimitHint', { count: remaining })
          : t('app.commandPalette.limitHint', { count: remaining })}
      </CommandItem>
    ) : null

  const catalogHint =
    configQuery.isPending ? (
      <CommandItem value="__catalog_loading" disabled data-testid="command-catalog-loading">
        {t('app.commandPalette.loadingCatalog')}
      </CommandItem>
    ) : configQuery.isError ? (
      <>
        <CommandItem value="__catalog_error" disabled data-testid="command-catalog-error">
          {t('app.commandPalette.catalogError')}
        </CommandItem>
        <CommandItem value="__catalog_retry" onSelect={() => void configQuery.refetch()}>
          {t('app.commandPalette.retry')}
        </CommandItem>
      </>
    ) : catalog.models.length === 0 ? (
      <CommandItem
        value="__no_providers"
        disabled
        data-testid="command-no-providers"
      >
        {t('app.commandPalette.noProviders')}
      </CommandItem>
    ) : null

  type Section = {
    id: string
    heading: string
    testId?: string
    head?: ReactNode
    entries: PaletteEntry[]
    foot?: ReactNode
    /** Canonical position: identity first, then catalog breadth, then pages. */
    order: number
    /** Best match inside the section; orders groups while searching. */
    score: number
    /** Separator above the group in the empty-query layout. */
    separatorBefore: boolean
  }

  const workspaceSections: Section[] = groups
    .map((group, index) => {
      const ranked = rank(
        group.items.map((item) => ({
          key: `route:${item.path}`,
          kind: 'action' as const,
          label: item.label,
          detail: item.description,
          path: item.path,
          icon: item.Icon,
          hint: t('app.commandPalette.hints.open')
        })),
        Number.POSITIVE_INFINITY
      )
      return {
        id: `workspace-${index}`,
        heading: group.label,
        testId: 'command-group-workspace',
        entries: ranked.entries,
        order: 50 + index,
        score: ranked.best,
        separatorBefore: index === 0
      }
    })
    .filter((section) => section.entries.length > 0)

  const sections: Section[] = (
    [
      {
        id: 'diagnostics',
        heading: t('app.commandPalette.groups.diagnostics'),
        entries: diagnostics.entries,
        order: 10,
        score: diagnostics.best,
        separatorBefore: false
      },
      {
        id: 'models',
        heading: t('app.commandPalette.groups.models'),
        testId: 'command-group-models',
        head: catalogHint,
        entries: models.entries,
        foot: renderLimitHint('models', models.matched - models.entries.length),
        order: 20,
        score: models.best,
        separatorBefore: true
      },
      {
        id: 'providers',
        heading: t('app.commandPalette.groups.providers'),
        testId: 'command-group-providers',
        entries: providers.entries,
        foot: renderLimitHint('providers', providers.matched - providers.entries.length),
        order: 30,
        score: providers.best,
        separatorBefore: false
      },
      {
        id: 'endpoints',
        heading: t('app.commandPalette.groups.endpoints'),
        testId: 'command-group-endpoints',
        entries: endpoints.entries,
        foot: renderLimitHint('endpoints', endpoints.matched - endpoints.entries.length),
        order: 40,
        score: endpoints.best,
        separatorBefore: false
      },
      ...workspaceSections
    ] as Section[]
  )
    // While searching, an exact entity beats a group that only has fuzzy
    // matches, no matter which group it lives in. Empty-query order stays the
    // canonical one (recents → diagnostics → catalog → pages).
    .filter((section) => section.entries.length > 0 || Boolean(section.head))
    .sort((left, right) =>
      searching ? right.score - left.score || left.order - right.order : left.order - right.order
    )

  const actionCandidates: Array<{ entry: PaletteEntry; select: () => void }> = [
    {
      entry: {
        key: 'action:toggle-theme',
        kind: 'action',
        label: t('app.commandPalette.toggleTheme'),
        path: '',
        icon: resolved === 'dark' ? Sun : Moon,
        hint: ''
      },
      select: () => setMode(resolved === 'dark' ? 'light' : 'dark')
    },
    {
      entry: {
        key: 'action:next-skin',
        kind: 'action',
        label: t('app.commandPalette.nextSkin'),
        path: '',
        icon: Palette,
        hint: ''
      },
      select: () => setSkin(SKINS[(SKINS.indexOf(skin) + 1) % SKINS.length])
    },
    {
      entry: {
        key: 'action:switch-language',
        kind: 'action',
        label: t('app.commandPalette.switchLanguage'),
        path: '',
        icon: Languages,
        hint: ''
      },
      select: () => {
        const next = i18n.language.startsWith('zh') ? 'en' : 'zh'
        void i18n.changeLanguage(next)
      }
    }
  ]
  const actionEntries = actionCandidates.filter(
    ({ entry }) => !searching || scoreEntry(entry, query) > 0
  )

  return (
    <CommandDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('app.commandPalette.title')}
      shouldFilter={false}
    >
      <CommandInput
        placeholder={t('app.commandPalette.placeholder')}
        value={search}
        onValueChange={setSearch}
        onCompositionStart={() => {
          composingRef.current = true
        }}
        onCompositionEnd={() => {
          composingRef.current = false
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || composingRef.current) {
            event.stopPropagation()
          }
        }}
      />
      <CommandList>
        <CommandEmpty>{t('app.commandPalette.empty')}</CommandEmpty>

        {requestEntries.length > 0 ? (
          <CommandGroup heading={t('app.commandPalette.groups.request')}>
            {requestEntries.map(renderRow)}
          </CommandGroup>
        ) : null}

        {emptyQuery && recentRows.length > 0 ? (
          <>
            <CommandGroup
              heading={t('app.commandPalette.groups.recent')}
              data-testid="command-group-recent"
            >
              {recentRows.map(renderRow)}
            </CommandGroup>
            <CommandSeparator />
          </>
        ) : null}

        {sections.map((section, index) => (
          <Fragment key={section.id}>
            {(searching ? index > 0 : section.separatorBefore) ? <CommandSeparator /> : null}
            <CommandGroup heading={section.heading} data-testid={section.testId}>
              {section.head}
              {section.entries.map(renderRow)}
              {section.foot}
            </CommandGroup>
          </Fragment>
        ))}

        {actionEntries.length > 0 ? (
          <>
            <CommandSeparator />
            <CommandGroup heading={t('app.commandPalette.actions')}>
              {actionEntries.map(({ entry, select }) => {
                const Icon = entry.icon
                return (
                  <CommandItem
                    key={entry.key}
                    value={entry.label}
                    onSelect={() => run(select)}
                    data-testid={`command-item-${entry.kind}`}
                    data-command-key={entry.key}
                  >
                    <Icon
                      className="mr-2 h-4 w-4 shrink-0 text-muted-foreground"
                      aria-hidden="true"
                    />
                    <span className="flex-1">{entry.label}</span>
                  </CommandItem>
                )
              })}
            </CommandGroup>
          </>
        ) : null}
      </CommandList>
      {/* Pinned under the scroll area: the key hints must stay visible even
          when a long catalog scrolls. */}
      <div
        className="flex shrink-0 items-center gap-3 border-t border-border px-3 py-2 text-[10px] text-muted-foreground"
        data-testid="command-palette-footer"
      >
        <span>
          <kbd className="mr-1 rounded-[3px] border border-border bg-card px-1 py-px">↑↓</kbd>
          {t('app.commandPalette.footerSelect')}
        </span>
        <span>
          <kbd className="mr-1 rounded-[3px] border border-border bg-card px-1 py-px">Enter</kbd>
          {t('app.commandPalette.footerOpen')}
        </span>
        <span>
          <kbd className="mr-1 rounded-[3px] border border-border bg-card px-1 py-px">Esc</kbd>
          {t('app.commandPalette.footerClose')}
        </span>
      </div>
    </CommandDialog>
  )
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/** Marks every query token occurrence in a label/detail line. */
function highlight(text: string, search: string): ReactNode {
  const tokens = search
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    // Full-width IME input is normalized before matching, so the highlight
    // must use the same normalization or it underlines nothing.
    .map((token) => escapeRegExp(token.normalize('NFKC')))
  if (tokens.length === 0) return text
  const parts = text.split(new RegExp(`(${tokens.join('|')})`, 'gi'))
  return parts.map((part, index) =>
    index % 2 === 1 ? (
      <mark
        key={`${part}-${index}`}
        className="rounded-[2px] bg-transparent font-semibold text-foreground underline decoration-primary decoration-2 underline-offset-2"
      >
        {part}
      </mark>
    ) : (
      part
    )
  )
}
