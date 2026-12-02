# UX proposal v2 — audit and implementation contract

Review basis: original proposal 8379880, application baseline a7f58c8 (v0.17.5). Reviewed original SVG source, relevant backend and UI code, and rendered the revised SVGs at 1440×900. This review is an evaluation of a design proposal, not a claim that the existing application has implemented or passed these tests.

## Findings and corrections

| Finding | Correction in v2 |
| --- | --- |
| Reference images previously came from different products; individual SVGs lacked a shared reproducible design source. | Four originals only; common generator and design tokens. No external look-alike images as implementation targets. |
| Today and rolling 24h were mixed; graph lacked series legend and a plausible relation to daily token totals. | Today KPI and model usage, explicitly separate 14-day daily input/output chart with units, legend and final daily total 18.6M. Traces explicitly uses a rolling 24h filter. |
| Unknown cost and health could be mistaken for zero or active health probing. | Estimated spend, unpriced count, last observed status and TTFT; unknown/no sample stays unknown. |
| p50 metrics in the first design exceeded the verified API contract. | Avg TTFT/TPOT. Per-provider/model, same-window aggregation requires checking actual statistics scope. |
| Route preview had priority 10 while selected rule showed 20, and generic endpoint obscured independent fallback destinations. | Match row 2; explicit aggregate with ordered primary/fallback member; real model identifiers/labels across all pages. |
| A numerical priority column could imply arbitrary order dominates rule matching. | Show row/order, not invented priority. Actual matching and explanation delegated to backend simulator; exact/wildcard specificity and protocol scope are preserved. |
| Local GLM trace route and virtual aggregate were not represented in other pages. | Add local-default rule and coding-primary virtual row; same request records, costs and status semantics shared. |
| 429 was inconsistently colored. | Green 2xx, amber 429 rate limit, red other failure (example 503), gray unknown. 429 still counts as failed. |
| Excess helper copy, inconsistent table density, and Unicode icons could weaken visual cohesion. | Vector icons, shared shell, compact rows, restrained actions; preserve existing functional behavior. |

## Visual tokens (reference, not a mandatory rewrite)

- Background #F6F7FA, surface #FFFFFF, text #202532, muted #596476, secondary #667085, border #E2E5EC, accent #5B5BD6, selected #EDEDFF.
- Semantic foregrounds: normal #126D4D, rate limit #8A4F07, error #A62F3A. Status has text/code as well as color. Do not use color alone.
- Desktop sidebar 208px, header 64px, outer 24px, panel gap 16px, radius 8px; body 13–14px, auxiliary 11–12px, headline 27px; compact table 44–49px, model two-line row 64px in sample. Adapt density to viewport; do not hardcode SVG coordinates in React.
- Inter / Noto Sans SC for product text; tabular numbers and genuine monospace for IDs/URLs/JSON. Wireframes use Latin labels; implement zh/en with actual localized strings and check overflow.
- Existing themes and light/dark/system support must continue to work. Start with default minimal, not a tenth theme.

Contrast spot checks for primary text on white/selected, secondary on canvas, and semantic foreground/background pairs: 5.37, 4.64, 5.98, 4.64, 5.63, 5.94 and 6.14 (ratios, respectively for accent/white, accent/selected, muted/white, secondary/canvas, success, warning, error). These are selected pair checks, not WCAG certification. Full focus state, keyboard, dark-mode and responsive testing remains open.

## API and behavior contracts

1. Overview: existing dashboard summary and daily/model stats provide a starting point; daily vs rolling windows must be labeled. Show only verified totals, error denominators and token accounting. Cost means estimated cost of priced requests, not provider account balance. Use last observed request only where its provider scope is reliable; don't promise live health probes or per-provider p50.
2. Models: use providerId + modelId for identity; distinguish virtual aggregate configuration and physical members. Existing avgTtftMs and avgTpotMs are averages; verify the aggregation window and dimensions before attaching them to a provider-specific row. Mark unknown for unsupported or unavailable data. Do not double-count aggregate/member usage. Capabilities must distinguish declared vs tested.
3. Routing: per existing routing.rs, protocol-family rules first where applicable, then shared rules; within a map, exact matches precede wildcard matching, more-specific wildcard wins, insertion order breaks ties. Alias and direct/default fallback behavior must remain consistent with the actual resolver. Do not implement a second rule engine in the browser. Use api_routing_simulate and backend route plan; aggregate member ordering is a distinct concept from wildcard order. Dashed fallback line means configured candidate, not concurrent execution.
4. Traces: preserve log pagination, advanced filters, columns, export, original deep links and data protection. Do not invent live spans; derive status and stage from actual logs. Show sensitive payload only on opt-in, apply redaction, and do not expose key material. Sessions must use reliable correlation; gaps are not measured tool runtime.
5. UI migration: no forced new backend, preserve existing endpoints, authentication, drafts, i18n, themes, presets and destructive-operation protections. First implement shell/overview/log density; build on existing provider/route components; defer session aggregation, usage and access UX if backend or time-window scope requires work.

## Implementation gates (not yet completed)

- Render real React pages at 1440×900 and 1280×800, plus narrow/mobile; verify no clipping of long model names, Chinese text, cost values, error details and empty states.
- Run existing Playwright functional suites, then add data-rich fixtures and workflow tests: provider setup, model switch, route simulation, fallback inspection, API error diagnosis and filtered usage drilldown.
- Verify 429/5xx semantics, unknown and unpriced values, exact vs overlapping wildcard / protocol-scoped routing, successful and failed save, missing payload and concurrent sessions.
- Establish baseline task completion time / navigation count before comparing the new UI. Do not treat these concept images as an automatic acceptance test or production telemetry.

The original SVGs remain in Git history. Only the proposal branch is changed.
