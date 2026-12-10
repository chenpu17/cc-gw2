import { expect, test } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()

const ALPHA = 'e2e-session-alpha'
const BETA = 'e2e-session-beta'

test.beforeAll(async ({ request }) => {
  await harness.start()
  // The default harness provider speaks OpenAI, so the chat marker selects
  // fixed usage: 2048 prompt / 264 completion / 1536 cache-read / 256 write.
  await send(request, 'e2e-openai-cache 多轮会话第一轮', ALPHA)
  await send(request, 'e2e-openai-cache 多轮会话第二轮', ALPHA)
  await send(request, '单轮会话', BETA)
  // No session id: must not be grouped as a conversation.
  await send(request, '无会话单次调用')
  await pollSessions(request)
})

test.afterAll(async () => {
  await harness.stop()
})

function payload(text: string, session?: string) {
  return {
    model: 'stub-model',
    messages: [{ role: 'user', content: text }],
    ...(session ? { metadata: { session_id: session } } : {})
  }
}

async function send(
  request: import('@playwright/test').APIRequestContext,
  text: string,
  session?: string
) {
  const response = await request.post(`${harness.baseUrl()}/v1/chat/completions`, {
    data: payload(text, session),
    headers: { 'content-type': 'application/json', 'x-app': 'claude-code' }
  })
  expect(response.status()).toBe(200)
}

async function pollSessions(request: import('@playwright/test').APIRequestContext) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const response = await request.get(`${harness.baseUrl()}/api/sessions?limit=10`)
    expect(response.status()).toBe(200)
    const body = await response.json()
    if ((body.total ?? 0) >= 2) {
      return body
    }
    await delay(250)
  }
  throw new Error('session rollup did not appear in time')
}

test('sessions API aggregates tokens, cache and failures per session id', async ({ request }) => {
  const body = await pollSessions(request)
  expect(body.total).toBe(2)
  expect(typeof body.costCurrency).toBe('string')

  const alpha = body.items.find((item: { sessionId: string }) => item.sessionId === ALPHA)
  expect(alpha).toBeTruthy()
  expect(alpha.requests).toBe(2)
  expect(alpha.failures).toBe(0)
  expect(alpha.inputTokens).toBe(2048 * 2)
  expect(alpha.outputTokens).toBe(264 * 2)
  expect(alpha.cacheReadTokens).toBe(1536 * 2)
  expect(alpha.cacheCreationTokens).toBe(256 * 2)
  expect(alpha.models).toEqual(['stub-model'])
  // stub-model has no built-in price: cost stays null instead of 0.
  expect(alpha.cost).toBeNull()
  expect(alpha.unpricedRequests).toBe(2)

  const beta = body.items.find((item: { sessionId: string }) => item.sessionId === BETA)
  expect(beta.requests).toBe(1)
  expect(beta.inputTokens).toBe(12)

  const filtered = await request.get(`${harness.baseUrl()}/api/sessions?q=alpha`)
  expect(filtered.status()).toBe(200)
  const filteredBody = await filtered.json()
  expect(filteredBody.total).toBe(1)
  expect(filteredBody.items[0].sessionId).toBe(ALPHA)
})

test('sessions view lists conversations and links back to filtered requests', async ({ page, request }) => {
  const baseUrl = harness.baseUrl()
  await page.goto(`${baseUrl}/ui/logs?view=sessions`)

  await expect(page.getByTestId('sessions-panel')).toBeVisible()
  await expect(page.getByRole('heading', { name: '会话', level: 1 })).toBeVisible()
  await expect(page.getByTestId('sessions-summary')).toContainText('会话数')

  const alphaRow = page.locator(`[data-session-row$=":${ALPHA}"]`).first()
  await expect(alphaRow).toBeVisible()
  await expect(alphaRow).toContainText(ALPHA)
  await expect(alphaRow).toContainText('claude-code')
  await expect(alphaRow).toContainText('stub-model')
  // Two requests in the alpha conversation; the numeric cell is easier to
  // assert than the whole row (which also contains token/cost text).
  await expect(alphaRow.locator('td').nth(4)).toHaveText('2')

  await alphaRow.getByRole('link', { name: '查看请求' }).click()
  // The drill-down writes the session scope into the address, so the link is
  // shareable and a reload keeps the same conversation.
  await expect(page).toHaveURL(/\/ui\/logs\?session=e2e-session-alpha(&apiKeys=\d+)?$/)
  await expect(page.getByTestId('logs-filters-card')).toBeVisible()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(2)
  await expect(page.getByRole('heading', { name: '请求日志', level: 1 })).toBeVisible()
  await page.reload()
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(2)
  await expect(page.getByText('会话 ID: e2e-session-alpha')).toBeVisible()

  // Switching back to the sessions tab keeps the URL state shareable.
  await page.goto(`${baseUrl}/ui/logs?view=sessions`)
  await expect(page.getByTestId('sessions-panel')).toBeVisible()
  await page.getByRole('button', { name: '请求日志' }).click()
  await expect(page.getByTestId('logs-filters-card')).toBeVisible()
  await expect(page).not.toHaveURL(/view=sessions/)
})

test('sessions API filters by time window', async ({ request }) => {
  const future = Date.now() + 60 * 60 * 1000
  const response = await request.get(`${harness.baseUrl()}/api/sessions?from=${future}`)
  expect(response.status()).toBe(200)
  const body = await response.json()
  expect(body.total).toBe(0)
  expect(body.items).toEqual([])
})

test('same session id under two keys stays scoped and deep-links one conversation', async ({
  request,
  page
}) => {
  const baseUrl = harness.baseUrl()
  const sharedSession = 'e2e-shared-session'

  const keyA = await createKey('Session Key A')
  const keyB = await createKey('Session Key B')
  await sendWithKey('共享会话 A', sharedSession, keyA.key)
  await sendWithKey('共享会话 B', sharedSession, keyB.key)

  const body = await pollShared(request, sharedSession)
  expect(body.total).toBe(2)
  const a = body.items.find((item: { apiKeyId: number }) => item.apiKeyId === keyA.id)
  const b = body.items.find((item: { apiKeyId: number }) => item.apiKeyId === keyB.id)
  expect(a.sessionId).toBe(sharedSession)
  expect(a.apiKeyName).toBe('Session Key A')
  expect(b.apiKeyName).toBe('Session Key B')

  await page.goto(`${baseUrl}/ui/logs?view=sessions`)
  const rowA = page.locator(`[data-session-row="${keyA.id}:${sharedSession}"]`).first()
  const rowB = page.locator(`[data-session-row="${keyB.id}:${sharedSession}"]`).first()
  await expect(rowA).toContainText('Session Key A')
  await expect(rowB).toContainText('Session Key B')

  // The drill-down carries the key scope, so each conversation opens only its
  // own request instead of both keys' traffic.
  await rowA.getByRole('link', { name: '查看请求' }).click()
  await expect(page).toHaveURL(
    new RegExp(`/ui/logs\\?session=e2e-shared-session&apiKeys=${keyA.id}$`)
  )
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(1)

  // Switching back to sessions and drilling into B in the same mount must not
  // inherit A's key scope.
  await page.getByRole('button', { name: '会话', exact: true }).click()
  await expect(page.getByTestId('sessions-panel')).toBeVisible()
  await page.locator(`[data-session-row="${keyB.id}:${sharedSession}"]`).first()
    .getByRole('link', { name: '查看请求' })
    .click()
  await expect(page).toHaveURL(
    new RegExp(`/ui/logs\\?session=e2e-shared-session&apiKeys=${keyB.id}$`)
  )
  await expect(page.locator('tbody tr[data-log-id]')).toHaveCount(1)

  async function createKey(name: string) {
    const response = await request.post(`${baseUrl}/api/keys`, { data: { name } })
    expect(response.status()).toBe(200)
    return (await response.json()) as { id: number; key: string }
  }

  async function sendWithKey(text: string, session: string, key: string) {
    const response = await request.post(`${baseUrl}/v1/chat/completions`, {
      data: payload(text, session),
      headers: { 'content-type': 'application/json', 'x-api-key': key }
    })
    expect(response.status()).toBe(200)
  }

  async function pollShared(
    api: import('@playwright/test').APIRequestContext,
    session: string
  ) {
    for (let attempt = 0; attempt < 20; attempt += 1) {
      const response = await api.get(
        `${baseUrl}/api/sessions?limit=10&q=${encodeURIComponent(session)}`
      )
      expect(response.status()).toBe(200)
      const body = await response.json()
      if ((body.total ?? 0) >= 2) {
        return body
      }
      await delay(250)
    }
    throw new Error('key-scoped session rollup did not settle in time')
  }
})
