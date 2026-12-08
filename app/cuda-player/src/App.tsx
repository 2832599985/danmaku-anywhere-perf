import type { CommentEntity } from '@danmaku-anywhere/danmaku-converter'
import {
  type ChangeEvent,
  type DragEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react'
import { CompareOverlay } from '@/components/CompareOverlay'
import { ControlBar } from '@/components/ControlBar'
import { DanmakuLayer } from '@/components/DanmakuLayer'
import { EmptyState } from '@/components/EmptyState'
import { AlertCircleIcon } from '@/components/Icons'
import { TelemetryHud } from '@/components/TelemetryHud'
import { TopBar } from '@/components/TopBar'
import {
  engineCheckRuntime,
  engineGetState,
  engineGetTelemetry,
  engineOpen,
  enginePause,
  enginePlay,
  engineScreenshot,
  engineSeek,
  engineSetCompare,
  engineSetEnhance,
  engineSetMuted,
  engineSetRate,
  engineSetVolume,
  engineTakeLaunchArgsOnce,
  engineTogglePlay,
  engineWindowClose,
  engineWindowMinimize,
  engineWindowSetFullscreen,
  engineWindowStartDragging,
  engineWindowToggleMaximize,
  isTauriRuntime,
  listenDragDrop,
  listenGpuTelemetry,
  listenPlaybackState,
  pickDanmakuFile,
  pickScreenshotSavePath,
  pickVideoFile,
  readLocalTextFile,
} from '@/lib/tauriIpc'
import type {
  EnhanceConfig,
  PipelineTelemetry,
  PlaybackStateSnapshot,
  RuntimeCheckResult,
} from '@/types/ipc'
import {
  DEFAULT_ENHANCE_CONFIG,
  deriveLegacyAiMode,
  formatFiStatus,
  formatSrStatus,
  INITIAL_PLAYBACK_STATE,
  INITIAL_RUNTIME_STATUS,
  INITIAL_TELEMETRY,
  RATE_OPTIONS,
  SR_QUALITY_OPTIONS,
} from '@/types/ipc'
import {
  isDanmakuPath,
  isVideoPath,
  parseDanmakuText,
  pathBasename,
} from '@/utils/danmaku'
import { decodeTextBytes } from '@/utils/decodeText'

const CHROME_IDLE_MS = 2500

interface OsdNotice {
  id: number
  text: string
}

const clamp01 = (v: number): number => Math.min(1, Math.max(0, v))
const clampSplit = (v: number): number => Math.min(0.98, Math.max(0.02, v))

const normalizeSnapshot = (
  snap: PlaybackStateSnapshot
): PlaybackStateSnapshot => ({
  ...snap,
  enhance: snap.enhance ?? DEFAULT_ENHANCE_CONFIG,
})

export const App = () => {
  const isTauri = isTauriRuntime()

  const [playback, setPlayback] = useState<PlaybackStateSnapshot>(
    INITIAL_PLAYBACK_STATE
  )
  const [telemetry, setTelemetry] =
    useState<PipelineTelemetry>(INITIAL_TELEMETRY)
  const [runtime, setRuntime] = useState<RuntimeCheckResult>(
    INITIAL_RUNTIME_STATUS
  )
  const [runtimeChecked, setRuntimeChecked] = useState(false)

  const [comments, setComments] = useState<CommentEntity[]>([])
  const [danmakuName, setDanmakuName] = useState<string | null>(null)
  const [danmakuVisible, setDanmakuVisible] = useState(true)
  const [telemetryVisible, setTelemetryVisible] = useState(true)
  const [fullscreen, setFullscreen] = useState(false)

  const [chromeVisible, setChromeVisible] = useState(true)
  const [isDraggingOver, setIsDraggingOver] = useState(false)
  const [draggingControl, setDraggingControl] = useState(false)
  const [draggingCompare, setDraggingCompare] = useState(false)
  const [popoverOpen, setPopoverOpen] = useState(false)
  const [hoveringChrome, setHoveringChrome] = useState(false)
  const [optimisticCompareRatio, setOptimisticCompareRatio] = useState<
    number | null
  >(null)
  const [localError, setLocalError] = useState<string | null>(null)
  const [screenshotPending, setScreenshotPending] = useState(false)
  const [osd, setOsd] = useState<OsdNotice | null>(null)

  const danmakuFileInputRef = useRef<HTMLInputElement | null>(null)
  const idleTimerRef = useRef<number | null>(null)
  const osdTimerRef = useRef<number | null>(null)
  const osdSeqRef = useRef(0)
  const stageClickTimerRef = useRef<number | null>(null)
  const compareRafRef = useRef<number | null>(null)
  const pendingCompareRatioRef = useRef<number | null>(null)
  const lastCompareDragAtRef = useRef(0)
  const enhanceFlushingRef = useRef(false)
  const enhanceSeqRef = useRef(0)
  const latestEnhanceRef = useRef<EnhanceConfig>(DEFAULT_ENHANCE_CONFIG)

  const playbackRef = useRef(playback)
  playbackRef.current = playback
  const draggingCompareRef = useRef(draggingCompare)
  draggingCompareRef.current = draggingCompare
  const telemetryVisibleRef = useRef(telemetryVisible)
  telemetryVisibleRef.current = telemetryVisible
  const danmakuVisibleRef = useRef(danmakuVisible)
  danmakuVisibleRef.current = danmakuVisible
  const fullscreenRef = useRef(fullscreen)
  fullscreenRef.current = fullscreen

  const showOsd = useCallback((text: string) => {
    osdSeqRef.current += 1
    setOsd({ id: osdSeqRef.current, text })
    if (osdTimerRef.current !== null) {
      window.clearTimeout(osdTimerRef.current)
    }
    osdTimerRef.current = window.setTimeout(() => {
      setOsd(null)
      osdTimerRef.current = null
    }, 1100)
  }, [])

  const applyDanmakuText = useCallback(
    async (text: string, label: string) => {
      try {
        const parsed = await parseDanmakuText(text)
        setComments(parsed.comments)
        setDanmakuName(label)
        setDanmakuVisible(true)
        setLocalError(null)
        showOsd(
          `已挂载 ${parsed.comments.length.toLocaleString()} 条弹幕 (${parsed.format === 'bilibili-xml' ? 'XML' : 'JSON'})`
        )
      } catch (error) {
        const msg = error instanceof Error ? error.message : '弹幕文件解析失败'
        setLocalError(msg)
        showOsd('弹幕解析失败')
      }
    },
    [showOsd]
  )

  const openVideoPath = useCallback(
    async (filePath: string) => {
      setLocalError(null)
      if (!isTauri) {
        const name = pathBasename(filePath)
        setPlayback((prev) => ({
          ...prev,
          playing: true,
          currentTime: 0,
          duration: 120,
          videoWidth: 1920,
          videoHeight: 1080,
          filePath,
          fileName: name,
          error: null,
        }))
        showOsd(`打开：${name}`)
        return
      }
      try {
        const snap = await engineOpen(filePath)
        if (snap) {
          setPlayback(normalizeSnapshot(snap))
          setLocalError(snap.error)
          showOsd(`播放：${snap.fileName ?? pathBasename(filePath)}`)
        }
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(msg)
        showOsd('视频打开失败')
      }
    },
    [isTauri, showOsd]
  )

  const openDanmakuPath = useCallback(
    async (filePath: string) => {
      try {
        const text = await readLocalTextFile(filePath)
        await applyDanmakuText(text, pathBasename(filePath))
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(`读取弹幕失败：${msg}`)
      }
    },
    [applyDanmakuText]
  )

  useEffect(() => {
    let active = true
    const unlistenState = listenPlaybackState((snap) => {
      if (!active) return
      const normalized = normalizeSnapshot(snap)
      setPlayback((prev) => ({
        ...normalized,
        enhance: enhanceFlushingRef.current
          ? latestEnhanceRef.current
          : normalized.enhance,
        aiMode: enhanceFlushingRef.current
          ? deriveLegacyAiMode(latestEnhanceRef.current)
          : normalized.aiMode,
        compare: draggingCompareRef.current ? prev.compare : normalized.compare,
      }))
      if (!enhanceFlushingRef.current) {
        latestEnhanceRef.current = normalized.enhance
      }
      if (snap.error) setLocalError(snap.error)
      if (
        !draggingCompareRef.current &&
        performance.now() - lastCompareDragAtRef.current > 180
      ) {
        setOptimisticCompareRatio(null)
      }
    })
    const unlistenTel = listenGpuTelemetry((tel) => {
      if (!active) return
      setTelemetry(tel)
    })

    const unlistenDrop = listenDragDrop((payload) => {
      if (!active) return
      if (payload.type === 'enter' || payload.type === 'over') {
        setIsDraggingOver(true)
        return
      }
      setIsDraggingOver(false)
      if (payload.type === 'drop' && payload.paths.length > 0) {
        const videoPath = payload.paths.find((p) => isVideoPath(p))
        const dmkPath = payload.paths.find((p) => isDanmakuPath(p))
        if (dmkPath) void openDanmakuPath(dmkPath)
        if (videoPath) void openVideoPath(videoPath)
        if (!videoPath && !dmkPath) {
          setLocalError(`不支持的文件类型：${pathBasename(payload.paths[0])}`)
        }
      }
    })

    void (async () => {
      const [rt, initSnap, initTel, launchArgs] = await Promise.all([
        engineCheckRuntime().catch(() => INITIAL_RUNTIME_STATUS),
        engineGetState().catch(() => INITIAL_PLAYBACK_STATE),
        engineGetTelemetry().catch(() => INITIAL_TELEMETRY),
        engineTakeLaunchArgsOnce(),
      ])
      if (!active) return
      setRuntime(rt)
      setRuntimeChecked(true)
      const normalizedInit = normalizeSnapshot(initSnap)
      if (!enhanceFlushingRef.current) {
        latestEnhanceRef.current = normalizedInit.enhance
      }
      setPlayback(normalizedInit)
      setTelemetry(initTel)
      if (launchArgs.danmakuPath) {
        void openDanmakuPath(launchArgs.danmakuPath)
      }
      if (launchArgs.videoPath) {
        void openVideoPath(launchArgs.videoPath)
      }
    })()

    return () => {
      active = false
      unlistenState()
      unlistenTel()
      unlistenDrop()
    }
  }, [openDanmakuPath, openVideoPath])

  const shouldPinChrome =
    !playback.filePath ||
    !playback.playing ||
    draggingControl ||
    draggingCompare ||
    popoverOpen ||
    hoveringChrome

  const resetIdleTimer = useCallback(() => {
    setChromeVisible(true)
    if (idleTimerRef.current !== null) {
      window.clearTimeout(idleTimerRef.current)
      idleTimerRef.current = null
    }
    if (!shouldPinChrome) {
      idleTimerRef.current = window.setTimeout(() => {
        setChromeVisible(false)
        idleTimerRef.current = null
      }, CHROME_IDLE_MS)
    }
  }, [shouldPinChrome])

  useEffect(() => {
    resetIdleTimer()
    return () => {
      if (idleTimerRef.current !== null) {
        window.clearTimeout(idleTimerRef.current)
        idleTimerRef.current = null
      }
    }
  }, [resetIdleTimer])

  useEffect(() => {
    return () => {
      if (osdTimerRef.current !== null) {
        window.clearTimeout(osdTimerRef.current)
      }
      if (stageClickTimerRef.current !== null) {
        window.clearTimeout(stageClickTimerRef.current)
      }
      if (compareRafRef.current !== null) {
        window.cancelAnimationFrame(compareRafRef.current)
      }
    }
  }, [])

  const handleOpenVideo = useCallback(async () => {
    if (!isTauri) {
      showOsd('桌面端原生打开：请先通过 Tauri 启动')
      return
    }
    try {
      const selected = await pickVideoFile()
      if (selected) {
        await openVideoPath(selected)
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      setLocalError(msg)
    }
  }, [isTauri, openVideoPath, showOsd])

  const handleLoadDanmaku = useCallback(async () => {
    if (!isTauri) {
      danmakuFileInputRef.current?.click()
      return
    }
    try {
      const selected = await pickDanmakuFile()
      if (selected) {
        await openDanmakuPath(selected)
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      setLocalError(msg)
    }
  }, [isTauri, openDanmakuPath])

  const handleDanmakuInputChange = useCallback(
    async (event: ChangeEvent<HTMLInputElement>) => {
      const file = event.target.files?.[0]
      event.target.value = ''
      if (!file) return
      const bytes = new Uint8Array(await file.arrayBuffer())
      const text = decodeTextBytes(bytes)
      await applyDanmakuText(text, file.name)
    },
    [applyDanmakuText]
  )

  const handleClearDanmaku = useCallback(() => {
    setComments([])
    setDanmakuName(null)
    showOsd('已清空弹幕')
  }, [showOsd])

  const handleTogglePlay = useCallback(() => {
    if (!playbackRef.current.filePath) return
    const nextPlaying = !playbackRef.current.playing
    setPlayback((prev) => ({ ...prev, playing: nextPlaying }))
    showOsd(nextPlaying ? '播放' : '暂停')
    if (isTauri) {
      void engineTogglePlay().then((snap) => {
        if (snap) setPlayback(normalizeSnapshot(snap))
      })
    }
  }, [isTauri, showOsd])

  const handleSeek = useCallback(
    (seconds: number) => {
      if (!playbackRef.current.filePath) return
      const target = Math.max(
        0,
        Math.min(playbackRef.current.duration || seconds, seconds)
      )
      setPlayback((prev) => ({ ...prev, currentTime: target }))
      if (isTauri) {
        void engineSeek(target).then((snap) => {
          if (snap) setPlayback(normalizeSnapshot(snap))
        })
      }
    },
    [isTauri]
  )

  const handleVolumeChange = useCallback(
    (vol: number) => {
      const clamped = clamp01(vol)
      const nextMuted = clamped === 0
      setPlayback((prev) => ({ ...prev, volume: clamped, muted: nextMuted }))
      showOsd(nextMuted ? '静音' : `音量 ${Math.round(clamped * 100)}%`)
      if (isTauri) {
        void engineSetVolume(clamped).then((snap) => {
          if (snap) setPlayback(normalizeSnapshot(snap))
        })
        if (playbackRef.current.muted !== nextMuted) {
          void engineSetMuted(nextMuted).then((snap) => {
            if (snap) setPlayback(normalizeSnapshot(snap))
          })
        }
      }
    },
    [isTauri, showOsd]
  )

  const handleToggleMute = useCallback(() => {
    const nextMuted = !playbackRef.current.muted
    setPlayback((prev) => ({ ...prev, muted: nextMuted }))
    showOsd(
      nextMuted
        ? '静音'
        : `取消静音 (${Math.round(playbackRef.current.volume * 100)}%)`
    )
    if (isTauri) {
      void engineSetMuted(nextMuted).then((snap) => {
        if (snap) setPlayback(normalizeSnapshot(snap))
      })
    }
  }, [isTauri, showOsd])

  const handleRateChange = useCallback(
    (rate: number) => {
      setPlayback((prev) => ({ ...prev, rate }))
      showOsd(`倍速 ${rate}×`)
      if (isTauri) {
        void engineSetRate(rate).then((snap) => {
          if (snap) setPlayback(normalizeSnapshot(snap))
        })
      }
    },
    [isTauri, showOsd]
  )

  const flushEnhanceQueue = useCallback(async () => {
    if (enhanceFlushingRef.current) return
    enhanceFlushingRef.current = true
    try {
      while (true) {
        const sentSeq = enhanceSeqRef.current
        const target = latestEnhanceRef.current
        const snap = await engineSetEnhance(target)
        if (enhanceSeqRef.current === sentSeq) {
          if (snap) {
            const normalized = normalizeSnapshot(snap)
            latestEnhanceRef.current = normalized.enhance
            setPlayback(normalized)
          }
          break
        }
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      setLocalError(msg)
    } finally {
      enhanceFlushingRef.current = false
    }
  }, [])

  const handleUpdateEnhance = useCallback(
    (patch: Partial<EnhanceConfig>) => {
      const prevCfg = enhanceFlushingRef.current
        ? latestEnhanceRef.current
        : (playbackRef.current.enhance ?? DEFAULT_ENHANCE_CONFIG)
      const next: EnhanceConfig = { ...prevCfg, ...patch }
      const nextAiMode = deriveLegacyAiMode(next)
      latestEnhanceRef.current = next
      enhanceSeqRef.current += 1
      setPlayback((prev) => ({
        ...prev,
        enhance: next,
        aiMode: nextAiMode,
      }))

      const parts: string[] = []
      if (
        patch.srEnabled !== undefined ||
        patch.srQuality !== undefined ||
        patch.targetScale !== undefined
      ) {
        parts.push(
          next.srEnabled ? `画质：${formatSrStatus(next)}` : '画质增强：关'
        )
      }
      if (
        patch.fiEnabled !== undefined ||
        patch.fiMode !== undefined ||
        patch.fiMultiplier !== undefined ||
        patch.fiTargetFps !== undefined
      ) {
        parts.push(
          next.fiEnabled ? `补帧：${formatFiStatus(next)}` : '补帧：关'
        )
      }
      if (parts.length > 0) {
        showOsd(parts.join(' · '))
      }

      if (isTauri) {
        void flushEnhanceQueue()
      }
    },
    [flushEnhanceQueue, isTauri, showOsd]
  )

  const handleToggleCompare = useCallback(() => {
    const current = playbackRef.current.compare
    const nextEnabled = !current.enabled
    setPlayback((prev) => ({
      ...prev,
      compare: { ...prev.compare, enabled: nextEnabled },
    }))
    showOsd(nextEnabled ? 'A/B 对比开启' : 'A/B 对比关闭')
    if (isTauri) {
      void engineSetCompare(nextEnabled, current.splitRatio).then((snap) => {
        if (snap) setPlayback(normalizeSnapshot(snap))
      })
    }
  }, [isTauri, showOsd])

  const handleCompareRatioChange = useCallback(
    (ratio: number) => {
      const clamped = clampSplit(ratio)
      lastCompareDragAtRef.current = performance.now()
      setOptimisticCompareRatio(clamped)
      setPlayback((prev) => ({
        ...prev,
        compare: { enabled: true, splitRatio: clamped },
      }))
      pendingCompareRatioRef.current = clamped
      if (isTauri && compareRafRef.current === null) {
        compareRafRef.current = window.requestAnimationFrame(() => {
          compareRafRef.current = null
          const latest = pendingCompareRatioRef.current
          if (latest === null) return
          pendingCompareRatioRef.current = null
          void engineSetCompare(true, latest).then((snap) => {
            if (snap && !draggingCompareRef.current) {
              setPlayback(normalizeSnapshot(snap))
            }
          })
        })
      }
    },
    [isTauri]
  )

  const handleToggleDanmaku = useCallback(() => {
    const next = !danmakuVisibleRef.current
    setDanmakuVisible(next)
    showOsd(next ? '弹幕开启' : '弹幕关闭')
  }, [showOsd])

  const handleToggleTelemetry = useCallback(() => {
    const next = !telemetryVisibleRef.current
    setTelemetryVisible(next)
    showOsd(next ? '性能 HUD 开启' : '性能 HUD 关闭')
  }, [showOsd])

  const handleSetFullscreen = useCallback(
    (next: boolean) => {
      setFullscreen(next)
      showOsd(next ? '全屏' : '退出全屏')
      if (isTauri) {
        void engineWindowSetFullscreen(next)
      } else if (next && !document.fullscreenElement) {
        void document.documentElement
          .requestFullscreen?.()
          .catch(() => undefined)
      } else if (!next && document.fullscreenElement) {
        void document.exitFullscreen?.().catch(() => undefined)
      }
    },
    [isTauri, showOsd]
  )

  const handleToggleFullscreen = useCallback(() => {
    handleSetFullscreen(!fullscreenRef.current)
  }, [handleSetFullscreen])

  const runScreenshot = useCallback(
    async (savePath: string | null) => {
      if (!playbackRef.current.filePath || screenshotPending) return
      if (!isTauri) {
        showOsd('截图已触发 (原生 GPU Capture)')
        return
      }
      setScreenshotPending(true)
      try {
        const result = await engineScreenshot(savePath)
        const parts = [`${result.width}×${result.height}`]
        if (result.copiedToClipboard) parts.push('已写入剪贴板')
        if (result.savedPath) {
          parts.push(`已保存 ${pathBasename(result.savedPath)}`)
        }
        showOsd(`截图成功：${parts.join(' · ')}`)
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(msg)
        showOsd('GPU 截图失败')
      } finally {
        setScreenshotPending(false)
      }
    },
    [isTauri, screenshotPending, showOsd]
  )

  const handleSaveScreenshotAs = useCallback(async () => {
    if (!playbackRef.current.filePath || !isTauri) return
    const base = playbackRef.current.fileName
      ? playbackRef.current.fileName.replace(/\.[^.]+$/, '')
      : 'cuda-frame'
    const savePath = await pickScreenshotSavePath(`${base}-cuda.png`)
    if (savePath) {
      await runScreenshot(savePath)
    }
  }, [isTauri, runScreenshot])

  useEffect(() => {
    if (isTauri) return
    const handleFsChange = () => {
      setFullscreen(Boolean(document.fullscreenElement))
    }
    document.addEventListener('fullscreenchange', handleFsChange)
    return () =>
      document.removeEventListener('fullscreenchange', handleFsChange)
  }, [isTauri])

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.isContentEditable)
      ) {
        return
      }
      if (event.metaKey || event.altKey) return

      const lower = event.key.toLowerCase()
      resetIdleTimer()

      if (event.ctrlKey && lower === 'o') {
        event.preventDefault()
        void handleOpenVideo()
        return
      }
      if ((event.ctrlKey || event.shiftKey) && lower === 's') {
        event.preventDefault()
        void runScreenshot(null)
        return
      }
      if (event.ctrlKey) return

      switch (event.key) {
        case ' ':
        case 'k':
        case 'K':
          event.preventDefault()
          if (playbackRef.current.filePath) handleTogglePlay()
          break
        case 'ArrowLeft':
          event.preventDefault()
          handleSeek(
            playbackRef.current.currentTime - (event.shiftKey ? 15 : 5)
          )
          break
        case 'ArrowRight':
          event.preventDefault()
          handleSeek(
            playbackRef.current.currentTime + (event.shiftKey ? 15 : 5)
          )
          break
        case 'ArrowUp':
          event.preventDefault()
          handleVolumeChange(playbackRef.current.volume + 0.05)
          break
        case 'ArrowDown':
          event.preventDefault()
          handleVolumeChange(playbackRef.current.volume - 0.05)
          break
        case 'm':
        case 'M':
          event.preventDefault()
          handleToggleMute()
          break
        case 'd':
        case 'D':
          event.preventDefault()
          handleToggleDanmaku()
          break
        case 't':
        case 'T':
          event.preventDefault()
          handleToggleTelemetry()
          break
        case 'f':
        case 'F':
          event.preventDefault()
          if (!event.repeat) handleToggleFullscreen()
          break
        case 'c':
        case 'C':
          event.preventDefault()
          if (!event.repeat) handleToggleCompare()
          break
        case 'u':
        case 'U':
          event.preventDefault()
          if (!event.repeat) {
            handleUpdateEnhance({
              srEnabled: !playbackRef.current.enhance.srEnabled,
            })
          }
          break
        case 'i':
        case 'I':
          event.preventDefault()
          if (!event.repeat) {
            handleUpdateEnhance({
              fiEnabled: !playbackRef.current.enhance.fiEnabled,
            })
          }
          break
        case 'o':
        case 'O':
          event.preventDefault()
          void handleOpenVideo()
          break
        case 'Escape':
          if (!event.repeat && fullscreenRef.current) {
            event.preventDefault()
            handleSetFullscreen(false)
          }
          break
        case '[': {
          event.preventDefault()
          const idx = RATE_OPTIONS.findIndex(
            (r) => Math.abs(r - playbackRef.current.rate) < 0.01
          )
          if (idx > 0) handleRateChange(RATE_OPTIONS[idx - 1])
          break
        }
        case ']': {
          event.preventDefault()
          const idx = RATE_OPTIONS.findIndex(
            (r) => Math.abs(r - playbackRef.current.rate) < 0.01
          )
          if (idx >= 0 && idx < RATE_OPTIONS.length - 1) {
            handleRateChange(RATE_OPTIONS[idx + 1])
          }
          break
        }
        case '0':
          event.preventDefault()
          handleUpdateEnhance({ srEnabled: false, fiEnabled: false })
          break
        case '1':
        case '2':
        case '3':
        case '4': {
          const tier = SR_QUALITY_OPTIONS[Number(event.key) - 1]
          if (tier) {
            event.preventDefault()
            handleUpdateEnhance({ srEnabled: true, srQuality: tier.id })
          }
          break
        }
      }
    }

    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [
    handleOpenVideo,
    handleRateChange,
    handleSeek,
    handleSetFullscreen,
    handleToggleCompare,
    handleToggleDanmaku,
    handleToggleFullscreen,
    handleToggleMute,
    handleTogglePlay,
    handleToggleTelemetry,
    handleUpdateEnhance,
    handleVolumeChange,
    resetIdleTimer,
    runScreenshot,
  ])

  const handleStageClick = () => {
    if (!playback.filePath) return
    if (stageClickTimerRef.current !== null) {
      window.clearTimeout(stageClickTimerRef.current)
    }
    stageClickTimerRef.current = window.setTimeout(() => {
      stageClickTimerRef.current = null
      handleTogglePlay()
    }, 180)
  }

  const handleStageDoubleClick = () => {
    if (!playback.filePath) return
    if (stageClickTimerRef.current !== null) {
      window.clearTimeout(stageClickTimerRef.current)
      stageClickTimerRef.current = null
    }
    handleToggleFullscreen()
  }

  const handleDomDragOver = (event: DragEvent<HTMLDivElement>) => {
    if (isTauri) return
    event.preventDefault()
    setIsDraggingOver(true)
  }

  const handleDomDragLeave = (event: DragEvent<HTMLDivElement>) => {
    if (isTauri) return
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
      setIsDraggingOver(false)
    }
  }

  const handleDomDrop = async (event: DragEvent<HTMLDivElement>) => {
    if (isTauri) return
    event.preventDefault()
    setIsDraggingOver(false)
    const files = Array.from(event.dataTransfer.files)
    const dmk = files.find((f) => isDanmakuPath(f.name))
    if (dmk) {
      const bytes = new Uint8Array(await dmk.arrayBuffer())
      await applyDanmakuText(decodeTextBytes(bytes), dmk.name)
    }
  }

  const hasVideo = Boolean(playback.filePath)
  const displayedError = localError ?? playback.error
  const effectiveCompareRatio =
    optimisticCompareRatio ?? playback.compare.splitRatio

  void enginePlay
  void enginePause

  return (
    <div
      className={`ink-player-stage ${hasVideo && !chromeVisible ? 'is-cursor-hidden' : ''}`}
      data-player-stage=""
      data-has-video={hasVideo ? 'true' : 'false'}
      onMouseMove={resetIdleTimer}
      onMouseDown={resetIdleTimer}
      onClick={handleStageClick}
      onDoubleClick={handleStageDoubleClick}
      onDragOver={handleDomDragOver}
      onDragLeave={handleDomDragLeave}
      onDrop={(e) => void handleDomDrop(e)}
    >
      <input
        ref={danmakuFileInputRef}
        type="file"
        accept=".xml,.json,text/xml,application/xml,application/json"
        style={{ display: 'none' }}
        onChange={(e) => void handleDanmakuInputChange(e)}
      />

      <DanmakuLayer
        comments={comments}
        currentTime={playback.currentTime}
        duration={playback.duration}
        playing={playback.playing}
        rate={playback.rate}
        danmakuVisible={danmakuVisible}
      />

      {!hasVideo && (
        <EmptyState
          runtime={runtime}
          runtimeChecked={runtimeChecked}
          isDraggingOver={isDraggingOver}
          danmakuCount={comments.length}
          danmakuName={danmakuName}
          errorMessage={displayedError}
          onOpenVideo={() => void handleOpenVideo()}
          onLoadDanmaku={() => void handleLoadDanmaku()}
        />
      )}

      {hasVideo && (
        <CompareOverlay
          enabled={playback.compare.enabled}
          splitRatio={effectiveCompareRatio}
          onRatioChange={handleCompareRatioChange}
          onDragStateChange={setDraggingCompare}
        />
      )}

      {hasVideo && (
        <TelemetryHud
          visible={telemetryVisible && chromeVisible}
          telemetry={telemetry}
          aiMode={playback.aiMode}
          enhance={playback.enhance}
          videoWidth={playback.videoWidth}
          videoHeight={playback.videoHeight}
        />
      )}

      <TopBar
        visible={!hasVideo || chromeVisible}
        isTauri={isTauri}
        fullscreen={fullscreen}
        fileName={playback.fileName}
        videoWidth={playback.videoWidth}
        videoHeight={playback.videoHeight}
        enhance={playback.enhance}
        telemetry={telemetry}
        danmakuCount={comments.length}
        danmakuVisible={danmakuVisible}
        telemetryVisible={telemetryVisible}
        onOpenVideo={() => void handleOpenVideo()}
        onLoadDanmaku={() => void handleLoadDanmaku()}
        onToggleDanmaku={handleToggleDanmaku}
        onToggleTelemetry={handleToggleTelemetry}
        onToggleFullscreen={handleToggleFullscreen}
        onMinimize={() => void engineWindowMinimize()}
        onToggleMaximize={() => void engineWindowToggleMaximize()}
        onClose={() => void engineWindowClose()}
        onStartDrag={() => void engineWindowStartDragging()}
        onPointerHoverChange={setHoveringChrome}
      />

      {hasVideo && (
        <ControlBar
          visible={chromeVisible}
          hasVideo={hasVideo}
          playing={playback.playing}
          currentTime={playback.currentTime}
          duration={playback.duration}
          volume={playback.volume}
          muted={playback.muted}
          rate={playback.rate}
          sourceFps={telemetry.sourceFps}
          enhance={playback.enhance}
          compareEnabled={playback.compare.enabled}
          fullscreen={fullscreen}
          danmakuVisible={danmakuVisible}
          danmakuCount={comments.length}
          telemetryVisible={telemetryVisible}
          screenshotPending={screenshotPending}
          runtime={runtime}
          runtimeChecked={runtimeChecked}
          isTauri={isTauri}
          onTogglePlay={handleTogglePlay}
          onSeek={handleSeek}
          onVolumeChange={handleVolumeChange}
          onToggleMute={handleToggleMute}
          onRateChange={handleRateChange}
          onUpdateEnhance={handleUpdateEnhance}
          onToggleCompare={handleToggleCompare}
          onToggleDanmaku={handleToggleDanmaku}
          onLoadDanmaku={() => void handleLoadDanmaku()}
          onClearDanmaku={handleClearDanmaku}
          onToggleTelemetry={handleToggleTelemetry}
          onScreenshot={() => void runScreenshot(null)}
          onSaveScreenshotAs={() => void handleSaveScreenshotAs()}
          onToggleFullscreen={handleToggleFullscreen}
          onDragStateChange={setDraggingControl}
          onPopoverOpenChange={setPopoverOpen}
          onPointerHoverChange={setHoveringChrome}
        />
      )}

      {hasVideo && displayedError && (
        <div
          className="ink-stage-error"
          role="alert"
          onClick={(e) => e.stopPropagation()}
        >
          <AlertCircleIcon size={15} />
          <span>{displayedError}</span>
          <button
            type="button"
            className="ink-error-close"
            onClick={() => setLocalError(null)}
            aria-label="关闭错误提示"
          >
            ✕
          </button>
        </div>
      )}

      {osd && (
        <div key={osd.id} className="ink-osd" role="status" aria-live="polite">
          <span>{osd.text}</span>
        </div>
      )}

      {isDraggingOver && (
        <div className="ink-drop-overlay" aria-hidden="true">
          <div className="ink-drop-box">
            <span className="ink-drop-kicker">DROP MEDIA</span>
            <span className="ink-drop-title">松开加载视频或弹幕</span>
            <span className="ink-drop-sub">
              VIDEO (.mp4 / .mkv / .webm) · DANMAKU (.xml / .json)
            </span>
          </div>
        </div>
      )}
    </div>
  )
}
