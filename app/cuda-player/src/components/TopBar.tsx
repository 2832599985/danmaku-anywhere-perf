import type { MouseEvent } from 'react'
import {
  CloseIcon,
  DanmakuIcon,
  ExitFullscreenIcon,
  FolderOpenIcon,
  FullscreenIcon,
  MaximizeIcon,
  MinimizeIcon,
  SparkleIcon,
  TelemetryIcon,
} from '@/components/Icons'

export interface TopBarProps {
  visible: boolean
  fileName: string | null
  filePath: string | null
  videoWidth: number
  videoHeight: number
  danmakuCount: number
  danmakuName: string | null
  danmakuVisible: boolean
  telemetryVisible: boolean
  fullscreen: boolean
  isTauri: boolean
  onOpenVideo: () => void
  onLoadDanmaku: () => void
  onToggleDanmaku: () => void
  onToggleTelemetry: () => void
  onToggleFullscreen: () => void
  onMinimize: () => void
  onToggleMaximize: () => void
  onClose: () => void
  onStartDrag: () => void
  onChromeHoverChange: (hovered: boolean) => void
}

const isInteractiveElement = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement &&
  target.closest('button, input, select, textarea, a, [role="slider"]') !== null

export const TopBar = ({
  visible,
  fileName,
  filePath,
  videoWidth,
  videoHeight,
  danmakuCount,
  danmakuName,
  danmakuVisible,
  telemetryVisible,
  fullscreen,
  isTauri,
  onOpenVideo,
  onLoadDanmaku,
  onToggleDanmaku,
  onToggleTelemetry,
  onToggleFullscreen,
  onMinimize,
  onToggleMaximize,
  onClose,
  onStartDrag,
  onChromeHoverChange,
}: TopBarProps) => {
  const handleMouseDown = (event: MouseEvent<HTMLElement>) => {
    if (event.button !== 0 || isInteractiveElement(event.target)) return
    onStartDrag()
  }

  const handleDoubleClick = (event: MouseEvent<HTMLElement>) => {
    event.stopPropagation()
    if (isInteractiveElement(event.target)) return
    onToggleMaximize()
  }

  return (
    <header
      className={`hud-topbar ${visible ? 'is-visible' : 'is-hidden'}`}
      onMouseEnter={() => onChromeHoverChange(true)}
      onMouseLeave={() => onChromeHoverChange(false)}
      onMouseDown={handleMouseDown}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={handleDoubleClick}
    >
      <div className="hud-topbar-left">
        <div className="brand-badge">
          <SparkleIcon size={13} />
        </div>
        <span className="brand-title">CUDA PLAYER</span>
        {!isTauri && <span className="tag-pill tag-muted">PREVIEW</span>}
        {fileName ? (
          <>
            <span className="topbar-divider" />
            <span className="file-title" title={filePath ?? fileName}>
              {fileName}
            </span>
            {videoWidth > 0 && videoHeight > 0 && (
              <span className="tag-pill tag-mono">
                {videoWidth}×{videoHeight}
              </span>
            )}
          </>
        ) : (
          <>
            <span className="topbar-divider" />
            <span className="file-title is-idle">
              Zero-Copy DirectComposition Stage
            </span>
          </>
        )}
      </div>

      <div className="hud-topbar-actions">
        <button
          type="button"
          className="hud-btn"
          onClick={onOpenVideo}
          title="打开视频文件"
        >
          <FolderOpenIcon size={14} />
          <span>打开视频</span>
        </button>

        <button
          type="button"
          className={`hud-btn ${danmakuCount > 0 ? 'has-badge' : ''}`}
          onClick={onLoadDanmaku}
          title={
            danmakuName
              ? `已加载: ${danmakuName} (${danmakuCount} 条)`
              : '加载 .xml / .json 弹幕'
          }
        >
          <DanmakuIcon size={14} />
          <span>
            {danmakuCount > 0
              ? `弹幕 ${danmakuCount.toLocaleString()}`
              : '加载弹幕'}
          </span>
        </button>

        <button
          type="button"
          className={`hud-btn ${danmakuVisible ? 'is-active' : ''}`}
          onClick={onToggleDanmaku}
          title="显示/隐藏弹幕 (D)"
          aria-pressed={danmakuVisible}
        >
          <span>{danmakuVisible ? '弹幕开' : '弹幕关'}</span>
          <kbd className="key-chip">D</kbd>
        </button>

        <button
          type="button"
          className={`hud-btn ${telemetryVisible ? 'is-active' : ''}`}
          onClick={onToggleTelemetry}
          title="切换 CUDA 性能监控面板 (Tab)"
          aria-pressed={telemetryVisible}
        >
          <TelemetryIcon size={14} />
          <span>HUD</span>
          <kbd className="key-chip">Tab</kbd>
        </button>
      </div>

      <div className="hud-window-controls">
        <button
          type="button"
          className="win-btn"
          onClick={onToggleFullscreen}
          title={fullscreen ? '退出全屏 (Esc / F)' : '全屏 (F)'}
          aria-label="Toggle fullscreen"
        >
          {fullscreen ? (
            <ExitFullscreenIcon size={14} />
          ) : (
            <FullscreenIcon size={14} />
          )}
        </button>
        <button
          type="button"
          className="win-btn"
          onClick={onMinimize}
          title="最小化"
          aria-label="Minimize window"
        >
          <MinimizeIcon size={14} />
        </button>
        <button
          type="button"
          className="win-btn"
          onClick={onToggleMaximize}
          title="最大化 / 还原"
          aria-label="Maximize window"
        >
          <MaximizeIcon size={14} />
        </button>
        <button
          type="button"
          className="win-btn is-close"
          onClick={onClose}
          title="关闭"
          aria-label="Close window"
        >
          <CloseIcon size={14} />
        </button>
      </div>
    </header>
  )
}
