import type { SVGProps } from 'react'

type IconProps = SVGProps<SVGSVGElement> & {
  size?: number
}

const baseProps = (size = 16): SVGProps<SVGSVGElement> => ({
  width: size,
  height: size,
  viewBox: '0 0 24 24',
  fill: 'none',
  stroke: 'currentColor',
  strokeWidth: 2,
  strokeLinecap: 'round',
  strokeLinejoin: 'round',
  'aria-hidden': true,
})

export const PlayIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} fill="currentColor" stroke="none" {...rest}>
    <path d="M7 5.2v13.6a.8.8 0 0 0 1.24.67l10.6-6.8a.8.8 0 0 0 0-1.34L8.24 4.53A.8.8 0 0 0 7 5.2Z" />
  </svg>
)

export const PauseIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} fill="currentColor" stroke="none" {...rest}>
    <rect x="6.5" y="5" width="4" height="14" rx="1" />
    <rect x="13.5" y="5" width="4" height="14" rx="1" />
  </svg>
)

export const VolumeHighIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M11 5 6 9H3v6h3l5 4V5Z" />
    <path d="M15.5 8.5a5 5 0 0 1 0 7" />
    <path d="M18.5 5.5a9 9 0 0 1 0 13" />
  </svg>
)

export const VolumeMuteIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M11 5 6 9H3v6h3l5 4V5Z" />
    <path d="m22 9-6 6" />
    <path d="m16 9 6 6" />
  </svg>
)

export const CompareIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M12 3v18" />
    <path d="M8 7H5a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h3" />
    <path d="M16 7h3a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2h-3" />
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
    <rect x="3" y="5" width="18" height="14" rx="2" />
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
    <path d="M4 8a2 2 0 0 1 2-2h2l1.5-2h5L16 6h2a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8Z" />
    <circle cx="12" cy="13" r="3.5" />
  </svg>
)

export const FullscreenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M4 9V4h5" />
    <path d="M20 9V4h-5" />
    <path d="M4 15v5h5" />
    <path d="M20 15v5h-5" />
  </svg>
)

export const ExitFullscreenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M9 4v5H4" />
    <path d="M15 4v5h5" />
    <path d="M9 20v-5H4" />
    <path d="M15 20v-5h5" />
  </svg>
)

export const MinimizeIcon = ({ size = 14, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M5 12h14" />
  </svg>
)

export const MaximizeIcon = ({ size = 14, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <rect x="5" y="5" width="14" height="14" rx="1.5" />
  </svg>
)

export const CloseIcon = ({ size = 14, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="m6 6 12 12" />
    <path d="M18 6 6 18" />
  </svg>
)

export const FolderOpenIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z" />
  </svg>
)

export const SparkleIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} fill="currentColor" stroke="none" {...rest}>
    <path d="M12 2 14.3 9.7 22 12 14.3 14.3 12 22 9.7 14.3 2 12 9.7 9.7 12 2Z" />
  </svg>
)

export const CheckCircleIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <circle cx="12" cy="12" r="9" />
    <path d="m8.5 12.5 2.5 2.5 4.5-5" />
  </svg>
)

export const AlertCircleIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 8v4.5" />
    <path d="M12 16h.01" />
  </svg>
)

export const CpuChipIcon = ({ size = 16, ...rest }: IconProps) => (
  <svg {...baseProps(size)} {...rest}>
    <rect x="6" y="6" width="12" height="12" rx="2" />
    <rect x="9.5" y="9.5" width="5" height="5" rx="0.5" />
    <path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4" />
  </svg>
)
