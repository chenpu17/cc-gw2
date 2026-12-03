# Database And Local Storage

## 1. 本地目录布局

`cc-gw` 默认使用用户目录下的 `~/.cc-gw` 作为运行根目录。

关键文件：

- `config.json`
  - 网关主配置
- `data/gateway.db`
  - SQLite 数据库
- `logs/cc-gw.log`
  - CLI/守护进程日志
- `cc-gw.pid`
  - 守护进程 PID 文件
- `encryption.key`
  - 本地密钥加密所需材料（AES-256-GCM，保护 `api_keys.key_ciphertext` 与日志中的 `api_key_value`）
- `reasoning.key`
  - reasoning 信封签名密钥；丢失只会让旧信封验签失败，不影响 API Key

密钥文件生命周期：

- 首次使用自动创建；Unix 下文件权限为 `0600`，新建的 `~/.cc-gw` 目录为 `0700`。
- 已有 `encryption.key` 为空、截断、格式错误、不可读或权限不足时，网关**不会**重新生成并覆盖，而是显式报错并保留原文件。这样历史密文仍可在修复文件后解密。
- 解密路径不会创建密钥；缺少 `encryption.key` 时会明确区分“密钥存储不可用”和“密文缺失/无法解密”。
- 备份时把 `encryption.key` 与 `data/gateway.db` 一起复制（建议在网关停止时整体备份 `~/.cc-gw`）。只恢复数据库而不恢复 `encryption.key`，历史 `key_ciphertext` 将永久无法解密，但 API Key 的 SHA-256 哈希仍可用于鉴权。
- 不支持自动轮换；替换密钥文件会使旧密文失效，必须通过显式重加密迁移完成。

设计目标：

- 保持与旧版本目录结构兼容
- 让用户升级后可以直接复用历史数据
- 不依赖额外数据库服务

## 2. SQLite 初始化策略

数据库初始化由 [`storage.rs`](../crates/cc-gw-core/src/storage.rs) 负责。

启动时会执行以下动作：

1. 打开 `gateway.db`
2. 设置 `journal_mode = WAL`
3. 开启 `foreign_keys = ON`
4. 创建缺失表
5. 对旧表执行补列
6. 对 `daily_metrics` 执行结构迁移
7. 补默认 wildcard API Key
8. 清理历史孤儿 `request_payloads`（`request_id` 已不存在的行）

这意味着旧数据库不会被整体重建，而是尽量原地迁移。

运行期注意：

- `foreign_keys` 是**逐连接**设置，不会持久化在数据库文件中。所有生产连接统一通过 `storage::open_connection` 打开，同时启用 `foreign_keys = ON`、30s `busy_timeout` 与 `synchronous = NORMAL`；不要用裸 `Connection::open` 访问运行期数据库。
- `synchronous = NORMAL` 在 WAL 下保证进程崩溃不损坏数据库；OS 崩溃/断电可能丢失最近若干次 telemetry 提交，这是请求热路径避免每事务 fsync 的取舍。
- 旧版本创建的 `request_payloads` 可能没有实际 FK 约束（`CREATE TABLE IF NOT EXISTS` 不会补约束）。日志清理会显式删除关联 payload，启动时也会清理孤儿，因此不依赖该约束仍然生效；不会自动重建表。
- 一次请求的终态写入（`request_logs` 终态、`daily_metrics` 增量、API Key 用量）在单个事务中提交，任一步失败会整体回滚；payload 写入在终态事务之后单独执行，失败只记录告警，不影响客户端响应。

## 3. 主要数据表

## 3.1 `request_logs`

用途：

- 记录每次代理请求的主记录
- 支持日志页、统计页和 API Key 使用分析

核心字段：

- `id`
- `timestamp`
- `session_id`
- `client_kind`
- `user_agent`
- `endpoint`
- `provider`
- `model`
- `client_model`
- `stream`
- `latency_ms`
- `status_code`
- `input_tokens`
- `output_tokens`
- `cached_tokens`
- `cache_read_tokens`
- `cache_creation_tokens`（缓存写入总量）
- `cache_write_30m_tokens`（其中 30 分钟 TTL 档，可空）
- `cache_write_12h_tokens`（其中 12 小时 TTL 档，可空）
- `reasoning_tokens`（输出中的推理 token，可空，不单独计费）
- `ttft_ms`
- `tpot_ms`
- `error`
- `error_source`
- `error_detail`
- `api_key_id`
- `api_key_name`
- `api_key_value`

说明：

- `endpoint` 用来区分 anthropic、openai 或自定义端点
- `client_model` 保留客户端传入模型名，`model` 表示最终路由后的模型名
- `client_kind` 为识别出的 agent 客户端类型（claude-code / codex / opencode / gemini-cli / …），无法识别时按协议回退（anthropic-compatible / openai-compatible）；`user_agent` 保留截断后的原始 UA，便于后续重新归类
- `ttft_ms` 和 `tpot_ms` 主要用于流式请求观测
  - `ttft_ms` = 请求进入网关到上游首个**非空**输出增量的耗时；OpenAI Chat 常见的 role chunk（`content: ""`/`null`、`tool_calls: []`）与 Responses 的 item 公告不算首 Token
  - `tpot_ms` = `(latency_ms - ttft_ms) / (output_tokens - 1)`，即首 Token 之后的平均间隔；仅有 1 个输出 Token、缺少 usage 或没有 TTFT 时为 NULL
- `error_detail` 为 JSON 格式的扩展错误上下文（失败阶段 / 完整错误链 / 截断的上游响应体 / aggregate failover 尝试链），成功请求或无额外信息时为 NULL；含未脱敏的上游 URL 等信息，仅限控制台展示

## 3.2 `request_payloads`

用途：

- 存储单条请求生命周期里的 payload 视图

核心字段：

- `request_id`
- `client_request`
- `upstream_request`
- `upstream_response`
- `client_response`

说明：

- 与 `request_logs` 一对一关联
- 四个 payload 字段都以压缩后的 `BLOB` 存储
- 历史数据里的 `prompt`、`response` 仍兼容读取，并回填为 `client_request`、`client_response`
- 没有协议改写时通常只会出现 `client_request` 与 `client_response`
- 发生协议改写时，同一条日志可以同时保存 4 个独立 payload 区块
- 新库通过 FK `ON DELETE CASCADE` 随 `request_logs` 删除；旧库即使缺少该约束，清理路径也会显式删除并在启动时扫除孤儿（见第 2 节）
- 流式诊断采集每侧（upstream / client）最多保留 4 MiB 文本。超过上限后停止追加并冻结缓冲区，转发给客户端的字节完全不受影响；持久化文本末尾会追加固定标记 `[cc-gw: stream diagnostic truncated at 4 MiB capture limit]`，同时写一条结构化 tracing 警告。旧的数据库仍可直接读取，无需迁移；因为截断状态通过数据内容表达，`request_payloads` 表结构保持不变。

默认与兼容行为：

- 全新安装默认只记录请求/响应**元数据**，不写入 `request_payloads`；`storeRequestPayloads` 与 `storeResponsePayloads` 是显式开启的诊断开关（默认 `false`）
- 已有配置显式保存的设置保持不变；旧配置若缺失这两个字段，运行时仍按 `true` 处理，以沿用历史默认，不会在升级后静默关闭捕获
- `storePayloads` 作为两者的旧别名继续生效，仅在对应方向的字段缺失时兜底
- payload 压缩存储但不加密，可能包含提示词、代码、工具调用输出与个人数据；仅在排障时临时开启

## 3.3 `daily_metrics`

用途：

- 提供仪表盘和统计页的日级聚合数据

核心字段：

- `date`
- `endpoint`
- `request_count`
- `total_input_tokens`
- `total_output_tokens`
- `total_cached_tokens`
- `total_cache_read_tokens`
- `total_cache_creation_tokens`
- `total_cache_write_30m_tokens`
- `total_cache_write_12h_tokens`
- `total_reasoning_tokens`
- `total_latency_ms`

说明：

- 主键为 `(date, endpoint)`
- 旧版本如果只有单列主键，会在启动时迁移成复合主键
- 默认把缺失 `endpoint` 的历史数据补成 `anthropic`

## 3.4 `api_keys`

用途：

- 管理客户端调用网关所使用的 API Key
- 记录 API Key 级别的使用情况

核心字段：

- `id`
- `name`
- `description`
- `key_hash`
- `key_ciphertext`
- `key_prefix`
- `key_suffix`
- `is_wildcard`
- `enabled`
- `created_at`
- `updated_at`
- `last_used_at`
- `request_count`
- `total_input_tokens`
- `total_output_tokens`
- `allowed_endpoints`

说明：

- 明文密钥不直接入库
- `key_hash` 用于匹配
- `key_ciphertext` 用于 reveal
- `allowed_endpoints` 用于限制某个 Key 可访问的 endpoint
- 系统会确保存在一个 wildcard key 作为兜底条目

## 3.5 `api_key_audit_logs`

用途：

- 记录 API Key 的管理操作历史

核心字段：

- `api_key_id`
- `api_key_name`
- `operation`
- `operator`
- `details`
- `ip_address`
- `created_at`

说明：

- 用于补充管理审计信息
- 即使原始 Key 被删除，部分操作记录仍可保留

## 3.6 `gateway_events`

用途：

- 记录系统事件、鉴权事件、错误事件和运行期提示

核心字段：

- `id`
- `created_at`
- `type`
- `level`
- `source`
- `title`
- `message`
- `endpoint`
- `ip_address`
- `api_key_id`
- `api_key_name`
- `api_key_value`
- `user_agent`
- `mode`
- `details`

说明：

- 主要服务于 Web 管理台事件页
- 已建立按时间、类型、级别的索引

## 3.7 日志 ZIP 导出

实现位于 [`export.rs`](../crates/cc-gw-core/src/export.rs)，不再一次性把全部记录和 payload 解压进内存。

- 分页读取 `request_logs`（默认每页 200 条），逐条写入临时文件 ZIP，行数上限仍为 5000
- `logs.json` 保留原有结构：`exportedAt` / `limit` / `count` / `records` / `cost_currency`，另加 `includePayloads` 与 `payloadByteBudgetExhausted`
- ZIP 内新增 `manifest.json`：`requested` / `exported` / `includePayloads` / `payloadBytes` / `payloadByteBudget` / `payloadByteBudgetExhausted` / `truncatedPayloads` / `from` / `to` / `formatVersion`
- 单条 payload 解压上限 4 MiB，总和默认 64 MiB。超限字段会追加固定标记 `[cc-gw: payload truncated at 4 MiB export limit]`；总和预算耗尽后，后续记录仍导出元数据，但不再解压 payload
- `includePayloads` 默认 `true`，保持既有导出行为；显式传 `false` 时只导出元数据。默认关闭 payload 属于后续产品决策，本版本不改变默认值
- 导出在 `spawn_blocking` 中执行，并由 `logExportTimeoutSeconds`（默认 60 秒）包裹超时；超时、取消或失败都会删除临时 ZIP

## 4. 兼容迁移策略

当前兼容迁移不是用独立 migration 序列号表，而是使用“启动即补齐”策略：

- 缺列则 `ALTER TABLE ADD COLUMN`
- 旧 `daily_metrics` 结构不满足条件时重建迁移
- 旧 `api_keys` 里的历史时间戳类型允许按多种格式读取
- `request_logs.session_id` 等历史缺失列会自动补上

这种方式的优点：

- 简化了单机工具的维护成本
- 对旧用户升级更直接

代价：

- schema 演化逻辑集中在启动路径，后续改表时必须谨慎维护兼容代码

## 5. 数据写入路径

主要写入来源：

- 配置接口写 `config.json`
- 请求代理写 `request_logs`
- 需要保存 payload 时写 `request_payloads`
- 请求完成后更新 `daily_metrics`
- API Key 调用时更新 `api_keys` 的使用统计和 `last_used_at`
- 管理操作和异常写 `gateway_events` / `api_key_audit_logs`

## 6. 当前边界

本地存储设计适合单机守护进程场景，不适合直接扩展到多实例共享数据库场景。原因包括：

- SQLite 写入并发模型有限
- 本地文件路径是默认前提
- PID、日志、配置都假设单机单用户使用

如果未来需要服务化部署，需要重新设计：

- 外部数据库
- 迁移版本管理
- 多实例日志与事件聚合
- 更明确的租户隔离
