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
  getPlaybackRate?: () => number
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
  private lastStatus: UpscaleStatus = 'idle'
  private runtime: RuntimeCheckResult | null = null
  private lastTelemetry: PipelineTelemetry | null = null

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
          if (this.destroyed) return
          this.runtime = rt
          this.callbacks.onRuntime(rt)
          if (this.hasMedia && this.latestConfig) {
            if (!this.flushing && this.lastStatus !== 'error') {
              this.emitStatus(
                this.isEffectivelyActive(this.latestConfig) ? 'active' : 'idle',
                null
              )
            }
            this.callbacks.onInterpolationStatus(
              this.computeInterpolationStatus(this.latestConfig)
            )
          }
        })
        .catch(() => undefined)
      void engineGetTelemetry()
        .then((tel) => {
          if (!this.destroyed) this.handleTelemetry(tel)
        })
        .catch(() => undefined)
    }
  }

  private emitStatus(status: UpscaleStatus, error: string | null = null): void {
    this.lastStatus = status
    this.callbacks.onStatus(status, error)
  }

  private isInterpolationFallback(
    tel: PipelineTelemetry | null = this.lastTelemetry
  ): boolean {
    if (tel?.activeEp.includes('RIFE fallback')) return true
    if (
      this.runtime !== null &&
      (!this.runtime.ortReady || !this.runtime.rifeModelReady)
    ) {
      return true
    }
    return false
  }

  private computeInterpolationStatus(
    cfg: EnhanceConfig,
    tel: PipelineTelemetry | null = this.lastTelemetry
  ): InterpolationStatus {
    if (!this.hasMedia || !cfg.fiEnabled) return 'off'
    if (tel && this.targetMet(cfg, tel)) return 'off'
    return this.isInterpolationFallback(tel) ? 'fallback' : 'active'
  }

  private targetMet(cfg: EnhanceConfig, tel: PipelineTelemetry): boolean {
    return cfg.fiMode === 'targetFps' && tel.sourceFps >= cfg.fiTargetFps
  }

  private isEffectivelyActive(
    cfg: EnhanceConfig,
    tel: PipelineTelemetry | null = this.lastTelemetry
  ): boolean {
    if (!this.hasMedia) return false
    if (cfg.srEnabled) return true
    if (this.computeInterpolationStatus(cfg, tel) === 'active') return true
    return false
  }

  setHasMedia(hasMedia: boolean): void {
    this.hasMedia = hasMedia
    if (!hasMedia) {
      this.emitStatus('idle', null)
      this.callbacks.onInterpolationStatus('off')
      this.callbacks.onStats(null)
      return
    }
    if (this.latestConfig) {
      const requested =
        this.latestConfig.srEnabled || this.latestConfig.fiEnabled
      if (!requested) {
        this.emitStatus('idle', null)
        this.callbacks.onInterpolationStatus('off')
      } else if (!this.flushing && this.lastStatus !== 'error') {
        this.emitStatus(
          this.isEffectivelyActive(this.latestConfig) ? 'active' : 'idle',
          null
        )
        this.callbacks.onInterpolationStatus(
          this.computeInterpolationStatus(this.latestConfig)
        )
      }
    }
  }

  apply(settings: UpscaleSettings): void {
    if (this.destroyed) return
    const cfg = upscaleSettingsToEnhanceConfig(settings)
    const key = JSON.stringify(cfg)
    this.latestConfig = cfg

    const active = cfg.srEnabled || cfg.fiEnabled
    if (key === this.lastAppliedKey) {
      if (!this.hasMedia || !active) {
        this.emitStatus('idle', null)
        this.callbacks.onInterpolationStatus('off')
      } else if (!this.flushing && this.lastStatus !== 'error') {
        this.emitStatus(this.isEffectivelyActive(cfg) ? 'active' : 'idle', null)
        this.callbacks.onInterpolationStatus(
          this.computeInterpolationStatus(cfg)
        )
      }
      return
    }

    if (!active || !this.hasMedia) {
      this.emitStatus('idle', null)
      this.callbacks.onInterpolationStatus('off')
    } else {
      const effActive = this.isEffectivelyActive(cfg)
      this.emitStatus(
        isTauriRuntime() ? 'initializing' : effActive ? 'active' : 'idle',
        null
      )
      this.callbacks.onInterpolationStatus(this.computeInterpolationStatus(cfg))
    }

    this.lastAppliedKey = key
    this.seq += 1

    if (!isTauriRuntime()) {
      if (active && this.hasMedia) {
        const fellBack = this.computeInterpolationStatus(cfg) === 'fallback'
        this.emitStatus(this.isEffectivelyActive(cfg) ? 'active' : 'idle', null)
        this.callbacks.onInterpolationStatus(
          cfg.fiEnabled ? (fellBack ? 'fallback' : 'active') : 'off'
        )
        this.callbacks.onStats({
          fps: cfg.fiEnabled && !fellBack ? 60 : 24,
          sourceFps: 24,
          generatedFps: cfg.fiEnabled && !fellBack ? 36 : 0,
          cpuFrameMs: cfg.srEnabled ? 3.2 : 1.1,
        })
      }
      return
    }

    void this.flushEnhanceQueue()
  }

  setCompareRatio(ratio: number | null): void {
    if (this.destroyed || !isTauriRuntime()) return
    const clamped =
      ratio === null || !Number.isFinite(ratio)
        ? 0.5
        : Math.max(0, Math.min(1, ratio))
    this.pendingCompare = {
      enabled: ratio !== null,
      ratio: clamped,
    }
    if (
      typeof window === 'undefined' ||
      typeof window.requestAnimationFrame !== 'function'
    ) {
      const next = this.pendingCompare
      this.pendingCompare = null
      if (next) {
        void engineSetCompare(next.enabled, next.ratio).catch(() => undefined)
      }
      return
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
            this.emitStatus(
              this.isEffectivelyActive(target) ? 'active' : 'idle',
              null
            )
            this.callbacks.onInterpolationStatus(
              this.computeInterpolationStatus(target)
            )
            break
          }
        } catch (err) {
          if (this.destroyed) return
          if (this.seq !== sentSeq) continue
          this.lastAppliedKey = ''
          const msg = err instanceof Error ? err.message : String(err)
          this.emitStatus('error', msg)
          if (this.seq === sentSeq) break
        }
      }
    } finally {
      this.flushing = false
    }
  }

  private handleTelemetry(tel: PipelineTelemetry): void {
    this.lastTelemetry = tel
    this.callbacks.onTelemetry(tel)
    if (!this.hasMedia) {
      this.callbacks.onStats(null)
      return
    }
    const cfg = this.latestConfig
    const fiRequested = Boolean(cfg?.fiEnabled && !this.targetMet(cfg, tel))
    const srRequested = Boolean(cfg?.srEnabled)
    const fellBack = fiRequested && this.isInterpolationFallback(tel)
    const totalGpuMs =
      tel.nvdecMs + tel.cudaPreMs + tel.rifeMs + tel.srMs + tel.presentMs
    const rateRaw = this.callbacks.getPlaybackRate?.() ?? 1
    const rate = Number.isFinite(rateRaw)
      ? Math.max(0.25, Math.min(4, rateRaw))
      : 1
    const outFps = Math.round(tel.fps * 10) / 10
    const srcFps = Math.round(tel.sourceFps * 10) / 10
    const genFps =
      fiRequested && !fellBack
        ? Math.max(0, Math.round((tel.fps - tel.sourceFps * rate) * 10) / 10)
        : 0

    this.callbacks.onStats({
      fps: outFps,
      sourceFps: srcFps,
      generatedFps: genFps,
      cpuFrameMs: Math.round(totalGpuMs * 10) / 10,
    })

    if (srRequested || fiRequested) {
      if (!this.flushing && this.lastStatus !== 'error') {
        const effActive = srRequested || (fiRequested && !fellBack)
        this.emitStatus(effActive ? 'active' : 'idle', null)
      }
      this.callbacks.onInterpolationStatus(
        fiRequested ? (fellBack ? 'fallback' : 'active') : 'off'
      )
    } else {
      if (!this.flushing && this.lastStatus !== 'error') {
        this.emitStatus('idle', null)
      }
      this.callbacks.onInterpolationStatus('off')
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
