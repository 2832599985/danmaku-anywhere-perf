import type { MouseEvent } from 'react'
import {
  CloseIcon,
  ExitFullscreenIcon,
  FullscreenIcon,
  LogoMark,
  MaximizeIcon,
  MinimizeIcon,
} from '@/components/Icons'
import type { EnhanceConfig, PipelineTelemetry } from '@/types/ipc'
import { formatFiStatus, formatSrStatus } from '@/types/ipc'

export interface TopBarProps {
  visible: boolean
  isTauri: boolean
  fullscreen: boolean
  fileName: string | null
  videoWidth: number
  videoHeight: number
  enhance: EnhanceConfig
  telemetry: PipelineTelemetry
  danmakuCount: number
  danmakuVisible: boolean
  telemetryVisible: boolean
  onOpenVideo: () => void
  onLoadDanmaku: () => void
  onToggleDanmaku: () => void
  onToggleTelemetry: () => void
  onToggleFullscreen: () => void
  onMinimize: () => void
  onToggleMaximize: () => void
  onClose: () => void
  onStartDrag: () => void
  onPointerHoverChange?: (hovering: boolean) => void
}

export const TopBar = ({
  visible,
  isTauri,
  fullscreen,
  fileName,
  videoWidth,
  videoHeight,
  enhance,
  telemetry,
  danmakuCount,
  danmakuVisible,
  telemetryVisible,
  onOpenVideo,
  onLoadDanmaku,
  onToggleDanmaku,
  onToggleTelemetry,
  onToggleFullscreen,
  onMinimize,
  onToggleMaximize,
  onClose,
  onStartDrag,
  onPointerHoverChange,
}: TopBarProps) => {
  const outW = telemetry.outputWidth > 0 ? telemetry.outputWidth : videoWidth
  const outH = telemetry.outputHeight > 0 ? telemetry.outputHeight : videoHeight
  const srTag = enhance.srEnabled ? formatSrStatus(enhance) : '原画'

  const handleDragMouseDown = (event: MouseEvent<HTMLElement>) => {
    if (!isTauri || fullscreen) return
    if (event.button !== 0 || event.detail >= 2) return
    const target = event.target as HTMLElement | null
    if (target?.closest('button, a, input, [role="button"]')) return
    onStartDrag()
  }

  return (
    <header
      className={`ink-topbar ${visible ? 'is-visible' : 'is-hidden'}`}
      data-testid="topbar"
      onClick={(e) => e.stopPropagation()}
      onMouseEnter={() => onPointerHoverChange?.(true)}
      onMouseLeave={() => onPointerHoverChange?.(false)}
    >
      <div
        className="ink-topbar-left"
        data-tauri-drag-region={isTauri && !fullscreen ? '' : undefined}
        onMouseDown={handleDragMouseDown}
        onDoubleClick={() => {
          if (isTauri && !fullscreen) onToggleMaximize()
        }}
      >
        <LogoMark size={26} />
        <span className="ink-wordmark">弾幕プレイヤー</span>
        <span className="ink-stamp-badge">CUDA</span>

        {fileName ? (
          <>
            <span className="ink-topbar-sep" />
            <span className="ink-file-name" title={fileName}>
              {fileName}
            </span>
          </>
        ) : (
          <>
            <span className="ink-topbar-sep" />
            <span className="ink-file-idle">ZERO-COPY · DIRECTCOMPOSITION</span>
          </>
        )}

        {outW > 0 && outH > 0 && (
          <span className="ink-badge" data-testid="topbar-res-badge">
            {outW}×{outH} · {srTag}
          </span>
        )}

        {enhance.fiEnabled && (
          <span
            className="ink-badge is-vermilion"
            data-testid="topbar-fi-badge"
            title="AI 运动补帧运行中"
          >
            补帧 {formatFiStatus(enhance)}
          </span>
        )}

        {danmakuCount > 0 && (
          <span
            className="ink-badge is-vermilion"
            title={`已加载 ${danmakuCount.toLocaleString()} 条弹幕`}
          >
            弾 {danmakuCount.toLocaleString()}
          </span>
        )}
      </div>

      <div
        className="ink-topbar-drag"
        data-tauri-drag-region={isTauri && !fullscreen ? '' : undefined}
        onMouseDown={handleDragMouseDown}
        onDoubleClick={() => {
          if (isTauri && !fullscreen) onToggleMaximize()
        }}
      />

      <div className="ink-topbar-right">
        <button
          type="button"
          className="ink-bar-btn"
          data-testid="btn-open-video"
          aria-label="打开视频 (Ctrl+O)"
          title="打开本地视频 (Ctrl+O)"
          onClick={onOpenVideo}
        >
          <span className="ink-bar-glyph">開</span>
          打开
        </button>

        <button
          type="button"
          className="ink-bar-btn"
          data-testid="btn-load-danmaku"
          aria-label="挂载弹幕 (.xml / .json)"
          title="加载 B站 XML / JSON 弹幕"
          onClick={onLoadDanmaku}
        >
          <span className="ink-bar-glyph">弾</span>
          {danmakuCount > 0 ? '换弹幕' : '弹幕文件'}
        </button>

        <button
          type="button"
          className={`ink-bar-btn ${danmakuVisible && danmakuCount > 0 ? 'is-active' : ''}`}
          data-testid="btn-toggle-danmaku"
          aria-pressed={danmakuVisible}
          aria-label={danmakuVisible ? '隐藏弹幕 (D)' : '显示弹幕 (D)'}
          title="显示 / 隐藏弹幕 (D)"
          onClick={onToggleDanmaku}
        >
          <span className="ink-bar-glyph">幕</span>
          {danmakuVisible ? '弹幕开' : '弹幕关'}
        </button>

        <button
          type="button"
          className={`ink-bar-btn ${telemetryVisible ? 'is-active' : ''}`}
          data-testid="btn-toggle-telemetry"
          aria-pressed={telemetryVisible}
          aria-label="切换 GPU 性能监视器 (T)"
          title="GPU 性能监视器 (T)"
          onClick={onToggleTelemetry}
        >
          <span className="ink-bar-glyph">监</span>
          HUD
        </button>

        <button
          type="button"
          className={`ink-bar-btn ${fullscreen ? 'is-active' : ''}`}
          data-testid="btn-topbar-fullscreen"
          aria-pressed={fullscreen}
          aria-label={fullscreen ? '退出全屏 (F)' : '全屏 (F)'}
          title={fullscreen ? '退出全屏 (Esc / F)' : '全屏 (F)'}
          onClick={onToggleFullscreen}
        >
          {fullscreen ? (
            <ExitFullscreenIcon size={14} />
          ) : (
            <FullscreenIcon size={14} />
          )}
          {fullscreen ? '退屏' : '全屏'}
        </button>

        {isTauri && (
          <>
            <button
              type="button"
              className="ink-bar-chrome"
              data-testid="btn-win-minimize"
              title="最小化"
              aria-label="最小化 / Minimize"
              onClick={onMinimize}
            >
              <MinimizeIcon size={15} />
            </button>
            <button
              type="button"
              className="ink-bar-chrome"
              data-testid="btn-win-maximize"
              title="最大化 / 还原"
              aria-label="最大化 / Maximize"
              onClick={onToggleMaximize}
            >
              <MaximizeIcon size={14} />
            </button>
            <button
              type="button"
              className="ink-bar-chrome is-danger"
              data-testid="btn-win-close"
              title="关闭窗口"
              aria-label="关闭 / Close"
              onClick={onClose}
            >
              <CloseIcon size={15} />
            </button>
          </>
        )}
      </div>
    </header>
  )
}
