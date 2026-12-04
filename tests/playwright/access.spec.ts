import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

test('access workspace generates copyable endpoints and client snippets', async ({
  page,
  request
}) => {
  const baseUrl = harness.baseUrl()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: baseUrl })
  await page.goto(`${baseUrl}/ui/access`)

  await expect(page.getByRole('heading', { name: '接入', level: 1 })).toBeVisible()

  // Endpoint reference derives from the console origin, so remote deployments
  // get the address clients can actually reach.
  await expect(page.getByTestId('access-endpoint-anthropic')).toContainText(
    `${baseUrl}/anthropic`
  )
  await expect(page.getByTestId('access-endpoint-openai')).toContainText(`${baseUrl}/openai/v1`)
  await expect(page.getByTestId('access-endpoint-gemini')).toContainText(`${baseUrl}/gemini`)

  // The harness starts with only the wildcard key: snippets stay on the
  // placeholder and the page explains that any non-empty string is accepted.
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(
    '<YOUR_GATEWAY_KEY>'
  )
  await expect(page.getByTestId('access-key-hint')).toContainText('通配符密钥已启用')

  const createdResponse = await request.post(`${baseUrl}/api/keys`, {
    data: { name: 'Access E2E Key' }
  })
  expect(createdResponse.status()).toBe(200)
  const created = (await createdResponse.json()) as { id: number; key: string }
  expect(created.key).toMatch(/^sk-/)

  await page.reload()
  await expect(page.getByRole('heading', { name: '接入', level: 1 })).toBeVisible()

  // Pick the dedicated key and reveal it: the snippet becomes directly usable.
  await page.getByTestId('access-key-select').click()
  await page.getByRole('option', { name: 'Access E2E Key' }).click()
  await page.getByTestId('access-key-reveal').click()
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(created.key)
  await expect(page.getByTestId('access-snippet-claude-code-env')).not.toContainText(
    '<YOUR_GATEWAY_KEY>'
  )

  await page.getByTestId('access-copy-claude-code-env').click()
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain(`export ANTHROPIC_BASE_URL="${baseUrl}/anthropic"`)
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain(`export ANTHROPIC_API_KEY="${created.key}"`)

  // Each client tab renders its own snippet pair and shares the same key.
  await page.getByTestId('access-tab-codex').click()
  await expect(page.getByTestId('access-snippet-codex-config')).toContainText(
    `base_url = "${baseUrl}/openai/v1"`
  )
  await expect(page.getByTestId('access-snippet-codex-config')).toContainText(
    'wire_api = "responses"'
  )
  await expect(page.getByTestId('access-snippet-codex-env')).toContainText(created.key)

  await page.getByTestId('access-tab-curl').click()
  await expect(page.getByTestId('access-snippet-curl')).toContainText(
    'Authorization: Bearer $CC_GW_API_KEY'
  )
  await expect(page.getByTestId('access-snippet-curl')).toContainText(
    `${baseUrl}/openai/v1/chat/completions`
  )

  await page.getByTestId('access-endpoint-gemini').getByRole('button', { name: '复制' }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(
    `${baseUrl}/gemini`
  )

  const deleted = await request.delete(`${baseUrl}/api/keys/${created.id}`)
  expect(deleted.status(), await deleted.text()).toBe(200)
})
