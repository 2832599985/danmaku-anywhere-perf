import type {
  AiMode,
  CapturedRgbaFrame,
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

export const isTauriRuntime = (): boolean =>
  typeof window !== 'undefined' &&
  Boolean(
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ ||
      (window as unknown as Record<string, unknown>).__TAURI__
  )

async function invokeTauri<T>(
  cmd: string,
  args?: Record<string, unknown>
): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core')
  return invoke<T>(cmd, args)
}

export async function engineOpen(
  path: string
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_open', { path })
}

export async function engineClose(): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_close')
}

export async function enginePlay(): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_play')
}

export async function enginePause(): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_pause')
}

export async function engineTogglePlay(): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_toggle_play')
}

export async function engineSeek(
  seconds: number
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_seek', { seconds })
}

export async function engineSetVolume(
  volume: number
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_volume', { volume })
}

export async function engineSetMuted(
  muted: boolean
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_muted', { muted })
}

export async function engineSetRate(
  rate: number
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_rate', { rate })
}

export async function engineSetAiMode(
  mode: AiMode
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_ai_mode', { mode })
}

export async function engineSetEnhance(
  enhance: EnhanceConfig
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_enhance', { enhance })
}

export async function engineSetCompare(
  enabled: boolean,
  splitRatio: number
): Promise<PlaybackStateSnapshot | null> {
  if (!isTauriRuntime()) return null
  return invokeTauri<PlaybackStateSnapshot>('engine_set_compare', {
    enabled,
    splitRatio,
  })
}

export async function engineScreenshot(
  savePath: string | null = null
): Promise<ScreenshotResult> {
  if (!isTauriRuntime()) {
    return { width: 0, height: 0, savedPath: null, copiedToClipboard: false }
  }
  return invokeTauri<ScreenshotResult>('engine_screenshot', { savePath })
}

export async function engineCaptureRgba(
  wantOriginal = false
): Promise<CapturedRgbaFrame | null> {
  if (!isTauriRuntime()) return null
  const raw = await invokeTauri<ArrayBuffer | Uint8Array | number[]>(
    'engine_capture_rgba',
    { wantOriginal }
  )
  let bytes: Uint8Array
  if (raw instanceof ArrayBuffer) {
    bytes = new Uint8Array(raw)
  } else if (raw instanceof Uint8Array) {
    bytes = raw
  } else if (Array.isArray(raw)) {
    bytes = new Uint8Array(raw)
  } else {
    return null
  }
  if (bytes.byteLength < 12) return null
  const view = new DataView(bytes.buffer, bytes.byteOffset, 12)
  const width = view.getUint32(0, true)
  const height = view.getUint32(4, true)
  const upscaled = view.getUint32(8, true) !== 0
  const expected = width * height * 4
  if (width === 0 || height === 0 || bytes.byteLength < 12 + expected) {
    return null
  }
  const rgba = new Uint8Array(bytes.buffer, bytes.byteOffset + 12, expected)
  return { width, height, upscaled, rgba }
}

export async function engineGetState(): Promise<PlaybackStateSnapshot> {
  if (!isTauriRuntime()) return INITIAL_PLAYBACK_STATE
  return invokeTauri<PlaybackStateSnapshot>('engine_get_state')
}

export async function engineGetTelemetry(): Promise<PipelineTelemetry> {
  if (!isTauriRuntime()) return INITIAL_TELEMETRY
  return invokeTauri<PipelineTelemetry>('engine_get_telemetry')
}

export async function engineCheckRuntime(): Promise<RuntimeCheckResult> {
  if (!isTauriRuntime()) return INITIAL_RUNTIME_STATUS
  return invokeTauri<RuntimeCheckResult>('engine_check_runtime')
}

export async function engineTakeLaunchArgs(): Promise<LaunchArgs> {
  if (!isTauriRuntime()) {
    return { videoPath: null, danmakuPath: null, muted: false }
  }
  return invokeTauri<LaunchArgs>('engine_take_launch_args')
}

export async function engineWindowSetFullscreen(
  fullscreen: boolean
): Promise<void> {
  if (!isTauriRuntime()) return
  await invokeTauri('engine_window_set_fullscreen', { fullscreen })
}

export async function engineReadFileBytes(path: string): Promise<Uint8Array> {
  const raw = await invokeTauri<number[]>('engine_read_file_bytes', { path })
  return new Uint8Array(raw)
}

export function listenPlaybackState(
  handler: (snapshot: PlaybackStateSnapshot) => void
): () => void {
  if (!isTauriRuntime()) return () => undefined
  let active = true
  let unlisten: (() => void) | null = null
  void import('@tauri-apps/api/event').then(async ({ listen }) => {
    const fn = await listen<PlaybackStateSnapshot>('playback-state', (ev) => {
      if (active) handler(ev.payload)
    })
    if (active) unlisten = fn
    else fn()
  })
  return () => {
    active = false
    unlisten?.()
  }
}

export function listenGpuTelemetry(
  handler: (telemetry: PipelineTelemetry) => void
): () => void {
  if (!isTauriRuntime()) return () => undefined
  let active = true
  let unlisten: (() => void) | null = null
  void import('@tauri-apps/api/event').then(async ({ listen }) => {
    const fn = await listen<PipelineTelemetry>('gpu-telemetry', (ev) => {
      if (active) handler(ev.payload)
    })
    if (active) unlisten = fn
    else fn()
  })
  return () => {
    active = false
    unlisten?.()
  }
}
