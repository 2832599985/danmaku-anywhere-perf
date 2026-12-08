import { describe, expect, it } from 'vitest'
import { shouldContinuePresentationLoop } from './presentation-loop'

const base = {
  destroyed: false,
  presentationMode: 'raf' as const,
  hasInterpolator: false,
  videoPaused: false,
  videoEnded: false,
  hasUnpresentedFrame: false,
  hasPendingInterpolatedWork: false,
}

describe('shouldContinuePresentationLoop', () => {
  it('continues during active playback', () => {
    expect(shouldContinuePresentationLoop(base)).toBe(true)
  })

  it('sleeps when paused with nothing pending', () => {
    expect(
      shouldContinuePresentationLoop({
        ...base,
        videoPaused: true,
      })
    ).toBe(false)
    expect(
      shouldContinuePresentationLoop({
        ...base,
        videoEnded: true,
      })
    ).toBe(false)
  })

  it('stays awake while paused if an unpresented or interpolated frame remains', () => {
    expect(
      shouldContinuePresentationLoop({
        ...base,
        videoPaused: true,
        hasUnpresentedFrame: true,
      })
    ).toBe(true)
    expect(
      shouldContinuePresentationLoop({
        ...base,
        videoPaused: true,
        hasInterpolator: true,
        hasPendingInterpolatedWork: true,
      })
    ).toBe(true)
  })

  it('stops when destroyed or using rvfc without interpolation', () => {
    expect(
      shouldContinuePresentationLoop({
        ...base,
        destroyed: true,
        hasUnpresentedFrame: true,
      })
    ).toBe(false)
    expect(
      shouldContinuePresentationLoop({
        ...base,
        presentationMode: 'rvfc',
        hasInterpolator: false,
      })
    ).toBe(false)
  })
})
