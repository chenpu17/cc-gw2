import { expect, test } from '@playwright/test'
import { createGatewayHarness } from './harness'

const harness = createGatewayHarness()
// Adds `stub-model-failing` (always 500) to the stub provider plus an `agg`
// aggregate provider whose `agg-model` chains the failing member and the
// healthy one — enough to exercise virtual-model rows and member references.
const aggregateHarness = createGatewayHarness({ aggregate: true })

test.beforeAll(async () => {
  await harness.start()
  await aggregateHarness.start()
})

test.afterAll(async () => {
  await aggregateHarness.stop()
  await harness.stop()
})

test('models catalog lists configured models and jumps to their requests', async ({ page }) => {
  await page.goto(`${harness.baseUrl()}/ui/models`)
  await expect(page.getByRole('heading', { name: '模型', level: 1 })).toBeVisible()
  await expect(page.getByTestId('workspace-tabs')).toBeVisible()
  await expect(page.getByTestId('workspace-tab-models')).toHaveAttribute('aria-selected', 'true')

  const row = page.getByTestId('model-row-stub:stub-model')
  await expect(row).toBeVisible()
  await expect(row).toContainText('Stub Model')
  await expect(row).toContainText('Stub Provider')
  // No sampled traffic yet: say so instead of inventing a status.
  await expect(row.getByTestId('model-status-unsampled')).toBeVisible()

  await row.click()
  const detail = page.getByTestId('models-detail')
  await expect(detail).toBeVisible()
  await expect(detail.getByTestId('model-detail-connection')).toContainText('Stub Provider')
  await expect(detail.getByTestId('model-detail-configuration')).toBeVisible()
  // The endpoint defaults forward to `stub-model`, so it has routing references.
  await expect(detail.getByTestId('model-detail-references')).toContainText('stub-model')
  await expect(detail.getByTestId('model-detail-performance')).toBeVisible()

  await detail.getByRole('link', { name: '查看匹配请求' }).click()
  await expect(page).toHaveURL(/\/ui\/logs\?provider=stub&model=stub-model$/)
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  await expect(page.getByText('模型 ID: stub-model')).toBeVisible()
  // Scope is now in the address, so a reload keeps the same filtered list.
  await page.reload()
  await expect(page.getByText('提供商: Stub Provider')).toBeVisible()
  await expect(page.getByText('模型 ID: stub-model')).toBeVisible()
})

test('models deep link selects the row and keeps a shareable address', async ({ page }) => {
  const modelsUrl = `${harness.baseUrl()}/ui/models`
  // Land on the catalog first so the deep link has a real predecessor entry.
  await page.goto(modelsUrl)
  await page.goto(`${modelsUrl}?provider=stub&model=stub-model`)
  await expect(page).toHaveURL(/\/ui\/models\?provider=stub&model=stub-model$/)
  await expect(page.getByTestId('model-row-stub:stub-model')).toHaveAttribute(
    'aria-current',
    'true'
  )
  await expect(page.getByTestId('models-detail')).toContainText('stub-model')

  // Closing the panel drops the params, so the next reload does not resurrect
  // the panel the user just dismissed.
  await page.getByRole('button', { name: '关闭详情' }).click()
  await expect(page.getByTestId('models-detail')).toHaveCount(0)
  await expect(page).toHaveURL(/\/ui\/models$/)

  // The deep link was replaced, not stacked: going back leaves the catalog
  // instead of reopening the panel the user just dismissed.
  await page.goBack()
  await expect(page).toHaveURL(modelsUrl)
  await expect(page.getByTestId('models-detail')).toHaveCount(0)
  await page.reload()
  await expect(page.getByTestId('models-detail')).toHaveCount(0)
})

test('closing a row-opened detail survives a forward revisit', async ({ page }) => {
  const baseUrl = harness.baseUrl()
  // Start somewhere else so the final Back press has a real destination.
  await page.goto(`${baseUrl}/ui/usage`)
  await page.goto(`${baseUrl}/ui/models`)
  await page.getByTestId('model-row-stub:stub-model').click()
  await expect(page.getByTestId('models-detail')).toBeVisible()
  await page.getByRole('button', { name: '关闭详情' }).click()
  await expect(page.getByTestId('models-detail')).toHaveCount(0)

  // Revisit the pushed entry via Forward: closing it must step back again
  // instead of rewriting it (which leaves a no-op Back on a duplicate URL).
  await page.goForward()
  await expect(page.getByTestId('models-detail')).toBeVisible()
  await page.getByRole('button', { name: '关闭详情' }).click()
  await expect(page.getByTestId('models-detail')).toHaveCount(0)
  await page.goBack()
  await expect(page).toHaveURL(/\/ui\/usage$/)
})

test('models deep link to a missing model explains itself and clears cleanly', async ({
  page
}) => {
  await page.goto(`${harness.baseUrl()}/ui/models?provider=stub&model=no-such-model`)
  await expect(page.getByTestId('models-detail')).toHaveCount(0)
  await expect(page.getByText('地址中的模型已不存在。')).toBeVisible()

  await page.getByRole('button', { name: '查看模型目录' }).click()
  await expect(page).toHaveURL(/\/ui\/models$/)
  await expect(page.getByText('地址中的模型已不存在。')).toHaveCount(0)
  await expect(page.getByTestId('model-row-stub:stub-model')).toBeVisible()
})

test('desktop catalog owns the full width until a row is selected', async ({ page }) => {
  for (const width of [1280, 1440, 1920]) {
    await page.setViewportSize({ width, height: 900 })
    await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)
    await expect(page.getByTestId('models-table')).toBeVisible()
    await expect(page.getByTestId('models-workspace-grid')).toHaveAttribute(
      'data-detail-open',
      'false'
    )
    await expect(page.getByTestId('models-detail')).toHaveCount(0)

    const overflow = await page.getByTestId('models-table').evaluate((table) => {
      const container = table.parentElement as HTMLElement
      return container.scrollWidth - container.clientWidth
    })
    expect(overflow, `catalog overflows at ${width}px`).toBeLessThanOrEqual(1)
    await expect(page.getByRole('columnheader', { name: '成本' })).toBeInViewport()
  }

  await page.getByTestId('model-row-agg:agg-model').click()
  await expect(page.getByTestId('models-detail-column')).toHaveCount(1)
  await expect(page.getByTestId('models-detail')).toBeVisible()
  await page.getByRole('button', { name: '关闭详情' }).click()
  await expect(page.getByTestId('models-detail-column')).toHaveCount(0)
  await expect(page.getByRole('columnheader', { name: '成本' })).toBeInViewport()
})

test('an open detail panel never squeezes the catalog on smaller desktops', async ({ page }) => {
  // 1280/1440 cannot hold a readable table plus a 360px panel side by side.
  // There the detail opens as a right-hand drawer and only shares the row at
  // 2xl; either way the catalog must keep its columns and not scroll sideways.
  for (const width of [1280, 1440, 1920]) {
    await page.setViewportSize({ width, height: 900 })
    await page.goto(`${aggregateHarness.baseUrl()}/ui/models?provider=agg&model=agg-model`)
    await expect(page.getByTestId('models-detail')).toBeVisible()
    await expect(page.getByTestId('models-workspace-grid')).toHaveAttribute(
      'data-detail-open',
      'true'
    )

    const overflow = await page.getByTestId('models-table').evaluate((table) => {
      const container = table.parentElement as HTMLElement
      return container.scrollWidth - container.clientWidth
    })
    expect(overflow, `catalog overflows with detail open at ${width}px`).toBeLessThanOrEqual(1)
    for (const name of ['平均 TTFT', '平均 TPOT', '成本']) {
      await expect(page.getByRole('columnheader', { name })).toBeInViewport()
    }
  }
})

test('desktop navigation rail collapses on demand and remembers the choice', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${harness.baseUrl()}/ui/models`)
  const sidebar = page.getByTestId('app-sidebar')
  await expect(sidebar).toHaveAttribute('data-collapsed', 'false')

  await page.getByTestId('nav-collapse-toggle').click()
  await expect(sidebar).toHaveAttribute('data-collapsed', 'true')
  await expect(sidebar).toHaveCSS('width', '56px')

  await page.reload()
  await expect(sidebar).toHaveAttribute('data-collapsed', 'true')
  await page.getByTestId('nav-collapse-toggle').click()
  await expect(sidebar).toHaveAttribute('data-collapsed', 'false')
})

test('models filters narrow the catalog and can be cleared', async ({ page }) => {
  await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)
  await expect(page.getByTestId('model-row-agg:agg-model')).toBeVisible()
  await expect(page.getByTestId('models-result-count')).toContainText('3 个结果')

  const search = page.getByTestId('models-search')
  await search.fill('agg-model')
  await expect(page.getByTestId('models-result-count')).toContainText('1 个结果')
  await expect(page.getByTestId('model-row-agg:agg-model')).toBeVisible()
  await expect(page.getByTestId('model-row-stub:stub-model')).toHaveCount(0)

  await search.fill('no-such-model')
  await expect(page.getByTestId('models-result-count')).toContainText('0 个结果')
  await expect(page.getByText('当前筛选条件下没有模型。')).toBeVisible()

  await page.getByRole('button', { name: '清除筛选' }).click()
  await expect(search).toHaveValue('')
  await expect(page.getByTestId('models-result-count')).toContainText('3 个结果')
})

test('narrow screens scroll the catalog instead of crushing columns', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)
  await expect(page.getByRole('heading', { name: '模型', level: 1 })).toBeVisible()

  // The empty detail panel is a desktop hint; it must not occupy the viewport.
  await expect(page.getByTestId('models-detail')).toBeHidden()

  const table = page.getByTestId('models-table')
  const metrics = await table.evaluate((element) => {
    const container = element.parentElement as HTMLElement
    const header = element.querySelector('thead') as HTMLElement | null
    return {
      scrollWidth: container.scrollWidth,
      clientWidth: container.clientWidth,
      headerHeight: header?.getBoundingClientRect().height ?? 0
    }
  })
  // A minimum table width turns compression into explicit horizontal scroll...
  expect(metrics.scrollWidth).toBeGreaterThan(metrics.clientWidth)
  // ...and the header stays a single 36px row (no per-character wrapping).
  expect(metrics.headerHeight).toBeLessThan(48)

  // The model column is pinned while the rest scrolls.
  const container = table.locator('..')
  await container.evaluate((element) => {
    element.scrollLeft = 320
  })
  const firstCell = page.getByTestId('model-row-agg:agg-model').locator('td').first()
  const cellBox = await firstCell.boundingBox()
  expect(cellBox).not.toBeNull()
  expect(cellBox!.x).toBeLessThan(60)

  // The bottom tab bar points at the workspace it is actually showing.
  const primaryNav = page.getByRole('navigation', { name: '主导航' })
  await expect(primaryNav.getByRole('link', { name: '模型' })).toHaveAttribute(
    'aria-current',
    'page'
  )

  // Selecting a row still reveals the detail below the list.
  await page.getByTestId('model-row-agg:agg-model').locator('td').first().click()
  await expect(page.getByTestId('models-detail')).toBeVisible()
})

test('narrow filters collapse behind a toggle with an active count', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)

  const toggle = page.getByTestId('models-filter-toggle')
  const conditions = page.getByTestId('models-filter-conditions')
  await expect(toggle).toBeVisible()
  // Search stays on screen; the three selects start hidden so they don't take
  // the catalog's first screen.
  await expect(page.getByTestId('models-search')).toBeVisible()
  await expect(conditions).toBeHidden()

  // Touch target for the primary filter control.
  const toggleBox = await toggle.boundingBox()
  expect(toggleBox).not.toBeNull()
  expect(toggleBox!.height).toBeGreaterThanOrEqual(44)

  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await expect(conditions).toBeVisible()

  await page.getByRole('combobox', { name: '提供商' }).click()
  await page.getByRole('option', { name: 'Stub Provider' }).click()
  await expect(page.getByTestId('models-result-count')).toContainText('2 个结果')
  // The toggle carries the number of hidden conditions still in effect.
  await expect(toggle.getByText('1', { exact: true })).toBeVisible()

  await toggle.click()
  await expect(conditions).toBeHidden()
  await expect(page.getByTestId('models-result-count')).toContainText('2 个结果')

  await page.getByRole('button', { name: '清除筛选' }).click()
  await expect(page.getByTestId('models-result-count')).toContainText('3 个结果')
  await expect(toggle.getByText('1', { exact: true })).toHaveCount(0)
})

test('catalog never wraps per character and never overflows the document', async ({ page }) => {
  for (const width of [320, 390, 768, 1024, 1280, 1440]) {
    await page.setViewportSize({ width, height: 900 })
    await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)
    await expect(page.getByRole('heading', { name: '模型', level: 1 })).toBeVisible()
    await expect(page.getByTestId('models-table')).toBeVisible()

    const metrics = await page.evaluate(() => {
      const scroll = document.querySelector('[data-testid="app-scroll"]') as HTMLElement
      const table = document.querySelector('[data-testid="models-table"]') as HTMLElement
      const header = table.querySelector('thead') as HTMLElement
      return {
        scrollOverflow: scroll.scrollWidth - scroll.clientWidth,
        headerHeight: header.getBoundingClientRect().height
      }
    })
    // The table itself scrolls horizontally when needed; the page must not.
    expect(metrics.scrollOverflow, `page overflows at ${width}px`).toBeLessThanOrEqual(1)
    // A single header row — no per-character wrapping of status/protocol text.
    expect(metrics.headerHeight, `header wrapped at ${width}px`).toBeLessThan(48)
  }
})

test('providers stay reachable from the shared tab strip and via deep link', async ({ page }) => {
  await page.goto(`${harness.baseUrl()}/ui/models`)
  await page.getByTestId('workspace-tab-providers').click()
  await expect(page).toHaveURL(/\/ui\/providers$/)
  await expect(page.getByRole('heading', { name: '提供商', level: 1 })).toBeVisible()
  await expect(page.getByTestId('workspace-tab-providers')).toHaveAttribute('aria-selected', 'true')

  // `/providers?provider=<id>` is a one-shot selection from the models page.
  await page.goto(`${harness.baseUrl()}/ui/providers?provider=stub`)
  await expect(page).toHaveURL(/\/ui\/providers$/)
  await expect(page.getByTestId('provider-detail-panel')).toContainText('Stub Provider')
})

test('aggregate models show their member chain and reverse references', async ({ page }) => {
  await page.goto(`${aggregateHarness.baseUrl()}/ui/models`)
  const aggRow = page.getByTestId('model-row-agg:agg-model')
  await expect(aggRow.getByText('聚合', { exact: true })).toBeVisible()
  await expect(aggRow.getByTestId('model-status-unsampled')).toBeVisible()

  await aggRow.click()
  const detail = page.getByTestId('models-detail')
  const connection = detail.getByTestId('model-detail-connection')
  await expect(connection).toContainText('成员链')
  await expect(connection).toContainText('stub-model-failing')
  await expect(connection).toContainText('stub-model')
  // Aggregates do not connect to an upstream directly and carry no metrics.
  await expect(detail.getByTestId('model-detail-configuration')).toContainText(
    '聚合模型不直接连接上游'
  )
  await expect(detail.getByTestId('model-detail-performance')).toContainText(
    '流量记在成员后端'
  )

  // Selecting a backend member surfaces a reverse link to the virtual model.
  await page.getByTestId('model-row-stub:stub-model-failing').click()
  const references = page.getByTestId('model-detail-references')
  const membership = references.getByRole('link', { name: /作为聚合模型 agg-model 的成员/ })
  await expect(membership).toBeVisible()
  await membership.click()

  await expect(page).toHaveURL(/\/ui\/models\?provider=agg&model=agg-model$/)
  await expect(page.getByTestId('model-row-agg:agg-model')).toHaveAttribute('aria-current', 'true')
  await expect(page.getByTestId('models-detail')).toContainText('agg-model')
})

test('narrow routing puts editable rules before the read-only topology', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`${harness.baseUrl()}/ui/routing`)
  const rules = page.getByTestId('routing-rules-card')
  const topology = page.getByTestId('routing-topology')
  await expect(rules).toBeVisible()
  await expect(topology).toBeVisible()

  // Copy must match the resolver: specificity decides, configuration order is
  // only a tie-breaker — not "matched top-to-bottom".
  await expect(rules).toContainText('精确匹配优先')
  await expect(rules).not.toContainText('从上往下匹配')

  // On narrow screens the editable card comes first; the projection follows.
  const [rulesBox, topologyBox] = await Promise.all([
    rules.boundingBox(),
    topology.boundingBox()
  ])
  expect(rulesBox).not.toBeNull()
  expect(topologyBox).not.toBeNull()
  expect(rulesBox!.y).toBeLessThan(topologyBox!.y)

  // The read-only projection stays folded until asked for, so it cannot push
  // the editor below the first screen.
  const topologyBody = page.getByTestId('routing-topology-body')
  await expect(topologyBody).toBeHidden()
  await expect(page.getByTestId('routing-breadcrumb')).toContainText('Anthropic')
  await page.getByTestId('routing-topology-toggle').click()
  await expect(topologyBody).toBeVisible()
  await expect(topologyBody).toContainText('Stub Provider:stub-model')
})

test('routing topology projects saved targets and links into the models workbench', async ({
  page
}) => {
  await page.goto(`${harness.baseUrl()}/ui/routing`)
  const topology = page.getByTestId('routing-topology')
  await expect(topology).toBeVisible()
  await expect(topology).toContainText('路由拓扑')
  // The anthropic endpoint's completion default resolves to the stub backend.
  await expect(topology).toContainText('Stub Provider:stub-model')

  const simulator = page.getByTestId('routing-hit-simulator')
  await expect(simulator).toContainText('→')
  await expect(page.getByTestId('simulator-readonly-note')).toBeVisible()
  // Anthropic endpoint → OpenAI provider must be flagged as cross-protocol.
  await expect(page.getByTestId('simulator-protocol-mode')).toContainText('跨协议转换')

  await topology.getByRole('link', { name: /在模型页查看/ }).first().click()
  await expect(page).toHaveURL(/\/ui\/models\?provider=stub&model=stub-model$/)
  await expect(page.getByTestId('model-row-stub:stub-model')).toHaveAttribute(
    'aria-current',
    'true'
  )
})
