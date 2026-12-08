import type { AiMode, EnhanceConfig, PipelineTelemetry } from '@/types/ipc'
import { formatFiStatus, formatSrStatus } from '@/types/ipc'

export interface TelemetryHudProps {
  visible: boolean
  telemetry: PipelineTelemetry
  aiMode: AiMode
  enhance: EnhanceConfig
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
  enhance,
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

  const modeSummary = enhance.srEnabled
    ? formatSrStatus(enhance)
    : enhance.fiEnabled
      ? `补帧 ${formatFiStatus(enhance)}`
      : '原画'

  return (
    <aside
      className="ink-telemetry-hud"
      data-testid="telemetry-hud"
      aria-label="CUDA Pipeline Telemetry"
      data-ai-mode={aiMode}
      data-sr-quality={enhance.srQuality}
      data-target-scale={enhance.targetScale}
      data-fi-enabled={enhance.fiEnabled ? 'true' : 'false'}
    >
      <div className="ink-hud-head">
        <div className="ink-hud-gpu">
          <span className="ink-blink-square" />
          <span className="ink-hud-gpu-name" title={telemetry.gpuName}>
            {telemetry.gpuName || 'NVIDIA CUDA GPU'}
          </span>
        </div>
        <span
          className={`ink-zero-copy-tag ${telemetry.zeroCopy ? 'is-on' : 'is-off'}`}
        >
          {telemetry.zeroCopy ? 'ZERO-COPY' : 'HOST COPY'}
        </span>
      </div>

      <div className="ink-hud-subrow">
        <span className={`ink-ep-tag ${getEpToneClass(telemetry.activeEp)}`}>
          {telemetry.activeEp || 'CUDA Native'}
        </span>
        <span className="ink-dim-readout">
          {outW > 0 && outH > 0 ? `${outW}×${outH}` : '--×--'} · {modeSummary}
        </span>
      </div>

      <div className="ink-hud-kpis">
        <div className="ink-kpi">
          <span className="ink-kpi-label">OUTPUT FPS</span>
          <span className="ink-kpi-big">{telemetry.fps.toFixed(1)}</span>
        </div>
        <div className="ink-kpi">
          <span className="ink-kpi-label">SRC FPS</span>
          <span className="ink-kpi-val">{telemetry.sourceFps.toFixed(1)}</span>
        </div>
        <div className="ink-kpi">
          <span className="ink-kpi-label">DUP SKIP</span>
          <span className="ink-kpi-val">
            {telemetry.dupSkipPct.toFixed(0)}%
          </span>
        </div>
      </div>

      <div className="ink-hud-stages">
        <div className="ink-hud-section-row">
          <span>STAGE LATENCY</span>
          <span className="ink-mono-val">{totalMs.toFixed(2)} ms</span>
        </div>
        {stages.map((stage) => {
          const pct =
            stage.ms > 0
              ? Math.min(100, Math.max(2, (stage.ms / maxStageMs) * 100))
              : 0
          return (
            <div key={stage.key} className="ink-stage-row">
              <span className="ink-stage-label">{stage.label}</span>
              <div className="ink-stage-track">
                <div
                  className={`ink-stage-fill ${stage.tone}`}
                  style={{ width: `${pct}%` }}
                />
              </div>
              <span className="ink-stage-ms">{stage.ms.toFixed(2)} ms</span>
            </div>
          )
        })}
      </div>

      <div className="ink-hud-vram">
        <div className="ink-hud-section-row">
          <span>VRAM</span>
          <span className="ink-mono-val">
            {telemetry.vramTotalMb > 0
              ? `${telemetry.vramUsedMb} / ${telemetry.vramTotalMb} MB (${vramPct.toFixed(0)}%)`
              : '--'}
          </span>
        </div>
        <div className="ink-vram-track">
          <div
            className={`ink-vram-fill ${vramWarnClass}`}
            style={{ width: `${vramPct}%` }}
          />
        </div>
      </div>
    </aside>
  )
}
