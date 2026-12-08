import { readFileSync } from 'node:fs'
import path from 'node:path'
import { expect, test } from '@playwright/test'
import type { PlayerCommands } from '../src/player/commands'
import type { usePlayerStore } from '../src/store/playerStore'

type PlayerWindow = Window & {
  __player: { commands: PlayerCommands; store: typeof usePlayerStore }
}

const videoBase64 = readFileSync(
  path.join(import.meta.dirname, 'fixtures/test.mp4')
).toString('base64')

const COMMENTS = Array.from({ length: 24 }, (_, i) => ({
  p: `${(i * 0.35 + 0.2).toFixed(2)},1,25,16777215,0,0,0,0`,
  m: `测试弹幕 ${i}`,
}))

test.describe('polish regressions', () => {
  test.use({ viewport: { width: 1280, height: 800 } })

  test('repeat keys do not flicker toggles and presets reset performance tier', async ({
    page,
  }) => {
    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
      ;(window as PlayerWindow).__player.commands.openVideoFromFile(
        new File([bytes], 'test.mp4', { type: 'video/mp4' })
      )
    }, videoBase64)

    await page.waitForFunction(() => {
      const v = document.querySelector('video')
      return v && v.readyState >= 2
    })

    // Pause, then toggle play with Space + send repeated Space keydowns.
    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.pause()
    )
    await expect
      .poll(() =>
        page.evaluate(() => document.querySelector('video')?.paused ?? false)
      )
      .toBe(true)

    await page.evaluate(() => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: ' ',
          code: 'Space',
          bubbles: true,
          cancelable: true,
        })
      )
      for (let i = 0; i < 4; i++) {
        window.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: ' ',
            code: 'Space',
            repeat: true,
            bubbles: true,
            cancelable: true,
          })
        )
      }
      window.dispatchEvent(
        new KeyboardEvent('keyup', {
          key: ' ',
          code: 'Space',
          bubbles: true,
          cancelable: true,
        })
      )
    })
    await page.waitForTimeout(150)
    expect(
      await page.evaluate(() => document.querySelector('video')?.paused)
    ).toBe(false)

    // Repeat KeyD must toggle danmaku visibility only once.
    await page.evaluate(() => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'd',
          code: 'KeyD',
          bubbles: true,
          cancelable: true,
        })
      )
      for (let i = 0; i < 4; i++) {
        window.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: 'd',
            code: 'KeyD',
            repeat: true,
            bubbles: true,
            cancelable: true,
          })
        )
      }
    })
    expect(
      await page.evaluate(
        () =>
          (window as PlayerWindow).__player.store.getState().danmakuSettings
            .visible
      )
    ).toBe(false)

    // Upscale presets: 画质狂 -> 省电 -> 均衡 must update performanceTier.
    await page.getByRole('button', { name: '超 增强' }).click()
    const settings = page.locator('[data-settings-page]')
    const presetUltra = settings.getByRole('button', { name: /画质狂/ })
    const presetEco = settings.getByRole('button', { name: /省电/ })
    const presetBalanced = settings.getByRole('button', {
      name: /均衡 B/,
    })

    await presetUltra.click()
    expect(
      await page.evaluate(
        () =>
          (window as PlayerWindow).__player.store.getState().upscale
            .performanceTier
      )
    ).toBe('ultra')

    await presetEco.click()
    expect(
      await page.evaluate(
        () =>
          (window as PlayerWindow).__player.store.getState().upscale
            .performanceTier
      )
    ).toBe('performance')
    await expect(presetEco.getByText('NOW')).toBeVisible()

    await presetBalanced.click()
    expect(
      await page.evaluate(
        () =>
          (window as PlayerWindow).__player.store.getState().upscale
            .performanceTier
      )
    ).toBe('balanced')
    await expect(presetBalanced.getByText('NOW')).toBeVisible()
  })

  test('density strip seeks on click, progress bar cleans decoder on switch, and manual loads show OSD', async ({
    page,
  }) => {
    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
      const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }))
      ;(window as PlayerWindow).__player.store
        .getState()
        .setMedia({ url, name: 'ep1.mp4' })
    }, videoBase64)

    await page.waitForFunction(() => {
      const v = document.querySelector('video')
      return v && v.readyState >= 2 && Number.isFinite(v.duration)
    })
    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.pause()
    )

    // Hover progress bar to spawn hidden decoder <video>.
    const slider = page.getByRole('slider', { name: '播放进度 / Seek' })
    const sliderBox = await slider.boundingBox()
    expect(sliderBox).not.toBeNull()
    if (sliderBox) {
      await page.mouse.move(
        sliderBox.x + sliderBox.width * 0.4,
        sliderBox.y + sliderBox.height / 2
      )
    }
    await expect
      .poll(() =>
        page.evaluate(() => document.querySelectorAll('video').length)
      )
      .toBe(2)

    // Switch media -> hidden decoder must be torn down immediately.
    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
      const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }))
      ;(window as PlayerWindow).__player.store
        .getState()
        .setMedia({ url, name: 'ep2.mp4' })
    }, videoBase64)

    await expect
      .poll(() =>
        page.evaluate(() => document.querySelectorAll('video').length)
      )
      .toBe(1)
    await page.waitForFunction(() => {
      const v = document.querySelector('video')
      return v && v.readyState >= 2 && Number.isFinite(v.duration)
    })
    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.pause()
    )

    // Mount danmaku via loadDanmakuFromText & subtitles via loadSubtitleFromText.
    const xml = `<i>${COMMENTS.map((c) => `<d p="${c.p}">${c.m}</d>`).join('')}</i>`
    await page.evaluate(async (rawXml) => {
      const w = window as PlayerWindow
      await w.__player.commands.loadDanmakuFromText(rawXml, 'ep2.xml')
    }, xml)
    await expect(page.getByText(/已加载弹幕 · 24 条/)).toBeVisible()

    await page.evaluate(async () => {
      const w = window as PlayerWindow
      await w.__player.commands.loadSubtitleFromText(
        '1\n00:00:00,000 --> 00:00:05,000\n你好\n',
        'ep2.srt'
      )
    })
    await expect(page.getByText(/已加载字幕 · 1 条/)).toBeVisible()

    // Reveal controls and test density strip hover preview + click seek.
    await page.mouse.move(640, 400)
    const density = page.locator('[data-density-strip]')
    await expect(density).toBeVisible()
    const dBox = await density.boundingBox()
    expect(dBox).not.toBeNull()
    if (dBox) {
      await page.mouse.move(
        dBox.x + dBox.width * 0.75,
        dBox.y + dBox.height / 2
      )
      await expect(page.getByText(/弹幕 \d+ 条/)).toBeVisible()
      await page.mouse.click(
        dBox.x + dBox.width * 0.75,
        dBox.y + dBox.height / 2
      )
    }

    const duration = await page.evaluate(
      () => document.querySelector('video')?.duration ?? 0
    )
    await expect
      .poll(() =>
        page.evaluate(() => document.querySelector('video')?.currentTime ?? 0)
      )
      .toBeGreaterThan(duration * 0.55)

    // Home / End keys on focused progress slider.
    await slider.focus()
    await page.keyboard.press('Home')
    await expect
      .poll(() =>
        page.evaluate(() => document.querySelector('video')?.currentTime ?? 9)
      )
      .toBeLessThan(0.5)
    await page.keyboard.press('End')
    await expect
      .poll(() =>
        page.evaluate(() => document.querySelector('video')?.currentTime ?? 0)
      )
      .toBeGreaterThan(duration - 0.5)
  })

  test('media error recovery removes broken entry and returns to empty state', async ({
    page,
  }) => {
    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    await page.evaluate(() => {
      const w = window as PlayerWindow
      w.__player.store.getState().openMedia([
        {
          url: 'http://127.0.0.1:1/missing.mp4',
          name: 'missing.mp4',
          path: 'C:\\missing\\missing.mp4',
        },
      ])
    })

    const alert = page.locator('.MuiAlert-root')
    await expect(alert).toBeVisible({ timeout: 15_000 })
    await expect(
      alert.getByRole('button', { name: '打开其他文件' })
    ).toBeVisible()
    const removeBtn = alert.getByRole('button', { name: '移出记录并关闭' })
    await expect(removeBtn).toBeVisible()
    await removeBtn.click()

    await expect(alert).toHaveCount(0)
    await expect(
      page.getByText('DANMAKU PLAYER', { exact: true })
    ).toBeVisible()
    expect(
      await page.evaluate(() => ({
        media: (window as PlayerWindow).__player.store.getState().media,
        playlistLen: (window as PlayerWindow).__player.store.getState().playlist
          .length,
      }))
    ).toEqual({ media: null, playlistLen: 0 })
  })

  test('danmaku picker scrolls target episode into view', async ({ page }) => {
    await page.route('https://api.danmaku.weeblify.app/**', async (route) => {
      const corsHeaders = {
        'access-control-allow-origin': '*',
        'access-control-allow-headers': '*',
        'access-control-allow-methods': 'GET, POST, OPTIONS',
      }
      if (route.request().method() === 'OPTIONS') {
        await route.fulfill({ status: 204, headers: corsHeaders })
        return
      }
      const apiPath = new URL(route.request().url()).searchParams.get('path')
      if (apiPath?.startsWith('/v2/search/anime')) {
        await route.fulfill({
          headers: corsHeaders,
          contentType: 'application/json',
          body: JSON.stringify({
            errorCode: 0,
            errorMessage: '',
            success: true,
            animes: [
              {
                animeId: 100,
                bangumiId: '100',
                animeTitle: 'Long Runner',
                type: 'tvseries',
                typeDescription: 'TV动画',
                imageUrl: '',
                startDate: '2024-01-01T00:00:00',
                episodeCount: 80,
                rating: 8,
                isFavorited: false,
              },
            ],
          }),
        })
        return
      }
      if (apiPath?.startsWith('/v2/bangumi/100')) {
        const episodes = Array.from({ length: 80 }, (_, idx) => ({
          episodeId: 1000 + idx + 1,
          episodeTitle: `Episode ${idx + 1}`,
          episodeNumber: idx + 1,
        }))
        await route.fulfill({
          headers: corsHeaders,
          contentType: 'application/json',
          body: JSON.stringify({
            errorCode: 0,
            errorMessage: '',
            success: true,
            bangumi: {
              animeId: 100,
              bangumiId: '100',
              animeTitle: 'Long Runner',
              imageUrl: '',
              type: 'tvseries',
              typeDescription: 'TV动画',
              episodes,
            },
          }),
        })
        return
      }
      await route.continue()
    })

    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    await page.evaluate(() => {
      ;(window as PlayerWindow).__player.store
        .getState()
        .setDanmakuDialogOpen(true, {
          keyword: 'Long Runner',
          targetEpisode: 75,
          note: '请选择集数',
        })
    })

    const targetEp = page.getByRole('button', { name: '第75集 Episode 75' })
    await expect(targetEp).toBeVisible({ timeout: 15_000 })
    await expect
      .poll(async () =>
        targetEp.evaluate((el) => {
          const rect = el.getBoundingClientRect()
          let scroller: HTMLElement | null = el.parentElement
          while (scroller && scroller.scrollHeight <= scroller.clientHeight) {
            scroller = scroller.parentElement
          }
          if (!scroller) return false
          const sRect = scroller.getBoundingClientRect()
          return rect.top >= sRect.top - 1 && rect.bottom <= sRect.bottom + 1
        })
      )
      .toBe(true)
  })

  test('compare divider labels sit on matching sides, hide at edges, and double-click centers', async ({
    page,
  }) => {
    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    const hasGpu = await page.evaluate(async () => {
      const nav = navigator as Navigator & {
        gpu?: { requestAdapter: () => Promise<unknown> }
      }
      if (!nav.gpu) return false
      try {
        return Boolean(await nav.gpu.requestAdapter())
      } catch {
        return false
      }
    })
    test.skip(!hasGpu, 'WebGPU adapter unavailable')

    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
      const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }))
      const w = window as PlayerWindow
      w.__player.store.getState().setMedia({ url, name: 'compare.mp4' })
      w.__player.store.getState().updateUpscale({ enabled: true })
    }, videoBase64)

    await expect
      .poll(
        () =>
          page.evaluate(
            () =>
              (window as PlayerWindow).__player.store.getState().upscaleStatus
          ),
        { timeout: 60_000 }
      )
      .toBe('active')

    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.toggleCompare()
    )

    const divider = page.locator('[data-compare-divider]')
    const grip = page.getByRole('slider', { name: '对比分割线 / Compare' })
    const enhanced = page.locator('[data-compare-label="enhanced"]')
    const original = page.locator('[data-compare-label="original"]')
    await expect(divider).toBeAttached()
    await expect(grip).toBeVisible()
    await expect(enhanced).toBeVisible()
    await expect(original).toBeVisible()

    const dBox = await grip.boundingBox()
    const eBox = await enhanced.boundingBox()
    const oBox = await original.boundingBox()
    expect(dBox && eBox && oBox).toBeTruthy()
    if (dBox && eBox && oBox) {
      const centerX = dBox.x + dBox.width / 2
      expect(eBox.x + eBox.width).toBeLessThanOrEqual(centerX + 2)
      expect(oBox.x).toBeGreaterThanOrEqual(centerX - 2)
    }

    // Near left/right edges, overflowing label hides instead of clipping.
    await page.evaluate(() =>
      (window as PlayerWindow).__player.store.getState().setCompareRatio(0.05)
    )
    await expect(enhanced).toHaveCount(0)
    await expect(original).toBeVisible()

    await page.evaluate(() =>
      (window as PlayerWindow).__player.store.getState().setCompareRatio(0.95)
    )
    await expect(original).toHaveCount(0)
    await expect(enhanced).toBeVisible()

    // Double-clicking the grip resets ratio to 0.5.
    await page.evaluate(() =>
      (window as PlayerWindow).__player.store.getState().setCompareRatio(0.25)
    )
    await page.getByRole('slider', { name: '对比分割线 / Compare' }).dblclick()
    expect(
      await page.evaluate(
        () => (window as PlayerWindow).__player.store.getState().compareRatio
      )
    ).toBe(0.5)
  })

  test('hidden controls skip 4Hz DOM updates and paused upscale stops idle rAF', async ({
    page,
  }) => {
    await page.goto('/')
    await page.waitForFunction(() => !!(window as PlayerWindow).__player)

    await page.evaluate((b64) => {
      const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
      const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }))
      ;(window as PlayerWindow).__player.store
        .getState()
        .setMedia({ url, name: 'perf.mp4' })
    }, videoBase64)

    await page.waitForFunction(() => {
      const v = document.querySelector('video')
      return v && v.readyState >= 2 && Number.isFinite(v.duration)
    })

    // Mount comments so DensityBins, ProgressBar, and TimeDisplay are all present.
    await page.evaluate((comments) => {
      ;(window as PlayerWindow).__player.store
        .getState()
        .setComments(comments, { label: 'perf', count: comments.length })
    }, COMMENTS)
    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.pause()
    )

    // Leave stage with pointer so controls hide immediately.
    const bar = page.locator('[data-controls-bar]')
    await page.locator('[data-player-stage]').dispatchEvent('mouseleave')
    await expect(bar).toHaveCSS('opacity', '0')

    // Record any DOM mutations inside hidden [data-controls-bar] during time ticks.
    await page.evaluate(() => {
      const el = document.querySelector('[data-controls-bar]')
      const win = window as unknown as { __barMutations: number }
      win.__barMutations = 0
      if (!el) return
      const obs = new MutationObserver((records) => {
        win.__barMutations += records.length
      })
      obs.observe(el, {
        attributes: true,
        characterData: true,
        childList: true,
        subtree: true,
      })
      ;(window as unknown as { __barObs?: MutationObserver }).__barObs = obs
    })

    await page.evaluate(() => {
      const store = (window as PlayerWindow).__player.store.getState()
      for (const t of [1, 2, 3, 4, 5, 6]) {
        store.patchPlayback({ currentTime: t })
      }
    })
    await page.waitForTimeout(100)
    const hiddenMutations = await page.evaluate(() => {
      const w = window as unknown as {
        __barMutations: number
        __barObs?: MutationObserver
      }
      w.__barObs?.disconnect()
      return w.__barMutations
    })
    expect(hiddenMutations).toBe(0)

    // Revealing controls immediately reflects the latest time.
    await page.mouse.move(640, 400)
    await expect(bar).toHaveCSS('opacity', '1')
    await expect(bar.getByText('0:06', { exact: true })).toBeVisible()

    // Check WebGPU upscale idle rAF sleep while paused (when adapter exists).
    const hasGpu = await page.evaluate(async () => {
      const nav = navigator as Navigator & {
        gpu?: { requestAdapter: () => Promise<unknown> }
      }
      if (!nav.gpu) return false
      try {
        return Boolean(await nav.gpu.requestAdapter())
      } catch {
        return false
      }
    })
    if (!hasGpu) return

    await page.evaluate(() => {
      ;(window as PlayerWindow).__player.store
        .getState()
        .updateUpscale({ enabled: true })
    })
    await expect
      .poll(
        () =>
          page.evaluate(
            () =>
              (window as PlayerWindow).__player.store.getState().upscaleStatus
          ),
        { timeout: 60_000 }
      )
      .toBe('active')

    // Unmount danmaku so only the upscale presentation loop could use rAF.
    await page.evaluate(() =>
      (window as PlayerWindow).__player.store.getState().clearDanmaku()
    )
    await page.waitForTimeout(300)

    // Spy on window.requestAnimationFrame while paused: should settle to 0 calls.
    await page.evaluate(() => {
      const orig = window.requestAnimationFrame.bind(window)
      const w = window as unknown as {
        __rafCount: number
        __origRaf: typeof window.requestAnimationFrame
      }
      w.__rafCount = 0
      w.__origRaf = orig
      window.requestAnimationFrame = (cb) => {
        w.__rafCount += 1
        return orig(cb)
      }
    })
    await page.waitForTimeout(350)
    const pausedRafs = await page.evaluate(
      () => (window as unknown as { __rafCount: number }).__rafCount
    )
    expect(pausedRafs).toBe(0)

    // Seeking while paused wakes presentation briefly to paint the new frame,
    // then settles back to 0.
    await page.evaluate(() =>
      (window as PlayerWindow).__player.commands.seekTo(4)
    )
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as unknown as { __rafCount: number }).__rafCount
        )
      )
      .toBeGreaterThan(0)
    await page.waitForTimeout(250)
    const afterSeekA = await page.evaluate(
      () => (window as unknown as { __rafCount: number }).__rafCount
    )
    await page.waitForTimeout(300)
    const afterSeekB = await page.evaluate(
      () => (window as unknown as { __rafCount: number }).__rafCount
    )
    expect(afterSeekB).toBe(afterSeekA)

    // Playing resumes active rAF presentation.
    await page.evaluate(() => (window as PlayerWindow).__player.commands.play())
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as unknown as { __rafCount: number }).__rafCount
        )
      )
      .toBeGreaterThan(afterSeekB + 3)

    await page.evaluate(() => {
      const w = window as unknown as {
        __origRaf?: typeof window.requestAnimationFrame
      }
      if (w.__origRaf) window.requestAnimationFrame = w.__origRaf
    })
  })
})
