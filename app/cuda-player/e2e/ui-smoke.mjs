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

    // -----------------------------------------------------------------------
    // Phase 1: Idle EmptyState & XML file upload without Tauri IPC
    // -----------------------------------------------------------------------
    {
      const context = await browser.newContext({
        viewport: { width: 1280, height: 760 },
      })
      const page = await context.newPage()
      const errors = []
      page.on('console', (m) => {
        if (m.type() === 'error') errors.push(m.text())
      })
      page.on('pageerror', (e) => errors.push(e.message))

      await page.goto(previewUrl, { waitUntil: 'networkidle' })
      await page.getByTestId('empty-state').waitFor()
      const titleText = await page.locator('.ink-hero-title').textContent()
      assert.equal(titleText?.trim(), '弾幕プレイヤー')

      const styles = await page.evaluate(() => {
        const top = document.querySelector('[data-testid="topbar"]')
        const empty = document.querySelector('[data-testid="empty-state"]')
        const cta = document.querySelector('[data-testid="empty-open-video"]')
        return {
          topbarRadius: top ? getComputedStyle(top).borderRadius : '',
          ctaRadius: cta ? getComputedStyle(cta).borderRadius : '',
          emptyBg: empty ? getComputedStyle(empty).backgroundColor : '',
          videoCount: document.querySelectorAll('video').length,
        }
      })
      assert.equal(styles.topbarRadius, '0px')
      assert.equal(styles.ctaRadius, '0px')
      assert.equal(styles.emptyBg, 'rgb(13, 13, 16)')
      assert.equal(styles.videoCount, 0)

      // Upload real fixture XML danmaku via hidden input
      const testXmlPath = path.join(
        repoRoot,
        'app/player/e2e/fixtures/test.xml'
      )
      if (fs.existsSync(testXmlPath)) {
        await page.setInputFiles('input[type="file"]', testXmlPath)
        await page
          .locator('[data-testid="empty-load-danmaku"]')
          .filter({ hasText: '已挂载' })
          .waitFor({ timeout: 5000 })
      }
      assert.deepEqual(errors, [])
      await context.close()
    }

    // -----------------------------------------------------------------------
    // Phase 2: Full interactive Tauri IPC harness across ALL buttons & keys
    // -----------------------------------------------------------------------
    {
      const context = await browser.newContext({
        viewport: { width: 1280, height: 760 },
      })
      const page = await context.newPage()
      const errors = []
      page.on('console', (m) => {
        if (m.type() === 'error') errors.push(m.text())
      })
      page.on('pageerror', (e) => errors.push(e.message))

      const testXmlPath = path.join(
        repoRoot,
        'app/player/e2e/fixtures/test.xml'
      )
      const sampleXml = fs.existsSync(testXmlPath)
        ? fs.readFileSync(testXmlPath, 'utf8')
        : `<?xml version="1.0" encoding="UTF-8"?><i><d p="0.5,1,25,16777215,1700000000,0,abcdef,1">UI自动化弹幕</d></i>`

      await page.addInitScript((xmlContent) => {
        const ipcCalls = []
        const callbacks = new Map()
        const listeners = new Map()
        let nextCallbackId = 1

        const state = {
          playing: false,
          currentTime: 0,
          duration: 120,
          volume: 0.8,
          muted: true,
          rate: 1.0,
          videoWidth: 1920,
          videoHeight: 1080,
          filePath: null,
          fileName: null,
          aiMode: 'off',
          enhance: {
            srEnabled: false,
            srQuality: 'quality',
            targetScale: 'x2',
            fiEnabled: false,
            fiMode: 'multiplier',
            fiMultiplier: 2,
            fiTargetFps: 60,
          },
          compare: { enabled: false, splitRatio: 0.5 },
          error: null,
        }

        const telemetry = {
          fps: 47.9,
          sourceFps: 23.976,
          nvdecMs: 0.35,
          cudaPreMs: 0.21,
          rifeMs: 4.1,
          srMs: 6.4,
          presentMs: 0.42,
          dupSkipPct: 12.5,
          vramUsedMb: 1850,
          vramTotalMb: 8188,
          gpuName: 'NVIDIA GeForce RTX 4060',
          activeEp: 'TensorRT FP16 Zero-Copy',
          zeroCopy: true,
          outputWidth: 1920,
          outputHeight: 1080,
        }

        const emit = (eventName, payload) => {
          const list = listeners.get(eventName) ?? []
          for (const cbId of list) {
            const cb = callbacks.get(cbId)
            if (cb) cb({ event: eventName, payload })
          }
        }

        window.__MOCK_IPC_LOG__ = ipcCalls
        window.__TAURI_INTERNALS__ = {
          metadata: {
            currentWindow: { label: 'main' },
            currentWebview: { label: 'main', windowLabel: 'main' },
          },
          transformCallback(cb) {
            const id = nextCallbackId++
            callbacks.set(id, cb)
            return id
          },
          unregisterCallback(id) {
            callbacks.delete(id)
          },
          async invoke(cmd, args = {}) {
            ipcCalls.push({ cmd, args })
            switch (cmd) {
              case 'plugin:event|listen': {
                const arr = listeners.get(args.event) ?? []
                arr.push(args.handler)
                listeners.set(args.event, arr)
                return args.handler
              }
              case 'plugin:event|unlisten':
                return null
              case 'plugin:dialog|open':
                if (
                  JSON.stringify(args).includes('xml') ||
                  String(args?.options?.title ?? '').includes('弹幕')
                ) {
                  return 'D:\\fixtures\\mock.xml'
                }
                return 'D:\\fixtures\\anime_1080p.mp4'
              case 'plugin:fs|read_file':
              case 'plugin:fs|read_text_file':
                throw new Error('simulated win32 fs scope restriction')
              case 'engine_read_file_bytes':
                return Array.from(new TextEncoder().encode(xmlContent))
              case 'engine_check_runtime':
                return {
                  cudaReady: true,
                  nvdecReady: true,
                  nvrtcReady: true,
                  ortReady: true,
                  tensorrtReady: true,
                  srModelReady: true,
                  rifeModelReady: true,
                  gpuName: 'NVIDIA GeForce RTX 4060',
                  ortVersion: '1.24.4',
                  availableEps: [
                    'TensorrtExecutionProvider',
                    'CUDAExecutionProvider',
                  ],
                  assetsDir: 'C:\\runtime',
                  runtimeDir: 'C:\\runtime',
                  modelsDir: 'C:\\runtime\\models',
                  missing: [],
                }
              case 'engine_take_launch_args':
                return { videoPath: null, danmakuPath: null, muted: true }
              case 'engine_get_state':
                return { ...state }
              case 'engine_get_telemetry':
                return { ...telemetry }
              case 'engine_open':
                state.filePath = args.path
                state.fileName = String(args.path).split(/[\\/]/).pop()
                state.playing = true
                state.duration = 120
                state.currentTime = 12.5
                emit('playback-state', { ...state })
                emit('gpu-telemetry', { ...telemetry })
                return { ...state }
              case 'engine_toggle_play':
                state.playing = !state.playing
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_play':
                state.playing = true
                return { ...state }
              case 'engine_pause':
                state.playing = false
                return { ...state }
              case 'engine_seek':
                state.currentTime = args.seconds
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_volume':
                state.volume = args.volume
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_muted':
                state.muted = args.muted
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_rate':
                state.rate = args.rate
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_ai_mode':
                state.aiMode = args.mode
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_enhance':
                state.enhance = args.enhance
                state.aiMode =
                  !args.enhance.srEnabled && !args.enhance.fiEnabled
                    ? 'off'
                    : !args.enhance.srEnabled && args.enhance.fiEnabled
                      ? 'rife2x'
                      : args.enhance.srEnabled && args.enhance.fiEnabled
                        ? 'rifePlusSpan2x'
                        : args.enhance.srQuality === 'fast' ||
                            args.enhance.srQuality === 'balanced'
                          ? 'cudaSharpen2x'
                          : 'span2x'
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_set_compare':
                state.compare = {
                  enabled: args.enabled,
                  splitRatio: args.splitRatio,
                }
                emit('playback-state', { ...state })
                return { ...state }
              case 'engine_screenshot':
                return {
                  width: 3840,
                  height: 2160,
                  savedPath: args.savePath ?? null,
                  copiedToClipboard: true,
                }
              case 'engine_window_minimize':
              case 'engine_window_toggle_maximize':
              case 'engine_window_close':
              case 'engine_window_start_dragging':
              case 'engine_window_set_fullscreen':
                return null
              default:
                return null
            }
          },
        }
      }, sampleXml)

      await page.goto(previewUrl, { waitUntil: 'networkidle' })
      await page.getByTestId('empty-open-video').click()
      await page.getByTestId('controlbar').waitFor({ state: 'visible' })
      await page.getByTestId('telemetry-hud').waitFor({ state: 'visible' })

      // Verify transparent stage after opening video
      const stageStyles = await page.evaluate(() => ({
        htmlBg: getComputedStyle(document.documentElement).backgroundColor,
        bodyBg: getComputedStyle(document.body).backgroundColor,
        stageBg: getComputedStyle(document.querySelector('[data-player-stage]'))
          .backgroundColor,
        videos: document.querySelectorAll('video').length,
      }))
      assert.equal(stageStyles.htmlBg, 'rgba(0, 0, 0, 0)')
      assert.equal(stageStyles.bodyBg, 'rgba(0, 0, 0, 0)')
      assert.equal(stageStyles.stageBg, 'rgba(0, 0, 0, 0)')
      assert.equal(stageStyles.videos, 0)

      // 1. Play / Pause button
      await page.getByTestId('btn-play-pause').click()
      assert.equal(
        await page.getByTestId('btn-play-pause').getAttribute('aria-label'),
        '播放 / Play'
      )

      // 2. Seek bar pointer click at 50%
      const seekBox = await page.getByTestId('seek-bar').boundingBox()
      await page.mouse.click(
        seekBox.x + seekBox.width * 0.5,
        seekBox.y + seekBox.height * 0.5
      )

      // 3. Mute & Volume slider
      await page.getByTestId('btn-mute').click()
      const volBox = await page.getByTestId('volume-slider').boundingBox()
      await page.mouse.click(
        volBox.x + volBox.width * 0.6,
        volBox.y + volBox.height * 0.5
      )
      const readoutText = await page.getByTestId('volume-readout').textContent()
      assert.match(readoutText ?? '', /^[56]\d%$/)

      // 4. Speed button + Ink popover
      await page.getByTestId('btn-rate').click()
      await page.getByTestId('rate-option-1.5').click()
      assert.equal(
        (await page.getByTestId('btn-rate').textContent())?.trim(),
        '1.5×'
      )

      // 5. SR menu -> test all 4 quality tiers & 6 target resolutions
      await page.getByTestId('btn-sr-menu').click()
      await page.getByTestId('sr-quality-fast').click()
      assert.equal(
        await page.getByTestId('telemetry-hud').getAttribute('data-sr-quality'),
        'fast'
      )
      await page.getByTestId('sr-quality-balanced').click()
      await page.getByTestId('sr-quality-quality').click()
      await page.getByTestId('sr-quality-ultra').click()
      assert.equal(
        await page.getByTestId('telemetry-hud').getAttribute('data-sr-quality'),
        'ultra'
      )
      for (const scale of ['x2', 'x4', '1080p', '2k', '4k', 'native']) {
        await page.getByTestId(`sr-scale-${scale}`).click()
        assert.equal(
          await page
            .getByTestId('telemetry-hud')
            .getAttribute('data-target-scale'),
          scale
        )
      }
      await page.getByTestId('sr-scale-4k').click()
      await page.getByTestId('btn-sr-menu').click()

      // 5b. Dedicated Frame Interpolation (补帧) menu: 2x/3x/4x & target FPS 60/90/120/144
      await page.getByTestId('btn-fi-menu').click()
      for (const mult of [2, 3, 4]) {
        await page.getByTestId(`fi-mult-${mult}`).click()
        assert.equal(
          (await page.getByTestId('fi-status-text').textContent())?.trim(),
          `${mult}×`
        )
      }
      await page.getByTestId('fi-mode-targetFps').click()
      for (const fps of [60, 90, 120, 144]) {
        await page.getByTestId(`fi-fps-${fps}`).click()
        assert.equal(
          (await page.getByTestId('fi-status-text').textContent())?.trim(),
          `${fps}fps`
        )
      }
      await page.getByTestId('btn-fi-menu').click()

      // Toggle Compare via button & drag Compare grip
      await page.getByTestId('btn-compare').click()
      await page.getByTestId('compare-overlay').waitFor({ state: 'visible' })
      const gripBox = await page.getByTestId('compare-grip').boundingBox()
      await page.mouse.move(gripBox.x + gripBox.width / 2, gripBox.y + 10)
      await page.mouse.down()
      await page.mouse.move(gripBox.x + 140, gripBox.y + 10)
      await page.mouse.up()

      // 6. Quick SR & FI main toggle buttons
      await page.getByTestId('btn-sr-toggle').click()
      assert.equal(
        (await page.getByTestId('sr-status-text').textContent())?.trim(),
        '关'
      )
      await page.getByTestId('btn-sr-toggle').click()
      assert.equal(
        (await page.getByTestId('sr-status-text').textContent())?.trim(),
        '4K · 极致'
      )
      await page.getByTestId('btn-fi-toggle').click()
      assert.equal(
        (await page.getByTestId('fi-status-text').textContent())?.trim(),
        '关'
      )
      await page.getByTestId('btn-fi-toggle').click()
      assert.equal(
        (await page.getByTestId('fi-status-text').textContent())?.trim(),
        '144fps'
      )

      // 7. Danmaku menu & TopBar danmaku actions
      await page.getByTestId('btn-load-danmaku').click()
      await page
        .locator('[data-testid="btn-load-danmaku"]', { hasText: '换弹幕' })
        .waitFor({ timeout: 5000 })
      await page.getByTestId('btn-danmaku-menu').click()
      await page.getByTestId('switch-danmaku').click()
      await page.getByTestId('switch-danmaku').click()
      await page.getByTestId('popover-clear-danmaku').click()

      // 8. Screenshot & Fullscreen & Telemetry TopBar buttons
      await page.getByTestId('btn-screenshot').click()
      await page.getByTestId('btn-toggle-telemetry').click()
      assert.equal(await page.getByTestId('telemetry-hud').count(), 0)
      await page.getByTestId('btn-toggle-telemetry').click()
      await page.getByTestId('telemetry-hud').waitFor({ state: 'visible' })

      await page.getByTestId('btn-fullscreen').click()
      await page.getByTestId('btn-topbar-fullscreen').click()
      await page.getByTestId('btn-win-minimize').click()
      await page.getByTestId('btn-win-maximize').click()
      await page.getByTestId('btn-win-close').click()

      // 9. Minimum width responsive check (880px)
      await page.setViewportSize({ width: 880, height: 540 })
      const overflowCheck = await page.evaluate(() => {
        const row = document.querySelector('.ink-controls-row')
        const top = document.querySelector('[data-testid="topbar"]')
        return {
          rowScroll: row?.scrollWidth ?? 0,
          rowClient: row?.clientWidth ?? 0,
          topScroll: top?.scrollWidth ?? 0,
          topClient: top?.clientWidth ?? 0,
        }
      })
      assert.ok(
        overflowCheck.rowScroll <= overflowCheck.rowClient + 2,
        `ControlBar overflowed at 880px: ${JSON.stringify(overflowCheck)}`
      )

      // Assert every expected IPC command executed
      const calls = await page.evaluate(() => window.__MOCK_IPC_LOG__)
      const calledCmds = new Set(calls.map((c) => c.cmd))
      for (const expected of [
        'engine_open',
        'engine_toggle_play',
        'engine_seek',
        'engine_set_volume',
        'engine_set_muted',
        'engine_set_rate',
        'engine_set_enhance',
        'engine_set_compare',
        'engine_screenshot',
        'engine_window_set_fullscreen',
        'engine_window_minimize',
        'engine_window_toggle_maximize',
        'engine_window_close',
        'engine_read_file_bytes',
      ]) {
        assert.ok(
          calledCmds.has(expected),
          `Expected IPC command '${expected}' to have been invoked`
        )
      }

      // Keyboard shortcut coverage: Space, m, d, t, c, u, i, 1..4, 0, [, ], Shift+S, f, Escape
      const countBeforeKeys = calls.length
      await page.keyboard.press(' ')
      await page.keyboard.press('m')
      await page.keyboard.press('d')
      await page.keyboard.press('t')
      await page.keyboard.press('c')
      await page.keyboard.press('u')
      await page.keyboard.press('i')
      await page.keyboard.press('2')
      await page.keyboard.press('0')
      await page.keyboard.press(']')
      await page.keyboard.press('[')
      await page.keyboard.press('Shift+S')
      await page.keyboard.press('f')
      await page.keyboard.press('Escape')
      await page.waitForTimeout(100)
      const callsAfterKeys = await page.evaluate(() => window.__MOCK_IPC_LOG__)
      const keyCmds = callsAfterKeys.slice(countBeforeKeys).map((c) => c.cmd)
      assert.ok(
        callsAfterKeys.length > countBeforeKeys + 5,
        `Expected keyboard shortcuts to trigger IPC updates, got: ${JSON.stringify(keyCmds)}`
      )

      assert.deepEqual(errors, [])
      await context.close()
    }

    console.log('ALL CUDA-PLAYER UI SMOKE CHECKS PASSED')
  } finally {
    if (browser) await browser.close()
    server.kill()
  }
}

run().catch((err) => {
  console.error(err)
  process.exit(1)
})
