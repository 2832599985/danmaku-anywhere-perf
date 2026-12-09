import { alpha, Box } from '@mui/material'
import type { ReactNode } from 'react'
import type { Platform } from '@/platform'
import { usePlayerCommands } from '@/player/commands'
import { usePlayerStore } from '@/store/playerStore'
import {
  GOLD,
  INK,
  INK_FOCUS_SX,
  LINE_STRONG,
  LINE_SUBTLE,
  MONO,
  MOTION_PANEL,
  PAPER,
  SANS,
  STAGE_Z,
  VERMILION,
} from '@/theme/theme'
import { CloseIcon, MaximizeIcon, MinimizeIcon, PlayIcon } from './icons'

interface TopBarProps {
  /** When false, the bar fades and slides up out of view. */
  visible: boolean
  /** Window chrome lives here now — the native title bar is disabled. */
  platform: Platform
}

/** Marks an element as a native-window drag handle (undecorated Tauri window). */
const dragProps = (disabled: boolean, deep = false) => ({
  'data-tauri-drag-region': disabled ? 'false' : deep ? 'deep' : 'true',
})

const noDragProps = { 'data-tauri-drag-region': 'false' } as const

/** Shared style for the right-hand text buttons (full-height, hard-cut hover). */
const barButtonSx = {
  appearance: 'none',
  border: 0,
  borderLeft: LINE_SUBTLE,
  background: 'transparent',
  color: alpha(PAPER, 0.8),
  fontFamily: SANS,
  fontSize: 13,
  fontWeight: 700,
  padding: '0 14px',
  height: '100%',
  cursor: 'pointer',
  whiteSpace: 'nowrap',
  flexShrink: 0,
  display: 'flex',
  alignItems: 'center',
  transition: 'background-color 0ms, color 0ms',
  '&:hover': { background: PAPER, color: INK },
  ...INK_FOCUS_SX,
  '@media (max-width: 960px)': { padding: '0 10px' },
} as const

/** Outlined mono badge (HDR10 / 弾 N). */
const Badge = ({
  color,
  title,
  children,
}: {
  color: string
  title?: string
  children: ReactNode
}) => (
  <Box
    component="span"
    title={title}
    sx={{
      border: `2px solid ${color}`,
      color,
      fontFamily: MONO,
      fontSize: 10,
      fontWeight: 700,
      padding: '1px 5px',
      letterSpacing: '0.1em',
      whiteSpace: 'nowrap',
      flexShrink: 0,
      lineHeight: 1.4,
    }}
  >
    {children}
  </Box>
)

export const TopBar = ({ visible, platform }: TopBarProps) => {
  const commands = usePlayerCommands()
  const media = usePlayerStore((s) => s.media)
  const fullscreen = usePlayerStore((s) => s.playback.fullscreen)
  const danmakuSource = usePlayerStore((s) => s.danmakuSource)
  const isHdr = usePlayerStore((s) => s.isHdr)
  const hdrTransfer = usePlayerStore((s) => s.hdrTransfer)
  const playlist = usePlayerStore((s) => s.playlist)
  const setDanmakuDialogOpen = usePlayerStore((s) => s.setDanmakuDialogOpen)
  const openSettingsAt = usePlayerStore((s) => s.openSettingsAt)
  const playlistOpen = usePlayerStore((s) => s.playlistOpen)
  const danmakuDialogOpen = usePlayerStore((s) => s.danmakuDialogOpen)
  const settingsOpen = usePlayerStore((s) => s.settingsOpen)
  const settingsSection = usePlayerStore((s) => s.settingsSection)

  // A 3px vermilion rule under the button whose panel is currently open. The
  // inset shadow never changes the bar's height, so nothing reflows.
  const actions = [
    {
      glyph: '開',
      label: '打开',
      onClick: () => void commands.openVideo(),
      active: false,
    },
    {
      glyph: '弾',
      label: '弹幕源',
      onClick: () => setDanmakuDialogOpen(true),
      active: danmakuDialogOpen,
    },
    {
      glyph: '列',
      label: `列表${playlist.length > 1 ? ` · ${playlist.length}` : ''}`,
      onClick: () => commands.togglePlaylist(),
      active: playlistOpen,
    },
    {
      glyph: '超',
      label: '增强',
      onClick: () => openSettingsAt('upscale'),
      active: settingsOpen && settingsSection === 'upscale',
    },
    {
      glyph: '設',
      label: '设置',
      onClick: () => openSettingsAt('playback'),
      active: settingsOpen && settingsSection !== 'upscale',
    },
  ]

  const chrome = [
    {
      id: 'minimize',
      icon: MinimizeIcon,
      label: '最小化 / Minimize',
      onClick: () => platform.minimizeWindow(),
      danger: false,
    },
    {
      id: 'maximize',
      icon: MaximizeIcon,
      label: '最大化 / Maximize',
      onClick: () => platform.toggleMaximizeWindow(),
      danger: false,
    },
    {
      id: 'close',
      icon: CloseIcon,
      label: '关闭 / Close',
      onClick: () => platform.closeWindow(),
      danger: true,
    },
  ]

  return (
    <Box
      {...dragProps(fullscreen)}
      onDoubleClick={(e) => e.stopPropagation()}
      sx={{
        position: 'absolute',
        top: 0,
        left: 0,
        right: 0,
        zIndex: STAGE_Z.TOP_BAR,
        height: 48,
        background: INK,
        borderBottom: LINE_STRONG,
        display: 'flex',
        alignItems: 'center',
        paddingLeft: '12px',
        opacity: visible ? 1 : 0,
        transform: visible ? 'translateY(0)' : 'translateY(-48px)',
        transition: `opacity ${MOTION_PANEL}, transform ${MOTION_PANEL}`,
        pointerEvents: visible ? 'auto' : 'none',
      }}
    >
      {/* Left: mark + wordmark + file + badges. Only the file name may shrink. */}
      <Box
        {...dragProps(fullscreen, true)}
        sx={{
          display: 'flex',
          alignItems: 'center',
          gap: '10px',
          minWidth: 0,
          flex: '0 1 auto',
        }}
      >
        <Box
          sx={{
            width: 26,
            height: 26,
            background: PAPER,
            color: INK,
            fontSize: 12,
            fontWeight: 900,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <PlayIcon size={14} strokeWidth={2.5} />
        </Box>
        <Box
          component="span"
          sx={{
            fontSize: 14,
            fontWeight: 900,
            color: PAPER,
            letterSpacing: '0.06em',
            whiteSpace: 'nowrap',
            flexShrink: 0,
          }}
        >
          弾幕プレイヤー
        </Box>
        <Box
          component="span"
          sx={{
            background: VERMILION,
            color: PAPER,
            fontFamily: MONO,
            fontSize: 10,
            fontWeight: 900,
            padding: '1px 6px',
            letterSpacing: '0.12em',
            transform: 'rotate(-2.5deg)',
            flexShrink: 0,
            lineHeight: 1.4,
          }}
        >
          CUDA
        </Box>

        {media?.name && (
          <>
            <Box
              sx={{
                // '1px' not 1 — MUI reads bare 0..1 numbers as percentages.
                width: '1px',
                height: 18,
                background: alpha(PAPER, 0.25),
                flexShrink: 0,
              }}
            />
            <Box
              component="span"
              title={media.name}
              sx={{
                fontFamily: MONO,
                fontSize: 12,
                color: alpha(PAPER, 0.62),
                flex: '1 1 0',
                overflow: 'hidden',
                textOverflow: 'ellipsis',
                whiteSpace: 'nowrap',
                minWidth: 0,
              }}
            >
              {media.name}
            </Box>
          </>
        )}

        {isHdr && (
          <Badge
            color={GOLD}
            title="HDR 片源 · 需 Windows HDR 模式与 HDR 显示器方可完整呈现"
          >
            {hdrTransfer === 'hlg' ? 'HLG' : 'HDR10'}
          </Badge>
        )}
        {danmakuSource && (
          <Badge color={VERMILION} title={danmakuSource.label}>
            弾 {danmakuSource.count.toLocaleString()}
          </Badge>
        )}
      </Box>

      {/* elastic drag strip between the two clusters */}
      <Box
        {...dragProps(fullscreen)}
        sx={{ flex: '1 1 auto', minWidth: 12, height: '100%' }}
      />

      {/* Right: actions + window chrome, never squeezed */}
      <Box
        {...noDragProps}
        sx={{
          display: 'flex',
          alignItems: 'stretch',
          height: '100%',
          flexShrink: 0,
        }}
      >
        {actions.map((a) => (
          <Box
            key={a.label}
            component="button"
            type="button"
            {...noDragProps}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={a.onClick}
            aria-label={`${a.glyph} ${a.label}`}
            sx={{
              ...barButtonSx,
              gap: '6px',
              ...(a.active && {
                boxShadow: `inset 0 -3px 0 ${VERMILION}`,
                color: PAPER,
              }),
            }}
          >
            <Box component="span" sx={{ opacity: 0.7, pointerEvents: 'none' }}>
              {a.glyph}
            </Box>
            {a.label}
          </Box>
        ))}

        {platform.isTauri &&
          chrome.map((c) => (
            <Box
              key={c.id}
              component="button"
              type="button"
              {...noDragProps}
              onMouseDown={(e) => e.stopPropagation()}
              aria-label={c.label}
              onClick={c.onClick}
              sx={{
                ...barButtonSx,
                color: alpha(PAPER, 0.75),
                width: 46,
                padding: 0,
                justifyContent: 'center',
                '& svg': { pointerEvents: 'none' },
                ...(c.danger && {
                  '&:hover': { background: VERMILION, color: PAPER },
                }),
              }}
            >
              <c.icon size={16} />
            </Box>
          ))}
      </Box>
    </Box>
  )
}
