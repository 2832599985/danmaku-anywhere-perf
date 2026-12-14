import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_SETTINGS } from '@/store/settings'
import {
  INITIAL_RUNTIME_STATUS,
  INITIAL_TELEMETRY,
  type PipelineTelemetry,
  type RuntimeCheckResult,
} from '@/types/ipc'

const {
  engineCheckRuntimeMock,
  engineGetTelemetryMock,
  engineSetCompareMock,
  engineSetEnhanceMock,
  telemetryListeners,
} = vi.hoisted(() => ({
  engineCheckRuntimeMock: vi.fn(),
  engineGetTelemetryMock: vi.fn(),
  engineSetCompareMock: vi.fn(),
  engineSetEnhanceMock: vi.fn(),
  telemetryListeners: new Set<(tel: PipelineTelemetry) => void>(),
}))

vi.mock('@/lib/tauriIpc', () => ({
  isTauriRuntime: () => true,
  engineCheckRuntime: () => engineCheckRuntimeMock(),
  engineGetTelemetry: () => engineGetTelemetryMock(),
  engineSetCompare: (...args: unknown[]) => engineSetCompareMock(...args),
  engineSetEnhance: (...args: unknown[]) => engineSetEnhanceMock(...args),
  listenGpuTelemetry: (cb: (tel: PipelineTelemetry) => void) => {
    telemetryListeners.add(cb)
    return () => telemetryListeners.delete(cb)
  },
}))

import {
  CudaUpscaleBridge,
  upscaleSettingsToEnhanceConfig,
} from './cudaUpscaleBridge'

describe('CudaUpscaleBridge & upscaleSettingsToEnhanceConfig', () => {
  beforeEach(() => {
    telemetryListeners.clear()
    engineCheckRuntimeMock.mockReset()
    engineGetTelemetryMock.mockReset().mockResolvedValue(INITIAL_TELEMETRY)
    engineSetCompareMock.mockReset().mockResolvedValue(undefined)
    engineSetEnhanceMock.mockReset().mockResolvedValue(undefined)
  })

  it('maps PerformanceTier and all FI/SR fields cleanly into EnhanceConfig', () => {
    const cfg = upscaleSettingsToEnhanceConfig({
      enabled: true,
      modeId: 'builtin-mode-aa',
      performanceTier: 'performance',
      targetResolution: '2k',
      frameInterpolation: {
        enabled: true,
        resolution: '1080p',
        mode: 'targetFps',
        multiplier: 3,
        targetFps: 144,
      },
    })
    expect(cfg).toEqual({
      srEnabled: true,
      srMode: 'builtin-mode-aa',
      srQuality: 'fast',
      targetScale: '2k',
      fiEnabled: true,
      fiResolution: '1080p',
      fiMode: 'targetFps',
      fiMultiplier: 3,
      fiTargetFps: 144,
    })

    for (const fiResolution of ['2k', '4k'] as const) {
      const uhdCfg = upscaleSettingsToEnhanceConfig({
        enabled: true,
        modeId: 'builtin-mode-a',
        performanceTier: 'quality',
        targetResolution: '4k',
        frameInterpolation: {
          enabled: true,
          resolution: fiResolution,
          mode: 'multiplier',
          multiplier: 2,
          targetFps: 60,
        },
      })
      expect(uhdCfg.fiResolution).toBe(fiResolution)
    }
  })

  it('detects RIFE fallback from RuntimeCheckResult even when SR activeEp masks fallback text', async () => {
    const runtime: RuntimeCheckResult = {
      ...INITIAL_RUNTIME_STATUS,
      ortReady: true,
      rifeModelReady: false,
    }
    engineCheckRuntimeMock.mockResolvedValueOnce(runtime)

    const onStatus = vi.fn()
    const onInterpolationStatus = vi.fn()
    const onStats = vi.fn()
    const onTelemetry = vi.fn()
    const onRuntime = vi.fn()

    const bridge = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus,
      onStats,
      onTelemetry,
      onRuntime,
    })

    await vi.waitFor(() => {
      expect(onRuntime).toHaveBeenCalledWith(runtime)
    })

    // Before media opens, telemetry must clear stats to null
    for (const h of telemetryListeners) {
      h({ ...INITIAL_TELEMETRY, fps: 24, sourceFps: 24 })
    }
    expect(onStats).toHaveBeenLastCalledWith(null)

    bridge.setHasMedia(true)
    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: true,
      frameInterpolation: {
        ...DEFAULT_SETTINGS.upscale.frameInterpolation,
        enabled: true,
      },
    })

    await vi.waitFor(() => {
      expect(engineSetEnhanceMock).toHaveBeenCalledTimes(1)
    })

    for (const h of telemetryListeners) {
      h({
        ...INITIAL_TELEMETRY,
        activeEp: 'TensorRT FP16',
        fps: 24,
        sourceFps: 24,
        srMs: 3.5,
      })
    }

    expect(onStatus).toHaveBeenLastCalledWith('active', null)
    expect(onInterpolationStatus).toHaveBeenLastCalledWith('fallback')
    expect(onStats).toHaveBeenLastCalledWith({
      fps: 24,
      sourceFps: 24,
      generatedFps: 0,
      cpuFrameMs: 3.5,
    })

    bridge.destroy()
  })

  it('restores status when setHasMedia flips true with unchanged config and clamps compareRatio', async () => {
    engineCheckRuntimeMock.mockResolvedValueOnce({
      ...INITIAL_RUNTIME_STATUS,
      ortReady: true,
      rifeModelReady: true,
    })
    const onStatus = vi.fn()
    const onInterpolationStatus = vi.fn()
    const bridge = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus,
      onStats: vi.fn(),
      onTelemetry: vi.fn(),
      onRuntime: vi.fn(),
    })

    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: true,
    })
    await vi.waitFor(() => expect(engineSetEnhanceMock).toHaveBeenCalled())

    bridge.setHasMedia(true)
    expect(onStatus).toHaveBeenLastCalledWith('active', null)

    bridge.setCompareRatio(1.5)
    expect(engineSetCompareMock).toHaveBeenCalledWith(true, 1)
    bridge.setCompareRatio(null)
    expect(engineSetCompareMock).toHaveBeenLastCalledWith(false, 0.5)
    bridge.destroy()
  })

  it('retries the same settings after a transient IPC failure', async () => {
    engineCheckRuntimeMock.mockResolvedValue(INITIAL_RUNTIME_STATUS)
    engineSetEnhanceMock.mockRejectedValueOnce(new Error('temporary'))
    const onStatus = vi.fn()
    const bridge = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus: vi.fn(),
      onStats: vi.fn(),
      onTelemetry: vi.fn(),
      onRuntime: vi.fn(),
    })
    bridge.setHasMedia(true)
    const cfg = { ...DEFAULT_SETTINGS.upscale, enabled: true }
    bridge.apply(cfg)
    await vi.waitFor(() =>
      expect(onStatus).toHaveBeenLastCalledWith('error', 'temporary')
    )
    bridge.apply(cfg)
    await vi.waitFor(() =>
      expect(onStatus).toHaveBeenLastCalledWith('active', null)
    )
    expect(engineSetEnhanceMock).toHaveBeenCalledTimes(2)
    bridge.destroy()
  })

  it('coalesces rapid hot-switches during playback without dropping the final config', async () => {
    engineCheckRuntimeMock.mockResolvedValueOnce(INITIAL_RUNTIME_STATUS)
    let resolveFirst!: () => void
    engineSetEnhanceMock
      .mockImplementationOnce(
        () =>
          new Promise<void>((res) => {
            resolveFirst = res
          })
      )
      .mockResolvedValue(undefined)

    const onStatus = vi.fn()
    const bridge = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus: vi.fn(),
      onStats: vi.fn(),
      onTelemetry: vi.fn(),
      onRuntime: vi.fn(),
    })
    bridge.setHasMedia(true)

    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: true,
      performanceTier: 'performance',
    })
    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: true,
      performanceTier: 'quality',
    })
    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: true,
      performanceTier: 'ultra',
      modeId: 'builtin-mode-ca',
      frameInterpolation: {
        ...DEFAULT_SETTINGS.upscale.frameInterpolation,
        enabled: true,
        resolution: '2k',
      },
    })

    resolveFirst()
    await vi.waitFor(() => {
      expect(engineSetEnhanceMock).toHaveBeenCalledTimes(2)
    })
    const lastCall =
      engineSetEnhanceMock.mock.calls[
        engineSetEnhanceMock.mock.calls.length - 1
      ]?.[0]
    expect(lastCall).toMatchObject({
      srEnabled: true,
      srQuality: 'ultra',
      srMode: 'builtin-mode-ca',
      fiEnabled: true,
      fiResolution: '2k',
    })
    expect(onStatus).toHaveBeenLastCalledWith('active', null)
    bridge.destroy()
  })

  it('reports idle status on FI-only RIFE fallback and scales generatedFps by playbackRate', async () => {
    engineCheckRuntimeMock.mockResolvedValueOnce({
      ...INITIAL_RUNTIME_STATUS,
      ortReady: true,
      rifeModelReady: false,
    })
    const onStatus = vi.fn()
    const onInterpolationStatus = vi.fn()
    const onStats = vi.fn()
    let currentRate = 2
    const bridge = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus,
      onStats,
      onTelemetry: vi.fn(),
      onRuntime: vi.fn(),
      getPlaybackRate: () => currentRate,
    })

    await vi.waitFor(() => {
      expect(engineCheckRuntimeMock).toHaveBeenCalled()
    })
    bridge.setHasMedia(true)
    bridge.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: false,
      frameInterpolation: {
        ...DEFAULT_SETTINGS.upscale.frameInterpolation,
        enabled: true,
      },
    })
    await vi.waitFor(() => {
      expect(engineSetEnhanceMock).toHaveBeenCalledTimes(1)
    })
    // FI-only with unavailable RIFE must NOT report active upscaleStatus
    expect(onStatus).toHaveBeenLastCalledWith('idle', null)
    expect(onInterpolationStatus).toHaveBeenLastCalledWith('fallback')

    // Now test active FI at 2x playbackRate: 48 output fps on 24 src fps at 2x rate = 0 generated RIFE fps
    engineCheckRuntimeMock.mockResolvedValueOnce({
      ...INITIAL_RUNTIME_STATUS,
      ortReady: true,
      rifeModelReady: true,
    })
    const bridge2 = new CudaUpscaleBridge({
      onStatus,
      onInterpolationStatus,
      onStats,
      onTelemetry: vi.fn(),
      onRuntime: vi.fn(),
      getPlaybackRate: () => currentRate,
    })
    bridge2.setHasMedia(true)
    bridge2.apply({
      ...DEFAULT_SETTINGS.upscale,
      enabled: false,
      frameInterpolation: {
        ...DEFAULT_SETTINGS.upscale.frameInterpolation,
        enabled: true,
      },
    })
    for (const h of telemetryListeners) {
      h({
        ...INITIAL_TELEMETRY,
        activeEp: 'TensorRT FP16 · 2× FI',
        fps: 48,
        sourceFps: 24,
        rifeMs: 4.0,
      })
    }
    expect(onStats).toHaveBeenLastCalledWith(
      expect.objectContaining({ generatedFps: 0 })
    )
    currentRate = 1
    for (const h of telemetryListeners) {
      h({
        ...INITIAL_TELEMETRY,
        activeEp: 'TensorRT FP16 · 2× FI',
        fps: 48,
        sourceFps: 24,
        rifeMs: 4.0,
      })
    }
    expect(onStats).toHaveBeenLastCalledWith(
      expect.objectContaining({ generatedFps: 24 })
    )
    bridge.destroy()
    bridge2.destroy()
  })
})
