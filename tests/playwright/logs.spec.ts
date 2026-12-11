import { expect, test } from '@playwright/test'
import fs from 'node:fs/promises'
import { setTimeout as delay } from 'node:timers/promises'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

const messagePayload = {
  model: 'stub-model',
  messages: [
    {
      role: 'user',
      content: [
        {
          type: 'text',
          text: 'Hello from Playwright logs test',
        },
      ],
    },
  ],
}

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

async function pollForAnyLog(request: any, baseUrl: string) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const response = await request.get(`${baseUrl}/api/logs?limit=10`)
    expect(response.status()).toBe(200)
    const body = await response.json()
    const item = body.items?.[0]
    if (item) {
      return item
    }
    await delay(250)
  }

  throw new Error('log entry not found in time')
}

test('logs web ui supports filters, columns, detail modal and export', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: baseUrl })

  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: {
      'content-type': 'application/json',
    },
  })
  expect(valid.status()).toBe(200)

  await pollForAnyLog(request, baseUrl)

  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.getByTestId('logs-filters-card')).toHaveCSS('position', 'static')
  await expect(page.getByRole('button', { name: '列设置' })).toBeVisible()

  // 默认关键列：客户端 / 路由模型 / 耗时 / 状态 / 成本；时间列始终显示
  for (const label of ['客户端', '路由模型', '耗时', '状态', '成本']) {
    await expect(page.locator('thead').getByText(label).first()).toBeVisible()
  }
  await expect(page.locator('thead').getByText('时间').first()).toBeVisible()
  await expect(page.locator('thead').getByText('Tokens')).toHaveCount(0)
  // 次级列默认关闭：密集表格先给「谁调用、路由到哪、结果如何」
  for (const label of ['端点', '提供商', '密钥', '请求模型', '错误信息']) {
    await expect(page.locator('thead').getByText(label)).toHaveCount(0)
  }
  // 紧凑筛选条：状态与客户端选择器始终可用
  await expect(page.getByRole('combobox', { name: '状态' })).toBeVisible()
  await expect(page.getByRole('combobox', { name: '客户端' })).toBeVisible()

  await page.getByRole('button', { name: '列设置' }).click()
  await expect(page.locator('label').filter({ hasText: 'Tokens' })).toBeVisible()
  await expect(page.locator('label').filter({ hasText: '耗时' })).toBeVisible()
  // Tokens 不在关键列默认值中：先打开、再关闭，验证列开关双向生效
  await page.locator('label').filter({ hasText: 'Tokens' }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('thead').getByText('Tokens')).toBeVisible()
  await page.getByRole('button', { name: '列设置' }).click()
  await page.locator('label').filter({ hasText: 'Tokens' }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('thead').getByText('Tokens')).not.toBeVisible()

  // v0.16 成本列：列偏好 v3 迁移后默认可见
  await expect(page.locator('thead').getByText('成本')).toBeVisible()

  // 快捷视图始终可见；模型筛选在「更多筛选」里，默认收起
  await page.getByRole('button', { name: '仅看失败' }).click()
  await expect(page.getByText('状态: 失败')).toBeVisible()
  await page.getByRole('button', { name: '全部流量' }).click()
  await page.getByRole('button', { name: '更多筛选' }).click()
  // The filter is only proven by the list request carrying `model=` — the seed
  // data already contains "stub-model" in rows, so a text assertion alone would
  // pass even if the filter never applied.
  const modelFiltered = page.waitForRequest((request) => {
    const url = new URL(request.url())
    return request.method() === 'GET'
      && url.pathname.endsWith('/api/logs')
      && url.searchParams.get('model') === 'stub-model'
  })
  await page.getByPlaceholder('如 deepseek-chat').fill('stub-model')
  await modelFiltered
  await expect(page.getByText('模型 ID: stub-model')).toBeVisible()

  await page.getByRole('combobox').last().click()
  await page.getByRole('option', { name: '50' }).click()
  await page.reload()
  await expect(page.getByRole('combobox').last()).toContainText('50')
  await expect(page.locator('thead').getByText('Tokens')).not.toBeVisible()

  const detailButton = page.getByRole('button', { name: '详情' }).first()
  await expect(detailButton).toBeVisible()
  await detailButton.click()

  const detailDialog = page.getByRole('dialog', { name: '日志详情' })
  await expect(detailDialog).toBeVisible()
  // Desktop details are a right-side inspector, not a centered full-screen
  // modal: the log list stays in view and payloads get the full inspector width.
  const inspectorBox = await page.getByTestId('log-details-inspector').boundingBox()
  const viewport = page.viewportSize()
  expect(inspectorBox).not.toBeNull()
  expect(viewport).not.toBeNull()
  expect(inspectorBox!.width).toBeLessThan(viewport!.width * 0.65)
  expect(inspectorBox!.x).toBeGreaterThan(viewport!.width * 0.35)
  expect(inspectorBox!.height).toBeGreaterThanOrEqual(viewport!.height * 0.9)
  await expect(detailDialog.getByRole('tab', { name: '客户端请求体' })).toBeVisible()
  await expect(detailDialog.getByRole('tab', { name: '客户端响应体' })).toBeVisible()
  await detailDialog.getByTestId('log-payload-client-request').getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('请求体已复制到剪贴板。')).toBeVisible()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('Hello from Playwright logs test')
  // payload 区改为 Tabs，仅挂载激活 tab，需先切换到「客户端响应体」
  await detailDialog.getByRole('tab', { name: '客户端响应体' }).click()
  await detailDialog.getByTestId('log-payload-client-response').getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('响应体已复制到剪贴板。')).toBeVisible()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('Stub response:')
  await page.keyboard.press('Escape')
  await expect(detailDialog).not.toBeVisible()

  const downloadPromise = page.waitForEvent('download')
  await page.getByRole('button', { name: /导出(?: ZIP)? 日志/ }).click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toMatch(/cc-gw-logs-.*\.zip$/)
})

test('logs deep links keep status and client filters in the address', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)
  await pollForAnyLog(request, baseUrl)

  // 仪表盘错误率卡片 / 客户端卡片下钻都走这条路径：scope 留在地址里，
  // 复制、刷新、后退都能回到同一次下钻。
  await page.goto(`${baseUrl}/ui/logs?status=error&clientKind=anthropic-compatible`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.getByText('状态: 失败')).toBeVisible()
  await expect(page.getByText('客户端: Anthropic 兼容客户端')).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/logs\?.*status=error/)
  await expect(page).toHaveURL(/\/ui\/logs\?.*clientKind=anthropic-compatible/)

  // 深链写入的就是当前视图，刷新后原样恢复
  await page.reload()
  await expect(page.getByText('状态: 失败')).toBeVisible()
  await expect(page.getByText('客户端: Anthropic 兼容客户端')).toBeVisible()
})

test('logs compact search sends q, shows a chip, and clears from a deep link seed', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)
  await pollForAnyLog(request, baseUrl)

  // 深链把 q 写进地址；清空 chip 后地址同步恢复为无参数的列表
  await page.goto(`${baseUrl}/ui/logs?q=no-such-log-entry`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.getByTestId('logs-search-input')).toHaveValue('no-such-log-entry')
  await expect(page.getByText('搜索: no-such-log-entry')).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/logs\?q=no-such-log-entry$/)

  // 输入触发带 q 的列表请求；清空 chip 后恢复完整列表
  const searchResponse = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return response.request().method() === 'GET'
      && url.pathname.endsWith('/logs')
      && url.searchParams.get('q') === 'still-no-such-entry'
  })
  await page.getByTestId('logs-search-input').fill('still-no-such-entry')
  await searchResponse
  await expect(page.getByText('搜索: still-no-such-entry')).toBeVisible()
  // 桌面表格与窄屏卡片列表都挂载了空态，只断言可见的那一份。
  await expect(page.getByText('当前筛选条件下没有匹配记录').filter({ visible: true })).toBeVisible()

  await page.getByText('搜索: still-no-such-entry').click()
  await expect(page.getByTestId('logs-search-input')).toHaveValue('')
  await expect(page.locator('tbody tr[data-log-id]').first()).toBeVisible()

  // 紧凑时间预设：写入 from/to 并生成日期 chip；「自定义」展开高级日期输入
  const now = new Date()
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
  const endOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 23, 59, 59, 999).getTime()
  const startOfWeekWindow = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 6).getTime()
  const expectRangeRequest = (from: number, to: number) =>
    page.waitForRequest((request) => {
      const url = new URL(request.url())
      return request.method() === 'GET'
        && url.pathname.endsWith('/api/logs')
        && Number(url.searchParams.get('from')) === from
        && Number(url.searchParams.get('to')) === to
    })

  const timePreset = page.getByRole('combobox', { name: '时间范围' })
  const todayFiltered = expectRangeRequest(startOfToday, endOfToday)
  await timePreset.click()
  await page.getByRole('option', { name: '今天', exact: true }).click()
  await todayFiltered
  await expect(page.getByText(/^起始日期: \d{4}-\d{2}-\d{2}$/)).toBeVisible()
  await expect(page.getByText(/^结束日期: \d{4}-\d{2}-\d{2}$/)).toBeVisible()

  // 近 7 天 = 6 天前 00:00 至今天 23:59:59.999
  const weekFiltered = expectRangeRequest(startOfWeekWindow, endOfToday)
  await timePreset.click()
  await page.getByRole('option', { name: '近 7 天' }).click()
  await weekFiltered

  await timePreset.click()
  await page.getByRole('option', { name: '自定义' }).click()
  const fromDateInput = page.getByLabel('起始日期')
  await expect(fromDateInput).toBeVisible()
  await expect(fromDateInput).toBeFocused()
})

test('logs last-24h deep link re-anchors an old window on load', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // A copied address can carry a "last 24 hours" timestamp that is already
  // days old. The selector must claim 近 24 小时 and the window must roll
  // forward instead of silently showing the stale range.
  const stale = new Date(Date.now() - 3 * 24 * 60 * 60 * 1000)
  const pad = (value: number) => String(value).padStart(2, '0')
  const staleFrom = `${stale.getFullYear()}-${pad(stale.getMonth() + 1)}-${pad(
    stale.getDate()
  )}T${pad(stale.getHours())}:${pad(stale.getMinutes())}:${pad(stale.getSeconds())}`

  // The first request may still carry the stale scope (the roll effect runs
  // after mount); wait for the re-anchored one.
  const reanchored = page.waitForRequest((request) => {
    const url = new URL(request.url())
    if (request.method() !== 'GET' || !url.pathname.endsWith('/api/logs')) return false
    const from = Number(url.searchParams.get('from'))
    if (!Number.isFinite(from) || from <= 0) return false
    const ageHours = (Date.now() - from) / 3_600_000
    return ageHours > 23.5 && ageHours < 24.5
  })

  await page.goto(`${baseUrl}/ui/logs?from=${encodeURIComponent(staleFrom)}`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.getByRole('combobox', { name: '时间范围' })).toContainText('近 24 小时')
  await reanchored
  // The re-anchored window is written back into the address, so the link the
  // user copies next is the window they are actually looking at.
  await expect.poll(() => new URL(page.url()).searchParams.get('from')).not.toBe(staleFrom)
})

test('logs keeps an explicit all-columns selection after a reload', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()

  // Turn on every secondary column: the stored value is then byte-identical to
  // the pre-redesign "all columns" default. The one-shot default migration must
  // not mistake this deliberate choice for the untouched old default.
  await page.getByRole('button', { name: '列设置' }).click()
  const columnPanel = page.getByRole('dialog').filter({ hasText: '列设置' }).first()
  for (const label of ['端点', '提供商', '请求模型', '密钥', 'Tokens', '错误信息']) {
    await columnPanel.getByRole('checkbox', { name: label }).click()
  }
  await page.keyboard.press('Escape')
  for (const label of ['端点', '提供商', '请求模型', '密钥', 'Tokens', '错误信息']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toBeVisible()
  }

  await page.reload()
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  for (const label of ['端点', '提供商', '客户端', '请求模型', '路由模型', '密钥', 'Tokens', '成本', '耗时', '状态', '错误信息']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toBeVisible()
  }
})

test('payload copy falls back to execCommand inside the detail dialog', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)
  await pollForAnyLog(request, baseUrl)

  // 非安全上下文 + Radix 焦点陷阱：降级用的隐藏 textarea 必须挂在对话框内部，
  // 否则焦点被抢回，execCommand 复制到的是空内容。
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true })
    ;(window as unknown as { __ccGwCopied: string | null }).__ccGwCopied = null
    const original = document.execCommand.bind(document)
    document.execCommand = (command: string) => {
      if (command === 'copy') {
        const active = document.activeElement as HTMLTextAreaElement | null
        ;(window as unknown as { __ccGwCopied: string | null }).__ccGwCopied = active?.value ?? null
        return true
      }
      return original(command)
    }
  })

  await page.goto(`${baseUrl}/ui/logs`)
  await page.getByRole('button', { name: '详情' }).first().click()
  const dialog = page.getByRole('dialog', { name: '日志详情' })
  await expect(dialog).toBeVisible()

  await dialog.getByTestId('log-payload-client-request').getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('请求体已复制到剪贴板。')).toBeVisible()
  const copied = await page.evaluate(
    () => (window as unknown as { __ccGwCopied: string | null }).__ccGwCopied
  )
  expect(copied ?? '').toContain('Hello from Playwright logs test')
})

test('log detail response payload copy and download preserve large full content', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: baseUrl })

  const marker = 'large-log-response-marker'
  const largeContent = `${marker}:${'x'.repeat(180_000)}`
  const valid = await request.post(`${baseUrl}/v1/chat/completions`, {
    data: {
      model: 'stub-model',
      messages: [{ role: 'user', content: largeContent }]
    },
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)

  await pollForAnyLog(request, baseUrl)

  await page.goto(`${baseUrl}/ui/logs`)
  await page.getByRole('button', { name: '详情' }).first().click()

  const detailDialog = page.getByRole('dialog', { name: '日志详情' })
  // payload 区改为 Tabs，先切到「客户端响应体」
  await detailDialog.getByRole('tab', { name: '客户端响应体' }).click()
  const responsePanel = detailDialog.getByTestId('log-payload-client-response')
  await expect(responsePanel.getByText(/仅显示前/)).toBeVisible()

  await responsePanel.getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('响应体已复制到剪贴板。')).toBeVisible()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain(marker)
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('x'.repeat(1000))

  const downloadPromise = page.waitForEvent('download')
  await responsePanel.getByRole('button', { name: '下载' }).click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toMatch(/cc-gw-log-.*客户端响应体.*\.json$/)
  const downloadPath = await download.path()
  expect(downloadPath).toBeTruthy()
  const downloadedText = await fs.readFile(downloadPath!, 'utf8')
  expect(downloadedText).toContain(marker)
  expect(downloadedText.length).toBeGreaterThan(180_000)
})

test('logs table controls respect column toggles, pagination, and export payloads', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)

  await pollForAnyLog(request, baseUrl)

  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.getByTestId('logs-filters-card')).toHaveCSS('position', 'static')

  await page.getByRole('button', { name: '列设置' }).click()
  const columnPanel = page.getByRole('dialog').filter({ hasText: '列设置' }).first()
  // 关键列默认不含 Tokens：打开后应出现，再重置回关键列默认值
  await expect(page.locator('th').filter({ hasText: 'Tokens' }).first()).toHaveCount(0)
  await columnPanel.getByRole('checkbox', { name: 'Tokens' }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('th').filter({ hasText: 'Tokens' }).first()).toBeVisible()

  await page.getByRole('button', { name: '列设置' }).click()
  await columnPanel.getByRole('button', { name: '重置' }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('th').filter({ hasText: 'Tokens' }).first()).toHaveCount(0)

  // 「客户端」列：默认可见（识别出的 client_kind，无则 '—'），可隐藏
  await expect(page.locator('th').filter({ hasText: '客户端' }).first()).toBeVisible()
  await page.getByRole('button', { name: '列设置' }).click()
  await columnPanel.getByRole('checkbox', { name: '客户端' }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('th').filter({ hasText: '客户端' }).first()).toHaveCount(0)

  const paginationResponse = page.waitForResponse((response) => {
    const url = new URL(response.url())
    return response.request().method() === 'GET' && url.pathname.endsWith('/logs') && url.searchParams.get('limit') === '50'
  })
  // 紧凑筛选栏有时间/状态/客户端三个 combobox，每页条数选择器在最后
  const perPageCombobox = page.getByRole('combobox').last()
  await perPageCombobox.click()
  await page.getByRole('option', { name: '50' }).click()
  await paginationResponse

  await page.getByRole('button', { name: '更多筛选' }).click()
  await page.getByPlaceholder('如 deepseek-chat').fill('stub-model')
  const exportResponse = page.waitForResponse((response) => response.url().endsWith('/logs/export') && response.request().method() === 'POST')
  await page.getByRole('button', { name: /导出(?: ZIP)? 日志/ }).click()
  const loggedExport = await exportResponse
  const exportPayload = loggedExport.request().postDataJSON()
  expect(exportPayload?.model).toBe('stub-model')
})

test('logs table auto-hides low-priority columns as the content area narrows', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(valid.status()).toBe(200)
  await pollForAnyLog(request, baseUrl)

  // Load directly at the canonical 1440 desktop with real rows: the loading
  // skeleton is wider than the populated table, so judging overflow against it
  // used to hide a column that the loaded data does not need. Wait for data
  // rows, then require the auto-hide candidate columns and no auto-hide badge.
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]').first()).toBeVisible()

  // 默认关键列（客户端/路由模型/成本/耗时/状态）不参与自动隐藏；先把
  // 错误/密钥/请求模型/Tokens 这些次级列打开，凑齐 9 个数据列。
  await page.getByRole('button', { name: '列设置' }).click()
  const columnPanel = page.getByRole('dialog').filter({ hasText: '列设置' }).first()
  for (const label of ['错误信息', '密钥', '请求模型', 'Tokens']) {
    await columnPanel.getByRole('checkbox', { name: label }).click()
  }
  await page.keyboard.press('Escape')
  await expect(page.locator('th').filter({ hasText: '错误信息' }).first()).toBeVisible()

  await expect(page.getByText(/窄屏已隐藏 \d+ 列/)).toHaveCount(0)
  for (const label of ['错误信息', '客户端', '密钥', '请求模型', '路由模型', 'Tokens', '成本', '耗时', '状态']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toBeVisible()
  }

  // 1000px viewport → content column ≈910px, below the 920px step. Only the
  // secondary columns drop; the default key columns stay so the compact view
  // still answers "who called / routed where".
  await page.setViewportSize({ width: 1000, height: 900 })
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()

  await expect(page.getByText(/窄屏已隐藏 \d+ 列/)).toBeVisible()
  for (const label of ['错误信息', '密钥', '请求模型', 'Tokens']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toHaveCount(0)
  }
  for (const label of ['客户端', '路由模型', '成本', '耗时', '状态']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toBeVisible()
  }

  // Header and body cell counts must stay in lockstep after columns drop.
  const headerCells = await page.locator('thead tr th').count()
  const firstRowCells = await page.locator('tbody tr[data-log-id]').first().locator('td').count()
  expect(firstRowCells).toBe(headerCells)

  // Just above the md breakpoint the sidebar is collapsed and the desktop
  // table is still rendered (~770px container). It must keep hiding the
  // secondary columns instead of treating that container width as "mobile".
  await page.setViewportSize({ width: 860, height: 900 })
  await expect(page.getByText(/窄屏已隐藏 4 列/)).toBeVisible()

  // Widening restores the full set (canonical 1440 desktop) and the table fits
  // the content column without horizontal scrolling.
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(page.getByText(/窄屏已隐藏 \d+ 列/)).toHaveCount(0)
  for (const label of ['错误信息', '客户端', '密钥', '请求模型', '路由模型']) {
    await expect(page.locator('th').filter({ hasText: label }).first()).toBeVisible()
  }
  const zhWidths = await page.evaluate(() => {
    const table = document.querySelector('table')
    return table ? { scroll: table.scrollWidth, client: table.parentElement?.clientWidth ?? 0 } : null
  })
  expect(zhWidths).not.toBeNull()
  expect(zhWidths!.scroll).toBeLessThanOrEqual(zhWidths!.client + 1)

  // English headers/values are wider than Chinese. A direct en load at 1440
  // must still fit all 11 enabled columns (the loading skeleton must not have
  // hidden any), then 1400 falls into the first hide step: exactly one column
  // drops and the singular plural form is used.
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.evaluate(() => window.localStorage.setItem('cc-gw-language', 'en'))
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Request Logs', level: 1 })).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]').first()).toBeVisible()
  await expect(page.getByText(/^\d+ columns? hidden$/)).toHaveCount(0)
  await expect(page.locator('th').filter({ hasText: 'Error' })).toBeVisible()

  await page.setViewportSize({ width: 1400, height: 900 })
  await expect(page.getByText('1 column hidden', { exact: true })).toBeVisible()
  await expect(page.locator('th').filter({ hasText: 'Error' })).toHaveCount(0)
  const enWidths = await page.evaluate(() => {
    const table = document.querySelector('table')
    return table ? { scroll: table.scrollWidth, client: table.parentElement?.clientWidth ?? 0 } : null
  })
  expect(enWidths).not.toBeNull()
  expect(enWidths!.scroll).toBeLessThanOrEqual(enWidths!.client + 1)
})

test('logs table assigns the same color marker to rows from the same session', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const requests = [
    { user: 'session-color-a', content: 'first session row' },
    { user: 'session-color-b', content: 'second session row' },
    { user: 'session-color-a', content: 'third session row' },
  ]

  for (const entry of requests) {
    const response = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
      data: {
        model: 'stub-model',
        user: entry.user,
        messages: [{ role: 'user', content: entry.content }]
      },
      headers: {
        'content-type': 'application/json'
      }
    })
    expect(response.status()).toBe(200)
  }

  await pollForAnyLog(request, baseUrl)

  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()

  const sessionARows = page.locator('tbody tr[data-session-id="session-color-a"]')
  const sessionBRows = page.locator('tbody tr[data-session-id="session-color-b"]')
  await expect(sessionARows).toHaveCount(2)
  await expect(sessionBRows).toHaveCount(1)

  const sessionAColor = await sessionARows.first().getAttribute('data-session-color')
  expect(sessionAColor).toBeTruthy()
  await expect(sessionARows.nth(1)).toHaveAttribute('data-session-color', sessionAColor ?? '')

  const sessionBColor = await sessionBRows.first().getAttribute('data-session-color')
  expect(sessionBColor).toBeTruthy()
  expect(sessionBColor).not.toBe(sessionAColor)
})

test('log inspector is addressable and follows browser history', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const created = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: { 'content-type': 'application/json' }
  })
  expect(created.status()).toBe(200)
  await pollForAnyLog(request, baseUrl)

  const scopedUrl = `${baseUrl}/ui/logs?provider=stub&model=stub-model`
  await page.goto(scopedUrl)
  const firstRow = page.locator('tbody tr[data-log-id]').first()
  await expect(firstRow).toBeVisible()
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  const logId = await firstRow.getAttribute('data-log-id')
  expect(logId).toBeTruthy()

  // Opening the inspector is a navigation: the address carries the request ID.
  await page.getByRole('button', { name: '详情' }).first().click()
  await expect(page).toHaveURL(new RegExp(`/ui/logs\\?.*requestId=${logId}`))
  const dialog = page.getByRole('dialog', { name: '日志详情' })
  await expect(dialog).toBeVisible()

  // Browser back closes the inspector but keeps the list scope.
  await page.goBack()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  await expect(page).toHaveURL(scopedUrl)

  // Forward reopens the same request.
  await page.goForward()
  await expect(dialog).toBeVisible()

  // Escape steps back to the list entry the row click pushed, so the copied
  // address is the list (and a second back press is a real navigation).
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(scopedUrl)
  await page.reload()
  await expect(dialog).toHaveCount(0)

  // An ID that no longer exists reports the miss instead of inventing content.
  await page.goto(`${baseUrl}/ui/logs?requestId=999999`)
  await expect(dialog).toBeVisible()
  await expect(dialog).toContainText('Not found')

  // Close → forward → close must step back both times. Rewriting the revisited
  // entry would leave a no-op Back press on a duplicated list URL.
  await page.goto(scopedUrl)
  await expect(firstRow).toBeVisible()
  await page.getByRole('button', { name: '详情' }).first().click()
  await expect(dialog).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await page.goForward()
  await expect(dialog).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await page.goBack()
  await expect(page).not.toHaveURL(scopedUrl)
})

test('a malformed scope in the address heals instead of freezing later edits', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // `status=bogus` and an empty `provider` are not expressible as filter
  // state; they must be dropped on load so the writer is not stuck comparing
  // a signature the state can never reach.
  await page.goto(`${baseUrl}/ui/logs?status=bogus&provider=`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/logs$/)

  await page.getByTestId('logs-search-input').fill('stub')
  await expect(page).toHaveURL(/\/ui\/logs\?q=stub$/)
})

test('an unusable requestId in the address is dropped on load', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // `?requestId=abc` matches no log; it must not survive every scope
  // write-back as a permanently broken address.
  await page.goto(`${baseUrl}/ui/logs?requestId=abc`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/logs$/)
  await expect(page.getByRole('dialog', { name: '日志详情' })).toHaveCount(0)
})

test('pagination is part of the address and survives a reload', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const session = 'e2e-page-two-window'
  for (let index = 0; index < 21; index += 1) {
    const response = await request.post(`${baseUrl}/v1/messages`, {
      data: {
        ...messagePayload,
        messages: [{ role: 'user', content: `page two message ${index}` }],
        metadata: { session_id: session }
      },
      headers: { 'content-type': 'application/json' }
    })
    expect(response.status()).toBe(200)
  }

  for (let attempt = 0; attempt < 20; attempt += 1) {
    const body = await (await request.get(`${baseUrl}/api/logs?session=${session}&limit=50`)).json()
    if ((body.total ?? 0) >= 21) break
    await delay(250)
  }

  await page.goto(`${baseUrl}/ui/logs?session=${session}`)
  await expect(page.getByText('会话 ID: e2e-page-two-window')).toBeVisible()
  await expect(page.getByText('第 1 / 2 页')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(20)

  await page.getByRole('button', { name: '下一页' }).click()
  await expect(page).toHaveURL(new RegExp(`/ui/logs\\?session=${session}&page=2$`))
  await expect(page.getByText('第 2 / 2 页')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(1)

  await page.reload()
  await expect(page.getByText('第 2 / 2 页')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(1)

  // A filter change is a new result set, so the page position resets (the
  // search hits the session id, so the window still spans both pages).
  await page.getByTestId('logs-search-input').fill('window')
  await expect(page).toHaveURL(new RegExp(`/ui/logs\\?session=${session}&q=window$`))
  await expect(page.getByText('第 1 / 2 页')).toBeVisible()
})

test('a page-size change repositions to the first page', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const session = 'e2e-page-size-window'
  for (let index = 0; index < 60; index += 1) {
    const response = await request.post(`${baseUrl}/v1/messages`, {
      data: {
        ...messagePayload,
        messages: [{ role: 'user', content: `page size message ${index}` }],
        metadata: { session_id: session }
      },
      headers: { 'content-type': 'application/json' }
    })
    expect(response.status()).toBe(200)
  }

  for (let attempt = 0; attempt < 20; attempt += 1) {
    const body = await (await request.get(`${baseUrl}/api/logs?session=${session}&limit=50`)).json()
    if ((body.total ?? 0) >= 60) break
    await delay(250)
  }

  await page.goto(`${baseUrl}/ui/logs?session=${session}`)
  await expect(page.getByText('第 1 / 3 页')).toBeVisible()
  // Query-string order is an implementation detail; assert the params only.
  const pageParam = () => new URL(page.url()).searchParams.get('page')
  await page.getByRole('button', { name: '下一页' }).click()
  await expect.poll(pageParam).toBe('2')
  await page.getByRole('button', { name: '下一页' }).click()
  await expect.poll(pageParam).toBe('3')
  await expect(page.getByText('第 3 / 3 页')).toBeVisible()

  // Page size is not part of the URL scope, so the reset effect cannot see it
  // as a filter edit — but the third page is out of range at 50 rows per page,
  // so the clamp effect runs in the same commit and must not override the
  // reset with its own last-page update.
  await page.getByRole('combobox').last().click()
  await page.getByRole('option', { name: '50' }).click()
  await expect(page.getByText('第 1 / 2 页')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(50)
  await expect.poll(pageParam).toBeNull()
  await expect.poll(() => new URL(page.url()).searchParams.get('session')).toBe(session)
})
