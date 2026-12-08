import type { SVGProps } from 'react'

type IconProps = SVGProps<SVGSVGElement> & {
  size?: number
}

const baseProps = (size = 16, strokeWidth = 2): SVGProps<SVGSVGElement> => ({
  width: size,
  height: size,
  viewBox: '0 0 24 24',
  fill: 'none',
  stroke: 'currentColor',
  strokeWidth,
  strokeLinecap: 'square',
  strokeLinejoin: 'miter',
  'aria-hidden': true,
})

/** Signature 弹幕プレイヤー Ink LogoMark: PAPER tile + INK play wedge + 2 danmaku trails */
export const LogoMark = ({ size = 26 }: { size?: number }) => (
  <span className="ink-logo-mark" style={{ width: size, height: size }}>
    <svg
      width={size}
      height={size}
      viewBox="0 0 48 48"
      fill="none"
      role="img"
      aria-label="弹幕播放器"
    >
      <path
        d="M21 15.2 L36.4 24 L21 32.8 Z"
        fill="#0a0a0c"
        fillOpacity="0.94"
      />
      <rect
        x="9"
        y="17.4"
        width="8.5"
        height="3.6"
        fill="#0a0a0c"
        opacity="0.82"
      />
      <rect
        x="11.5"
        y="27"
        width="6"
        height="3.6"
        fill="#0a0a0c"
        opacity="0.52"
      />
    </svg>
  </span>
)

export const SparkleIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="currentColor"
    aria-hidden="true"
    {...rest}
  >
    <path d="M12 0L14.8 9.2L24 12L14.8 14.8L12 24L9.2 14.8L0 12L9.2 9.2Z" />
  </svg>
)

export const PlayIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} fill="currentColor" stroke="none" {...rest}>
    <path d="M7 4.5 20 12 7 19.5Z" />
  </svg>
)

export const PauseIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size, 3)} {...rest}>
    <path d="M8 5v14M16 5v14" />
  </svg>
)

export const VolumeHighIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M4 9h4l5-4v14l-5-4H4Z" />
    <path d="M16.5 8.5a5 5 0 0 1 0 7" />
    <path d="M19 6a8.5 8.5 0 0 1 0 12" />
  </svg>
)

export const VolumeMuteIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M4 9h4l5-4v14l-5-4H4Z" />
    <path d="m16 9 5 5M21 9l-5 5" />
  </svg>
)

export const CompareIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M12 3v18M8 7H4v10h4M16 7h4v10h-4" />
  </svg>
)

export const SplitGripIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="m9 8-4 4 4 4" />
    <path d="m15 8 4 4-4 4" />
  </svg>
)

export const DanmakuIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <rect x="3" y="5" width="18" height="14" />
    <path d="M7 9.5h7" />
    <path d="M10 14.5h7" />
  </svg>
)

export const TelemetryIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M3 12h4l2.5-6 4 12 2.5-6H21" />
  </svg>
)

export const CameraIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M4 7h3l2-2h6l2 2h3v12H4Z" />
    <circle cx="12" cy="13" r="3" />
  </svg>
)

export const FullscreenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" />
  </svg>
)

export const ExitFullscreenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" />
  </svg>
)

export const MinimizeIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M5 12h14" />
  </svg>
)

export const MaximizeIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <rect x="5" y="5" width="14" height="14" />
  </svg>
)

export const CloseIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M5 5l14 14M19 5L5 19" />
  </svg>
)

export const ChevronUpIcon = ({ size = 10, ...rest }: IconProps) => (
  <svg {...baseProps(size, 2.5)} {...rest}>
    <path d="M5 15l7-7 7 7" />
  </svg>
)

export const FolderOpenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M3 6h6l2 2h10v11H3Z" />
  </svg>
)

export const AlertCircleIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M12 3 2 20h20Z" />
    <path d="M12 9v5M12 17h.01" />
  </svg>
)
