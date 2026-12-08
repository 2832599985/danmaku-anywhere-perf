import type {
  AiMode,
  EnhanceConfig,
  LaunchArgs,
  PipelineTelemetry,
  PlaybackStateSnapshot,
  RuntimeCheckResult,
  ScreenshotResult,
} from '@/types/ipc'
import {
  INITIAL_PLAYBACK_STATE,
  INITIAL_RUNTIME_STATUS,
  INITIAL_TELEMETRY,
} from '@/types/ipc'
import { decodeTextBytes } from '@/utils/decodeText'

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: unknown
}

export const isTauriRuntime = (): boolean =>
  typeof window !== 'undefined' &&
  Boolean((window as TauriWindow).__TAURI_INTERNALS__)

export type DragDropEventPayload =
  | { type: 'enter'; paths: string[] }
  | { type: 'over' }
  | { type: 'drop'; paths: string[] }
  | { type: 'leave' }

let cachedLaunchArgsPromise: Promise<LaunchArgs> | null = null

const invokeCmd = async <T>(
  cmd: string,
  args?: Record<string, unknown>
): Promise<T> => {
  const { invoke } = await import('@tauri-apps/api/core')
  return invoke<T>(cmd, args)
}

export const engineOpen = async (
  path: string
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_open', { path })
}

export const enginePlay = async (): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_play')
}

export const enginePause = async (): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_pause')
}

export const engineTogglePlay =
  async (): Promise<PlaybackStateSnapshot | null> => {
    if (!isTauriRuntime()) return null
    return invokeCmd<PlaybackStateSnapshot>('engine_toggle_play')
  }

export const engineSeek = async (
  seconds: number
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_seek', { seconds })
}

export const engineSetVolume = async (
  volume: number
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_volume', { volume })
}

export const engineSetMuted = async (
  muted: boolean
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_muted', { muted })
}

export const engineSetRate = async (
  rate: number
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_rate', { rate })
}

export const engineSetAiMode = async (
  mode: AiMode
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_ai_mode', { mode })
}

export const engineSetEnhance = async (
  enhance: EnhanceConfig
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_enhance', { enhance })
}

export const engineSetCompare = async (
  enabled: boolean,
  splitRatio: number
): Promise<PlaybackStateSnapshot | null> => {
  if (!isTauriRuntime()) return null
  return invokeCmd<PlaybackStateSnapshot>('engine_set_compare', {
    enabled,
    splitRatio,
  })
}

export const engineScreenshot = async (
  savePath: string | null = null
): Promise<ScreenshotResult> => {
  if (!isTauriRuntime()) {
    return {
      width: 0,
      height: 0,
      savedPath: null,
      copiedToClipboard: false,
    }
  }
  return invokeCmd<ScreenshotResult>('engine_screenshot', { savePath })
}

export const engineGetState = async (): Promise<PlaybackStateSnapshot> => {
  if (!isTauriRuntime()) return INITIAL_PLAYBACK_STATE
  return invokeCmd<PlaybackStateSnapshot>('engine_get_state')
}

export const engineGetTelemetry = async (): Promise<PipelineTelemetry> => {
  if (!isTauriRuntime()) return INITIAL_TELEMETRY
  return invokeCmd<PipelineTelemetry>('engine_get_telemetry')
}

export const engineCheckRuntime = async (): Promise<RuntimeCheckResult> => {
  if (!isTauriRuntime()) return INITIAL_RUNTIME_STATUS
  return invokeCmd<RuntimeCheckResult>('engine_check_runtime')
}

export const engineTakeLaunchArgsOnce = (): Promise<LaunchArgs> => {
  if (!isTauriRuntime()) {
    return Promise.resolve({ videoPath: null, danmakuPath: null, muted: false })
  }
  if (!cachedLaunchArgsPromise) {
    cachedLaunchArgsPromise = invokeCmd<LaunchArgs>(
      'engine_take_launch_args'
    ).catch(() => ({ videoPath: null, danmakuPath: null, muted: false }))
  }
  return cachedLaunchArgsPromise
}

export const engineWindowMinimize = async (): Promise<void> => {
  if (!isTauriRuntime()) return
  await invokeCmd('engine_window_minimize')
}

export const engineWindowToggleMaximize = async (): Promise<void> => {
  if (!isTauriRuntime()) return
  await invokeCmd('engine_window_toggle_maximize')
}

export const engineWindowClose = async (): Promise<void> => {
  if (!isTauriRuntime()) return
  await invokeCmd('engine_window_close')
}

export const engineWindowStartDragging = async (): Promise<void> => {
  if (!isTauriRuntime()) return
  await invokeCmd('engine_window_start_dragging')
}

export const engineWindowSetFullscreen = async (
  fullscreen: boolean
): Promise<void> => {
  if (!isTauriRuntime()) return
  await invokeCmd('engine_window_set_fullscreen', { fullscreen })
}

export const listenPlaybackState = (
  cb: (state: PlaybackStateSnapshot) => void
): (() => void) => {
  if (!isTauriRuntime()) return () => undefined
  let unlisten: (() => void) | null = null
  let cancelled = false
  void import('@tauri-apps/api/event')
    .then(async ({ listen }) => {
      const fn = await listen<PlaybackStateSnapshot>('playback-state', (e) => {
        cb(e.payload)
      })
      if (cancelled) fn()
      else unlisten = fn
    })
    .catch(() => undefined)
  return () => {
    cancelled = true
    unlisten?.()
  }
}

export const listenGpuTelemetry = (
  cb: (telemetry: PipelineTelemetry) => void
): (() => void) => {
  if (!isTauriRuntime()) return () => undefined
  let unlisten: (() => void) | null = null
  let cancelled = false
  void import('@tauri-apps/api/event')
    .then(async ({ listen }) => {
      const fn = await listen<PipelineTelemetry>('gpu-telemetry', (e) => {
        cb(e.payload)
      })
      if (cancelled) fn()
      else unlisten = fn
    })
    .catch(() => undefined)
  return () => {
    cancelled = true
    unlisten?.()
  }
}

export const listenDragDrop = (
  cb: (payload: DragDropEventPayload) => void
): (() => void) => {
  if (!isTauriRuntime()) return () => undefined
  let unlisten: (() => void) | null = null
  let cancelled = false
  void import('@tauri-apps/api/webview')
    .then(async ({ getCurrentWebview }) => {
      const fn = await getCurrentWebview().onDragDropEvent((event) => {
        const p = event.payload
        if (p.type === 'enter') cb({ type: 'enter', paths: p.paths })
        else if (p.type === 'drop') cb({ type: 'drop', paths: p.paths })
        else if (p.type === 'leave') cb({ type: 'leave' })
        else cb({ type: 'over' })
      })
      if (cancelled) fn()
      else unlisten = fn
    })
    .catch(() => undefined)
  return () => {
    cancelled = true
    unlisten?.()
  }
}

export const pickVideoFile = async (): Promise<string | null> => {
  if (!isTauriRuntime()) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const selected = await open({
    title: '选择视频文件 · Open Video',
    multiple: false,
    filters: [
      {
        name: '视频文件 / Video',
        extensions: ['mp4', 'mkv', 'webm', 'mov', 'm4v', 'avi', 'flv', 'ts'],
      },
      { name: '所有文件', extensions: ['*'] },
    ],
  })
  return typeof selected === 'string' ? selected : null
}

export const pickDanmakuFile = async (): Promise<string | null> => {
  if (!isTauriRuntime()) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const selected = await open({
    title: '加载弹幕文件 · Load Danmaku',
    multiple: false,
    filters: [
      {
        name: '弹幕文件 / Danmaku',
        extensions: ['xml', 'json'],
      },
      { name: '所有文件', extensions: ['*'] },
    ],
  })
  return typeof selected === 'string' ? selected : null
}

export const pickScreenshotSavePath = async (
  defaultName = 'cuda-screenshot.png'
): Promise<string | null> => {
  if (!isTauriRuntime()) return null
  const { save } = await import('@tauri-apps/plugin-dialog')
  const selected = await save({
    title: '保存截图 · Save Screenshot',
    defaultPath: defaultName,
    filters: [{ name: 'PNG Image', extensions: ['png'] }],
  })
  return typeof selected === 'string' ? selected : null
}

export const readLocalTextFile = async (path: string): Promise<string> => {
  if (!isTauriRuntime()) {
    throw new Error('Not running inside Tauri runtime')
  }
  const { readFile, readTextFile } = await import('@tauri-apps/plugin-fs')
  try {
    const bytes = await readFile(path)
    return decodeTextBytes(bytes)
  } catch {
    try {
      const text = await readTextFile(path)
      if (typeof text === 'string' && text.length > 0) return text
    } catch {
      // fall through to Rust IPC fallback
    }
    const bytes = await invokeCmd<number[]>('engine_read_file_bytes', {
      path,
    })
    return decodeTextBytes(new Uint8Array(bytes))
  }
}
