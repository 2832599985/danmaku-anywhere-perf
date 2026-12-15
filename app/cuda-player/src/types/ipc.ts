export type AiMode =
  | 'off'
  | 'cudaSharpen2x'
  | 'span2x'
  | 'rife2x'
  | 'rifePlusSpan2x'

export type SrMode =
  | 'builtin-mode-a'
  | 'builtin-mode-b'
  | 'builtin-mode-c'
  | 'builtin-mode-aa'
  | 'builtin-mode-bb'
  | 'builtin-mode-ca'

export type SrQuality = 'fast' | 'balanced' | 'quality' | 'ultra'

export type TargetScale =
  | 'native'
  | 'x2'
  | 'x4'
  | 'x8'
  | 'x16'
  | 'x32'
  | '720p'
  | '1080p'
  | '2k'
  | '4k'

export type FiResolution = '480p' | '720p' | '1080p' | '2k' | '4k'
export type FiMode = 'multiplier' | 'targetFps'
export type FiMultiplier = 2 | 3 | 4
export type FiTargetFps = 60 | 90 | 120 | 144 | 170

export interface EnhanceConfig {
  srEnabled: boolean
  srMode: SrMode
  srQuality: SrQuality
  targetScale: TargetScale
  fiEnabled: boolean
  fiResolution: FiResolution
  fiMode: FiMode
  fiMultiplier: FiMultiplier
  fiTargetFps: FiTargetFps
}

export interface CompareConfig {
  enabled: boolean
  splitRatio: number
}

export interface PlaybackStateSnapshot {
  playing: boolean
  ended: boolean
  currentTime: number
  duration: number
  volume: number
  muted: boolean
  rate: number
  videoWidth: number
  videoHeight: number
  isHdr: boolean
  hdrTransfer: string | null
  filePath: string | null
  fileName: string | null
  aiMode: AiMode
  enhance: EnhanceConfig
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

export interface ScreenshotResult {
  width: number
  height: number
  savedPath: string | null
  copiedToClipboard: boolean
}

export interface LaunchArgs {
  videoPath: string | null
  danmakuPath: string | null
  muted: boolean
}

export interface CapturedRgbaFrame {
  width: number
  height: number
  upscaled: boolean
  rgba: Uint8Array
}

export const DEFAULT_ENHANCE_CONFIG: EnhanceConfig = {
  srEnabled: false,
  srMode: 'builtin-mode-a',
  srQuality: 'balanced',
  targetScale: 'x2',
  fiEnabled: false,
  fiResolution: '1080p',
  fiMode: 'multiplier',
  fiMultiplier: 2,
  fiTargetFps: 60,
}

export const INITIAL_PLAYBACK_STATE: PlaybackStateSnapshot = {
  playing: false,
  ended: false,
  currentTime: 0,
  duration: 0,
  volume: 1,
  muted: false,
  rate: 1,
  videoWidth: 0,
  videoHeight: 0,
  isHdr: false,
  hdrTransfer: null,
  filePath: null,
  fileName: null,
  aiMode: 'off',
  enhance: DEFAULT_ENHANCE_CONFIG,
  compare: { enabled: false, splitRatio: 0.5 },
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
  gpuName: 'NVIDIA CUDA',
  activeEp: 'CUDA Native',
  zeroCopy: true,
  outputWidth: 0,
  outputHeight: 0,
}

export const INITIAL_RUNTIME_STATUS: RuntimeCheckResult = {
  cudaReady: true,
  nvdecReady: true,
  nvrtcReady: true,
  ortReady: true,
  tensorrtReady: true,
  srModelReady: true,
  rifeModelReady: true,
  gpuName: null,
  ortVersion: null,
  availableEps: [],
  assetsDir: '',
  runtimeDir: '',
  modelsDir: '',
  missing: [],
}
