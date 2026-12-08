export type AiMode =
  | 'off'
  | 'cudaSharpen2x'
  | 'span2x'
  | 'rife2x'
  | 'rifePlusSpan2x'

export type SrQuality = 'fast' | 'balanced' | 'quality' | 'ultra'

export type TargetScale = 'native' | 'x2' | 'x4' | '1080p' | '2k' | '4k'

export type FiMode = 'multiplier' | 'targetFps'

export type FiMultiplier = 2 | 3 | 4

export type FiTargetFps = 60 | 90 | 120 | 144

export interface EnhanceConfig {
  srEnabled: boolean
  srQuality: SrQuality
  targetScale: TargetScale
  fiEnabled: boolean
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

export interface SrQualityMeta {
  id: SrQuality
  label: string
  hint: string
  usesAi: boolean
}

export const SR_QUALITY_OPTIONS: readonly SrQualityMeta[] = [
  {
    id: 'fast',
    label: '快速',
    hint: 'CUDA Catmull-Rom 缩放 + 轻度边缘锐化 (<0.3ms)',
    usesAi: false,
  },
  {
    id: 'balanced',
    label: '均衡',
    hint: 'CUDA 动漫线条修复 + 强锐化（高帧率/4K 推荐）',
    usesAi: false,
  },
  {
    id: 'quality',
    label: '高质',
    hint: 'TensorRT FP16 AI 超分辨率 (sr_2x.onnx) + CUDA 缩放',
    usesAi: true,
  },
  {
    id: 'ultra',
    label: '极致',
    hint: 'TensorRT FP16 AI 超分 + 动漫线稿二次精锐化',
    usesAi: true,
  },
] as const

export interface TargetScaleMeta {
  id: TargetScale
  label: string
}

export const TARGET_SCALE_OPTIONS: readonly TargetScaleMeta[] = [
  { id: 'x2', label: '2×' },
  { id: 'x4', label: '4×' },
  { id: '1080p', label: '1080p' },
  { id: '2k', label: '2K' },
  { id: '4k', label: '4K' },
  { id: 'native', label: '原生' },
] as const

export const FI_MULTIPLIER_OPTIONS: readonly FiMultiplier[] = [2, 3, 4] as const

export const FI_TARGET_FPS_OPTIONS: readonly FiTargetFps[] = [
  60, 90, 120, 144,
] as const

export const RATE_OPTIONS = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0] as const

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

export const DEFAULT_ENHANCE_CONFIG: EnhanceConfig = {
  srEnabled: false,
  srQuality: 'quality',
  targetScale: 'x2',
  fiEnabled: false,
  fiMode: 'multiplier',
  fiMultiplier: 2,
  fiTargetFps: 60,
}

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
  enhance: DEFAULT_ENHANCE_CONFIG,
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

export const qualityLabel = (q: SrQuality): string =>
  SR_QUALITY_OPTIONS.find((item) => item.id === q)?.label ?? '高质'

export const scaleLabel = (s: TargetScale): string =>
  TARGET_SCALE_OPTIONS.find((item) => item.id === s)?.label ?? '2×'

export const formatSrStatus = (cfg: EnhanceConfig): string => {
  if (!cfg.srEnabled) return '关'
  return `${scaleLabel(cfg.targetScale)} · ${qualityLabel(cfg.srQuality)}`
}

export const formatFiStatus = (cfg: EnhanceConfig): string => {
  if (!cfg.fiEnabled) return '关'
  return cfg.fiMode === 'multiplier'
    ? `${cfg.fiMultiplier}×`
    : `${cfg.fiTargetFps}fps`
}

export const isSrQualitySupported = (
  quality: SrQuality,
  runtime: RuntimeCheckResult,
  checked: boolean
): boolean => {
  if (!checked) return true
  if (quality === 'fast' || quality === 'balanced') return runtime.nvrtcReady
  return runtime.nvrtcReady && runtime.ortReady && runtime.srModelReady
}

export const isRifeSupported = (
  runtime: RuntimeCheckResult,
  checked: boolean
): boolean => {
  if (!checked) return true
  return runtime.nvrtcReady && runtime.ortReady && runtime.rifeModelReady
}

export const deriveLegacyAiMode = (cfg: EnhanceConfig): AiMode => {
  const usesAiSr =
    cfg.srEnabled && (cfg.srQuality === 'quality' || cfg.srQuality === 'ultra')
  if (!cfg.srEnabled && !cfg.fiEnabled) return 'off'
  if (!cfg.srEnabled && cfg.fiEnabled) return 'rife2x'
  if (cfg.srEnabled && !cfg.fiEnabled) {
    return usesAiSr ? 'span2x' : 'cudaSharpen2x'
  }
  return 'rifePlusSpan2x'
}
