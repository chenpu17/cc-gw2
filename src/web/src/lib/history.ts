/** react-router keeps its history index on `window.history.state.idx`. */
export function currentHistoryIdx(): number | null {
  const state = window.history.state as { idx?: unknown } | null
  return state && typeof state.idx === 'number' ? state.idx : null
}
