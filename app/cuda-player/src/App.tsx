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
  engineSetAiMode,
  engineSetCompare,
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
  pickVideoFile,
  readLocalTextFile,
} from '@/lib/tauriIpc'
import type {
  AiMode,
  PipelineTelemetry,
  PlaybackStateSnapshot,
  RuntimeCheckResult,
} from '@/types/ipc'
import {
  AI_MODE_OPTIONS,
  INITIAL_PLAYBACK_STATE,
  INITIAL_RUNTIME_STATUS,
  INITIAL_TELEMETRY,
} from '@/types/ipc'
import {
  formatDuration,
  isDanmakuPath,
  isVideoPath,
  parseDanmakuText,
  pathBasename,
} from '@/utils/danmaku'
import { decodeTextBytes } from '@/utils/decodeText'

interface OsdToast {
  id: number
  text: string
  tone?: 'normal' | 'accent' | 'warn'
}

const CHROME_IDLE_MS = 2500
const OSD_TTL_MS = 1400

const clamp01 = (n: number): number => Math.min(1, Math.max(0, n))

export const App = () => {
  const isTauri = isTauriRuntime()

  const [playback, setPlayback] = useState<PlaybackStateSnapshot>(
    INITIAL_PLAYBACK_STATE
  )
  const [telemetry, setTelemetry] =
    useState<PipelineTelemetry>(INITIAL_TELEMETRY)
  const [runtimeStatus, setRuntimeStatus] = useState<RuntimeCheckResult>(
    INITIAL_RUNTIME_STATUS
  )
  const [runtimeChecked, setRuntimeChecked] = useState(false)

  const [comments, setComments] = useState<CommentEntity[]>([])
  const [danmakuName, setDanmakuName] = useState<string | null>(null)
  const [danmakuVisible, setDanmakuVisible] = useState(true)
  const [telemetryVisible, setTelemetryVisible] = useState(true)
  const [fullscreen, setFullscreen] = useState(false)

  const [chromeVisible, setChromeVisible] = useState(true)
  const [hoveringChrome, setHoveringChrome] = useState(false)
  const [scrubbing, setScrubbing] = useState(false)
  const [draggingCompare, setDraggingCompare] = useState(false)
  const [optimisticCompareRatio, setOptimisticCompareRatio] = useState<
    number | null
  >(null)

  const [dragActive, setDragActive] = useState(false)
  const [screenshotPending, setScreenshotPending] = useState(false)
  const [localError, setLocalError] = useState<string | null>(null)
  const [osd, setOsd] = useState<OsdToast | null>(null)

  const browserDanmakuInputRef = useRef<HTMLInputElement | null>(null)
  const idleTimerRef = useRef<number | null>(null)
  const osdTimerRef = useRef<number | null>(null)
  const osdSeqRef = useRef(0)
  const stageClickTimerRef = useRef<number | null>(null)

  const compareRafRef = useRef<number | null>(null)
  const pendingCompareRatioRef = useRef<number | null>(null)
  const lastCompareDragAtRef = useRef(0)

  const playbackRef = useRef(playback)
  playbackRef.current = playback
  const draggingCompareRef = useRef(draggingCompare)
  draggingCompareRef.current = draggingCompare
  const receivedStateEventRef = useRef(false)
  const danmakuVisibleRef = useRef(danmakuVisible)
  danmakuVisibleRef.current = danmakuVisible
  const telemetryVisibleRef = useRef(telemetryVisible)
  telemetryVisibleRef.current = telemetryVisible
  const fullscreenRef = useRef(fullscreen)
  fullscreenRef.current = fullscreen

  const showOsd = useCallback(
    (text: string, tone: OsdToast['tone'] = 'normal') => {
      osdSeqRef.current += 1
      const id = osdSeqRef.current
      setOsd({ id, text, tone })
      if (osdTimerRef.current !== null) {
        window.clearTimeout(osdTimerRef.current)
      }
      osdTimerRef.current = window.setTimeout(() => {
        setOsd((prev) => (prev?.id === id ? null : prev))
      }, OSD_TTL_MS)
    },
    []
  )

  const loadDanmakuContent = useCallback(
    async (text: string, sourceName: string) => {
      try {
        const parsed = await parseDanmakuText(text)
        setComments(parsed.comments)
        setDanmakuName(sourceName)
        setDanmakuVisible(true)
        setLocalError(null)
        showOsd(
          `已加载弹幕 · ${parsed.comments.length.toLocaleString()} 条`,
          'accent'
        )
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(`弹幕解析失败: ${msg}`)
      }
    },
    [showOsd]
  )

  const loadDanmakuFromPath = useCallback(
    async (path: string) => {
      try {
        const text = await readLocalTextFile(path)
        await loadDanmakuContent(text, pathBasename(path))
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(`读取弹幕失败: ${msg}`)
      }
    },
    [loadDanmakuContent]
  )

  const openVideoFromPath = useCallback(
    async (path: string) => {
      setLocalError(null)
      if (!isTauri) {
        showOsd('Vite 浏览器预览模式（需在 Tauri 中运行原生后端）', 'warn')
        return
      }
      try {
        const snap = await engineOpen(path)
        if (snap) {
          setPlayback(snap)
        } else {
          const latest = await engineGetState()
          if (latest.filePath) setPlayback(latest)
        }
        showOsd(`打开视频 · ${pathBasename(path)}`)
      } catch (error) {
        const msg = error instanceof Error ? error.message : String(error)
        setLocalError(`打开视频失败: ${msg}`)
      }
    },
    [isTauri, showOsd]
  )

  // Initial Tauri event listeners, runtime probe, state hydration, and startup launch args.
  useEffect(() => {
    const offState = listenPlaybackState((snapshot) => {
      receivedStateEventRef.current = true
      setPlayback(snapshot)
      if (
        !draggingCompareRef.current &&
        performance.now() - lastCompareDragAtRef.current > 180
      ) {
        setOptimisticCompareRatio(null)
      }
    })
    const offTelemetry = listenGpuTelemetry((nextTelemetry) => {
      setTelemetry(nextTelemetry)
    })

    if (isTauri) {
      void engineGetState()
        .then((initialState) => {
          if (!receivedStateEventRef.current) {
            setPlayback(initialState)
          }
        })
        .catch(() => undefined)
      void engineGetTelemetry()
        .then(setTelemetry)
        .catch(() => undefined)
      void engineCheckRuntime()
        .then((status) => {
          setRuntimeStatus(status)
          setRuntimeChecked(true)
        })
        .catch(() => {
          setRuntimeChecked(true)
        })
      void engineTakeLaunchArgsOnce().then(async (launchArgs) => {
        if (launchArgs.videoPath) {
          await openVideoFromPath(launchArgs.videoPath)
        }
        if (launchArgs.danmakuPath) {
          await loadDanmakuFromPath(launchArgs.danmakuPath)
        }
      })
    } else {
      setRuntimeChecked(true)
    }

    return () => {
      offState()
      offTelemetry()
    }
  }, [isTauri, loadDanmakuFromPath, openVideoFromPath])

  // Tauri native file drag & drop subscription.
  useEffect(() => {
    const offDrag = listenDragDrop((payload) => {
      if (payload.type === 'enter') {
        setDragActive(true)
      } else if (payload.type === 'leave') {
        setDragActive(false)
      } else if (payload.type === 'drop') {
        setDragActive(false)
        const videoPath = payload.paths.find(isVideoPath)
        const danmakuPath = payload.paths.find(isDanmakuPath)
        if (videoPath) void openVideoFromPath(videoPath)
        if (danmakuPath) void loadDanmakuFromPath(danmakuPath)
        if (!videoPath && !danmakuPath && payload.paths.length > 0) {
          setLocalError(`不支持的文件类型: ${pathBasename(payload.paths[0])}`)
        }
      }
    })
    return offDrag
  }, [loadDanmakuFromPath, openVideoFromPath])

  // Chrome 2.5s auto-hide timer during active playback.
  const displayError = playback.error ?? localError
  const keepChromePinned =
    playback.filePath === null ||
    !playback.playing ||
    Boolean(displayError) ||
    hoveringChrome ||
    scrubbing ||
    draggingCompare

  const resetIdleTimer = useCallback(() => {
    setChromeVisible(true)
    if (idleTimerRef.current !== null) {
      window.clearTimeout(idleTimerRef.current)
      idleTimerRef.current = null
    }
    if (!keepChromePinned) {
      idleTimerRef.current = window.setTimeout(() => {
        setChromeVisible(false)
        idleTimerRef.current = null
      }, CHROME_IDLE_MS)
    }
  }, [keepChromePinned])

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

  // Player actions
  const handleOpenVideo = useCallback(async () => {
    if (!isTauri) {
      showOsd('浏览器预览模式不支持本地硬解，请使用 Tauri 窗口', 'warn')
      return
    }
    try {
      const selected = await pickVideoFile()
      if (selected) await openVideoFromPath(selected)
    } catch (error) {
      setLocalError(
        `选择视频失败: ${error instanceof Error ? error.message : String(error)}`
      )
    }
  }, [isTauri, openVideoFromPath, showOsd])

  const handleLoadDanmaku = useCallback(async () => {
    if (!isTauri) {
      browserDanmakuInputRef.current?.click()
      return
    }
    try {
      const selected = await pickDanmakuFile()
      if (selected) await loadDanmakuFromPath(selected)
    } catch (error) {
      setLocalError(
        `选择弹幕失败: ${error instanceof Error ? error.message : String(error)}`
      )
    }
  }, [isTauri, loadDanmakuFromPath])

  const handleBrowserDanmakuFile = useCallback(
    async (event: ChangeEvent<HTMLInputElement>) => {
      const file = event.target.files?.[0]
      event.target.value = ''
      if (!file) return
      try {
        const bytes = new Uint8Array(await file.arrayBuffer())
        await loadDanmakuContent(decodeTextBytes(bytes), file.name)
      } catch (error) {
        setLocalError(
          `读取弹幕失败: ${error instanceof Error ? error.message : String(error)}`
        )
      }
    },
    [loadDanmakuContent]
  )

  const handleTogglePlay = useCallback(() => {
    const current = playbackRef.current
    if (!current.filePath) return
    const nextPlaying = !current.playing
    setPlayback((prev) => ({ ...prev, playing: nextPlaying }))
    showOsd(nextPlaying ? '播放' : '暂停')
    if (isTauri) {
      void (current.playing ? enginePause() : enginePlay())
        .then((snap) => {
          if (snap) setPlayback(snap)
        })
        .catch(() =>
          engineTogglePlay().then((snap) => {
            if (snap) setPlayback(snap)
          })
        )
    }
  }, [isTauri, showOsd])

  const handleSeek = useCallback(
    (seconds: number) => {
      const current = playbackRef.current
      if (!current.filePath) return
      const clamped =
        current.duration > 0
          ? Math.min(current.duration, Math.max(0, seconds))
          : Math.max(0, seconds)
      setPlayback((prev) => ({ ...prev, currentTime: clamped }))
      if (isTauri) {
        void engineSeek(clamped).then((snap) => {
          if (snap) setPlayback(snap)
        })
      }
    },
    [isTauri]
  )

  const handleSeekDelta = useCallback(
    (delta: number) => {
      const current = playbackRef.current
      if (!current.filePath) return
      const target =
        current.duration > 0
          ? Math.min(current.duration, Math.max(0, current.currentTime + delta))
          : Math.max(0, current.currentTime + delta)
      handleSeek(target)
      showOsd(`${delta >= 0 ? '+' : ''}${delta}s · ${formatDuration(target)}`)
    },
    [handleSeek, showOsd]
  )

  const handleVolumeChange = useCallback(
    (volume: number) => {
      const next = clamp01(volume)
      setPlayback((prev) => ({
        ...prev,
        volume: next,
        muted: next === 0,
      }))
      if (isTauri) {
        void engineSetVolume(next).then((snap) => {
          if (snap) setPlayback(snap)
        })
        if (playbackRef.current.muted && next > 0) {
          void engineSetMuted(false).then((snap) => {
            if (snap) setPlayback(snap)
          })
        }
      }
    },
    [isTauri]
  )

  const handleToggleMute = useCallback(() => {
    const nextMuted = !playbackRef.current.muted
    setPlayback((prev) => ({ ...prev, muted: nextMuted }))
    showOsd(
      nextMuted
        ? '静音'
        : `音量 ${Math.round(playbackRef.current.volume * 100)}%`
    )
    if (isTauri) {
      void engineSetMuted(nextMuted).then((snap) => {
        if (snap) setPlayback(snap)
      })
    }
  }, [isTauri, showOsd])

  const handleRateChange = useCallback(
    (rate: number) => {
      setPlayback((prev) => ({ ...prev, rate }))
      showOsd(`倍速 ${rate}×`)
      if (isTauri) {
        void engineSetRate(rate).then((snap) => {
          if (snap) setPlayback(snap)
        })
      }
    },
    [isTauri, showOsd]
  )

  const handleAiModeChange = useCallback(
    (mode: AiMode) => {
      setPlayback((prev) => ({ ...prev, aiMode: mode }))
      const meta = AI_MODE_OPTIONS.find((item) => item.id === mode)
      showOsd(
        `管线 · ${meta?.label ?? mode}`,
        mode === 'off' ? 'normal' : 'accent'
      )
      if (isTauri) {
        void engineSetAiMode(mode).then((snap) => {
          if (snap) setPlayback(snap)
        })
      }
    },
    [isTauri, showOsd]
  )

  const handleToggleCompare = useCallback(() => {
    const current = playbackRef.current.compare
    const nextEnabled = !current.enabled
    setPlayback((prev) => ({
      ...prev,
      compare: { ...prev.compare, enabled: nextEnabled },
    }))
    showOsd(
      nextEnabled ? 'A/B 对比开启' : 'A/B 对比关闭',
      nextEnabled ? 'accent' : 'normal'
    )
    if (isTauri) {
      void engineSetCompare(nextEnabled, current.splitRatio).then((snap) => {
        if (snap) setPlayback(snap)
      })
    }
  }, [isTauri, showOsd])

  const handleCompareRatioChange = useCallback(
    (ratio: number) => {
      const clamped = Math.min(0.98, Math.max(0.02, ratio))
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
          if (latest !== null) {
            pendingCompareRatioRef.current = null
            void engineSetCompare(true, latest).then((snap) => {
              if (snap && !draggingCompareRef.current) setPlayback(snap)
            })
          }
        })
      }
    },
    [isTauri]
  )

  const handleToggleDanmaku = useCallback(() => {
    const next = !danmakuVisibleRef.current
    setDanmakuVisible(next)
    showOsd(next ? '弹幕已开启' : '弹幕已隐藏')
  }, [showOsd])

  const handleToggleTelemetry = useCallback(() => {
    const next = !telemetryVisibleRef.current
    setTelemetryVisible(next)
    showOsd(next ? 'CUDA 监控开启' : 'CUDA 监控隐藏')
  }, [showOsd])

  const handleSetFullscreen = useCallback(
    (next: boolean) => {
      setFullscreen(next)
      showOsd(next ? '全屏模式' : '退出全屏')
      if (isTauri) {
        void engineWindowSetFullscreen(next)
      }
    },
    [isTauri, showOsd]
  )

  const handleToggleFullscreen = useCallback(() => {
    handleSetFullscreen(!fullscreenRef.current)
  }, [handleSetFullscreen])

  const handleScreenshot = useCallback(async () => {
    if (!playbackRef.current.filePath || screenshotPending) return
    if (!isTauri) {
      showOsd('浏览器预览模式无法截取 D3D11 显存帧', 'warn')
      return
    }
    setScreenshotPending(true)
    try {
      const result = await engineScreenshot(null)
      const dims =
        result.width > 0 && result.height > 0
          ? ` (${result.width}×${result.height})`
          : ''
      if (result.savedPath) {
        showOsd(`GPU 截图${dims} · ${pathBasename(result.savedPath)}`, 'accent')
      } else if (result.copiedToClipboard) {
        showOsd(`GPU 截图${dims} 已复制到剪贴板`, 'accent')
      } else {
        showOsd(`GPU 截图完成${dims}`, 'accent')
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      setLocalError(`截图失败: ${msg}`)
    } finally {
      setScreenshotPending(false)
    }
  }, [isTauri, screenshotPending, showOsd])

  // Global keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.altKey ||
        event.metaKey ||
        event.ctrlKey
      ) {
        return
      }
      const target = event.target
      if (target instanceof HTMLElement) {
        const tag = target.tagName
        if (
          tag === 'TEXTAREA' ||
          tag === 'SELECT' ||
          target.isContentEditable
        ) {
          return
        }
        if (tag === 'INPUT') {
          const inputType = (target as HTMLInputElement).type
          if (inputType !== 'range') return
          if (
            event.code === 'ArrowLeft' ||
            event.code === 'ArrowRight' ||
            event.code === 'ArrowUp' ||
            event.code === 'ArrowDown'
          ) {
            return
          }
        }
      }

      resetIdleTimer()

      switch (event.code) {
        case 'Space':
        case 'KeyK':
          event.preventDefault()
          if (!event.repeat) handleTogglePlay()
          break
        case 'ArrowLeft':
          event.preventDefault()
          handleSeekDelta(-5)
          break
        case 'ArrowRight':
          event.preventDefault()
          handleSeekDelta(5)
          break
        case 'ArrowUp': {
          event.preventDefault()
          const nextVol = clamp01(playbackRef.current.volume + 0.05)
          handleVolumeChange(nextVol)
          showOsd(`音量 ${Math.round(nextVol * 100)}%`)
          break
        }
        case 'ArrowDown': {
          event.preventDefault()
          const nextVol = clamp01(playbackRef.current.volume - 0.05)
          handleVolumeChange(nextVol)
          showOsd(`音量 ${Math.round(nextVol * 100)}%`)
          break
        }
        case 'KeyM':
          event.preventDefault()
          if (!event.repeat) handleToggleMute()
          break
        case 'KeyF':
          event.preventDefault()
          if (!event.repeat) handleToggleFullscreen()
          break
        case 'KeyC':
          event.preventDefault()
          if (!event.repeat) handleToggleCompare()
          break
        case 'KeyD':
          event.preventDefault()
          if (!event.repeat) handleToggleDanmaku()
          break
        case 'Tab':
          event.preventDefault()
          if (!event.repeat) handleToggleTelemetry()
          break
        case 'Escape':
          if (!event.repeat && fullscreenRef.current) {
            event.preventDefault()
            handleSetFullscreen(false)
          }
          break
        default:
          break
      }
    }

    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [
    handleSeekDelta,
    handleSetFullscreen,
    handleToggleCompare,
    handleToggleDanmaku,
    handleToggleFullscreen,
    handleToggleMute,
    handleTogglePlay,
    handleToggleTelemetry,
    handleVolumeChange,
    resetIdleTimer,
    showOsd,
  ])

  const handleStageClick = () => {
    if (!playback.filePath) return
    if (stageClickTimerRef.current !== null) {
      window.clearTimeout(stageClickTimerRef.current)
      stageClickTimerRef.current = null
      return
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

  const handleHtmlDragOver = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault()
    if (!isTauri) setDragActive(true)
  }

  const handleHtmlDragLeave = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault()
    if (!isTauri && event.currentTarget === event.target) {
      setDragActive(false)
    }
  }

  const handleHtmlDrop = async (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault()
    if (isTauri) return
    setDragActive(false)
    const files = Array.from(event.dataTransfer.files)
    const danmakuFile = files.find((f) => isDanmakuPath(f.name))
    const videoFile = files.find((f) => isVideoPath(f.name))
    if (danmakuFile) {
      try {
        const bytes = new Uint8Array(await danmakuFile.arrayBuffer())
        await loadDanmakuContent(decodeTextBytes(bytes), danmakuFile.name)
      } catch (error) {
        setLocalError(
          `读取弹幕失败: ${error instanceof Error ? error.message : String(error)}`
        )
      }
    }
    if (videoFile) {
      showOsd(
        `检测到 ${videoFile.name} — 请在 Tauri 桌面端打开以启用 NVDEC 硬解`,
        'warn'
      )
    }
  }

  const hasVideo = playback.filePath !== null
  const effectiveChromeVisible = keepChromePinned || chromeVisible
  const effectiveSplitRatio =
    optimisticCompareRatio ?? playback.compare.splitRatio

  return (
    <div
      className={`player-stage ${!effectiveChromeVisible && hasVideo ? 'is-cursor-hidden' : ''} ${dragActive ? 'is-drag-over' : ''}`}
      onMouseMove={resetIdleTimer}
      onMouseDown={resetIdleTimer}
      onClick={handleStageClick}
      onDoubleClick={handleStageDoubleClick}
      onDragOver={handleHtmlDragOver}
      onDragLeave={handleHtmlDragLeave}
      onDrop={(e) => void handleHtmlDrop(e)}
    >
      {/* Hidden file picker fallback when running outside Tauri */}
      <input
        ref={browserDanmakuInputRef}
        type="file"
        accept=".xml,.json"
        style={{ display: 'none' }}
        onChange={(e) => void handleBrowserDanmakuFile(e)}
      />

      {/* Transparent danmaku DOM engine layer (ZERO <video>, ZERO WebGPU) */}
      <DanmakuLayer
        comments={comments}
        currentTime={playback.currentTime}
        duration={playback.duration}
        playing={playback.playing}
        rate={playback.rate}
        danmakuVisible={danmakuVisible}
      />

      {/* Empty state center dark-glass panel (unmounted completely once video opens) */}
      {!hasVideo && (
        <EmptyState
          dragActive={dragActive}
          runtimeStatus={runtimeStatus}
          runtimeChecked={runtimeChecked}
          danmakuCount={comments.length}
          danmakuName={danmakuName}
          error={displayError}
          isTauri={isTauri}
          onOpenVideo={() => void handleOpenVideo()}
          onLoadDanmaku={() => void handleLoadDanmaku()}
        />
      )}

      {/* Interactive A/B split handle overlaid over GPU's 2px divider */}
      {hasVideo && (
        <CompareOverlay
          enabled={playback.compare.enabled}
          splitRatio={effectiveSplitRatio}
          onRatioChange={handleCompareRatioChange}
          onDragStateChange={setDraggingCompare}
        />
      )}

      {/* Top-right CUDA Telemetry HUD */}
      <TelemetryHud
        visible={telemetryVisible}
        telemetry={telemetry}
        aiMode={playback.aiMode}
        videoWidth={playback.videoWidth}
        videoHeight={playback.videoHeight}
      />

      {/* Frameless Top Bar */}
      <TopBar
        visible={effectiveChromeVisible}
        fileName={playback.fileName}
        filePath={playback.filePath}
        videoWidth={playback.videoWidth}
        videoHeight={playback.videoHeight}
        danmakuCount={comments.length}
        danmakuName={danmakuName}
        danmakuVisible={danmakuVisible}
        telemetryVisible={telemetryVisible}
        fullscreen={fullscreen}
        isTauri={isTauri}
        onOpenVideo={() => void handleOpenVideo()}
        onLoadDanmaku={() => void handleLoadDanmaku()}
        onToggleDanmaku={handleToggleDanmaku}
        onToggleTelemetry={handleToggleTelemetry}
        onToggleFullscreen={handleToggleFullscreen}
        onMinimize={() => void engineWindowMinimize()}
        onToggleMaximize={() => void engineWindowToggleMaximize()}
        onClose={() => void engineWindowClose()}
        onStartDrag={() => void engineWindowStartDragging()}
        onChromeHoverChange={setHoveringChrome}
      />

      {/* Bottom Floating Control Bar */}
      <ControlBar
        visible={effectiveChromeVisible}
        hasVideo={hasVideo}
        playing={playback.playing}
        currentTime={playback.currentTime}
        duration={playback.duration}
        volume={playback.volume}
        muted={playback.muted}
        rate={playback.rate}
        aiMode={playback.aiMode}
        compareEnabled={playback.compare.enabled}
        fullscreen={fullscreen}
        runtimeStatus={runtimeStatus}
        runtimeChecked={runtimeChecked}
        screenshotPending={screenshotPending}
        onTogglePlay={handleTogglePlay}
        onSeek={handleSeek}
        onVolumeChange={handleVolumeChange}
        onToggleMute={handleToggleMute}
        onRateChange={handleRateChange}
        onAiModeChange={handleAiModeChange}
        onToggleCompare={handleToggleCompare}
        onScreenshot={() => void handleScreenshot()}
        onToggleFullscreen={handleToggleFullscreen}
        onChromeHoverChange={setHoveringChrome}
        onScrubbingChange={setScrubbing}
      />

      {/* Error banner over active video if backend or parser reports an issue */}
      {hasVideo && displayError && (
        <div
          className="floating-error-banner"
          role="alert"
          onClick={(e) => e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
        >
          <AlertCircleIcon size={15} />
          <span>{displayError}</span>
          {localError && (
            <button
              type="button"
              className="error-dismiss"
              onClick={() => setLocalError(null)}
            >
              关闭
            </button>
          )}
        </div>
      )}

      {/* Brief OSD toast */}
      {osd && (
        <div
          key={osd.id}
          className={`osd-toast is-${osd.tone ?? 'normal'}`}
          role="status"
          aria-live="polite"
        >
          {osd.text}
        </div>
      )}

      {/* Drag-over border ring while dragging files over active video */}
      {hasVideo && dragActive && (
        <div className="drop-frame-indicator">
          <span>松开鼠标加载视频或弹幕文件</span>
        </div>
      )}
    </div>
  )
}
