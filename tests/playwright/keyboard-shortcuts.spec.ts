import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

test('keyboard help, g-sequence navigation, and typing guards', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui/`)
  await expect(page.getByRole('heading', { name: '仪表盘', level: 1 })).toBeVisible()

  // `?` opens the shortcut sheet; Esc is handled by the dialog itself.
  await page.keyboard.press('?')
  const dialog = page.getByRole('dialog', { name: '键盘快捷键' })
  await expect(dialog).toBeVisible()
  await expect(dialog).toContainText('页面跳转')
  await expect(dialog).toContainText('接入')
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()

  // `g` followed by a letter jumps without touching the command palette.
  await page.keyboard.press('g')
  await page.keyboard.press('u')
  await expect(page).toHaveURL(/\/ui\/usage$/)
  await expect(page.getByRole('heading', { name: '用量', level: 1 })).toBeVisible()

  await page.keyboard.press('g')
  await page.keyboard.press('a')
  await expect(page).toHaveURL(/\/ui\/access$/)
  await expect(page.getByRole('heading', { name: '接入', level: 1 })).toBeVisible()

  // Text fields own their keys: "gu?" must be typed, not interpreted.
  await page.goto(`${baseUrl}/ui/logs`)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  const search = page.getByRole('textbox').first()
  await search.click()
  await search.fill('')
  await page.keyboard.type('gu?')
  await expect(search).toHaveValue('gu?')
  await expect(page).toHaveURL(/\/ui\/logs$/)
  await expect(dialog).toBeHidden()
})

test('scrolling tables are reachable from the keyboard', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // API keys always renders its table (the wildcard row exists by default);
  // the empty logs workspace would render an empty state instead.
  await page.goto(`${baseUrl}/ui/api-keys`)
  await expect(page.getByRole('heading', { name: 'API 密钥管理', level: 1 })).toBeVisible()

  // The shared Table wrapper is a tab stop even when no row is interactive:
  // a narrow viewport otherwise leaves the horizontal overflow unreachable.
  const scrollable = page.locator('div.overflow-auto[tabindex="0"]').first()
  await expect(scrollable).toBeVisible()
  await scrollable.focus()
  await expect(scrollable).toBeFocused()
})
