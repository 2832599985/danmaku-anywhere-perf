import { expect, test } from '@playwright/test'
import type { PlayerCommands } from '../src/player/commands'
import type { usePlayerStore } from '../src/store/playerStore'

type PlayerWindow = Window & {
  __player: { commands: PlayerCommands; store: typeof usePlayerStore }
}

// Use a local, moving 2560x1440 clip, without committing large media to Git.
test('Framegen preserves 1080p content and hot-switches native 2K', async ({
  page,
}) => {
  const clip = process.env.PLAYER_FI_1440P_CLIP
  test.skip(!clip, 'Set PLAYER_FI_1440P_CLIP to a 1440p MP4')
  const errors: string[] = []
  page.on('console', (msg) => {
    if (/Framegen|WebGPU|validation error/i.test(msg.text()))
      console.log(msg.text())
    if (/validation error|uncaptured error|device lost/i.test(msg.text()))
      errors.push(msg.text())
  })
  await page.route('**/fi-test.mp4', (route) =>
    route.fulfill({ path: clip, contentType: 'video/mp4' })
  )
  await page.goto('/')
  await page.evaluate(async () => {
    const p = (window as PlayerWindow).__player
    const url = URL.createObjectURL(await (await fetch('/fi-test.mp4')).blob())
    p.store.getState().setMedia({ url, name: 'fi-test.mp4' })
  })
  const video = page.locator('video').first()
  await expect
    .poll(() => video.evaluate((v) => (v as HTMLVideoElement).videoHeight))
    .toBe(1440)
  await video.evaluate((el) => {
    const v = el as HTMLVideoElement
    v.loop = true
    v.muted = true
    return v.play()
  })
  const canvas = page.locator('canvas[data-danmaku-anywhere-upscale="true"]')
  for (const resolution of ['1080p', '2k', '720p'] as const) {
    await page.evaluate((resolution) => {
      ;(window as PlayerWindow).__player.store.getState().updateUpscale({
        enabled: true,
        performanceTier: 'performance',
        targetResolution: '2k',
        frameInterpolation: {
          enabled: true,
          resolution,
          mode: 'multiplier',
          multiplier: 2,
        },
      })
    }, resolution)
    const size = {
      '1080p': '1920x1080',
      '2k': '2560x1440',
      '720p': '1280x720',
    }[resolution]
    await expect(canvas).toHaveAttribute(
      'data-danmaku-anywhere-frame-interpolation-size',
      size,
      { timeout: 45000 }
    )
    await expect(canvas).toHaveAttribute(
      'data-danmaku-anywhere-frame-interpolation-generated',
      /^[1-9]\d*$/,
      { timeout: 30000 }
    )
    await expect
      .poll(
        () =>
          page.evaluate(() => {
            const stats = (window as PlayerWindow).__player.store.getState()
              .upscaleStats
            const fi = stats?.interpolation
            return fi && stats.generatedFps > 0
              ? `${fi.width}x${fi.height}`
              : ''
          }),
        { timeout: 20000 }
      )
      .toBe(size)
    const samples = await page.evaluate(() => {
      const { store } = (window as PlayerWindow).__player
      return new Promise<number[]>((resolve) => {
        const fps: number[] = []
        const stop = store.subscribe((state, previous) => {
          if (
            state.upscaleStats &&
            previous.upscaleStats !== state.upscaleStats
          ) {
            fps.push(state.upscaleStats.fps)
            if (fps.length === 3) {
              stop()
              resolve(fps)
            }
          }
        })
      })
    })
    console.log(`Presented FPS at ${size}: ${samples.join(', ')}`)
  }
  expect(errors).toEqual([])
})
