import { useTranslation } from 'react-i18next'
import { Link } from 'react-router-dom'
import { cn } from '@/lib/utils'

export type WorkspaceTab = 'models' | 'providers'

const TABS: Array<{ id: WorkspaceTab; to: string; labelKey: string }> = [
  { id: 'models', to: '/models', labelKey: 'models.tabs.models' },
  { id: 'providers', to: '/providers', labelKey: 'models.tabs.providers' }
]

/**
 * Shared tabs of the models/providers workspace. Both routes stay independently
 * routable (old deep links keep working) but read as two views of one workspace.
 */
export function WorkspaceTabs({ active }: { active: WorkspaceTab }) {
  const { t } = useTranslation()

  return (
    <div
      role="tablist"
      aria-label={t('models.title')}
      data-testid="workspace-tabs"
      className="flex max-w-full items-center gap-1 self-start overflow-x-auto rounded-lg bg-secondary p-1"
    >
      {TABS.map((tab) => {
        const selected = tab.id === active
        return (
          <Link
            key={tab.id}
            to={tab.to}
            role="tab"
            aria-selected={selected}
            data-testid={`workspace-tab-${tab.id}`}
            className={cn(
              'inline-flex h-8 shrink-0 items-center justify-center whitespace-nowrap px-3.5 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2',
              selected
                ? 'bg-foreground text-background'
                : 'text-muted-foreground hover:text-foreground'
            )}
          >
            {t(tab.labelKey)}
          </Link>
        )
      })}
    </div>
  )
}
