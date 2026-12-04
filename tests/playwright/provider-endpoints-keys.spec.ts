import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

/** GET /api/config, tolerating the startup warm-up window. */
async function getConfig(request: any, baseUrl: string) {
  const response = await request.get(`${baseUrl}/api/config`)
  expect(response.status()).toBe(200)
  return response.json()
}

/** PUT the whole config back with `providers` replaced. */
async function putProviders(request: any, baseUrl: string, providers: any[]) {
  const config = await getConfig(request, baseUrl)
  const response = await request.put(`${baseUrl}/api/config`, {
    data: { ...config, providers },
  })
  expect(response.status()).toBe(200)
}

/** Requests the stub upstream received, via its introspection route. */
async function stubRequests(request: any) {
  const response = await request.get(`http://127.0.0.1:${harness.stubPort}/__test/requests`)
  expect(response.status()).toBe(200)
  const body = await response.json()
  return body.requests as Array<{
    url: string
    authorization: string | null
    model: string | null
  }>
}

test('preset template create fills the detail panel and config', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()

  await page.goto(`${baseUrl}/ui/providers`)
  await expect(page.getByRole('heading', { name: '提供商', level: 1 })).toBeVisible()

  await page.getByRole('button', { name: '新增提供商' }).first().click()
  const createDialog = page.getByRole('dialog', { name: '新增提供商' })
  await expect(createDialog).toBeVisible()

  // 预设目录来自 GET /api/provider-presets（Rust 单源 10 条）
  const presetsResponse = await request.get(`${baseUrl}/api/provider-presets`)
  expect(presetsResponse.status()).toBe(200)
  const { presets } = await presetsResponse.json()
  expect(presets.length).toBe(10)
  expect(presets).toEqual(
    expect.arrayContaining([
      expect.objectContaining({
        id: 'openai',
        type: 'openai-responses',
        baseUrl: 'https://api.openai.com/v1',
        endpoints: [
          expect.objectContaining({
            protocol: 'openai',
            baseUrl: 'https://api.openai.com/v1'
          })
        ]
      })
    ])
  )

  // DeepSeek 预设：类型/Base URL/余额适配器一并预填（手动配置组只有协议
  // 模板，厂商类型只存在于预设目录）
  await createDialog.getByRole('combobox', { name: '模板' }).click()
  await page.getByRole('option', { name: /DeepSeek.*开放平台/ }).click()
  await expect(createDialog.getByPlaceholder('https://api.example.com/v1')).toHaveValue('https://api.deepseek.com/v1')
  await createDialog.getByPlaceholder('如 openai').fill('preset-deepseek')
  await createDialog.getByRole('button', { name: '创建' }).click()
  await expect(page.getByText('已添加提供商：preset-deepseek')).toBeVisible()

  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  // 详情面板余额分区显示已保存的适配器（DeepSeek）
  await expect(panel.getByRole('heading', { name: '余额' })).toBeVisible()
  await expect(panel.getByRole('combobox', { name: '余额适配器' })).toContainText('DeepSeek')

  const config = await getConfig(request, baseUrl)
  const created = config.providers.find((provider: any) => provider.id === 'preset-deepseek')
  expect(created.type).toBe('openai')
  expect(created.baseUrl).toBe('https://api.deepseek.com/v1')
  expect(created.balanceAdapter).toBe('deepseek')
  // 双协议预设：Anthropic 端点一并落库（同密钥，原生转发）
  expect(created.endpoints).toEqual([
    { id: 'anthropic', protocol: 'anthropic', baseUrl: 'https://api.deepseek.com/anthropic', label: null },
  ])
})

test('stored legacy key is write-only, kept on blank, and explicitly clearable', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`

  await putProviders(request, baseUrl, [
    {
      id: 'stub',
      label: 'Stub Provider',
      type: 'openai',
      baseUrl: stubBase,
      apiKey: 'legacy-key',
      defaultModel: 'stub-model',
      models: [{ id: 'stub-model', label: 'Stub Model' }],
    },
  ])

  // Read API never echoes the stored key, only the configured hint.
  const initial = await getConfig(request, baseUrl)
  const initialProvider = initial.providers.find((provider: any) => provider.id === 'stub')
  expect(initialProvider.apiKeyConfigured).toBe(true)
  expect(initialProvider.apiKey).not.toBe('legacy-key')
  expect(JSON.stringify(initial)).not.toContain('legacy-key')

  await page.goto(`${baseUrl}/ui/providers`)
  const legacyRailRow = page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' })
  // The rail and the profile share one auth presentation: a stored legacy key
  // must read as configured in both places (issue #29).
  await expect(legacyRailRow).toContainText('已配置 API Key')
  await legacyRailRow.click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await expect(panel.getByTestId('provider-auth-state')).toHaveText('已配置 API Key')
  // The rail shows the actual surface and refuses to claim health before any
  // real request was forwarded.
  await expect(legacyRailRow).toContainText('OpenAI Chat')
  await expect(legacyRailRow.getByTestId('provider-rail-observation')).toHaveText('暂无请求观测')
  await expect(panel.getByTestId('provider-traffic-observation')).toHaveText('暂无请求观测')
  await panel.getByTestId('provider-edit').click()

  // Blank save keeps the stored key; the field shows an empty "configured" input.
  const apiKeyInput = panel.getByTestId('provider-api-key-input')
  await expect(apiKeyInput).toHaveValue('')
  await expect(apiKeyInput).toHaveAttribute('placeholder', '已配置，留空保留')
  // Saving requires a dirty draft; rename (not the key) to trigger it.
  await panel.getByLabel('显示名称').fill('Stub Provider Renamed')
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Stub Provider Renamed')).toBeVisible()

  // The preserved key still authenticates the upstream request.
  const beforeKeep = (await stubRequests(request)).length
  const proxied = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: { model: 'stub-model', messages: [{ role: 'user', content: 'keep' }] },
  })
  expect(proxied.status()).toBe(200)
  const keptHits = (await stubRequests(request)).slice(beforeKeep)
  expect(keptHits.find((hit) => hit.model === 'stub-model')?.authorization).toBe('Bearer legacy-key')

  // A real forwarded request is what flips "no samples" into an observation —
  // the configured key alone never did.
  await page.reload()
  const renamedRow = page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider Renamed' })
  await expect(renamedRow.getByTestId('provider-rail-observation')).toHaveText(/近 7 天 .* 次请求/)
  await renamedRow.click()
  await expect(panel.getByTestId('provider-traffic-observation')).toHaveText(/近 7 天 .* 次请求/)

  // Explicit clear removes it on save.
  await panel.getByTestId('provider-edit').click()
  await panel.getByTestId('provider-api-key-clear').click()
  await expect(apiKeyInput).toHaveAttribute('placeholder', '保存后清除密钥')
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Stub Provider Renamed')).toBeVisible()

  // Clearing the last credential flips both surfaces to the same "none" state.
  await expect(
    page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider Renamed' })
  ).toContainText('未配置密钥')
  await expect(panel.getByTestId('provider-auth-state')).toHaveText('未配置密钥')

  const cleared = await getConfig(request, baseUrl)
  const clearedProvider = cleared.providers.find((provider: any) => provider.id === 'stub')
  expect(clearedProvider.apiKeyConfigured).not.toBe(true)
  expect(clearedProvider.apiKey).toBeFalsy()

  const beforeClear = (await stubRequests(request)).length
  const unauthenticated = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: { model: 'stub-model', messages: [{ role: 'user', content: 'clear' }] },
  })
  expect(unauthenticated.status()).toBe(200)
  const clearedHits = (await stubRequests(request)).slice(beforeClear)
  expect(clearedHits.find((hit) => hit.model === 'stub-model')?.authorization).toBeNull()
})

test('dual-endpoint provider routes native protocols and switches keys', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`

  // 主端点 anthropic + openai 补充端点 + 两把命名密钥（active: key-a）
  await putProviders(request, baseUrl, [
    {
      id: 'stub',
      label: 'Stub Provider',
      type: 'openai',
      baseUrl: stubBase,
      apiKey: 'legacy-key',
      defaultModel: 'stub-model',
      models: [{ id: 'stub-model', label: 'Stub Model' }],
    },
    {
      id: 'dual',
      label: 'Dual Surface',
      type: 'anthropic',
      baseUrl: stubBase,
      defaultModel: 'dual-model',
      models: [{ id: 'dual-model', label: 'Dual Model' }],
      endpoints: [
        { id: 'chat', protocol: 'openai', baseUrl: stubBase },
      ],
      keys: [
        { id: 'key-a', value: 'sk-alpha', active: true },
        { id: 'key-b', value: 'sk-beta' },
      ],
    },
  ])

  // OpenAI 协议请求命中 openai 补充端点（/v1/chat/completions 原生转发）
  const openaiResponse = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: { model: 'dual-model', messages: [{ role: 'user', content: 'hello' }] },
  })
  expect(openaiResponse.status()).toBe(200)

  // Anthropic 协议请求命中主端点（/v1/messages 原生转发，非流式）
  const anthropicResponse = await request.post(`${baseUrl}/v1/messages`, {
    headers: { 'x-api-key': 'e2e-key', 'anthropic-version': '2023-06-01' },
    data: { model: 'dual-model', max_tokens: 64, messages: [{ role: 'user', content: 'hi' }] },
  })
  expect(anthropicResponse.status()).toBe(200)
  const message = await anthropicResponse.json()
  expect(message.type).toBe('message')
  expect(message.usage.input_tokens).toBe(9)

  // Stub 收到的两条请求分别落在各自协议面，且用 active 命名密钥认证
  const requests = await stubRequests(request)
  const chatHit = requests.find((item) => item.url === '/v1/chat/completions' && item.model === 'dual-model')
  const messagesHit = requests.find((item) => item.url === '/v1/messages' && item.model === 'dual-model')
  expect(chatHit).toBeTruthy()
  expect(chatHit.authorization).toBe('Bearer sk-alpha')
  expect(messagesHit).toBeTruthy()
  expect(messagesHit.authorization).toBe('Bearer sk-alpha')

  // UI：切换 active 密钥到 key-b 并保存（行序即 key-a、key-b；输入值不算
  // 文本内容，hasText 过滤不了 input，按序取第二行）
  await page.goto(`${baseUrl}/ui/providers`)
  const dualRailRow = page.getByTestId('provider-rail-row').filter({ hasText: 'Dual Surface' })
  // Named keys count as configured in the rail and are itemized in the profile.
  await expect(dualRailRow).toContainText('2 个密钥')
  await dualRailRow.click()
  await expect(page.getByTestId('provider-auth-state')).toHaveText('2 个命名密钥 · 当前 key-a')
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  // 面板默认只读档案，显式进入编辑
  await panel.getByTestId('provider-edit').click()
  await expect(panel.getByTestId('provider-key-row')).toHaveCount(2)
  // Stored key values are write-only: the editor shows an empty, "configured"
  // field instead of the redacted sentinel.
  const keyValueA = panel.getByTestId('provider-key-row').nth(0).getByLabel('密钥值')
  await expect(keyValueA).toHaveValue('')
  await expect(keyValueA).toHaveAttribute('placeholder', '已配置，留空保留')
  const keyRowB = panel.getByTestId('provider-key-row').nth(1)
  await keyRowB.getByLabel('生效').check()
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Dual Surface')).toBeVisible()

  const afterSave = await getConfig(request, baseUrl)
  const dualProvider = afterSave.providers.find((provider: any) => provider.id === 'dual')
  expect(dualProvider.keys.map((key: any) => ({ id: key.id, active: key.active === true }))).toEqual([
    { id: 'key-a', active: false },
    { id: 'key-b', active: true },
  ])

  // 切换后再打一条请求 → stub 收到 Bearer sk-beta
  const switchedResponse = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: { model: 'dual-model', messages: [{ role: 'user', content: 'again' }] },
  })
  expect(switchedResponse.status()).toBe(200)
  const switchedRequests = await stubRequests(request)
  const switchedHit = switchedRequests
    .filter((item) => item.url === '/v1/chat/completions')
    .pop()
  expect(switchedHit.authorization).toBe('Bearer sk-beta')

  // 删除当前激活的 key-b → 剩余首把（key-a）自动晋升为生效（保存后回档案态，
  // 重新进入编辑）
  await panel.getByTestId('provider-edit').click()
  const activeRow = panel.getByTestId('provider-key-row').nth(1)
  await activeRow.getByRole('button', { name: '删除' }).click()
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Dual Surface')).toBeVisible()
  await expect
    .poll(async () => {
      const afterDelete = await getConfig(request, baseUrl)
      const provider = afterDelete.providers.find((item: any) => item.id === 'dual')
      return provider.keys.map((key: any) => ({ id: key.id, active: key.active === true }))
    })
    .toEqual([{ id: 'key-a', active: true }])

  // 晋升后的 key-a 重新生效
  const promotedResponse = await request.post(`${baseUrl}/openai/v1/chat/completions`, {
    data: { model: 'dual-model', messages: [{ role: 'user', content: 'promoted' }] },
  })
  expect(promotedResponse.status()).toBe(200)
  const promotedHit = (await stubRequests(request))
    .filter((item: any) => item.url === '/v1/chat/completions')
    .pop()
  expect(promotedHit.authorization).toBe('Bearer sk-alpha')
})

test('panel endpoint table edits save to config', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await panel.getByTestId('provider-edit').click()

  // 添加一个 openai 补充端点
  await panel.getByRole('button', { name: '添加端点' }).click()
  const endpointRow = panel.getByTestId('surface-endpoint-row')
  await expect(endpointRow).toHaveCount(1)
  await endpointRow.getByLabel('端点 ID').fill('chat-surface')
  await endpointRow.getByLabel('端点 Base URL').fill(stubBase)
  // 协议默认 anthropic → 切到 OpenAI Chat Completions
  await endpointRow.getByLabel('协议').click()
  await page.getByRole('option', { name: 'OpenAI Chat Completions' }).click()

  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Stub Provider')).toBeVisible()

  const config = await getConfig(request, baseUrl)
  const stubProvider = config.providers.find((provider: any) => provider.id === 'stub')
  expect(stubProvider.endpoints).toEqual([
    // 未填备注时 label 序列化为 null（Rust Option 无 skip）
    { id: 'chat-surface', protocol: 'openai', baseUrl: stubBase, label: null },
  ])

  // 删除端点行后保存 → endpoints 清空（回到仅主端点）。用 poll 断言：同文案
  // 的残留 toast 可能先满足可见断言，而第二次 PUT 尚未落库。
  await panel.getByTestId('provider-edit').click()
  const endpointRowAfter = panel.getByTestId('surface-endpoint-row')
  await endpointRowAfter.getByRole('button', { name: '删除' }).click()
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText('已更新提供商：Stub Provider')).toBeVisible()
  await expect
    .poll(async () => {
      const afterRemove = await getConfig(request, baseUrl)
      const stubAfter = afterRemove.providers.find((provider: any) => provider.id === 'stub')
      return stubAfter.endpoints ?? 'pending'
    })
    .toEqual([])
})

test('balance refresh shows the normalized snapshot', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`

  // deepseek 适配器 + stub 余额端点（/user/balance 返回 110.00 CNY）
  await putProviders(request, baseUrl, [
    {
      id: 'stub',
      label: 'Stub Provider',
      type: 'openai',
      baseUrl: stubBase,
      apiKey: 'stub-key',
      defaultModel: 'stub-model',
      models: [{ id: 'stub-model', label: 'Stub Model' }],
    },
    {
      id: 'funded',
      label: 'Funded',
      type: 'openai',
      baseUrl: stubBase,
      apiKey: 'stub-key',
      balanceAdapter: 'deepseek',
      models: [{ id: 'stub-model' }],
    },
  ])

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Funded' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await panel.getByRole('button', { name: '刷新余额' }).click()

  await expect(panel.getByText('110.00 CNY')).toBeVisible()
  // 原始返回折叠在编辑态余额分区的 Disclosure 里
  await panel.getByTestId('provider-edit').click()
  await panel.getByText('原始返回数据').click()
  await expect(panel.getByText('"is_available"')).toBeVisible()

  // 快照落在网关运行态（/api/providers/balances 可查），不写入配置
  const balancesResponse = await request.get(`${baseUrl}/api/providers/balances`)
  expect(balancesResponse.status()).toBe(200)
  const { balances } = await balancesResponse.json()
  const funded = balances.find((item: any) => item.providerId === 'funded')
  expect(funded.adapter).toBe('deepseek')
  expect(funded.display).toBe('110.00 CNY')
})

test('balance refresh failure surfaces an error toast and stores no snapshot', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()

  // 适配器指向不可达上游 → 刷新 502 → 错误 toast，运行态无快照
  await putProviders(request, baseUrl, [
    {
      id: 'stub',
      label: 'Stub Provider',
      type: 'openai',
      baseUrl: `http://127.0.0.1:${harness.stubPort}`,
      apiKey: 'stub-key',
      defaultModel: 'stub-model',
      models: [{ id: 'stub-model', label: 'Stub Model' }],
    },
    {
      id: 'broke',
      label: 'Broke',
      type: 'openai',
      baseUrl: 'http://127.0.0.1:9/v1',
      apiKey: 'stub-key',
      balanceAdapter: 'deepseek',
      models: [{ id: 'stub-model' }],
    },
  ])

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Broke' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await panel.getByRole('button', { name: '刷新余额' }).click()

  await expect(page.getByText('余额刷新失败', { exact: false })).toBeVisible()
  const balancesResponse = await request.get(`${baseUrl}/api/providers/balances`)
  const { balances } = await balancesResponse.json()
  expect(balances.find((item: any) => item.providerId === 'broke')).toBeFalsy()
})

test('unsaved draft guards SPA route leave and incomplete rows count as dirty', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  const stubBase = `http://127.0.0.1:${harness.stubPort}`

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()

  // 只填 Base URL 的端点行会被 serialize() 过滤 —— 旧 dirty 判定把它当成
  // 「无修改」，切换后面板整行消失且无确认。原始表单判定必须抓住它。
  await panel.getByTestId('provider-edit').click()
  await panel.getByRole('button', { name: '添加端点' }).click()
  const endpointRow = panel.getByTestId('surface-endpoint-row')
  await endpointRow.getByLabel('端点 Base URL').fill(stubBase)
  await expect(panel.getByTestId('provider-save')).toBeVisible()

  // SPA 路由离开（侧栏）此前无守卫：beforeunload 不覆盖客户端导航。
  await page.getByRole('link', { name: '请求日志' }).click()
  const leaveDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' })
  await expect(leaveDialog).toBeVisible()
  await leaveDialog.getByRole('button', { name: '取消' }).click()
  await expect(leaveDialog).toHaveCount(0)
  await expect(panel).toBeVisible()

  // 确认后离开，草稿丢弃
  await page.getByRole('link', { name: '请求日志' }).click()
  await expect(leaveDialog).toBeVisible()
  await leaveDialog.getByRole('button', { name: '放弃修改并离开' }).click()
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()

  // 回到提供商页：草稿已清（无保存页脚），端点行未落库
  await page.getByRole('link', { name: '提供商' }).first().click()
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panelAfter = page.getByTestId('provider-detail-panel')
  await expect(panelAfter).toBeVisible()
  // 草稿已清：重进编辑态也不应有保存页脚与端点行
  await panelAfter.getByTestId('provider-edit').click()
  await expect(panelAfter.getByTestId('provider-save')).toHaveCount(0)
  await expect(panelAfter.getByTestId('surface-endpoint-row')).toHaveCount(0)
})

test('browser back to the routing page guards the dirty provider draft', async ({ page }) => {
  const baseUrl = harness.baseUrl()

  // 从 /routing 页经侧栏进入提供商页：拆页后 pathname 变化，providers 页
  // 的路由守卫覆盖这次导航
  await page.goto(`${baseUrl}/ui/routing`)
  await expect(page.getByRole('heading', { name: '路由', level: 1 })).toBeVisible()
  await page.getByRole('link', { name: '提供商' }).first().click()
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  // 脏稿：添加端点只填 Base URL
  await panel.getByTestId('provider-edit').click()
  await panel.getByRole('button', { name: '添加端点' }).click()
  await panel.getByTestId('surface-endpoint-row').getByLabel('端点 Base URL')
    .fill(`http://127.0.0.1:${harness.stubPort}`)
  await expect(panel.getByTestId('provider-save')).toBeVisible()

  // 浏览器后退到 /routing 是 POP：不经过侧栏点击，必须由路由守卫拦截
  await page.goBack()
  const leaveDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' })
  await expect(leaveDialog).toBeVisible()
  await leaveDialog.getByRole('button', { name: '取消' }).click()
  await expect(leaveDialog).toHaveCount(0)
  await expect(panel).toBeVisible()
  await expect(panel.getByTestId('provider-save')).toBeVisible()

  // 确认后回到 /routing 页，草稿丢弃
  await page.goBack()
  await expect(leaveDialog).toBeVisible()
  await leaveDialog.getByRole('button', { name: '放弃修改并离开' }).click()
  await expect(page.getByTestId('provider-detail-panel')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: '路由', level: 1 })).toBeVisible()
})

test('creating a provider guards the previous dirty draft', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await panel.getByTestId('provider-edit').click()
  await panel.getByRole('button', { name: '添加端点' }).click()
  await panel.getByTestId('surface-endpoint-row').getByLabel('端点 Base URL')
    .fill(`http://127.0.0.1:${harness.stubPort}`)
  await expect(panel.getByTestId('provider-save')).toBeVisible()

  // 创建成功后的自动选中会卸载旧脏稿面板（URL 不变，路由守卫看不见），
  // 必须先确认
  const createAndConfirm = async (providerId: string, action: '取消' | '放弃修改并离开') => {
    await page.getByRole('button', { name: '新增提供商' }).first().click()
    const createDialog = page.getByRole('dialog', { name: '新增提供商' })
    await expect(createDialog).toBeVisible()
    await createDialog.getByRole('combobox', { name: '模板' }).click()
    await page.getByRole('option', { name: /DeepSeek.*开放平台/ }).click()
    await createDialog.getByPlaceholder('如 openai').fill(providerId)
    await createDialog.getByRole('button', { name: '创建' }).click()
    const leaveDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' })
    await expect(leaveDialog).toBeVisible()
    await leaveDialog.getByRole('button', { name: action }).click()
    await expect(leaveDialog).toHaveCount(0)
  }

  // 取消：草稿保留、选中不变
  await createAndConfirm('guard-cancel', '取消')
  await expect(panel).toBeVisible()
  await expect(panel.getByTestId('provider-save')).toBeVisible()
  await expect(panel).toContainText('Stub Provider')

  // 确认：切换到新建的 provider，旧草稿丢弃（新面板无保存页脚、不再是
  // Stub Provider 的编辑态）
  await createAndConfirm('guard-confirm', '放弃修改并离开')
  const switchedPanel = page.getByTestId('provider-detail-panel')
  await expect(switchedPanel).not.toContainText('Stub Provider')
  await expect(switchedPanel.getByTestId('provider-save')).toHaveCount(0)
})

test('editing during the post-create config refetch still guards the draft', async ({ page }) => {
  const baseUrl = harness.baseUrl()

  // 创建后的自动选中要等配置刷新返回。延迟该 GET，模拟慢配置响应，
  // 让「刷新在途期间开始编辑」的窗口可复现：切换时必须读最新脏稿
  // 状态（曾因异步闭包捕获创建时的 dirty=false 而静默丢稿）。
  let delayConfigGet = false
  await page.route('**/api/config', async (route) => {
    if (delayConfigGet && route.request().method() === 'GET') {
      await new Promise((resolve) => setTimeout(resolve, 3000))
    }
    await route.continue()
  })

  await page.goto(`${baseUrl}/ui/providers`)
  await page.getByTestId('provider-rail-row').filter({ hasText: 'Stub Provider' }).click()
  const panel = page.getByTestId('provider-detail-panel')
  await expect(panel).toBeVisible()
  await panel.getByTestId('provider-edit').click()

  // 面板初始无草稿时创建 → onCreated 进入刷新等待
  delayConfigGet = true
  await page.getByRole('button', { name: '新增提供商' }).first().click()
  const createDialog = page.getByRole('dialog', { name: '新增提供商' })
  await createDialog.getByRole('combobox', { name: '模板' }).click()
  await page.getByRole('option', { name: /DeepSeek.*开放平台/ }).click()
  await createDialog.getByPlaceholder('如 openai').fill('refetch-race')
  await createDialog.getByRole('button', { name: '创建' }).click()

  // 刷新在途期间开始编辑旧 Provider（对话框已关，面板可交互）
  await panel.getByRole('button', { name: '添加端点' }).click()
  await panel.getByTestId('surface-endpoint-row').getByLabel('端点 Base URL')
    .fill(`http://127.0.0.1:${harness.stubPort}`)
  await expect(panel.getByTestId('provider-save')).toBeVisible()

  // 刷新返回后不得静默切换；取消则草稿保留
  const leaveDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' })
  await expect(leaveDialog).toBeVisible({ timeout: 15_000 })
  await leaveDialog.getByRole('button', { name: '取消' }).click()
  await expect(leaveDialog).toHaveCount(0)
  await expect(panel).toBeVisible()
  await expect(panel.getByTestId('provider-save')).toBeVisible()
  delayConfigGet = false
})
