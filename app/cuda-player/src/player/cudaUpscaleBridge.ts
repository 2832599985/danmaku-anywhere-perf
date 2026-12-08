import {
  engineCheckRuntime,
  engineGetTelemetry,
  engineSetCompare,
  engineSetEnhance,
  isTauriRuntime,
  listenGpuTelemetry,
} from '@/lib/tauriIpc'
import type {
  InterpolationStatus,
  UpscaleStats,
  UpscaleStatus,
} from '@/store/playerStore'
import type { UpscaleSettings } from '@/store/settings'
import type {
  EnhanceConfig,
  PipelineTelemetry,
  RuntimeCheckResult,
  SrQuality,
} from '@/types/ipc'

export interface CudaUpscaleCallbacks {
  onStatus: (status: UpscaleStatus, error?: string | null) => void
  onInterpolationStatus: (status: InterpolationStatus) => void
  onStats: (stats: UpscaleStats | null) => void
  onTelemetry: (telemetry: PipelineTelemetry) => void
  onRuntime: (runtime: RuntimeCheckResult) => void
}

export const upscaleSettingsToEnhanceConfig = (
  settings: UpscaleSettings
): EnhanceConfig => {
  const srQuality: SrQuality =
    settings.performanceTier === 'performance'
      ? 'fast'
      : settings.performanceTier
  return {
    srEnabled: settings.enabled,
    srMode: settings.modeId,
    srQuality,
    targetScale: settings.targetResolution,
    fiEnabled: settings.frameInterpolation.enabled,
    fiResolution: settings.frameInterpolation.resolution,
    fiMode: settings.frameInterpolation.mode,
    fiMultiplier: settings.frameInterpolation.multiplier,
    fiTargetFps: settings.frameInterpolation.targetFps,
  }
}

/**
 * Synchronizes `app/player`'s `UpscaleSettings` + `compareRatio` to the native
 * Rust CUDA / TensorRT / RIFE pipeline and mirrors real GPU telemetry back into
 * the Zustand store.
 *
 * Uses a strictly serialized coalescing queue for `engine_set_enhance` so rapid
 * clicks across quality tiers, scales, and interpolation multipliers never race
 * out of order across Tauri's IPC thread pool.
 */
export class CudaUpscaleBridge {
  private readonly callbacks: CudaUpscaleCallbacks
  private unlistenTelemetry: (() => void) | null = null
  private destroyed = false

  private latestConfig: EnhanceConfig | null = null
  private lastAppliedKey = ''
  private seq = 0
  private flushing = false

  private compareRaf = 0
  private pendingCompare: { enabled: boolean; ratio: number } | null = null
  private hasMedia = false

  constructor(callbacks: CudaUpscaleCallbacks) {
    this.callbacks = callbacks
    if (isTauriRuntime()) {
      this.unlistenTelemetry = listenGpuTelemetry((tel) => {
        if (!this.destroyed) this.handleTelemetry(tel)
      })
      void engineCheckRuntime()
        .then((rt) => {
          if (!this.destroyed) this.callbacks.onRuntime(rt)
        })
        .catch(() => undefined)
      void engineGetTelemetry()
        .then((tel) => {
          if (!this.destroyed) this.handleTelemetry(tel)
        })
        .catch(() => undefined)
    }
  }

  setHasMedia(hasMedia: boolean): void {
    this.hasMedia = hasMedia
    if (!hasMedia) {
      this.callbacks.onStatus('idle', null)
      this.callbacks.onInterpolationStatus('off')
      this.callbacks.onStats(null)
    }
  }

  apply(settings: UpscaleSettings): void {
    if (this.destroyed) return
    const cfg = upscaleSettingsToEnhanceConfig(settings)
    const key = JSON.stringify(cfg)
    this.latestConfig = cfg

    const active = cfg.srEnabled || cfg.fiEnabled
    if (!active) {
      this.callbacks.onStatus('idle', null)
      this.callbacks.onInterpolationStatus('off')
    } else if (this.hasMedia) {
      this.callbacks.onStatus(
        isTauriRuntime() ? 'initializing' : 'active',
        null
      )
      this.callbacks.onInterpolationStatus(cfg.fiEnabled ? 'active' : 'off')
    }

    if (key === this.lastAppliedKey) {
      if (active && this.hasMedia) {
        this.callbacks.onStatus('active', null)
      }
      return
    }
    this.lastAppliedKey = key
    this.seq += 1

    if (!isTauriRuntime()) {
      if (active && this.hasMedia) {
        this.callbacks.onStatus('active', null)
        this.callbacks.onInterpolationStatus(cfg.fiEnabled ? 'active' : 'off')
        this.callbacks.onStats({
          fps: cfg.fiEnabled ? 60 : 24,
          sourceFps: 24,
          generatedFps: cfg.fiEnabled ? 36 : 0,
          cpuFrameMs: cfg.srEnabled ? 3.2 : 1.1,
        })
      }
      return
    }

    void this.flushEnhanceQueue()
  }

  setCompareRatio(ratio: number | null): void {
    if (this.destroyed || !isTauriRuntime()) return
    this.pendingCompare = {
      enabled: ratio !== null,
      ratio: ratio ?? 0.5,
    }
    if (this.compareRaf === 0) {
      this.compareRaf = window.requestAnimationFrame(() => {
        this.compareRaf = 0
        const next = this.pendingCompare
        if (!next || this.destroyed) return
        this.pendingCompare = null
        void engineSetCompare(next.enabled, next.ratio).catch(() => undefined)
      })
    }
  }

  private async flushEnhanceQueue(): Promise<void> {
    if (this.flushing) return
    this.flushing = true
    try {
      while (!this.destroyed && this.latestConfig) {
        const sentSeq = this.seq
        const target = this.latestConfig
        try {
          await engineSetEnhance(target)
          if (this.destroyed) return
          if (this.seq === sentSeq) {
            const active = target.srEnabled || target.fiEnabled
            this.callbacks.onStatus(
              active && this.hasMedia ? 'active' : 'idle',
              null
            )
            this.callbacks.onInterpolationStatus(
              target.fiEnabled && this.hasMedia ? 'active' : 'off'
            )
            break
          }
        } catch (err) {
          if (this.destroyed) return
          const msg = err instanceof Error ? err.message : String(err)
          this.callbacks.onStatus('error', msg)
          if (this.seq === sentSeq) break
        }
      }
    } finally {
      this.flushing = false
    }
  }

  private handleTelemetry(tel: PipelineTelemetry): void {
    this.callbacks.onTelemetry(tel)
    const cfg = this.latestConfig
    const fiRequested = Boolean(cfg?.fiEnabled)
    const srRequested = Boolean(cfg?.srEnabled)
    const totalGpuMs =
      tel.nvdecMs + tel.cudaPreMs + tel.rifeMs + tel.srMs + tel.presentMs
    const outFps = Math.round(tel.fps * 10) / 10
    const srcFps = Math.round(tel.sourceFps * 10) / 10
    const genFps = fiRequested
      ? Math.max(0, Math.round((tel.fps - tel.sourceFps) * 10) / 10)
      : 0

    this.callbacks.onStats({
      fps: outFps,
      sourceFps: srcFps,
      generatedFps: genFps,
      cpuFrameMs: Math.round(totalGpuMs * 10) / 10,
    })

    if (this.hasMedia && (srRequested || fiRequested)) {
      if (!this.flushing) {
        this.callbacks.onStatus('active', null)
      }
      if (fiRequested) {
        const fellBack = tel.activeEp.includes('RIFE fallback')
        this.callbacks.onInterpolationStatus(fellBack ? 'fallback' : 'active')
      } else {
        this.callbacks.onInterpolationStatus('off')
      }
    }
  }

  getDebugSnapshot(): Record<string, unknown> {
    return {
      backend: 'cuda-nvdec-tensorrt-d3d11',
      latestConfig: this.latestConfig,
      hasMedia: this.hasMedia,
      flushing: this.flushing,
    }
  }

  destroy(): void {
    this.destroyed = true
    this.unlistenTelemetry?.()
    this.unlistenTelemetry = null
    if (this.compareRaf) {
      window.cancelAnimationFrame(this.compareRaf)
      this.compareRaf = 0
    }
  }
}
