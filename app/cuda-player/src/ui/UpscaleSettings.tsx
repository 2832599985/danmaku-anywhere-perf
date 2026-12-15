import { Alert, Box, Stack, Typography } from '@mui/material'
import { alpha } from '@mui/material/styles'
import { usePlayerStore } from '@/store/playerStore'
import type {
  InterpolationMode,
  InterpolationMultiplier,
  InterpolationResolution,
  InterpolationTargetFps,
  PerformanceTier,
  TargetResolution,
  UpscaleModeId,
} from '@/store/settings'
import {
  GREEN,
  hardShadow,
  INK,
  LINE_SUBTLE,
  MONO,
  PAPER,
  VERMILION,
} from '@/theme/theme'
import {
  InkBlinkDot,
  InkLabel,
  type InkOption,
  InkSection,
  InkSlider,
  InkStamp,
  InkSwitch,
  InkToggleGroup,
} from './ink'

const MODES: InkOption<UpscaleModeId>[] = [
  { value: 'builtin-mode-a', label: 'A', mono: true },
  { value: 'builtin-mode-b', label: 'B', mono: true },
  { value: 'builtin-mode-c', label: 'C', mono: true },
  { value: 'builtin-mode-aa', label: 'A+A', mono: true },
  { value: 'builtin-mode-bb', label: 'B+B', mono: true },
  { value: 'builtin-mode-ca', label: 'C+A', mono: true },
]

const MODE_CAPTIONS: Record<UpscaleModeId, string> = {
  'builtin-mode-a': '还原型：适合大多数现代番剧',
  'builtin-mode-b': '去伪影：适合网络低码率片源',
  'builtin-mode-c': '强降噪：适合老片与实拍',
  'builtin-mode-aa': '双重还原：线条更锐利',
  'builtin-mode-bb': '双重去伪影：压缩痕迹重灾区',
  'builtin-mode-ca': '先降噪再锐化线稿，适合老番与低码率片源',
}

const TIERS: InkOption<PerformanceTier>[] = [
  { value: 'performance', label: '快速', mono: true },
  { value: 'balanced', label: '均衡', mono: true },
  { value: 'quality', label: '高质', mono: true },
  { value: 'ultra', label: '极致', mono: true },
]

const SCALES: InkOption<TargetResolution>[] = [
  { value: 'x2', label: '2×', mono: true },
  { value: 'x4', label: '4×', mono: true },
  { value: 'x8', label: '8×', mono: true },
  { value: 'x16', label: '16×', mono: true },
  { value: 'x32', label: '32×', mono: true },
  { value: '720p', label: '720p', mono: true },
  { value: '1080p', label: '1080p', mono: true },
  { value: '2k', label: '2K', mono: true },
  { value: '4k', label: '4K', mono: true },
  { value: 'native', label: '原生', mono: true },
]

const INTERP_MODES: InkOption<InterpolationMode>[] = [
  { value: 'multiplier', label: '倍率', mono: true },
  { value: 'targetFps', label: '目标帧率', mono: true },
]

const INTERP_MULTIPLIERS: InkOption<InterpolationMultiplier>[] = [
  { value: 2, label: '2×', mono: true },
  { value: 3, label: '3×', mono: true },
  { value: 4, label: '4×', mono: true },
]

const INTERP_TARGET_FPS: InkOption<InterpolationTargetFps>[] = [
  { value: 60, label: '60', mono: true },
  { value: 120, label: '120', mono: true },
  { value: 144, label: '144', mono: true },
  { value: 170, label: '170', mono: true },
]

/** Compute target resolution display (handles multipliers and presets). */
const computeTargetDisplay = (
  targetResolution: TargetResolution,
  videoWidth: number,
  videoHeight: number,
  fiEnabled: boolean
): string => {
  if (targetResolution === 'native') return `${videoWidth}×${videoHeight}`
  if (targetResolution.startsWith('x') && videoWidth && videoHeight) {
    const requested = Number(targetResolution.slice(1))
    const extended =
      requested >= 16 && !fiEnabled && videoWidth <= 1920 && videoHeight <= 1080
    const factor = Math.min(
      requested,
      (extended ? 7680 : 3840) / videoWidth,
      (extended ? 4320 : 2160) / videoHeight
    )
    const even = (n: number) => Math.max(2, Math.round(n * factor) & ~1)
    return `${even(videoWidth)}×${even(videoHeight)}`
  }
  return targetResolution.toUpperCase()
}

export const UpscaleSettings = () => {
  const upscale = usePlayerStore((s) => s.upscale)
  const upscaleStatus = usePlayerStore((s) => s.upscaleStatus)
  const upscaleError = usePlayerStore((s) => s.upscaleError)
  const upscaleStats = usePlayerStore((s) => s.upscaleStats)
  const cudaTelemetry = usePlayerStore((s) => s.cudaTelemetry)
  const cudaRuntime = usePlayerStore((s) => s.cudaRuntime)
  const interpolationStatus = usePlayerStore((s) => s.interpolationStatus)
  const compareRatio = usePlayerStore((s) => s.compareRatio)
  const playback = usePlayerStore((s) => s.playback)
  const showPerformanceHud = usePlayerStore(
    (s) => s.playbackSettings.showPerformanceHud
  )
  const updateUpscale = usePlayerStore((s) => s.updateUpscale)
  const updatePlayback = usePlayerStore((s) => s.updatePlaybackSettings)
  const setCompareRatio = usePlayerStore((s) => s.setCompareRatio)

  const supported = cudaRuntime ? cudaRuntime.cudaReady : true
  const fi = upscale.frameInterpolation

  const targetMet =
    fi.enabled &&
    fi.mode === 'targetFps' &&
    (cudaTelemetry?.sourceFps ?? 0) >= fi.targetFps
  const interpolationCaption = targetMet
    ? '片源帧率已达到目标，无需补帧'
    : interpolationStatus === 'active'
      ? 'CUDA RIFE 零拷贝补帧运行中 · Active'
      : interpolationStatus === 'fallback'
        ? upscale.enabled
          ? 'RIFE 不可用或与超分模型不兼容，仅运行超分 · Fell back'
          : 'RIFE 不可用，补帧未生效 · Fell back'
        : fi.enabled && cudaRuntime && !cudaRuntime.ortReady
          ? 'ONNX Runtime 未就绪，补帧暂不可用 · ORT Missing'
          : fi.enabled && cudaRuntime && !cudaRuntime.rifeModelReady
            ? 'RIFE 模型未就绪，启用后将自动回退 · Model Missing'
            : null

  const wantsAiSr =
    upscale.enabled &&
    (upscale.performanceTier === 'quality' ||
      upscale.performanceTier === 'ultra')
  const srFallbackCaption = !wantsAiSr
    ? null
    : cudaTelemetry?.activeEp.includes('Hybrid AI+Anime4K')
      ? '混合超分：原始帧使用 AI 超分，补帧使用 CUDA Anime4K'
      : cudaTelemetry?.activeEp.includes('(SR auto)')
        ? 'TensorRT AI 超分超出当前补帧帧率预算，已自动切换为 CUDA Anime4K CNN 保流畅'
        : cudaTelemetry?.activeEp.includes('SR fallback')
          ? 'TensorRT / ORT 超分已回退到 CUDA Anime4K · SR Fallback'
          : cudaRuntime && !cudaRuntime.ortReady
            ? 'ONNX Runtime 未就绪，高画质档位将回退到 CUDA Anime4K · ORT Missing'
            : cudaRuntime && !cudaRuntime.srModelReady
              ? 'AI 超分模型未就绪，高画质档位将回退到 CUDA Anime4K · Model Missing'
              : null

  // Preset detection
  const presets: {
    id: UpscaleModeId
    name: string
    combo: string
    check: () => boolean
  }[] = [
    {
      id: 'builtin-mode-a',
      name: '省电',
      combo: 'A · 2× · OFF',
      check: () =>
        upscale.enabled &&
        upscale.modeId === 'builtin-mode-a' &&
        upscale.performanceTier === 'performance' &&
        upscale.targetResolution === 'x2' &&
        !fi.enabled,
    },
    {
      id: 'builtin-mode-b',
      name: '均衡',
      combo: 'B · 2× · 60',
      check: () =>
        upscale.enabled &&
        upscale.modeId === 'builtin-mode-b' &&
        upscale.performanceTier === 'balanced' &&
        upscale.targetResolution === 'x2' &&
        fi.enabled &&
        (fi.resolution === '1080p' ||
          fi.resolution === '2k' ||
          fi.resolution === '4k') &&
        fi.mode === 'targetFps' &&
        fi.targetFps === 60,
    },
    {
      id: 'builtin-mode-ca',
      name: '画质狂',
      combo: 'C+A · 4× · 120',
      check: () =>
        upscale.enabled &&
        upscale.modeId === 'builtin-mode-ca' &&
        upscale.targetResolution === 'x4' &&
        fi.enabled &&
        (fi.resolution === '1080p' ||
          fi.resolution === '2k' ||
          fi.resolution === '4k') &&
        fi.mode === 'targetFps' &&
        fi.targetFps === 120 &&
        upscale.performanceTier === 'ultra',
    },
  ]

  const activePreset = presets.find((p) => p.check())

  return (
    <Stack spacing={2.5}>
      {/* Preset cards */}
      <InkSection zh="一键预设" en="PRESET">
        <Box
          sx={{
            display: 'grid',
            gridTemplateColumns: 'repeat(3, 1fr)',
            gap: '8px',
          }}
        >
          {presets.map((preset, idx) => {
            const isActive = activePreset?.id === preset.id
            return (
              <Box
                key={preset.id}
                component="button"
                type="button"
                disabled={!supported}
                onClick={() => {
                  if (!supported) return
                  if (preset.id === 'builtin-mode-a') {
                    updateUpscale({
                      enabled: true,
                      modeId: 'builtin-mode-a',
                      performanceTier: 'performance',
                      targetResolution: 'x2',
                      frameInterpolation: { enabled: false },
                    })
                  } else if (preset.id === 'builtin-mode-b') {
                    updateUpscale({
                      enabled: true,
                      modeId: 'builtin-mode-b',
                      performanceTier: 'balanced',
                      targetResolution: 'x2',
                      frameInterpolation: {
                        enabled: true,
                        resolution:
                          fi.resolution === '2k' || fi.resolution === '4k'
                            ? fi.resolution
                            : '1080p',
                        mode: 'targetFps',
                        targetFps: 60,
                      },
                    })
                  } else if (preset.id === 'builtin-mode-ca') {
                    updateUpscale({
                      enabled: true,
                      modeId: 'builtin-mode-ca',
                      targetResolution: 'x4',
                      performanceTier: 'ultra',
                      frameInterpolation: {
                        enabled: true,
                        resolution:
                          fi.resolution === '2k' || fi.resolution === '4k'
                            ? fi.resolution
                            : '1080p',
                        mode: 'targetFps',
                        targetFps: 120,
                      },
                    })
                  }
                }}
                sx={{
                  appearance: 'none',
                  cursor: supported ? 'pointer' : 'default',
                  opacity: supported ? 1 : 0.4,
                  pointerEvents: supported ? 'auto' : 'none',
                  position: 'relative',
                  padding: '12px 8px',
                  // Constant 2px footprint; the stroke only changes colour.
                  border: `2px solid ${isActive ? VERMILION : 'transparent'}`,
                  background: isActive ? alpha(VERMILION, 0.12) : 'transparent',
                  display: 'flex',
                  flexDirection: 'column',
                  alignItems: 'center',
                  gap: '4px',
                  transition:
                    'border-color 0ms, background-color 0ms, box-shadow 0ms',
                  '&:hover': isActive ? {} : { borderColor: PAPER },
                  boxShadow: isActive
                    ? hardShadow(4)
                    : `inset 0 0 0 1px ${alpha(PAPER, 0.22)}`,
                  '&:focus-visible': {
                    outline: `2px solid ${VERMILION}`,
                    outlineOffset: '2px',
                  },
                }}
              >
                {isActive && (
                  <InkStamp
                    rotate={-8}
                    sx={{
                      position: 'absolute',
                      top: -11,
                      right: -11,
                    }}
                  >
                    NOW
                  </InkStamp>
                )}
                <Box
                  aria-hidden
                  sx={{ display: 'flex', alignItems: 'flex-end', gap: '3px' }}
                >
                  {[0, 1, 2].map((level) => (
                    <Box
                      key={level}
                      sx={{
                        width: 6,
                        height: 8 + level * 5,
                        background: level <= idx ? PAPER : alpha(PAPER, 0.16),
                      }}
                    />
                  ))}
                </Box>
                <Typography
                  sx={{
                    fontSize: 12,
                    fontWeight: 700,
                    color: PAPER,
                  }}
                >
                  {preset.name}
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 9,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.6),
                  }}
                >
                  {preset.combo}
                </Typography>
              </Box>
            )
          })}
        </Box>
      </InkSection>

      {/* Master block */}
      <Box sx={{ border: LINE_SUBTLE, padding: '12px' }}>
        <Stack spacing={1.5}>
          <Stack
            direction="row"
            alignItems="center"
            justifyContent="space-between"
          >
            <InkLabel zh="超分辨率" en="CUDA · TENSORRT FP16" size={13} />
            <InkSwitch
              checked={supported && upscale.enabled}
              disabled={!supported}
              onChange={(checked) => updateUpscale({ enabled: checked })}
              label="超分辨率"
            />
          </Stack>

          {!supported && (
            <Alert severity="warning" variant="outlined" sx={{ py: 0.5 }}>
              未检测到 NVIDIA CUDA 驱动，无法启用硬件超分辨率。
              <br />
              NVIDIA CUDA driver is not available on this device.
            </Alert>
          )}

          {/* Status strip */}
          <Box
            sx={{
              display: 'flex',
              alignItems: 'center',
              gap: '8px',
              padding: '6px 8px',
              background: INK,
              border: LINE_SUBTLE,
              minHeight: 28,
            }}
          >
            {upscale.enabled && upscaleStatus === 'active' && (
              <>
                <InkBlinkDot color={GREEN} size={6} />
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 11,
                    fontWeight: 700,
                    color: GREEN,
                    textTransform: 'uppercase',
                    letterSpacing: '0.08em',
                  }}
                >
                  ACTIVE
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 10,
                    fontWeight: 700,
                    color: PAPER,
                    marginLeft: 'auto',
                  }}
                >
                  {playback.videoWidth}×{playback.videoHeight} →{' '}
                  {cudaTelemetry && cudaTelemetry.outputWidth > 0
                    ? `${cudaTelemetry.outputWidth}×${cudaTelemetry.outputHeight}`
                    : computeTargetDisplay(
                        upscale.targetResolution,
                        playback.videoWidth,
                        playback.videoHeight,
                        fi.enabled
                      )}
                </Typography>
              </>
            )}
            {upscale.enabled && upscaleStatus === 'initializing' && (
              <>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 11,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.6),
                  }}
                >
                  INIT…
                </Typography>
              </>
            )}
            {upscaleStatus === 'error' && (
              <>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 11,
                    fontWeight: 700,
                    color: VERMILION,
                  }}
                >
                  ERR
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 9,
                    color: VERMILION,
                    marginLeft: 'auto',
                  }}
                >
                  {upscaleError}
                </Typography>
              </>
            )}
            {(!upscale.enabled || upscaleStatus === 'idle') &&
              upscaleStatus !== 'error' && (
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 10,
                    color: alpha(PAPER, 0.35),
                    letterSpacing: '0.1em',
                  }}
                >
                  待机中 · STANDBY
                </Typography>
              )}
          </Box>

          {srFallbackCaption && (
            <Typography
              sx={{
                fontFamily: MONO,
                fontSize: 9,
                fontWeight: 700,
                color: alpha(PAPER, 0.65),
                textTransform: 'uppercase',
                letterSpacing: '0.06em',
              }}
            >
              {srFallbackCaption}
            </Typography>
          )}
        </Stack>
      </Box>

      {/* Mode */}
      <InkSection zh="模式" en="MODE">
        <Stack spacing={1}>
          <InkToggleGroup
            options={MODES}
            value={upscale.modeId}
            disabled={!supported}
            onChange={(v) => updateUpscale({ enabled: true, modeId: v })}
            columns={3}
          />
          <Typography
            sx={{
              fontFamily: MONO,
              fontSize: 9,
              color: alpha(PAPER, 0.5),
              letterSpacing: '0.04em',
            }}
          >
            {MODE_CAPTIONS[upscale.modeId]}
          </Typography>
        </Stack>
      </InkSection>

      {/* Performance */}
      <InkSection zh="性能" en="PERFORMANCE">
        <InkToggleGroup
          options={TIERS}
          value={upscale.performanceTier}
          disabled={!supported}
          onChange={(v) => updateUpscale({ enabled: true, performanceTier: v })}
          columns={4}
        />
      </InkSection>

      {/* Scale */}
      <InkSection zh="缩放" en="SCALE">
        <InkToggleGroup
          options={SCALES}
          value={upscale.targetResolution}
          disabled={!supported}
          onChange={(v) =>
            updateUpscale({ enabled: true, targetResolution: v })
          }
          columns={5}
        />
        {(upscale.targetResolution === 'x16' ||
          upscale.targetResolution === 'x32') && (
          <Typography sx={{ mt: 1, fontSize: 11, color: alpha(PAPER, 0.75) }}>
            {fi.enabled ||
            playback.videoWidth > 1920 ||
            playback.videoHeight > 1080
              ? '开启补帧或片源超过 1080p 时，最高输出 4K。'
              : '适合低分辨率片源，最高输出 8K。'}
            达到上限后，继续提高倍率不会增加输出像素。
          </Typography>
        )}
      </InkSection>

      {/* Divider */}
      <Box sx={{ borderTop: '2px dashed', borderColor: alpha(PAPER, 0.25) }} />

      {/* Frame interpolation */}
      <InkSection zh="补帧" en="FRAME INTERPOLATION · 过载自动跳过">
        <Stack spacing={1.5}>
          <Stack
            direction="row"
            alignItems="center"
            justifyContent="space-between"
          >
            <div />
            <InkSwitch
              checked={supported && fi.enabled}
              disabled={!supported}
              onChange={(checked) =>
                updateUpscale({ frameInterpolation: { enabled: checked } })
              }
              label="补帧"
            />
          </Stack>

          {fi.enabled && (
            <>
              <Box>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 9,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.6),
                    textTransform: 'uppercase',
                    letterSpacing: '0.08em',
                    marginBottom: '8px',
                  }}
                >
                  RESOLUTION
                </Typography>
                <InkToggleGroup
                  options={[
                    {
                      value: '480p' as InterpolationResolution,
                      label: '480p',
                      mono: true,
                    },
                    {
                      value: '720p' as InterpolationResolution,
                      label: '720p',
                      mono: true,
                    },
                    {
                      value: '1080p' as InterpolationResolution,
                      label: '1080p',
                      mono: true,
                    },
                    {
                      value: '2k' as InterpolationResolution,
                      label: '2K',
                      mono: true,
                    },
                    {
                      value: '4k' as InterpolationResolution,
                      label: '4K',
                      mono: true,
                    },
                  ]}
                  value={fi.resolution}
                  onChange={(v) =>
                    updateUpscale({ frameInterpolation: { resolution: v } })
                  }
                  columns={5}
                />
              </Box>

              <Box>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 9,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.6),
                    textTransform: 'uppercase',
                    letterSpacing: '0.08em',
                    marginBottom: '8px',
                  }}
                >
                  MODE
                </Typography>
                <InkToggleGroup
                  options={INTERP_MODES}
                  value={fi.mode}
                  onChange={(v) =>
                    updateUpscale({ frameInterpolation: { mode: v } })
                  }
                  columns={2}
                />
              </Box>

              {fi.mode === 'multiplier' ? (
                <InkToggleGroup
                  options={INTERP_MULTIPLIERS}
                  value={fi.multiplier}
                  onChange={(v) =>
                    updateUpscale({ frameInterpolation: { multiplier: v } })
                  }
                  columns={3}
                />
              ) : (
                <InkToggleGroup
                  options={INTERP_TARGET_FPS}
                  value={fi.targetFps}
                  onChange={(v) =>
                    updateUpscale({ frameInterpolation: { targetFps: v } })
                  }
                  columns={4}
                />
              )}

              <Typography
                sx={{
                  fontFamily: MONO,
                  fontSize: 9,
                  color: alpha(PAPER, 0.5),
                  letterSpacing: '0.04em',
                  lineHeight: 1.5,
                }}
              >
                {fi.mode === 'targetFps'
                  ? '按目标帧率安排补帧，片源已达目标时不补帧。实际帧率受模型、显卡性能、重复帧和转场影响。'
                  : '输出帧率 = 片源帧率 × 倍率，且不会超过显示器刷新率。'}
                {
                  ' 补帧仅做分辨率上限限制（不超过片源原生高度），1080p 视频选 1080p/2K/4K 均保持 1080p 原生精度；2K/4K 片源最高可开到原生 2K/4K。'
                }
                {fi.resolution === '1080p' &&
                  ' 1080p 补帧单次耗时约 7.7ms（RTX 4060），推荐 1080p 番剧使用。'}
                {fi.resolution === '2k' &&
                  ' 2K(1440p) 补帧单次耗时约 16ms（首次需约数十秒编译 TensorRT 引擎缓存），2K/4K 片源 2× 可流畅运行。'}
                {fi.resolution === '4k' &&
                  ' 4K(2160p) 补帧单次耗时约 38ms（仅 ~26fps 上限，首次需编译缓存），仅建议在原生 4K 片源 2× 测试，3×/4× 将触发实时保护。'}
              </Typography>
            </>
          )}

          {interpolationCaption && (
            <Typography
              sx={{
                fontFamily: MONO,
                fontSize: 9,
                fontWeight: 700,
                color:
                  interpolationStatus === 'active' ? GREEN : alpha(PAPER, 0.65),
                textTransform: 'uppercase',
                letterSpacing: '0.08em',
              }}
            >
              {interpolationCaption}
            </Typography>
          )}

          <Typography
            sx={{
              fontFamily: MONO,
              fontSize: 9,
              color: alpha(PAPER, 0.4),
            }}
          >
            RIFE 显存零拷贝补帧支持独立开启或与 TensorRT 超分串联
          </Typography>
        </Stack>
      </InkSection>

      {/* Live HUD */}
      {upscaleStatus === 'active' && upscaleStats !== null && (
        <Box sx={{ border: LINE_SUBTLE, padding: '12px' }}>
          <Stack spacing={1.5}>
            <Stack
              direction="row"
              alignItems="center"
              justifyContent="space-between"
            >
              <Typography
                sx={{
                  fontFamily: MONO,
                  fontSize: 9,
                  fontWeight: 700,
                  color: alpha(PAPER, 0.6),
                  textTransform: 'uppercase',
                  letterSpacing: '0.08em',
                }}
              >
                LIVE / 实时
              </Typography>
              {interpolationStatus === 'active' && (
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 10,
                    fontWeight: 700,
                    // Not a warning when 0: paused, a static passage, or the
                    // first second after enabling all legitimately produce no
                    // interpolated frames. A reading that stays 0 while the
                    // picture is moving is the real signal.
                    color: GREEN,
                    textTransform: 'uppercase',
                    letterSpacing: '0.06em',
                    fontVariantNumeric: 'tabular-nums',
                  }}
                >
                  {`GENERATING ${upscaleStats.generatedFps.toFixed(1)} F/S`}
                </Typography>
              )}
            </Stack>

            <Stack direction="row" spacing={2} alignItems="flex-end">
              <Box sx={{ flex: 1 }}>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 26,
                    fontWeight: 700,
                    color: PAPER,
                    fontVariantNumeric: 'tabular-nums',
                  }}
                >
                  {upscaleStats.fps.toFixed(1)}
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 10,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.5),
                    letterSpacing: '0.08em',
                    textTransform: 'uppercase',
                  }}
                >
                  OUT FPS
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 9,
                    color: alpha(PAPER, 0.4),
                    letterSpacing: '0.04em',
                  }}
                >
                  源 {upscaleStats.sourceFps} + 补帧 {upscaleStats.generatedFps}
                </Typography>
              </Box>

              <Box sx={{ flex: 1 }}>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 26,
                    fontWeight: 700,
                    color: VERMILION,
                    fontVariantNumeric: 'tabular-nums',
                  }}
                >
                  {upscaleStats.cpuFrameMs > 0
                    ? upscaleStats.cpuFrameMs.toFixed(1)
                    : '—'}
                </Typography>
                <Typography
                  sx={{
                    fontFamily: MONO,
                    fontSize: 10,
                    fontWeight: 700,
                    color: alpha(PAPER, 0.5),
                    letterSpacing: '0.08em',
                    textTransform: 'uppercase',
                  }}
                >
                  GPU ms/帧
                </Typography>
                {cudaTelemetry && cudaTelemetry.vramTotalMb > 0 && (
                  <Typography
                    sx={{
                      fontFamily: MONO,
                      fontSize: 9,
                      color: alpha(PAPER, 0.4),
                      letterSpacing: '0.04em',
                    }}
                  >
                    {cudaTelemetry.activeEp} · VRAM {cudaTelemetry.vramUsedMb}/
                    {cudaTelemetry.vramTotalMb}MB
                  </Typography>
                )}
              </Box>
            </Stack>
          </Stack>
        </Box>
      )}

      {/* A/B Compare */}
      <InkSection
        zh="A / B 对比"
        action={
          <Typography
            sx={{
              fontFamily: MONO,
              fontSize: 10,
              fontWeight: 700,
              color: VERMILION,
              textTransform: 'uppercase',
              letterSpacing: '0.08em',
            }}
          >
            拖动分割线 ↔
          </Typography>
        }
      >
        <Stack spacing={1}>
          <Stack direction="row" alignItems="center" spacing={1}>
            <InkSwitch
              checked={compareRatio !== null}
              onChange={(checked) => setCompareRatio(checked ? 0.5 : null)}
              disabled={
                !supported || !upscale.enabled || upscaleStatus !== 'active'
              }
              label="A/B compare"
            />
          </Stack>

          {compareRatio !== null && (
            <InkSlider
              value={compareRatio}
              min={0}
              max={1}
              step={0.01}
              onChange={setCompareRatio}
              aria-label="Compare split"
            />
          )}

          <Typography
            sx={{
              fontFamily: MONO,
              fontSize: 9,
              color: alpha(PAPER, 0.5),
              letterSpacing: '0.04em',
            }}
          >
            快捷键 C · 左增强 右原片
          </Typography>
        </Stack>
      </InkSection>

      {/* Performance HUD toggle */}
      <Box sx={{ border: LINE_SUBTLE, padding: '12px' }}>
        <Stack
          direction="row"
          alignItems="center"
          justifyContent="space-between"
          spacing={2}
        >
          <InkLabel
            zh="画面性能 HUD"
            en="CUDA / TENSORRT / VRAM · 右上角浮层"
            size={13}
          />
          <InkSwitch
            checked={showPerformanceHud}
            onChange={(checked) =>
              updatePlayback({ showPerformanceHud: checked })
            }
            label="画面性能 HUD"
          />
        </Stack>
      </Box>
    </Stack>
  )
}
