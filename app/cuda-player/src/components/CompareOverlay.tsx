import type { PointerEvent } from 'react'
import { useRef } from 'react'
import { SplitGripIcon } from '@/components/Icons'

export interface CompareOverlayProps {
  enabled: boolean
  splitRatio: number
  onRatioChange: (ratio: number) => void
  onDragStateChange?: (dragging: boolean) => void
}

const clampRatio = (value: number): number =>
  Math.min(0.98, Math.max(0.02, value))

/**
 * Interactive A/B split handle overlaid transparently over the native GPU's 2px line.
 * Convention: LEFT = Original, RIGHT = CUDA/AI Enhanced.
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
    <div ref={overlayRef} className="compare-overlay">
      <div
        className="compare-divider-anchor"
        style={{ left: `${ratio * 100}%` }}
      >
        <div
          className="compare-hit-strip"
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

        <div
          role="slider"
          tabIndex={0}
          className="compare-grip"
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
              e.stopPropagation()
              e.preventDefault()
              onRatioChange(clampRatio(ratio - 0.02))
            } else if (e.key === 'ArrowRight') {
              e.stopPropagation()
              e.preventDefault()
              onRatioChange(clampRatio(ratio + 0.02))
            }
          }}
        >
          <SplitGripIcon size={14} />
        </div>

        {ratio >= 0.14 && (
          <span className="compare-badge is-left">原画 / ORIGINAL</span>
        )}
        {ratio <= 0.86 && (
          <span className="compare-badge is-right">CUDA 增强 / ENHANCED</span>
        )}
      </div>
    </div>
  )
}
