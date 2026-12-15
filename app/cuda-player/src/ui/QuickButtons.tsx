import { alpha, Box, Typography } from '@mui/material'
import { usePlayerCommands } from '@/player/commands'
import {
  LINE_HEIGHT_MAX,
  LINE_HEIGHT_MIN,
  LINE_HEIGHT_STEP,
} from '@/player/danmaku/trackHeight'
import { usePlayerStore } from '@/store/playerStore'
import {
  DEFAULT_DANMAKU,
  DEFAULT_SUBTITLE,
  type InterpolationMultiplier,
  type InterpolationTargetFps,
  type TargetResolution,
} from '@/store/settings'
import { aiGenLabel } from '@/subtitle/generate'
import { GOLD, GREEN, MONO, PAPER, VERMILION } from '@/theme/theme'
import {
  InkLabeledSlider,
  type InkOption,
  InkSwitch,
  InkToggleGroup,
} from './ink'
import {
  FeatureSplitButton,
  QuickAction,
  QuickDivider,
  QuickRow,
} from './QuickPanel'
import { SubtitleSourcePicker } from './SubtitleSourcePicker'

const AREA_OPTIONS: InkOption<number>[] = [
  { value: 25, label: '1/4', mono: true },
  { value: 50, label: '半屏', mono: true },
  { value: 80, label: '80%', mono: true },
  { value: 100, label: '全屏', mono: true },
]

const MULTIPLIERS: InkOption<InterpolationMultiplier>[] = [
  { value: 2, label: '2×', mono: true },
  { value: 3, label: '3×', mono: true },
  { value: 4, label: '4×', mono: true },
]

const TARGET_FPS_QUICK: InkOption<InterpolationTargetFps>[] = [
  { value: 60, label: '60', mono: true },
  { value: 120, label: '120', mono: true },
  { value: 144, label: '144', mono: true },
  { value: 170, label: '170', mono: true },
]

const QUALITY_OPTIONS: InkOption<
  'performance' | 'balanced' | 'quality' | 'ultra'
>[] = [
  { value: 'performance', label: '快速', mono: true },
  { value: 'balanced', label: '均衡', mono: true },
  { value: 'quality', label: '高质', mono: true },
  { value: 'ultra', label: '极致', mono: true },
]

const QUICK_SCALES: InkOption<TargetResolution>[] = [
  { value: 'x2', label: '2×', mono: true },
  { value: 'x4', label: '4×', mono: true },
  { value: '1080p', label: '1080p', mono: true },
  { value: '2k', label: '2K', mono: true },
  { value: '4k', label: '4K', mono: true },
  { value: 'native', label: '原生', mono: true },
]

// ---------------------------------------------------------------------------

export const DanmakuQuickButton = () => {
  const commands = usePlayerCommands()
  const danmaku = usePlayerStore((s) => s.danmakuSettings)
  const danmakuSource = usePlayerStore((s) => s.danmakuSource)
  const update = usePlayerStore((s) => s.updateDanmakuSettings)
  const clearDanmaku = usePlayerStore((s) => s.clearDanmaku)
  const setDanmakuDialogOpen = usePlayerStore((s) => s.setDanmakuDialogOpen)

  return (
    <FeatureSplitButton
      glyph="弾"
      label="弹幕"
      on={danmaku.visible}
      onToggle={() => commands.toggleDanmaku()}
      toggleLabel={danmaku.visible ? '隐藏弹幕 (D)' : '显示弹幕 (D)'}
      status={
        danmakuSource ? `${danmakuSource.count.toLocaleString()} 条` : '未挂载'
      }
      panelKicker="DANMAKU"
      panelTitle="弹幕"
      settingsSection="danmaku"
    >
      {(close) => (
        <>
          <QuickRow
            label="显示弹幕"
            hint={
              danmakuSource
                ? `${danmakuSource.label} · ${danmakuSource.count.toLocaleString()} 条`
                : '还没有挂载弹幕'
            }
          >
            <InkSwitch
              checked={danmaku.visible}
              onChange={() => commands.toggleDanmaku()}
              label="显示弹幕"
            />
          </QuickRow>
          <Box sx={{ display: 'flex', gap: '6px' }}>
            <QuickAction
              onClick={() => {
                close()
                setDanmakuDialogOpen(true)
              }}
            >
              {danmakuSource ? '换弹幕源…' : '挂载弹幕…'}
            </QuickAction>
            <QuickAction
              danger
              disabled={!danmakuSource}
              onClick={() => clearDanmaku()}
            >
              清除弹幕
            </QuickAction>
          </Box>
          <QuickDivider />
          <InkLabeledSlider
            zh="不透明度"
            display={`${Math.round(danmaku.opacity * 100)}%`}
            value={danmaku.opacity}
            defaultValue={DEFAULT_DANMAKU.opacity}
            min={0}
            max={1}
            step={0.05}
            onChange={(v) => update({ opacity: v })}
          />
          <InkLabeledSlider
            zh="字号"
            display={`${danmaku.fontSize}px`}
            value={danmaku.fontSize}
            defaultValue={DEFAULT_DANMAKU.fontSize}
            min={12}
            max={48}
            step={1}
            onChange={(v) => update({ fontSize: v })}
          />
          <InkLabeledSlider
            zh="行距"
            display={`${danmaku.lineHeight.toFixed(2)}×`}
            value={danmaku.lineHeight}
            defaultValue={DEFAULT_DANMAKU.lineHeight}
            min={LINE_HEIGHT_MIN}
            max={LINE_HEIGHT_MAX}
            step={LINE_HEIGHT_STEP}
            onChange={(v) => update({ lineHeight: v })}
          />
          <InkLabeledSlider
            zh="滚动速度"
            display={`${danmaku.speed.toFixed(1)}×`}
            value={danmaku.speed}
            defaultValue={DEFAULT_DANMAKU.speed}
            min={0.5}
            max={2}
            step={0.1}
            onChange={(v) => update({ speed: v })}
          />
          <InkLabeledSlider
            zh="时间偏移"
            display={`${danmaku.offset > 0 ? '+' : ''}${(danmaku.offset / 1000).toFixed(1)}s`}
            value={danmaku.offset}
            defaultValue={DEFAULT_DANMAKU.offset}
            min={-10000}
            max={10000}
            step={100}
            centerTick
            onChange={(v) => update({ offset: v })}
          />
          <Box>
            <Typography
              sx={{ fontSize: 12, fontWeight: 700, color: PAPER, mb: '6px' }}
            >
              显示区域
            </Typography>
            <InkToggleGroup
              options={AREA_OPTIONS}
              value={danmaku.area}
              onChange={(v) => update({ area: v })}
              columns={4}
            />
          </Box>
        </>
      )}
    </FeatureSplitButton>
  )
}

// ---------------------------------------------------------------------------

export const SubtitleQuickButton = () => {
  const commands = usePlayerCommands()
  const subtitle = usePlayerStore((s) => s.subtitleSettings)
  const subtitleSource = usePlayerStore((s) => s.subtitleSource)
  const aiGen = usePlayerStore((s) => s.aiGen)
  const update = usePlayerStore((s) => s.updateSubtitleSettings)
  const generating = aiGen !== null && (aiGen.phase === 'burst' || aiGen.behind)

  const status = aiGen
    ? aiGenLabel(aiGen)
    : subtitleSource
      ? subtitle.visible
        ? '开'
        : '关'
      : '无'

  return (
    <FeatureSplitButton
      glyph="字"
      label="字幕"
      // With nothing mounted there is nothing to toggle: the main half opens
      // the panel instead, which is where a subtitle can be loaded.
      on={Boolean(subtitleSource) && subtitle.visible}
      onToggle={subtitleSource ? () => commands.toggleSubtitles() : undefined}
      busy={generating}
      toggleLabel={
        subtitleSource
          ? subtitle.visible
            ? '隐藏字幕 (S)'
            : '显示字幕 (S)'
          : '选择字幕'
      }
      status={status}
      panelKicker="SUBTITLE"
      panelTitle="字幕"
      settingsSection="subtitle"
    >
      {() => (
        <>
          <SubtitleSourcePicker compact />
          <QuickDivider />
          <QuickRow label="显示字幕" hint="快捷键 S">
            <InkSwitch
              checked={subtitle.visible}
              onChange={() => commands.toggleSubtitles()}
              label="显示字幕"
            />
          </QuickRow>
          <InkLabeledSlider
            zh="字号"
            display={`${subtitle.fontSize}px`}
            min={16}
            max={64}
            step={2}
            value={subtitle.fontSize}
            defaultValue={DEFAULT_SUBTITLE.fontSize}
            onChange={(value) => update({ fontSize: value })}
          />
          <InkLabeledSlider
            zh="时轴偏移"
            en="快捷键 , / ."
            display={`${subtitle.offset >= 0 ? '+' : ''}${subtitle.offset}ms`}
            min={-10000}
            max={10000}
            step={100}
            value={subtitle.offset}
            defaultValue={DEFAULT_SUBTITLE.offset}
            centerTick
            onChange={(value) => update({ offset: value })}
          />
        </>
      )}
    </FeatureSplitButton>
  )
}

// ---------------------------------------------------------------------------

const SCALE_LABEL: Record<string, string> = {
  x2: '2×',
  x4: '4×',
  x8: '8×',
  x16: '16×',
  x32: '32×',
  '720p': '720p',
  '1080p': '1080p',
  '2k': '2K',
  '4k': '4K',
  native: '原生',
}

export const UpscaleQuickButton = () => {
  const commands = usePlayerCommands()
  const upscale = usePlayerStore((s) => s.upscale)
  const upscaleStatus = usePlayerStore((s) => s.upscaleStatus)
  const upscaleError = usePlayerStore((s) => s.upscaleError)
  const interpolationStatus = usePlayerStore((s) => s.interpolationStatus)
  const compareRatio = usePlayerStore((s) => s.compareRatio)
  const isHdr = usePlayerStore((s) => s.isHdr)
  const showPerformanceHud = usePlayerStore(
    (s) => s.playbackSettings.showPerformanceHud
  )
  const update = usePlayerStore((s) => s.updateUpscale)
  const updatePlayback = usePlayerStore((s) => s.updatePlaybackSettings)
  const setCompareRatio = usePlayerStore((s) => s.setCompareRatio)
  const fi = upscale.frameInterpolation

  const running = upscaleStatus === 'active'
  const anyOn = upscale.enabled || fi.enabled
  const fiTag =
    fi.mode === 'multiplier' ? `${fi.multiplier}×` : `${fi.targetFps}`
  const status = !anyOn
    ? '关'
    : upscaleStatus === 'initializing'
      ? '启动中'
      : upscaleStatus === 'error'
        ? '出错'
        : upscale.enabled && fi.enabled
          ? `${SCALE_LABEL[upscale.targetResolution]} · 补帧 ${fiTag}`
          : upscale.enabled
            ? SCALE_LABEL[upscale.targetResolution]
            : `补帧 ${fiTag}`

  return (
    <FeatureSplitButton
      glyph="超"
      label="画质"
      on={anyOn}
      onToggle={() => commands.toggleUpscale()}
      toggleLabel={upscale.enabled ? '关闭超分 (U)' : '开启超分 (U)'}
      status={status}
      panelKicker="ENHANCE · CUDA"
      panelTitle="画质增强"
      settingsSection="upscale"
    >
      {() => (
        <>
          <QuickRow
            label="超分辨率"
            hint={
              upscaleStatus === 'error'
                ? (upscaleError ?? '出错')
                : running && upscale.enabled
                  ? 'CUDA / TensorRT 运行中 · 快捷键 U'
                  : isHdr
                    ? '支持 HDR10 P016 硬解超分 · 快捷键 U'
                    : '快捷键 U'
            }
          >
            <InkSwitch
              checked={upscale.enabled}
              onChange={() => commands.toggleUpscale()}
              label="超分辨率"
            />
          </QuickRow>
          <Box>
            <Typography
              sx={{ fontSize: 12, fontWeight: 700, color: PAPER, mb: '6px' }}
            >
              性能档位
            </Typography>
            <InkToggleGroup
              options={QUALITY_OPTIONS}
              value={upscale.performanceTier}
              onChange={(v) => update({ enabled: true, performanceTier: v })}
              columns={4}
            />
          </Box>
          <Box>
            <Typography
              sx={{ fontSize: 12, fontWeight: 700, color: PAPER, mb: '6px' }}
            >
              目标分辨率
            </Typography>
            <InkToggleGroup
              options={QUICK_SCALES}
              value={upscale.targetResolution}
              onChange={(v) => update({ enabled: true, targetResolution: v })}
              columns={3}
            />
          </Box>
          <QuickDivider />
          <QuickRow
            label="补帧 (RIFE)"
            hint={
              interpolationStatus === 'fallback'
                ? upscale.enabled
                  ? 'RIFE 模型未就绪，仍可使用超分'
                  : 'RIFE 模型未就绪，补帧未生效'
                : fi.mode === 'targetFps'
                  ? `目标 ${fi.targetFps} fps · 自动匹配补帧倍率`
                  : '可独立开启或与超分串联'
            }
          >
            <InkSwitch
              checked={fi.enabled}
              onChange={(checked) =>
                update({ frameInterpolation: { enabled: checked } })
              }
              label="补帧"
            />
          </QuickRow>
          {fi.enabled && fi.mode === 'multiplier' && (
            <InkToggleGroup
              options={MULTIPLIERS}
              value={fi.multiplier}
              onChange={(v) =>
                update({
                  frameInterpolation: { enabled: true, multiplier: v },
                })
              }
              columns={3}
            />
          )}
          {fi.enabled && fi.mode === 'targetFps' && (
            <InkToggleGroup
              options={TARGET_FPS_QUICK}
              value={fi.targetFps}
              onChange={(v) =>
                update({
                  frameInterpolation: { enabled: true, targetFps: v },
                })
              }
              columns={4}
            />
          )}
          <QuickDivider />
          <QuickRow label="A / B 对比" hint="左增强 右原片 · 快捷键 C">
            <InkSwitch
              checked={compareRatio !== null}
              disabled={!upscale.enabled || !running}
              onChange={(checked) => setCompareRatio(checked ? 0.5 : null)}
              label="A/B 对比"
            />
          </QuickRow>
          <QuickRow
            label="性能 HUD"
            hint="右上角显示 CUDA / TensorRT 帧率与显存"
          >
            <InkSwitch
              checked={showPerformanceHud}
              onChange={(checked) =>
                updatePlayback({ showPerformanceHud: checked })
              }
              label="性能 HUD"
            />
          </QuickRow>
          {(running || (fi.enabled && interpolationStatus === 'fallback')) && (
            <Typography
              sx={{
                fontFamily: MONO,
                fontSize: 10,
                fontWeight: 700,
                color:
                  interpolationStatus === 'fallback' ? GOLD : alpha(GREEN, 0.9),
              }}
            >
              {interpolationStatus === 'fallback'
                ? upscale.enabled
                  ? '补帧不可用 · 仅超分'
                  : '补帧不可用 · 原画播放'
                : upscale.enabled && fi.enabled
                  ? 'CUDA 超分 + RIFE 补帧运行中'
                  : fi.enabled
                    ? 'RIFE 零拷贝补帧运行中'
                    : 'CUDA 超分运行中'}
            </Typography>
          )}
          {upscaleStatus === 'error' && upscaleError && (
            <Typography
              sx={{ fontSize: 11, fontWeight: 700, color: VERMILION }}
            >
              {upscaleError}
            </Typography>
          )}
        </>
      )}
    </FeatureSplitButton>
  )
}
