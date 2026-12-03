# API Compatibility Matrix

本文档描述当前 Rust 后端对旧网关外部接口的兼容范围。目标不是逐行复刻旧实现，而是保证原 Web UI、CLI 和主要客户端请求可继续工作。

## 1. 公共与静态资源接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/` | `GET` | 已兼容 | 优先返回产品官网 `landing.html`；若缺失则回退重定向到 `/ui/` |
| `/ui` | `GET` | 已兼容 | 重定向到 `/ui/` |
| `/ui/` | `GET` | 已兼容 | 返回 Web UI 入口 |
| `/ui/{*path}` | `GET` | 已兼容 | Web UI 路由回退 |
| `/assets/{*path}` | `GET` | 已兼容 | 返回前端静态资源 |
| `/favicon.ico` | `GET` | 已兼容 | 若资源不存在返回 `204`，避免前端控制台噪音 |
| `/health` | `GET` | 已兼容 | 健康检查 |

## 2. Web Auth 与会话接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/auth/session` | `GET` | 已兼容 | 读取当前登录态 |
| `/auth/login` | `POST` | 已兼容 | Web 管理台登录 |
| `/auth/logout` | `POST` | 已兼容 | Web 管理台退出登录 |
| `/api/auth/web` | `GET` | 已兼容 | 读取 Web Auth 配置 |
| `/api/auth/web` | `POST` | 已兼容 | 更新 Web Auth 配置 |

说明：

- `/api/*` 默认需要会话鉴权
- 公共路径、`OPTIONS` 和自定义 endpoint 代理请求不走这套鉴权
- `/auth/login` 按客户端 IP 限流：15 分钟内连续失败 5 次后返回 `429`，响应头带 `Retry-After`（秒），响应体为 `{ "error": "Too many login attempts", "retryAfter": <秒> }`；空/缺失凭据同样计入失败；成功登录清零。
- 会话 Cookie 保持 `HttpOnly` + `SameSite=Strict`；当网关终止 HTTPS（仅 HTTPS 监听或 `Host` 端口等于 `https.port`）或收到 `X-Forwarded-Proto: https` 时附加 `Secure`，本地纯 HTTP 不附加。
- 登出使用同一 `Secure` 判定清理 Cookie，避免 HTTPS 会话残留。

## 3. 管理台控制面接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/api/status` | `GET` | 已兼容 | 返回端口、主机、runtime、PID、活跃请求数等；含 `activeByClientKind`（按 agent 客户端类型分组的在途请求数，map 形式，无在途时为 `{}`；与其他活跃指标一样遵循 `?endpoint=` 筛选） |
| `/api/config` | `GET` | 已兼容 | 读取主配置。Provider 对象新增 additive 可选字段（v0.15，旧配置缺失即等价旧行为）：`endpoints: ProviderEndpointConfig[]`（多协议端点，`id/label?/protocol/baseUrl`）、`keys: ProviderKeyConfig[]`（命名密钥，`id/label?/value/active?`）、`balanceAdapter?: string`；未设置时序列化为空数组 / `null`。响应新增 additive 顶层 `revision`（进程内单调版本号）并附带 `ETag: "<revision>"`。**上游凭证只读脱敏**：`apiKey`、命名密钥 `value`、敏感 `extraHeaders` 的值统一替换为 `__CC_GW_REDACTED__`；同时 additive 返回 `apiKeyConfigured: boolean` 与每个命名密钥的 `configured: boolean`，供 UI 显示「已配置」而不暴露明文。响应带 `Cache-Control: no-store` / `Pragma: no-cache` |
| `/api/config` | `PUT` | 已兼容 | 更新主配置；上述新字段随 Provider 整体校验（端点 id 非空且 provider 内唯一、protocol 枚举合法、base_url 非空 http(s)、key id 唯一），不要求恰好一个 active key。可选乐观并发控制：`If-Match: "<revision>"`（也接受 `W/"<revision>"`、`*`）或 body `expectedRevision`；版本过期返回 `409` + `{ error, revision }` 且不落盘，未携带版本的旧客户端保持无条件覆盖。成功返回 `{ success, revision }` 并附带新 `ETag`。**凭证写时合并**：`apiKey` / 命名密钥 `value` 省略、空串或 `__CC_GW_REDACTED__` 视为「保留已存值」；非空新值覆盖；`clearApiKey: true` 显式删除基础 `apiKey`；删除命名密钥行即删除该密钥。被删除的 Provider/密钥不会被旧值复活，哨兵永不落盘。预置应用、自定义端点、Web Auth 等所有全量配置写入路径共用同一合并逻辑 |
| `/api/config/info` | `GET` | 已兼容 | 返回配置、配置文件路径与 `revision`（`config` 内同样带 `revision`）；配置同样脱敏，响应带 `Cache-Control: no-store` / `Pragma: no-cache` |
| `/api/providers` | `GET` | 已兼容 | 列出 Provider |
| `/api/providers/{id}/test` | `POST` | 已兼容 | 测试 Provider 连通性 |
| `/api/providers/{id}/models/probe` | `POST` | 已兼容 | 探测上游模型列表；多协议端点的 Provider 依次探测主端点与各端点后合并去重，单面失败容忍 |
| `/api/providers/{id}/balance/refresh` | `POST` | 新增 | 手动刷新余额：按 Provider 的 `balanceAdapter`（deepseek/moonshot/siliconflow/openrouter）调用上游仪表盘端点，生效命名密钥认证；成功返回 `BalanceSnapshot`（camelCase：`adapter/providerId/fetchedAt/display?/raw`）并暂存运行时态，失败 502 + `provider_balance_refresh_failed` warn 事件 |
| `/api/providers/balances` | `GET` | 新增 | 全部 Provider 的最新余额快照 `{ balances: BalanceSnapshot[] }`（按 providerId 排序；未刷新过的 Provider 不出现） |
| `/api/provider-presets` | `GET` | 新增 | 内置 Provider 预设模板目录 `{ presets: ProviderPreset[] }`（camelCase：`id/label/description/type/baseUrl/balanceAdapter?/noModelProbe?/defaultModels`；应用在前端填充创建对话框，无服务端 apply）；内置 `openai` 模板使用 `openai-responses` 主协议与 `https://api.openai.com/v1`，并附带同 Base URL 的 `openai` Chat 端点（共享密钥）；走普通 API Key + Bearer 认证，不依赖 Codex OAuth |
| `/api/custom-endpoints` | `GET` | 已兼容 | 获取自定义端点列表 |
| `/api/custom-endpoints` | `POST` | 已兼容 | 创建自定义端点 |
| `/api/custom-endpoints/{id}` | `PUT` | 已兼容 | 更新自定义端点 |
| `/api/custom-endpoints/{id}` | `DELETE` | 已兼容 | 删除自定义端点 |
| `/api/routing-presets/{endpoint}` | `POST` | 已兼容 | 保存路由预设 |
| `/api/routing-presets/{endpoint}/apply` | `POST` | 已兼容 | 应用路由预设 |
| `/api/routing-presets/{endpoint}/{name}` | `DELETE` | 已兼容 | 删除路由预设 |
| `/api/events` | `GET` | 已兼容 | 查询事件列表 |
| `/api/events/stream` | `GET` | 已兼容 | SSE 实时推送新事件，支持 `?level=error,warn&type=xxx` 服务端过滤，15s 心跳 |
| `/api/dashboard/summary` | `GET` | 已兼容 | Dashboard 首屏聚合接口，可选 `?endpoint=` 过滤 |
| `/api/logs` | `GET` | 已兼容 | 查询请求日志；支持 `?clientKind=` 过滤（additive） |
| `/api/logs/{id}` | `GET` | 已兼容 | 查询单条日志详情 |
| `/api/logs/export` | `POST` | 已兼容 | 导出日志为 ZIP（`logs.json` + `manifest.json`）；支持 `includePayloads`、行数/字节预算与 `logExportTimeoutSeconds` 超时（504） |
| `/api/logs/cleanup` | `POST` | 已兼容 | 清理旧日志 |
| `/api/logs/clear` | `POST` | 已兼容 | 清空日志与部分统计 |
| `/api/db/info` | `GET` | 已兼容 | 返回数据库体积、记录数、RSS 内存等 |
| `/api/db/compact` | `POST` | 已兼容 | 执行数据库压缩 |
| `/api/stats/overview` | `GET` | 已兼容 | 总体统计（additive：三段各新增 `cost` / `unpricedRequests`，顶层新增 `costCurrency`；查询期按计费配置实时计价，无价模型计为未计价而非 0，见 `docs/billing.md`） |
| `/api/stats/daily` | `GET` | 已兼容 | 每日统计（additive：每行新增 `cost` / `unpricedRequests`） |
| `/api/stats/model` | `GET` | 已兼容 | 模型维度统计（additive：每行新增 `cost` / `unpricedRequests`） |
| `/api/stats/api-keys/overview` | `GET` | 已兼容 | API Key 总览统计 |
| `/api/stats/api-keys/usage` | `GET` | 已兼容 | API Key 使用排名（additive：项内新增 `cacheReadTokens` / `cacheCreationTokens` / `avgLatencyMs`；v0.16 再增 `cost` / `unpricedRequests`） |
| `/api/stats/providers` | `GET` | 新增 | 按 provider 聚合用量（`?days=1-90&limit=1-50&endpoint=`） |
| `/api/stats/endpoints` | `GET` | 新增 | 按端点聚合用量（参数同上） |
| `/api/stats/clients` | `GET` | 新增 | 按 agent 客户端类型聚合用量（参数同上；历史无 `client_kind` 的行归入 `unknown`） |
| `/api/billing/prices` | `GET` | 新增 | 计费价格表合并视图 `{ displayCurrency, entries: [{ key, source: "builtin"\|"override", scopedProvider?, currency, input, output, cacheRead, cacheCreation, cacheWrite30m, cacheWrite12h, label? }] }`（内置段与覆盖段各按 key 排序；价格为每 1M tokens 原币；覆盖未配 TTL 价时两列回填 `cacheCreation`） |

三条维度统计路由返回相同形状的数组：`[{ key, requests, inputTokens, outputTokens, cacheReadTokens, cacheCreationTokens, avgLatencyMs, cost, unpricedRequests }]`，按 requests 降序；`cost` 为已计价部分之和（展示货币），全未计价为 `null`。

用量口径（additive nullable）：`/api/logs` 每条日志新增 `cache_write_30m_tokens` / `cache_write_12h_tokens` / `reasoning_tokens`；`/api/stats/overview` 三段与 `/api/stats/daily` 每行新增 `cacheWrite30mTokens` / `cacheWrite12hTokens` / `reasoningTokens`。`cache_creation_tokens` 仍是缓存写入总量，TTL 两列是其拆分，二者不得相加；`reasoning_tokens` 是 `output_tokens` 的子集，不单独计费。见 `docs/billing.md`。

`/api/stats/model` 的每行（以及 Dashboard `modelStats` 中的同一个数组）additive 新增四个窗口观测计数字段：`okRequests`（2xx）、`rateLimitedRequests`（429）、`failedRequests`（除 429 外的 4xx/5xx，或无状态码但有 error）、`pendingRequests`（无状态码且无 error，视为仍在进行/未回写，由 `requests` 减去前三者推导）。这四个字段基于查询窗口内 `request_logs` 的 `status_code` / `error` 统计，属于真实流量的观测结果而非主动健康探测；429 单独计数，且不与失败重复计数。

`/api/stats/overview` 三段（`totals` / `today` / `yesterday`，Dashboard `overview` 复用）additive 新增同口径的四个观测计数字段，以及两个派生比例：`successRate`（`okRequests / (okRequests + rateLimitedRequests + failedRequests)`，pending 不计入分母；无任何可判定终态请求时为 `null`）和 `cacheReadRatio`（`cacheReadTokens / inputTokens`，`inputTokens` 已是包含 cache read/write 的规范总输入，不再叠加 `cacheReadTokens`；总输入为 0 或缺失 usage 时为 `null`，异常 read > input 不做 clamp）。

Provider 凭证的脱敏与合并契约：

- 读取类响应（`GET /api/config`、`GET /api/config/info`、预置/端点的回显）绝不返回上游明文凭证。基础 `apiKey`、命名密钥 `value`、以及名称含 `authorization` / `token` / `secret` / `api-key` / `apikey` / `password` / `credential` 的 `extraHeaders` 值替换为哨兵 `__CC_GW_REDACTED__`。
- 读取响应额外返回 `apiKeyConfigured`（Provider 级）与 `configured`（每个命名密钥），`true` 表示上游确有存储值；这两个字段只在读取投影中存在，不落盘。
- 写入时按 Provider `id` 匹配已存配置：省略、空串、纯空白或哨兵都表示保留；非空实值覆盖。`clearApiKey: true` 是删除基础 `apiKey` 的唯一显式方式，且不会被回显。命名密钥按 `id` 匹配，删除行即删除密钥。
- 新 Provider（存储中不存在同 `id`）不会获得旧值；从列表移除的 Provider 或密钥也不会复活。带哨兵但没有存储对应项的敏感头会被丢弃，不会写回磁盘。
- 连通性测试与模型探测接受脱敏草稿，并在服务端用已存配置补全凭证后访问上游；浏览器不需要、也拿不到真实密钥。

日志接口补充说明：

- 日志项（列表与详情一致）additive 新增三个字段：`client_kind`（识别出的 agent 客户端类型，协议兜底为 `anthropic-compatible` / `openai-compatible`）、`user_agent`（截断后的原始 UA）、`error_detail`（失败请求的扩展错误上下文 JSON：失败阶段 / 完整错误链 / 上游状态码 / 截断的上游响应体 / aggregate failover 尝试链；成功请求为 null）。字段形状详见 `docs/database-schema.md`
- `GET /api/logs/{id}` 返回单条日志详情，`payload` 采用四字段结构：
  - `client_request`
  - `upstream_request`
  - `upstream_response`
  - `client_response`
- 如果没有发生协议改写，通常只会有 `client_request` 和 `client_response`
- 如果发生协议改写，同一条日志会保留 4 个独立 payload 视图，而不是拆成 4 条日志
- 历史数据库中的 `prompt` / `response` 仍兼容读取，并映射到 `client_request` / `client_response`
- `POST /api/logs/export` 返回 ZIP 文件，压缩包内包含 `logs.json` 与 `manifest.json`
- `logs.json` 顶层字段为 `exportedAt`、`count`、`limit`、`records`，additive 增加 `includePayloads`、`payloadByteBudgetExhausted`；`manifest.json` 记录 `formatVersion`、实际导出条数、payload 字节预算/截断计数与时间范围
- 请求体新增可选 `includePayloads`（默认 `true` 保持既有行为；显式 `false` 时只导出元数据）。导出在 `spawn_blocking` 中执行，受 `logExportTimeoutSeconds`（默认 60 秒）限制：超时返回 `504` 并清理临时 ZIP；单条 payload 解压上限 4 MiB、总量默认 64 MiB，超限写入固定截断标记
- `records[*].payload` 与日志详情接口使用同一套四字段结构
- 导出结果中的 `api_key_value` 会被置空，另附带 `api_key_value_available` 和 `api_key_value_masked`
- v0.16 additive：日志列表 / 详情 / 导出统一附加成本字段 —— 顶层 `cost_currency`（展示货币，snake_case 随日志惯例），每条记录 `cost`（number \| null）与 `cost_breakdown`（camelCase 分项 `input/output/cacheRead/cacheCreation/total`，展示货币计）；无价模型为 `null`，详见 `docs/billing.md`
- `GET /api/logs` 与 `POST /api/logs/export` 支持 `q=<keyword>` 模糊搜索：在 `provider`、`model`、`client_model`、`session_id`、`error`、`endpoint` 上做包含匹配（空串忽略）；LIKE 特殊字符 `%`、`_`、`\` 按字面量处理（`ESCAPE '\'`），用户输入不会被当作通配符。列表与导出共用同一套过滤逻辑

Dashboard 与事件流接口补充说明：

- `GET /api/dashboard/summary?endpoint=<optional>` 一次返回 Dashboard 首屏全部数据，替代原先并行的 7 个请求；`endpoint` 语义与 `/api/stats/*` 一致（缺省表示全部端点）。响应字段：
  - `status`：与 `GET /api/status` 返回一致（含 `uniqueClientAddressesLastHour` 等）
  - `overview`：与 `GET /api/stats/overview?endpoint=` 返回一致
  - `daily`：与 `GET /api/stats/daily?days=14&endpoint=` 返回一致
  - `modelStats`：与 `GET /api/stats/model?days=7&limit=6&endpoint=` 返回一致
  - `recentThroughput`：滚动 10 分钟吞吐 `{ windowMinutes, requests, inputTokensPerMinute, outputTokensPerMinute }`（输入/输出分开，窗口总和除以窗口分钟数；NULL tokens 的行不计入）
  - `clientActivity`：近 1 小时按客户端类型聚合的 `[{ clientKind, requests, sessions, inputTokens, outputTokens }]`，按 requests 降序；历史无 `client_kind` 的行归入 `unknown`
  - `recentRequests`：与 `GET /api/logs?limit=5` 返回一致（`{ total, items }`）
  - `recentErrors`：最近 10 条 `level=error|warn` 事件，项形状与 `GET /api/events` 一致
  - `dbInfo`：与 `GET /api/db/info` 返回一致
  - `hasTraffic`：布尔值，表示实例是否曾经记录过任意请求；**不随 `endpoint` 过滤**，用于区分“新装实例”和“只是当前筛选端点没有流量”
- `GET /api/events/stream` 以 `text/event-stream` 推送连接建立后新记录的事件，每条消息为 `data: {eventJson}\n\n`，事件 JSON 形状与 `GET /api/events` 列表项一致；`?level=error,warn&type=xxx` 支持逗号分隔多值，在服务端过滤；keep-alive 注释心跳间隔 15s；Web 鉴权沿用 cookie session，`EventSource` 可直接使用

## 4. API Key 管理接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/api/keys` | `GET` | 已兼容 | 列表查询 |
| `/api/keys` | `POST` | 已兼容 | 创建 API Key |
| `/api/keys/{id}` | `PATCH` | 已兼容 | 更新启用状态、描述、端点权限等 |
| `/api/keys/{id}` | `DELETE` | 已兼容 | 删除 API Key |
| `/api/keys/{id}/reveal` | `GET` | 已兼容 | 返回解密后的 Key 展示值 |

兼容细节：

- 兼容旧 `key_ciphertext`
- 兼容旧时间戳字段使用 `TEXT` 存储的历史数据
- 保留 wildcard key 语义

## 5. 事件上报接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/anthropic/api/event_logging/batch` | `POST` | 已兼容 | 兼容旧事件批量上报路径 |

## 6. Anthropic 风格数据平面接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/v1/messages` | `POST` | 已兼容 | Anthropic 主消息接口 |
| `/anthropic/v1/messages` | `POST` | 已兼容 | 旧别名路径 |
| `/anthropic/v1/v1/messages` | `POST` | 已兼容 | 历史兼容别名 |
| `/v1/messages/count_tokens` | `POST` | 已兼容 | Token 计数 |
| `/anthropic/v1/messages/count_tokens` | `POST` | 已兼容 | 旧别名路径 |
| `/anthropic/v1/v1/messages/count_tokens` | `POST` | 已兼容 | 历史兼容别名 |

能力范围：

- Anthropic 请求可直接转发到 Anthropic Provider
- 也可根据路由转成 OpenAI Chat / OpenAI Responses 请求
- 支持非流式和流式返回
- OpenAI Responses 目标的无状态多轮推理延续：`thinking` / `redacted_thinking`
  历史块会被编码成不透明签名（`ccgw-r2.` 前缀，内含原始 Responses
  `reasoning` item），回放时还原为 `reasoning` 输入项。`ccgw-r2.` 是
  HMAC-SHA256 认证信封：`ccgw-r2.<base64url(payload)>.<base64url(mac)>`，
  载荷为 `{"v":2,"scope":"…","item":{…}}`，MAC 覆盖精确载荷字节。`scope`
  绑定 providerId、后端模型、目标协议、**有效上游密钥的 SHA-256 指纹**
  （不含密钥本身；无密钥鉴权时为空）、下游网关 API Key id 与 provider
  baseUrl（字段以 `\u{1f}` 连接）。因此换 Provider / 模型 / 协议 / 上游密钥 /
  客户端 Key / 端点后旧签名不会误用。HMAC 密钥持久化在
  `~/.cc-gw/reasoning.key`（Unix 权限 0600），重启后仍可校验；加载失败时
  使用进程内临时密钥（旧信封失效但不会误信）。历史上未认证的 `ccgw-r1.`
  信封在生产环境（已配置签名密钥）会被拒绝，调用方安全回退到纯文本/工具
  历史；不绑定客户端会话或分支（网关不维护该状态，跨会话重放仍受上述
  scope 约束）。超过 1 MiB、截断或 MAC 不匹配的签名一律拒绝。对原生
  `openai-responses` 上游，转发时按需附加
  `include: ["reasoning.encrypted_content"]` 与 `store: false`，响应中的
  `reasoning` item（含 `encrypted_content`）会重新编码回 `thinking` /
  `redacted_thinking`，流式下通过 `signature_delta` 与
  `redacted_thinking` 块下发。无签名的客户端 `thinking` 文本不会被伪造为
  reasoning item，避免把普通文本冒充上游加密推理状态。
- 对已确认的官方 OpenAI GPT-6.2+ 目标（如 `gpt-6.2-sol` /
  `gpt-6.2-astra`），Anthropic→Responses 转换把 `system` 放到 `input`
  首项的 `developer` message，而不是顶层 `instructions`：GPT-6.2 起顶层
  instructions 位于 input 之后、按未缓存输入计费，放进 input 才能留在
  可缓存前缀中。指令内容、顺序与角色语义保持不变，不会同时写入
  `instructions`；空 system 不生成消息。旧模型、第三方兼容端点与原生
  Responses 请求保持原行为。可用
  `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS=0` 回滚到顶层 instructions；
  已知兼容的第三方 Responses 中转（例如转发官方 GPT-6.2 的代理）可显式设置
  `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1` 启用同一策略，默认关闭。
- Provider 可选字段 `promptCacheKeyEnabled`（默认 `false`）：开启后，发往该
  provider 的 Responses 请求若没有自带 `prompt_cache_key`，网关会注入一个
  稳定键（`ccgw-` + 32 位 SHA-256 十六进制），scope 绑定下游 API Key id、
  provider、模型、目标协议与有效上游凭证指纹，不含明文，也不跨租户共享。
  客户端自带的键不会被覆盖；非 Responses 协议不注入。仅在确认上游接受该字段
  时开启（第三方兼容服务可能报未知字段）。`prompt_cache_breakpoint`、内容
  级 `cache_control` 与 `prompt_cache_options` 上游均拒绝，网关不生成；
  `prompt_cache_retention` 仅接受 `in_memory` / `24h` 且受模型限制，也不做
  30m/12h 的请求侧映射。
- OpenAI Chat Completions 目标的推理参数是扁平 `reasoning_effort`：Anthropic
  请求的 `thinking.budget_tokens`（≤1024 → `low`，≤8192 → `medium`，其余
  `high`）或 `output_config.effort` 会映射为该字段，再按目标模型阶梯收敛；
  `output_config.effort: "none"` 会原样下发（GPT-6.1 Terra / GPT-6 Luna），
  以便在 Chat Completions 上关闭推理后使用函数工具（这些模型的上游不支持
  推理与函数工具同时启用；GPT-6.2 Astra/Sol 无 `none`，需改走 Responses）。
  未请求 thinking 时不注入 effort，沿用上游默认。跨协议转换自行生成的推理
  参数只发送给有确认能力阶梯的模型：若目标 Chat 模型没有已识别阶梯（第三方
  命名、fine-tune、Azure 部署别名等），`reasoning_effort` / `reasoning`
  会被丢弃，同时把转换时改写的 `max_completion_tokens` 还原为客户端原本的
  `max_tokens`，避免上游因未知字段或字段名拒绝整个请求；已知非推理家族
  （`gpt-4*` / `gpt-3.5*` / `chatgpt-4*`）同样丢弃推理参数。第三方 Provider
  的原生同协议透传不重写。
- `count_tokens` 使用本地启发式估算（不调用上游 tokenizer）：图片按固定
  估算、Base64 文档按解码体积缩放、其余结构按字段与文本长度估算；结果偏
  保守，用于驱动客户端 `/compact` 时机，不承诺与官方计数逐 token 一致。
  该估算与路由的 long-context 阈值共用同一套遍历：仅在合法的
  `thinking.signature` / `redacted_thinking.data`（以及原生 Responses
  `reasoning.encrypted_content`）位置识别结构完整的 `ccgw-r1.` /
  `ccgw-r2.` 信封，按其可见 summary 加有界密文估算计费，不再把外层
  Base64/HMAC 字节当普通文本。估算不做认证（转换路径仍校验 HMAC 与
  scope）；畸形、超限、外部或普通文本中的同前缀字符串仍按文本保守计数，
  不能借前缀获得折扣或绕过请求体限制。

## 7. OpenAI 风格数据平面接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/openai/v1/models` | `GET` | 已兼容 | 模型列表 |
| `/openai/models` | `GET` | 已兼容 | 旧别名路径 |
| `/openai/v1/chat/completions` | `POST` | 已兼容 | Chat Completions |
| `/openai/chat/completions` | `POST` | 已兼容 | 旧别名路径 |
| `/openai/v1/responses` | `POST` | 已兼容 | Responses API |
| `/openai/responses` | `POST` | 已兼容 | 旧别名路径 |

能力范围：

- OpenAI Chat 请求可转为 Anthropic 请求
- OpenAI Responses 请求可转为 Anthropic 请求
- 支持流式输出兼容转换

## 8. Gemini 原生透传数据平面接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/v1beta/models` | `GET` | 新增 | 列出当前端点路由面可用的 Gemini 模型（来自路由规则与默认目标，不是上游完整清单） |
| `/v1beta/models/{model}` | `GET` | 新增 | 读取单个模型；仅返回路由面中存在的模型 |
| `/v1beta/models/{model}:generateContent` | `POST` | 新增 | 非流式生成；请求 / 响应体字段级原样转发（网关会按 JSON 重新序列化，但不增删字段） |
| `/v1beta/models/{model}:streamGenerateContent` | `POST` | 新增 | 流式生成；网关强制上游使用 `alt=sse`（客户端传入的 `alt` 会被替换） |
| `/v1beta/models/{model}:countTokens` | `POST` | 新增 | 原生 token 计数；转发上游，不做本地估算 |
| `/gemini/v1beta/{*path}` | `GET`/`POST` | 新增 | 内置别名，行为与 `/v1beta/...` 相同 |
| `<custom-base>/v1beta/...` | `GET`/`POST` | 新增 | 协议为 `gemini` 的自定义端点，例如 `/team-gemini/v1beta/models` |

能力与约束：

- **仅原生透传**：路由目标必须是原生 Gemini 上游（`Provider.type = "gemini"`，或声明了 `protocol: "gemini"` 的 `endpoints[]`）。网关不会在 Gemini 与 Anthropic / OpenAI 之间生成或消费请求体；路由解析层会直接拒绝非原生目标（HTTP `400`，错误体为 `{ "error": { "message": "..." } }`）。代理层另有防御性协议检查，命中时返回 `400` 且 `status` 为 `FAILED_PRECONDITION`。
- **聚合 Provider 不可作为目标**：Gemini 路由命中聚合 Provider 时解析直接失败（`400`），提示改为单个 Gemini 原生 Provider。
- **认证**：下游网关 Key 通过 `x-goog-api-key` 或 `?key=` 传入（通用入口同时接受 `authorization: Bearer` / `x-api-key`）；同时提供时优先使用 `x-goog-api-key` / `?key=`，因此 Antigravity 等客户端自带的 Google OAuth `Authorization` 不会覆盖网关 Key（空的 `x-goog-api-key` 视为未提供，仍可回落到 `Authorization`）。网关解析后以 Provider 的 Key 作为 `x-goog-api-key` 发往上游，客户端的 `authorization` / `x-api-key` / `x-goog-api-key` 以及 `?key=` 均不透传。
- **路由**：与其他端点共用同一套解析链（模型路由 → 直接匹配 → thinking / 长上下文 / 补全默认 → 全局兜底），但候选只保留原生 Gemini Provider。显式 `providerId:modelId` 指向非 Gemini Provider 时，保存期与解析期都会拒绝。
- **模型发现**：`GET /v1beta/models` 与 `GET /v1beta/models/{model}` 由网关按端点路由面本地生成（含 `supportedGenerationMethods`），不请求上游。
- **用量统计**：响应中的 `usageMetadata` 会写入日志 / 指标：`promptTokenCount` → 输入；`candidatesTokenCount + thoughtsTokenCount` → 输出（`thoughtsTokenCount` 另记为 `reasoning_tokens`）；`cachedContentTokenCount` → 缓存读取。`totalTokenCount` 仅作上游原值，不单独入库。流式请求由 SSE observer 从各个 chunk 收集用量。
- **V1 不支持**：跨协议转换、Interactions API、Google OAuth 登录、Vertex AI ADC、Live / WebSocket、Files / Cache 管理接口。`countTokens` 只做原生转发。
- **客户端接入**：Antigravity CLI、Gemini CLI 等 Gemini 客户端可把 Base URL 指向网关（例如 `http://127.0.0.1:4100`，由客户端追加 `/v1beta`；也可直接指向 `http://127.0.0.1:4100/v1beta`），并配置网关 API Key。网关不处理 Google OAuth，Google 侧的登录 / 认证仍由客户端自行完成。

错误形状：不支持的模型动作、模型不存在或未知 `GET` 路径返回 Gemini 风格的 `{ "error": { "code": 404, "message": "...", "status": "NOT_FOUND" } }`。

## 9. 版本检测与升级接口

| 路径 | 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| `/api/version/check` | `GET` | 已兼容 | 查询 npm registry 当前通道最新版本；响应新增 `upgradeMode`（`auto`/`manual`/`unsupported`）、`upgradeReason`、`installMethod`、`manualCommand` |
| `/api/version/upgrade` | `POST` | 新增 | 仅 `upgradeMode=auto` 可用；重新校验 registry 后启动外部升级 helper，返回 `202` 与 `id/phase/fromVersion/toVersion`；安装方式不支持、已有升级进行中或已是最新版本返回 `409` |
| `/api/version/upgrade/status` | `GET` | 新增 | 读取 `~/.cc-gw/upgrade-state.json`，返回 `phase`（`idle`/`preparing`/`installing`/`draining`/`starting`/`verifying`/`succeeded`/`failed`）、`stale`、`state`（`id/fromVersion/toVersion/startedAt/updatedAt/finishedAt/error/rolledBack/platform/installMethod/logPath/serverPid/instanceToken`）、`upgradeMode/upgradeReason/installMethod/manualCommand/currentVersion/platform/activeRequests` |

说明：

- 升级依赖 npm registry，无独立更新服务；`auto` 要求服务由 `cc-gw start`（daemon 模式）启动且全局安装目录可写（Windows 上还要求 npm 全局安装），其余场景返回可复制的手动命令；`upgradeReason` 取值包括 `foreground`/`npx`/`local-build`/`not-writable`/`package-manager`/`not-launched-by-cli`/`unknown`
- 非终态状态超过 10 分钟未更新时 `stale=true`，不会阻塞新的升级请求
- helper 在 `draining` 阶段写入状态文件，服务端轮询后拒绝新的代理请求（`503` + `Retry-After`），等待在途请求结束后优雅退出；安装或健康校验失败时自动回滚。状态文件带发起升级的网关实例随机 token（`instanceToken`，旧 helper 仅有 `serverPid` 时按 PID 兼容），只有被寻址的实例会响应停止信号，避免共享数据目录的另一个网关、PID 复用或系统时钟回拨导致误停
- `POST /api/version/upgrade` 拒绝跨站请求（校验 `Origin` 与 `Sec-Fetch-Site`），即使未启用 Web 登录也不能被第三方页面触发安装/重启
- `/health` 响应新增 `version` 字段，供升级后校验新版本已生效

## 10. 自定义端点兼容

Rust 后端支持配置自定义端点，并按路径动态代理。

兼容点：

- 可按 endpoint 前缀挂载
- 能匹配 Anthropic / OpenAI / Gemini 风格子路径
- 同一个基础路径可同时挂载 Anthropic 与 OpenAI 协议（存储为多条 `paths[]`，协议子路径互不重叠），Claude Code 与 Codex 可共用一个端点
- 协议自动展开：
  - `anthropic` → `<base>/v1/messages`、`<base>/v1/messages/count_tokens`
  - `openai-auto` → `<base>/v1/chat/completions`、`<base>/v1/responses`、`<base>/v1/models`
  - `openai-chat` / `openai-responses` → 各自对应的子路径，同样注册 `<base>/v1/models`
  - `gemini` → `<base>/v1beta/models`、`<base>/v1beta/models/{model}`、`<base>/v1beta/models/{model}:{action}`（`generateContent` / `streamGenerateContent` / `countTokens`），行为与内置 `/v1beta` 一致，仅做原生透传
- 创建端点时自动写入空的 `routing` 配置：请求模型能直接匹配 Provider 模型时无需先配置路由规则；自定义端点仍不继承全局 anthropic/openai 路由
- 统一端点可按协议分流：`routing.modelRoutesByProtocol`（additive，可选）提供 `anthropic` 与 `openai` 两个映射，`openai` 同时覆盖 Chat Completions 与 Responses；同一个源模型 ID 在 Anthropic 与 OpenAI 请求下可转发到不同目标，避免被单一路由目标强制做协议转换。匹配顺序为「协议家族映射（精确/通配符/别名）→ 共享 `modelRoutes`（精确/通配符/别名）→ 直接匹配 → 默认规则 → 全局兜底」，即同一源模型同时出现在两侧时协议家族规则优先，家族映射内的通配符也可覆盖共享映射的精确规则；旧配置缺少该字段时行为不变，两个家族映射都为空时序列化省略该字段
- 若 Provider 自身声明了与请求协议匹配的 `endpoints[]` 面，仍优先走原生面（不转换），协议分流只决定选中哪个 Provider/模型
- `POST /api/routing/simulate` 新增可选 `protocol`（`anthropic` | `openai` | `gemini`；并接受 `openai-chat` / `openai-responses` 细分值）：统一端点可分别模拟不同协议家族的分流结果；内置 `gemini` 端点固定按 Gemini 协议模拟；仅对自定义端点生效，缺省仍取 `paths[0].protocol`
- 路由预设同时快照/恢复 `modelRoutes` 与 `modelRoutesByProtocol`
- 自定义 endpoint 请求会进入日志、API Key 权限和统计体系

## 11. 兼容性边界

当前兼容目标主要覆盖：

- 原 Web UI 正常运行
- CLI 正常启动和管理进程
- 旧本地数据库和配置可直接复用
- 主流 Anthropic/OpenAI 客户端请求可以继续通过

不承诺的范围：

- 与旧 Node.js 后端逐字节完全一致的错误消息
- 所有边缘流式事件顺序与字段完全一致
- Gemini 只做原生透传：V1 不支持 Gemini ↔ Anthropic / OpenAI 的请求或响应转换，
  非 Gemini 请求路由到 Gemini Provider（或反向）会返回 `400`；聚合 Provider 不能
  作为 Gemini 路由目标。Gemini 的 Interactions API、Google OAuth、Vertex AI ADC、
  Live / WebSocket、Files / Cache 管理接口也不在支持范围内
- OpenAI Chat Completions 与 OpenAI Responses 之间的互转：路由会让 OpenAI
  客户端保持在自己的协议家族内（Chat 请求只匹配 Chat 目标，Responses 请求只匹配
  Responses 目标），跨家族转换未实现；只有 Anthropic 客户端可以在 Chat /
  Responses 目标之间选择。仅暴露另一种 OpenAI 协议的 Provider 需要为客户端选择
  对应协议，或通过 Anthropic 客户端访问
- 面向公网部署场景下的强安全兼容
- Anthropic 工具定义的跨协议序列化按目标 wire format 区分：OpenAI Chat
  Completions 使用嵌套 `function` 对象，OpenAI Responses 使用平铺的
  `type`/`name`/`parameters` 并显式 `strict: false`（Anthropic `input_schema`
  是任意 JSON Schema，不能冒充 strict schema）；`tool_choice` 的对象形式同理。
  两种格式不得互相复用，否则官方 Responses API 会拒绝整个请求。
- OpenAI Responses 流式函数调用的 `id`（`fc_*`）与 `call_id`（`call_*`）可能
  不同且事件混用：转成 Anthropic `tool_use` 时统一以 `call_id` 作为块 id。
  若参数 delta 先于 `output_item.added` 到达、真实 id/name 尚未知，网关会先
  缓存参数，待 `added` / `done` / 终态事件解析出规范 id 与工具名后再单次开块；
  离线物化（日志、非流式回放）也按别名合并同一调用。截断流最多降级为一次
  最佳努力的工具调用，不会重复，也不会冻结 `fc_*` 或 `"tool"` 占位。
- Anthropic 服务端工具（`web_search_*`、`web_fetch_*`、`code_execution_*` 等）
  没有 OpenAI 函数工具等价物：跨协议转发时会丢弃；引用它们的 `tool_choice`
  会一并移除（仍有普通工具时降级为 `auto`）。同协议透传不受影响。否则严格
  上游会以 `tools.0.function.parameters must be a JSON Schema of type object`
  拒绝整个请求。
- 跨协议转发时按目标协议过滤私有 Header：发往 OpenAI 目标不携带
  `anthropic-beta` / `anthropic-version` / `anthropic-dangerous-direct-browser-access`
  / `anthropic-organization-id`，发往 Anthropic 目标不携带
  `openai-beta` / `openai-organization` / `openai-project` 等；`user-agent`、
  `x-app`、`x-stainless-*` 等协议中立身份/追踪头仍透传。鉴权头始终由网关按
  Provider 密钥重写，自定义 `extraHeaders` 可覆盖同名客户端头但不能覆盖鉴权。
- 面向推理模型（`o*`、`gpt-5*`、`gpt-6*`）且**有效** reasoning effort 非
  `none` 时，会移除 `temperature` / `top_p` / `logprobs` / `top_logprobs` /
  `presence_penalty` / `frequency_penalty` / `logit_bias`，并从 Responses
  `include` 数组中移除 logprobs 项；`effort: "none"` 或非推理模型保持原样。
  effort 会按目标模型与协议能力收敛：GPT-6.2 Astra/Sol 在 Chat
  Completions 支持 low/medium/high/xhigh，Responses 额外支持 `max`
  （`minimal` 收敛为 `low`，不支持 `none` 时省略配置而非发送非法值）；
  GPT-6.1 Terra / GPT-6 Luna 在 Chat Completions 支持
  none/low/medium/high/xhigh，Responses 额外支持 `max`；
  o 系列 / GPT-5（以及未单独识别的 GPT-6 变体）沿用 `xhigh`/`max` → `high`
  的旧行为。推理模型在 Chat Completions 上会把 `max_tokens` 改写为
  `max_completion_tokens`（官方接口拒绝前者）。能力收敛只对官方 `api.openai.com` 目标、以及网关通过协议转换
  自行生成 reasoning 参数的请求生效；第三方 OpenAI 兼容 Provider 的原生
  同协议透传不重写。OpenAI `metadata` 会规范化为字符串键值（最多 16 项、
  键 ≤64 字符、值 ≤512 字符），非法项直接丢弃而不是让上游 400。
- 请求日志/请求体存储默认对可回放的推理状态（`ccgw-r1.` / `ccgw-r2.`
  签名及 `encrypted_content`）做脱敏，只在显式开启 payload 存储且需要排障时
  保留其他原始字段；源代码、工具输出等敏感内容落盘仍需操作者自行评估。

## 12. 验证方式

当前兼容性主要通过下面几类验证：

- Rust 单元与集成测试
- `pnpm smoke:cli`
- Playwright Web UI E2E
- 真实旧数据库样本回归验证
