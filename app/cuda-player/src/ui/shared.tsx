import { type RefObject, useCallback, useEffect, useRef } from 'react'

/** Extract a human-readable message from an unknown thrown value. */
export const errorMessage = (e: unknown): string => {
  if (e instanceof Error) return e.message
  if (typeof e === 'string') return e
  try {
    return String(e)
  } catch {
    return '未知错误 / Unknown error'
  }
}

const isFocusLostToDocument = () => {
  const el = document.activeElement
  return !el || el === document.body || el === document.documentElement
}

/**
 * Keep keyboard focus inside the active modal/drawer/popover when a focused
 * child button becomes `disabled` or unmounts (Chromium silently resets focus
 * to `document.body`, which prevents MUI Modal's Escape key handler from firing).
 */
export const usePreserveModalFocus = (
  active: boolean,
  containerRef: RefObject<HTMLElement | null>
) => {
  const activeRef = useRef(active)
  activeRef.current = active

  const restoreIfLost = useCallback(() => {
    if (!activeRef.current) return
    const target = containerRef.current
    if (!target) return
    if (isFocusLostToDocument()) {
      target.focus({ preventScroll: true })
    }
  }, [containerRef])

  useEffect(() => {
    if (!active) return
    const target = containerRef.current
    if (!target || typeof MutationObserver === 'undefined') return
    const observer = new MutationObserver(() => {
      restoreIfLost()
    })
    observer.observe(target, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['disabled'],
    })
    return () => observer.disconnect()
  }, [active, containerRef, restoreIfLost])

  return useCallback(() => {
    if (!activeRef.current) return
    queueMicrotask(restoreIfLost)
  }, [restoreIfLost])
}
