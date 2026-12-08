import { AlertCircleIcon, SparkleIcon } from '@/components/Icons'
import type { RuntimeCheckResult } from '@/types/ipc'

export interface EmptyStateProps {
  runtime: RuntimeCheckResult
  runtimeChecked: boolean
  isDraggingOver: boolean
  danmakuCount: number
  danmakuName: string | null
  errorMessage: string | null
  onOpenVideo: () => void
  onLoadDanmaku: () => void
}

const AMBIENT_LINES = [
  { text: 'また会えたね', duration: 17, delay: 0, vermilion: false },
  { text: '拖入视频就能开始', duration: 21, delay: -7, vermilion: false },
  { text: '4K 补帧待机中', duration: 19, delay: -12, vermilion: true },
  { text: 'CUDA 零拷贝直出', duration: 24, delay: -3, vermilion: false },
] as const

export const EmptyState = ({
  runtime,
  runtimeChecked,
  isDraggingOver,
  danmakuCount,
  danmakuName,
  errorMessage,
  onOpenVideo,
  onLoadDanmaku,
}: EmptyStateProps) => {
  const statusItems = [
    { label: 'CUDA', ok: runtime.cudaReady },
    { label: 'NVDEC', ok: runtime.nvdecReady },
    { label: 'NVRTC', ok: runtime.nvrtcReady },
    { label: 'TensorRT', ok: runtime.tensorrtReady },
    { label: 'SPAN 2×', ok: runtime.srModelReady },
    { label: 'RIFE 2×', ok: runtime.rifeModelReady },
  ]

  return (
    <div
      className={`ink-empty-stage ${isDraggingOver ? 'is-dragover' : ''}`}
      data-testid="empty-state"
    >
      <div className="ink-speed-lines" aria-hidden="true" />

      <div className="ink-ambient-danmaku" aria-hidden="true">
        {AMBIENT_LINES.map((line, index) => (
          <span
            key={line.text}
            className={`ink-ambient-line ${line.vermilion ? 'is-vermilion' : ''}`}
            style={{
              top: `${62 + index * 68}px`,
              fontSize: `${18 + index * 2}px`,
              animation: `ink-dm ${line.duration}s linear ${line.delay}s infinite`,
            }}
          >
            {line.text}
          </span>
        ))}
      </div>

      <div className="ink-empty-scroll">
        <div className="ink-empty-column">
          <div className="ink-empty-kicker">CUDA ANIME PLAYER · ZERO-COPY</div>

          <div className="ink-hero-slab">
            <h1 className="ink-hero-title">弾幕プレイヤー</h1>
            <span className="ink-hero-corner-stamp">CUDA · TRT</span>
            <SparkleIcon size={20} className="ink-sparkle is-left" />
            <SparkleIcon size={15} className="ink-sparkle is-right" />
          </div>

          <div className="ink-empty-subtitle">
            NVDEC · CUDA · TENSORRT · DIRECTCOMPOSITION
          </div>

          <div className="ink-empty-actions">
            <button
              type="button"
              className="ink-cta-primary"
              data-testid="empty-open-video"
              onClick={onOpenVideo}
            >
              <span>打开视频 / OPEN</span>
            </button>

            <button
              type="button"
              className="ink-cta-secondary"
              data-testid="empty-load-danmaku"
              onClick={onLoadDanmaku}
            >
              {danmakuCount > 0
                ? `已挂载 ${danmakuCount.toLocaleString()} 条弹幕`
                : '加载弹幕 (.xml / .json)'}
            </button>
          </div>

          <div className="ink-empty-caption">
            拖动本地 VIDEO (.mp4 / .mkv / .webm) 或 DANMAKU (.xml / .json)
            至窗口
            {danmakuName ? ` · 当前弹幕：${danmakuName}` : ''}
          </div>

          {errorMessage && (
            <div className="ink-error-banner" role="alert">
              <AlertCircleIcon size={15} />
              <span>{errorMessage}</span>
            </div>
          )}

          <div className="ink-runtime-panel" aria-label="GPU Runtime Status">
            <div className="ink-runtime-head">
              <span className="ink-runtime-kicker">RUNTIME CHECK</span>
              <span className="ink-runtime-gpu">
                {runtimeChecked
                  ? runtime.gpuName || '等待 CUDA 设备'
                  : '正在检测 RTX / CUDA 环境…'}
              </span>
            </div>

            <div className="ink-runtime-grid">
              {statusItems.map((item) => (
                <span
                  key={item.label}
                  className={`ink-runtime-cell ${item.ok ? 'is-ready' : 'is-missing'}`}
                >
                  <i className="ink-status-square" />
                  <span>{item.label}</span>
                </span>
              ))}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
