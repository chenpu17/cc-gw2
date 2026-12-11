import { useEffect, useRef, useState, type RefObject } from 'react'
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import { MoreHorizontal, PanelLeftClose, PanelLeftOpen, Search } from 'lucide-react'
import { navGroups, navigationRoutes } from '@/app/routes'
import { GO_SHORTCUTS, KeyboardShortcutsDialog } from '@/components/KeyboardShortcutsDialog'
import { ThemeSwitcher } from '@/components/ThemeSwitcher'
import { LanguageSwitcher } from '@/components/LanguageSwitcher'
import { cn } from '@/lib/utils'
import { isMacPlatform, paletteShortcutLabel } from '@/lib/platform'
import { storageKeys } from '@/services/storageKeys'
import { Button } from '@/components/ui/button'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip'
import { useAuth } from '@/providers/AuthProvider'
import { BrandMark } from '@/components/BrandMark'
import { CommandPalette } from '@/components/CommandPalette'
import { useHeaderRpm } from '@/hooks/useHeaderRpm'

/** `lg` breakpoint as live state: below it the rail is always compact. */
function useWideViewport() {
  const [wide, setWide] = useState(() =>
    typeof window === 'undefined' ? true : window.matchMedia('(min-width: 1024px)').matches
  )
  useEffect(() => {
    const query = window.matchMedia('(min-width: 1024px)')
    const onChange = () => setWide(query.matches)
    query.addEventListener('change', onChange)
    return () => query.removeEventListener('change', onChange)
  }, [])
  return wide
}

function readRailCollapsed(): boolean {
  try {
    return window.localStorage.getItem(storageKeys.shell.navCollapsed) === '1'
  } catch {
    return false
  }
}

function isNavigationItemActive(pathname: string, item: (typeof navigationRoutes)[number]) {
  const matchPaths = item.nav.matchPaths ?? [item.path]
  return matchPaths.some((matchPath) => {
    if (matchPath === '/') return pathname === '/'
    return pathname.startsWith(matchPath)
  })
}

/** mobile bottom tab bar: the four core destinations + a "more" drawer entry */
// `/models` is the primary entry of the models/providers workspace; pointing
// the tab at `/providers` made the bar disagree with the page title.
const mobileTabPaths = ['/', '/logs', '/models', '/api-keys']

function GatewayBrandMark({ compact }: { compact?: boolean }) {
  return (
    <BrandMark
      className={cn(compact ? 'h-8 w-8' : 'h-9 w-9')}
      title="cc-gw"
    />
  )
}

function NavGroup({
  label,
  items,
  pathname,
  compact,
  onNavigate,
}: {
  label: string
  items: typeof navigationRoutes
  pathname: string
  compact?: boolean
  onNavigate?: () => void
}) {
  const { t } = useTranslation()
  if (items.length === 0) return null
  return (
    <div className="space-y-0.5">
      {!compact && (
        <p className="mb-1 px-3 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/50">
          {label}
        </p>
      )}
      {items.map((item) => {
        const Icon = item.nav.icon
        const isActive = isNavigationItemActive(pathname, item)
        const label = t(item.nav.labelKey)
        if (compact) {
          return (
            <Tooltip key={item.path}>
              <TooltipTrigger asChild>
                <NavLink
                  to={item.path}
                  onClick={onNavigate}
                  end={item.path === '/'}
                  className={cn(
                    'relative mx-1 flex items-center justify-center rounded-lg p-2 transition-colors',
                    isActive
                      ? 'bg-secondary text-foreground'
                      : 'text-muted-foreground hover:bg-secondary hover:text-foreground'
                  )}
                  aria-label={label}
                >
                  <span
                    aria-hidden
                    className={cn(
                      'absolute left-0 top-1/2 h-5 w-0.5 -translate-y-1/2 origin-left rounded-full bg-primary motion-surface',
                      isActive ? 'scale-x-100' : 'scale-x-0'
                    )}
                  />
                  <Icon className="h-5 w-5" aria-hidden="true" />
                </NavLink>
              </TooltipTrigger>
              <TooltipContent side="right">{label}</TooltipContent>
            </Tooltip>
          )
        }
        return (
          <NavLink
            key={item.path}
            to={item.path}
            onClick={onNavigate}
            end={item.path === '/'}
            className={cn(
              'relative mx-2 flex items-center gap-3 rounded-lg px-3 py-2 text-sm font-medium transition-colors',
              isActive
                ? 'bg-secondary text-foreground'
                : 'text-muted-foreground hover:bg-secondary hover:text-foreground'
            )}
          >
            <span
              aria-hidden
              className={cn(
                'absolute left-0 top-1/2 h-5 w-0.5 -translate-y-1/2 origin-left rounded-full bg-primary motion-surface',
                isActive ? 'scale-x-100' : 'scale-x-0'
              )}
            />
            <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span className="flex-1 truncate">{label}</span>
          </NavLink>
        )
      })}
    </div>
  )
}

function SidebarContent({
  compact,
  onToggle,
  onNavigate
}: {
  compact?: boolean
  /** Desktop rail toggle; omitted in the mobile drawer. */
  onToggle?: () => void
  onNavigate?: () => void
}) {
  const { t } = useTranslation()
  const location = useLocation()
  const { authEnabled, username } = useAuth()

  return (
    <div className={cn('flex h-full flex-col', compact ? 'items-center' : '')}>
      {/* Logo */}
      <div className={cn(
        'flex shrink-0 items-center border-b border-[color:var(--surface-border)]',
        compact ? 'h-12 w-full justify-center' : 'h-12 gap-3 px-4'
      )}>
        <GatewayBrandMark compact={compact} />
        {!compact && (
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 items-center gap-2">
              <p className="shrink-0 whitespace-nowrap text-sm font-semibold text-foreground" title={t('app.title')}>
                cc-gw
              </p>
              <span className="ml-auto inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md bg-success-bg px-1.5 py-0.5 text-[10px] font-medium text-success before:h-1.5 before:w-1.5 before:rounded-full before:bg-success before:animate-live-pulse">
                {t('app.online')}
              </span>
            </div>
          </div>
        )}
      </div>

      {/* Nav */}
      <div className={cn('flex-1 overflow-y-auto', compact ? 'w-full p-2' : 'space-y-4 p-3')}>
        {compact ? (
          <TooltipProvider delayDuration={0}>
            <div className="space-y-1">
              {navGroups.map((group, index) => (
                <div key={group.labelKey}>
                  {index > 0 && <div className="my-2 border-t border-border" />}
                  <NavGroup
                    label=""
                    items={navigationRoutes.filter((r) => group.paths.includes(r.path))}
                    pathname={location.pathname}
                    compact
                    onNavigate={onNavigate}
                  />
                </div>
              ))}
            </div>
          </TooltipProvider>
        ) : (
          <>
            {navGroups.map((group) => (
              <NavGroup
                key={group.labelKey}
                label={t(group.labelKey)}
                items={navigationRoutes.filter((r) => group.paths.includes(r.path))}
                pathname={location.pathname}
                onNavigate={onNavigate}
              />
            ))}
          </>
        )}
      </div>

      {/* Rail toggle — lets wide-screen users reclaim the 236px column
          instead of relying on a viewport breakpoint alone. */}
      {onToggle ? (
        <div className={cn('shrink-0 border-t border-border', compact ? 'p-2' : 'p-3')}>
          {compact ? (
            <TooltipProvider delayDuration={0}>
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    data-testid="nav-collapse-toggle"
                    onClick={onToggle}
                    aria-label={t('app.navToggle.expand')}
                    aria-expanded={false}
                    className="flex w-full items-center justify-center rounded-lg p-2 text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <PanelLeftOpen className="h-4 w-4" aria-hidden="true" />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right">{t('app.navToggle.expand')}</TooltipContent>
              </Tooltip>
            </TooltipProvider>
          ) : (
            <button
              type="button"
              data-testid="nav-collapse-toggle"
              onClick={onToggle}
              aria-label={t('app.navToggle.collapse')}
              aria-expanded={true}
              className="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-xs font-medium text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <PanelLeftClose className="h-4 w-4" aria-hidden="true" />
              <span>{t('app.navToggle.collapse')}</span>
            </button>
          )}
        </div>
      ) : null}

      {/* User footer */}
      {authEnabled && username && !compact && (
        <div className="shrink-0 border-t border-border p-3">
          <div className="flex items-center gap-2 rounded-lg px-2 py-2">
            <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-secondary text-xs font-medium text-muted-foreground">
              {username.slice(0, 2).toUpperCase()}
            </div>
            <span className="flex-1 truncate text-xs text-muted-foreground">{username}</span>
          </div>
        </div>
      )}
    </div>
  )
}

function MobileTabBar({
  onMore,
  moreButtonRef,
  moreExpanded
}: {
  onMore: () => void
  moreButtonRef?: RefObject<HTMLButtonElement>
  moreExpanded?: boolean
}) {
  const { t } = useTranslation()
  const location = useLocation()
  const tabs = navigationRoutes.filter((r) => mobileTabPaths.includes(r.path))

  return (
    <nav
      className="fixed inset-x-0 bottom-0 z-30 flex h-14 items-stretch border-t border-border bg-card/[var(--surface-alpha)] surface-blur pb-[env(safe-area-inset-bottom)] md:hidden"
      aria-label={t('nav.primary')}
    >
      {tabs.map((item) => {
        const Icon = item.nav.icon
        const isActive = isNavigationItemActive(location.pathname, item)
        return (
          <NavLink
            key={item.path}
            to={item.path}
            end={item.path === '/'}
            className={cn(
              'flex flex-1 flex-col items-center justify-center gap-0.5 text-[10px] font-medium transition-colors',
              isActive ? 'text-foreground' : 'text-muted-foreground'
            )}
            aria-current={isActive ? 'page' : undefined}
          >
            <Icon className="h-5 w-5" aria-hidden="true" />
            <span className="truncate">{t(item.nav.labelKey)}</span>
          </NavLink>
        )
      })}
      <button
        ref={moreButtonRef}
        type="button"
        onClick={onMore}
        aria-haspopup="dialog"
        aria-expanded={moreExpanded}
        className="flex flex-1 flex-col items-center justify-center gap-0.5 text-[10px] font-medium text-muted-foreground transition-colors"
      >
        <MoreHorizontal className="h-5 w-5" aria-hidden="true" />
        <span>{t('nav.more')}</span>
      </button>
    </nav>
  )
}

export function AppLayout() {
  const { t } = useTranslation()
  const location = useLocation()
  const [mobileNavOpen, setMobileNavOpen] = useState(false)
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [paletteShortcut] = useState(() => paletteShortcutLabel())
  const [shortcutsOpen, setShortcutsOpen] = useState(false)
  const navigate = useNavigate()
  const goSequenceRef = useRef<number | null>(null)
  const { authEnabled, username, logout } = useAuth()
  const [loggingOut, setLoggingOut] = useState(false)
  const rpm = useHeaderRpm()
  const mobileMoreButtonRef = useRef<HTMLButtonElement>(null)
  const mobileNavRef = useRef<HTMLDivElement>(null)
  const wideViewport = useWideViewport()
  const [navCollapsed, setNavCollapsed] = useState(readRailCollapsed)

  useEffect(() => {
    try {
      window.localStorage.setItem(storageKeys.shell.navCollapsed, navCollapsed ? '1' : '0')
    } catch {
      // Private-mode storage failures must not break the shell.
    }
  }, [navCollapsed])

  const compactSidebar = !wideViewport || navCollapsed

  useEffect(() => {
    setMobileNavOpen(false)
  }, [location.pathname])

  // Minimal focus management for the mobile drawer: Esc closes it, Tab cycles
  // inside it, background scrolling is locked, and focus returns to the
  // "More" tab on close. Without this, keyboard/SR users tabbed into the page
  // behind the open overlay.
  useEffect(() => {
    if (!mobileNavOpen) return
    const drawer = mobileNavRef.current
    if (!drawer) return
    const previouslyFocused = document.activeElement as HTMLElement | null
    const focusables = () =>
      Array.from(
        drawer.querySelectorAll<HTMLElement>('a[href], button:not([disabled]), [tabindex]:not([tabindex="-1"])')
      ).filter((element) => element.offsetParent !== null)

    focusables()[0]?.focus()

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        setMobileNavOpen(false)
        return
      }
      if (event.key !== 'Tab') return
      const items = focusables()
      if (items.length === 0) return
      const first = items[0]
      const last = items[items.length - 1]
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault()
        last.focus()
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault()
        first.focus()
      }
    }

    const previousOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.body.style.overflow = previousOverflow
      previouslyFocused?.focus?.()
    }
  }, [mobileNavOpen])

  // Global keyboard layer: ⌘K / Ctrl+K toggles the command palette, `?` opens
  // the shortcut sheet, and a `g` prefix followed by a letter jumps to a
  // workspace. Anything typed into a field or an open modal stays untouched.
  useEffect(() => {
    const goTargets: Record<string, string> = Object.fromEntries(
      GO_SHORTCUTS.map((item) => [item.key, item.path])
    )

    const onKey = (event: KeyboardEvent) => {
      // Only the platform's own modifier opens the palette. Accepting both
      // meant Ctrl+K on macOS was swallowed too, killing readline "kill line"
      // inside every text field.
      const paletteModifier = isMacPlatform() ? event.metaKey : event.ctrlKey
      if (paletteModifier && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        if (paletteOpen) {
          setPaletteOpen(false)
          return
        }
        // Another modal owns focus (provider editor, confirm dialog, …):
        // stacking the palette over it would steal the user's keyboard. A
        // dialog mid-close-animation is tagged data-state="closed"; treating
        // it as open made ⌘K dead for ~200ms right after an Escape.
        if (document.querySelector('[role="dialog"]:not([data-state="closed"])')) return
        setPaletteOpen(true)
        return
      }
      if (event.metaKey || event.ctrlKey || event.altKey) return

      const target = event.target
      const typing =
        target instanceof HTMLElement &&
        (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))
      if (typing) return

      // A modal owns the keyboard; only its own Escape handling applies.
      if (document.querySelector('[role="dialog"]:not([data-state="closed"])')) return

      if (event.key === '?') {
        event.preventDefault()
        setShortcutsOpen(true)
        return
      }

      if (event.key.toLowerCase() === 'g' && !event.shiftKey) {
        goSequenceRef.current = Date.now()
        return
      }

      const startedAt = goSequenceRef.current
      goSequenceRef.current = null
      if (!startedAt || Date.now() - startedAt > 1500 || event.shiftKey) return

      const path = goTargets[event.key.toLowerCase()]
      if (path) {
        event.preventDefault()
        navigate(path)
      }
    }

    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [navigate, paletteOpen])

  const handleLogout = async () => {
    if (loggingOut) return
    setLoggingOut(true)
    try { await logout() } finally { setLoggingOut(false) }
  }

  return (
    <div data-testid="app-shell" className="app-canvas flex h-screen overflow-hidden bg-background">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:absolute focus:z-50 focus:m-4 focus:rounded-md focus:bg-primary focus:px-4 focus:py-2 focus:text-primary-foreground"
      >
        {t('app.skipToContent')}
      </a>

      {/* Desktop sidebar: 236px, or a 56px icon rail that the user can pin.
          The md–lg range is always compact (no toggle), mobile uses the tab bar. */}
      <aside
        data-testid="app-sidebar"
        data-collapsed={compactSidebar ? 'true' : 'false'}
        className={cn(
          'hidden shrink-0 flex-col border-r border-border bg-card/[var(--surface-alpha)] surface-blur motion-surface md:flex',
          compactSidebar ? 'w-14' : 'w-[236px]'
        )}
      >
        <SidebarContent
          compact={compactSidebar}
          onToggle={wideViewport ? () => setNavCollapsed((previous) => !previous) : undefined}
        />
      </aside>

      {/* Main area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Header — mockup height:56px, solid panel bg (flat, no frosted) */}
        <header className="sticky top-0 z-30 flex h-14 shrink-0 items-center gap-3 border-b border-border bg-card/[var(--surface-alpha)] surface-blur px-4 lg:px-6">
          {/* No breadcrumb: the sidebar already marks the active item and its
              group, and the page's own <h1> (PageToolbar) names the screen one
              line below. Repeating it here was a third copy of the same fact. */}
          <div className="min-w-0 flex-1" />

          {/* Phones hide the header pill and the tab bar has no search slot:
              this icon is the only always-reachable palette entry there. */}
          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            data-testid="command-palette-trigger-mobile"
            aria-label={t('app.commandPalette.trigger')}
            className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md border border-border bg-secondary text-muted-foreground transition-colors hover:border-primary hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring md:hidden"
          >
            <Search className="h-4 w-4" aria-hidden="true" />
          </button>

          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            data-testid="command-palette-trigger"
            aria-label={t('app.commandPalette.trigger')}
            className="hidden h-8 shrink-0 items-center gap-2 rounded-md border border-border bg-secondary px-2.5 text-xs text-muted-foreground transition-colors hover:border-primary hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring md:inline-flex"
          >
            <Search className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t('app.commandPalette.trigger')}</span>
            <kbd className="rounded-[3px] border border-border bg-card px-1.5 py-px text-[10px] leading-none text-muted-foreground">{paletteShortcut}</kbd>
          </button>

          <div className="flex items-center gap-2">
            {/* Live throughput, deliberately quieter than the sidebar's single
                status pill — two identical pills for two different facts read
                as one ambiguous signal. Hidden on the dashboard, where the
                spotlight row already shows the same RPM as a real metric. */}
            {location.pathname === '/' ? null : (
              <span
                data-testid="header-rpm-badge"
                className="hidden items-center gap-1.5 text-[11px] font-medium text-muted-foreground before:h-1.5 before:w-1.5 before:rounded-full before:bg-muted-foreground/50 before:animate-live-pulse sm:inline-flex"
              >
                {t('app.liveRpm', { count: rpm })}
              </span>
            )}
            {authEnabled && username && (
              <span className="hidden text-xs text-muted-foreground sm:inline">
                {t('login.status', { username })}
              </span>
            )}
            {authEnabled && (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => void handleLogout()}
                disabled={loggingOut}
              >
                {loggingOut ? t('common.actions.loading') : t('common.actions.logout')}
              </Button>
            )}
            <LanguageSwitcher />
            <ThemeSwitcher />
          </div>
        </header>

        {/* Page content */}
        <main
          id="main-content"
          role="main"
          tabIndex={-1}
          className="flex min-h-0 flex-1 flex-col"
        >
          {/* data-testid: the visual suite injects CSS here to hand scroll
              ownership back to the document for full-page captures. */}
          <div data-testid="app-scroll" className="flex min-h-0 flex-1 flex-col overflow-y-auto px-4 pb-20 pt-4 md:pb-4 lg:px-6">
            <div className="mx-auto flex w-full max-w-[1600px] flex-1 flex-col">
              <Outlet />
            </div>
          </div>
        </main>
      </div>

      {/* Mobile bottom tab bar */}
      <MobileTabBar
        onMore={() => setMobileNavOpen(true)}
        moreButtonRef={mobileMoreButtonRef}
        moreExpanded={mobileNavOpen}
      />

      {/* Mobile "more" drawer */}
      {mobileNavOpen && (
        <div
          className="fixed inset-0 z-40 md:hidden"
          role="dialog"
          aria-modal="true"
          aria-label={t('nav.more')}
        >
          <div
            className="fixed inset-0 bg-background/95"
            onClick={() => setMobileNavOpen(false)}
          />
          <div
            ref={mobileNavRef}
            id="mobile-nav"
            className="fixed inset-y-0 left-0 w-[236px] bg-card/[var(--surface-alpha)] surface-blur shadow-[var(--surface-shadow-lg)] animate-in slide-in-from-left duration-200"
          >
            <SidebarContent onNavigate={() => setMobileNavOpen(false)} />
          </div>
        </div>
      )}

      <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} />
      <KeyboardShortcutsDialog open={shortcutsOpen} onOpenChange={setShortcutsOpen} />
    </div>
  )
}
