import { expect, test } from '@playwright/test'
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
          text: 'Hello from settings Playwright test',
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

test('save-all reports per-section outcomes instead of one global result', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const configInfoResponse = await request.get(`${baseUrl}/api/config/info`)
  expect(configInfoResponse.status()).toBe(200)
  const originalRetention = Number((await configInfoResponse.json()).config.logRetentionDays ?? 30)
  const nextRetention = originalRetention >= 365 ? 180 : originalRetention + 1

  await page.goto(`${baseUrl}/ui/settings`)
  const basicsSection = page.locator('#section-basics')
  await basicsSection.locator('input[type="number"]').nth(1).fill(String(nextRetention))
  // An invalid FX rate rejects the shared config/billing save task.
  await page.locator('#section-billing input[type="number"]').first().fill('0')

  // Section nav shows which drafts are pending; untouched sections stay clean.
  await expect(page.getByTestId('settings-nav-dirty-section-basics').first()).toBeVisible()
  await expect(page.getByTestId('settings-nav-dirty-section-billing').first()).toBeVisible()
  await expect(page.getByTestId('settings-nav-dirty-section-protocol')).toHaveCount(0)

  await page.getByRole('button', { name: '保存设置' }).click()
  // The config task is rejected, and the failed sections are marked so a lone
  // security/auth toast (when present) cannot imply that everything saved.
  await expect(page.getByTestId('settings-nav-failed-section-basics').first()).toBeVisible()
  await expect(page.getByTestId('settings-nav-failed-section-billing').first()).toBeVisible()
  await expect(page.getByTestId('settings-nav-failed-section-protocol')).toHaveCount(0)
  await expect(page.getByTestId('settings-save-bar')).toContainText('有分段保存失败')

  const unchanged = await request.get(`${baseUrl}/api/config/info`)
  expect(Number((await unchanged.json()).config.logRetentionDays ?? 30)).toBe(originalRetention)

  // Editing the rejected draft turns the failure marker back into a plain
  // unsaved marker (or clears it once the draft matches the saved config); a
  // valid save clears it.
  await page.locator('#section-billing input[type="number"]').first().fill('7.2')
  await expect(page.getByTestId('settings-nav-failed-section-billing')).toHaveCount(0)
  await expect(page.getByTestId('settings-nav-dirty-section-basics').first()).toBeVisible()

  await page.getByRole('button', { name: '保存设置' }).click()
  await expect(page.getByText(/系统配置已更新|配置已保存/)).toBeVisible()
  await expect(page.getByTestId('settings-save-bar')).toHaveCount(0)

  const updated = await request.get(`${baseUrl}/api/config/info`)
  expect(Number((await updated.json()).config.logRetentionDays ?? 30)).toBe(nextRetention)
})

test('settings web ui preserves manual save flow and supports config, maintenance, and auth flows', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  const configInfoResponse = await request.get(`${baseUrl}/api/config/info`)
  expect(configInfoResponse.status()).toBe(200)
  const configInfo = await configInfoResponse.json()
  const originalRetention = Number(configInfo.config.logRetentionDays ?? 30)
  const nextRetention = originalRetention >= 365 ? 180 : originalRetention + 1

  await page.goto(`${baseUrl}/ui/settings`)
  await expect(page.getByRole('heading', { name: '设置', level: 1 })).toBeVisible()
  await expect(page.getByText('本地部署 vs 远程部署安全检查')).toBeVisible()

  const basicsSection = page.locator('#section-basics')
  const retentionInput = basicsSection.locator('input[type="number"]').nth(1)
  await retentionInput.fill(String(nextRetention))

  await expect(page.getByText('待保存 1 项').first()).toBeVisible()
  await page.getByRole('button', { name: '保存设置' }).first().click()
  await expect(page.getByText(/系统配置已更新|配置已保存/)).toBeVisible()

  const updatedConfigResponse = await request.get(`${baseUrl}/api/config/info`)
  expect(updatedConfigResponse.status()).toBe(200)
  const updatedConfigInfo = await updatedConfigResponse.json()
  expect(updatedConfigInfo.config.logRetentionDays).toBe(nextRetention)

  await page.locator('#section-config-file').getByRole('button', { name: '复制' }).click()
  await expect(page.getByText('配置文件路径已复制到剪贴板。')).toBeVisible()

  // v0.16 计费分区：展示货币与汇率输入就位
  const billingSection = page.locator('#section-billing')
  await expect(billingSection).toBeVisible()
  await expect(billingSection).toContainText('展示货币')
  await expect(billingSection).toContainText('1 USD = ___ CNY')

  await page.locator('#section-cleanup').getByRole('button', { name: '清理历史日志' }).click()
  const cleanupDialog = page.getByRole('dialog', { name: '清理历史日志' })
  await expect(cleanupDialog).toBeVisible()
  await cleanupDialog.getByRole('button', { name: '清理历史日志' }).click()
  await expect(page.getByText(/已删除 \d+ 条历史日志。|没有需要删除的日志。/)).toBeVisible()

  const valid = await request.post(`${baseUrl}/v1/messages`, {
    data: messagePayload,
    headers: {
      'content-type': 'application/json',
    },
  })
  expect(valid.status()).toBe(200)

  await page.locator('#section-cleanup').getByRole('button', { name: '彻底清空' }).click()
  const clearDialog = page.getByRole('dialog', { name: '彻底清空日志' })
  await expect(clearDialog).toBeVisible()
  await clearDialog.getByRole('button', { name: '彻底清空' }).click()
  await expect(page.getByText(/日志已清空/)).toBeVisible()

  const clearedLogsResponse = await request.get(`${baseUrl}/api/logs?limit=10`)
  expect(clearedLogsResponse.status()).toBe(200)
  const clearedLogs = await clearedLogsResponse.json()
  expect(clearedLogs.items).toHaveLength(0)

  // Compact (VACUUM) now lives in the cleanup section; non-destructive, no dialog.
  await page.locator('#section-cleanup').getByRole('button', { name: '释放数据库空间' }).click()
  await expect(page.getByText('数据库整理完成')).toBeVisible()

  const securitySection = page.locator('#section-security')
  await securitySection.getByRole('switch').first().click()
  await securitySection.getByPlaceholder('设置用于登录的用户名').fill('settings-admin')
  await securitySection.getByPlaceholder('至少 6 位字符').fill('secret123')
  await securitySection.getByPlaceholder('再次输入登录密码').fill('secret123')
  // 安全设置不再单独保存，统一走底部 sticky 保存条
  await expect(page.getByText('待保存 1 项').first()).toBeVisible()
  await page.getByRole('button', { name: '保存设置' }).click()
  await expect(page.getByText('安全设置已更新。')).toBeVisible()

  await page.context().clearCookies()
  await page.goto(`${baseUrl}/ui/login`)
  await page.getByLabel('用户名').fill('settings-admin')
  await page.getByLabel('密码').fill('secret123')
  await page.getByRole('button', { name: '登录' }).click()
  await expect(page).toHaveURL(/\/ui\/settings$/)
  await expect(page.getByRole('heading', { name: '设置', level: 1 })).toBeVisible()
})
