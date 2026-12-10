import { expect, test } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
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
