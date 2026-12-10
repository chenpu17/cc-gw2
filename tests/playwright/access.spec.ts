import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

const CUSTOM_ENDPOINT_ID = 'custom-anthropic'
const CUSTOM_ENDPOINT_LABEL = 'Custom Anthropic'

interface CreatedKey {
  id: number
  key: string
}

let openAiKey: CreatedKey
let customKey: CreatedKey
let geminiKey: CreatedKey

test.beforeAll(async ({ request }) => {
  await harness.start()
  const created = await request.post(`${harness.baseUrl()}/api/custom-endpoints`, {
    data: {
      id: CUSTOM_ENDPOINT_ID,
      label: CUSTOM_ENDPOINT_LABEL,
      paths: [{ path: '/custom-anthropic', protocol: 'anthropic' }],
      enabled: true
    }
  })
  expect(created.status(), await created.text()).toBe(200)

  openAiKey = await createKey(request, 'Access OpenAI Key', ['openai'])
  customKey = await createKey(request, 'Access Custom Key', [CUSTOM_ENDPOINT_ID])
  geminiKey = await createKey(request, 'Access Gemini Key', ['gemini'])
})

test.afterAll(async () => {
  await harness.stop()
})

async function createKey(
  request: import('@playwright/test').APIRequestContext,
  name: string,
  allowedEndpoints: string[]
) {
  const response = await request.post(`${harness.baseUrl()}/api/keys`, {
    data: { name, allowedEndpoints }
  })
  expect(response.status(), await response.text()).toBe(200)
  return (await response.json()) as { id: number; key: string }
}

async function setWildcardEnabled(
  request: import('@playwright/test').APIRequestContext,
  enabled: boolean
) {
  const keys = await (await request.get(`${harness.baseUrl()}/api/keys`)).json()
  const wildcard = keys.find((item: { isWildcard: boolean }) => item.isWildcard)
  if (!wildcard) return
  const response = await request.patch(`${harness.baseUrl()}/api/keys/${wildcard.id}`, {
    data: { enabled }
  })
  expect(response.status(), await response.text()).toBe(200)
}

test('access workspace scopes endpoints, models, and keys to runnable configs', async ({
  page
}) => {
  const baseUrl = harness.baseUrl()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: baseUrl })

  await page.goto(`${baseUrl}/ui/access`)
  await expect(page.getByRole('heading', { name: '接入', level: 1 })).toBeVisible()

  // The default Anthropic endpoint is authorized for none of the named keys,
  // so no foreign key leaks into its snippets.
  await expect(page.getByTestId('access-key-select')).toHaveCount(0)
  await expect(page.getByTestId('access-key-hidden')).toContainText('3')
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(
    '<YOUR_GATEWAY_KEY>'
  )
  await expect(page.getByTestId('access-key-hint')).toContainText('通配符密钥已启用')

  // OpenAI endpoint: only the OpenAI-authorized key is offered.
  await page.getByTestId('access-endpoint-select').click()
  await page.getByRole('option', { name: /OpenAI 兼容/ }).click()
  await expect(page.getByTestId('access-key-select')).toContainText('Access OpenAI Key')
  await expect(page.getByTestId('access-key-hidden')).toContainText('2')

  // Custom Anthropic endpoint: Anthropic clients only, real model, real key.
  await page.getByTestId('access-endpoint-select').click()
  await page.getByRole('option', { name: new RegExp(CUSTOM_ENDPOINT_LABEL) }).click()
  await expect(page.getByTestId('access-key-select')).toContainText('Access Custom Key')
  await expect(page.getByTestId('access-tab-claude-code')).toBeVisible()
  await expect(page.getByTestId('access-tab-gemini')).toHaveCount(0)
  await expect(page.getByTestId('access-model-select')).toContainText('stub-model')
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(
    `${baseUrl}/custom-anthropic`
  )
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText('stub-model')
  await expect(page.getByTestId('access-snippet-claude-code-env')).not.toContainText(
    '<MODEL_NAME>'
  )

  await page.getByTestId('access-key-reveal').click()
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(customKey.key)
  await expect(page.getByTestId('access-snippet-mode')).toContainText('已包含真实密钥')

  await page.getByTestId('access-copy-claude-code-env').click()
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain(`export ANTHROPIC_BASE_URL="${baseUrl}/custom-anthropic"`)
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain(`export ANTHROPIC_API_KEY="${customKey.key}"`)

  // Explicitly user-triggered low-token request through the same endpoint/key/model.
  await page.getByTestId('access-test-connection').click()
  await expect(page.getByTestId('access-test-result')).toContainText('连接成功', {
    timeout: 15_000
  })

  // Switching endpoints hides the revealed secret instead of carrying it over.
  await page.getByTestId('access-endpoint-select').click()
  await page.getByRole('option', { name: /OpenAI 兼容/ }).click()
  await expect(page.getByTestId('access-key-select')).toContainText('Access OpenAI Key')
  await expect(page.getByTestId('access-snippet-codex-config')).not.toContainText(
    customKey.key
  )
  await expect(page.getByTestId('access-snippet-mode')).toContainText('占位模板')

  await page.getByTestId('access-key-reveal').click()
  await expect(page.getByTestId('access-snippet-codex-env')).toContainText(openAiKey.key)
  await expect(page.getByTestId('access-snippet-codex-config')).toContainText(
    `base_url = "${baseUrl}/openai/v1"`
  )

  await page.getByTestId('access-tab-openai-sdk').click()
  await expect(page.getByTestId('access-snippet-openai-sdk-ts')).toContainText(
    `baseURL: '${baseUrl}/openai/v1'`
  )
  await expect(page.getByTestId('access-snippet-openai-sdk-ts')).toContainText(
    "model: 'stub-model'"
  )

  // Gemini-only endpoint: Gemini tab appears, OpenAI/Anthropic clients do not,
  // and no non-Gemini model is offered (conversion into Gemini is unsupported).
  await page.getByTestId('access-endpoint-select').click()
  await page.getByRole('option', { name: /Gemini 原生/ }).click()
  await expect(page.getByTestId('access-key-select')).toContainText('Access Gemini Key')
  await expect(page.getByTestId('access-tab-gemini')).toBeVisible()
  await expect(page.getByTestId('access-tab-openai-sdk')).toHaveCount(0)
  await expect(page.getByTestId('access-tab-claude-code')).toHaveCount(0)
  await expect(page.getByTestId('access-model-input')).toHaveAttribute(
    'placeholder',
    '<MODEL_NAME>'
  )
  await expect(page.getByTestId('access-model-placeholder')).toBeVisible()

  await page.getByTestId('access-key-reveal').click()
  await expect(page.getByTestId('access-snippet-gemini-env')).toContainText(geminiKey.key)
  await expect(page.getByTestId('access-snippet-gemini-env')).toContainText(
    `GOOGLE_GEMINI_BASE_URL="${baseUrl}/gemini"`
  )
  await expect(page.getByTestId('access-snippet-gemini-ts')).toContainText(
    'httpOptions: { baseUrl:'
  )
})

test('access workspace blocks unauthorized endpoints and honors a public base URL override', async ({
  page,
  request
}) => {
  const baseUrl = harness.baseUrl()
  await setWildcardEnabled(request, false)
  await page.goto(`${baseUrl}/ui/access`)

  // No key is authorized for the default Anthropic endpoint and the wildcard
  // is off: the page states why instead of pretending the config is runnable.
  await expect(page.getByTestId('access-key-select')).toHaveCount(0)
  await expect(page.getByTestId('access-key-blocker')).toContainText('密钥未授权当前端点')
  await expect(page.getByTestId('access-snippet-mode')).toContainText('占位模板')

  const publicBase = 'https://gw.example.com/cc-gw'
  await page.getByTestId('access-base-url').fill(publicBase)
  await expect(page.getByTestId('access-endpoint-anthropic')).toContainText(
    `${publicBase}/anthropic`
  )
  await expect(page.getByTestId('access-snippet-claude-code-env')).toContainText(
    `${publicBase}/anthropic`
  )

  // The OpenAI-authorized key appears once its endpoint is selected.
  await page.getByTestId('access-endpoint-select').click()
  await page.getByRole('option', { name: /OpenAI 兼容/ }).click()
  await expect(page.getByTestId('access-key-select')).toContainText('Access OpenAI Key')
  await expect(page.getByTestId('access-key-blocker')).toHaveCount(0)

  await setWildcardEnabled(request, true)
})
