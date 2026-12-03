import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

// Provider 级提示词缓存键开关：高级选项中的 switch 保存为
// promptCacheKeyEnabled，关闭后回到 null。注入行为本身由 Rust 单测与
// smoke 自检覆盖，这里只锁定 UI ↔ config 契约与默认关闭。
test('provider prompt cache key toggle persists and clears', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const providerId = `prompt-cache-${Date.now()}`

  await page.goto(`${baseUrl}/ui/providers`)
  await expect(page.getByRole('heading', { name: '提供商', level: 1 })).toBeVisible()

  await page.getByRole('button', { name: '新增提供商' }).first().click()
  const createDialog = page.getByRole('dialog', { name: '新增提供商' })
  await createDialog.getByRole('combobox', { name: '模板' }).click()
  await page.getByRole('option', { name: 'OpenAI 兼容', exact: true }).click()
  await createDialog.getByPlaceholder('如 openai').fill(providerId)
  await createDialog.getByPlaceholder('https://api.example.com/v1').fill('http://127.0.0.1:9/v1')
  await createDialog.getByRole('button', { name: '创建' }).click()
  await expect(page.getByText(`已添加提供商：${providerId}`)).toBeVisible()

  const panel = page.getByTestId('provider-detail-panel')
  const advanced = panel.locator('details').filter({ hasText: '高级选项' }).first()
  await expect(advanced).toHaveJSProperty('open', false)
  await advanced.locator('summary').click()

  const toggle = panel.getByRole('switch', { name: '注入稳定提示词缓存键（默认关闭）' })
  await expect(toggle).toBeVisible()
  await expect(toggle).toHaveAttribute('aria-checked', 'false')
  await toggle.click()

  await panel.getByRole('button', { name: '新增模型' }).click()
  await panel.getByPlaceholder('如 claude-sonnet-4-5-20250929').fill('stub-model')
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText(`已更新提供商：${providerId}`)).toBeVisible()

  await expect
    .poll(async () => {
      const response = await request.get(`${baseUrl}/api/config`)
      const config = await response.json()
      const provider = config.providers.find((item: any) => item.id === providerId)
      return provider ? provider.promptCacheKeyEnabled : 'pending'
    })
    .toBe(true)

  // 重新进入编辑，关闭开关；保存后 Rust 将未设置的 Option 序列化为 null。
  await page.getByTestId('provider-rail-row').filter({ hasText: providerId }).click()
  await expect(page.getByTestId('provider-detail-panel')).toBeVisible()
  await panel.getByTestId('provider-edit').click()
  await panel.getByRole('switch', { name: '注入稳定提示词缓存键（默认关闭）' }).click()
  await panel.getByTestId('provider-save').click()
  await expect(page.getByText(`已更新提供商：${providerId}`)).toBeVisible()

  await expect
    .poll(async () => {
      const response = await request.get(`${baseUrl}/api/config`)
      const config = await response.json()
      const provider = config.providers.find((item: any) => item.id === providerId)
      return provider ? provider.promptCacheKeyEnabled : 'pending'
    })
    .toBeNull()
})
