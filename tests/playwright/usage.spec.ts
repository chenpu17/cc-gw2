import { expect, test } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
import { seedBackdatedUsageRows } from './data-fixtures'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async ({ request }) => {
  await harness.start()
  // The default harness provider speaks OpenAI. Marker usage is fixed:
  // 2048 prompt / 264 completion / 1536 cache-read / 256 cache-write.
  await send(request, 'usage ok one', 'e2e-openai-cache 用量窗口一')
  await send(request, 'usage ok two', 'e2e-openai-cache 用量窗口二')
  await send(request, 'usage limited', 'e2e-openai-rate-limit 用量窗口限流', 429)
  await send(request, 'usage failed', 'e2e-openai-upstream-500 用量窗口故障', 500)
  await pollWindow(request)
})

test.afterAll(async () => {
  await harness.stop()
})

async function send(
  request: import('@playwright/test').APIRequestContext,
  name: string,
  text: string,
  expectedStatus = 200
) {
  const response = await request.post(`${harness.baseUrl()}/v1/chat/completions`, {
    data: {
      model: 'stub-model',
      messages: [{ role: 'user', content: text }],
      metadata: { session_id: `usage-${name}` }
    },
    headers: { 'content-type': 'application/json', 'x-app': 'claude-code' }
  })
  expect(response.status()).toBe(expectedStatus)
}

async function pollWindow(request: import('@playwright/test').APIRequestContext) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const response = await request.get(`${harness.baseUrl()}/api/stats/overview?days=1`)
    expect(response.status()).toBe(200)
    const body = await response.json()
    if ((body.window?.requests ?? 0) >= 4) {
      return body
    }
    await delay(250)
  }
  throw new Error('usage window did not settle in time')
}

test('stats overview exposes a rolling window without double-counting cache', async ({
  request
}) => {
  const body = await pollWindow(request)
  expect(body.windowDays).toBe(1)

  const window = body.window
  expect(window.requests).toBe(4)
  expect(window.okRequests).toBe(2)
  expect(window.rateLimitedRequests).toBe(1)
  expect(window.failedRequests).toBe(1)
  expect(window.successRate).toBeCloseTo(0.5, 5)
  // Canonical input already contains cache reads/writes: two requests × 2048.
  expect(window.inputTokens).toBe(2048 * 2)
  expect(window.outputTokens).toBe(264 * 2)
  expect(window.cacheReadTokens).toBe(1536 * 2)
  expect(window.cacheCreationTokens).toBe(256 * 2)
  expect(window.cacheReadRatio).toBeCloseTo(1536 / 2048, 5)
  // stub-model has no built-in price: cost stays null, never 0.
  expect(window.cost).toBeNull()
  expect(window.unpricedRequests).toBe(4)

  // The all-time totals remain unchanged by the window parameter.
  expect(body.totals.requests).toBe(4)
})

test('usage page ranks over the full window and shows totals', async ({ page, request }) => {
  // withTotals asks the server for full-window denominators, so a Top-N page
  // never reports shares against the truncated sum.
  const models = await (
    await request.get(
      `${harness.baseUrl()}/api/stats/model?days=7&limit=1&sort=cost&withTotals=1`
    )
  ).json()
  expect(models.totals).toMatchObject({
    totalGroupCount: 1,
    totalRequests: 4,
    totalCost: null,
    unpricedRequests: 4
  })
  expect(models.items).toHaveLength(1)

  const providers = await (
    await request.get(`${harness.baseUrl()}/api/stats/providers?days=7&limit=1&withTotals=1`)
  ).json()
  expect(providers.totals.totalRequests).toBe(4)

  await page.goto(`${harness.baseUrl()}/ui/usage`)
  await expect(page.getByText('显示 1 / 1 个模型')).toBeVisible()
  await expect(page.getByText('显示 1 / 1 项')).toBeVisible()
})

test('usage workspace renders the window KPIs and model split', async ({ page }) => {
  await page.goto(`${harness.baseUrl()}/ui/usage`)
  await expect(page.getByRole('heading', { name: '用量', level: 1 })).toBeVisible()
  await expect(page.getByTestId('usage-kpi-requests')).toContainText('4')
  await expect(page.getByTestId('usage-kpi-success')).toContainText('50')
  await expect(page.getByTestId('usage-kpi-tokens')).toContainText('4,096')
  await expect(page.getByTestId('usage-kpi-tokens')).toContainText('528')
  await expect(page.getByTestId('usage-kpi-cost')).toContainText('—')
  await expect(page.getByTestId('usage-kpi-cost')).toContainText('4 条请求未计价')

  const modelTable = page.getByTestId('usage-model-table')
  await expect(modelTable).toContainText('stub-model')
  await expect(modelTable).toContainText('4,096 / 528')

  // Cost mode with no priced rows states the reason instead of drawing an
  // empty axis, and the insight panel says nothing can be ranked yet.
  await expect(page.getByTestId('usage-trend-card')).toContainText('没有已计价费用')
  await expect(page.getByTestId('usage-cost-sources')).toContainText('暂无已计价费用')

  // Token mode still renders the one observed day and explains the sparse
  // window; the summary is the keyboard/screen-reader equivalent of the chart.
  await page.getByRole('button', { name: 'Token' }).click()
  await expect(page.getByTestId('chart-summary')).toContainText('数据日期 1 天')
  // The summary is the chart's text equivalent, so the token view must state
  // the tokens it drew — not cost and request counts from the other mode.
  await expect(page.getByTestId('chart-summary')).toContainText('输入 4,096 tokens')
  await expect(page.getByTestId('chart-summary')).toContainText('输出 528 tokens')
  await expect(page.getByTestId('chart-sparse-note')).toBeVisible()

  // Switching windows re-queries the same endpoint with the new day count.
  const settled = page
    .waitForResponse(
      (response) =>
        new URL(response.url()).pathname === '/api/stats/overview' &&
        new URL(response.url()).searchParams.get('days') === '30',
      { timeout: 15_000 }
    )
    .catch(() => null)
  await page.getByRole('button', { name: '近 30 天' }).click()
  await settled
  await expect(page.getByTestId('usage-kpi-requests')).toContainText('4')

  // Dimension split defaults to providers and follows the same window.
  await expect(page.getByTestId('usage-dimension-table')).toContainText('stub')
})

test('usage rows drill into the same window and scope in logs', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  const localDate = (date: Date) =>
    `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(
      date.getDate()
    ).padStart(2, '0')}`
  const today = new Date()
  const weekStart = new Date(today)
  weekStart.setDate(weekStart.getDate() - 6)

  await page.goto(`${baseUrl}/ui/usage`)
  const drill = page.getByTestId('usage-model-requests-stub:stub-model').filter({ visible: true })
  await expect(drill).toHaveAttribute(
    'href',
    `/ui/logs?provider=stub&model=stub-model&from=${localDate(weekStart)}&to=${localDate(today)}`
  )

  await drill.click()
  await expect(page).toHaveURL(
    new RegExp(
      `/ui/logs\\?provider=stub&model=stub-model&from=${localDate(weekStart)}&to=${localDate(today)}$`
    )
  )
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  await expect(page.getByText('模型 ID: stub-model')).toBeVisible()
  // The same window that produced the usage numbers: all four fixture requests.
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(4)

  // Dimension rows drill the equivalent scope for their dimension.
  await page.goto(`${baseUrl}/ui/usage`)
  await page
    .getByTestId('usage-dimension-requests-stub')
    .filter({ visible: true })
    .click()
  await expect(page).toHaveURL(
    new RegExp(`/ui/logs\\?provider=stub&from=${localDate(weekStart)}&to=${localDate(today)}$`)
  )
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(4)

  // The model-details link keeps the entity address shareable too.
  await page.goto(`${baseUrl}/ui/usage`)
  await page
    .getByTestId('usage-model-requests-stub:stub-model')
    .filter({ visible: true })
    .locator('..')
    .getByRole('link', { name: '模型详情' })
    .click()
  await expect(page).toHaveURL(/\/ui\/models\?provider=stub&model=stub-model$/)
  await expect(page.getByTestId('models-detail')).toContainText('stub-model')
})

test('usage trends keep unobserved days blank instead of drawing zeros', async ({
  page,
  request
}) => {
  // Two rows 20 and 27 days back: the 30-day window spans 28 calendar days but
  // only three days were observed, so 25 must stay blank rather than become 0.
  seedBackdatedUsageRows(harness, [20, 27])
  const baseUrl = harness.baseUrl()

  await page.goto(`${baseUrl}/ui/usage`)
  await page.getByRole('button', { name: '近 30 天' }).click()
  await page.getByRole('button', { name: 'Token' }).click()
  await expect(page.getByTestId('chart-summary')).toContainText('数据日期 3 天')
  await expect(page.getByTestId('chart-summary')).toContainText('缺失 25 天')

  // The API itself only reports observed days; the chart pads the axis with
  // nulls, never with synthetic zero rows.
  const daily = await (await request.get(`${baseUrl}/api/stats/daily?days=30`)).json()
  expect(daily).toHaveLength(3)
})

test('cost sources count only priced models in the Other remainder', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // Eight priced groups + one unpriced: the panel shows five, and "Other N
  // models" must describe the priced remainder only, with money that
  // reconciles against the full-window total.
  const costs = [40, 20, 15, 10, 5, 4, 3, 2]
  const items = costs.map((cost, index) => ({
    model: `priced-${index + 1}`,
    provider: 'ranking-lab',
    requests: 10 - index,
    inputTokens: 1_000,
    outputTokens: 100,
    cacheReadTokens: 0,
    cacheCreationTokens: 0,
    avgLatencyMs: 120,
    avgTtftMs: 40,
    avgTpotMs: 12,
    cost,
    unpricedRequests: 0
  }))
  items.push({
    model: 'unpriced-batch',
    provider: 'legacy-lab',
    requests: 2,
    inputTokens: 200,
    outputTokens: 20,
    cacheReadTokens: 0,
    cacheCreationTokens: 0,
    avgLatencyMs: 120,
    avgTtftMs: null,
    avgTpotMs: null,
    cost: null,
    unpricedRequests: 2
  })
  const totalCost = costs.reduce((sum, cost) => sum + cost, 0)

  await page.route('**/api/stats/model*', (route) =>
    route.fulfill({
      json: {
        items,
        totals: {
          totalGroupCount: items.length,
          totalRequests: items.reduce((sum, item) => sum + item.requests, 0),
          totalInputTokens: 9_200,
          totalOutputTokens: 920,
          totalCacheReadTokens: 0,
          totalCost,
          unpricedRequests: 2
        }
      }
    })
  )

  await page.goto(`${baseUrl}/ui/usage`)
  const panel = page.getByTestId('usage-cost-sources')
  const first = panel.getByTestId('usage-cost-source-ranking-lab:priced-1')
  await expect(first).toBeVisible()
  // Shares use the full-window denominator (99), not the visible top five (90).
  for (const [index, cost] of costs.slice(0, 5).entries()) {
    await expect(panel.getByTestId(`usage-cost-source-ranking-lab:priced-${index + 1}`)).toHaveAttribute(
      'data-share',
      (cost / totalCost).toFixed(4)
    )
  }
  await expect(panel.getByTestId('usage-cost-source-ranking-lab:priced-6')).toHaveCount(0)

  const other = panel.getByTestId('usage-cost-source-other')
  await expect(other).toContainText('其他 3 个模型')
  await expect(other).toContainText('9.1%')
  // The unpriced row is reported per request, never folded into the remainder.
  await expect(panel.getByTestId('usage-cost-sources-unpriced')).toContainText('2 条请求未计价')
})

test('cost sources drop the exact count when the model list is truncated', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // A Top-50 list cannot count the groups the server aggregated; the remainder
  // money still covers all of them, so the row must not claim "Other 0 models".
  const costs = [40, 20, 15, 10, 5]
  const items = costs.map((cost, index) => ({
    model: `priced-${index + 1}`,
    provider: 'ranking-lab',
    requests: 10 - index,
    inputTokens: 1_000,
    outputTokens: 100,
    cacheReadTokens: 0,
    cacheCreationTokens: 0,
    avgLatencyMs: 120,
    avgTtftMs: 40,
    avgTpotMs: 12,
    cost,
    unpricedRequests: 0
  }))
  const totalCost = 120

  await page.route('**/api/stats/model*', (route) =>
    route.fulfill({
      json: {
        items,
        totals: {
          totalGroupCount: 60,
          totalRequests: 120,
          totalInputTokens: 9_200,
          totalOutputTokens: 920,
          totalCacheReadTokens: 0,
          totalCost,
          unpricedRequests: 0
        }
      }
    })
  )

  await page.goto(`${baseUrl}/ui/usage`)
  const panel = page.getByTestId('usage-cost-sources')
  await expect(panel.getByTestId('usage-cost-source-ranking-lab:priced-1')).toBeVisible()

  const other = panel.getByTestId('usage-cost-source-other')
  await expect(other).toContainText('其他模型（列表已截断）')
  await expect(other).toContainText('25%')
})

test('cost sources hide a float-dust remainder instead of rendering ¥0', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  const costs = [40, 20, 15, 10, 5]
  const items = costs.map((cost, index) => ({
    model: `priced-${index + 1}`,
    provider: 'ranking-lab',
    requests: 10 - index,
    inputTokens: 1_000,
    outputTokens: 100,
    cacheReadTokens: 0,
    cacheCreationTokens: 0,
    avgLatencyMs: 120,
    avgTtftMs: 40,
    avgTpotMs: 12,
    cost,
    unpricedRequests: 0
  }))

  await page.route('**/api/stats/model*', (route) =>
    route.fulfill({
      json: {
        items,
        totals: {
          totalGroupCount: 60,
          totalRequests: 120,
          totalInputTokens: 9_200,
          totalOutputTokens: 920,
          totalCacheReadTokens: 0,
          // A different summation order can leave float dust above zero; it
          // must not surface as an "Other ¥0 0%" row.
          totalCost: costs.reduce((sum, cost) => sum + cost, 0) + 1e-12,
          unpricedRequests: 0
        }
      }
    })
  )

  await page.goto(`${baseUrl}/ui/usage`)
  const panel = page.getByTestId('usage-cost-sources')
  await expect(panel.getByTestId('usage-cost-source-ranking-lab:priced-1')).toBeVisible()
  await expect(panel.getByTestId('usage-cost-source-other')).toHaveCount(0)
})
