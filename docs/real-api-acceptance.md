# GPT-6.2 × Claude Code 真实 API 验收

本仓的 CI 只证明 L0（严格 schema / SSE mock）。真实模型能力、长时间工具会话、缓存命中与费用对账必须在**显式 opt-in** 下由维护者手工执行，结果填写到本模板。对应 Issue：#8（统一验收入口）、#10（缓存前缀）、#11（分档计费）、#12（Token 估算）。

> 真实请求会产生费用。凭证只从环境变量读取，不写入仓库、CI、日志或验收报告；报告只记录上游 **host**（如 `api.openai.com`），不记录 Key、账号余额、用户 payload 或请求 ID 之外的敏感信息。

## 1. 验证层级

| 层级 | 内容 | 是否可在 CI | 状态 |
| --- | --- | --- | --- |
| L0 | Rust/Playwright 单元与 mock、SSE fixture、usage fixture | 是 | 自动 |
| L1 | 官方 API 小上下文 smoke：stream/non-stream、工具调用、多轮回放 | 否，opt-in 脚本 | 手工 |
| L2 | 真实 Claude Code 临时仓库：Read/Edit/Bash、连续工具、失败重试、`/compact` | 否，手工 | 手工 |
| L3 | 长上下文：8K/32K → 128K/256K，冷/热前缀、多轮增长 | 否，手工且受预算限制 | 手工 |

没有执行过的层级必须标为“待验证”，不能用 L0 的结果替代 L1–L3。

## 2. L1：opt-in smoke 脚本

```bash
pnpm build
pnpm smoke:real-api --self-test        # 本地假上游；验证网关接线、工具流与回放，不产生费用
pnpm smoke:real-api --dry-run          # 只打印模型、上游 host、请求数与费用上限
```

真实执行：

```bash
export CC_GW_REAL_API_OPT_IN=1
export OPENAI_API_KEY='...'                 # 仅当前 shell
export OPENAI_BASE_URL='https://api.openai.com/v1'   # 可选；默认官方
export CC_GW_REAL_MODEL='gpt-6.2-sol'       # 可选
export CC_GW_REAL_MAX_COST_USD='0.05'       # 费用止损上限，不是账单
export CC_GW_REAL_TIMEOUT_MS='120000'       # 可选
pnpm smoke:real-api
```

脚本行为：

- 使用临时 `HOME` 与隔离配置启动已构建的网关，不接触真实 `~/.cc-gw`。
- 发送两轮 Anthropic Messages：第一轮强制 `get_time` 工具（stream），第二轮回放 assistant 内容与 `tool_result`（non-stream）。
- 单次上限 2 个请求；每轮按标准短上下文价格估算费用，超过上限立即停止。
- 失败时只打印网关日志尾部，并经 Key 脱敏；不保存请求/响应 payload。
- 第三方基址不会启用 GPT-6.2 `developer` 指令策略（由 Rust 单测覆盖官方分支）。

L1 通过标准：首轮出现 `tool_use`，次轮返回 `DONE`，两轮 usage 可读取，估算费用低于上限。

### 2.1 缓存写入/命中探针

```bash
CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1 \
CC_GW_REAL_API_OPT_IN=1 OPENAI_API_KEY='...' OPENAI_BASE_URL='https://api.openai.com/v1' \
pnpm smoke:real-api --cache-probe --json
```

发送两次相同长前缀（约 6K tokens）请求，断言网关日志出现 cache write、第二次出现 cache read，并检查 30m/12h 分项是否上报。默认预算 `CC_GW_REAL_CACHE_BUDGET_USD=0.2`。

- 官方 `api.openai.com` 会自动启用 `developer` 指令策略；第三方中转默认保持顶层 `instructions`（GPT-6.2 下无法命中缓存）。确认中转兼容后，用 `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1` 显式启用，再跑探针。
- 若上游不返回 TTL 明细，探针仍可通过，但 `ttlSplitObserved` 为 `false`，报告需注明“仅有 write total”。
- `CC_GW_REAL_PROMPT_CACHE_KEY=1` 会为该探针 provider 打开 `promptCacheKeyEnabled`，验证网关派生的稳定键。稳定键跨网关重启不变，因此重跑时首次请求就可能直接命中旧缓存（`cacheReusedAcrossRuns: true`、write 为 0），这是预期行为，不是失败。
- `CC_GW_REAL_CACHE_FILLER_REPEATS` 调整前缀规模（500 ≈ 5K，3000 ≈ 32K，12000 ≈ 120K tokens）。

### 2.2 Claude Code 真实 E2E

```bash
CC_GW_REAL_API_OPT_IN=1 OPENAI_API_KEY='...' OPENAI_BASE_URL='...' \
CC_GW_REAL_MODEL='gpt-6.2-sol' CC_GW_REAL_CC_BUDGET_USD=0.15 \
pnpm smoke:real-api --claude-code --json
```

在临时仓库中创建 `calc.py` 缺陷与测试，使用 `--bare` + 隔离 `CLAUDE_CONFIG_DIR` 启动 Claude Code，要求它 Read → Edit → Bash 修复并运行测试。输出包含轮次、客户端报告费用、网关日志 usage（含 cache write / reasoning 字段）。客户端只拿到网关 wildcard key，真实上游凭证不会进入 Claude Code 进程。

同类专项探针（共用 `CC_GW_REAL_CC_BUDGET_USD`）：

- `--claude-code-subagent`：要求模型用 `Agent` 工具启动一个前台子代理计算 `17*23`。注意 `--bare`（`CLAUDE_CODE_SIMPLE=1`）会把内置工具池压到 Bash/Edit/Read，`Agent` 根本不在工具列表里，因此该场景改用 `--safe-mode`（关闭自定义配置、保留内置工具）。通过标准：回答 `391` 且网关出现父→子→父至少 3 次请求。
- `--claude-code-compact`：一次性 `-p` 不会在工具循环中触发自动压缩，`--autocompact` 在打印模式也只设阈值不立即压缩。探针改为三段：先用 >100K 的种子轮建立持久会话，再 `--resume` 执行 `/compact`（产生一次大摘要请求），最后 `--resume` 提问。通过标准：压缩后仍能回答种子标记，且最后一段请求 input 明显变小（<10K）。客户端环境中的 `CLAUDE_CODE_AUTO_COMPACT_WINDOW` 会被删除，避免覆盖探针参数。
- `--claude-code-retry`：`flaky.py` 首次执行失败、第二次成功，要求模型看到失败的工具结果后重试。通过标准：最终回答 `FLAKY-OK`、本地留下执行标记、网关至少 3 次请求。


### 2.3 推理 token 探针

```bash
CC_GW_REAL_API_OPT_IN=1 OPENAI_API_KEY='...' OPENAI_BASE_URL='...' \
CC_GW_REAL_REASONING_BUDGET_USD=0.15 pnpm smoke:real-api --reasoning-probe --json
```

发送一次 `thinking.budget_tokens=12000`（映射为 `high` effort）的困难推理请求，断言网关日志出现非零 `reasoning` tokens，且响应文本非空。简单任务即使开启推理也可能返回 0，因此必须用真正需要推理的 prompt。默认预算 `CC_GW_REAL_REASONING_BUDGET_USD=0.15`。

### 2.4 表面矩阵（全入口 / 全转换方向 / 路由与故障）

```bash
CC_GW_REAL_API_OPT_IN=1 OPENAI_API_KEY='...' OPENAI_BASE_URL='...' \
CC_GW_REAL_MODEL='gpt-6.2-sol' CC_GW_REAL_SURFACE_BUDGET_USD=0.3 \
pnpm smoke:real-api --surface-probe --json
```

在同一个隔离网关里配置 Responses、Chat、聚合三类 provider，并用端点级 `modelRoutes` 绑定别名，单次运行覆盖：

| # | 检查 |
| --- | --- |
| 1–2 | 原生 Responses：非流式 / 流式（`response.completed`） |
| 3–4 | 原生 Chat Completions：非流式 / 流式 |
| 5 | Anthropic 入口 → Chat 上游：请求与 SSE 双向转换 |
| 6 | Chat 入口命中 `openai-responses` 类型的 provider（网关按设计保持 Chat 线协议） |
| 7 | Claude 模型精确别名与 `claude-*` 通配别名 |
| 8 | Responses 原生函数工具：`function_call` 返回 + `function_call_output` 回放 |
| 8b | Anthropic 入口 → Responses 上游工具调用与 `tool_result` 回放（Claude Code 路径） |
| 9 | Chat 表面 `reasoning_effort=high` 的非零 reasoning tokens |
| 10 | 上游错误透传（未知模型 → 404 与错误信息保留） |
| 11 | 聚合 provider 首成员失败 → 次成员接管、后端健康计数、`provider_failover` 事件 |
| 12 | 下游 Key 作用域的 `prompt_cache_key`：A 写/读、B 冷启动、A 再次命中 |
| 13 | 请求日志覆盖两类入口并复算估算费用 |

已知上游约束（`gpt-6.2-sol`）：

- 开启推理时 `/v1/chat/completions` 不接受函数工具，且该模型不接受 `reasoning_effort=none`，因此 Chat 入口无法承载工具调用；工具矩阵走 Responses 与 Anthropic→Responses 两条路径。
- `infer_target_protocol` 有意把 OpenAI 客户端保持在自身线协议内，Chat↔Responses 之间不会做协议转换；检查 6 只验证“Chat 入口可达 Responses 类型 provider”，不代表跨协议转换。
- 若中转不校验 bearer（任意 Key 均可），上游 401 无法真实构造；探针改用未知模型 404 验证错误透传（状态码与 message 保留，OpenAI `code` 会被 Anthropic 错误信封替换）。

## 3. L2：真实 Claude Code 会话

1. 用隔离目录启动网关，避免污染日常数据：

   ```bash
   export CC_GW_HOME="$(mktemp -d)/.cc-gw"
   cc-gw start --foreground   # 另开终端
   ```

2. 在 Web UI 配置官方 OpenAI Provider（Responses 协议）、`gpt-6.2-sol` / `gpt-6.2-astra`，并设置目标模型路由。
3. 在临时 git 仓库中运行 Claude Code：

   ```bash
   export ANTHROPIC_BASE_URL='http://127.0.0.1:4100'
   export ANTHROPIC_AUTH_TOKEN='sk-ccgw-...'
   export ANTHROPIC_MODEL='gpt-6.2-sol'
   claude
   ```

4. 覆盖场景：Read → Edit → Bash 连续工具、并行工具、一次失败命令后的重试、Subagent（如有）、`/compact` 前后继续任务。
5. 记录 Cli/网关版本、Claude Code 版本、实际 reasoning effort、是否 streaming、错误码、任务完成情况。

## 4. L3：长上下文与缓存

- 先跑 8K/32K，再按预算升到 128K/256K；使用固定的合成代码/公开文本，保持 system、tools、消息顺序稳定，不随机重排 schema。
- 冷/热前缀各记录一次：`input`、`output`、cached input、cache write（如有 30m/12h 明细）、reasoning tokens、TTFT、端到端延迟。
- 分别比较直连官方 Responses 与经网关的等价请求；不同客户端 prompt 的差异不能归因于网关。
- 费用按实际生效价格复算；网关估算与官方账单/赠送额度分开记录，不把估算称为账单。
- 若出现提前 compact 或错误路由，保留路由原因（估算类别、阈值、命中原因），并关联 #12。

## 5. 验收报告模板

复制到 Issue 评论或 `docs/` 下的临时报告，只填实际执行过的项。

```markdown
### 环境
- 日期：
- cc-gw commit / version：
- Claude Code 版本：
- OS / 架构：
- 目标模型 / Provider（host）：
- effective reasoning effort / streaming：
- 预算上限与实际估算费用：

### 执行层级
- [ ] L1 opt-in smoke
- [ ] L2 真实 Claude Code 多轮工具
- [ ] L3 长上下文（8K/32K）
- [ ] L3 长上下文（128K/256K）

### L1 结果
- 首轮 stop_reason / tool：
- 次轮 stop_reason / 文本：
- usage（两轮）：
- 失败项与错误码：

### L2 结果
- 工具调用正确率：
- 连续 / 并行 / 重试 / Subagent：
- `/compact` 前后是否可继续：
- 任务是否完成：

### L3 结果
| 场景 | input | output | cached read | cache write 30m/12h | reasoning | TTFT | 延迟 | 估算费用 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 冷启动 |  |  |  |  |  |  |  |  |
| 热前缀 |  |  |  |  |  |  |  |  |
| 128K |  |  |  |  |  |  |  |  |
| 256K |  |  |  |  |  |  |  |  |

### 结论
- 通过 / 部分通过 / 未通过：
- 与官方账单的差异及口径：
- 缺失字段、异常与后续 Issue：
- 未执行项（明确标为待验证）：
```

## 6. 判定规则

- **不重复计费**：cache write total 与 30m/12h 子项不相加；reasoning 是 output 子集，不额外计价。
- **不把未知当 0**：缺失 usage 或模型无价时显示未计价，不用 0 冒充，也不让异常请求抵扣其他请求。
- **缓存结论看实际折扣 token**：不能只看 `cache_hit` 标签；写入成本必须计入净收益。
- **Mock ≠ 真实**：L0 通过不代表 L1–L3 通过；只有实际执行过的项才能打勾。
