/**
 * Routing hit-simulation contract — mirrors the `RouteMatchReason` enum and
 * `RoutingSimulateResponse` from `cc-gw-core::routing` / the
 * `POST /api/routing/simulate` admin handler. Variant names and struct-variant
 * fields are both camelCase on the wire.
 */
export type RouteMatchReason =
  | { kind: 'modelRoute'; viaAlias: boolean }
  | { kind: 'directMatch' }
  | { kind: 'thinkingDefault' }
  | { kind: 'longContextDefault'; tokenEstimate: number; threshold: number }
  | { kind: 'completionDefault' }
  | { kind: 'fallback' }

export interface RoutingSimulateRequest {
  /** `"anthropic"` | `"openai"` | a custom-endpoint id */
  endpoint: string
  model?: string
  thinking?: boolean
  /**
   * Protocol family to simulate. Needed for unified custom endpoints, whose
   * routing table branches by family; omitted = the endpoint's first path
   * protocol (legacy behavior). Gemini is its own family: the gateway never
   * converts Gemini traffic, so it always resolves against Gemini routes.
   */
  protocol?: 'anthropic' | 'openai' | 'gemini'
  /** Optional request body; used only for the long-context token estimate. */
  body?: unknown
}

export interface RouteCandidate {
  providerId: string
  providerLabel: string
  modelId: string
}

export interface RoutingSimulateResponse {
  providerId: string
  providerLabel: string
  modelId: string
  reason: RouteMatchReason
  /**
   * Full failover candidate chain — an aggregated model expands to its member
   * backends in priority order; single-candidate routes report one entry.
   */
  candidates?: RouteCandidate[]
}
