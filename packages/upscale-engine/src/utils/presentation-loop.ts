export type PresentationModeKind = 'rvfc' | 'raf'

export interface PresentationLoopState {
  destroyed: boolean
  presentationMode: PresentationModeKind
  hasInterpolator: boolean
  videoPaused: boolean
  videoEnded: boolean
  hasUnpresentedFrame: boolean
  hasPendingInterpolatedWork: boolean
}

/**
 * Keep the rAF presentation loop spinning only while playback is active or
 * processed/interpolated work still needs to be presented. When paused with an
 * empty queue and up-to-date canvas, let rAF rest until play/seek/new frames.
 */
export const shouldContinuePresentationLoop = (
  state: PresentationLoopState
): boolean => {
  if (state.destroyed) return false
  if (state.presentationMode !== 'raf' && !state.hasInterpolator) return false
  if (state.hasUnpresentedFrame || state.hasPendingInterpolatedWork) return true
  return !state.videoPaused && !state.videoEnded
}
