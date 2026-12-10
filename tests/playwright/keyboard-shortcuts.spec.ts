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
  // The search text itself is URL state now; only the path must stay on logs.
  await expect(page).toHaveURL(/\/ui\/logs(\?.*)?$/)
  await expect(dialog).toBeHidden()
})

test('every visible control exposes an accessible name', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // WCAG 4.1.2: icon-only actions must still be announced. Scanning the
  // primary workspaces catches shortcuts added without a label.
  const paths = [
    '/',
    '/logs',
    '/usage',
    '/events',
    '/models',
    '/providers',
    '/routing',
    '/api-keys',
    '/access',
    '/settings',
    '/help'
  ]

  for (const path of paths) {
    await page.goto(`${baseUrl}/ui${path}`)
    await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible()

    const controls = page.locator('main button:visible, main a:visible')
    const count = await controls.count()
    for (let index = 0; index < count; index += 1) {
      const control = controls.nth(index)
      const name = await control.evaluate((element) => {
        const ariaLabel = element.getAttribute('aria-label')?.trim()
        if (ariaLabel) return ariaLabel
        if (element.getAttribute('aria-labelledby')) return 'labelledby'
        const text = element.textContent?.trim()
        if (text) return text
        const imageAlt = element.querySelector('img[alt]')?.getAttribute('alt')?.trim()
        if (imageAlt) return imageAlt
        return element.getAttribute('title')?.trim() ?? ''
      })
      expect(
        name,
        `${path} control #${index} has no accessible name: ${await control.evaluate((element) => element.outerHTML.slice(0, 120))}`
      ).not.toBe('')
    }
  }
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
