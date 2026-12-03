#!/usr/bin/env node
// Opt-in real-API smoke test for the GPT-6.2 × Claude Code path.
//
// Default: refuses to run. Set CC_GW_REAL_API_OPT_IN=1 and provide
// OPENAI_API_KEY (and optionally OPENAI_BASE_URL / CC_GW_REAL_MODEL) to send a
// tiny streaming tool turn plus one non-streaming replay turn through an
// isolated gateway. `--self-test` runs the same flow against a local fake
// Responses upstream, `--dry-run` only prints the plan, and `--cache-probe` /
// `--reasoning-probe` / `--claude-code` / `--claude-code-subagent` /
// `--claude-code-compact` / `--claude-code-retry` exercise the corresponding
// paths.
//
// Safety: never prints the upstream key or request payloads, writes only to a
// temp CC_GW_HOME, caps request count and estimated spend, and aborts on the
// first error.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import http from 'node:http'
import net from 'node:net'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import process from 'node:process'

const SYSTEM_PROMPT =
  'You are a gateway verification assistant. Follow tool instructions exactly and never invent tool output.'
const TOOL = {
  name: 'get_time',
  description: 'Return the current time for an IANA timezone.',
  input_schema: {
    type: 'object',
    properties: { timezone: { type: 'string', description: 'IANA timezone, e.g. UTC' } },
    required: ['timezone'],
  },
}

const CLAUDE_CODE_PROMPT =
  'Fix the bug in calc.py so that test_calc.py passes. Use the Read tool, then Edit, then run exactly `python3 test_calc.py` with the Bash tool. Reply DONE after the test prints PASS.'

// Hard enough that the upstream actually spends reasoning tokens; a trivial
// prompt can legitimately report 0 even with reasoning enabled.
const REASONING_PROMPT =
  'Solve carefully: find all ordered triples of positive integers (a,b,c) with a+b+c=30 and a^2+b^2+c^2=350. Explain the derivation and list the triples.'

const SUBAGENT_PROMPT =
  'You must use the Agent tool exactly once to launch a foreground subagent (subagent_type: "general-purpose", run_in_background: false). Ask that subagent to compute 17*23 and return only the numeric answer. After the subagent returns, reply with exactly that number and no other text.'

const RETRY_PROMPT =
  'Run `python3 flaky.py` with the Bash tool. If it exits with a transient failure, run it again. After it prints FLAKY-OK, reply with exactly FLAKY-OK and no other text.'

const COMPACT_AUTOCOMPACT_TOKENS = 100_000
// Auto-compact only runs at a user-turn boundary, so a single large turn never
// triggers it. The probe seeds a persisted session past the window, asks the
// resumed session to /compact explicitly, then asks a normal question: the
// last request must carry the compacted (small) context and keep the marker.
const COMPACT_SEED_PROMPT =
  'The code is ORANGE-42. Reply with exactly OK and do not use any tools. ' +
  `Background text: ${'这是用于触发自动压缩的填充文本。'.repeat(10_000)}`
const COMPACT_COMMAND = '/compact'
const COMPACT_PROMPT =
  'What code did I ask you to remember? Reply with it and nothing else.'

// Standard short-context USD per token, used only as a local spend guard.
// Published fixtures; long-context/service-tier prices are not modeled here.
const PRICES = {
  'gpt-6.2-sol': { input: 2e-6, output: 10e-6, read: 0.1e-6, write: 5e-6 },
  'gpt-6.2-astra': { input: 8e-6, output: 40e-6, read: 0.4e-6, write: 20e-6 },
  'gpt-6.1-terra': { input: 1e-6, output: 5e-6, read: 0.05e-6, write: 2.5e-6 },
  'gpt-6-luna': { input: 0.1e-6, output: 0.5e-6, read: 0.01e-6, write: 0.25e-6 },
}

const MAX_REQUESTS = 2
const DEFAULT_TIMEOUT_MS = 120_000

function fail(message) {
  const error = new Error(message)
  error.userFacing = true
  throw error
}

function numberFromEnv(name, fallback, { min = 0, max = Infinity } = {}) {
  const raw = process.env[name]
  if (raw === undefined || raw.trim() === '') {
    return fallback
  }
  const value = Number(raw)
  if (!Number.isFinite(value) || value < min || value > max) {
    fail(`${name} 必须是 ${min}–${max} 之间的数字，当前为 ${raw}`)
  }
  return value
}

function binaryPath() {
  const executable = process.platform === 'win32' ? 'cc-gw-server.exe' : 'cc-gw-server'
  for (const dir of ['release', 'debug']) {
    const candidate = path.join(process.cwd(), 'target', dir, executable)
    if (fs.existsSync(candidate)) {
      return candidate
    }
  }
  fail('未找到已构建的服务端二进制，请先运行 pnpm build（或 cargo build）')
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer()
    server.on('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const address = server.address()
      if (!address || typeof address === 'string') {
        server.close(() => reject(new Error('无法分配本地端口')))
        return
      }
      server.close((error) => (error ? reject(error) : resolve(address.port)))
    })
  })
}

function waitForHealth(port) {
  const deadline = Date.now() + 30_000
  return (async () => {
    while (Date.now() < deadline) {
      try {
        const response = await fetch(`http://127.0.0.1:${port}/health`)
        if (response.ok) {
          return
        }
      } catch {}
      await new Promise((resolve) => setTimeout(resolve, 150))
    }
    fail('网关未在 30 秒内就绪')
  })()
}

function gatewayConfig({ port, baseUrl, apiKey, model, promptCacheKeyEnabled }) {
  const defaults = {
    completion: model,
    reasoning: model,
    background: null,
    longContextThreshold: 60_000,
  }
  return {
    host: '127.0.0.1',
    port,
    providers: [
      {
        id: 'real-smoke',
        label: 'Real API smoke',
        type: 'openai-responses',
        baseUrl,
        apiKey,
        defaultModel: model,
        models: [{ id: model, label: model }],
        promptCacheKeyEnabled: promptCacheKeyEnabled ? true : undefined,
      },
    ],
    defaults,
    endpointRouting: {
      anthropic: { defaults, modelRoutes: {} },
      openai: { defaults, modelRoutes: {} },
    },
    modelRoutes: {},
    logRetentionDays: 1,
    storeRequestPayloads: false,
    storeResponsePayloads: false,
    requestLogging: true,
    responseLogging: false,
    logLevel: 'error',
    webAuth: { enabled: false, username: '', passwordHash: '', passwordSalt: '' },
  }
}

function startGateway({ home, port, baseUrl, apiKey, model, promptCacheKeyEnabled }) {
  const configDir = path.join(home, '.cc-gw')
  fs.mkdirSync(configDir, { recursive: true })
  fs.writeFileSync(
    path.join(configDir, 'config.json'),
    JSON.stringify(
      gatewayConfig({ port, baseUrl, apiKey, model, promptCacheKeyEnabled }),
      null,
      2
    ),
    'utf8'
  )

  const env = { ...process.env, HOME: home, PORT: String(port) }
  delete env.CC_GW_HOME
  const child = spawn(binaryPath(), [], {
    cwd: process.cwd(),
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  const tail = []
  const record = (chunk) => {
    for (const line of String(chunk).split('\n')) {
      if (!line.trim()) continue
      tail.push(line.slice(0, 500))
      if (tail.length > 40) tail.shift()
    }
  }
  child.stdout.on('data', record)
  child.stderr.on('data', record)
  child.on('error', (error) => tail.push(`spawn error: ${error.message}`))
  return { child, tail }
}

async function stopGateway(child) {
  if (!child || child.exitCode !== null) return
  child.kill('SIGINT')
  await Promise.race([
    new Promise((resolve) => child.once('exit', resolve)),
    new Promise((resolve) => setTimeout(resolve, 2_000)),
  ])
  if (child.exitCode === null) child.kill('SIGKILL')
}

function redact(text, secrets) {
  let result = String(text)
  for (const secret of secrets.filter(Boolean)) {
    result = result.split(secret).join('[redacted]')
  }
  return result
}

function anthropicHeaders() {
  return {
    'content-type': 'application/json',
    'x-api-key': 'sk-ccgw-real-smoke',
    'anthropic-version': '2023-06-01',
  }
}

function sseUsage(usage) {
  return usage && typeof usage === 'object' ? usage : {}
}

function mergeUsage(target, usage) {
  for (const [key, value] of Object.entries(sseUsage(usage))) {
    if (typeof value === 'number') {
      target[key] = value
    } else if (value && typeof value === 'object') {
      target[key] = { ...(target[key] ?? {}), ...value }
    }
  }
  return target
}

// Parse an Anthropic Messages SSE body into blocks/usage. The stream is small
// enough to buffer; the per-request timeout already bounds it.
function parseAnthropicSse(payload) {
  const blocks = []
  const usage = {}
  let stopReason = null
  const argumentBuffers = new Map()

  for (const line of payload.split('\n')) {
    if (!line.startsWith('data:')) continue
    const data = line.slice(5).trim()
    if (!data || data === '[DONE]') continue
    let event
    try {
      event = JSON.parse(data)
    } catch {
      continue
    }
    if (event.type === 'error') {
      fail(`网关返回 SSE error: ${event.error?.message ?? JSON.stringify(event.error ?? event)}`)
    }
    if (event.type === 'message_start') {
      mergeUsage(usage, event.message?.usage)
      for (const [index, block] of (event.message?.content ?? []).entries()) {
        blocks[index] = { ...block }
      }
      continue
    }
    if (event.type === 'content_block_start' && event.content_block) {
      blocks[event.index] = { ...event.content_block }
      if (event.content_block.type === 'tool_use') {
        argumentBuffers.set(event.index, '')
      }
      continue
    }
    if (event.type === 'content_block_delta' && event.delta) {
      const block = (blocks[event.index] ??= { type: 'text', text: '' })
      if (event.delta.type === 'text_delta') {
        block.text = `${block.text ?? ''}${event.delta.text ?? ''}`
      } else if (event.delta.type === 'thinking_delta') {
        block.thinking = `${block.thinking ?? ''}${event.delta.thinking ?? ''}`
      } else if (event.delta.type === 'signature_delta') {
        block.signature = event.delta.signature ?? ''
      } else if (event.delta.type === 'input_json_delta') {
        argumentBuffers.set(event.index, `${argumentBuffers.get(event.index) ?? ''}${event.delta.partial_json ?? ''}`)
      }
      continue
    }
    if (event.type === 'content_block_stop') {
      const block = blocks[event.index]
      if (block?.type === 'tool_use') {
        const raw = argumentBuffers.get(event.index) ?? ''
        if (raw.trim()) {
          try {
            block.input = JSON.parse(raw)
          } catch {
            fail(`tool_use 参数不是合法 JSON: ${redact(raw, [])}`)
          }
        }
      }
      continue
    }
    if (event.type === 'message_delta') {
      mergeUsage(usage, event.usage)
      stopReason = event.delta?.stop_reason ?? stopReason
    }
  }

  const content = blocks.filter(Boolean).map((block) => {
    if (block.type === 'thinking') {
      return { type: 'thinking', thinking: block.thinking ?? '', signature: block.signature ?? '' }
    }
    if (block.type === 'redacted_thinking') {
      return { type: 'redacted_thinking', data: block.data ?? '' }
    }
    if (block.type === 'tool_use') {
      return { type: 'tool_use', id: block.id, name: block.name, input: block.input ?? {} }
    }
    return { type: 'text', text: block.text ?? '' }
  })
  return { content, usage, stopReason }
}

async function messagesRequest({ port, body, timeoutMs, secrets }) {
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), timeoutMs)
  try {
    const response = await fetch(`http://127.0.0.1:${port}/v1/messages`, {
      method: 'POST',
      headers: anthropicHeaders(),
      body: JSON.stringify(body),
      signal: controller.signal,
    })
    const text = await response.text()
    if (!response.ok) {
      fail(`网关请求失败 HTTP ${response.status}: ${redact(text, secrets).slice(0, 1_200)}`)
    }
    if (body.stream) {
      return parseAnthropicSse(text)
    }
    const json = JSON.parse(text)
    return { content: json.content ?? [], usage: json.usage ?? {}, stopReason: json.stop_reason ?? null }
  } catch (error) {
    if (error.name === 'AbortError') {
      fail(`请求在 ${timeoutMs}ms 后超时`)
    }
    throw error
  } finally {
    clearTimeout(timer)
  }
}

function usageCost(model, usage) {
  const price = PRICES[model]
  if (!price) return null
  const input = Number(usage.input_tokens ?? 0)
  const output = Number(usage.output_tokens ?? 0)
  const read = Number(usage.cache_read_input_tokens ?? 0)
  const write = Number(usage.cache_creation_input_tokens ?? 0)
  // Anthropic-shaped usage excludes cache read/write from `input_tokens`, so
  // charge all three. Some upstreams already fold cache into input; counting
  // it again only makes this stop-loss guard more conservative.
  return input * price.input + read * price.read + write * price.write + output * price.output
}

function assertBudget(model, usage, spent, limit) {
  const cost = usageCost(model, usage)
  if (cost === null) return spent
  const next = spent + cost
  if (next > limit) {
    fail(`估算费用 $${next.toFixed(6)} 超过上限 $${limit.toFixed(4)}，已停止`)
  }
  return next
}

function summarizeUsage(usage) {
  const pick = (key) => (usage[key] === undefined || usage[key] === null ? null : usage[key])
  return {
    input: pick('input_tokens'),
    output: pick('output_tokens'),
    cacheRead: pick('cache_read_input_tokens'),
    cacheWrite: pick('cache_creation_input_tokens'),
  }
}

function plan({ model, baseUrl, requests, limit }) {
  return {
    model,
    upstream: baseUrl,
    requests,
    maxEstimatedCostUsd: limit,
    note: '费用上限按标准短上下文价格保守估算，只用于止损，不是账单。',
  }
}

async function runSelfTest({ timeoutMs }) {
  const upstreamPort = await getFreePort()
  const records = []
  const server = http.createServer((req, res) => {
    let raw = ''
    req.on('data', (chunk) => {
      raw += chunk
      if (raw.length > 1_000_000) req.destroy()
    })
    req.on('end', () => {
      if (req.method !== 'POST' || req.url !== '/v1/responses') {
        res.writeHead(404)
        res.end()
        return
      }
      let body = {}
      try {
        body = JSON.parse(raw)
      } catch {}
      records.push({ body, authorization: req.headers.authorization ?? null })
      const model = body.model ?? 'gpt-6.2-sol'
      const usage = {
        input_tokens: 1_200,
        output_tokens: 40,
        total_tokens: 1_240,
        input_tokens_details: {
          cached_tokens: 0,
          cache_write_tokens: 800,
          cache_write_tokens_details: { ttl_30m_tokens: 800, ttl_12h_tokens: 0 },
        },
        output_tokens_details: { reasoning_tokens: 24 },
      }
      if (body.stream === true) {
        const created = { id: 'resp_self', object: 'response', created_at: 1_700_000_000, model, status: 'in_progress' }
        const call = {
          id: 'fc_self',
          type: 'function_call',
          call_id: 'call_self',
          name: 'get_time',
          arguments: '{"timezone":"UTC"}',
        }
        res.writeHead(200, { 'content-type': 'text/event-stream' })
        res.write(`data: ${JSON.stringify({ type: 'response.created', response: created })}\n\n`)
        res.write(`data: ${JSON.stringify({ type: 'response.output_item.added', output_index: 0, item: { ...call, arguments: '' } })}\n\n`)
        res.write(`data: ${JSON.stringify({ type: 'response.function_call_arguments.delta', item_id: 'fc_self', output_index: 0, delta: '{"timezone":"UTC"}' })}\n\n`)
        res.write(`data: ${JSON.stringify({ type: 'response.function_call_arguments.done', item_id: 'fc_self', output_index: 0, arguments: call.arguments })}\n\n`)
        res.write(`data: ${JSON.stringify({ type: 'response.output_item.done', output_index: 0, item: call })}\n\n`)
        res.write(`data: ${JSON.stringify({ type: 'response.completed', response: { ...created, status: 'completed', output: [call], usage } })}\n\n`)
        res.end('data: [DONE]\n\n')
        return
      }
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify({
        id: 'resp_self_done',
        object: 'response',
        created_at: 1_700_000_001,
        model,
        status: 'completed',
        output: [{ id: 'msg_self', type: 'message', role: 'assistant', content: [{ type: 'output_text', text: 'DONE' }] }],
        usage,
      }))
    })
  })
  await new Promise((resolve) => server.listen(upstreamPort, '127.0.0.1', resolve))

  try {
    // First flow: default provider config. The gateway must not invent a
    // prompt_cache_key unless the provider opts in.
    const result = await runFlow({
      baseUrl: `http://127.0.0.1:${upstreamPort}`,
      apiKey: 'dummy-real-smoke',
      model: 'gpt-6.2-sol',
      timeoutMs,
      limit: 0.05,
    })
    // Second flow: opt-in enabled. Both requests must carry the same stable,
    // hashed key.
    await runFlow({
      baseUrl: `http://127.0.0.1:${upstreamPort}`,
      apiKey: 'dummy-real-smoke',
      model: 'gpt-6.2-sol',
      timeoutMs,
      limit: 0.05,
      promptCacheKeyEnabled: true,
    })
    if (records.length !== 4) {
      fail(`自检期望 4 次上游请求，实际 ${records.length} 次`)
    }
    for (const record of records) {
      if (record.authorization !== 'Bearer dummy-real-smoke') {
        fail(`上游鉴权头未正确转发: ${record.authorization}`)
      }
    }
    for (const record of records.slice(0, 2)) {
      if (record.body.prompt_cache_key !== undefined) {
        fail('默认配置不应注入 prompt_cache_key')
      }
    }
    const injected = records.slice(2).map((record) => record.body.prompt_cache_key)
    if (!injected.every((key) => typeof key === 'string' && /^ccgw-[0-9a-f]{32}$/.test(key))) {
      fail(`启用后 prompt_cache_key 格式不符: ${JSON.stringify(injected)}`)
    }
    if (injected[0] !== injected[1]) {
      fail('同一 scope 的 prompt_cache_key 必须稳定')
    }
    if (injected.some((key) => key.includes('dummy-real-smoke'))) {
      fail('prompt_cache_key 不得包含明文上游凭证')
    }
    const first = records[0].body
    // The local fake host is a third-party OpenAI-compatible endpoint, so the
    // GPT-6.2 cached-instructions opt-in must NOT fire here. The official-host
    // branch is covered by Rust unit tests and by a real run against
    // api.openai.com.
    if (typeof first.instructions !== 'string' || !first.instructions.includes('gateway verification assistant')) {
      fail('第三方基址自检失败：system 未按旧行为写入顶层 instructions')
    }
    if (first.input?.[0]?.role === 'developer') {
      fail('第三方基址自检失败：不应为第三方端点启用 developer message 策略')
    }
    const second = JSON.stringify(records[1].body)
    if (!second.includes('function_call_output')) {
      fail('自检失败：第二轮未回放工具输出')
    }
    return { ...result, upstreamRequests: records.length }
  } finally {
    server.close()
  }
}

async function runFlow({ baseUrl, apiKey, model, timeoutMs, limit, promptCacheKeyEnabled }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'cc-gw-real-smoke-'))
  const port = await getFreePort()
  const { child, tail } = startGateway({
    home,
    port,
    baseUrl,
    apiKey,
    model,
    promptCacheKeyEnabled,
  })
  let spent = 0
  const secrets = [apiKey]
  try {
    await waitForHealth(port)
    const system = [{ type: 'text', text: SYSTEM_PROMPT }]
    const userPrompt =
      'Call the get_time tool exactly once with timezone "UTC". Do not write any other text.'
    const first = await messagesRequest({
      port,
      timeoutMs,
      secrets,
      body: {
        model,
        max_tokens: 256,
        stream: true,
        system,
        messages: [{ role: 'user', content: [{ type: 'text', text: userPrompt }] }],
        tools: [TOOL],
        tool_choice: { type: 'tool', name: 'get_time' },
      },
    })
    spent = assertBudget(model, first.usage, spent, limit)
    const tool = first.content.find((block) => block.type === 'tool_use')
    if (!tool) {
      fail('模型未返回 tool_use；无法验证多轮工具链路')
    }
    if (tool.name !== 'get_time') {
      fail(`工具名不符预期: ${tool.name}`)
    }

    const second = await messagesRequest({
      port,
      timeoutMs,
      secrets,
      body: {
        model,
        max_tokens: 256,
        stream: false,
        system,
        messages: [
          { role: 'user', content: [{ type: 'text', text: userPrompt }] },
          { role: 'assistant', content: first.content },
          {
            role: 'user',
            content: [
              { type: 'tool_result', tool_use_id: tool.id, content: '2026-12-03T00:00:00Z' },
              { type: 'text', text: 'Now reply with exactly DONE.' },
            ],
          },
        ],
        tools: [TOOL],
      },
    })
    spent = assertBudget(model, second.usage, spent, limit)
    const finalText = second.content
      .filter((block) => block.type === 'text')
      .map((block) => block.text)
      .join('')
    if (!finalText.toUpperCase().includes('DONE')) {
      fail(`第二轮未返回 DONE: ${redact(finalText.slice(0, 200), secrets)}`)
    }

    return {
      first: { stopReason: first.stopReason, usage: summarizeUsage(first.usage), tool: tool.name },
      second: { stopReason: second.stopReason, usage: summarizeUsage(second.usage) },
      estimatedCostUsd: spent,
    }
  } catch (error) {
    if (tail.length) {
      console.error('--- gateway log tail ---')
      for (const line of tail.slice(-12)) {
        console.error(redact(line, secrets))
      }
    }
    throw error
  } finally {
    await stopGateway(child)
    fs.rmSync(home, { recursive: true, force: true })
  }
}

async function fetchGatewayUsage(port) {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/api/logs?limit=20`)
    if (!response.ok) return null
    const data = await response.json()
    return (data.items ?? []).map((item) => ({
      model: item.model,
      endpoint: item.endpoint,
      statusCode: item.status_code,
      stream: item.stream,
      input: item.input_tokens,
      output: item.output_tokens,
      cacheRead: item.cache_read_tokens,
      cacheWrite: item.cache_creation_tokens,
      cacheWrite30m: item.cache_write_30m_tokens,
      cacheWrite12h: item.cache_write_12h_tokens,
      reasoning: item.reasoning_tokens,
      latencyMs: item.latency_ms,
    }))
  } catch {
    return null
  }
}

// Runs one `claude -p` invocation and returns its parsed JSON result. The
// caller owns gateway lifetime; secrets are redacted on every failure path.
async function spawnClaude(args, { cwd, env, timeoutMs, secrets }) {
  const outcome = await new Promise((resolve, reject) => {
    const proc = spawn('claude', args, {
      cwd,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdout = ''
    let stderr = ''
    let timedOut = false
    const timer = setTimeout(() => {
      timedOut = true
      proc.kill('SIGKILL')
    }, timeoutMs)
    proc.stdout.on('data', (chunk) => {
      stdout += chunk
      if (stdout.length > 2_000_000) stdout = stdout.slice(-2_000_000)
    })
    proc.stderr.on('data', (chunk) => {
      stderr += chunk
      if (stderr.length > 2_000_000) stderr = stderr.slice(-2_000_000)
    })
    proc.on('error', (error) => {
      clearTimeout(timer)
      reject(error)
    })
    proc.on('exit', (code) => {
      clearTimeout(timer)
      resolve({ code: timedOut ? null : code, stdout, stderr, timedOut })
    })
  })

  if (outcome.timedOut) {
    fail(`Claude Code 在 ${timeoutMs}ms 后超时`)
  }
  if (outcome.code !== 0) {
    throw new Error(
      `Claude Code 退出码 ${outcome.code}: ${redact(outcome.stderr || outcome.stdout, secrets).slice(-1_200)}`
    )
  }
  let result
  try {
    result = JSON.parse(outcome.stdout.trim())
  } catch {
    fail(`Claude Code 输出不是 JSON: ${redact(outcome.stdout, secrets).slice(0, 800)}`)
  }
  if (result.is_error === true || result.subtype === 'error') {
    fail(`Claude Code 返回错误: ${redact(JSON.stringify(result).slice(0, 1_200), secrets)}`)
  }
  return result
}

async function runClaudeCode({ baseUrl, apiKey, model, timeoutMs, budgetUsd, scenario = 'fix' }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'cc-gw-claude-e2e-'))
  const project = path.join(home, 'project')
  fs.mkdirSync(project, { recursive: true })
  if (scenario === 'fix') {
    fs.writeFileSync(path.join(project, 'calc.py'), 'def add(a, b):\n    return a - b\n', 'utf8')
    fs.writeFileSync(
      path.join(project, 'test_calc.py'),
      'from calc import add\n\nassert add(2, 3) == 5\nprint("PASS")\n',
      'utf8'
    )
  } else if (scenario === 'compact') {
    // The compact scenario carries its bulk in the prompt, not a file: Read
    // tool output caps would keep the context below the 100K threshold.
  } else if (scenario === 'retry') {
    // First invocation exits non-zero (writing the flag first), the second
    // succeeds: forces the model to see a failed tool result and retry it.
    fs.writeFileSync(
      path.join(project, 'flaky.py'),
      [
        'import pathlib',
        'flag = pathlib.Path("flag.txt")',
        'if not flag.exists():',
        '    flag.write_text("seen")',
        '    raise SystemExit("ERROR: transient failure")',
        'print("FLAKY-OK")',
        '',
      ].join('\n'),
      'utf8'
    )
  }

  const port = await getFreePort()
  const { child, tail } = startGateway({ home, port, baseUrl, apiKey, model })
  const secrets = [apiKey]
  try {
    await waitForHealth(port)
    const isFix = scenario === 'fix'
    const isCompact = scenario === 'compact'
    const env = {
      ...process.env,
      HOME: home,
      CLAUDE_CONFIG_DIR: path.join(home, '.claude'),
      ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`,
      // The gateway accepts its wildcard key; never hand the real upstream
      // credential to the client process or its telemetry.
      ANTHROPIC_API_KEY: 'sk-ccgw-local-e2e',
      ANTHROPIC_AUTH_TOKEN: 'sk-ccgw-local-e2e',
      ANTHROPIC_MODEL: model,
    }
    delete env.CC_GW_HOME
    // A developer-machine global window would override --autocompact; keep
    // client-side compaction deterministic inside the isolated home.
    delete env.CLAUDE_CODE_AUTO_COMPACT_WINDOW

    const commonArgs = [
      // --bare limits the built-in tool pool to Bash/Edit/Read, which removes
      // Agent entirely; the subagent scenario needs the full built-in pool, so
      // it runs under --safe-mode (customizations off, built-ins intact).
      ...(scenario === 'subagent' ? ['--safe-mode'] : ['--bare']),
      '--model',
      model,
      '--output-format',
      'json',
      '--permission-mode',
      'acceptEdits',
      '--permission-prompts',
      'none',
      '--max-budget-usd',
      String(budgetUsd),
      '--strict-mcp-config',
      '--mcp-config',
      '{"mcpServers":{}}',
    ]

    let result
    let sessionSeed = null
    if (isCompact) {
      // Auto-compact only runs at a user-turn boundary, so one large turn
      // cannot trigger it mid tool loop. Seed a persisted session past the
      // 100K window, run /compact on it, then resume again: the last request
      // must carry the compacted (small) context and still answer the marker.
      const sessionId = randomUUID()
      const resumeArgs = (prompt) => [
        '-p',
        prompt,
        ...commonArgs,
        '--tools',
        '',
        '--max-turns',
        '4',
        '--autocompact',
        String(COMPACT_AUTOCOMPACT_TOKENS),
        '--resume',
        sessionId,
      ]
      sessionSeed = await spawnClaude(
        [
          '-p',
          COMPACT_SEED_PROMPT,
          ...commonArgs,
          '--tools',
          '',
          '--max-turns',
          '2',
          '--session-id',
          sessionId,
        ],
        { cwd: project, env, timeoutMs, secrets }
      )
      await spawnClaude(resumeArgs(COMPACT_COMMAND), { cwd: project, env, timeoutMs, secrets })
      result = await spawnClaude(resumeArgs(COMPACT_PROMPT), { cwd: project, env, timeoutMs, secrets })
    } else {
      const args = [
        '-p',
        isFix ? CLAUDE_CODE_PROMPT : scenario === 'retry' ? RETRY_PROMPT : SUBAGENT_PROMPT,
        ...commonArgs,
        '--allowedTools',
        isFix ? 'Read,Edit,Bash(python3 *)' : scenario === 'retry' ? 'Bash(python3 *)' : 'Agent',
        '--no-session-persistence',
        '--max-turns',
        '12',
      ]
      result = await spawnClaude(args, { cwd: project, env, timeoutMs, secrets })
    }

    const gatewayUsage = await fetchGatewayUsage(port)
    if (isFix) {
      const fixed = fs.readFileSync(path.join(project, 'calc.py'), 'utf8')
      if (!/return\s+a\s*\+\s*b/.test(fixed)) {
        fail(`calc.py 未被正确修复: ${redact(fixed.slice(0, 300), secrets)}`)
      }
      const verify = await new Promise((resolve) => {
        const check = spawn('python3', ['test_calc.py'], { cwd: project, stdio: ['ignore', 'pipe', 'pipe'] })
        let output = ''
        check.stdout.on('data', (chunk) => (output += chunk))
        check.stderr.on('data', (chunk) => (output += chunk))
        check.on('exit', (code) => resolve({ code, output }))
      })
      if (verify.code !== 0 || !verify.output.includes('PASS')) {
        fail(`本地测试未通过: ${redact(verify.output.slice(0, 500), secrets)}`)
      }
    } else if (isCompact) {
      const stdout = typeof result.result === 'string' ? result.result.trim() : ''
      if (!stdout.includes('ORANGE-42')) {
        fail(`压缩后未保留目标信息: ${redact(JSON.stringify(result).slice(0, 1_200), secrets)}`)
      }
      // Without compaction the resumed turn would simply replay the whole
      // >100K transcript. A real compaction produces a large summarization
      // request followed by a small continuation carrying the summary.
      const inputs = gatewayUsage?.map((item) => Number(item.input ?? 0)) ?? []
      if (!gatewayUsage || gatewayUsage.length < 2) {
        fail(`未观察到压缩往返，请求数 ${gatewayUsage?.length ?? 0}，inputs=${JSON.stringify(inputs)}`)
      }
      if (Math.max(...inputs) < COMPACT_AUTOCOMPACT_TOKENS) {
        fail(`上下文未超过 autocompact 阈值: inputs ${JSON.stringify(inputs)}`)
      }
      if (!inputs.some((input) => input < 10_000)) {
        fail(`压缩后未出现小上下文续写: ${JSON.stringify(inputs)}`)
      }
    } else if (scenario === 'retry') {
      const text = typeof result.result === 'string' ? result.result.trim() : ''
      if (!text.includes('FLAKY-OK')) {
        fail(`重试后未拿到成功输出: ${redact(JSON.stringify(result).slice(0, 1_200), secrets)}`)
      }
      // The script fails on its first run; only a second tool call succeeds.
      if (!fs.existsSync(path.join(project, 'flag.txt'))) {
        fail('flaky.py 未被实际执行（缺少 flag.txt）')
      }
      if (!gatewayUsage || gatewayUsage.length < 3) {
        fail(`失败重试请求数不足：${gatewayUsage?.length ?? 0}`)
      }
    } else {
      const text = typeof result.result === 'string' ? result.result.trim() : ''
      if (!text.includes('391')) {
        fail(`子代理结果未返回 391: ${redact(JSON.stringify(result).slice(0, 1_200), secrets)}`)
      }
      // A direct answer costs one request; a real subagent round trip costs at
      // least the parent + child turn(s).
      if (!gatewayUsage || gatewayUsage.length < 2) {
        fail(
          `子代理场景请求数不足，Agent 可能未触发。result=${redact(
            JSON.stringify(result).slice(0, 1_200),
            secrets
          )}`
        )
      }
    }

    const clientCostUsd =
      (Number(result.total_cost_usd) || 0) + (Number(sessionSeed?.total_cost_usd) || 0)
    return {
      result: typeof result.result === 'string' ? result.result.slice(0, 500) : null,
      turns: (result.num_turns ?? 0) + (sessionSeed?.num_turns ?? 0),
      usage: result.usage ?? null,
      clientCostUsd: clientCostUsd || null,
      seedResult: sessionSeed && typeof sessionSeed.result === 'string' ? sessionSeed.result.slice(0, 200) : null,
      localTest: isFix ? 'PASS' : isCompact ? 'COMPACT' : scenario === 'retry' ? 'RETRY' : 'SUBAGENT',
      gatewayUsage,
      gatewayLogTail: tail.slice(-5).map((line) => redact(line, secrets)),
    }
  } catch (error) {
    if (tail.length) {
      console.error('--- gateway log tail ---')
      for (const line of tail.slice(-12)) {
        console.error(redact(line, secrets))
      }
    }
    throw error
  } finally {
    await stopGateway(child)
    fs.rmSync(home, { recursive: true, force: true })
  }
}

async function runCacheProbe({
  baseUrl,
  apiKey,
  model,
  timeoutMs,
  budgetUsd,
  fillerRepeats,
  promptCacheKeyEnabled,
}) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'cc-gw-cache-probe-'))
  const port = await getFreePort()
  const { child, tail } = startGateway({
    home,
    port,
    baseUrl,
    apiKey,
    model,
    promptCacheKeyEnabled,
  })
  const secrets = [apiKey]
  let spent = 0
  try {
    await waitForHealth(port)
    // Long enough to clear the provider's prompt-cache minimum (~1K tokens).
    // Each repeat is ~10 tokens; 500 ≈ 5K, 3000 ≈ 30K, 12000 ≈ 120K, 24000 ≈ 240K.
    const filler = 'The quick brown fox jumps over the lazy dog. '.repeat(fillerRepeats)
    const system = [{ type: 'text', text: `Stable instructions for cache test. ${filler}` }]
    const body = {
      model,
      max_tokens: 16,
      stream: false,
      system,
      messages: [{ role: 'user', content: [{ type: 'text', text: 'Reply with OK.' }] }],
    }
    for (let index = 0; index < 2; index += 1) {
      const response = await messagesRequest({ port, body, timeoutMs, secrets })
      spent = assertBudget(model, response.usage, spent, budgetUsd)
    }
    const logs = await fetchGatewayUsage(port)
    if (!logs) {
      fail('无法读取网关日志，不能确认缓存写入/命中')
    }
    const writes = logs.filter((item) => Number(item.cacheWrite ?? 0) > 0)
    const reads = logs.filter((item) => Number(item.cacheRead ?? 0) > 0)
    if (writes.length === 0 && reads.length === 0) {
      fail(`网关日志未记录 cache write/read: ${JSON.stringify(logs)}`)
    }
    if (writes.length > 0 && reads.length === 0) {
      fail(`第二次相同前缀未命中缓存: ${JSON.stringify(logs)}`)
    }
    return {
      requests: logs,
      fillerRepeats,
      approxPrefixTokens: fillerRepeats * 10,
      promptCacheKeyEnabled: Boolean(promptCacheKeyEnabled),
      // A stable derived key can make a rerun hot: the first request already
      // hits the cache written by a previous run, so write is legitimately 0.
      cacheWriteObserved: writes.length > 0,
      cacheReadObserved: reads.length > 0,
      cacheReusedAcrossRuns: writes.length === 0 && reads.length > 0,
      ttlSplitObserved: writes.some(
        (item) => Number(item.cacheWrite30m ?? 0) > 0 || Number(item.cacheWrite12h ?? 0) > 0
      ),
      estimatedCostUsd: spent,
    }
  } catch (error) {
    if (tail.length) {
      console.error('--- gateway log tail ---')
      for (const line of tail.slice(-12)) {
        console.error(redact(line, secrets))
      }
    }
    throw error
  } finally {
    await stopGateway(child)
    fs.rmSync(home, { recursive: true, force: true })
  }
}

async function runReasoningProbe({ baseUrl, apiKey, model, timeoutMs, budgetUsd }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'cc-gw-reasoning-probe-'))
  const port = await getFreePort()
  const { child, tail } = startGateway({ home, port, baseUrl, apiKey, model })
  const secrets = [apiKey]
  let spent = 0
  try {
    await waitForHealth(port)
    // budget_tokens 12000 maps to the `high` reasoning effort; max_tokens must
    // stay above the thinking budget.
    const response = await messagesRequest({
      port,
      timeoutMs,
      secrets,
      body: {
        model,
        max_tokens: 16_000,
        stream: false,
        thinking: { type: 'enabled', budget_tokens: 12_000 },
        system: [{ type: 'text', text: SYSTEM_PROMPT }],
        messages: [{ role: 'user', content: [{ type: 'text', text: REASONING_PROMPT }] }],
      },
    })
    spent = assertBudget(model, response.usage, spent, budgetUsd)
    const text = response.content
      .filter((block) => block.type === 'text')
      .map((block) => block.text)
      .join('')
      .trim()
    if (!text) {
      fail('推理探针响应没有文本内容')
    }
    const logs = await fetchGatewayUsage(port)
    if (!logs) {
      fail('无法读取网关日志，不能确认 reasoning tokens')
    }
    const reasoningTokens = logs.reduce(
      (max, item) => Math.max(max, Number(item.reasoning ?? 0)),
      0
    )
    if (reasoningTokens <= 0) {
      fail(`网关日志未记录非零 reasoning tokens: ${JSON.stringify(logs)}`)
    }
    return {
      requests: logs,
      reasoningTokens,
      contentPreview: text.slice(0, 160),
      estimatedCostUsd: spent,
    }
  } catch (error) {
    if (tail.length) {
      console.error('--- gateway log tail ---')
      for (const line of tail.slice(-12)) {
        console.error(redact(line, secrets))
      }
    }
    throw error
  } finally {
    await stopGateway(child)
    fs.rmSync(home, { recursive: true, force: true })
  }
}

async function main() {
  const selfTest = process.argv.includes('--self-test')
  const dryRun = process.argv.includes('--dry-run')
  const claudeSubagent = process.argv.includes('--claude-code-subagent')
  const claudeCompact = process.argv.includes('--claude-code-compact')
  const claudeRetry = process.argv.includes('--claude-code-retry')
  const claudeCode =
    process.argv.includes('--claude-code') || claudeSubagent || claudeCompact || claudeRetry
  const claudeMode = claudeCompact
    ? 'claude-code-compact'
    : claudeSubagent
      ? 'claude-code-subagent'
      : claudeRetry
        ? 'claude-code-retry'
        : claudeCode
          ? 'claude-code'
          : null
  const cacheProbe = process.argv.includes('--cache-probe')
  const reasoningProbe = process.argv.includes('--reasoning-probe')
  const json = process.argv.includes('--json')
  const timeoutMs = numberFromEnv('CC_GW_REAL_TIMEOUT_MS', DEFAULT_TIMEOUT_MS, { min: 5_000, max: 600_000 })
  const claudeTimeoutMs = numberFromEnv('CC_GW_REAL_CC_TIMEOUT_MS', 600_000, { min: 30_000, max: 1_800_000 })
  const limit = numberFromEnv('CC_GW_REAL_MAX_COST_USD', 0.05, { min: 0, max: 1 })
  const claudeBudget = numberFromEnv('CC_GW_REAL_CC_BUDGET_USD', 0.25, { min: 0.01, max: 2 })
  const cacheBudget = numberFromEnv('CC_GW_REAL_CACHE_BUDGET_USD', 0.2, { min: 0.01, max: 2 })
  const reasoningBudget = numberFromEnv('CC_GW_REAL_REASONING_BUDGET_USD', 0.15, {
    min: 0.01,
    max: 2,
  })
  const fillerRepeats = numberFromEnv('CC_GW_REAL_CACHE_FILLER_REPEATS', 500, {
    min: 50,
    max: 30_000,
  })
  // Opt-in provider flag: exercise the gateway-derived prompt_cache_key. The
  // field must already be confirmed on the upstream (see acceptance docs).
  const promptCacheKeyEnabled = process.env.CC_GW_REAL_PROMPT_CACHE_KEY === '1'
  const model = process.env.CC_GW_REAL_MODEL?.trim() || 'gpt-6.2-sol'
  const baseUrl = process.env.OPENAI_BASE_URL?.trim() || 'https://api.openai.com/v1'
  const apiKey = process.env.OPENAI_API_KEY?.trim() || ''
  const requestCount = claudeMode
    ? claudeMode
    : cacheProbe
      ? 'cache-probe'
      : reasoningProbe
        ? 'reasoning-probe'
        : MAX_REQUESTS

  if (selfTest) {
    const result = await runSelfTest({ timeoutMs })
    const output = {
      status: 'pass',
      mode: 'self-test',
      note: '本地假上游，不产生真实费用。',
      ...result,
    }
    console.log(json ? JSON.stringify(output, null, 2) : `自检通过：${result.upstreamRequests} 次上游请求，工具调用与回放正常。`)
    return
  }

  if (!dryRun && process.env.CC_GW_REAL_API_OPT_IN !== '1') {
    fail('真实 API smoke 默认禁用。确认小额预算后设置 CC_GW_REAL_API_OPT_IN=1 再运行。')
  }
  if (!dryRun && !apiKey) {
    fail('缺少 OPENAI_API_KEY。凭证只从环境变量读取，不会写入仓库或日志。')
  }
  if (dryRun) {
    console.log(
      JSON.stringify(
        {
          ...plan({
            model,
            baseUrl,
            requests: requestCount,
            limit: claudeCode
              ? claudeBudget
              : cacheProbe
                ? cacheBudget
                : reasoningProbe
                  ? reasoningBudget
                  : limit,
          }),
          mode: claudeMode
            ? claudeMode
            : cacheProbe
              ? 'cache-probe'
              : reasoningProbe
                ? 'reasoning-probe'
                : 'l1-smoke',
          claudeBudgetUsd: claudeCode ? claudeBudget : undefined,
          cacheBudgetUsd: cacheProbe ? cacheBudget : undefined,
          reasoningBudgetUsd: reasoningProbe ? reasoningBudget : undefined,
          cacheFillerRepeats: cacheProbe ? fillerRepeats : undefined,
          promptCacheKeyEnabled: cacheProbe ? promptCacheKeyEnabled : undefined,
        },
        null,
        2
      )
    )
    return
  }

  const upstream = new URL(baseUrl).host
  if (cacheProbe) {
    const result = await runCacheProbe({
      baseUrl,
      apiKey,
      model,
      timeoutMs,
      budgetUsd: cacheBudget,
      fillerRepeats,
      promptCacheKeyEnabled,
    })
    const output = { status: 'pass', mode: 'cache-probe', model, upstream, ...result }
    console.log(
      json
        ? JSON.stringify(output, null, 2)
        : [
            `缓存探针通过：${model}（上游 ${upstream}）`,
            `缓存写入: ${result.cacheWriteObserved}，缓存命中: ${result.cacheReadObserved}，TTL 分项: ${result.ttlSplitObserved}`,
            `请求日志: ${JSON.stringify(result.requests)}`,
          ].join('\n')
    )
    return
  }
  if (reasoningProbe) {
    const result = await runReasoningProbe({
      baseUrl,
      apiKey,
      model,
      timeoutMs,
      budgetUsd: reasoningBudget,
    })
    const output = { status: 'pass', mode: 'reasoning-probe', model, upstream, ...result }
    console.log(
      json
        ? JSON.stringify(output, null, 2)
        : [
            `推理探针通过：${model}（上游 ${upstream}）`,
            `reasoning tokens: ${result.reasoningTokens}`,
            `请求日志: ${JSON.stringify(result.requests)}`,
          ].join('\n')
    )
    return
  }
  if (claudeCode) {
    const scenario = claudeCompact ? 'compact' : claudeSubagent ? 'subagent' : claudeRetry ? 'retry' : 'fix'
    const result = await runClaudeCode({
      baseUrl,
      apiKey,
      model,
      timeoutMs: claudeTimeoutMs,
      budgetUsd: claudeBudget,
      scenario,
    })
    const output = {
      status: 'pass',
      mode: `claude-code${scenario === 'fix' ? '' : `-${scenario}`}`,
      model,
      upstream,
      ...result,
    }
    console.log(
      json
        ? JSON.stringify(output, null, 2)
        : [
            `Claude Code × ${model} E2E 通过（上游 ${upstream}）`,
            `轮次: ${result.turns ?? '—'}，本地测试: ${result.localTest}`,
            `客户端报告费用: ${result.clientCostUsd ?? '—'} USD`,
            `结果: ${result.result ?? '—'}`,
          ].join('\n')
    )
    return
  }

  const result = await runFlow({ baseUrl, apiKey, model, timeoutMs, limit })
  const output = {
    status: 'pass',
    mode: 'real-api',
    model,
    upstream,
    ...result,
  }
  console.log(
    json
      ? JSON.stringify(output, null, 2)
      : [
          `真实 API smoke 通过：${model}`,
          `首轮 usage: ${JSON.stringify(result.first.usage)}`,
          `次轮 usage: ${JSON.stringify(result.second.usage)}`,
          `估算费用上限: $${result.estimatedCostUsd.toFixed(6)}（非账单）`,
        ].join('\n')
  )
}

main().catch((error) => {
  const message = error?.userFacing ? error.message : error?.stack || String(error)
  console.error(`smoke-real-api failed: ${message}`)
  process.exitCode = 1
})
