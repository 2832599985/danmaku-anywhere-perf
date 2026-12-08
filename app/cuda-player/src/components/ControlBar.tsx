import type { PointerEvent } from 'react'
import { useEffect, useRef, useState } from 'react'
import {
  CameraIcon,
  CompareIcon,
  ExitFullscreenIcon,
  FullscreenIcon,
  PauseIcon,
  PlayIcon,
  VolumeHighIcon,
  VolumeMuteIcon,
} from '@/components/Icons'
import type { AiMode, RuntimeCheckResult } from '@/types/ipc'
import { AI_MODE_OPTIONS, isAiModeSupported, RATE_OPTIONS } from '@/types/ipc'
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
  aiMode: AiMode
  compareEnabled: boolean
  fullscreen: boolean
  runtimeStatus: RuntimeCheckResult
  runtimeChecked: boolean
  screenshotPending: boolean
  onTogglePlay: () => void
  onSeek: (seconds: number) => void
  onVolumeChange: (volume: number) => void
  onToggleMute: () => void
  onRateChange: (rate: number) => void
  onAiModeChange: (mode: AiMode) => void
  onToggleCompare: () => void
  onScreenshot: () => void
  onToggleFullscreen: () => void
  onChromeHoverChange: (hovered: boolean) => void
  onScrubbingChange: (scrubbing: boolean) => void
}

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
  aiMode,
  compareEnabled,
  fullscreen,
  runtimeStatus,
  runtimeChecked,
  screenshotPending,
  onTogglePlay,
  onSeek,
  onVolumeChange,
  onToggleMute,
  onRateChange,
  onAiModeChange,
  onToggleCompare,
  onScreenshot,
  onToggleFullscreen,
  onChromeHoverChange,
  onScrubbingChange,
}: ControlBarProps) => {
  const trackRef = useRef<HTMLDivElement | null>(null)
  const [scrubRatio, setScrubRatio] = useState<number | null>(null)
  const [hoverRatio, setHoverRatio] = useState<number | null>(null)
  const draggingRef = useRef(false)
  const lastSeekCallRef = useRef(0)

  useEffect(() => {
    if (!hasVideo) {
      setScrubRatio(null)
      draggingRef.current = false
      onScrubbingChange(false)
    }
  }, [hasVideo, onScrubbingChange])

  const ratioFromClientX = (clientX: number): number => {
    const el = trackRef.current
    if (!el) return 0
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return 0
    return clamp01((clientX - rect.left) / rect.width)
  }

  const commitSeek = (ratio: number, force = false) => {
    if (duration <= 0) return
    const now = performance.now()
    if (!force && now - lastSeekCallRef.current < 48) return
    lastSeekCallRef.current = now
    onSeek(ratio * duration)
  }

  const handleTrackPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (!hasVideo || duration <= 0 || event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    draggingRef.current = true
    onScrubbingChange(true)
    event.currentTarget.setPointerCapture(event.pointerId)
    const r = ratioFromClientX(event.clientX)
    setScrubRatio(r)
    commitSeek(r, true)
  }

  const handleTrackPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const r = ratioFromClientX(event.clientX)
    setHoverRatio(r)
    if (!draggingRef.current) return
    setScrubRatio(r)
    commitSeek(r)
  }

  const endTrackDrag = (event: PointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current) return
    const r = ratioFromClientX(event.clientX)
    draggingRef.current = false
    onScrubbingChange(false)
    setScrubRatio(null)
    commitSeek(r, true)
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId)
    }
  }

  const liveRatio = duration > 0 ? clamp01(currentTime / duration) : 0
  const displayRatio = scrubRatio !== null ? scrubRatio : liveRatio
  const displaySeconds =
    scrubRatio !== null && duration > 0 ? scrubRatio * duration : currentTime
  const effectiveVol = muted ? 0 : clamp01(volume)

  return (
    <footer
      className={`hud-controlbar ${visible ? 'is-visible' : 'is-hidden'}`}
      onMouseEnter={() => onChromeHoverChange(true)}
      onMouseLeave={() => {
        onChromeHoverChange(false)
        setHoverRatio(null)
      }}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      {/* Seek progress bar */}
      <div
        ref={trackRef}
        className={`seek-track-wrap ${!hasVideo || duration <= 0 ? 'is-disabled' : ''}`}
        role="slider"
        tabIndex={hasVideo ? 0 : -1}
        aria-label="播放进度 / Seek"
        aria-valuemin={0}
        aria-valuemax={Math.round(duration)}
        aria-valuenow={Math.round(displaySeconds)}
        onPointerDown={handleTrackPointerDown}
        onPointerMove={handleTrackPointerMove}
        onPointerUp={endTrackDrag}
        onPointerCancel={endTrackDrag}
        onPointerLeave={() => setHoverRatio(null)}
        onKeyDown={(event) => {
          if (!hasVideo || duration <= 0) return
          if (event.key === 'ArrowLeft') {
            event.preventDefault()
            onSeek(Math.max(0, currentTime - 5))
          } else if (event.key === 'ArrowRight') {
            event.preventDefault()
            onSeek(Math.min(duration, currentTime + 5))
          }
        }}
      >
        {hoverRatio !== null && duration > 0 && (
          <div
            className="seek-tooltip"
            style={{ left: `${hoverRatio * 100}%` }}
          >
            {formatDuration(hoverRatio * duration)}
          </div>
        )}
        <div className="seek-track-rail">
          {hoverRatio !== null && hasVideo && (
            <div
              className="seek-track-hover"
              style={{ width: `${hoverRatio * 100}%` }}
            />
          )}
          <div
            className="seek-track-fill"
            style={{ width: `${displayRatio * 100}%` }}
          />
          {hasVideo && (
            <div
              className="seek-thumb"
              style={{ left: `${displayRatio * 100}%` }}
            />
          )}
        </div>
      </div>

      {/* Main controls row */}
      <div className="controls-row">
        {/* Left group: Play/Pause, time, volume */}
        <div className="controls-group">
          <button
            type="button"
            className="play-btn"
            onClick={onTogglePlay}
            disabled={!hasVideo}
            title={playing ? '暂停 (Space / K)' : '播放 (Space / K)'}
            aria-label={playing ? 'Pause' : 'Play'}
          >
            {playing ? <PauseIcon size={17} /> : <PlayIcon size={17} />}
          </button>

          <div className="time-readout">
            <span className="time-current">
              {formatDuration(displaySeconds)}
            </span>
            <span className="time-sep">/</span>
            <span className="time-total">{formatDuration(duration)}</span>
          </div>

          <div className="volume-cluster">
            <button
              type="button"
              className="icon-btn"
              onClick={onToggleMute}
              title={muted ? '取消静音 (M)' : '静音 (M)'}
              aria-label={muted ? 'Unmute' : 'Mute'}
            >
              {muted || effectiveVol === 0 ? (
                <VolumeMuteIcon size={16} />
              ) : (
                <VolumeHighIcon size={16} />
              )}
            </button>
            <input
              type="range"
              className="volume-slider"
              min={0}
              max={1}
              step={0.01}
              value={effectiveVol}
              aria-label="音量 / Volume"
              title={`音量 ${Math.round(effectiveVol * 100)}%`}
              style={{
                background: `linear-gradient(to right, var(--vermilion) 0%, var(--vermilion) ${effectiveVol * 100}%, rgba(244, 241, 232, 0.2) ${effectiveVol * 100}%, rgba(244, 241, 232, 0.2) 100%)`,
              }}
              onChange={(event) => {
                const next = Number.parseFloat(event.target.value)
                onVolumeChange(next)
              }}
            />
          </div>
        </div>

        {/* Center/Right group: AI Modes + Rate + Actions */}
        <div className="controls-group controls-right">
          {/* Rate pills */}
          <div className="pill-group" role="group" aria-label="播放倍速">
            {RATE_OPTIONS.map((opt) => {
              const active = Math.abs(rate - opt) < 0.01
              return (
                <button
                  key={opt}
                  type="button"
                  className={`pill-btn ${active ? 'is-active' : ''}`}
                  onClick={() => onRateChange(opt)}
                  title={`倍速 ${opt}×`}
                >
                  {opt === 1 ? '1.0×' : `${opt}×`}
                </button>
              )
            })}
          </div>

          {/* AI Mode pills */}
          <div
            className="pill-group ai-group"
            role="group"
            aria-label="CUDA AI 管线模式"
          >
            {AI_MODE_OPTIONS.map((mode) => {
              const active = aiMode === mode.id
              const supported = isAiModeSupported(
                mode.id,
                runtimeStatus,
                runtimeChecked
              )
              return (
                <button
                  key={mode.id}
                  type="button"
                  className={`pill-btn ai-pill ${active ? 'is-active' : ''} ${!supported ? 'is-degraded' : ''}`}
                  onClick={() => onAiModeChange(mode.id)}
                  title={
                    supported
                      ? mode.hint
                      : `${mode.hint}（运行时或模型缺失，启用将自动降级）`
                  }
                >
                  <span
                    className={`status-dot ${supported ? 'is-ready' : 'is-warn'}`}
                  />
                  <span>{mode.label}</span>
                </button>
              )
            })}
          </div>

          {/* Compare, Screenshot, Fullscreen */}
          <div className="action-cluster">
            <button
              type="button"
              className={`hud-btn ${compareEnabled ? 'is-active' : ''}`}
              onClick={onToggleCompare}
              disabled={!hasVideo}
              title="A/B 分屏对比 (C)"
              aria-pressed={compareEnabled}
            >
              <CompareIcon size={15} />
              <span>对比</span>
              <kbd className="key-chip">C</kbd>
            </button>

            <button
              type="button"
              className="icon-btn"
              onClick={onScreenshot}
              disabled={!hasVideo || screenshotPending}
              title="GPU 显存直出截图 (PNG + 剪贴板)"
              aria-label="GPU Screenshot"
            >
              <CameraIcon size={16} />
            </button>

            <button
              type="button"
              className="icon-btn"
              onClick={onToggleFullscreen}
              title={fullscreen ? '退出全屏 (Esc / F)' : '全屏 (F)'}
              aria-label="Toggle fullscreen"
            >
              {fullscreen ? (
                <ExitFullscreenIcon size={16} />
              ) : (
                <FullscreenIcon size={16} />
              )}
            </button>
          </div>
        </div>
      </div>
    </footer>
  )
}
