import { CpuChipIcon } from '@/components/Icons'
import type { AiMode, PipelineTelemetry } from '@/types/ipc'

export interface TelemetryHudProps {
  visible: boolean
  telemetry: PipelineTelemetry
  aiMode: AiMode
  videoWidth: number
  videoHeight: number
}

const getEpToneClass = (ep: string): string => {
  const lower = ep.toLowerCase()
  if (lower.includes('tensorrt') || lower.includes('trt')) return 'ep-trt'
  if (lower.includes('cuda ep') || lower.includes('ort')) return 'ep-cuda'
  if (lower.includes('native') || lower.includes('nvrtc')) return 'ep-native'
  return 'ep-muted'
}

export const TelemetryHud = ({
  visible,
  telemetry,
  aiMode,
  videoWidth,
  videoHeight,
}: TelemetryHudProps) => {
  if (!visible) return null

  const stages = [
    { key: 'nvdec', label: 'NVDEC', ms: telemetry.nvdecMs, tone: 'bar-nvdec' },
    { key: 'cuda', label: 'CUDA', ms: telemetry.cudaPreMs, tone: 'bar-cuda' },
    { key: 'rife', label: 'RIFE', ms: telemetry.rifeMs, tone: 'bar-rife' },
    { key: 'sr', label: 'SR', ms: telemetry.srMs, tone: 'bar-sr' },
    { key: 'd3d11', label: 'D3D11', ms: telemetry.presentMs, tone: 'bar-d3d' },
  ]

  const totalMs = stages.reduce((acc, item) => acc + Math.max(0, item.ms), 0)
  const maxStageMs = Math.max(16.67, ...stages.map((s) => s.ms), totalMs)

  const outW = telemetry.outputWidth > 0 ? telemetry.outputWidth : videoWidth
  const outH = telemetry.outputHeight > 0 ? telemetry.outputHeight : videoHeight

  const vramTotal = Math.max(1, telemetry.vramTotalMb)
  const vramPct =
    telemetry.vramTotalMb > 0
      ? Math.min(100, Math.max(0, (telemetry.vramUsedMb / vramTotal) * 100))
      : 0
  const vramWarnClass =
    vramPct >= 90 ? 'is-critical' : vramPct >= 75 ? 'is-high' : ''

  return (
    <aside
      className="telemetry-hud"
      aria-label="CUDA Pipeline Telemetry"
      data-ai-mode={aiMode}
    >
      <div className="telemetry-head">
        <div className="telemetry-gpu">
          <CpuChipIcon size={14} className="telemetry-gpu-icon" />
          <span className="telemetry-gpu-name" title={telemetry.gpuName}>
            {telemetry.gpuName || 'NVIDIA CUDA GPU'}
          </span>
        </div>
        <span
          className={`zero-copy-badge ${telemetry.zeroCopy ? 'is-on' : 'is-off'}`}
        >
          {telemetry.zeroCopy ? 'ZERO-COPY' : 'HOST COPY'}
        </span>
      </div>

      <div className="telemetry-pills">
        <span className={`ep-pill ${getEpToneClass(telemetry.activeEp)}`}>
          {telemetry.activeEp || 'CUDA Native'}
        </span>
        <span className="dim-pill">
          {outW > 0 && outH > 0 ? `${outW}×${outH}` : '--×--'}
        </span>
      </div>

      <div className="telemetry-metrics-grid">
        <div className="metric-box">
          <span className="metric-label">OUT FPS</span>
          <span className="metric-value is-accent">
            {telemetry.fps.toFixed(1)}
          </span>
        </div>
        <div className="metric-box">
          <span className="metric-label">SRC FPS</span>
          <span className="metric-value">{telemetry.sourceFps.toFixed(1)}</span>
        </div>
        <div className="metric-box">
          <span className="metric-label">DUP SKIP</span>
          <span className="metric-value">
            {telemetry.dupSkipPct.toFixed(1)}%
          </span>
        </div>
      </div>

      <div className="telemetry-stages">
        <div className="section-row">
          <span className="section-title">STAGE LATENCY</span>
          <span className="section-total">{totalMs.toFixed(2)} ms</span>
        </div>

        {stages.map((stage) => {
          const pct =
            stage.ms > 0
              ? Math.min(100, Math.max(2, (stage.ms / maxStageMs) * 100))
              : 0
          return (
            <div key={stage.key} className="stage-row">
              <span className="stage-label">{stage.label}</span>
              <div className="stage-track">
                <div
                  className={`stage-fill ${stage.tone}`}
                  style={{ width: `${pct}%` }}
                />
              </div>
              <span className="stage-ms">{stage.ms.toFixed(2)} ms</span>
            </div>
          )
        })}
      </div>

      <div className="telemetry-vram">
        <div className="section-row">
          <span className="section-title">VRAM</span>
          <span className="vram-numbers">
            {telemetry.vramTotalMb > 0
              ? `${telemetry.vramUsedMb} / ${telemetry.vramTotalMb} MB (${vramPct.toFixed(0)}%)`
              : '--'}
          </span>
        </div>
        <div className="vram-track">
          <div
            className={`vram-fill ${vramWarnClass}`}
            style={{ width: `${vramPct}%` }}
          />
        </div>
      </div>
    </aside>
  )
}
