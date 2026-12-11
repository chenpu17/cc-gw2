import { test as base, expect, type Locator, type Page, type Route, type TestInfo } from '@playwright/test'

export { expect }

export type VisualLocale = 'zh' | 'en'

/**
 * Anchor for normalized stats dates (see `pinStatsCalendar`).
 *
 * The daily-trend charts label their x axis with the server's local dates
 * (`MM-DD`), and the fixture seeds history relative to *today*. A baseline
 * captured on the 10th therefore disagrees with a run on the 11th: every label
 * shifts by a day and the gate fails until someone regenerates it. Rewriting
 * the stats payloads to a fixed calendar keeps the relative shape (gaps, day
 * count, in-window totals) while making the rendered labels stable forever.
 * The anchor is deliberately a date in the past so a stale baseline is
 * recognizable as fixture data, not mistaken for real traffic.
 */
const FIXED_STATS_TODAY = '2026-06-15'

function localToday(): string {
  const now = new Date()
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(
    now.getDate()
  ).padStart(2, '0')}`
}

/** Shift one `YYYY-MM-DD` value by the same number of days the run's date
 *  differs from the fixed anchor, so every response lands on one calendar. */
function shiftStatsDate(value: string, today: string): string {
  const [year, month, day] = value.split('-').map(Number)
  const [refYear, refMonth, refDay] = today.split('-').map(Number)
  const [anchorYear, anchorMonth, anchorDay] = FIXED_STATS_TODAY.split('-').map(Number)
  const offset = Date.UTC(year, month - 1, day) - Date.UTC(refYear, refMonth - 1, refDay)
  const shifted = new Date(Date.UTC(anchorYear, anchorMonth - 1, anchorDay) + offset)
  return `${shifted.getUTCFullYear()}-${String(shifted.getUTCMonth() + 1).padStart(2, '0')}-${String(
    shifted.getUTCDate()
  ).padStart(2, '0')}`
}

function shiftStatsDates(node: unknown, today: string): void {
  if (Array.isArray(node)) {
    for (const item of node) shiftStatsDates(item, today)
    return
  }
  if (!node || typeof node !== 'object') return
  for (const [key, value] of Object.entries(node as Record<string, unknown>)) {
    if (key === 'date' && typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(value)) {
      ;(node as Record<string, unknown>)[key] = shiftStatsDate(value, today)
    } else {
      shiftStatsDates(value, today)
    }
  }
}

/** Rewrite the `date` fields of a stats response onto `FIXED_STATS_TODAY`. */
async function pinStatsCalendar(route: Route, today: string): Promise<void> {
  const response = await route.fetch()
  if (!response.ok()) {
    await route.fulfill({ response })
    return
  }
  let json: unknown
  try {
    json = await response.json()
  } catch {
    await route.fulfill({ response })
    return
  }
  shiftStatsDates(json, today)
  await route.fulfill({ response, json })
}

/**
 * Visual-regression `test` controller.
 *
 * Pins BOTH visual axes to the baseline family, deterministically:
 *
 * 1. Locale. The app's i18n (`src/web/src/i18n/index.ts`) ignores
 *    `navigator.language` and reads `localStorage['cc-gw-language']` exactly
 *    once at module init, defaulting to zh — and persists whatever it resolved
 *    back to storage. Playwright's `context.locale`/`colorScheme` use options
 *    therefore have no effect, and a pre-paint `context.addInitScript` races
 *    with that init often enough to render zh (which then self-persists,
 *    corrupting later reloads). Half of en captures came out zh, so baselines
 *    were non-deterministic.
 *
 * 2. Theme family + color mode. The app persists `cc-gw-theme` and
 *    `cc-gw-skin` on every load (`usePersistentState` writes on mount), and
 *    the switcher UI writes them on click. Baselines must always render
 *    light + minimal regardless of what a previous test or a future default
 *    flip leaves in storage.
 *
 * Fix for all three: override the `page` fixture so every `page.goto`
 * re-writes the storage keys AFTER first paint and reloads once. The second
 * load re-inits the app against the pinned values — deterministic. (zh +
 * light + minimal are also the app defaults, so for them the reload merely
 * re-renders the same thing; the pin is insurance, not a behavior change.)
 *
 * The same fixture also pins the stats calendar (`pinStatsCalendar`), so the
 * daily-trend axis cannot shift when the suite runs on a different day than
 * the baselines were captured.
 */
const MASK_CSS = [
  '[data-visual-volatile="true"] { visibility: hidden !important; font-size: 0 !important; line-height: 0 !important; }',
  '[data-visual-volatile="text"] { color: transparent !important; }',
].join('\n')

/** Install the mask on every document, including reloads and later `goto`s. */
async function installVolatileMask(page: Page): Promise<void> {
  await page.addInitScript((css) => {
    const install = () => {
      if (document.getElementById('cc-gw-visual-mask')) return
      const style = document.createElement('style')
      style.id = 'cc-gw-visual-mask'
      style.textContent = css
      document.head?.appendChild(style)
    }
    if (document.head) install()
    else document.addEventListener('DOMContentLoaded', install, { once: true })
  }, MASK_CSS)
}

export const visualTest = base.extend<{ page: Page }>({
  page: async ({ page }, use, testInfo) => {
    const locale = currentLocale(testInfo)
    // One clock read per page: re-deriving "today" inside each route handler
    // lets a screenshot that straddles local midnight mix two calendars.
    const today = localToday()
    // The two endpoints that surface server-computed dates in the UI: the
    // dashboard summary (14-day trend + busiest day) and the usage trend.
    await page.route('**/api/dashboard/summary**', (route) => pinStatsCalendar(route, today))
    await page.route('**/api/stats/daily**', (route) => pinStatsCalendar(route, today))
    // Volatile rows (`data-visual-volatile`) must be masked on *every*
    // document, not only where a spec remembers to call the helper: an
    // `addStyleTag` from the test body dies on reload, and the overlay spec
    // only called it once, so committed baselines kept the capture time and
    // run date.
    await installVolatileMask(page)
    const realGoto = page.goto.bind(page) as Page['goto']
    const pinnedGoto: Page['goto'] = async (url, options) => {
      const response = await realGoto(url, options)
      await page.evaluate((lng) => {
        try {
          window.localStorage.setItem('cc-gw-language', lng)
          window.localStorage.setItem('cc-gw-theme', 'light')
          window.localStorage.setItem('cc-gw-skin', 'minimal')
        } catch {
          // storage may be unavailable on about:blank — ignore
        }
      }, locale)
      await page.reload()
      return response
    }
    page.goto = pinnedGoto
    await use(page)
  },
})

export function currentLocale(testInfo: TestInfo): VisualLocale {
  const raw = testInfo.project?.metadata?.locale
  return raw === 'en' ? 'en' : 'zh'
}

/**
 * Dashboard/Events hold SSE long connections, so `networkidle` never resolves.
 * Use `load` + font readiness + a fixed settle window instead.
 */
export async function waitForVisualReady(page: Page, anchor: Locator): Promise<void> {
  await anchor.waitFor({ state: 'visible' })
  await page.waitForLoadState('load')
  await page.evaluate(async () => {
    if ('fonts' in document) {
      await (document as Document & { fonts?: FontFaceSet }).fonts?.ready
    }
  })
  await page.waitForTimeout(350)
}

export interface SnapshotOptions {
  /** Capture the whole page, below the fold included (injects the unroll below). */
  fullPage?: boolean
  /**
   * Per-pixel diff tolerance override; defaults to 0.002 (0.2%).
   *
   * 0.2% is deliberately much tighter than the old 1.5%: Playwright counts a
   * pixel only when its perceptual (YIQ) distance crosses a threshold, so a
   * wholesale layout swap can hide under 1.5% — the log detail modal → right
   * inspector move changed ~68% of raw RGB pixels but passed at 1.5%. Two full
   * visual-matrix runs (80 snaps, all projects/families) were stable at 0.2%,
   * so keep the net tight; use an explicit override for genuinely volatile
   * surfaces instead of loosening this default.
   */
  maxDiffPixelRatio?: number
}

/**
 * Hand scroll ownership back to the document.
 *
 * The console pins itself to the viewport and scrolls an inner div:
 * `global.css` sets `height: 100%` on html/body/#root, `AppLayout` wraps
 * everything in an `h-screen overflow-hidden` shell, and the page content
 * scrolls inside `data-testid="app-scroll"`. Playwright's fullPage size is
 * `max(body.scrollHeight, documentElement.scrollHeight)`, so it never exceeds
 * the viewport and `fullPage: true` silently degenerates to a viewport capture
 * — everything below the fold never reaches a baseline.
 *
 * Relaxing that one constraint (test-only, injected — same precedent as
 * `hideVolatileVisualValues`) makes the document as tall as its content, which
 * is what `fullPage` always meant.
 */
const FULL_PAGE_UNROLL_CSS = [
  // Required, not cosmetic: all three carry `overflow-x: hidden`, which
  // computes the other axis to `auto` — each is a viewport-pinned clipping
  // box, and `#root` in particular would swallow the taller shell where
  // Playwright's full-page measurement cannot see it.
  'html, body, #root { height: auto !important; }',
  // `min-height` keeps the old full-viewport floor for short pages (a page
  // shorter than the viewport would otherwise cut the sidebar's border-r
  // partway down). `overflow: hidden` stays: the shell remains the nearest
  // scrollport, so `sticky` children still render at their flow position.
  '[data-testid="app-shell"] { height: auto !important; min-height: 100vh !important; }',
  '[data-testid="app-scroll"] { overflow: visible !important; }',
].join('\n')

export async function unrollForFullPage(page: Page): Promise<void> {
  await page.addStyleTag({ content: FULL_PAGE_UNROLL_CSS })
}

/**
 * Tripwire so the unroll can never silently regress to viewport-sized
 * baselines: a renamed testid or an ancestor re-pinned to `height: 100%`
 * fails loudly here instead of quietly shrinking the capture back to one
 * viewport.
 */
export async function assertDocumentOwnsScroll(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => {
    const scroll = document.querySelector('[data-testid="app-scroll"]') as HTMLElement | null
    return {
      hasScroll: Boolean(scroll),
      clientHeight: scroll?.clientHeight ?? -1,
      scrollHeight: scroll?.scrollHeight ?? -1,
      docHeight: document.documentElement.scrollHeight,
    }
  })
  expect(metrics.hasScroll, 'app-scroll testid missing (AppLayout.tsx)').toBe(true)
  expect(
    metrics.scrollHeight,
    'app-scroll still clips its content: fullPage would capture only the viewport',
  ).toBeLessThanOrEqual(metrics.clientHeight + 1)
  expect(
    metrics.docHeight,
    'document scroller does not span the app content',
  ).toBeGreaterThanOrEqual(metrics.scrollHeight)
}

export async function expectPageSnapshot(page: Page, name: string, options: SnapshotOptions = {}): Promise<void> {
  if (options.fullPage) {
    await unrollForFullPage(page)
    await assertDocumentOwnsScroll(page)
  }
  await expect(page).toHaveScreenshot(name, {
    animations: 'disabled',
    caret: 'hide',
    fullPage: options.fullPage ?? false,
    // The env override exists only for drift probing (`VISUAL_MAX_DIFF_PIXEL_RATIO=0.000001`);
    // the default is unchanged.
    maxDiffPixelRatio: options.maxDiffPixelRatio ?? Number(process.env.VISUAL_MAX_DIFF_PIXEL_RATIO ?? 0.002),
  })
}

/**
 * Mask elements flagged `data-visual-volatile` (timestamps, ids, ports…).
 *
 * `"true"` hides the element outright and removes its text from layout — right
 * for a text node, which has no box styling of its own to lose. `"text"` only
 * makes the glyphs transparent and keeps the element's border/fill in frame:
 * use it for `<input>` values, where hiding the element would punch a hole in
 * the card *and* drop the input's own rendering out of the regression net.
 *
 * `font-size: 0` matters as much as `visibility`: hidden text still occupies
 * glyph widths, and volatile values differ in length between runs. An English
 * `toLocaleString()` timestamp is `12/10/2026, 9:29:15 PM` at one hour and
 * `12/10/2026, 11:22:10 PM` at another; the wider one tipped a `flex-wrap` row
 * on the dashboard into an extra line and shifted everything below it. Zeroing
 * the font (and line box) keeps the masked value from influencing wrapping,
 * column widths or line counts, which is the whole point of masking it.
 */
export async function hideVolatileVisualValues(page: Page): Promise<void> {
  // The fixture already installs this on every document; keeping the call
  // working (idempotently) means specs that rely on it stay correct when used
  // outside `visualTest` or after an explicit reload.
  await page.addStyleTag({ content: MASK_CSS })
}
