import type { PointerEvent } from 'react'
import { useRef } from 'react'
import { CompareIcon } from '@/components/Icons'

export interface CompareOverlayProps {
  enabled: boolean
  splitRatio: number
  onRatioChange: (ratio: number) => void
  onDragStateChange?: (dragging: boolean) => void
}

const clampRatio = (value: number): number =>
  Math.min(0.98, Math.max(0.02, value))

/**
 * Sharp Ink A/B Compare Divider matching `app/player/src/ui/CompareDivider.tsx`.
 * Convention: LEFT = 原画 ORIGINAL, RIGHT = CUDA 增强 ENHANCED.
 */
export const CompareOverlay = ({
  enabled,
  splitRatio,
  onRatioChange,
  onDragStateChange,
}: CompareOverlayProps) => {
  const overlayRef = useRef<HTMLDivElement | null>(null)
  const draggingRef = useRef(false)

  if (!enabled) return null

  const ratio = clampRatio(Number.isFinite(splitRatio) ? splitRatio : 0.5)

  const updateFromClientX = (clientX: number) => {
    const el = overlayRef.current
    if (!el) return
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return
    onRatioChange(clampRatio((clientX - rect.left) / rect.width))
  }

  const handlePointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.stopPropagation()
    event.preventDefault()
    draggingRef.current = true
    onDragStateChange?.(true)
    event.currentTarget.setPointerCapture(event.pointerId)
    updateFromClientX(event.clientX)
  }

  const handlePointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current) return
    event.stopPropagation()
    updateFromClientX(event.clientX)
  }

  const endDrag = (event: PointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current) return
    draggingRef.current = false
    onDragStateChange?.(false)
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId)
    }
  }

  return (
    <div
      ref={overlayRef}
      className="ink-compare-overlay"
      data-testid="compare-overlay"
    >
      <div className="ink-compare-anchor" style={{ left: `${ratio * 100}%` }}>
        <div
          className="ink-compare-hit-strip"
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
          onClick={(e) => e.stopPropagation()}
          onDoubleClick={(e) => {
            e.stopPropagation()
            onRatioChange(0.5)
          }}
        />
        <div className="ink-compare-line" />
        <div
          role="slider"
          tabIndex={0}
          className="ink-compare-grip"
          data-testid="compare-grip"
          title="拖动对比分割线 · 双击重置 50%"
          aria-label="A/B 对比分割线"
          aria-valuemin={2}
          aria-valuemax={98}
          aria-valuenow={Math.round(ratio * 100)}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
          onClick={(e) => e.stopPropagation()}
          onDoubleClick={(e) => {
            e.stopPropagation()
            onRatioChange(0.5)
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowLeft') {
              e.preventDefault()
              e.stopPropagation()
              onRatioChange(clampRatio(ratio - 0.02))
            } else if (e.key === 'ArrowRight') {
              e.preventDefault()
              e.stopPropagation()
              onRatioChange(clampRatio(ratio + 0.02))
            }
          }}
        >
          <CompareIcon size={14} />
        </div>

        {ratio >= 0.14 && (
          <span className="ink-compare-tag is-left">原画 / ORIGINAL</span>
        )}
        {ratio <= 0.86 && (
          <span className="ink-compare-tag is-right">CUDA 增强 / ENHANCED</span>
        )}
      </div>
    </div>
  )
}
