import { expect, test, type APIRequestContext } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async ({ request }) => {
  await harness.start()
  await sendChat(request, 'acceptance healthy', 200)
  await sendChat(request, 'e2e-openai-upstream-500 acceptance failure', 500)
  await pollTodayError(request)
})

test.afterAll(async () => {
  await harness.stop()
})

async function sendChat(
  request: APIRequestContext,
  text: string,
  expectedStatus: number
): Promise<void> {
  const response = await request.post(`${harness.baseUrl()}/v1/chat/completions`, {
    data: {
      model: 'stub-model',
      messages: [{ role: 'user', content: text }]
    },
    headers: { 'content-type': 'application/json' }
  })
  expect(response.status()).toBe(expectedStatus)
}

/**
 * The acceptance flow starts from real traffic, so wait until the dashboard's
 * own overview reports the failure before navigating — otherwise the error
 * card renders empty and the drill-down link is legitimately absent.
 */
async function pollTodayError(request: APIRequestContext): Promise<void> {
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const response = await request.get(`${harness.baseUrl()}/api/stats/overview?days=1`)
    expect(response.status()).toBe(200)
    const body = await response.json()
    if ((body.today?.errorCount ?? 0) >= 1) {
      return
    }
    await delay(250)
  }
  throw new Error('overview did not report the failed request in time')
}

test('core dashboard KPI, anomaly strip, and trend start above the fold', async ({
  page
}) => {
  for (const viewport of [
    { width: 1440, height: 900 },
    { width: 1280, height: 800 }
  ]) {
    await page.setViewportSize(viewport)
    await page.goto(`${harness.baseUrl()}/ui/`)
    await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

    // 首屏必须同时给出今日 KPI、异常/健康条与趋势入口，不能只露出标题。
    const todayGrid = page.getByTestId('dashboard-today-grid')
    const attention = page.getByTestId('dashboard-all-clear')
    const trendEntry = page.getByTestId('dashboard-trend-mode-traffic')
    await expect(todayGrid).toBeVisible()
    await expect(page.getByTestId('dashboard-today-value-error-rate')).toBeVisible()
    await expect(attention).toBeVisible()
    await expect(trendEntry).toBeVisible()

    for (const locator of [todayGrid, attention, trendEntry]) {
      const box = await locator.boundingBox()
      expect(box, `${viewport.width}x${viewport.height} lost a first-screen region`).not.toBeNull()
      expect(box!.y + box!.height).toBeLessThanOrEqual(viewport.height)
    }
  }
})

/**
 * Acceptance: “从 Overview 异常定位到具体上游错误与转换阶段，目标 2 次主要
 * 导航操作，保留原请求列表与筛选上下文。”
 *
 * 1. Dashboard error-rate card → “查看失败请求” (nav 1) lands on Logs with the
 *    failure filter already applied, not an unfiltered list.
 * 2. First error row → “详情” (nav 2) opens the inspector on the upstream
 *    failure stage and HTTP status, no extra search or filtering.
 */
test('overview failure drill-down reaches the upstream error in two navigations', async ({
  page
}) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui/`)

  const errorRate = page.getByTestId('dashboard-today-value-error-rate')
  await expect(errorRate).toBeVisible()
  const viewErrors = page.getByRole('link', { name: '查看失败请求' })
  await expect(viewErrors).toBeVisible()

  await viewErrors.click()
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  // The deep link keeps the status scope in the address, so this drill-down
  // survives a reload and can be shared.
  await expect(page.getByText('状态: 失败')).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/logs\?status=error$/)

  const rows = page.locator('tbody tr[data-log-id]')
  await expect(rows.first()).toBeVisible()
  await page.getByRole('button', { name: '详情' }).first().click()

  const detail = page.getByRole('dialog', { name: '日志详情' })
  await expect(detail).toBeVisible()
  const errorBlock = detail.getByTestId('log-error-detail')
  await expect(errorBlock).toBeVisible()
  await expect(errorBlock).toContainText('HTTP 500')
  await expect(errorBlock).toContainText('fixture upstream failure')
})
