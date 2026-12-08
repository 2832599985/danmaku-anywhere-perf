import type { CommentEntity } from '@danmaku-anywhere/danmaku-converter'
import {
  type DanmakuOptions,
  DanmakuRenderer,
  type DanmakuRenderProps,
} from '@danmaku-anywhere/danmaku-engine'
import { useEffect, useRef } from 'react'

class VirtualMediaClock extends EventTarget {
  currentTime = 0
  paused = true
}

const FONT_SIZE_PX = 25
const TEXT_BOX_RATIO = 1.15
const LINE_HEIGHT_MULTIPLIER = 1.45
const BASE_SPEED = 1.0

const buildConfig = (
  visible: boolean,
  rate: number
): Partial<DanmakuOptions> => ({
  show: visible,
  style: {
    opacity: 0.94,
    fontSize: FONT_SIZE_PX,
    fontFamily:
      '"Noto Sans SC", "Microsoft YaHei", "PingFang SC", system-ui, sans-serif',
    lineHeight: TEXT_BOX_RATIO,
  },
  trackHeight: Math.ceil(FONT_SIZE_PX * LINE_HEIGHT_MULTIPLIER),
  speed: BASE_SPEED * Math.max(0.25, rate),
  area: { yStart: 6, yEnd: 88, xStart: 0, xEnd: 100 },
  maxOnScreen: 500,
  overlap: 0,
  offset: 0,
})

const renderDanmaku = (node: HTMLElement, props: DanmakuRenderProps): void => {
  const { text, mode, color, gradient } = props
  const inner = document.createElement('div')
  let className = `da-danmaku da-danmaku-${mode} da-danmaku-text-shadow`
  if (gradient) {
    className += gradient.stroke
      ? ' da-danmaku-gradient-stroke'
      : ' da-danmaku-gradient'
  }
  inner.className = className
  inner.textContent = text
  inner.style.pointerEvents = 'none'
  inner.style.setProperty('--color', color)
  if (gradient) {
    inner.style.setProperty('--gradient-start', gradient.start)
    inner.style.setProperty('--gradient-end', gradient.end)
    inner.style.setProperty(
      '--gradient-stroke',
      gradient.stroke ? '2px' : '0px'
    )
  }
  node.appendChild(inner)
}

export interface DanmakuLayerProps {
  comments: CommentEntity[]
  currentTime: number
  duration: number
  playing: boolean
  rate: number
  danmakuVisible: boolean
}

/**
 * Transparent DOM danmaku overlay driven by @danmaku-anywhere/danmaku-engine.
 * Uses a VirtualMediaClock (zero <video>, zero WebGPU) and runs local rAF
 * interpolation strictly while `playing && comments.length > 0 && danmakuVisible`.
 */
export const DanmakuLayer = ({
  comments,
  currentTime,
  duration,
  playing,
  rate,
  danmakuVisible,
}: DanmakuLayerProps) => {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const rendererRef = useRef<DanmakuRenderer | null>(null)
  const clockRef = useRef<VirtualMediaClock | null>(null)
  const rafIdRef = useRef<number | null>(null)

  const anchorTimeRef = useRef(currentTime)
  const anchorPerfRef = useRef(performance.now())
  const latestTimeRef = useRef(currentTime)
  const durationRef = useRef(duration)
  const playingRef = useRef(playing)
  const rateRef = useRef(rate)
  const visibleRef = useRef(danmakuVisible)

  latestTimeRef.current = currentTime
  durationRef.current = duration
  playingRef.current = playing
  rateRef.current = rate
  visibleRef.current = danmakuVisible

  if (!rendererRef.current) {
    rendererRef.current = new DanmakuRenderer(renderDanmaku)
  }
  if (!clockRef.current) {
    clockRef.current = new VirtualMediaClock()
  }

  // Mount/unmount DanmakuRenderer whenever comment list changes.
  useEffect(() => {
    const container = containerRef.current
    const renderer = rendererRef.current
    const clock = clockRef.current
    if (!container || !renderer || !clock) return

    if (comments.length === 0) {
      renderer.destroy()
      return
    }

    clock.currentTime = latestTimeRef.current
    clock.paused = !(playingRef.current && visibleRef.current)
    anchorTimeRef.current = latestTimeRef.current
    anchorPerfRef.current = performance.now()

    renderer.create(
      container,
      clock as unknown as HTMLMediaElement,
      comments,
      buildConfig(visibleRef.current, rateRef.current)
    )
    if (visibleRef.current) renderer.show()
    else renderer.hide()

    return () => {
      renderer.destroy()
    }
  }, [comments])

  // ResizeObserver keeps track geometry aligned on window resize/fullscreen.
  useEffect(() => {
    const container = containerRef.current
    const renderer = rendererRef.current
    if (!container || !renderer) return

    let resizePending = false
    const observer = new ResizeObserver(() => {
      if (resizePending || !renderer.created) return
      resizePending = true
      queueMicrotask(() => {
        resizePending = false
        if (renderer.created) renderer.resize()
      })
    })
    observer.observe(container)

    return () => {
      observer.disconnect()
    }
  }, [])

  // Sync backend currentTime snapshots into the VirtualMediaClock.
  useEffect(() => {
    const renderer = rendererRef.current
    const clock = clockRef.current
    if (!clock) return

    const delta = currentTime - clock.currentTime
    anchorTimeRef.current = currentTime
    anchorPerfRef.current = performance.now()

    if (!playing) {
      if (Math.abs(delta) > 0.05) {
        clock.currentTime = currentTime
        if (renderer?.created && danmakuVisible) {
          clock.dispatchEvent(new Event('seeking'))
        }
      }
      return
    }

    // Re-seek cleanly on large backward/forward jumps during playback.
    if (delta < -0.25 || delta > 0.75) {
      clock.currentTime = currentTime
      if (renderer?.created && danmakuVisible) {
        clock.dispatchEvent(new Event('seeking'))
      }
    }
  }, [currentTime, playing, danmakuVisible])

  // Update engine scroll speed when playback rate changes.
  useEffect(() => {
    const renderer = rendererRef.current
    const clock = clockRef.current
    if (!renderer?.created || !clock) return

    anchorTimeRef.current = clock.currentTime
    anchorPerfRef.current = performance.now()
    renderer.updateConfig(buildConfig(danmakuVisible, rate))
  }, [rate, danmakuVisible])

  // Strictly run local rAF clock interpolation ONLY while playing && comments.length > 0 && danmakuVisible.
  useEffect(() => {
    const renderer = rendererRef.current
    const clock = clockRef.current

    const stopRaf = () => {
      if (rafIdRef.current !== null) {
        window.cancelAnimationFrame(rafIdRef.current)
        rafIdRef.current = null
      }
    }

    const shouldRun = playing && comments.length > 0 && danmakuVisible

    if (!shouldRun) {
      stopRaf()
      if (clock && renderer?.created) {
        if (!danmakuVisible) {
          renderer.hide()
        }
        if (!clock.paused) {
          clock.paused = true
          clock.currentTime = latestTimeRef.current
          clock.dispatchEvent(new Event('pause'))
        }
      }
      return stopRaf
    }

    if (clock && renderer?.created) {
      renderer.show()
      const wasPaused = clock.paused
      const drift = Math.abs(latestTimeRef.current - clock.currentTime)
      clock.paused = false
      clock.currentTime = latestTimeRef.current
      anchorTimeRef.current = latestTimeRef.current
      anchorPerfRef.current = performance.now()

      if (wasPaused) {
        clock.dispatchEvent(new Event('play'))
      }
      if (drift > 0.25) {
        clock.dispatchEvent(new Event('seeking'))
      }
    }

    const tick = (now: number) => {
      if (!clockRef.current || !playingRef.current || !visibleRef.current) {
        rafIdRef.current = null
        return
      }
      const elapsedSec = (now - anchorPerfRef.current) / 1000
      const rawNext = Math.max(
        0,
        anchorTimeRef.current + elapsedSec * Math.max(0.1, rateRef.current)
      )
      const clamped =
        durationRef.current > 0
          ? Math.min(durationRef.current, rawNext)
          : rawNext
      clockRef.current.currentTime = clamped
      clockRef.current.dispatchEvent(new Event('timeupdate'))
      rafIdRef.current = window.requestAnimationFrame(tick)
    }

    rafIdRef.current = window.requestAnimationFrame(tick)
    return stopRaf
  }, [playing, comments.length, danmakuVisible])

  return (
    <div
      ref={containerRef}
      className="danmaku-stage"
      data-danmaku-active={
        playing && comments.length > 0 && danmakuVisible ? 'true' : 'false'
      }
      aria-hidden="true"
    />
  )
}
