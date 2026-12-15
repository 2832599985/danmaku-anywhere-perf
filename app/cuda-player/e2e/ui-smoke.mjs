import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const appDir = path.resolve(__dirname, '..')
const repoRoot = path.resolve(appDir, '../..')

const loadPlaywright = async () => {
  const candidates = [
    path.join(
      repoRoot,
      'node_modules/.pnpm/playwright@1.59.1/node_modules/playwright/index.mjs'
    ),
    path.join(
      repoRoot,
      'node_modules/.pnpm/playwright-core@1.59.1/node_modules/playwright-core/index.mjs'
    ),
  ]
  for (const p of candidates) {
    if (fs.existsSync(p)) {
      return await import(pathToFileURL(p).href)
    }
  }
  return await import('playwright')
}

const waitForServer = async (url, timeoutMs = 15000) => {
  const start = Date.now()
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(url)
      if (res.ok) return
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 200))
  }
  throw new Error(`Timed out waiting for preview server at ${url}`)
}

const launchBrowser = async (chromium) => {
  try {
    return await chromium.launch({ headless: true, channel: 'msedge' })
  } catch {
    try {
      return await chromium.launch({ headless: true, channel: 'chrome' })
    } catch {
      return await chromium.launch({ headless: true })
    }
  }
}

const SAMPLE_XML = `<?xml version="1.0" encoding="UTF-8"?><i>
<d p="1.5,1,25,16777215,1700000001,0,abc,1">弹幕测试 1</d>
<d p="12.0,5,25,16711680,1700000002,0,abc,2">顶部弹幕测试</d>
<d p="25.0,1,25,16777215,1700000003,0,abc,3">OP 结束附近</d>
<d p="90.0,1,25,16777215,1700000004,0,abc,4">正片高能</d>
</i>`

const SAMPLE_SRT = `1
00:00:00,000 --> 00:00:30,000
你好，这是 CUDA 播放器字幕测试
`

const run = async () => {
  const { chromium } = await loadPlaywright()
  const viteBin = path.join(appDir, 'node_modules/vite/bin/vite.js')
  const previewPort = 3061
  const previewUrl = `http://127.0.0.1:${previewPort}/`

  const server = spawn(
    process.execPath,
    [
      viteBin,
      'preview',
      '--host',
      '127.0.0.1',
      '--port',
      String(previewPort),
      '--strictPort',
    ],
    {
      cwd: appDir,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    }
  )
  server.stderr.on('data', (chunk) => process.stderr.write(chunk))

  let browser
  try {
    await waitForServer(previewUrl)
    browser = await launchBrowser(chromium)

    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
    })
    const page = await context.newPage()
    const errors = []
    page.on('console', (m) => {
      if (m.type() === 'error') errors.push(m.text())
    })
    page.on('pageerror', (e) => errors.push(e.message))

    await page.goto(previewUrl, { waitUntil: 'networkidle' })
    await page.waitForFunction(() => Boolean(window.__player?.commands))

    // 1. Idle EmptyState + TopBar buttons
    await page.getByRole('heading', { name: '弾幕プレイヤー' }).waitFor()
    await page.getByRole('button', { name: /打开视频/ }).waitFor()
    await page.getByRole('button', { name: '開 打开' }).waitFor()
    await page.getByRole('button', { name: '弾 弹幕源' }).waitFor()
    await page.getByRole('button', { name: '列 列表' }).waitFor()
    await page.getByRole('button', { name: '超 增强' }).waitFor()
    await page.getByRole('button', { name: '設 设置' }).waitFor()

    // 2. Open mock video + mount danmaku & subtitle via window.__player commands
    await page.evaluate(
      async ({ xml, srt }) => {
        const p = window.__player
        p.commands.openVideoFromPath('D:\\Anime\\TestShow - 01.mkv')
        await new Promise((r) => setTimeout(r, 120))
        await p.commands.loadDanmakuFromText(xml, 'TestShow - 01.xml')
        await p.commands.loadSubtitleFromText(srt, 'TestShow - 01.srt')
      },
      { xml: SAMPLE_XML, srt: SAMPLE_SRT }
    )

    // Verify Controls + Danmaku density strip + Subtitle rendered + transparent webview layers
    await page.locator('[data-controls-bar]').waitFor({ state: 'visible' })
    await page.locator('[data-density-strip]').waitFor({ state: 'visible' })
    await page.locator('[data-subtitle-layer] .sub-line').first().waitFor()
    const layerBgs = await page.evaluate(() => ({
      html: getComputedStyle(document.documentElement).backgroundColor,
      body: getComputedStyle(document.body).backgroundColor,
      root: getComputedStyle(document.getElementById('root')).backgroundColor,
      stage: getComputedStyle(document.querySelector('[data-player-stage]'))
        .backgroundColor,
    }))
    assert.equal(
      layerBgs.html,
      'rgba(0, 0, 0, 0)',
      'html must stay transparent'
    )
    assert.equal(
      layerBgs.body,
      'rgba(0, 0, 0, 0)',
      'body must stay transparent (CssBaseline guard)'
    )
    assert.equal(
      layerBgs.root,
      'rgba(0, 0, 0, 0)',
      '#root must stay transparent'
    )
    assert.equal(
      layerBgs.stage,
      'rgba(0, 0, 0, 0)',
      'playing stage must stay transparent'
    )

    // 3. Test Upscale quick panel (4 quality tiers, target resolutions, independent RIFE, A/B compare, HUD)
    await page.getByRole('button', { name: '画质快捷设置' }).click()
    const upscalePanel = page.locator('[data-quick-panel="upscale"]')
    await upscalePanel.waitFor({ state: 'visible' })
    await upscalePanel.getByRole('button', { name: '极致' }).click()
    await upscalePanel.getByRole('button', { name: '4×' }).click()
    await upscalePanel.getByRole('switch', { name: '补帧' }).click()
    await upscalePanel.getByRole('button', { name: '4×' }).last().click()
    await upscalePanel.getByRole('switch', { name: '性能 HUD' }).click()
    await upscalePanel.getByRole('switch', { name: 'A/B 对比' }).click()

    const afterQuick = await page.evaluate(() => {
      const s = window.__player.store.getState()
      return {
        upscale: s.upscale,
        compareRatio: s.compareRatio,
        showHud: s.playbackSettings.showPerformanceHud,
      }
    })
    assert.equal(afterQuick.upscale.enabled, true)
    assert.equal(afterQuick.upscale.performanceTier, 'ultra')
    assert.equal(afterQuick.upscale.targetResolution, 'x4')
    assert.equal(afterQuick.upscale.frameInterpolation.enabled, true)
    assert.equal(afterQuick.upscale.frameInterpolation.multiplier, 4)
    assert.equal(afterQuick.compareRatio, 0.5)
    assert.equal(afterQuick.showHud, true)

    await page
      .locator('[data-compare-divider] [role="slider"]')
      .waitFor({ state: 'visible' })
    await page.locator('[data-performance-hud]').waitFor({ state: 'visible' })

    // Deep-link 「更多设置 →」 into SettingsDrawer (画质增强) and inspect all 6 tabs
    await upscalePanel.getByRole('button', { name: /更多设置/ }).click()
    const settingsPage = page.locator('[data-settings-page]')
    await settingsPage.waitFor({ state: 'visible' })
    await settingsPage.getByRole('button', { name: /画质狂/ }).click()
    await settingsPage
      .getByRole('button', { name: 'C+A', exact: true })
      .waitFor()
    await settingsPage
      .getByRole('button', { name: '8×', exact: true })
      .waitFor()
    for (const factor of [16, 32]) {
      await settingsPage
        .getByRole('button', { name: `${factor}×`, exact: true })
        .click()
      assert.equal(
        await page.evaluate(
          () => window.__player.store.getState().upscale.targetResolution
        ),
        `x${factor}`
      )
    }
    await settingsPage
      .getByRole('button', { name: '170', exact: true })
      .waitFor()

    for (const tab of ['播放', '弹幕', '字幕', '画质增强', '快捷键', '关于']) {
      await settingsPage.getByRole('button', { name: tab, exact: true }).click()
    }
    await page.keyboard.press('Escape')
    await settingsPage.waitFor({ state: 'hidden' })

    // 4. Test Danmaku quick panel & Subtitle quick panel
    await page.getByRole('button', { name: '弹幕快捷设置' }).click()
    await page
      .locator('[data-quick-panel="danmaku"]')
      .waitFor({ state: 'visible' })
    await page.keyboard.press('Escape')

    await page.getByRole('button', { name: '字幕快捷设置' }).click()
    await page
      .locator('[data-quick-panel="subtitle"]')
      .waitFor({ state: 'visible' })
    await page.keyboard.press('Escape')

    // 5. Test PlaylistDrawer & DanmakuSourceDialog
    await page.getByRole('button', { name: /列表/ }).click()
    await page
      .getByText('TestShow - 01.mkv')
      .last()
      .waitFor({ state: 'visible' })
    await page.keyboard.press('Escape')

    await page.getByRole('button', { name: '弾 弹幕源' }).click()
    await page.getByRole('dialog').waitFor({ state: 'visible' })
    await page.keyboard.press('Escape')

    // 6. Verify 880x560 min-width layout has zero horizontal overflow
    await page.setViewportSize({ width: 880, height: 560 })
    await page.mouse.move(440, 280)
    await page.waitForTimeout(150)
    const overflow = await page.evaluate(() => {
      const bar = document.querySelector('[data-controls-bar]')
      return {
        docOverflow:
          document.documentElement.scrollWidth -
          document.documentElement.clientWidth,
        barOverflow: bar ? bar.scrollWidth - bar.clientWidth : 0,
      }
    })
    assert.ok(
      overflow.docOverflow <= 1,
      `Document horizontal overflow at 880px: ${overflow.docOverflow}px`
    )
    assert.ok(
      overflow.barOverflow <= 1,
      `Control bar horizontal overflow at 880px: ${overflow.barOverflow}px`
    )
    assert.deepEqual(errors, [])

    await context.close()
    console.log('ALL CUDA-PLAYER FULL-PARITY UI SMOKE CHECKS PASSED')
  } finally {
    if (browser) await browser.close()
    server.kill()
  }
}

run().catch((err) => {
  console.error(err)
  process.exit(1)
})
