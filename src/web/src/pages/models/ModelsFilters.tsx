import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Search, SlidersHorizontal } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import type { ModelFilters } from './types'

interface ModelsFiltersProps {
  filters: ModelFilters
  providerOptions: Array<{ value: string; label: string }>
  resultCount: number
  onFilterChange: <K extends keyof ModelFilters>(key: K, value: ModelFilters[K]) => void
  onReset: () => void
}

export function ModelsFilters({
  filters,
  providerOptions,
  resultCount,
  onFilterChange,
  onReset
}: ModelsFiltersProps) {
  const { t } = useTranslation()
  // Narrow screens keep only the search box in view; the three selects live
  // behind a toggle so they don't eat the catalog's first screen.
  const [filtersOpen, setFiltersOpen] = useState(false)
  const activeConditionCount = [
    filters.providerId !== 'all',
    filters.protocol !== 'all',
    filters.status !== 'all'
  ].filter(Boolean).length
  const dirty =
    filters.search.trim().length > 0 ||
    filters.providerId !== 'all' ||
    filters.protocol !== 'all' ||
    filters.status !== 'all'

  return (
    <Card variant="solid">
      <CardContent className="flex flex-col gap-3 p-4">
        <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-[minmax(0,1.6fr)_repeat(3,minmax(0,1fr))]">
          <div className="flex min-w-0 gap-2">
            <div className="relative min-w-0 flex-1">
              <Search
                className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                value={filters.search}
                onChange={(event) => onFilterChange('search', event.target.value)}
                placeholder={t('models.filters.searchPlaceholder')}
                aria-label={t('models.filters.searchPlaceholder')}
                data-testid="models-search"
                className="h-11 pl-9 sm:h-9"
              />
            </div>
            <Button
              type="button"
              variant="outline"
              className="h-11 shrink-0 px-3 sm:hidden"
              aria-expanded={filtersOpen}
              aria-controls="models-filter-conditions"
              data-testid="models-filter-toggle"
              onClick={() => setFiltersOpen((open) => !open)}
            >
              <SlidersHorizontal className="h-4 w-4" aria-hidden="true" />
              <span>{t('models.filters.toggle')}</span>
              {activeConditionCount > 0 ? (
                <Badge variant="secondary" className="px-1.5 text-[10px] tabular-nums">
                  {activeConditionCount}
                </Badge>
              ) : null}
            </Button>
          </div>

          <div
            id="models-filter-conditions"
            data-testid="models-filter-conditions"
            className={cn('contents', !filtersOpen && 'hidden sm:contents')}
          >
            <Select
              value={filters.providerId}
              onValueChange={(value) => onFilterChange('providerId', value)}
            >
              <SelectTrigger
                aria-label={t('models.filters.provider')}
                className="h-11 text-xs sm:h-9"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t('models.filters.providerAll')}</SelectItem>
                {providerOptions.map((option) => (
                  <SelectItem key={option.value} value={option.value}>
                    {option.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>

            <Select
              value={filters.protocol}
              onValueChange={(value) =>
                onFilterChange('protocol', value as ModelFilters['protocol'])
              }
            >
              <SelectTrigger
                aria-label={t('models.filters.protocol')}
                className="h-11 text-xs sm:h-9"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t('models.filters.protocolAll')}</SelectItem>
                <SelectItem value="anthropic">{t('models.filters.protocolAnthropic')}</SelectItem>
                <SelectItem value="openai">{t('models.filters.protocolOpenai')}</SelectItem>
                <SelectItem value="gemini">{t('models.filters.protocolGemini')}</SelectItem>
              </SelectContent>
            </Select>

            <Select
              value={filters.status}
              onValueChange={(value) => onFilterChange('status', value as ModelFilters['status'])}
            >
              <SelectTrigger
                aria-label={t('models.filters.status')}
                className="h-11 text-xs sm:h-9"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t('models.filters.statusAll')}</SelectItem>
                <SelectItem value="traffic">{t('models.filters.statusTraffic')}</SelectItem>
                <SelectItem value="failed">{t('models.filters.statusFailed')}</SelectItem>
              </SelectContent>
            </Select>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
          <span data-testid="models-result-count">
            {t('models.filters.resultCount', { count: resultCount })}
          </span>
          {dirty ? (
            <Button type="button" variant="ghost" size="sm" onClick={onReset}>
              {t('models.filters.reset')}
            </Button>
          ) : null}
        </div>
      </CardContent>
    </Card>
  )
}
