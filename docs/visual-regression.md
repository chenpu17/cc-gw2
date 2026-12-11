# 视觉回归基线

本文件说明 cc-gw 控制台的视觉回归覆盖范围、平台分离方式、CI 门禁与基线更新流程。

## 覆盖矩阵

视觉测试位于 `tests/playwright/`，三个 spec：

| spec | 内容 |
| --- | --- |
| `visual.spec.ts` | 空态页面骨架（Dashboard / Models / Providers / Routing / Usage / Access / Logs / Events / Settings / Help / About / Landing） |
| `visual.overlays.spec.ts` | 弹窗与抽屉（API Key、Provider、路由模板等） |
| `visual.data.spec.ts` | 有数据状态：21 个模型、多 Provider、固定流量混合、多日历史 |

Playwright 项目（`playwright.config.ts`）：

| 项目 | 视口 | 语言 | 运行范围 |
| --- | --- | --- | --- |
| `desktop-zh` | 1440×1200 | zh | 全部 spec（含行为套件的唯一一次执行） |
| `desktop-en` | 1440×1200 | en | `visual*.spec.ts` |
| `narrow-zh` | 390×844 | zh | `visual*.spec.ts` |
| `narrow-en` | 390×844 | en | 仅壳层（`visual*.spec.ts` 但不含 `@data`） |

`@data` 套件额外覆盖首屏尺寸 1280×800 与 1440×900（桌面项目），以及 dark 模式（仅 `desktop-zh`，覆盖 `minimal` 族）。所有视觉用例都通过 `visual-helpers.ts` 在每次 `goto` 后钉住 `cc-gw-language`、`cc-gw-theme=light`、`cc-gw-skin=minimal`，因此基线始终渲染默认族，不受本地存储污染。

### 数据态基线

`data-fixtures.ts` 构造完全虚构的环境：Provider 指向 harness 内置 stub 上游，固定流量的 token 数由 prompt marker 决定，不联网、不使用真实凭证。`seedHistoricalTraffic()` 直接向隔离 DB 写入回填日期的 `request_logs`：

- 昨天、3 天前、5 天前有数据，2 天前、4 天前刻意留空（趋势图必须如实显示缺口）；
- 3 天前包含一个未知价格的 legacy 模型，费用列保持 `—`（`unpricedRequests > 0`）；
- 5 天前包含一条 500，保证状态列不是全绿。

时间戳、耗时、端口、id 等易变单元格通过 `data-visual-volatile` mask；布局、状态、费用与 token 列不 mask。`hideVolatileVisualValues()` 不只隐藏文字，还会把字号与行高归零：被 mask 的值仍然占据字形宽度，而宽度本身逐次变化——英文 `toLocaleString()` 的时间戳在 9 点与 11 点分别是 `12/10/2026, 9:29:15 PM` 与 `12/10/2026, 11:22:10 PM`，宽出来的一个字符会把仪表盘观测卡片的 `flex-wrap` 行顶成两行，导致基线隔几小时就失败。mask 样式由 page fixture 通过 `addInitScript` 在每个文档加载时注入，而不是只在调用 `hideVolatileVisualValues()` 时追加——时间戳在页面首次绘制后、截图辅助函数执行前就已经参与布局，晚注入一步仍会保留旧宽度。趋势图的横轴日期同样不稳定：服务端按“今天”聚合，fixture 又按“今天”回填历史，基线隔天就会显示另一组 `MM-DD`（虽然单日变化常常落在 0.2% 容差内而静默通过，但基线会逐渐失真）。因此 `visualTest` 的 page fixture 会拦截 `/api/dashboard/summary` 与 `/api/stats/daily`，把响应里的 `date` 字段整体平移到固定的 `2026-06-15` 锚点，保留相对缺口与窗口内总量，只冻结日历。这个锚点每个页面只取一次本地日期（`localToday()`）并复用到两个拦截器，避免跨午夜时两条响应落在不同的“今天”上。真实环境测得的 latency / TTFT / TPOT 会逐次抖动，而窄屏日志卡片里这些数字与费用共用一个 `flex-wrap` 行，宽度变化会让整行多折一行、改变整页高度，因此 `stabilizeMeasuredMetrics()` 在截图前把它们统一写成固定值（保留原有的“有/无该字段”差异）。`@data usage history spans local days with gaps` 用例单独断言 API 层确实返回多日与缺口，避免只靠截图“看起来对”。

## 平台分离

Chromium 的字体与渲染在不同平台存在像素级差异，用放宽容差掩盖这种差异会让真实 UI 回归漏网。因此基线按平台分文件：

```
{snapshotDir}/{testFileDir}/{testFileName}-snapshots/{arg}-{platform}-{project}.png
```

- `*-darwin-*.png`：开发者 macOS 本地运行；
- `*-linux-*.png`：CI 与 `scripts/visual-linux.sh` 在固定容器内生成。

默认容差保持 `maxDiffPixelRatio = 0.002`（0.2%），不因环境漂移调整。`VISUAL_MAX_DIFF_PIXEL_RATIO` 仅用于漂移探测，不用于提交基线。

## CI 门禁

`.github/workflows/ci.yml` 的 `visual` job 是独立必过门禁：

- 运行在 `mcr.microsoft.com/playwright:v1.58.2-noble`（与项目 Playwright 1.58.2 对应，Linux 渲染环境固定）；
- 构建 Rust release server、Web 控制台与 CLI（harness 通过 Node CLI 启动网关）后运行三个视觉 spec；
- 失败时上传 `visual-diff-<run_id>` artifact（`test-results` + `playwright-report`），包含实际截图、期望截图与 diff。
- Core / Hardening 行为套件仍在 `verify` job 中保留，二者互不替代。

## 更新基线

只有**有意的 UI 变更**才更新基线。先让本地测试因预期变更而失败，再分别更新两套：

```bash
# macOS 本地基线（写入 *-darwin-*）
pnpm test:e2e:web:update-snapshots

# Linux 基线（在固定 amd64 容器内写入 *-linux-*；arm64 Mac 也走 --platform=linux/amd64）
pnpm test:visual:linux:update
```

Linux 脚本会把工作树复制到临时目录（排除 `node_modules`、`target`、`src/web/dist`），在容器内安装依赖、构建并运行视觉 spec，只把 `*-linux-*.png` 拷回仓库。两条更新命令都用 `--update-snapshots=changed`：只重写真正超出容差的快照，不会把亚容差噪点也刷进基线，避免一次 UI 变更带出上百张无关图片的 diff。

`changed` 的盲区：改动像素低于 0.2% 容差时（典型：头部多一个小图标、命令面板页脚一行 10px 提示文字），Playwright 判定「未变化」，**永远不会重写**——测试照样通过，基线却已陈旧。这类改动要用定向 `all` 重写，例如：

```bash
pnpm exec playwright test tests/playwright/visual.overlays.spec.ts --project=desktop-zh --update-snapshots=all
# 容器内：SPECS=tests/playwright/visual.overlays.spec.ts scripts/visual-linux.sh --update-snapshots=all
```

（`-g` 过滤会跳过 overlay spec 的 serial setup，整份 spec 一起跑。）

验证而不更新：

```bash
pnpm test:visual:linux
```

提交前同时确认两套基线都能通过：

```bash
pnpm test:e2e:web:visual
pnpm test:visual:linux
```

### 判定基线是否可靠

- 对比必须相对**已知更好的基线**（例如同一提交连续两次运行，或 CI artifact 中的 expected/actual）；单纯两次运行互相一致不能证明正确。
- 若一次错误更新已污染基线，修复后需删除对应快照文件再重新生成；`--update-snapshots` 在 `changed` 模式下不会自行修正已中毒的基线。
- 新增/改名快照后，检查文件名同时包含平台与项目名，且两套平台文件齐全。
