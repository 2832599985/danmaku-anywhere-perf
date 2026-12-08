export type AiMode =
  | 'off'
  | 'cudaSharpen2x'
  | 'span2x'
  | 'rife2x'
  | 'rifePlusSpan2x'

export interface CompareConfig {
  enabled: boolean
  splitRatio: number
}

export interface PlaybackStateSnapshot {
  playing: boolean
  currentTime: number
  duration: number
  volume: number
  muted: boolean
  rate: number
  videoWidth: number
  videoHeight: number
  filePath: string | null
  fileName: string | null
  aiMode: AiMode
  compare: CompareConfig
  error: string | null
}

export interface PipelineTelemetry {
  fps: number
  sourceFps: number
  nvdecMs: number
  cudaPreMs: number
  rifeMs: number
  srMs: number
  presentMs: number
  dupSkipPct: number
  vramUsedMb: number
  vramTotalMb: number
  gpuName: string
  activeEp: string
  zeroCopy: boolean
  outputWidth: number
  outputHeight: number
}

export interface RuntimeCheckResult {
  cudaReady: boolean
  nvdecReady: boolean
  nvrtcReady: boolean
  ortReady: boolean
  tensorrtReady: boolean
  srModelReady: boolean
  rifeModelReady: boolean
  gpuName: string | null
  ortVersion: string | null
  availableEps: string[]
  assetsDir: string
  runtimeDir: string
  modelsDir: string
  missing: string[]
}

export interface LaunchArgs {
  videoPath: string | null
  danmakuPath: string | null
  muted: boolean
}

export interface ScreenshotResult {
  width: number
  height: number
  savedPath: string | null
  copiedToClipboard: boolean
}

export interface AiModeMeta {
  id: AiMode
  label: string
  shortLabel: string
  hint: string
}

export const AI_MODE_OPTIONS: readonly AiModeMeta[] = [
  {
    id: 'off',
    label: '原画',
    shortLabel: '原画',
    hint: 'NVDEC 直出渲染 (CUDA Color)',
  },
  {
    id: 'cudaSharpen2x',
    label: 'CUDA 2×',
    shortLabel: 'CUDA 2×',
    hint: 'NVRTC Catmull-Rom 2× + 动漫线稿锐化',
  },
  {
    id: 'span2x',
    label: 'SPAN 2×',
    shortLabel: 'SPAN 2×',
    hint: 'Zero-Copy ONNX 2× 超分辨率 (sr_2x.onnx)',
  },
  {
    id: 'rife2x',
    label: 'RIFE 2×',
    shortLabel: 'RIFE 2×',
    hint: 'Zero-Copy RIFE 2× 运动补帧 (rife_2x.onnx)',
  },
  {
    id: 'rifePlusSpan2x',
    label: 'RIFE+SPAN',
    shortLabel: 'RIFE+SPAN',
    hint: 'RIFE 2× 补帧 + SPAN 2× 超分辨率串联',
  },
] as const

export const RATE_OPTIONS = [0.5, 1.0, 1.25, 1.5, 2.0] as const

export const VIDEO_EXTENSIONS = new Set([
  'mp4',
  'mkv',
  'webm',
  'mov',
  'm4v',
  'avi',
  'flv',
  'ts',
])

export const DANMAKU_EXTENSIONS = new Set(['xml', 'json'])

export const INITIAL_PLAYBACK_STATE: PlaybackStateSnapshot = {
  playing: false,
  currentTime: 0,
  duration: 0,
  volume: 1,
  muted: false,
  rate: 1,
  videoWidth: 0,
  videoHeight: 0,
  filePath: null,
  fileName: null,
  aiMode: 'off',
  compare: {
    enabled: false,
    splitRatio: 0.5,
  },
  error: null,
}

export const INITIAL_TELEMETRY: PipelineTelemetry = {
  fps: 0,
  sourceFps: 0,
  nvdecMs: 0,
  cudaPreMs: 0,
  rifeMs: 0,
  srMs: 0,
  presentMs: 0,
  dupSkipPct: 0,
  vramUsedMb: 0,
  vramTotalMb: 0,
  gpuName: 'NVIDIA CUDA GPU',
  activeEp: 'CUDA Native',
  zeroCopy: true,
  outputWidth: 0,
  outputHeight: 0,
}

export const INITIAL_RUNTIME_STATUS: RuntimeCheckResult = {
  cudaReady: false,
  nvdecReady: false,
  nvrtcReady: false,
  ortReady: false,
  tensorrtReady: false,
  srModelReady: false,
  rifeModelReady: false,
  gpuName: null,
  ortVersion: null,
  availableEps: [],
  assetsDir: '',
  runtimeDir: '',
  modelsDir: '',
  missing: [],
}

export const isAiModeSupported = (
  mode: AiMode,
  runtime: RuntimeCheckResult,
  checked: boolean
): boolean => {
  if (!checked) return true
  switch (mode) {
    case 'off':
      return true
    case 'cudaSharpen2x':
      return runtime.nvrtcReady
    case 'span2x':
      return runtime.nvrtcReady && runtime.ortReady && runtime.srModelReady
    case 'rife2x':
      return runtime.nvrtcReady && runtime.ortReady && runtime.rifeModelReady
    case 'rifePlusSpan2x':
      return (
        runtime.nvrtcReady &&
        runtime.ortReady &&
        runtime.srModelReady &&
        runtime.rifeModelReady
      )
  }
}
