import { expect, test } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

const anthropicPayload = {
  model: 'stub-model',
  messages: [
    {
      role: 'user',
      content: [
        {
          type: 'text',
          text: 'Hello from dashboard anthropic test',
        },
      ],
    },
  ],
}

const openAiPayload = {
  model: 'stub-model',
  messages: [
    {
      role: 'user',
      content: 'Hello from dashboard openai test',
    },
  ],
}

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

async function pollForDashboardData(request: any, baseUrl: string) {
  for (let attempt = 0; attempt < 30; attempt += 1) {
    const overviewResponse = await request.get(`${baseUrl}/api/stats/overview`)
    // Tolerate a transient non-200 (server still warming up) by retrying
    // instead of hard-failing — the loop's terminal throw still gates correctness.
    if (overviewResponse.status() !== 200) {
      await delay(250)
      continue
    }
    const overview = await overviewResponse.json()

    const logsResponse = await request.get(`${baseUrl}/api/logs?limit=10`)
    if (logsResponse.status() !== 200) {
      await delay(250)
      continue
    }
    const logs = await logsResponse.json()
    const endpoints = new Set((logs.items ?? []).map((item: any) => item.endpoint))

    if ((overview.today?.requests ?? 0) >= 2 && endpoints.has('anthropic') && endpoints.has('openai')) {
      return
    }

    await delay(250)
  }

  throw new Error('dashboard data did not become ready in time')
}

test('dashboard supports refresh, endpoint filters, compaction, and recent request visibility', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()

  const anthropicResponse = await request.post(`${baseUrl}/v1/messages`, {
    data: anthropicPayload,
    headers: {
      'content-type': 'application/json',
    },
  })
  expect(anthropicResponse.status()).toBe(200)

  const openAiResponse = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: openAiPayload,
    headers: {
      'content-type': 'application/json',
    },
  })
  expect(openAiResponse.status()).toBe(200)

  await pollForDashboardData(request, baseUrl)

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()
  await expect(page.getByText('最新请求')).toBeVisible()
  await expect(page.getByText('活跃转发连接')).toBeVisible()
  // 'RPM' 同时出现在顶栏徽标「实时 N RPM」与状态带标签里——限定状态带避免歧义
  await expect(page.getByTestId('dashboard-spotlight-grid').getByText('RPM')).toBeVisible()
  // 无 warn/error 事件时「需要关注」整区收拢为一条全绿细条
  await expect(page.getByTestId('dashboard-all-clear')).toBeVisible()
  // The strip covers gateway/system events only; request failures live in the
  // KPI card and recent observations, so the copy must not overclaim “all clear”.
  await expect(page.getByTestId('dashboard-all-clear')).toContainText('最近无网关告警')
  // 'stub' 也会出现在折叠的「性能详情」模型表里（隐藏），过滤可见元素
  await expect(page.getByText('stub').filter({ visible: true }).first()).toBeVisible()
  await expect(page.getByTestId('dashboard-overview-panel')).toBeVisible()
  await expect(page.getByTestId('dashboard-runtime-address')).toContainText('127.0.0.1:')
  await expect(page.getByTestId('dashboard-spotlight-grid')).toBeVisible()
  // 状态带 5 个指标（CPU 已下沉到基础设施） + 基础设施 Disclosure 内 5 个指标
  // （CPU/入口/出口/数据库/内存，折叠但仍挂载）
  await expect(page.locator('[data-testid^="dashboard-spotlight-value-"]')).toHaveCount(10)
  // CPU 属于折叠的「系统与基础设施」：默认不可见，展开后才出现
  await expect(page.getByTestId('dashboard-spotlight-value-cpu')).toBeHidden()
  await page.getByText('系统与基础设施').click()
  await expect(page.getByTestId('dashboard-spotlight-value-cpu')).toBeVisible()

  // 上游近期观测：来自真实请求样本，最近一次 stub 请求为 200
  await expect(page.getByText(/最近请求观测，非健康探测/)).toBeVisible()
  await expect(page.getByTestId('dashboard-provider-observed')).toBeVisible()
  const observedRows = page.getByTestId('dashboard-provider-observed-row')
  await expect(observedRows).toHaveCount(1)
  await expect(observedRows.first()).toContainText('stub')
  await expect(observedRows.first()).toContainText('200')

  // 已有真实流量但引导未完成（缺路由规则）时，引导折叠成一条进度条，不再占满首屏
  await expect(page.getByText('完成初始化引导')).toBeVisible()
  await expect(page.getByText('先走通这三步')).toBeHidden()
  // 折叠后不再额外渲染第二条进度条，首屏高度留给 KPI 与趋势。
  await expect(page.getByTestId('dashboard-setup-progress')).toHaveCount(0)

  // 桌面宽屏把 14 日趋势和上游观测并排（趋势 2/3、观测 1/3），首屏同时可见。
  const [trendAnchorBox, observedBox] = await Promise.all([
    page.getByTestId('dashboard-trend-mode-tokens').boundingBox(),
    page.getByTestId('dashboard-provider-observed').boundingBox()
  ])
  expect(trendAnchorBox).not.toBeNull()
  expect(observedBox).not.toBeNull()
  expect(Math.abs(trendAnchorBox!.y - observedBox!.y)).toBeLessThan(120)
  expect(observedBox!.x).toBeGreaterThan(trendAnchorBox!.x)

  // 趋势期洞察 4 卡：有数据时常驻；最高频模型 = stub-model（两条请求都打到它）
  const insights = page.getByTestId('dashboard-insights-grid')
  await expect(insights).toBeVisible()
  await expect(insights).toContainText('趋势期总请求')
  await expect(insights).toContainText('最忙的一天')
  await expect(insights).toContainText('最高频模型')
  await expect(insights).toContainText('最快 TTFT 模型')
  await expect(insights).toContainText('stub-model')

  // v0.16 今日成本卡：stub-model 未计价 → em dash + 未计价提示
  await expect(page.getByTestId('dashboard-today-value-cost')).toHaveText('—')
  await expect(page.getByTestId('dashboard-today-grid')).toContainText('条请求未计价')

  // 用量分布：默认 provider tab 出现 stub 行；client tab 出现协议兜底 kind
  await expect(page.getByTestId('dashboard-usage-tab-providers')).toBeVisible()
  await expect(page.getByTestId('dashboard-usage-row').filter({ hasText: 'stub' })).toHaveCount(1)
  const clientsStatsResponse = page.waitForResponse((response) =>
    response.request().method() === 'GET'
    && new URL(response.url()).pathname.endsWith('/api/stats/clients'))
  await page.getByTestId('dashboard-usage-tab-clients').click()
  await clientsStatsResponse
  // 两条请求分别走 anthropic / openai 端点，无已知 UA → 两个协议兜底 kind
  await expect(page.getByTestId('dashboard-usage-row')).toHaveCount(2)
  await expect(page.getByTestId('dashboard-usage-row').filter({ hasText: 'anthropic-compatible' })).toHaveCount(1)
  await expect(page.getByTestId('dashboard-usage-row').filter({ hasText: 'openai-compatible' })).toHaveCount(1)

  // Agent 客户端卡：种子流量后出现两个协议兜底 kind，含 1h 会话/请求统计
  const clientActivity = page.getByTestId('dashboard-client-activity')
  await expect(clientActivity).toBeVisible()
  await expect(clientActivity.getByTestId('dashboard-client-activity-card')).toHaveCount(2)
  await expect(clientActivity.getByText('近1小时请求')).toHaveCount(2)

  const endpointSelect = page.getByRole('combobox').first()
  // 仪表盘数据改走聚合接口 /api/dashboard/summary
  const filterResponse = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return response.request().method() === 'GET'
      && url.pathname.endsWith('/api/dashboard/summary')
      && url.searchParams.get('endpoint') === 'openai'
  })
  await endpointSelect.click()
  await page.getByRole('option', { name: 'openai' }).click()
  await filterResponse
  await expect(endpointSelect).toContainText('openai')

  await page.reload()
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()
  await expect(endpointSelect).toContainText('openai')

  const refreshResponse = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return response.request().method() === 'GET'
      && url.pathname.endsWith('/api/dashboard/summary')
      && url.searchParams.get('endpoint') === 'openai'
  })
  await page.getByRole('button', { name: '刷新' }).click()
  await refreshResponse
})

test('dashboard keeps the setup guide collapsed when the selected endpoint has no traffic', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  // Only anthropic receives a request; scoping the dashboard to openai yields
  // an empty overview. "Has this deployment ever served traffic?" must stay
  // true so the cold-start guide does not resurrect on an idle filter.
  const seeded = await request.post(`${baseUrl}/v1/messages`, {
    data: anthropicPayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(seeded.status()).toBe(200)

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()
  await expect(page.getByText('完成初始化引导')).toBeVisible()

  const endpointSelect = page.getByRole('combobox').first()
  const filtered = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return response.request().method() === 'GET'
      && url.pathname.endsWith('/api/dashboard/summary')
      && url.searchParams.get('endpoint') === 'openai'
  })
  await endpointSelect.click()
  await page.getByRole('option', { name: 'openai' }).click()
  await filtered

  await expect(page.getByText('完成初始化引导')).toBeVisible()
  await expect(page.getByText('先走通这三步')).toBeHidden()
})

test('dashboard trend defaults to tokens mode and supports switching', async ({ page }) => {
  const baseUrl = harness.baseUrl()

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const trendMode = page.getByRole('group', { name: '趋势模式' })
  // Tokens is the default mode; traffic / cost stay switchable.
  const tokensMode = trendMode.getByRole('button', { name: 'Tokens' })
  await expect(tokensMode).toBeVisible()
  await expect(tokensMode).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByTestId('dashboard-trend-mode-tokens')).toBeVisible()
  // The chart subtitle is mode-specific metadata, not just the segmented
  // control — assert it so a mode change that fails to re-render is caught.
  await expect(page.getByText('最近 14 天输入与输出 Tokens 走势')).toBeVisible()

  const trafficMode = trendMode.getByRole('button', { name: '流量' })
  await expect(trafficMode).toBeVisible()
  await expect(trendMode.getByRole('button', { name: '成本' })).toBeVisible()
  await trafficMode.click()
  await expect(trafficMode).toHaveAttribute('aria-pressed', 'true')
  await expect(tokensMode).toHaveAttribute('aria-pressed', 'false')
  await expect(page.getByText('最近 14 天请求量与平均延迟走势')).toBeVisible()
  await expect(page.getByText('最近 14 天输入与输出 Tokens 走势')).toHaveCount(0)
})

function overviewSection(
  requests: number,
  inputTokens: number,
  outputTokens: number,
  errorCount: number
) {
  // Mirror the backend contract for the derived metrics: successRate is
  // 2xx / (2xx + 429 + failed) with pending excluded (none in these fixtures),
  // and cacheReadRatio is null until input usage is metered.
  const okRequests = Math.max(requests - errorCount, 0)
  const completedRequests = requests
  return {
    requests,
    inputTokens,
    outputTokens,
    errorCount,
    cachedTokens: 0,
    cacheReadTokens: 0,
    cacheCreationTokens: 0,
    avgLatencyMs: 0,
    okRequests,
    rateLimitedRequests: 0,
    failedRequests: errorCount,
    pendingRequests: 0,
    successRate: completedRequests > 0 ? okRequests / completedRequests : null,
    cacheReadRatio: inputTokens > 0 ? 0 : null
  }
}

/**
 * Intercept /api/dashboard/summary and overlay a custom overview shape onto the
 * real payload, falling through untouched when the upstream isn't JSON (e.g. an
 * intermittent error page) so the mock never throws opaquely.
 */
async function mockOverview(page: import('@playwright/test').Page, overview: Record<string, unknown>) {
  await page.route('**/api/dashboard/summary**', async (route) => {
    let json: Record<string, unknown>
    try {
      const response = await route.fetch()
      const contentType = response.headers()['content-type'] ?? ''
      if (!contentType.toLowerCase().includes('application/json')) {
        await route.fulfill({ response })
        return
      }
      json = await response.json()
    } catch {
      // `route.fetch()` may already have consumed the response by the time json
      // parsing fails; `route.continue()` would then throw. Fulfill a stub 502
      // so the handler always settles cleanly.
      await route.fulfill({ status: 502, contentType: 'application/json', body: '{}' })
      return
    }
    json.overview = { ...(json.overview ?? {}), ...overview }
    // `yesterday: null` lets a test exercise the "no prior-day baseline" path by
    // stripping the key, so the frontend reads overview.yesterday as missing
    // regardless of what the real backend returned.
    if (overview.yesterday === null) {
      delete json.overview.yesterday
    }
    await route.fulfill({ json })
  })
}

test('dashboard today cards render delta pills vs yesterday', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // Inject a controlled today/yesterday pair so the delta chips have a non-zero
  // prior-day baseline — the harness seeds no yesterday data, so without this
  // the chips stay hidden. The rest of the payload passes through unchanged.
  await mockOverview(page, {
    today: overviewSection(110, 220, 110, 2),
    yesterday: overviewSection(100, 200, 100, 1)
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const todayGrid = page.getByTestId('dashboard-today-grid')
  // requests 110 vs 100, input 220 vs 200, output 110 vs 100 → all +10.0%
  await expect(todayGrid).toContainText('+10.0%')
  // requests card carries the prior-day baseline hint
  await expect(todayGrid).toContainText('昨日同期 100')
})

test('dashboard cost card hides its delta chip when today is unpriced', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // Today's traffic exists but has no matching price (cost = null) while
  // yesterday was priced. null means unknown, not free: comparing it as 0
  // would render a misleading green -100% "cost dropped" chip.
  await mockOverview(page, {
    today: { ...overviewSection(10, 20, 10, 0), cost: null, unpricedRequests: 10 },
    yesterday: { ...overviewSection(10, 20, 10, 0), cost: 100 }
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const todayGrid = page.getByTestId('dashboard-today-grid')
  await expect(page.getByTestId('dashboard-today-value-cost')).toHaveText('—')
  await expect(todayGrid).toContainText('条请求未计价')
  await expect(todayGrid).not.toContainText('-100.0%')
})

test('dashboard today cards render em dashes for an idle day', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // Zero requests means the success rate and cache-hit ratio have no
  // denominator: both must read as unknown (em dash), never as a real 0%.
  await mockOverview(page, {
    today: overviewSection(0, 0, 0, 0),
    yesterday: null
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  await expect(page.getByTestId('dashboard-today-value-requests')).toHaveText('0')
  await expect(page.getByTestId('dashboard-today-value-error-rate')).toHaveText('—')
  await expect(page.getByTestId('dashboard-today-value-cache-read')).toHaveText('—')
  await expect(page.getByTestId('dashboard-today-value-cost')).toHaveText('—')
})

test('dashboard success rate stays neutral for a single failure in a large sample', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // 1 error in 1000 requests is 99.9% success: still worth showing the error
  // hint, but the value itself should not be painted destructive.
  await mockOverview(page, {
    today: overviewSection(1000, 0, 0, 1),
    yesterday: null
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const success = page.getByTestId('dashboard-today-value-error-rate')
  await expect(success).toHaveText('99.9%')
  await expect(success.locator('.text-destructive')).toHaveCount(0)
  await expect(page.getByTestId('dashboard-today-grid')).toContainText('查看失败请求')
})

test('dashboard success rate turns destructive at a material error share', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // 1 error in 100 requests is a 1% error rate: the threshold where the KPI
  // switches to the destructive treatment.
  await mockOverview(page, {
    today: overviewSection(100, 0, 0, 1),
    yesterday: null
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const success = page.getByTestId('dashboard-today-value-error-rate')
  await expect(success).toHaveText('99.0%')
  await expect(success.locator('.text-destructive')).toHaveCount(1)
})

test('dashboard usage distribution surfaces query failure with retry', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  // Seed one real request so recovery has a row to prove it rendered live data
  // rather than an empty (but successful) dimension response.
  const seeded = await request.post(`${baseUrl}/v1/messages`, {
    data: anthropicPayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(seeded.status()).toBe(200)

  // Force the dimension-stats endpoints to fail — the section must show a
  // failure state (not the "no data" empty state) and offer a retry entry.
  await page.route('**/api/stats/**', async (route) => {
    await route.fulfill({ status: 500, contentType: 'application/json', body: '{}' })
  })
  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()
  await expect(page.getByText('用量统计获取失败')).toBeVisible()
  await expect(page.getByTestId('dashboard-usage-row')).toHaveCount(0)

  // Retry while still failing: the request re-fires and the failure stays visible.
  const retried = page.waitForRequest((request) =>
    new URL(request.url()).pathname.endsWith('/api/stats/providers'))
  await page.getByRole('button', { name: '重试' }).click()
  await retried
  await expect(page.getByText('用量统计获取失败')).toBeVisible()

  // Recover: unmock and refresh from the toolbar. The error-state retry
  // button is not a stable trigger here — React Query keeps retrying the
  // failed query on its own, so the first unmocked attempt can already clear
  // the error and unmount the button. The toolbar refresh always exists.
  await page.unroute('**/api/stats/**')
  const recovered = page.waitForResponse((response) =>
    response.request().method() === 'GET'
    && new URL(response.url()).pathname.endsWith('/api/stats/providers')
    && response.status() === 200)
  await page.getByRole('button', { name: '刷新' }).click()
  await recovered
  await expect(page.getByText('用量统计获取失败')).toHaveCount(0)
  // The seeded request belongs to the `stub` provider, so exactly one provider
  // row must come back from live data.
  const rows = page.getByTestId('dashboard-usage-row')
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).toContainText('stub')
})

test('dashboard today cards hide delta pills when there is no yesterday baseline', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // today has traffic but yesterday is explicitly stripped (fresh-install shape)
  // → relDelta returns undefined for every metric → no delta chips render.
  // Passing `yesterday: null` (rather than relying on the real backend) keeps
  // the test deterministic across the midnight boundary and decouples it from
  // data written by sibling tests sharing this harness.
  await mockOverview(page, {
    today: overviewSection(110, 220, 110, 0),
    yesterday: null
  })

  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  const todayGrid = page.getByTestId('dashboard-today-grid')
  // Prove the mock actually took effect (today=110 rendered). Without this the
  // test would pass vacuously if the route handler silently fell through.
  await expect(todayGrid).toContainText('110')
  // No prior-day baseline → no signed delta pills (e.g. "+10.0%") anywhere.
  // The error-rate value "0.0%" is unsigned, so it doesn't match.
  await expect(todayGrid).not.toContainText(/[+-]\d/)
})

test('performance chart summaries use the English singular for one data point', async ({
  page,
  request
}) => {
  const baseUrl = harness.baseUrl()
  const anthropicResponse = await request.post(`${baseUrl}/v1/messages`, {
    data: anthropicPayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(anthropicResponse.status()).toBe(200)
  const openAiResponse = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: openAiPayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(openAiResponse.status()).toBe(200)
  await pollForDashboardData(request, baseUrl)

  // One observed model -> one bar per series -> "1 point" (not "1 points").
  const modelStats = await (await request.get(`${baseUrl}/api/stats/model?days=7&limit=50`)).json()
  expect(modelStats).toHaveLength(1)

  await page.goto(`${baseUrl}/ui/`)
  await page.evaluate(() => window.localStorage.setItem('cc-gw-language', 'en'))
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Dashboard', level: 1 })).toBeVisible()

  await page.getByText('Performance details').click()
  const chart = page.getByTestId('dashboard-inline-chart').first()
  await expect(chart).toBeVisible()
  await expect(chart).toHaveAttribute('aria-label', /\(1 point, peak [^)]+\)/)
  await expect(chart).not.toHaveAttribute('aria-label', /1 points/)
})
