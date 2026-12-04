import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

// 冷启动向导验收：/setup 复用 workbench 的 BasicsStep/ModelsStep/
// useProviderForm 共享原语（v0.15 重写了这些原语）。一次真实任务走完
// 提供商 → 测试连接 → 路由 → API Key → 复制 Claude Code 配置 → 进入总览，
// 对应 Issue #4 的「接入主链路不超过 3 个工作区」验收项。
test('setup wizard takes a new provider through routing and a copyable Claude Code config', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: baseUrl })

  // 冷启动形态：清空 providers，让向导从 provider 表单开始
  const cfgResp = await request.get(`${baseUrl}/api/config`)
  expect(cfgResp.ok()).toBeTruthy()
  const baseCfg: any = await cfgResp.json()
  const emptied = { ...baseCfg, providers: [] }
  const putResp = await request.put(`${baseUrl}/api/config`, { data: emptied })
  expect(putResp.ok(), 'PUT /api/config should succeed').toBeTruthy()

  await page.goto(`${baseUrl}/ui/setup`)
  await expect(page.getByRole('heading', { name: '引导设置', level: 1 })).toBeVisible()
  // 步骤标题是 CardTitle（非 heading role），用步骤内的表单标题锚定
  await expect(page.getByRole('heading', { name: '选择提供商类型' })).toBeVisible()

  // 类型卡 + 基础信息（与面板同一套表单原语）
  await page.getByRole('button', { name: /OpenAI/ }).first().click()
  await page.getByPlaceholder('如 openai').fill('wizard-provider')
  await page.getByPlaceholder('https://api.example.com/v1').fill(stubBase)
  await page.getByPlaceholder('可留空以从环境变量读取').fill('stub-key')

  await page.getByRole('button', { name: '新增模型' }).click()
  await page.getByPlaceholder('如 claude-sonnet-4-5-20250929').fill('stub-model')
  await page.getByRole('button', { name: '保存并继续' }).click()

  // 保存成功进入路由步（CardDescription 文案锚定）；config 里 provider 已落库
  await expect(page.getByText('为 Anthropic 端点添加一条路由', { exact: false })).toBeVisible()
  const savedConfig: any = await (await request.get(`${baseUrl}/api/config`)).json()
  const provider = savedConfig.providers.find((item: any) => item.id === 'wizard-provider')
  expect(provider).toBeTruthy()
  expect(provider.baseUrl).toBe(stubBase)
  // Admin reads are write-only for upstream credentials: the stored key is
  // confirmed via the additive hint, never echoed in cleartext.
  expect(provider.apiKeyConfigured).toBe(true)
  expect(provider.apiKey).not.toBe('stub-key')
  expect(JSON.stringify(savedConfig)).not.toContain('stub-key')
  expect(provider.models.map((model: any) => model.id)).toEqual(['stub-model'])

  // 路由步：把客户端请求名指向刚保存的 provider:model。
  await page.getByLabel('来源模型（客户端请求名）').fill('claude-sonnet-4-5-20250929')
  await page.getByRole('button', { name: '保存路由' }).click()
  await expect(page.getByText('模型路由已更新。').first()).toBeVisible()
  await page.getByRole('button', { name: '下一步' }).click()

  // API Key 步：创建后展示一次完整密钥。
  await page.locator('#setupKeyName').fill('wizard-key')
  await page.getByRole('button', { name: '创建 Key' }).click()
  await expect(page.getByText('API 密钥已创建')).toBeVisible()
  await page.getByRole('button', { name: '下一步' }).click()

  // 验证步：真实测试连接，并复制可直接用于 Claude Code 的环境变量。
  await expect(page.getByRole('heading', { name: '连接验证' })).toBeVisible()
  await page.getByRole('button', { name: '测试连接' }).click()
  await expect(page.getByText('连接成功')).toBeVisible()
  await page.getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('密钥已复制')).toBeVisible()
  const copiedConfig = await page.evaluate(() => navigator.clipboard.readText())
  expect(copiedConfig).toContain('export ANTHROPIC_BASE_URL=')
  expect(copiedConfig).toContain('/anthropic')
  expect(copiedConfig).toMatch(/export ANTHROPIC_API_KEY=\S+/)
  expect(copiedConfig).not.toContain('<your-api-key>')

  // 复制的配置必须真的可用：用它向网关发一条 Anthropic Messages 请求，
  // 验证「Keys 放行 + 路由命中 + 上游转发」整条链路，而不是只检查文本。
  const snippetBase = copiedConfig.match(/export ANTHROPIC_BASE_URL=(\S+)/)?.[1]
  const snippetKey = copiedConfig.match(/export ANTHROPIC_API_KEY=(\S+)/)?.[1]
  expect(snippetBase).toBeTruthy()
  expect(snippetKey).toBeTruthy()
  const firstRequest = await request.post(`${snippetBase}/v1/messages`, {
    headers: {
      'content-type': 'application/json',
      'anthropic-version': '2023-06-01',
      'x-api-key': snippetKey!
    },
    data: {
      model: 'claude-sonnet-4-5-20250929',
      max_tokens: 32,
      messages: [{ role: 'user', content: 'verify the copied config works' }]
    }
  })
  expect(firstRequest.status()).toBe(200)
  const firstResponse = await firstRequest.json()
  expect(firstResponse.content?.[0]?.type).toBe('text')
  expect(firstResponse.content?.[0]?.text).toEqual(expect.any(String))
  expect(firstResponse.content[0].text.length).toBeGreaterThan(0)
  // 上游确实收到了转换后的请求，且模型来自刚保存的路由目标。
  expect(
    harness.stubRequests().some(
      (record) => record.path === '/v1/chat/completions' && record.model === 'stub-model'
    )
  ).toBeTruthy()

  // 完成回到总览，冷启动表单不再阻塞首屏。
  await page.getByRole('button', { name: '完成', exact: true }).click()
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()
})
