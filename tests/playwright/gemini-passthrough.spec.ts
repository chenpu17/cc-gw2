import { expect, test, type APIRequestContext } from '@playwright/test'
import { setTimeout as delay } from 'node:timers/promises'
import {
  GEMINI_STUB_MODEL_ID,
  GEMINI_STUB_PROVIDER_KEY,
  createGatewayHarness,
} from './harness'

// Native Gemini passthrough (GitHub issue #19) through the real built gateway:
// the `/v1beta/...` ingress authenticates with the gateway key (`?key=` or
// `x-goog-api-key`), forwards the request unchanged to a `type: "gemini"`
// upstream (credential swapped for the provider key, `?key=` stripped), and
// relays the response/SSE untouched. Model metadata is served from the Gemini
// routing surface, and non-native/aggregate targets are rejected.
const harness = createGatewayHarness({ geminiFixtures: true })

const jsonHeaders = { 'content-type': 'application/json' }

test.beforeAll(async () => {
  await harness.start()
})

test.afterAll(async () => {
  await harness.stop()
})

async function createGatewayKey(request: APIRequestContext): Promise<string> {
  const response = await request.post(`${harness.baseUrl()}/api/keys`, {
    data: { name: `Gemini Passthrough ${Date.now()}` },
  })
  expect(response.status()).toBe(200)
  const body = await response.json()
  expect(typeof body.key).toBe('string')
  return body.key as string
}

/** Upstream POSTs only — model-list probes may add GET records. */
function stubPosts() {
  return harness.stubRequests().filter((entry) => entry.method === 'POST')
}

function parseSseData(raw: string): any[] {
  return raw
    .split(/\r?\n\r?\n/)
    .flatMap((block) => {
      const data = block
        .split(/\r?\n/)
        .filter((line) => line.startsWith('data:'))
        .map((line) => line.slice(5).trim())
      if (data.length === 0) return []
      const joined = data.join('\n')
      if (joined === '[DONE]') return []
      try {
        return [JSON.parse(joined)]
      } catch {
        return []
      }
    })
}

async function pollForGeminiStreamLog(request: APIRequestContext) {
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const response = await request.get(`${harness.baseUrl()}/api/logs?limit=20`)
    expect(response.status()).toBe(200)
    const body = await response.json()
    const item = (body.items ?? []).find(
      (entry: any) => entry.endpoint === 'gemini' && entry.stream === true
    )
    if (item) {
      return item
    }
    await delay(250)
  }
  throw new Error('Gemini stream request log not found in time')
}

test('generateContent via ?key= forwards the body unchanged and swaps credentials', async ({
  request,
}) => {
  const baseUrl = harness.baseUrl()
  const gatewayKey = await createGatewayKey(request)
  const before = stubPosts().length
  const payload = {
    contents: [{ role: 'user', parts: [{ text: 'hello from the gemini client' }] }],
    generationConfig: { temperature: 0.2 },
  }

  const response = await request.post(
    `${baseUrl}/v1beta/models/${GEMINI_STUB_MODEL_ID}:generateContent?key=${encodeURIComponent(gatewayKey)}&foo=bar`,
    // Antigravity-style clients may also send their own Google OAuth bearer;
    // the gateway key in `?key=` must still authorize the request.
    { data: payload, headers: { ...jsonHeaders, authorization: 'Bearer google-oauth-token' } }
  )

  expect(response.status()).toBe(200)
  const body = await response.json()
  expect(body.candidates[0].content.parts[0].text).toBe('gemini stub reply')
  expect(body.usageMetadata.totalTokenCount).toBe(15)

  const posts = stubPosts()
  expect(posts.length).toBe(before + 1)
  const hit = posts[before]
  expect(hit.path).toBe(`/v1beta/models/${GEMINI_STUB_MODEL_ID}:generateContent`)
  // The client's gateway key must not reach upstream; unrelated params survive.
  expect(hit.query).toBe('foo=bar')
  expect(hit.query).not.toContain('key=')
  expect(hit.googApiKey).toBe(GEMINI_STUB_PROVIDER_KEY)
  expect(hit.authorization).toBeNull()
  expect(hit.xApiKey).toBeNull()
  // Native passthrough: no injected `model`, identical payload.
  expect(hit.body).toEqual(payload)
})

test('generateContent via x-goog-api-key authenticates but forwards the provider key', async ({
  request,
}) => {
  const baseUrl = harness.baseUrl()
  const gatewayKey = await createGatewayKey(request)
  const before = stubPosts().length
  const payload = {
    contents: [{ role: 'user', parts: [{ text: 'header auth' }] }],
  }

  const response = await request.post(
    `${baseUrl}/v1beta/models/${GEMINI_STUB_MODEL_ID}:generateContent`,
    { data: payload, headers: { ...jsonHeaders, 'x-goog-api-key': gatewayKey } }
  )

  expect(response.status()).toBe(200)
  const body = await response.json()
  expect(body.candidates[0].content.parts[0].text).toBe('gemini stub reply')

  const hit = stubPosts()[before]
  expect(hit.path).toBe(`/v1beta/models/${GEMINI_STUB_MODEL_ID}:generateContent`)
  expect(hit.query).toBeNull()
  expect(hit.googApiKey).toBe(GEMINI_STUB_PROVIDER_KEY)
  expect(hit.authorization).toBeNull()
  expect(hit.xApiKey).toBeNull()
  expect(hit.body).toEqual(payload)
})

test('streamGenerateContent adds alt=sse, streams chunks, and logs Gemini usage', async ({
  request,
}) => {
  const baseUrl = harness.baseUrl()
  const gatewayKey = await createGatewayKey(request)
  const before = stubPosts().length
  const payload = {
    contents: [{ role: 'user', parts: [{ text: 'stream please' }] }],
  }

  const response = await request.post(
    `${baseUrl}/v1beta/models/${GEMINI_STUB_MODEL_ID}:streamGenerateContent?key=${encodeURIComponent(gatewayKey)}`,
    { data: payload, headers: { ...jsonHeaders, accept: 'text/event-stream' } }
  )

  expect(response.status()).toBe(200)
  expect(response.headers()['content-type']).toContain('text/event-stream')
  const raw = await response.text()
  const events = parseSseData(raw)
  // Two data chunks; the final one carries cumulative usageMetadata.
  expect(events.length).toBeGreaterThanOrEqual(2)
  expect(events.some((event) => JSON.stringify(event).includes('gemini '))).toBeTruthy()
  expect(raw).toContain('stub reply')
  expect(events[events.length - 1].usageMetadata).toMatchObject({
    promptTokenCount: 10,
    candidatesTokenCount: 5,
    thoughtsTokenCount: 3,
    cachedContentTokenCount: 4,
  })
  // Gemini SSE has no `[DONE]` sentinel, and the passthrough must not add one.
  expect(raw).not.toContain('[DONE]')

  const hit = stubPosts()[before]
  expect(hit.path).toBe(`/v1beta/models/${GEMINI_STUB_MODEL_ID}:streamGenerateContent`)
  // `alt=sse` is auto-added for the streaming action; the client key is stripped.
  expect(hit.query).toBe('alt=sse')
  expect(hit.googApiKey).toBe(GEMINI_STUB_PROVIDER_KEY)

  const log = await pollForGeminiStreamLog(request)
  expect(log.stream).toBe(true)
  expect(log.input_tokens).toBe(10)
  // Gemini bills candidates + thoughts as output (5 + 3).
  expect(log.output_tokens).toBe(8)
  expect(log.reasoning_tokens).toBe(3)
  expect(log.cache_read_tokens).toBe(4)
})

test('countTokens is forwarded as a native Gemini action', async ({ request }) => {
  const baseUrl = harness.baseUrl()
  const gatewayKey = await createGatewayKey(request)
  const before = stubPosts().length
  const payload = {
    contents: [{ role: 'user', parts: [{ text: 'count me' }] }],
  }

  const response = await request.post(
    `${baseUrl}/v1beta/models/${GEMINI_STUB_MODEL_ID}:countTokens`,
    { data: payload, headers: { ...jsonHeaders, 'x-goog-api-key': gatewayKey } }
  )

  expect(response.status()).toBe(200)
  expect(await response.json()).toEqual({ totalTokens: 7 })

  const hit = stubPosts()[before]
  expect(hit.path).toBe(`/v1beta/models/${GEMINI_STUB_MODEL_ID}:countTokens`)
  expect(hit.googApiKey).toBe(GEMINI_STUB_PROVIDER_KEY)
  expect(hit.body).toEqual(payload)
})

test('models list and get are served from the Gemini routing surface', async ({ request }) => {
  const baseUrl = harness.baseUrl()
  const gatewayKey = await createGatewayKey(request)

  const listResponse = await request.get(
    `${baseUrl}/v1beta/models?key=${encodeURIComponent(gatewayKey)}`
  )
  expect(listResponse.status()).toBe(200)
  const list = await listResponse.json()
  const entry = list.models.find(
    (model: any) => model.name === `models/${GEMINI_STUB_MODEL_ID}`
  )
  expect(entry).toBeTruthy()
  expect(entry.supportedGenerationMethods).toEqual([
    'generateContent',
    'streamGenerateContent',
    'countTokens',
  ])

  const singleResponse = await request.get(
    `${baseUrl}/v1beta/models/${GEMINI_STUB_MODEL_ID}`
  )
  expect(singleResponse.status()).toBe(200)
  expect((await singleResponse.json()).name).toBe(`models/${GEMINI_STUB_MODEL_ID}`)

  const missingResponse = await request.get(`${baseUrl}/v1beta/models/not-routed`)
  expect(missingResponse.status()).toBe(404)
  const missing = await missingResponse.json()
  expect(missing.error.status).toBe('NOT_FOUND')
})

test('Gemini ingress rejects an OpenAI target instead of converting', async ({ request }) => {
  const baseUrl = harness.baseUrl()
  const before = stubPosts().length

  const response = await request.post(
    `${baseUrl}/v1beta/models/to-openai:generateContent`,
    {
      data: { contents: [{ role: 'user', parts: [{ text: 'must not convert' }] }] },
      headers: jsonHeaders,
    }
  )

  // `gemini` endpoint routing maps `to-openai` to `stub:stub-model`; the
  // passthrough-only resolver refuses the non-native provider, and the route
  // proceeds to fail resolution (400) without touching the upstream.
  expect(response.status()).toBe(400)
  const body = await response.json()
  expect(body.error.message).toContain('未找到匹配模型')
  expect(stubPosts().length).toBe(before)
})

test('Gemini ingress rejects an aggregate provider target', async ({ request }) => {
  const baseUrl = harness.baseUrl()
  const before = stubPosts().length

  const response = await request.post(
    `${baseUrl}/v1beta/models/to-agg:generateContent`,
    {
      data: { contents: [{ role: 'user', parts: [{ text: 'must not aggregate' }] }] },
      headers: jsonHeaders,
    }
  )

  // The aggregate exposes a native Gemini surface so route resolution accepts
  // it; plan expansion then rejects aggregation for native passthrough.
  expect(response.status()).toBe(400)
  const body = await response.json()
  expect(body.error.message).toContain('聚合')
  expect(stubPosts().length).toBe(before)
})

test('the built-in Gemini endpoint supports routing presets', async ({ request }) => {
  // Preset writes replace the whole config, and the shared harness seeds
  // deliberately invalid Gemini targets for the rejection tests. Use a
  // saveable harness variant so validation accepts the write.
  const presetHarness = createGatewayHarness({
    geminiFixtures: true,
    geminiRejectionFixtures: false,
  })
  await presetHarness.start()
  try {
    const baseUrl = presetHarness.baseUrl()
    const name = `Gemini Preset ${Date.now()}`

    const created = await request.post(`${baseUrl}/api/routing-presets/gemini`, {
      data: { name },
    })
    expect(created.status()).toBe(200)
    const createdBody = await created.json()
    expect(
      createdBody.presets.some((preset: any) => preset.name === name)
    ).toBe(true)

    const applied = await request.post(`${baseUrl}/api/routing-presets/gemini/apply`, {
      data: { name },
    })
    expect(applied.status()).toBe(200)
    expect((await applied.json()).success).toBe(true)

    const deleted = await request.delete(
      `${baseUrl}/api/routing-presets/gemini/${encodeURIComponent(name)}`
    )
    expect(deleted.status()).toBe(200)
    const deletedBody = await deleted.json()
    expect(
      deletedBody.presets.some((preset: any) => preset.name === name)
    ).toBe(false)
  } finally {
    await presetHarness.stop()
  }
})

test('custom endpoints cannot reuse a built-in endpoint id', async ({ request }) => {
  const response = await request.post(`${harness.baseUrl()}/api/custom-endpoints`, {
    data: {
      id: 'gemini',
      label: 'Shadow Gemini',
      paths: [{ path: '/shadow-gemini', protocol: 'gemini' }],
    },
  })
  expect(response.status()).toBe(409)
})

test('a unified custom endpoint serves Gemini next to another family', async ({
  page,
  request,
}) => {
  const baseUrl = harness.baseUrl()

  // Data plane: the endpoint's `/v1beta` prefix is native Gemini passthrough.
  const gatewayKey = await createGatewayKey(request)
  const before = stubPosts().length
  const response = await request.post(
    `${baseUrl}/gemini-mix/v1beta/models/mix-model:generateContent`,
    {
      data: { contents: [{ role: 'user', parts: [{ text: 'mix' }] }] },
      headers: { ...jsonHeaders, 'x-goog-api-key': gatewayKey },
    }
  )
  expect(response.status()).toBe(200)
  const hit = stubPosts()[before]
  expect(hit.path).toBe(`/v1beta/models/${GEMINI_STUB_MODEL_ID}:generateContent`)

  // UI: the unified endpoint must expose the Gemini family both as a route
  // scope and as a simulator branch.
  await page.goto(`${baseUrl}/ui/routing`)
  await expect(page.getByRole('heading', { name: '路由', level: 1 })).toBeVisible()
  await page
    .getByTestId('routing-endpoint-row')
    .filter({ hasText: 'Gemini Mix' })
    .locator('button')
    .first()
    .click()
  const workspace = page.getByTestId('routing-workspace')
  await expect(workspace).toBeVisible()

  const rows = workspace.getByTestId('route-rule-row')
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(0).getByTestId('route-rule-scope')).toContainText('Anthropic')
  await expect(rows.nth(1).getByTestId('route-rule-scope')).toContainText('Gemini')

  const simulator = page.getByTestId('routing-hit-simulator')
  const protocolSelect = simulator.getByTestId('simulator-protocol')
  await expect(protocolSelect).toBeVisible()
  // Gemini is the endpoint's first path, so simulation starts on that branch.
  await expect(protocolSelect).toContainText('Gemini')
  await simulator.getByRole('textbox').fill('mix-model')
  await expect(simulator).toContainText('gemini-stub')
  await protocolSelect.click()
  await page.getByRole('option', { name: 'Anthropic' }).last().click()
  await expect(simulator).toContainText('stub-model')
})
