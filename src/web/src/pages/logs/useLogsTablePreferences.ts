import { useCallback, useMemo } from 'react'
import { useHorizontalScrollHint } from '@/hooks/useHorizontalScrollHint'
import { usePersistentState } from '@/hooks/usePersistentState'
import { storageKeys } from '@/services/storageKeys'
import {
  DEFAULT_VISIBLE_COLUMNS,
  LOG_COLUMN_ORDER,
  loadStoredDensity,
  type LogColumnId,
  type RowDensity
} from './shared'
import { useResponsiveLogColumns } from './useResponsiveLogColumns'

/** v2 key (pre-billing); its value migrates into v3 on first read. */
const LEGACY_VISIBLE_COLUMNS_V2 = 'cc-gw.logs.visible-columns-v2'
/**
 * One-shot flag for the shipped-full-default → compact-default migration.
 * Without it, re-running the migration on every read would also rewrite a
 * deliberate "all columns" selection (which is byte-identical to the old
 * shipped default) back to the compact set on the next visit.
 */
const SHIPPED_DEFAULT_MIGRATED_KEY = 'cc-gw.logs.column-default-migrated'

/**
 * The shipped default used to be "every column", so anyone who never touched
 * the picker has exactly `LOG_COLUMN_ORDER` stored (including users whose v3
 * value was written by the previous default).
 */
function isShippedFullDefault(columns: LogColumnId[]): boolean {
  return (
    columns.length === LOG_COLUMN_ORDER.length &&
    LOG_COLUMN_ORDER.every((id, index) => columns[index] === id)
  )
}

function markShippedDefaultMigrated() {
  try {
    window.localStorage.setItem(SHIPPED_DEFAULT_MIGRATED_KEY, '1')
  } catch {
    // Storage unavailable: comparing every read is harmless because there is
    // no persisted selection to preserve.
  }
}

/**
 * One-shot conversion of the old "every column" default into the compact key
 * columns. Runs only while the flag is unset; without the flag, a deliberate
 * "all columns" selection (byte-identical to the old default) would be
 * rewritten on every later visit.
 */
function migrateShippedFullDefault(columns: LogColumnId[]): LogColumnId[] {
  if (typeof window === 'undefined') return columns
  try {
    if (window.localStorage.getItem(SHIPPED_DEFAULT_MIGRATED_KEY) === '1') {
      return columns
    }
  } catch {
    // Fall through and compare; see markShippedDefaultMigrated.
  }
  markShippedDefaultMigrated()
  return isShippedFullDefault(columns) ? DEFAULT_VISIBLE_COLUMNS : columns
}

/**
 * v3 first-run migration: carry over the user's v2 column selection (filtered
 * to known v3 ids) and default the new `cost` column ON — existing users see
 * the billing column without touching their other choices. No v2 value →
 * defaults. Invalid/empty v2 → defaults.
 */
function migrateVisibleColumns(): LogColumnId[] {
  if (typeof window === 'undefined') return DEFAULT_VISIBLE_COLUMNS
  // No v3 value yet: this load installs the compact default, so the one-shot
  // migration is spent here. Otherwise the deserializer (which alone sees the
  // v3 value) owns the flag decision.
  let rawV3: string | null = null
  try {
    rawV3 = window.localStorage.getItem(storageKeys.logs.visibleColumns)
  } catch {
    // Storage disabled; fall through to the defaults below.
  }
  if (rawV3 === null) markShippedDefaultMigrated()

  const raw = window.localStorage.getItem(LEGACY_VISIBLE_COLUMNS_V2)
  if (!raw) return DEFAULT_VISIBLE_COLUMNS
  try {
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return DEFAULT_VISIBLE_COLUMNS
    const migrated = parsed.filter((value): value is LogColumnId =>
      LOG_COLUMN_ORDER.includes(value)
    )
    if (migrated.length === 0) return DEFAULT_VISIBLE_COLUMNS
    if (!migrated.includes('cost')) migrated.push('cost')
    const sorted = migrated.sort(
      (a, b) => LOG_COLUMN_ORDER.indexOf(a) - LOG_COLUMN_ORDER.indexOf(b)
    )
    // The v2 value is the fallback initializer and is evaluated even when a v3
    // value exists, so it must not touch the one-shot migration flag — the v3
    // deserializer decides that.
    return isShippedFullDefault(sorted) ? DEFAULT_VISIBLE_COLUMNS : sorted
  } catch {
    return DEFAULT_VISIBLE_COLUMNS
  }
}

export function useLogsTablePreferences() {
  const [rowDensity, setRowDensity] = usePersistentState<RowDensity>(
    storageKeys.logs.density,
    loadStoredDensity,
    {
      serialize: (value) => value,
      deserialize: (raw) => (raw === 'compact' ? 'compact' : 'comfortable')
    }
  )
  const [visibleColumns, setVisibleColumns] = usePersistentState<LogColumnId[]>(
    storageKeys.logs.visibleColumns,
    migrateVisibleColumns,
    {
      serialize: JSON.stringify,
      deserialize: (raw) => {
        try {
          const parsed = JSON.parse(raw)
          if (!Array.isArray(parsed)) return DEFAULT_VISIBLE_COLUMNS
          const next = parsed.filter((value): value is LogColumnId => LOG_COLUMN_ORDER.includes(value))
          return next.length > 0 ? migrateShippedFullDefault(next) : DEFAULT_VISIBLE_COLUMNS
        } catch {
          return DEFAULT_VISIBLE_COLUMNS
        }
      }
    }
  )
  const { scrollRef: tableScrollRef, showScrollHint } = useHorizontalScrollHint<HTMLDivElement>()
  const responsive = useResponsiveLogColumns(tableScrollRef, visibleColumns)

  const visibleColumnSet = useMemo(() => new Set(visibleColumns), [visibleColumns])
  const visibleColumnCount = visibleColumns.length + 2

  const toggleColumn = useCallback((column: LogColumnId) => {
    setVisibleColumns((previous) => {
      if (previous.includes(column)) {
        if (previous.length === 1) return previous
        return previous.filter((item) => item !== column)
      }

      const next = [...previous, column]
      next.sort((a, b) => LOG_COLUMN_ORDER.indexOf(a) - LOG_COLUMN_ORDER.indexOf(b))
      return next
    })
  }, [])

  const resetVisibleColumns = useCallback(() => {
    setVisibleColumns(DEFAULT_VISIBLE_COLUMNS)
  }, [])

  return {
    autoHiddenColumns: responsive.autoHiddenColumns,
    effectiveVisibleColumns: responsive.effectiveVisibleColumns,
    effectiveVisibleColumnCount: responsive.effectiveVisibleColumnCount,
    effectiveVisibleColumnSet: responsive.effectiveVisibleColumnSet,
    resetVisibleColumns,
    rowDensity,
    setRowDensity,
    showScrollHint,
    tableScrollRef,
    toggleColumn,
    visibleColumnCount,
    visibleColumns,
    visibleColumnSet
  }
}
