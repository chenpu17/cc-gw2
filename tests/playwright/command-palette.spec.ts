import { expect, test } from '@playwright/test'
import { seedCockpitConfig } from './data-fixtures'
import { createGatewayHarness } from './harness'

/**
 * The palette is a local index over cached config + a small recent list. These
 * tests prove the four promises that make it more than a nav menu:
 *   1. a full model/provider id resolves the exact entity, including two
 *      providers that expose the same model id,
 *   2. a bare request id deep-links into the logs drawer (and a missing id
 *      states that clearly),
 *   3. results never index secrets, and opening the palette never mutates
 *      config,
 *   4. keyboard/IME/mobile/focus behavior stays out of the way of other modals.
 */

const harness = createGatewayHarness()
const PALETTE_NAME = '命令面板'
const PALETTE_PLACEHOLDER = '搜索页面、模型、提供商、端点或请求 ID…'
let logId = 0

test.beforeAll(async ({ request }) => {
  await harness.start()
  await seedCockpitConfig(request, harness)
  const baseUrl = harness.baseUrl()

  // A second provider exposing the same model id as openai-lab. The exact id
  // must return both rows, and the provider id must narrow to one.
  const configResponse = await request.get(`${baseUrl}/api/config`)
  const revision = configResponse.headers()['etag']
  const config = await configResponse.json()
  const deepseek = (config.providers as Array<Record<string, any>>).find(
    (provider) => provider.id === 'deepseek-lab'
  )
  deepseek.models.push({ id: 'gpt-5.1', label: 'GPT-5.1 (mirror)' })

  // Push the catalog well past the rendered-page cap (50 models). Entries
  // beyond it must still be findable by search; only rendering is capped.
  const openaiLab = (config.providers as Array<Record<string, any>>).find(
    (provider) => provider.id === 'openai-lab'
  )
  for (let index = 0; index < 80; index += 1) {
    const suffix = String(index).padStart(2, '0')
    openaiLab.models.push({ id: `needle-${suffix}`, label: `Needle ${suffix}` })
  }
  const put = await request.put(`${baseUrl}/api/config`, {
    data: config,
    headers: revision ? { 'if-match': revision } : {}
  })
  expect(put.ok(), await put.text()).toBeTruthy()

  // One real request so a request-id deep link has a record to open.
  await request.post(`${baseUrl}/v1/messages`, {
    data: {
      model: 'stub-model',
      max_tokens: 32,
      messages: [{ role: 'user', content: [{ type: 'text', text: 'palette request' }] }]
    },
    headers: { 'content-type': 'application/json' }
  })
  for (let attempt = 0; attempt < 20 && !logId; attempt += 1) {
    const list = await (await request.get(`${baseUrl}/api/logs?limit=1`)).json()
    logId = list.items?.[0]?.id ?? 0
    if (!logId) await new Promise((resolve) => setTimeout(resolve, 200))
  }
  expect(logId).toBeGreaterThan(0)
})

test.afterAll(async () => {
  await harness.stop()
})

async function openPalette(page: import('@playwright/test').Page) {
  // The global key listener attaches with the shell; pressing ⌘K before the
  // app mounts would go nowhere (and did, in the first draft).
  await expect(page.getByTestId('app-shell')).toBeVisible()
  await page.keyboard.press('ControlOrMeta+k')
  const dialog = page.getByRole('dialog', { name: PALETTE_NAME })
  await expect(dialog).toBeVisible()
  return dialog
}

test('an exact model id resolves the entity, and provider ids disambiguate duplicates', async ({
  page
}) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)

  await input.fill('gpt-5.1')
  const openaiRow = page.locator('[data-command-key="model:openai-lab:gpt-5.1"]')
  const mirrorRow = page.locator('[data-command-key="model:deepseek-lab:gpt-5.1"]')
  await expect(openaiRow).toBeVisible()
  await expect(mirrorRow).toBeVisible()

  // Exact id beats every fuzzy page/action match: the first selectable row is
  // one of the two model entities.
  const firstEntity = page
    .locator('[data-testid="command-item-model"], [data-testid="command-item-provider"]')
    .first()
  await expect(firstEntity).toHaveAttribute(
    'data-command-key',
    /^model:(openai-lab|deepseek-lab):gpt-5\.1$/
  )

  await input.fill('gpt-5.1 deepseek')
  await expect(mirrorRow).toBeVisible()
  await expect(openaiRow).toBeHidden()

  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(
    new RegExp(`/ui/models\\?provider=deepseek-lab&model=gpt-5\\.1$`)
  )
  await expect(page.getByTestId('models-detail')).toContainText('gpt-5.1')
})

test('providers, endpoints, and recents are addressable from one palette', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)

  await openPalette(page)
  await page.getByPlaceholder(PALETTE_PLACEHOLDER).fill('gemini-lab')
  // Provider id also names its models; pick the provider row explicitly.
  await page.locator('[data-command-key="provider:gemini-lab"]').click()
  // The deep link selects the provider and strips its query param; the panel
  // (not the URL) is the durable assertion.
  await expect(page.getByTestId('provider-detail-panel')).toContainText('gemini-lab')

  await openPalette(page)
  await page.getByPlaceholder(PALETTE_PLACEHOLDER).fill('openai')
  await page.locator('[data-command-key="endpoint:openai"]').click()
  await expect(page).toHaveURL(/\/ui\/routing\?endpoint=openai$/)

  // Reopening with no query leads with the targets just visited; recents hold
  // labels/routes only, never payloads.
  await openPalette(page)
  const recent = page.getByTestId('command-group-recent')
  await expect(recent.locator('[data-command-key="endpoint:openai"]')).toBeVisible()
  await expect(recent.locator('[data-command-key="provider:gemini-lab"]')).toBeVisible()
})

test('a request id deep-links to the drawer and a missing id states why', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)

  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)
  await input.fill(String(logId))
  await page.locator(`[data-command-key="request:${logId}"]`).click()
  await expect(page).toHaveURL(new RegExp(`/ui/logs\\?requestId=${logId}$`))
  await expect(page.getByTestId('log-details-inspector')).toContainText(`ID #${logId}`)

  // The drawer is a modal: while it is open ⌘K intentionally does nothing.
  await page.keyboard.press('Escape')
  await expect(page.getByTestId('log-details-inspector')).toBeHidden()
  await openPalette(page)
  await input.fill('999999')
  await page.locator('[data-command-key="request:999999"]').click()
  await expect(page).toHaveURL(/\/ui\/logs\?requestId=999999$/)
  await expect(page.getByTestId('log-details-inspector')).toContainText('无法加载日志详情。')
})

test('secrets and payload bodies are not indexed, and opening never writes config', async ({
  page,
  request
}) => {
  const baseUrl = harness.baseUrl()
  const before = await (await request.get(`${baseUrl}/api/config`)).text()
  const revisionBefore = (await request.get(`${baseUrl}/api/config`)).headers()['etag']

  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)
  await input.fill('fixture-upstream-key')
  await expect(page.locator('[data-testid^="command-item-"]:visible')).toHaveCount(0)
  await expect(page.getByText('没有匹配结果')).toBeVisible()

  // Recents persist labels/routes only.
  await input.fill('gpt-5.1')
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/ui\/models\?/)
  const stored = await page.evaluate(() =>
    window.localStorage.getItem('cc-gw.shell.recent-commands')
  )
  expect(stored).toBeTruthy()
  expect(stored).not.toContain('fixture-upstream-key')
  expect(stored).not.toContain('apiKey')

  // The palette is read-only: config bytes and revision stay identical.
  const after = await (await request.get(`${baseUrl}/api/config`)).text()
  const revisionAfter = (await request.get(`${baseUrl}/api/config`)).headers()['etag']
  expect(after).toBe(before)
  expect(revisionAfter).toBe(revisionBefore)
})

test('deleted targets stay listed but are disabled', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await page.evaluate(() =>
    window.localStorage.setItem(
      'cc-gw.shell.recent-commands',
      JSON.stringify([
        {
          kind: 'model',
          key: 'model:deleted-lab:gone-model',
          label: 'gone-model',
          detail: 'deleted-lab:gone-model',
          path: '/models?provider=deleted-lab&model=gone-model',
          at: Date.now()
        }
      ])
    )
  )
  await page.reload()
  await openPalette(page)
  const row = page.locator('[data-command-key="model:deleted-lab:gone-model"]')
  await expect(row).toBeVisible()
  await expect(row).toHaveAttribute('data-unavailable', 'true')
  await expect(row).toContainText('不可用')
  await row.evaluate((element) => (element as HTMLElement).click())
  await expect(page.getByRole('dialog', { name: PALETTE_NAME })).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/?$/)
})

test('an open modal owns the keyboard, and closing the palette restores focus', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui/providers`)
  await expect(page.getByRole('heading', { name: '提供商', level: 1 })).toBeVisible()

  await page.getByRole('button', { name: '新增提供商' }).first().click()
  const createDialog = page.getByRole('dialog', { name: '新增提供商' })
  await expect(createDialog).toBeVisible()
  await page.keyboard.press('ControlOrMeta+k')
  await expect(page.getByRole('dialog', { name: PALETTE_NAME })).toBeHidden()
  await expect(createDialog).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(createDialog).toBeHidden()

  const trigger = page.getByTestId('command-palette-trigger')
  await trigger.click()
  await expect(page.getByRole('dialog', { name: PALETTE_NAME })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog', { name: PALETTE_NAME })).toBeHidden()
  await expect(trigger).toBeFocused()
})

test('IME composition Enter does not open the highlighted row', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)
  await input.fill('gpt-5.1')

  await input.evaluate((element) =>
    element.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }))
  )
  await page.keyboard.press('Enter')
  await expect(page.getByRole('dialog', { name: PALETTE_NAME })).toBeVisible()
  await expect(page).toHaveURL(/\/ui\/?$/)

  await input.evaluate((element) =>
    element.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }))
  )
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/ui\/models\?provider=/)
})

test('search reaches entries beyond the rendered page of the catalog', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)

  // These live past the 50-row rendering cap; ranking the whole catalog (not
  // the first 50) is what makes them findable at all.
  for (const id of ['needle-40', 'needle-60', 'needle-79']) {
    await input.fill(id)
    await expect(page.locator(`[data-command-key="model:openai-lab:${id}"]`)).toBeVisible()
  }

  await input.fill('needle')
  await expect(page.getByTestId('command-more-models')).toContainText('还有 30 项匹配')
})

test('an exactly typed entity id outranks models that merely mention it', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)
  const firstRow = page.locator('[data-testid^="command-item-"]:visible').first()

  // The provider id appears in all of its models' keywords; the provider row
  // must still come first.
  await input.fill('openai-lab')
  await expect(firstRow).toHaveAttribute('data-command-key', 'provider:openai-lab')

  // Same for a built-in endpoint: an exact match belongs above fuzzy matches.
  await input.fill('openai')
  await expect(firstRow).toHaveAttribute('data-command-key', /^provider:openai-lab$|^endpoint:openai$/)
})

test('full-width IME input matches the same ASCII entries', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui`)
  await openPalette(page)
  const input = page.getByPlaceholder(PALETTE_PLACEHOLDER)

  await input.fill('ｇｐｔ-5.1')
  await expect(page.locator('[data-command-key="model:openai-lab:gpt-5.1"]')).toBeVisible()
  await expect(page.locator('[data-command-key="model:deepseek-lab:gpt-5.1"]')).toBeVisible()

  // A full-width numeric query still resolves the request deep link.
  await input.fill('１２３４')
  await expect(page.locator('[data-command-key="request:1234"]')).toBeVisible()
})

test.describe('mobile palette', () => {
  test.use({ viewport: { width: 390, height: 844 } })

  test('the header icon opens a full-screen picker that still resolves a model', async ({
    page
  }) => {
    const baseUrl = harness.baseUrl()
    await page.goto(`${baseUrl}/ui`)
    await expect(page.getByTestId('command-palette-trigger')).toBeHidden()
    const mobileTrigger = page.getByTestId('command-palette-trigger-mobile')
    await expect(mobileTrigger).toBeVisible()
    await mobileTrigger.click()

    const dialog = page.getByRole('dialog', { name: PALETTE_NAME })
    await expect(dialog).toBeVisible()
    const box = await dialog.boundingBox()
    // Full-screen picker: ~390 × 844 minus the scrollbar gutter.
    const viewport = page.viewportSize()
    expect(box?.width).toBeGreaterThanOrEqual((viewport?.width ?? 390) * 0.95)
    expect(box?.height).toBeGreaterThanOrEqual((viewport?.height ?? 844) * 0.95)

    await page.getByPlaceholder(PALETTE_PLACEHOLDER).fill('stub-model')
    await page.locator('[data-command-key="model:stub:stub-model"]').click()
    await expect(page).toHaveURL(/\/ui\/models\?provider=stub&model=stub-model$/)
    await expect(dialog).toBeHidden()
  })
})
