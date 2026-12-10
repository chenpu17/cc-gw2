/**
 * Shareable workspace addresses.
 *
 * Scope lives in the URL (never in localStorage and never with secrets), so a
 * copied link, a reload and browser back/forward all restore the same view.
 * Keep these builders in one place so every entry point — usage tables,
 * dashboard cards, command palette — produces identical, encodable params.
 */

export interface LogsScopeLink {
  provider?: string
  model?: string
  endpoint?: string
  clientKind?: string
  session?: string
  apiKeys?: number[] | string
  status?: 'success' | 'error'
  from?: string
  to?: string
  q?: string
  requestId?: number
}

export function logsScopeHref(scope: LogsScopeLink): string {
  const params = new URLSearchParams()
  const set = (key: string, value: string | number | undefined) => {
    if (value === undefined || value === '') return
    params.set(key, String(value))
  }

  set('provider', scope.provider)
  set('model', scope.model)
  set('endpoint', scope.endpoint)
  set('clientKind', scope.clientKind)
  set('session', scope.session)
  if (Array.isArray(scope.apiKeys)) {
    const ids = scope.apiKeys.filter((id) => Number.isInteger(id) && id > 0)
    if (ids.length > 0) set('apiKeys', ids.join(','))
  } else {
    set('apiKeys', scope.apiKeys)
  }
  set('status', scope.status)
  set('from', scope.from)
  set('to', scope.to)
  set('q', scope.q)
  set('requestId', scope.requestId)

  const query = params.toString()
  return query ? `/logs?${query}` : '/logs'
}

export function modelDetailHref(providerId: string, modelId: string): string {
  const params = new URLSearchParams({ provider: providerId, model: modelId })
  return `/models?${params.toString()}`
}

function localDateString(date: Date): string {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(
    date.getDate()
  ).padStart(2, '0')}`
}

/**
 * Local-day range matching a stats window (`days: 7` = today plus the six
 * previous local days), so "view requests" from a usage row lands on the same
 * window that produced its numbers.
 */
export function usageWindowRange(days: number): { from: string; to: string } {
  const today = new Date()
  const start = new Date(today)
  start.setDate(start.getDate() - (Math.max(days, 1) - 1))
  return { from: localDateString(start), to: localDateString(today) }
}
