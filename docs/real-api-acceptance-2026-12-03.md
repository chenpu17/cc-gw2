# 真实 API 验收记录 — 2026-12-03

按 `docs/real-api-acceptance.md` 模板执行。凭证与中转地址均未写入仓库；金额为网关/客户端估算，不是官方账单。

## 环境

- 日期：2026-12-03
- cc-gw commit：`dd358ff` + 本轮 `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE` 改动
- Claude Code：2.1.321
- OS / 架构：macOS darwin arm64
- 目标模型：`gpt-6.2-sol`
- Provider：cc-gw2 OpenAI 原生透传中转（转发官方 GPT-6.2，请求接近原样；host 不入库）
- effective reasoning effort：上游默认（响应显示 `medium`）
- streaming：L1 首轮 stream，次轮 non-stream；Claude Code 全部 stream
- 预算上限：L1 $0.05、缓存探针 $0.2、Claude Code $0.15、推理探针 $0.15

## 执行层级

- [x] L1 opt-in smoke
- [x] L1 缓存写入/命中探针（5K / 32K / 128K）
- [x] L2 真实 Claude Code 多轮工具（程序化 `claude -p`，Read/Edit/Bash）
- [x] L3 长上下文 32K
- [x] L3 长上下文 128K
- [x] 非零 reasoning tokens 路径
- [ ] L3 长上下文 256K
- [ ] `/compact`、Subagent、失败重试专项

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

32K 与 128K 均一次写入、二次全量命中，30m TTL 分项与 total 一致，说明长前缀的缓存路径在同一中转上稳定；未观察到分片退化或部分命中。256K 未执行（成本与预算上限）。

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

## 推理 token 探针结果

单次困难推理请求（`thinking.budget_tokens=12000` → `high`）：

| input | output | reasoning | 延迟 | 估算费用 |
| ---: | ---: | ---: | ---: | ---: |
| 70 | 825 | 435 | 13146 ms | $0.00839 |

- 网关正确提取并记录非零 `reasoning_tokens`；thinking budget → effort 的映射与响应文本均正常。
- 直接对同一中转发 `reasoning.effort=high` 也返回非零（445/813），两条路径一致。

## 未验证 / 风险

- 未直连官方 `api.openai.com`；中转为 cc-gw2 OpenAI 透传，请求接近原样，但仍多一跳，官方端点复测仍需执行。
- 128K 已通过探针，256K、`/compact`、Subagent、失败重试专项未执行。
- 费用为估算；未与官方账单/额度对账。
- 第三方中转的 `developer` 支持需按 provider 确认，默认仍保持顶层 instructions。
- `prompt_cache_key` 的网关实现已验证，但只在当前中转 + `gpt-6.2-sol` 上复测；其他上游是否接受仍由 provider 开关控制。

## 结论

L1、L2（程序化 Claude Code）与 L3 的 32K/128K 长上下文缓存通过；缓存写/读与 TTL 分项在真实 usage 下被网关正确记录；Phase A 的缓存收益在中转 A/B 上可见；Phase B 已实现 opt-in、按作用域派生且跨重启稳定的 `prompt_cache_key`，并在真实中转上完成冷/热复验；非零 reasoning tokens 路径已验证。256K、`/compact`、Subagent、失败重试与官方账单对账仍待执行，#8 保持开启。
