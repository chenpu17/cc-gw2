/** Aggregate contract for `GET /api/sessions` (camelCase serde). */
export interface SessionSummary {
  sessionId: string
  /** Downstream key that owns the session; null = legacy row / wildcard. */
  apiKeyId: number | null
  apiKeyName: string | null
  requests: number
  failures: number
  inputTokens: number | null
  outputTokens: number | null
  cacheReadTokens: number | null
  cacheCreationTokens: number | null
  cacheWrite30mTokens: number | null
  cacheWrite12hTokens: number | null
  reasoningTokens: number | null
  firstSeen: number
  lastSeen: number
  clients: string[]
  models: string[]
  endpoints: string[]
  /** Query-time cost in the display currency; null = nothing priced. */
  cost: number | null
  /** Rows the pricing engine could not price (unknown model or missing usage). */
  unpricedRequests: number
}

export interface SessionsResponse {
  total: number
  items: SessionSummary[]
  costCurrency?: string
}
