# 真实 API 验收记录 — 2026-12-03

按 `docs/real-api-acceptance.md` 模板执行。凭证与中转地址均未写入仓库；金额为网关/客户端估算，不是官方账单。

## 证据口径与 #8 关闭说明

#8 于 2026-12-03 关闭。关闭依据是**本报告全部章节已完成的中转层验收**，不是官方直连或账单对账。为避免把“关闭”误读为“所有层级均已验证”，先明确边界：

| 维度 | 本报告实际覆盖 | 状态 |
| --- | --- | --- |
| 网络路径 | 第三方中转（cc-gw2 OpenAI 原生透传，请求接近原样到达官方上游；中转 host 不入库） | 已验证 |
| 官方直连 `api.openai.com` | 未执行（无可用官方 Key/额度记录，未编造数据） | **未验证，deferred** |
| 模型 | `gpt-6.2-sol` | 已验证 |
| 模型 | `gpt-6.2-astra` | **未执行**（本轮无可用额度） |
| 长上下文 | 实测接受 240K（240021 input） | 已验证 |
| “256K 档” | 240K 是实际输入规模，不是精确 256K；未执行 256K | **未验证口径**，仅可表述为“240K 通过” |
| 费用 | 网关/客户端按公开价目估算 | 估算，已验证计算路径 |
| 官方账单/额度对账 | 未执行 | **未验证，deferred** |
| 真实 Claude Code | 程序化 `claude -p`（隔离仓库、真实工具往返） | 已验证 |
| Mock / 本地 stub | Rust 单测、Playwright stub 上游、CI `pnpm smoke:real-api --self-test` | 非真实付费 API，不能替代本报告 |

原始数据：会话使用第三方中转发出的 19 次表面矩阵请求、缓存/长上下文探针与 Claude Code 会话均为真实付费调用；本仓库 CI 中的 self-test 与 E2E 均为本地 stub，不产生真实流量。报告中所有“通过”仅指上表“已验证”行。

## 环境

- 日期：2026-12-03
- cc-gw commit：`dd358ff` + 本轮 `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE` 改动
- Claude Code：2.1.321
- OS / 架构：macOS darwin arm64
- 目标模型：`gpt-6.2-sol`
- Provider：cc-gw2 OpenAI 原生透传中转（转发官方 GPT-6.2，请求接近原样；host 不入库）
- effective reasoning effort：上游默认（响应显示 `medium`）
- streaming：L1 首轮 stream，次轮 non-stream；Claude Code 全部 stream
- 预算上限：L1 $0.05、缓存探针 $0.2、Claude Code $0.15、推理探针 $0.15、`/compact` $0.8、Subagent $0.4、失败重试 $0.3、表面矩阵 $0.3

## 执行层级

- [x] L1 opt-in smoke
- [x] L1 缓存写入/命中探针（5K / 32K / 128K）
- [x] L2 真实 Claude Code 多轮工具（程序化 `claude -p`，Read/Edit/Bash）
- [x] L3 长上下文 32K
- [x] L3 长上下文 128K
- [x] L3 长上下文 240K（实测输入规模；256K 未执行）
- [ ] 官方直连 `api.openai.com`（deferred）
- [ ] `gpt-6.2-astra` 小额验证（deferred）
- [ ] 官方账单/额度对账（deferred）
- [x] 非零 reasoning tokens 路径
- [x] `/compact`、Subagent、失败重试专项
- [x] 表面矩阵（全入口 / 转换方向 / 路由与故障）

## L1 结果

- 首轮：`stop_reason=tool_use`，强制工具 `get_time` 正常返回
- 次轮：`stop_reason=end_turn`，文本含 `DONE`
- usage：
  - 首轮 `input=96, output=18`
  - 次轮 `input=148, output=5`
- 估算费用：$0.000718（上限 $0.05）

## 缓存探针结果

两次相同长前缀（约 5K tokens），`CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1`：

| 顺序 | input | cache read | cache write | write 30m | write 12h | output |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 第 1 次 | 5021 | 0 | 5018 | 5018 | 0 | 5 |
| 第 2 次 | 5021 | 5018 | 0 | 0 | 0 | 5 |

- 网关日志正确记录 write total 与 30m 分项，第二次命中 read；未把 total 与子项相加。
- 估算费用：$0.0106498（非账单）。

前缀增长（同一中转、同一探针，仅 `CC_GW_REAL_CACHE_FILLER_REPEATS` 不同）：

| 前缀规模 | repeat | input | 第 1 次 write | 第 1 次 read | 第 2 次 read | 估算费用 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ~5K | 500 | 5021 | 5018（30m） | 0 | 5018 | $0.0106498 |
| ~32K | 3000 | 30021 | 30018（30m） | 0 | 30018 | $0.0631498 |
| ~128K | 12000 | 120021 | 120018（30m） | 0 | 120018 | $0.2521498 |
| ~240K | 24000 | 240021 | 240018（30m） | 0 | 240018 | $0.5041498 |

32K、128K 与 240K 均一次写入、二次全量命中，30m TTL 分项与 total 一致，说明长前缀的缓存路径在同一中转上稳定；未观察到分片退化或部分命中。240K 是本次实测的输入规模（240021 input），不等同于精确 256K 档；256K 未执行（成本与模型上下文边界），报告中不再表述为“256K 已覆盖”。

注意：Claude Code 2.1.321 对 `gpt-6.2-sol` 的本地模型元数据仍是 `contextWindow: 200000`，客户端会按 200K 触发自动压缩；而上游经网关实际接受 240K 输入。该差异属于客户端估算/元数据，不影响网关透传。

对照（同一中转、直连 Responses，不经网关）：

| system 位置 | input | cache write | cache read |
| --- | ---: | ---: | ---: |
| `input` 首项 `developer` message | 12020 | 12017（30m） | 第二次 12017 |
| 顶层 `instructions` | 5020 | 0 | 0 |

这组 A/B 支持 #10 Phase A 的判断：GPT-6.2 下顶层 instructions 不进入可缓存前缀。中转是 cc-gw2 的 OpenAI 原生透传模式，请求基本原样到达官方上游，因此该结果可视为官方缓存行为的有效证据；但本网关仍按“第三方基址”默认保持 instructions，需显式 `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1` 才能验证/启用新策略。

### Phase B 缓存字段探测

在同一中转上逐字段探测，用于确认哪些请求侧控制可以安全透传/实现（不记录 Key）：

| 字段 | 结果 | 说明 |
| --- | --- | --- |
| `prompt_cache_key` | 接受并回显 | 可稳定透传；不同 key 隔离缓存 |
| `prompt_cache_retention` | 仅接受 `in_memory` / `24h` | `gpt-6.2-sol` 拒绝 `in_memory`（仅兼容 24h 扩展缓存） |
| `prompt_cache_breakpoint` | 拒绝 | unknown field |
| `prompt_cache_options` | 拒绝 | unknown field |
| 消息内容中的 `cache_control` | 拒绝 | unknown field |

`prompt_cache_key` 隔离验证（~5K 前缀）：

| 请求 | key | 行为 |
| --- | --- | --- |
| 1 | K1 | write 5014 |
| 2 | K1 | read 5014（命中） |
| 3 | K2 | write 5014（未命中 K1） |
| 4 | 无 key | write 5014（未命中 K1/K2） |
| 5 | K1 | read 5014（再次命中） |

结论：#10 Phase B 只应基于已验证的 `prompt_cache_key` 做稳定、可选（opt-in）、按作用域派生的实现；不实现 `prompt_cache_breakpoint`、内容 `cache_control`、`prompt_cache_options`。30m/12h 是 usage 上报的写入分项，不是请求侧可任意选择的重试参数，`prompt_cache_retention` 还受模型限制，因此不做 30m/12h 的请求侧映射。

### Phase B 实现与真实复验

- Provider 新增 `promptCacheKeyEnabled`（默认关闭，Web 高级选项可开）。
- 仅对 Responses 目标注入；客户端自带 `prompt_cache_key` 时不覆盖。
- 键格式 `ccgw-` + 32 位 SHA-256：scope 绑定下游 API Key id、provider、模型、目标协议、有效上游凭证指纹与 base URL，不含明文。
- 自检（本地假上游）：默认配置不注入；开启后两次请求都携带同一个格式正确的键。

真实复验（同一中转，5K 前缀，`CC_GW_REAL_PROMPT_CACHE_KEY=1`）：

| 运行 | 请求 | cache read | cache write | 说明 |
| --- | --- | ---: | ---: | --- |
| 第 1 次 | 1 / 2 | 5018 / 0 | 0 / 5018 | 首次请求命中旧缓存（同 scope），第二次重新写入 |
| 第 2 次 | 1 / 2 | 5018 / 5018 | 0 / 0 | 全新网关进程，两次都直接命中：键跨重启稳定 |

第 2 次估算费用 $0.0011156（几乎全部为缓存读取）。这直接证明派生键在网关重启后保持一致，且上游接受该字段。

## Claude Code E2E 结果

- 隔离临时仓库：`calc.py` 故意写错（`a - b`），`test_calc.py` 断言 `add(2,3)==5`
- 启动方式：`claude -p --bare --permission-mode acceptEdits`，仅允许 `Read,Edit,Bash(python3 *)`，隔离 `CLAUDE_CONFIG_DIR`
- 轮次：4
- 结果：`DONE`；`calc.py` 已改为 `a + b`；本地 `python3 test_calc.py` 输出 `PASS`
- 客户端报告费用：$0.018432
- 网关 4 次请求均 HTTP 200、stream，延迟 875 / 1530 / 1781 / 1877 ms

| 请求 | input | output | cache read | cache write | reasoning |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 1062 | 5 | 0 | 0 | 0 |
| 2 | 1020 | 30 | 0 | 0 | 0 |
| 3 | 851 | 83 | 0 | 0 | 0 |
| 4 | 760 | 65 | 0 | 0 | 0 |

短前缀未达到缓存条件，因此本轮 cache 为 0；工具链路、stream、usage 与费用字段均正常。reasoning 为 0 是上游实际返回，未伪造。

### `/compact`、Subagent、失败重试专项

三个探针均使用同一中转、同一模型与隔离临时仓库；客户端只拿到本地 wildcard key。

**`/compact`（三段：种子 → `/compact` → 追问）**

一次性 `-p` 的工具循环内不会触发自动压缩，`--autocompact` 在打印模式下也只设置阈值。探针先建立 >100K 的持久会话，再 `--resume` 执行 `/compact`，最后 `--resume` 追问：

| 阶段 | input | output | cache read | cache write | reasoning | 延迟 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 种子轮（写入 ORANGE-42） | 120133 | 5 | 120026 | 0 | 0 | 1820 ms |
| `/compact` 摘要 | 121430 | 876 | 120026 | 1297（30m） | 245 | 13776 ms |
| 压缩后追问 | 1051 | 8 | 0 | 0 | 0 | 989 ms |

- 压缩后仍正确回答 `ORANGE-42`，最后一段上下文从 ~120K 降到 1051，说明摘要替换了原始历史。
- 种子轮已 cache read 120026：相同填充前缀在前几轮探针中已被上游自动缓存（本轮未开 `promptCacheKeyEnabled`），不是网关伪造。
- 客户端报告费用 $0.1019；网关 3 次请求全部 HTTP 200。

**Subagent（Agent 工具）**

`--bare`（`CLAUDE_CODE_SIMPLE=1`）会把内置工具池限制为 Bash/Edit/Read，`Agent` 不在模型工具列表中，因此模型无法发起子代理（表现为 `subagent_stats.spawned=0` 且 `permission_denials=[]`）。改用 `--safe-mode` 保留内置工具后通过：

| 请求顺序 | input | output | cache write | reasoning |
| --- | ---: | ---: | ---: | ---: |
| 父代理首轮 | 7072 | 47 | 6279 | 0 |
| 子代理 | 4626 | 36 | 4041 | 29 |
| 父代理汇总 | 7310 | 5 | 238 | 0 |

- 最终回答 `391`（17×23），客户端报告费用 $0.0645。
- 说明：Claude Code 2.1.321 模型侧工具名为 `Agent`（`Task` 为兼容别名），客户端 `permission_denials` 仍可能显示旧名。

**失败重试**

`flaky.py` 首次执行返回非零并写标记，第二次成功；模型看到失败的工具结果后重试：

| 请求顺序 | input | output |
| --- | ---: | ---: |
| 首轮（调用工具） | 856 | 9 |
| 失败后重试 | 812 | 28 |
| 汇总 | 764 | 28 |

- 最终回答 `FLAKY-OK`，本地 `flag.txt` 存在，客户端报告费用 $0.0110。
- 该场景覆盖客户端对失败工具结果的重试闭环，不是网关上游故障切换。


## 表面矩阵结果

同一隔离网关 + 同一中转 + `gpt-6.2-sol`，一次运行 19 次请求，估算费用 $0.099848（上限 $0.3）。

| 检查 | 结果 |
| --- | --- |
| Responses 非流式 / 流式 | 文本与 `response.completed` 正常；usage 可读 |
| Chat 非流式 / 流式 | 文本与 `[DONE]` 正常 |
| Anthropic → Chat 流式 | `stop_reason=end_turn`，跨协议 SSE 文本正常 |
| Chat 入口命中 `openai-responses` provider | 200；网关按设计保持 Chat 线协议 |
| Claude 精确 / 通配别名 | 均命中并返回预期文本 |
| Responses 原生工具 | `get_time` `function_call` + `function_call_output` 回放通过 |
| Anthropic → Responses 工具 | `tool_use` 返回，`tool_result` 回放通过（Claude Code 路径） |
| Chat reasoning | `reasoning_tokens=512`（非零） |
| 上游错误透传 | 未知模型返回 404，message 保留；OpenAI `code` 被替换为 Anthropic 错误信封 |
| 聚合降级 | 首成员 404 → 次成员接管，`backendFailures=1`，`provider_failover` 事件 1 条 |
| 请求日志 | 覆盖 `anthropic` 与 `openai` 两类入口，共 19 条 |

`prompt_cache_key` 下游 Key 作用域（同一 ~5K 前缀）：

| 请求 | Key | input | cache read | cache write |
| --- | --- | ---: | ---: | ---: |
| A1 | A | 5034 | 0 | 5031 |
| A2 | A | 5034 | 5031 | 0 |
| B1 | B | 5034 | 0 | 5031 |
| A3 | A | 5034 | 5031 | 0 |

A 键写后读命中；B 键独立冷启动；切回 A 再次命中，说明派生键按下游 Key 正确隔离。

已知上游约束：`gpt-6.2-sol` 在开启推理时拒绝 `/v1/chat/completions` 的函数工具，也不接受 `reasoning_effort=none`，因此工具调用只能走 Responses 或 Anthropic→Responses；网关的 `infer_target_protocol` 有意不在 Chat 与 Responses 之间做协议转换。另外该中转不校验 bearer（任意 Key 均被接受），无法构造真实 401，错误透传改用未知模型 404 验证。

## 推理 token 探针结果

单次困难推理请求（`thinking.budget_tokens=12000` → `high`）：

| input | output | reasoning | 延迟 | 估算费用 |
| ---: | ---: | ---: | ---: | ---: |
| 70 | 825 | 435 | 13146 ms | $0.00839 |

- 网关正确提取并记录非零 `reasoning_tokens`；thinking budget → effort 的映射与响应文本均正常。
- 直接对同一中转发 `reasoning.effort=high` 也返回非零（445/813），两条路径一致。

## 未验证 / 风险

- 官方直连 `api.openai.com` 未执行：本轮只验证中转路径。中转为 cc-gw2 OpenAI 透传，请求接近原样，但仍多一跳；官方端点复测仍待执行（deferred，未用替代数据冒充）。
- `gpt-6.2-astra` 未执行（本轮无可用额度）；所有结论仅对 `gpt-6.2-sol` 成立。
- 256K 未执行；240K 是实测输入规模，不是“精确 256K”证据。
- 费用为网关/客户端估算；未与官方账单/额度对账，估算误差未量化。
- 240K、`/compact`、Subagent 与失败重试已通过；网关侧上游故障切换（聚合 provider + cooldown/健康计数/`provider_failover` 事件）已在真实上游演练，通过未知模型 404 触发首成员失败。真实 401 无法在该中转构造（不校验 bearer），由 Rust/Playwright 覆盖。
- 第三方中转的 `developer` 支持需按 provider 确认，默认仍保持顶层 instructions。
- `prompt_cache_key` 的网关实现已验证，但只在当前中转 + `gpt-6.2-sol` 上复测；其他上游是否接受仍由 provider 开关控制。
- CI 中的 `pnpm smoke:real-api --self-test`、Rust 单测与 Playwright stub 上游均为本地 mock，不产生真实流量，不能替代本报告。

## 结论

L1、L2（程序化 Claude Code）与 L3 的 32K/128K/240K 长上下文缓存在中转路径上通过；缓存写/读与 TTL 分项在真实 usage 下被网关正确记录；Phase A 的缓存收益在中转 A/B 上可见；Phase B 已实现 opt-in、按作用域派生且跨重启稳定的 `prompt_cache_key`，并在真实中转上完成冷/热复验；非零 reasoning tokens、`/compact`（压缩后保留关键信息并显著缩小上下文）、Subagent（父→子→父、`Agent` 工具）与失败工具结果重试均已通过。表面矩阵进一步覆盖两类入口的原生/流式、Anthropic→Chat 与 Anthropic→Responses 转换、精确/通配路由、Responses 与 Anthropic 工具回放、Chat reasoning、上游错误透传、聚合降级（健康计数与事件）以及下游 Key 作用域缓存隔离。

#8 的关闭口径：以上中转层证据足以关闭其“多轮工具、长上下文、缓存与 Token 计费”主体验收；官方直连、Astra、256K 与官方账单对账明确记为 deferred / 未验证，不再以“#8 已关闭”代表这些层级已完成。后续若执行，应补充官方直连的小额 opt-in 记录与账单对账，不重复本报告已有测试。
