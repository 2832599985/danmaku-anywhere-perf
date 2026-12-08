import {
  AlertCircleIcon,
  CheckCircleIcon,
  DanmakuIcon,
  FolderOpenIcon,
  SparkleIcon,
} from '@/components/Icons'
import type { RuntimeCheckResult } from '@/types/ipc'

export interface EmptyStateProps {
  dragActive: boolean
  runtimeStatus: RuntimeCheckResult
  runtimeChecked: boolean
  danmakuCount: number
  danmakuName: string | null
  error: string | null
  isTauri: boolean
  onOpenVideo: () => void
  onLoadDanmaku: () => void
}

export const EmptyState = ({
  dragActive,
  runtimeStatus,
  runtimeChecked,
  danmakuCount,
  danmakuName,
  error,
  isTauri,
  onOpenVideo,
  onLoadDanmaku,
}: EmptyStateProps) => {
  const runtimeItems = [
    {
      label: 'NVRTC',
      ok: runtimeStatus.nvrtcReady,
      detail: 'CUDA C++ PTX',
    },
    {
      label: 'ORT',
      ok: runtimeStatus.ortReady,
      detail: runtimeStatus.ortVersion
        ? `ONNX Runtime ${runtimeStatus.ortVersion}`
        : 'ONNX Runtime GPU',
    },
    {
      label: 'TensorRT',
      ok: runtimeStatus.tensorrtReady,
      detail: 'FP16 Execution Provider',
    },
    {
      label: 'sr_2x.onnx',
      ok: runtimeStatus.srModelReady,
      detail: '2× Super-Resolution',
    },
    {
      label: 'rife_2x.onnx',
      ok: runtimeStatus.rifeModelReady,
      detail: '2× Motion Interpolation',
    },
  ]

  const runtimeDetail =
    runtimeChecked && runtimeStatus.missing.length > 0
      ? `缺失项: ${runtimeStatus.missing.join(' · ')}`
      : runtimeChecked && runtimeStatus.availableEps.length > 0
        ? `可用 EP: ${runtimeStatus.availableEps.join(' · ')}${runtimeStatus.ortVersion ? ` (ORT ${runtimeStatus.ortVersion})` : ''}`
        : null

  return (
    <div className="empty-backdrop">
      <section
        className={`empty-card ${dragActive ? 'is-drag-active' : ''}`}
        aria-label="Empty player stage"
      >
        <div className="empty-card-accent" />

        <div className="empty-header">
          <div className="empty-emblem">
            <SparkleIcon size={20} />
          </div>
          <div>
            <div className="empty-kicker">
              ZERO-COPY NVDEC · CUDA · TENSORRT · DIRECTCOMPOSITION
            </div>
            <h1 className="empty-title">Danmaku CUDA Player</h1>
          </div>
        </div>

        <p className="empty-desc">
          视频帧全程驻留 GPU 显存零拷贝渲染，原生 D3D11 DirectComposition
          合成透明层叠加弹幕引擎。
        </p>

        <div className="empty-dropzone">
          <div className="empty-drop-main">
            {dragActive
              ? '松开鼠标即可加载视频或弹幕文件'
              : '拖入本地视频或弹幕文件到此窗口'}
          </div>
          <div className="empty-drop-sub">
            支持 .mp4 / .mkv / .webm / .mov · .xml / .json 弹幕
          </div>
        </div>

        <div className="empty-actions">
          <button type="button" className="cta-primary" onClick={onOpenVideo}>
            <FolderOpenIcon size={16} />
            <span>打开视频 / Open Video</span>
          </button>

          <button
            type="button"
            className="cta-secondary"
            onClick={onLoadDanmaku}
          >
            <DanmakuIcon size={16} />
            <span>
              {danmakuCount > 0
                ? `已载入 ${danmakuCount.toLocaleString()} 条 (${danmakuName ?? '弹幕'})`
                : '加载弹幕 (.xml / .json)'}
            </span>
          </button>
        </div>

        {error && (
          <div className="empty-error" role="alert">
            <AlertCircleIcon size={15} />
            <span>{error}</span>
          </div>
        )}

        <div className="runtime-panel">
          <div className="runtime-header">
            <span className="runtime-title">RUNTIME STATUS</span>
            <span className="runtime-gpu">
              {!isTauri
                ? 'Browser Preview (Tauri IPC Guarded)'
                : runtimeChecked
                  ? runtimeStatus.gpuName || 'NVIDIA CUDA Device'
                  : 'Probing GPU Runtime...'}
            </span>
          </div>

          <div className="runtime-grid">
            {runtimeItems.map((item) => (
              <div
                key={item.label}
                className={`runtime-chip ${
                  !runtimeChecked
                    ? 'is-pending'
                    : item.ok
                      ? 'is-ok'
                      : 'is-missing'
                }`}
                title={item.detail}
              >
                {item.ok ? (
                  <CheckCircleIcon size={13} />
                ) : (
                  <AlertCircleIcon size={13} />
                )}
                <span className="runtime-chip-label">{item.label}</span>
              </div>
            ))}
          </div>

          {runtimeDetail && (
            <div className="runtime-detail">{runtimeDetail}</div>
          )}
        </div>

        <div className="shortcut-footer">
          <span>
            <kbd>Space</kbd> 播放/暂停
          </span>
          <span>
            <kbd>←</kbd>
            <kbd>→</kbd> ±5s
          </span>
          <span>
            <kbd>C</kbd> 对比
          </span>
          <span>
            <kbd>D</kbd> 弹幕
          </span>
          <span>
            <kbd>Tab</kbd> HUD
          </span>
          <span>
            <kbd>F</kbd> 全屏
          </span>
        </div>
      </section>
    </div>
  )
}
