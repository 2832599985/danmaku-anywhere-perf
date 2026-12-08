import type { PointerEvent } from 'react'
import { useEffect, useRef, useState } from 'react'
import {
  CameraIcon,
  ChevronUpIcon,
  CompareIcon,
  ExitFullscreenIcon,
  FullscreenIcon,
  PauseIcon,
  PlayIcon,
  VolumeHighIcon,
  VolumeMuteIcon,
} from '@/components/Icons'
import type {
  EnhanceConfig,
  RuntimeCheckResult,
  SrQuality,
  TargetScale,
} from '@/types/ipc'
import {
  FI_MULTIPLIER_OPTIONS,
  FI_TARGET_FPS_OPTIONS,
  formatFiStatus,
  formatSrStatus,
  isRifeSupported,
  isSrQualitySupported,
  RATE_OPTIONS,
  SR_QUALITY_OPTIONS,
  TARGET_SCALE_OPTIONS,
} from '@/types/ipc'
import { formatDuration } from '@/utils/danmaku'

export interface ControlBarProps {
  visible: boolean
  hasVideo: boolean
  playing: boolean
  currentTime: number
  duration: number
  volume: number
  muted: boolean
  rate: number
  sourceFps: number
  enhance: EnhanceConfig
  compareEnabled: boolean
  fullscreen: boolean
  danmakuVisible: boolean
  danmakuCount: number
  telemetryVisible: boolean
  screenshotPending: boolean
  runtime: RuntimeCheckResult
  runtimeChecked: boolean
  isTauri: boolean
  onTogglePlay: () => void
  onSeek: (seconds: number) => void
  onVolumeChange: (volume: number) => void
  onToggleMute: () => void
  onRateChange: (rate: number) => void
  onUpdateEnhance: (patch: Partial<EnhanceConfig>) => void
  onToggleCompare: () => void
  onToggleDanmaku: () => void
  onLoadDanmaku: () => void
  onClearDanmaku: () => void
  onToggleTelemetry: () => void
  onScreenshot: () => void
  onSaveScreenshotAs: () => void
  onToggleFullscreen: () => void
  onDragStateChange?: (dragging: boolean) => void
  onPopoverOpenChange?: (open: boolean) => void
  onPointerHoverChange?: (hovering: boolean) => void
}

type PopoverKind = 'speed' | 'sr' | 'fi' | 'danmaku' | 'screenshot' | null

const clamp01 = (v: number): number => Math.min(1, Math.max(0, v))

export const ControlBar = ({
  visible,
  hasVideo,
  playing,
  currentTime,
  duration,
  volume,
  muted,
  rate,
  sourceFps,
  enhance,
  compareEnabled,
  fullscreen,
  danmakuVisible,
  danmakuCount,
  telemetryVisible,
  screenshotPending,
  runtime,
  runtimeChecked,
  isTauri,
  onTogglePlay,
  onSeek,
  onVolumeChange,
  onToggleMute,
  onRateChange,
  onUpdateEnhance,
  onToggleCompare,
  onToggleDanmaku,
  onLoadDanmaku,
  onClearDanmaku,
  onToggleTelemetry,
  onScreenshot,
  onSaveScreenshotAs,
  onToggleFullscreen,
  onDragStateChange,
  onPopoverOpenChange,
  onPointerHoverChange,
}: ControlBarProps) => {
  const barRef = useRef<HTMLDivElement | null>(null)
  const seekRef = useRef<HTMLDivElement | null>(null)
  const volRef = useRef<HTMLDivElement | null>(null)
  const seekDraggingRef = useRef(false)
  const volDraggingRef = useRef(false)

  const [seekDragging, setSeekDragging] = useState(false)
  const [seekPreviewTime, setSeekPreviewTime] = useState<number | null>(null)
  const [hoverRatio, setHoverRatio] = useState<number | null>(null)
  const [openPopover, setOpenPopover] = useState<PopoverKind>(null)

  useEffect(() => {
    onPopoverOpenChange?.(openPopover !== null)
  }, [openPopover, onPopoverOpenChange])

  useEffect(() => {
    if (!openPopover) return
    const handleOutside = (e: MouseEvent) => {
      if (barRef.current && !barRef.current.contains(e.target as Node)) {
        setOpenPopover(null)
      }
    }
    const handleEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpenPopover(null)
    }
    window.addEventListener('mousedown', handleOutside)
    window.addEventListener('keydown', handleEsc)
    return () => {
      window.removeEventListener('mousedown', handleOutside)
      window.removeEventListener('keydown', handleEsc)
    }
  }, [openPopover])

  const effectiveTime = seekPreviewTime ?? currentTime
  const progressPct = duration > 0 ? clamp01(effectiveTime / duration) * 100 : 0

  const timeAtPointer = (clientX: number): { ratio: number; time: number } => {
    const el = seekRef.current
    if (!el || duration <= 0) return { ratio: 0, time: 0 }
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return { ratio: 0, time: 0 }
    const ratio = clamp01((clientX - rect.left) / rect.width)
    return { ratio, time: ratio * duration }
  }

  const handleSeekPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (!hasVideo || duration <= 0) return
    event.stopPropagation()
    event.preventDefault()
    seekDraggingRef.current = true
    setSeekDragging(true)
    onDragStateChange?.(true)
    event.currentTarget.setPointerCapture(event.pointerId)
    const { ratio, time } = timeAtPointer(event.clientX)
    setHoverRatio(ratio)
    setSeekPreviewTime(time)
  }

  const handleSeekPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!hasVideo || duration <= 0) return
    const { ratio, time } = timeAtPointer(event.clientX)
    setHoverRatio(ratio)
    if (seekDraggingRef.current) {
      event.stopPropagation()
      setSeekPreviewTime(time)
    }
  }

  const finishSeekDrag = (
    event: PointerEvent<HTMLDivElement>,
    commitSeek: boolean
  ) => {
    if (!seekDraggingRef.current) return
    seekDraggingRef.current = false
    setSeekDragging(false)
    onDragStateChange?.(false)
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId)
    }
    const finalTime = timeAtPointer(event.clientX).time
    setSeekPreviewTime(null)
    if (commitSeek && hasVideo && duration > 0) {
      onSeek(finalTime)
    }
  }

  const volAtPointer = (clientX: number): number => {
    const el = volRef.current
    if (!el) return volume
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return volume
    return clamp01((clientX - rect.left) / rect.width)
  }

  const handleVolPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.stopPropagation()
    event.preventDefault()
    volDraggingRef.current = true
    onDragStateChange?.(true)
    event.currentTarget.setPointerCapture(event.pointerId)
    onVolumeChange(volAtPointer(event.clientX))
  }

  const handleVolPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!volDraggingRef.current) return
    event.stopPropagation()
    onVolumeChange(volAtPointer(event.clientX))
  }

  const finishVolDrag = (event: PointerEvent<HTMLDivElement>) => {
    if (!volDraggingRef.current) return
    volDraggingRef.current = false
    onDragStateChange?.(false)
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId)
    }
  }

  const hoverTime =
    hoverRatio !== null && duration > 0 ? hoverRatio * duration : null

  const effectiveVolume = muted ? 0 : clamp01(volume)
  const volumePercent = Math.round(effectiveVolume * 100)
  const activeQualityMeta =
    SR_QUALITY_OPTIONS.find((q) => q.id === enhance.srQuality) ??
    SR_QUALITY_OPTIONS[2]
  const rifeReady = isRifeSupported(runtime, runtimeChecked)
  const baseFps = sourceFps > 5 ? Math.round(sourceFps) : 24

  const togglePopover = (kind: PopoverKind) => {
    setOpenPopover((prev) => (prev === kind ? null : kind))
  }

  const selectQuality = (srQuality: SrQuality) => {
    onUpdateEnhance({ srEnabled: true, srQuality })
  }

  const selectScale = (targetScale: TargetScale) => {
    onUpdateEnhance({ srEnabled: true, targetScale })
  }

  return (
    <footer
      ref={barRef}
      className={`ink-controls-wrap ${visible ? 'is-visible' : 'is-hidden'}`}
      data-testid="controlbar"
      onClick={(e) => e.stopPropagation()}
      onMouseEnter={() => onPointerHoverChange?.(true)}
      onMouseLeave={() => onPointerHoverChange?.(false)}
    >
      {/* Sharp 14px Seek Bar */}
      <div className="ink-seek-hitarea">
        <div
          ref={seekRef}
          role="slider"
          tabIndex={hasVideo ? 0 : -1}
          aria-label="播放进度 / Seek"
          aria-valuemin={0}
          aria-valuemax={Math.round(duration)}
          aria-valuenow={Math.round(effectiveTime)}
          data-testid="seek-bar"
          className={`ink-seek-bar ${!hasVideo || duration <= 0 ? 'is-disabled' : ''} ${seekDragging ? 'is-dragging' : ''}`}
          onPointerDown={handleSeekPointerDown}
          onPointerMove={handleSeekPointerMove}
          onPointerUp={(e) => finishSeekDrag(e, true)}
          onPointerCancel={(e) => finishSeekDrag(e, false)}
          onPointerLeave={() => {
            if (!seekDraggingRef.current) setHoverRatio(null)
          }}
          onKeyDown={(e) => {
            if (!hasVideo || duration <= 0) return
            if (e.key === 'ArrowLeft') {
              e.preventDefault()
              onSeek(Math.max(0, currentTime - 5))
            } else if (e.key === 'ArrowRight') {
              e.preventDefault()
              onSeek(Math.min(duration, currentTime + 5))
            }
          }}
        >
          <div
            className="ink-seek-fill"
            style={{ transform: `scaleX(${progressPct / 100})` }}
          />
          <div className="ink-seek-thumb" style={{ left: `${progressPct}%` }} />
          {hoverRatio !== null && hoverTime !== null && (
            <>
              <div
                className="ink-seek-crosshair"
                style={{
                  left: `clamp(1px, ${hoverRatio * 100}%, calc(100% - 1px))`,
                }}
              />
              <div
                className="ink-seek-tip"
                style={{ left: `${hoverRatio * 100}%` }}
              >
                {formatDuration(hoverTime)}
              </div>
            </>
          )}
        </div>
      </div>

      {/* Main Controls Row */}
      <div className="ink-controls-row">
        <button
          type="button"
          className="ink-play-btn"
          data-testid="btn-play-pause"
          onClick={onTogglePlay}
          disabled={!hasVideo}
          title={playing ? '暂停 (Space)' : '播放 (Space)'}
          aria-label={playing ? '暂停 / Pause' : '播放 / Play'}
        >
          {playing ? <PauseIcon size={17} /> : <PlayIcon size={17} />}
        </button>

        <div className="ink-time-display" data-testid="time-display">
          <span className="ink-time-cur">{formatDuration(effectiveTime)}</span>
          <span className="ink-time-sep">/</span>
          <span className="ink-time-dur">{formatDuration(duration)}</span>
        </div>

        {/* Volume Square + Sharp 96x8 Ink Level Bar */}
        <div className="ink-volume-group">
          <button
            type="button"
            className={`ink-square-btn ${muted || effectiveVolume === 0 ? 'is-dimmed' : ''}`}
            data-testid="btn-mute"
            onClick={onToggleMute}
            title={muted ? '取消静音 (M)' : '静音 (M)'}
            aria-label={muted ? '取消静音 / Unmute' : '静音 / Mute'}
          >
            {muted || effectiveVolume === 0 ? (
              <VolumeMuteIcon size={17} />
            ) : (
              <VolumeHighIcon size={17} />
            )}
          </button>

          <div
            ref={volRef}
            role="slider"
            tabIndex={0}
            className="ink-volume-bar"
            data-testid="volume-slider"
            aria-label="音量 / Volume"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={volumePercent}
            onPointerDown={handleVolPointerDown}
            onPointerMove={handleVolPointerMove}
            onPointerUp={finishVolDrag}
            onPointerCancel={finishVolDrag}
            onKeyDown={(e) => {
              if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
                e.preventDefault()
                onVolumeChange(clamp01(effectiveVolume - 0.05))
              } else if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
                e.preventDefault()
                onVolumeChange(clamp01(effectiveVolume + 0.05))
              }
            }}
          >
            <div
              className="ink-volume-fill"
              style={{ width: `${volumePercent}%` }}
            />
            <div
              className="ink-volume-thumb"
              style={{ left: `${volumePercent}%` }}
            />
          </div>

          <span className="ink-volume-readout" data-testid="volume-readout">
            {volumePercent}%
          </span>
        </div>

        <div className="ink-controls-spacer" />

        {/* Playback Rate Button + Ink Popover */}
        <div className="ink-popover-anchor">
          <button
            type="button"
            className={`ink-rate-btn ${rate !== 1 ? 'is-accent' : ''}`}
            data-testid="btn-rate"
            aria-haspopup="menu"
            aria-expanded={openPopover === 'speed'}
            onClick={() => togglePopover('speed')}
            title="播放倍速"
          >
            {rate}×
          </button>

          {openPopover === 'speed' && (
            <div
              className="ink-popover ink-popover-narrow"
              role="menu"
              data-testid="popover-speed"
            >
              <div className="ink-popover-head">
                <span className="ink-popover-kicker">PLAYBACK RATE</span>
                <span className="ink-popover-title">倍速</span>
              </div>
              <div className="ink-rate-list">
                {RATE_OPTIONS.map((opt) => (
                  <button
                    key={opt}
                    type="button"
                    role="menuitemradio"
                    aria-checked={Math.abs(rate - opt) < 0.01}
                    data-testid={`rate-option-${opt}`}
                    className={`ink-menu-row ${Math.abs(rate - opt) < 0.01 ? 'is-selected' : ''}`}
                    onClick={() => {
                      onRateChange(opt)
                      setOpenPopover(null)
                    }}
                  >
                    <span>{opt}×</span>
                    <span className="ink-menu-tag">
                      {opt === 1 ? 'NORMAL' : ''}
                    </span>
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>

        {/* Super-Resolution FeatureSplitButton: 画质档位 + 目标分辨率 */}
        <div className="ink-popover-anchor">
          <div className={`ink-split-btn ${enhance.srEnabled ? 'is-lit' : ''}`}>
            <button
              type="button"
              className="ink-split-main"
              data-testid="btn-sr-toggle"
              aria-pressed={enhance.srEnabled}
              aria-label={enhance.srEnabled ? '关闭超分 (U)' : '开启超分 (U)'}
              title={`画质增强 (${formatSrStatus(enhance)}) · 快捷键 U`}
              onClick={() => onUpdateEnhance({ srEnabled: !enhance.srEnabled })}
            >
              <span className="ink-split-glyph">超</span>
              <span className="ink-split-text">
                <span className="ink-split-label">画质</span>
                <span className="ink-split-status" data-testid="sr-status-text">
                  {formatSrStatus(enhance)}
                </span>
              </span>
            </button>
            <button
              type="button"
              className={`ink-split-caret ${openPopover === 'sr' ? 'is-open' : ''}`}
              data-testid="btn-sr-menu"
              aria-label="画质档位与分辨率设置"
              aria-haspopup="dialog"
              aria-expanded={openPopover === 'sr'}
              onClick={() => togglePopover('sr')}
            >
              <ChevronUpIcon size={10} />
            </button>
          </div>

          {openPopover === 'sr' && (
            <div
              className="ink-popover ink-popover-wide"
              role="dialog"
              aria-label="画质增强"
              data-testid="popover-sr"
            >
              <div className="ink-popover-head">
                <span className="ink-popover-kicker">
                  ENHANCE · CUDA / TENSORRT
                </span>
                <span className="ink-popover-title">画质增强</span>
              </div>

              <div className="ink-popover-body">
                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">超分辨率</span>
                    <span className="ink-quick-hint">
                      {enhance.srEnabled
                        ? activeQualityMeta.hint
                        : '快捷键 U 快速开启'}
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enhance.srEnabled}
                    data-testid="switch-sr"
                    className="ink-switch"
                    onClick={() =>
                      onUpdateEnhance({ srEnabled: !enhance.srEnabled })
                    }
                  >
                    <span className={enhance.srEnabled ? 'is-on' : ''}>ON</span>
                    <span className={!enhance.srEnabled ? 'is-on' : ''}>
                      OFF
                    </span>
                  </button>
                </div>

                <div className="ink-popover-section">
                  <div className="ink-popover-subhead">
                    <span>画质档位</span>
                    <span className="ink-popover-en">PERFORMANCE TIER</span>
                  </div>
                  <div
                    className="ink-toggle-grid ink-toggle-grid-4"
                    role="radiogroup"
                    aria-label="画质档位"
                  >
                    {SR_QUALITY_OPTIONS.map((tier) => {
                      const selected =
                        enhance.srEnabled && enhance.srQuality === tier.id
                      const supported = isSrQualitySupported(
                        tier.id,
                        runtime,
                        runtimeChecked
                      )
                      return (
                        <button
                          key={tier.id}
                          type="button"
                          role="radio"
                          aria-checked={selected}
                          data-testid={`sr-quality-${tier.id}`}
                          title={tier.hint}
                          className={`ink-grid-cell ${selected ? 'is-selected' : ''} ${!supported ? 'is-degraded' : ''}`}
                          onClick={() => selectQuality(tier.id)}
                        >
                          <i className="ink-cell-dot" />
                          <span>{tier.label}</span>
                        </button>
                      )
                    })}
                  </div>
                </div>

                <div className="ink-popover-section">
                  <div className="ink-popover-subhead">
                    <span>目标分辨率 / 倍率</span>
                    <span className="ink-popover-en">TARGET SCALE</span>
                  </div>
                  <div
                    className="ink-toggle-grid"
                    role="radiogroup"
                    aria-label="目标分辨率"
                  >
                    {TARGET_SCALE_OPTIONS.map((scale) => {
                      const selected =
                        enhance.srEnabled && enhance.targetScale === scale.id
                      return (
                        <button
                          key={scale.id}
                          type="button"
                          role="radio"
                          aria-checked={selected}
                          data-testid={`sr-scale-${scale.id}`}
                          className={`ink-grid-cell ${selected ? 'is-selected' : ''}`}
                          onClick={() => selectScale(scale.id)}
                        >
                          <span>{scale.label}</span>
                        </button>
                      )
                    })}
                  </div>
                </div>

                <div className="ink-popover-divider" />

                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">AI 运动补帧 (RIFE)</span>
                    <span className="ink-quick-hint">
                      {enhance.fiEnabled
                        ? `运行中 (${formatFiStatus(enhance)}) · 可在「补帧」调档`
                        : '支持 2× / 3× / 4× 或 60~144 fps · 快捷键 I'}
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enhance.fiEnabled}
                    data-testid="switch-fi-in-sr"
                    className="ink-switch"
                    onClick={() =>
                      onUpdateEnhance({ fiEnabled: !enhance.fiEnabled })
                    }
                  >
                    <span className={enhance.fiEnabled ? 'is-on' : ''}>ON</span>
                    <span className={!enhance.fiEnabled ? 'is-on' : ''}>
                      OFF
                    </span>
                  </button>
                </div>

                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">A / B 分屏对比</span>
                    <span className="ink-quick-hint">
                      左原画 右增强 · 快捷键 C
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={compareEnabled}
                    data-testid="switch-compare"
                    disabled={!hasVideo}
                    className="ink-switch"
                    onClick={onToggleCompare}
                  >
                    <span className={compareEnabled ? 'is-on' : ''}>ON</span>
                    <span className={!compareEnabled ? 'is-on' : ''}>OFF</span>
                  </button>
                </div>

                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">GPU 性能监视器</span>
                    <span className="ink-quick-hint">
                      右上角显示帧率与显存 · T
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={telemetryVisible}
                    data-testid="switch-telemetry"
                    className="ink-switch"
                    onClick={onToggleTelemetry}
                  >
                    <span className={telemetryVisible ? 'is-on' : ''}>ON</span>
                    <span className={!telemetryVisible ? 'is-on' : ''}>
                      OFF
                    </span>
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>

        {/* Dedicated Frame Interpolation FeatureSplitButton: 补帧 2× / 3× / 4× & 目标帧率 */}
        <div className="ink-popover-anchor">
          <div
            className={`ink-split-btn ${enhance.fiEnabled ? 'is-lit is-fi-accent' : ''}`}
          >
            <button
              type="button"
              className="ink-split-main"
              data-testid="btn-fi-toggle"
              aria-pressed={enhance.fiEnabled}
              aria-label={enhance.fiEnabled ? '关闭补帧 (I)' : '开启补帧 (I)'}
              title={`AI 运动补帧 (${formatFiStatus(enhance)}) · 快捷键 I`}
              onClick={() => onUpdateEnhance({ fiEnabled: !enhance.fiEnabled })}
            >
              <span className="ink-split-glyph">帧</span>
              <span className="ink-split-text">
                <span className="ink-split-label">补帧</span>
                <span className="ink-split-status" data-testid="fi-status-text">
                  {formatFiStatus(enhance)}
                </span>
              </span>
            </button>
            <button
              type="button"
              className={`ink-split-caret ${openPopover === 'fi' ? 'is-open' : ''}`}
              data-testid="btn-fi-menu"
              aria-label="补帧倍率与目标帧率设置"
              aria-haspopup="dialog"
              aria-expanded={openPopover === 'fi'}
              onClick={() => togglePopover('fi')}
            >
              <ChevronUpIcon size={10} />
            </button>
          </div>

          {openPopover === 'fi' && (
            <div
              className="ink-popover"
              role="dialog"
              aria-label="AI 运动补帧"
              data-testid="popover-fi"
            >
              <div className="ink-popover-head">
                <span className="ink-popover-kicker">
                  FRAMEGEN · ZERO-COPY RIFE
                </span>
                <span className="ink-popover-title">AI 运动补帧</span>
              </div>

              <div className="ink-popover-body">
                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">启用补帧</span>
                    <span className="ink-quick-hint">
                      {rifeReady
                        ? '独立开启或与超分串联 · 自动跳重复帧与转场'
                        : '缺少 rife_2x.onnx，开启时将回退原生帧率'}
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enhance.fiEnabled}
                    data-testid="switch-fi"
                    className="ink-switch"
                    onClick={() =>
                      onUpdateEnhance({ fiEnabled: !enhance.fiEnabled })
                    }
                  >
                    <span className={enhance.fiEnabled ? 'is-on' : ''}>ON</span>
                    <span className={!enhance.fiEnabled ? 'is-on' : ''}>
                      OFF
                    </span>
                  </button>
                </div>

                <div className="ink-popover-section">
                  <div className="ink-popover-subhead">
                    <span>补帧方式</span>
                    <span className="ink-popover-en">MODE</span>
                  </div>
                  <div
                    className="ink-toggle-grid ink-toggle-grid-2"
                    role="radiogroup"
                    aria-label="补帧方式"
                  >
                    <button
                      type="button"
                      role="radio"
                      aria-checked={enhance.fiMode === 'multiplier'}
                      data-testid="fi-mode-multiplier"
                      className={`ink-grid-cell ${enhance.fiMode === 'multiplier' ? 'is-selected' : ''}`}
                      onClick={() =>
                        onUpdateEnhance({
                          fiEnabled: true,
                          fiMode: 'multiplier',
                        })
                      }
                    >
                      固定倍率 (2×/3×/4×)
                    </button>
                    <button
                      type="button"
                      role="radio"
                      aria-checked={enhance.fiMode === 'targetFps'}
                      data-testid="fi-mode-targetFps"
                      className={`ink-grid-cell ${enhance.fiMode === 'targetFps' ? 'is-selected' : ''}`}
                      onClick={() =>
                        onUpdateEnhance({
                          fiEnabled: true,
                          fiMode: 'targetFps',
                        })
                      }
                    >
                      目标帧率 (FPS)
                    </button>
                  </div>
                </div>

                {enhance.fiMode === 'multiplier' ? (
                  <div className="ink-popover-section">
                    <div className="ink-popover-subhead">
                      <span>补帧倍率</span>
                      <span className="ink-popover-en">
                        源 {baseFps}fps → {baseFps * enhance.fiMultiplier}fps
                      </span>
                    </div>
                    <div
                      className="ink-toggle-grid"
                      role="radiogroup"
                      aria-label="补帧倍率"
                    >
                      {FI_MULTIPLIER_OPTIONS.map((mult) => {
                        const selected =
                          enhance.fiEnabled && enhance.fiMultiplier === mult
                        return (
                          <button
                            key={mult}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            data-testid={`fi-mult-${mult}`}
                            className={`ink-grid-cell ${selected ? 'is-selected' : ''}`}
                            onClick={() =>
                              onUpdateEnhance({
                                fiEnabled: true,
                                fiMode: 'multiplier',
                                fiMultiplier: mult,
                              })
                            }
                          >
                            {mult}× ({baseFps * mult}fps)
                          </button>
                        )
                      })}
                    </div>
                  </div>
                ) : (
                  <div className="ink-popover-section">
                    <div className="ink-popover-subhead">
                      <span>目标输出帧率</span>
                      <span className="ink-popover-en">AUTO MULTIPLIER</span>
                    </div>
                    <div
                      className="ink-toggle-grid ink-toggle-grid-4"
                      role="radiogroup"
                      aria-label="目标帧率"
                    >
                      {FI_TARGET_FPS_OPTIONS.map((fps) => {
                        const selected =
                          enhance.fiEnabled && enhance.fiTargetFps === fps
                        return (
                          <button
                            key={fps}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            data-testid={`fi-fps-${fps}`}
                            className={`ink-grid-cell ${selected ? 'is-selected' : ''}`}
                            onClick={() =>
                              onUpdateEnhance({
                                fiEnabled: true,
                                fiMode: 'targetFps',
                                fiTargetFps: fps,
                              })
                            }
                          >
                            {fps}
                          </button>
                        )
                      })}
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* Direct 1-click A/B Compare button */}
        <button
          type="button"
          className={`ink-text-square-btn ${compareEnabled ? 'is-lit' : ''}`}
          data-testid="btn-compare"
          onClick={onToggleCompare}
          disabled={!hasVideo}
          aria-pressed={compareEnabled}
          aria-label="A/B 对比 (C)"
          title="开启 / 关闭 A/B 分屏对比 (C)"
        >
          <CompareIcon size={15} />
          <span>对比</span>
        </button>

        {/* Danmaku FeatureSplitButton + Ink QuickPanel */}
        <div className="ink-popover-anchor">
          <div
            className={`ink-split-btn ${danmakuVisible && danmakuCount > 0 ? 'is-lit' : ''}`}
          >
            <button
              type="button"
              className="ink-split-main"
              data-testid="btn-danmaku-toggle"
              aria-pressed={danmakuVisible}
              aria-label={danmakuVisible ? '隐藏弹幕 (D)' : '显示弹幕 (D)'}
              title="显示 / 隐藏弹幕 (D)"
              onClick={onToggleDanmaku}
            >
              <span className="ink-split-glyph">弾</span>
              <span className="ink-split-text">
                <span className="ink-split-label">弹幕</span>
                <span className="ink-split-status">
                  {danmakuCount > 0
                    ? `${danmakuCount.toLocaleString()} 条`
                    : '未挂载'}
                </span>
              </span>
            </button>
            <button
              type="button"
              className={`ink-split-caret ${openPopover === 'danmaku' ? 'is-open' : ''}`}
              data-testid="btn-danmaku-menu"
              aria-label="弹幕设置"
              aria-haspopup="dialog"
              aria-expanded={openPopover === 'danmaku'}
              onClick={() => togglePopover('danmaku')}
            >
              <ChevronUpIcon size={10} />
            </button>
          </div>

          {openPopover === 'danmaku' && (
            <div
              className="ink-popover"
              role="dialog"
              aria-label="弹幕设置"
              data-testid="popover-danmaku"
            >
              <div className="ink-popover-head">
                <span className="ink-popover-kicker">DANMAKU</span>
                <span className="ink-popover-title">弹幕控制</span>
              </div>

              <div className="ink-popover-body">
                <div className="ink-quick-row">
                  <div className="ink-quick-info">
                    <span className="ink-quick-name">显示弹幕</span>
                    <span className="ink-quick-hint">
                      {danmakuCount > 0
                        ? `当前已加载 ${danmakuCount.toLocaleString()} 条`
                        : '尚未加载 XML / JSON 弹幕'}
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={danmakuVisible}
                    data-testid="switch-danmaku"
                    className="ink-switch"
                    onClick={onToggleDanmaku}
                  >
                    <span className={danmakuVisible ? 'is-on' : ''}>ON</span>
                    <span className={!danmakuVisible ? 'is-on' : ''}>OFF</span>
                  </button>
                </div>

                <div className="ink-quick-actions">
                  <button
                    type="button"
                    className="ink-quick-btn"
                    data-testid="popover-load-danmaku"
                    onClick={() => {
                      setOpenPopover(null)
                      onLoadDanmaku()
                    }}
                  >
                    {danmakuCount > 0
                      ? '换弹幕源…'
                      : '挂载弹幕 (.xml / .json)…'}
                  </button>
                  {danmakuCount > 0 && (
                    <button
                      type="button"
                      className="ink-quick-btn is-danger"
                      data-testid="popover-clear-danmaku"
                      onClick={() => {
                        onClearDanmaku()
                        setOpenPopover(null)
                      }}
                    >
                      清空弹幕
                    </button>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>

        {/* GPU Screenshot Square */}
        <div className="ink-popover-anchor">
          <button
            type="button"
            className="ink-square-btn"
            data-testid="btn-screenshot"
            onClick={onScreenshot}
            onContextMenu={(e) => {
              if (!hasVideo || !isTauri) return
              e.preventDefault()
              togglePopover('screenshot')
            }}
            disabled={!hasVideo || screenshotPending}
            title="GPU 零拷贝截图到剪贴板 (Shift+S) · 右键另存为 PNG"
            aria-label="GPU Screenshot"
          >
            <CameraIcon size={17} />
          </button>

          {openPopover === 'screenshot' && (
            <div
              className="ink-popover ink-popover-narrow"
              role="dialog"
              data-testid="popover-screenshot"
            >
              <div className="ink-popover-head">
                <span className="ink-popover-kicker">VRAM CAPTURE</span>
                <span className="ink-popover-title">截图输出</span>
              </div>
              <div className="ink-popover-body">
                <button
                  type="button"
                  className="ink-quick-btn"
                  data-testid="popover-shot-clip"
                  onClick={() => {
                    setOpenPopover(null)
                    onScreenshot()
                  }}
                >
                  复制到剪贴板 (Shift+S)
                </button>
                <button
                  type="button"
                  className="ink-quick-btn"
                  data-testid="popover-shot-save"
                  onClick={() => {
                    setOpenPopover(null)
                    onSaveScreenshotAs()
                  }}
                >
                  另存为 PNG 文件…
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Fullscreen Square */}
        <button
          type="button"
          className={`ink-square-btn ${fullscreen ? 'is-lit' : ''}`}
          data-testid="btn-fullscreen"
          onClick={onToggleFullscreen}
          title={fullscreen ? '退出全屏 (Esc / F)' : '全屏 (F)'}
          aria-label={
            fullscreen ? '退出全屏 / Exit fullscreen' : '全屏 / Fullscreen'
          }
        >
          {fullscreen ? (
            <ExitFullscreenIcon size={17} />
          ) : (
            <FullscreenIcon size={17} />
          )}
        </button>
      </div>
    </footer>
  )
}
