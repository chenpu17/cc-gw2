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
- 预算上限：L1 $0.05、缓存探针 $0.2、Claude Code $0.15

## 执行层级

- [x] L1 opt-in smoke
- [x] L1 缓存写入/命中探针
- [x] L2 真实 Claude Code 多轮工具（程序化 `claude -p`，Read/Edit/Bash）
- [ ] L3 长上下文 8K/32K
- [ ] L3 长上下文 128K/256K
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

对照（同一中转、直连 Responses，不经网关）：

| system 位置 | input | cache write | cache read |
| --- | ---: | ---: | ---: |
| `input` 首项 `developer` message | 12020 | 12017（30m） | 第二次 12017 |
| 顶层 `instructions` | 5020 | 0 | 0 |

这组 A/B 支持 #10 Phase A 的判断：GPT-6.2 下顶层 instructions 不进入可缓存前缀。中转是 cc-gw2 的 OpenAI 原生透传模式，请求基本原样到达官方上游，因此该结果可视为官方缓存行为的有效证据；但本网关仍按“第三方基址”默认保持 instructions，需显式 `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE=1` 才能验证/启用新策略。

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

## 未验证 / 风险

- 未直连官方 `api.openai.com`；中转为 cc-gw2 OpenAI 透传，请求接近原样，但仍多一跳，官方端点复测仍需执行。
- 未跑 128K/256K、`/compact`、Subagent、失败重试专项。
- reasoning tokens 本轮为 0；未构造长推理任务验证非零路径。
- 费用为估算；未与官方账单/额度对账。
- 第三方中转的 `developer` 支持需按 provider 确认，默认仍保持顶层 instructions。

## 结论

L1 与 L2（程序化 Claude Code）通过；缓存写/读与 TTL 分项在真实 usage 下被网关正确记录；Phase A 的缓存收益在中转 A/B 上可见。L3 与官方账单对账仍待执行，#8 保持开启。
