import { execFileSync } from 'node:child_process'
import path from 'node:path'
import { expect, type APIRequestContext } from '@playwright/test'
import type { GatewayHarness } from './harness'

/**
 * Deterministic "cockpit" fixture for populated visual baselines.
 *
 * Everything here is fictional and local: six providers backed by the harness
 * stub upstream, 21 short/long model ids, exact + wildcard + aggregate routes,
 * and a fixed traffic mix (success / cache / stream / long-context / 429 / 5xx
 * / unpriced). No paid upstream is contacted and no real credential is used.
 *
 * Token counts are chosen by stub prompt markers (`data-fixtures.ts` <-> the
 * marker handling in `harness.ts`), so the logs, dashboard and models columns
 * show the same values on every run. Volatile cells (timestamps, measured
 * latency, ids) stay masked by `data-visual-volatile`.
 */

type JsonRecord = Record<string, unknown>

const UPSTREAM_KEY = 'fixture-upstream-key'

function model(id: string, label: string): JsonRecord {
  return { id, label }
}

function lab(
  id: string,
  label: string,
  type: string,
  defaultModel: string,
  models: JsonRecord[],
  upstream: string,
  extra: JsonRecord = {}
): JsonRecord {
  return {
    id,
    label,
    type,
    baseUrl: upstream,
    apiKey: UPSTREAM_KEY,
    defaultModel,
    models,
    ...extra,
  }
}

interface CockpitTrafficOptions {
  /** Prefix for the prompt marker that selects the upstream usage fixture. */
  marker?: string
}

/**
 * Backdates a deterministic slice of traffic so daily trends cover several
 * local days plus deliberate gaps (`-2` and `-4` have no rows). The gateway
 * timestamps live traffic at `now`, and the stats API aggregates `request_logs`
 * per local day, so the rows go straight into the isolated fixture DB — no API
 * can create history, and no real upstream is touched.
 */
export async function seedHistoricalTraffic(harness: GatewayHarness): Promise<void> {
  const dbPath = path.join(harness.tempHome, '.cc-gw', 'data', 'gateway.db')
  const daysAgo = (days: number, hour = 12) => {
    const date = new Date()
    date.setDate(date.getDate() - days)
    date.setHours(hour, 0, 0, 0)
    return date.getTime()
  }
  const row = (
    days: number,
    hour: number,
    provider: string,
    model: string,
    input: number,
    output: number,
    cacheRead: number,
    cacheWrite: number,
    status = 200
  ) =>
    `(${daysAgo(days, hour)},'openai','${provider}','${model}',${status},${input},${output},${cacheRead},${cacheWrite},'codex-cli/1.2',0,140)`

  const rows = [
    // Yesterday: priced flagship + cache split.
    row(1, 9, 'openai-lab', 'gpt-6.2-astra', 4_000, 640, 1_200, 256),
    row(1, 15, 'anthropic-lab', 'claude-sonnet-4-5', 2_400, 320, 600, 128),
    // Three days ago: an unpriced legacy model keeps its cost unknown (—).
    row(3, 11, 'legacy-lab', 'internal-legacy-lora-v3-2024-12-01', 1_800, 200, 0, 0),
    row(3, 18, 'openai-lab', 'gpt-5.1', 900, 120, 0, 0),
    // Five days ago: a failure row so the day is not all green.
    row(5, 10, 'anthropic-lab', 'claude-opus-4-5', 3_200, 480, 800, 96),
    row(5, 16, 'openai-lab', 'gpt-6.2-sol', 1_100, 180, 0, 0, 500)
  ]

  execFileSync('sqlite3', [
    dbPath,
    `PRAGMA busy_timeout=5000;
     INSERT INTO request_logs
       (timestamp, endpoint, provider, model, status_code, input_tokens, output_tokens,
        cache_read_tokens, cache_creation_tokens, client_kind, stream, latency_ms)
     VALUES ${rows.join(',\n')};`
  ])
}

/**
 * Appends one minimal unpriced row per backdated day. Used by window tests
 * that need observed days separated by gaps (the stats API only returns days
 * with rows, so an unfilled day must stay absent rather than become 0).
 */
export function seedBackdatedUsageRows(harness: GatewayHarness, daysAgoList: number[]): void {
  const dbPath = path.join(harness.tempHome, '.cc-gw', 'data', 'gateway.db')
  const rows = daysAgoList.map((days) => {
    const date = new Date()
    date.setDate(date.getDate() - days)
    date.setHours(12, 0, 0, 0)
    return `(${date.getTime()},'openai','stub','stub-model',200,100,10,0,0,'codex-cli/1.2',0,120)`
  })
  execFileSync('sqlite3', [
    dbPath,
    `PRAGMA busy_timeout=5000;
     INSERT INTO request_logs
       (timestamp, endpoint, provider, model, status_code, input_tokens, output_tokens,
        cache_read_tokens, cache_creation_tokens, client_kind, stream, latency_ms)
     VALUES ${rows.join(',\n')};`
  ])
}

/**
 * Pins the measured timing columns to fixed values. Real measurements vary by a
 * few milliseconds per run; in the narrow log cards those numbers share a
 * `flex-wrap` row, so a wider value can flip the row onto an extra line and
 * change the full-page height. Fixed numbers keep the whole layout stable while
 * the fixture rows themselves stay real proxy traffic.
 */
export function stabilizeMeasuredMetrics(harness: GatewayHarness): void {
  const dbPath = path.join(harness.tempHome, '.cc-gw', 'data', 'gateway.db')
  execFileSync('sqlite3', [
    dbPath,
    `PRAGMA busy_timeout=5000;
     UPDATE request_logs
        SET latency_ms = 120,
            ttft_ms = CASE WHEN ttft_ms IS NULL THEN NULL ELSE 40 END,
            tpot_ms = CASE WHEN tpot_ms IS NULL THEN NULL ELSE 12 END;`
  ])
}

/**
 * Appends the fixture providers/models/routes to the boot config through the
 * same optimistic-concurrency API the console uses.
 */
export async function seedCockpitConfig(
  request: APIRequestContext,
  harness: GatewayHarness
): Promise<void> {
  const baseUrl = harness.baseUrl()
  const upstream = `http://127.0.0.1:${harness.stubPort}`

  const response = await request.get(`${baseUrl}/api/config`)
  expect(response.ok(), await response.text()).toBeTruthy()
  const revision = response.headers()['etag']
  const config = (await response.json()) as JsonRecord

  const providers: JsonRecord[] = [
    lab(
      'anthropic-lab',
      'Anthropic Lab',
      'anthropic',
      'claude-opus-4-5',
      [
        model('claude-opus-4-5', 'Opus 4.5'),
        model('claude-sonnet-4-5', 'Sonnet 4.5'),
        model('claude-haiku-4-5', 'Haiku 4.5'),
      ],
      upstream,
      { authMode: 'xApiKey' }
    ),
    lab(
      'openai-lab',
      'OpenAI Lab',
      'openai',
      'gpt-6.2-astra',
      [
        model('gpt-6.2-astra', 'Astra flagship'),
        model('gpt-6.2-sol', 'Sol balanced'),
        model('gpt-5.2', 'GPT-5.2'),
        model('gpt-5.1', 'GPT-5.1'),
        model('gpt-5-mini', 'GPT-5 mini'),
        model('gpt-4.1', 'GPT-4.1'),
        model('o3', 'o3 reasoning'),
        model('o4-mini', 'o4-mini'),
      ],
      upstream,
      { authMode: 'authToken' }
    ),
    lab(
      'gemini-lab',
      'Gemini Lab',
      'gemini',
      'gemini-3-pro',
      [
        model('gemini-3-pro', 'Gemini 3 Pro'),
        model('gemini-2.5-pro', 'Gemini 2.5 Pro'),
        model('gemini-2.5-flash', 'Gemini 2.5 Flash'),
      ],
      upstream,
      { authMode: 'apiKey' }
    ),
    lab(
      'deepseek-lab',
      'DeepSeek Lab',
      'openai',
      'deepseek-reasoner',
      [
        model('deepseek-chat', 'DeepSeek Chat'),
        model('deepseek-reasoner', 'DeepSeek Reasoner'),
        model('deepseek-v3.1', 'DeepSeek V3.1'),
      ],
      upstream
    ),
    lab(
      'legacy-lab',
      'Legacy Batch Lab',
      'openai',
      'internal-legacy-lora-v3-2024-12-01',
      [
        model('internal-legacy-lora-v3-2024-12-01', 'Legacy LoRA batch (unpriced)'),
        model('internal-legacy-rerank-bge-m3-2023-06', 'Legacy rerank BGE-M3'),
      ],
      upstream,
      { authMode: 'xAuthToken' }
    ),
    {
      id: 'aggregate-lab',
      label: 'Aggregate Lab',
      type: 'aggregate',
      models: [
        {
          id: 'cockpit-auto',
          label: 'Cockpit Auto',
          members: [
            { target: 'openai-lab:gpt-6.2-astra' },
            { target: 'anthropic-lab:claude-opus-4-5' },
          ],
          failover: { consecutiveFailures: 1, cooldownSeconds: 60 },
        },
        {
          id: 'cockpit-cheap',
          label: 'Cockpit Cheap',
          members: [
            { target: 'anthropic-lab:claude-haiku-4-5' },
            { target: 'gemini-lab:gemini-2.5-flash' },
          ],
          failover: { consecutiveFailures: 1, cooldownSeconds: 60 },
        },
      ],
    },
  ]

  const fixtureIds = new Set(providers.map((provider) => provider.id as string))
  config.providers = [
    ...(config.providers as JsonRecord[]).filter((provider) => !fixtureIds.has(provider.id as string)),
    ...providers,
  ]

  const endpointRouting = config.endpointRouting as Record<string, JsonRecord>
  const anthropic = endpointRouting.anthropic
  anthropic.modelRoutes = {
    ...(anthropic.modelRoutes as JsonRecord),
    'claude-opus-4-5': 'anthropic-lab:claude-opus-4-5',
    'claude-sonnet-4-5': 'anthropic-lab:claude-sonnet-4-5',
    'claude-haiku-4-5': 'anthropic-lab:claude-haiku-4-5',
    'cockpit-auto': 'aggregate-lab:cockpit-auto',
    'cockpit-cheap': 'aggregate-lab:cockpit-cheap',
    // Wildcard + unpriced target: proves the 7-day cost column can read `—`.
    'legacy-*': 'legacy-lab:internal-legacy-lora-v3-2024-12-01',
  }
  ;(anthropic.defaults as JsonRecord).completion = 'anthropic-lab:claude-sonnet-4-5'

  const openai = endpointRouting.openai
  openai.modelRoutes = {
    ...(openai.modelRoutes as JsonRecord),
    'gpt-6.2-astra': 'openai-lab:gpt-6.2-astra',
    'gpt-6.2-sol': 'openai-lab:gpt-6.2-sol',
    'gpt-5.2': 'openai-lab:gpt-5.2',
    'gpt-5.1': 'openai-lab:gpt-5.1',
    'gpt-5-mini': 'openai-lab:gpt-5-mini',
    'gpt-4.1': 'openai-lab:gpt-4.1',
    'o3': 'openai-lab:o3',
    'o4-mini': 'openai-lab:o4-mini',
    'deepseek-chat': 'deepseek-lab:deepseek-chat',
    'deepseek-reasoner': 'deepseek-lab:deepseek-reasoner',
    'deepseek-v3.1': 'deepseek-lab:deepseek-v3.1',
  }
  ;(openai.defaults as JsonRecord).completion = 'openai-lab:gpt-5.1'

  const gemini = endpointRouting.gemini as JsonRecord | undefined
  if (gemini) {
    gemini.modelRoutes = {
      ...(gemini.modelRoutes as JsonRecord),
      'gemini-3-pro': 'gemini-lab:gemini-3-pro',
      'gemini-2.5-pro': 'gemini-lab:gemini-2.5-pro',
      'gemini-2.5-flash': 'gemini-lab:gemini-2.5-flash',
    }
    ;(gemini.defaults as JsonRecord).completion = 'gemini-lab:gemini-2.5-flash'
  }

  const put = await request.put(`${baseUrl}/api/config`, {
    data: config,
    headers: revision ? { 'if-match': revision } : {},
  })
  expect(put.ok(), await put.text()).toBeTruthy()
}

/**
 * Fixed traffic mix through the real proxy path. Outcomes and usage are chosen
 * by prompt markers handled in the harness stub.
 */
export async function seedCockpitTraffic(
  request: APIRequestContext,
  harness: GatewayHarness,
  options: CockpitTrafficOptions = {}
): Promise<void> {
  const baseUrl = harness.baseUrl()
  const prefix = options.marker ?? ''

  const anthropic = (
    modelId: string,
    text: string,
    extra: { session?: string; stream?: boolean; client?: string } = {}
  ) =>
    request.post(`${baseUrl}/v1/messages`, {
      data: {
        model: modelId,
        max_tokens: extra.stream ? 512 : 256,
        stream: extra.stream ?? false,
        messages: [{ role: 'user', content: [{ type: 'text', text: `${prefix}${text}` }] }],
        ...(extra.session ? { metadata: { session_id: extra.session } } : {}),
      },
      headers: {
        'content-type': 'application/json',
        'x-app': extra.client ?? 'claude-code',
      },
    })

  const openai = (
    modelId: string,
    text: string,
    extra: { session?: string; stream?: boolean; client?: string } = {}
  ) =>
    request.post(`${baseUrl}/v1/chat/completions`, {
      data: {
        model: modelId,
        stream: extra.stream ?? false,
        messages: [{ role: 'user', content: `${prefix}${text}` }],
        ...(extra.session ? { metadata: { session_id: extra.session } } : {}),
      },
      headers: {
        'content-type': 'application/json',
        'user-agent': extra.client ?? 'codex-cli/1.2',
      },
    })

  // Anthropic protocol: success, cache split, streaming, long context,
  // rate limit, upstream outage, aggregate, wildcard route.
  await anthropic('claude-opus-4-5', '重构支付模块的缓存层', { session: 'fixture-session-alpha' })
  await anthropic('claude-sonnet-4-5', 'e2e-cache-usage 为结算页补充回归测试', {
    session: 'fixture-session-alpha',
  })
  await anthropic('claude-opus-4-5', 'e2e-cache-usage 拆分会话状态机并补齐失败重试', {
    session: 'fixture-session-beta',
    stream: true,
    client: 'codex',
  })
  await anthropic('claude-opus-4-5', 'e2e-long-usage 审阅 128K 上下文迁移方案', {
    session: 'fixture-session-beta',
    client: 'codex',
  })
  await anthropic('claude-haiku-4-5', 'e2e-rate-limit 批量摘要今日告警', {
    session: 'fixture-session-beta',
  })
  await anthropic('claude-haiku-4-5', 'e2e-upstream-500 生成发布变更说明', {
    session: 'fixture-session-gamma',
  })
  await anthropic('cockpit-auto', '聚合链路：生成发布检查清单', {
    session: 'fixture-session-gamma',
    client: 'opencode',
  })
  await anthropic('legacy-batch-7', '历史批处理重放与离线打分', {
    session: 'fixture-session-gamma',
    client: 'opencode',
  })
  await anthropic('claude-sonnet-4-5', '梳理依赖升级风险与回滚步骤', {
    session: 'fixture-session-alpha',
  })
  await anthropic('claude-opus-4-5', '总结当前会话的未决问题', {
    session: 'fixture-session-delta',
    client: 'opencode',
  })

  // OpenAI protocol: cache write tiers, reasoning tokens, streaming, 429/5xx,
  // and a CNY-priced model.
  await openai('gpt-6.2-astra', 'e2e-openai-cache 设计多轮工具调用缓存', {
    session: 'fixture-session-epsilon',
  })
  await openai('gpt-6.2-sol', 'e2e-openai-reasoning 分析缓存命中率', {
    session: 'fixture-session-epsilon',
  })
  await openai('gpt-5.1', '流式同步发布状态与失败原因', {
    session: 'fixture-session-zeta',
    stream: true,
  })
  await openai('gpt-5.1', 'e2e-openai-rate-limit 并发压测限流行为', {
    session: 'fixture-session-zeta',
  })
  await openai('gpt-5-mini', 'e2e-openai-upstream-500 演练上游故障切换', {
    session: 'fixture-session-zeta',
  })
  await openai('deepseek-reasoner', 'e2e-openai-reasoning 成本敏感任务规划', {
    session: 'fixture-session-eta',
    client: 'opencode/0.9',
  })
  await openai('deepseek-chat', '长对话摘要与工单归档', { session: 'fixture-session-eta' })
  await openai('gpt-6.2-astra', 'e2e-openai-cache 复核工具调用参数', {
    session: 'fixture-session-epsilon',
  })
  await openai('deepseek-v3.1', '兼容性回归：批量结构校验', {
    session: 'fixture-session-eta',
  })
}
