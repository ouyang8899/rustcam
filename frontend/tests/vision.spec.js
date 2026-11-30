import { test, expect, loginAs, apiCall } from './fixtures.js'

async function gotoVision(page, path) {
  await page.goto(path)
  await expect(page.locator('.page-title')).toBeVisible()
}

test.describe('视觉检测', () => {
  test.describe.configure({ mode: 'serial' })

  test.beforeEach(async ({ page }) => {
    await loginAs(page)
  })

  test('VIS-001 侧栏有视觉检测分组与四个入口', async ({ page }) => {
    await page.goto('/')
    const group = page.locator('.el-sub-menu', { hasText: '视觉检测' })
    await expect(group).toBeVisible()
    await group.locator('.el-sub-menu__title').click()
    for (const label of ['服务器状态', '任务管理', '分析记录', '视觉告警']) {
      await expect(group.getByText(label, { exact: true })).toBeVisible()
    }
  })

  test('VIS-002 节点接口返回 bare JSON 且字段完整', async () => {
    const { body } = await apiCall('GET', '/vision/nodes')
    expect(Array.isArray(body.nodes)).toBe(true)
    for (const node of body.nodes) {
      expect(node).toHaveProperty('node_id')
      expect(node).toHaveProperty('tag')
      expect(node).toHaveProperty('base_url')
      expect(node).toHaveProperty('state')
      expect(node).not.toHaveProperty('task_token')
      expect(node).not.toHaveProperty('task_token_enc')
    }
  })

  test('VIS-003 服务器状态页展示真实节点或空状态', async ({ page }) => {
    const { body } = await apiCall('GET', '/vision/nodes')
    await gotoVision(page, '/vision/servers')
    if (body.nodes.length === 0) {
      await expect(page.locator('.empty-state')).toBeVisible()
    } else {
      await expect(page.locator('.vision-node-card')).toHaveCount(body.nodes.length)
      await expect(page.locator('.vision-node-card').first()).toContainText(body.nodes[0].tag)
      await expect(page.locator('.vision-node-card').first()).toContainText(body.nodes[0].base_url)
    }
  })

  test('VIS-004 任务页可选节点并打开提交对话框', async ({ page }) => {
    await gotoVision(page, '/vision/tasks')
    await expect(page.locator('.page-title')).toContainText('任务管理')
    await expect(page.locator('.task-tag-select')).toBeVisible()
    await page.getByRole('button', { name: /提交任务/ }).click()
    await expect(page.locator('.el-dialog')).toBeVisible()
    await page.locator('.el-dialog__footer').getByRole('button', { name: '取消' }).click()
    await expect(page.locator('.el-dialog')).toBeHidden()
  })

  test('VIS-005 Viewer 看不到写操作按钮', async ({ page }) => {
    await loginAs(page)
    // loginAs injects its user on every navigation, so override it afterwards.
    await page.addInitScript(() => {
      localStorage.setItem('rustcam_user', JSON.stringify({
        username: 'viewer', roles: ['Viewer'], is_super: false,
      }))
    })
    await gotoVision(page, '/vision/tasks')
    await expect(page.getByRole('button', { name: /提交任务/ })).toHaveCount(0)
  })

  test('VIS-006 分析记录页有筛选器与结果表格', async ({ page }) => {
    await gotoVision(page, '/vision/results')
    await expect(page.locator('.filter-bar')).toBeVisible()
    await expect(page.locator('.page-title')).toContainText('分析记录')
    const { body } = await apiCall('GET', '/vision/results')
    expect(Array.isArray(body.results)).toBe(true)
  })

  test('VIS-007 视觉告警页只展示视觉事件', async ({ page }) => {
    await gotoVision(page, '/vision/alarms')
    await expect(page.locator('.page-title')).toContainText('视觉告警')
    const rows = page.locator('.el-table__body-wrapper tbody tr')
    for (let i = 0; i < await rows.count(); i++) {
      await expect(rows.nth(i)).toContainText('vision_')
    }
  })
})
