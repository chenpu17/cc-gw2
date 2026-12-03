import { useTranslation } from 'react-i18next'
import { Search } from 'lucide-react'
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
  const dirty =
    filters.search.trim().length > 0 ||
    filters.providerId !== 'all' ||
    filters.protocol !== 'all' ||
    filters.status !== 'all'

  return (
    <Card variant="solid">
      <CardContent className="flex flex-col gap-3 p-4">
        <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-[minmax(0,1.6fr)_repeat(3,minmax(0,1fr))]">
          <div className="relative">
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
              className="pl-9"
            />
          </div>

          <Select
            value={filters.providerId}
            onValueChange={(value) => onFilterChange('providerId', value)}
          >
            <SelectTrigger aria-label={t('models.filters.provider')} className="text-xs">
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
            <SelectTrigger aria-label={t('models.filters.protocol')} className="text-xs">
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
            <SelectTrigger aria-label={t('models.filters.status')} className="text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('models.filters.statusAll')}</SelectItem>
              <SelectItem value="traffic">{t('models.filters.statusTraffic')}</SelectItem>
              <SelectItem value="failed">{t('models.filters.statusFailed')}</SelectItem>
            </SelectContent>
          </Select>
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
