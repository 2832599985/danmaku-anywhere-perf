import { Box, Typography } from '@mui/material'
import { type PointerEvent, useEffect, useRef, useState } from 'react'
import { usePlayerStore } from '@/store/playerStore'
import {
  hardShadow,
  INK,
  LINE_STRONG,
  MONO,
  PAPER,
  STAGE_Z,
  VERMILION,
} from '@/theme/theme'
import { CompareIcon } from './icons'

const clamp = (n: number) => Math.min(0.98, Math.max(0.02, n))

const getPictureSpan = (
  stageWidth: number,
  stageHeight: number,
  videoWidth: number,
  videoHeight: number
) => {
  if (
    stageWidth > 0 &&
    stageHeight > 0 &&
    videoWidth > 0 &&
    videoHeight > 0 &&
    stageWidth / stageHeight > videoWidth / videoHeight
  ) {
    const picWidth = (stageHeight * videoWidth) / videoHeight
    return { left: (stageWidth - picWidth) / 2, width: picWidth }
  }
  return { left: 0, width: stageWidth }
}

/**
 * A/B compare handle: the CUDA/D3D11 pipeline splits along `compareRatio` in
 * picture-space coordinates, so align the visible divider and drag range with
 * the active `contain` video span rather than raw pillarboxed stage edges.
 */
export const CompareDivider = () => {
  const ratio = usePlayerStore((s) => s.compareRatio)
  const setRatio = usePlayerStore((s) => s.setCompareRatio)
  const videoWidth = usePlayerStore((s) => s.playback.videoWidth)
  const videoHeight = usePlayerStore((s) => s.playback.videoHeight)
  const rootRef = useRef<HTMLDivElement>(null)
  const [stageSize, setStageSize] = useState({ width: 0, height: 0 })

  const active = ratio !== null
  useEffect(() => {
    if (!active) return
    const stage =
      rootRef.current?.closest('[data-player-stage]') ??
      rootRef.current?.parentElement
    if (!stage) return
    const measure = () => {
      const rect = stage.getBoundingClientRect()
      setStageSize({ width: rect.width, height: rect.height })
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(stage)
    return () => observer.disconnect()
  }, [active])

  if (ratio === null) return null

  const pictureSpan = getPictureSpan(
    stageSize.width,
    stageSize.height,
    videoWidth,
    videoHeight
  )
  const dividerLeft =
    pictureSpan.width > 0
      ? `${pictureSpan.left + ratio * pictureSpan.width}px`
      : `${ratio * 100}%`

  const drag = (event: PointerEvent<HTMLDivElement>) => {
    const stage = event.currentTarget.closest('[data-player-stage]')
    const rect = (
      stage ?? event.currentTarget.parentElement
    )?.getBoundingClientRect()
    if (!rect || rect.width <= 0) return
    const span = getPictureSpan(
      rect.width,
      rect.height,
      videoWidth,
      videoHeight
    )
    if (span.width <= 0) return
    setRatio(clamp((event.clientX - (rect.left + span.left)) / span.width))
  }

  return (
    <Box
      ref={rootRef}
      data-compare-divider
      sx={{
        position: 'absolute',
        top: 0,
        bottom: 0,
        left: dividerLeft,
        width: 0,
        zIndex: STAGE_Z.COMPARE,
        pointerEvents: 'none',
      }}
    >
      {/* the line */}
      <Box
        sx={{
          position: 'absolute',
          top: 0,
          bottom: 0,
          left: -1,
          width: 2,
          background: PAPER,
          boxShadow: `0 0 0 1px ${INK}`,
        }}
      />
      {/* the grip */}
      <Box
        onPointerDown={(event) => {
          event.stopPropagation()
          event.preventDefault()
          event.currentTarget.setPointerCapture(event.pointerId)
          drag(event)
        }}
        onPointerMove={(event) => {
          if (!event.currentTarget.hasPointerCapture(event.pointerId)) return
          event.stopPropagation()
          drag(event)
        }}
        onPointerUp={(event) => {
          event.stopPropagation()
          if (event.currentTarget.hasPointerCapture(event.pointerId)) {
            event.currentTarget.releasePointerCapture(event.pointerId)
          }
        }}
        onClick={(event) => event.stopPropagation()}
        onDoubleClick={(event) => {
          event.stopPropagation()
          setRatio(0.5)
        }}
        sx={{
          position: 'absolute',
          top: '50%',
          left: 0,
          transform: 'translate(-50%, -50%)',
          width: 28,
          height: 44,
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          background: INK,
          border: LINE_STRONG,
          color: PAPER,
          boxShadow: hardShadow(3),
          cursor: 'ew-resize',
          pointerEvents: 'auto',
          touchAction: 'none',
          '&:focus-visible': {
            outline: `2px solid ${VERMILION}`,
            outlineOffset: '2px',
          },
        }}
        role="slider"
        tabIndex={0}
        title="拖动对比 · 双击回中"
        aria-label="对比分割线 / Compare"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(ratio * 100)}
        onKeyDown={(event) => {
          if (event.key === 'ArrowLeft') {
            event.preventDefault()
            event.stopPropagation()
            setRatio(clamp(ratio - 0.02))
          }
          if (event.key === 'ArrowRight') {
            event.preventDefault()
            event.stopPropagation()
            setRatio(clamp(ratio + 0.02))
          }
        }}
      >
        <CompareIcon size={14} />
      </Box>
      {/* side labels — left side is enhanced (clip-path), right side is original */}
      {ratio >= 0.14 && (
        <Typography
          component="span"
          data-compare-label="enhanced"
          sx={{
            position: 'absolute',
            top: 56,
            right: 14,
            fontFamily: MONO,
            fontSize: 9,
            fontWeight: 700,
            letterSpacing: '0.18em',
            color: PAPER,
            background: INK,
            border: `1px solid ${VERMILION}`,
            padding: '2px 6px',
            whiteSpace: 'nowrap',
            pointerEvents: 'none',
          }}
        >
          增强 / ENHANCED
        </Typography>
      )}
      {ratio <= 0.86 && (
        <Typography
          component="span"
          data-compare-label="original"
          sx={{
            position: 'absolute',
            top: 56,
            left: 14,
            fontFamily: MONO,
            fontSize: 9,
            fontWeight: 700,
            letterSpacing: '0.18em',
            color: PAPER,
            background: INK,
            border: `1px solid ${PAPER}`,
            padding: '2px 6px',
            whiteSpace: 'nowrap',
            pointerEvents: 'none',
          }}
        >
          原片 / ORIGINAL
        </Typography>
      )}
    </Box>
  )
}
