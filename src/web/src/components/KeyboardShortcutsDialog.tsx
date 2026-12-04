import { useTranslation } from 'react-i18next'
import { AppDialogBody, AppDialogContent, AppDialogHeader } from '@/components/DialogShell'
import { Dialog, DialogDescription, DialogTitle } from '@/components/ui/dialog'

/**
 * `g`-sequence destinations. Exported so the layout's key handler and this
 * dialog can never drift apart: one array is both the behaviour and the help.
 */
export const GO_SHORTCUTS = [
  { key: 'd', path: '/', labelKey: 'app.shortcuts.dashboard' },
  { key: 'l', path: '/logs', labelKey: 'app.shortcuts.logs' },
  { key: 'u', path: '/usage', labelKey: 'app.shortcuts.usage' },
  { key: 'e', path: '/events', labelKey: 'app.shortcuts.events' },
  { key: 'm', path: '/models', labelKey: 'app.shortcuts.models' },
  { key: 'p', path: '/providers', labelKey: 'app.shortcuts.providers' },
  { key: 'r', path: '/routing', labelKey: 'app.shortcuts.routing' },
  { key: 'k', path: '/api-keys', labelKey: 'app.shortcuts.apiKeys' },
  { key: 'a', path: '/access', labelKey: 'app.shortcuts.access' },
  { key: 's', path: '/settings', labelKey: 'app.shortcuts.settings' },
  { key: 'h', path: '/help', labelKey: 'app.shortcuts.help' }
] as const

function KeyCap({ children }: { children: string }) {
  return (
    <kbd className="rounded border border-border bg-secondary px-1.5 py-0.5 font-mono text-[10px] font-medium leading-none text-muted-foreground">
      {children}
    </kbd>
  )
}

interface KeyboardShortcutsDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

export function KeyboardShortcutsDialog({ open, onOpenChange }: KeyboardShortcutsDialogProps) {
  const { t } = useTranslation()

  const globalItems = [
    { keys: ['⌘K', 'Ctrl K'], label: t('app.shortcuts.palette') },
    { keys: ['?'], label: t('app.shortcuts.openHelp') },
    { keys: ['Esc'], label: t('app.shortcuts.close') }
  ]

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <AppDialogContent className="max-w-lg" data-testid="keyboard-shortcuts-dialog">
        <AppDialogHeader>
          <DialogTitle>{t('app.shortcuts.title')}</DialogTitle>
          <DialogDescription>{t('app.shortcuts.description')}</DialogDescription>
        </AppDialogHeader>
        <AppDialogBody className="space-y-5">
          <section>
            <h3 className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
              {t('app.shortcuts.global')}
            </h3>
            <ul className="mt-2 space-y-1.5">
              {globalItems.map((item) => (
                <li key={item.label} className="flex items-center justify-between gap-3 text-sm">
                  <span className="text-foreground">{item.label}</span>
                  <span className="flex shrink-0 items-center gap-1">
                    {item.keys.map((key) => (
                      <KeyCap key={key}>{key}</KeyCap>
                    ))}
                  </span>
                </li>
              ))}
            </ul>
          </section>

          <section>
            <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
              <h3 className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                {t('app.shortcuts.goto')}
              </h3>
              <span className="text-[11px] text-muted-foreground">
                {t('app.shortcuts.sequenceHint')}
              </span>
            </div>
            <ul className="mt-2 grid gap-x-6 gap-y-1.5 sm:grid-cols-2">
              {GO_SHORTCUTS.map((item) => (
                <li key={item.key} className="flex items-center justify-between gap-3 text-sm">
                  <span className="text-foreground">{t(item.labelKey)}</span>
                  <span className="flex shrink-0 items-center gap-1">
                    <KeyCap>g</KeyCap>
                    <KeyCap>{item.key}</KeyCap>
                  </span>
                </li>
              ))}
            </ul>
          </section>
        </AppDialogBody>
      </AppDialogContent>
    </Dialog>
  )
}
