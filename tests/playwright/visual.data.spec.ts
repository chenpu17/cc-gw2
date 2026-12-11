/**
 * Seeded data-state visual regression.
 *
 * Unlike `visual.spec.ts` (empty shells), this suite first writes deterministic
 * fictional providers/models/routes into the isolated gateway and drives a
 * fixed traffic mix through the real proxy path (success, cache split,
 * streaming, long context, wildcard/unpriced, 429 and 5xx). The resulting
 * dashboard / models / routing / logs baselines therefore cover populated
 * tables, charts, costs and failure rows.
 *
 * Matrix: canonical desktop-zh + desktop-en + narrow-zh projects capture the
 * light, minimal family; dark (minimal) viewport baselines are captured in the
 * canonical project only. Every volatile cell (timestamps, measured latency,
 * ids) stays masked via `data-visual-volatile` — tokens and prices are fixed by
 * the fixture markers instead.
 */
import type { Page } from '@playwright/test'
import { createGatewayHarness } from './harness'
import { seedCockpitConfig, seedCockpitTraffic, seedHistoricalTraffic, stabilizeMeasuredMetrics } from './data-fixtures'
import {
  expect,
  visualTest as test,
  expectPageSnapshot,
  hideVolatileVisualValues,
  waitForVisualReady,
} from './visual-helpers'

const harness = createGatewayHarness()

test.beforeAll(async ({ request }) => {
  await harness.start()
  await seedCockpitConfig(request, harness)
  await seedCockpitTraffic(request, harness)
  await seedHistoricalTraffic(harness)
  stabilizeMeasuredMetrics(harness)
})

test.afterAll(async () => {
  await harness.stop()
})

function h1(page: Page) {
  return page.getByRole('heading', { level: 1 })
}

type VisualTheme = 'light' | 'dark'

/** Navigate and pin the color axis AFTER the helper's light/minimal pin. */
async function gotoPage(page: Page, path: string, theme: VisualTheme = 'light') {
  await page.goto(`${harness.baseUrl()}${path}`)
  if (theme === 'dark') {
    await page.evaluate(() => {
      window.localStorage.setItem('cc-gw-theme', 'dark')
      window.localStorage.setItem('cc-gw-skin', 'minimal')
    })
    await page.reload()
  }
  await waitForVisualReady(page, h1(page))
}

/** Wait for the page's primary data query, skipping if it was already cached. */
async function openPopulated(
  page: Page,
  path: string,
  apiPath: string,
  theme: VisualTheme = 'light'
) {
  const settled = page
    .waitForResponse((response) => new URL(response.url()).pathname === apiPath, { timeout: 15_000 })
    .catch(() => null)
  await gotoPage(page, path, theme)
  await settled
  await page.waitForTimeout(300)
}

async function openDashboard(page: Page, theme: VisualTheme = 'light') {
  await openPopulated(page, '/ui/', '/api/dashboard/summary', theme)
  await expect(page.getByText('anthropic-lab').first()).toBeVisible()
}

async function openModels(page: Page, theme: VisualTheme = 'light') {
  await openPopulated(page, '/ui/models', '/api/stats/model', theme)
  await expect(page.getByTestId('models-table')).toBeVisible()
  await expect(page.getByTestId('model-row-openai-lab:gpt-6.2-astra')).toBeVisible()
}

async function openRouting(page: Page, theme: VisualTheme = 'light') {
  await gotoPage(page, '/ui/routing', theme)
  await expect(page.getByTestId('routing-hit-simulator')).toContainText('→')
}

async function openLogs(page: Page, theme: VisualTheme = 'light') {
  await openPopulated(page, '/ui/logs', '/api/logs', theme)
  // The logs page swaps the table for stacked cards under `md`; `data-log-id`
  // tags both the table row and the narrow card, so wait for whichever layout
  // is visible in this project's viewport.
  await expect(page.locator('[data-log-id]:visible').first()).toBeVisible()
}

async function expectNoPageOverflow(page: Page) {
  const metrics = await page.evaluate(() => {
    const scroll = document.querySelector('[data-testid="app-scroll"]') as HTMLElement | null
    return {
      documentOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      scrollOverflow: scroll ? scroll.scrollWidth - scroll.clientWidth : null,
    }
  })
  expect(metrics.documentOverflow, 'document overflows horizontally').toBeLessThanOrEqual(1)
  expect(metrics.scrollOverflow, 'app-scroll overflows horizontally').toBeLessThanOrEqual(1)
}

test('@data dashboard with populated traffic', async ({ page }) => {
  await openDashboard(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-dashboard-viewport.png')
  await expectPageSnapshot(page, 'data-dashboard.png', { fullPage: true })
})

test('@data dashboard at 1280x800 desktop first screen', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name.startsWith('narrow'), 'desktop first-screen capture')
  await page.setViewportSize({ width: 1280, height: 800 })
  await openDashboard(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-dashboard-1280.png')
})

test('@data dashboard at 1440x900 desktop first screen', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name.startsWith('narrow'), 'desktop first-screen capture')
  await page.setViewportSize({ width: 1440, height: 900 })
  await openDashboard(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-dashboard-1440.png')
})

test('@data models with populated traffic', async ({ page }) => {
  await openModels(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-models.png', { fullPage: true })
})

test('@data routing with populated traffic', async ({ page }) => {
  await openRouting(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-routing.png')
})

test('@data logs with populated rows', async ({ page }) => {
  await openLogs(page)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-logs-viewport.png')
  await expectPageSnapshot(page, 'data-logs.png', { fullPage: true })
})

test('@data sessions with seeded conversations', async ({ page }) => {
  const settled = page
    .waitForResponse((response) => new URL(response.url()).pathname === '/api/sessions', {
      timeout: 15_000
    })
    .catch(() => null)
  await gotoPage(page, '/ui/logs?view=sessions')
  await settled
  await expect(page.getByTestId('sessions-panel')).toContainText('fixture-session-alpha')
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-sessions-viewport.png')
  await expectPageSnapshot(page, 'data-sessions.png', { fullPage: true })
})

test('@data usage history spans local days with gaps', async ({ request }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'one API assertion per matrix is enough')

  const daily = await (
    await request.get(`${harness.baseUrl()}/api/stats/daily?days=7`)
  ).json()
  const dates = new Set(daily.map((entry: { date: string }) => entry.date))
  const localDate = (daysAgo: number) => {
    const date = new Date()
    date.setDate(date.getDate() - daysAgo)
    return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(
      date.getDate()
    ).padStart(2, '0')}`
  }

  expect(dates.has(localDate(1))).toBe(true)
  expect(dates.has(localDate(3))).toBe(true)
  expect(dates.has(localDate(5))).toBe(true)
  // Deliberate gaps keep the trend chart honest about empty days.
  expect(dates.has(localDate(2))).toBe(false)
  expect(dates.has(localDate(4))).toBe(false)

  // The backdated legacy model never prices, so its day still reports —.
  const legacyDay = daily.find((entry: { date: string }) => entry.date === localDate(3))
  expect(legacyDay?.unpricedRequests).toBeGreaterThan(0)
})

test('@data usage with populated traffic', async ({ page }) => {
  const settled = page
    .waitForResponse((response) => new URL(response.url()).pathname === '/api/stats/overview', {
      timeout: 15_000
    })
    .catch(() => null)
  await gotoPage(page, '/ui/usage')
  await settled
  // 19 live requests + 6 backdated rows seeded by `seedHistoricalTraffic`.
  await expect(page.getByTestId('usage-kpis')).toContainText('25')
  await expect(page.getByTestId('usage-model-table')).toContainText('gpt-6.2-astra')
  // The cost chart animates its bars in; wait past the default animation so
  // the baseline captures the resting frame.
  await page.waitForTimeout(1200)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-usage-viewport.png')
  await expectPageSnapshot(page, 'data-usage.png', { fullPage: true })
})

test('@data usage first screen pairs KPIs with cost sources at 1280x800', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'desktop first-screen capture')
  const settled = page
    .waitForResponse((response) => new URL(response.url()).pathname === '/api/stats/overview', {
      timeout: 15_000
    })
    .catch(() => null)
  await page.setViewportSize({ width: 1280, height: 800 })
  await gotoPage(page, '/ui/usage')
  await settled

  // The insight grid is 2:1 at xl: the compact trend and the cost sources
  // share the first screen, so cost attribution no longer sits below a chart.
  const kpis = await page.getByTestId('usage-kpis').boundingBox()
  const source = page.locator('[data-testid^="usage-cost-source-"]').first()
  await expect(source).toBeVisible()
  const sourceBox = await source.boundingBox()
  expect(kpis).not.toBeNull()
  expect(sourceBox).not.toBeNull()
  expect(kpis!.y).toBeLessThan(sourceBox!.y)
  expect(sourceBox!.y + sourceBox!.height).toBeLessThanOrEqual(800)

  // The remainder row is part of the same attribution story: if it fell below
  // the fold the first screen would imply the top five are the whole bill.
  // With eight priced groups the panel needs 831px at 1280×800, so the row
  // itself may cross the fold; what matters is that it stays inside the
  // panel (not clipped away), which the viewport snapshot then documents.
  const other = page.getByTestId('usage-cost-source-other')
  await expect(other).toBeVisible()
  const otherBox = await other.boundingBox()
  expect(otherBox).not.toBeNull()
  const panelBox = await page.getByTestId('usage-cost-sources').boundingBox()
  expect(panelBox).not.toBeNull()
  expect(otherBox!.y).toBeGreaterThanOrEqual(panelBox!.y)
  expect(otherBox!.y + otherBox!.height).toBeLessThanOrEqual(
    panelBox!.y + panelBox!.height + 1
  )

  await page.waitForTimeout(1200)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-usage-1280.png')
})

test('@data usage cost sources use the full-window denominator', async ({ page, request }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'one API assertion per matrix is enough')
  const models = await (
    await request.get(
      `${harness.baseUrl()}/api/stats/model?days=7&limit=50&sort=cost&withTotals=1`
    )
  ).json()
  const priced = models.items
    .filter((item: { cost: number | null }) => item.cost !== null && item.cost > 0)
    .slice(0, 5)
  expect(priced.length).toBeGreaterThan(1)

  await gotoPage(page, '/ui/usage')
  const panel = page.getByTestId('usage-cost-sources')
  await expect(panel).toBeVisible()
  await expect(panel.getByTestId('usage-cost-source-other')).toBeVisible()
  await expect(panel.getByTestId('usage-cost-sources-unpriced')).toBeVisible()

  // Shares are computed against every priced model in the window, not the
  // visible top five; the server already aggregates before truncation.
  for (const item of priced) {
    await expect(
      page.getByTestId(`usage-cost-source-${item.provider}:${item.model}`)
    ).toHaveAttribute('data-share', (item.cost / models.totals.totalCost).toFixed(4))
  }

  const rendered = await page
    .locator('[data-testid^="usage-cost-source-"]')
    .evaluateAll((rows) => rows.map((row) => row.getAttribute('data-testid')))
  expect(rendered.slice(0, priced.length)).toEqual(
    priced.map((item: { provider: string; model: string }) =>
      `usage-cost-source-${item.provider}:${item.model}`
    )
  )
})

test('@data events with seeded entries', async ({ page, request }) => {
  // Traffic requests only record *request logs*; gateway events come from
  // system actions. Without this seed the page renders its empty state, so
  // the baseline would cover no event card at all.
  await request.post(`${harness.baseUrl()}/api/keys`, { data: { name: 'Data State Event Seed' } })

  await gotoPage(page, '/ui/events')
  // Two matches by design: the card's message and its API-key meta chip.
  await expect(page.getByText('Data State Event Seed').first()).toBeVisible()
  await page.waitForTimeout(300)
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-events.png', { fullPage: true })
})

test('@data dark dashboard, models and logs stay legible', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'dark matrix runs in the canonical project')

  await openDashboard(page, 'dark')
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-dashboard-dark.png')

  await openModels(page, 'dark')
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-models-dark.png')

  await openLogs(page, 'dark')
  await hideVolatileVisualValues(page)
  await expectPageSnapshot(page, 'data-logs-dark.png')
})

test('@data failed log opens the inspector with the upstream cause', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'zh canonical interaction assertion')

  await page.goto(`${harness.baseUrl()}/ui/logs`)
  await waitForVisualReady(page, h1(page))
  await expect(page.locator('tbody tr[data-log-id]').first()).toBeVisible()

  await page.getByRole('button', { name: '仅看失败' }).click()
  const failed = page.locator('tbody tr[data-log-id]').first()
  await expect(failed).toBeVisible()
  await failed.getByRole('button', { name: '详情' }).click()

  await expect(page.getByTestId('log-details-inspector')).toBeVisible()
  await expect(page.getByTestId('log-error-summary')).toContainText('fixture upstream')
})

test('@data long model ids keep every catalog column visible at 1280', async (
  { page },
  testInfo
) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'layout assertion runs once')

  await page.setViewportSize({ width: 1280, height: 900 })
  await openModels(page)
  await expect(page.getByTestId('models-workspace-grid')).toHaveAttribute(
    'data-detail-open',
    'false'
  )

  const overflow = await page.getByTestId('models-table').evaluate((table) => {
    const container = table.parentElement as HTMLElement
    return container.scrollWidth - container.clientWidth
  })
  expect(overflow, 'catalog overflows at 1280px without a detail panel').toBeLessThanOrEqual(1)
  await expect(page.getByRole('columnheader', { name: '成本' })).toBeInViewport()

  await page.getByTestId('model-row-legacy-lab:internal-legacy-rerank-bge-m3-2023-06').click()
  await expect(page.getByTestId('models-detail')).toContainText(
    'internal-legacy-rerank-bge-m3-2023-06'
  )
  await page.getByRole('button', { name: '关闭详情' }).click()
  // Closing the panel gives the width back instead of leaving an empty column.
  await expect(page.getByTestId('models-detail-column')).toHaveCount(0)
  // The row sits far enough down the list that selecting it scrolled the
  // catalog; this assertion is about horizontal layout, so go back to the top
  // before asking whether the last column is still inside the viewport.
  await page.getByTestId('app-scroll').evaluate((element) => element.scrollTo(0, 0))
  await expect(page.getByRole('columnheader', { name: '成本' })).toBeInViewport()
})

test('@data model detail exposes seeded routing references', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'zh canonical interaction assertion')

  await openModels(page)
  await page.getByTestId('model-row-anthropic-lab:claude-opus-4-5').click()
  const detail = page.getByTestId('models-detail')
  await expect(detail).toBeVisible()
  await expect(detail.getByTestId('model-detail-references')).toContainText('claude-opus-4-5')
  await expect(detail.getByTestId('model-detail-performance')).toBeVisible()
})

test('@data populated workspaces never overflow at narrow and medium widths', async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-zh', 'layout assertions run once')

  for (const width of [320, 768, 1280]) {
    await page.setViewportSize({ width, height: 900 })
    for (const path of ['/ui/', '/ui/models', '/ui/logs']) {
      await page.goto(`${harness.baseUrl()}${path}`)
      await waitForVisualReady(page, h1(page))
      await expectNoPageOverflow(page)
    }
  }

  // Keyboard focus must remain visible on the populated catalog rows.
  await page.setViewportSize({ width: 1280, height: 900 })
  await openModels(page)
  const row = page.getByTestId('model-row-openai-lab:gpt-6.2-astra')
  await row.focus()
  const focusRing = await row.evaluate((element) => getComputedStyle(element).boxShadow)
  expect(focusRing, 'focused model row has no visible focus ring').not.toBe('none')
})
