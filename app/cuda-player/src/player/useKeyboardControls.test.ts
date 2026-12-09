import { beforeEach, describe, expect, it, vi } from 'vitest'
import { usePlayerStore } from '@/store/playerStore'
import { handleGlobalEscape } from './useKeyboardControls'

describe('handleGlobalEscape overlay & mode precedence', () => {
  const toggleMiniPlayer = vi.fn(async () => undefined)
  const toggleFullscreen = vi.fn()

  beforeEach(() => {
    toggleMiniPlayer.mockReset()
    toggleFullscreen.mockReset()
    usePlayerStore.setState({
      danmakuDialogOpen: false,
      playlistOpen: false,
      settingsOpen: false,
      miniPlayer: false,
      playback: {
        ...usePlayerStore.getState().playback,
        fullscreen: false,
      },
    })
  })

  it('closes overlays topmost-first when focus escaped MuiModal-root', () => {
    usePlayerStore.setState({
      danmakuDialogOpen: true,
      playlistOpen: true,
      settingsOpen: true,
      miniPlayer: true,
      playback: { ...usePlayerStore.getState().playback, fullscreen: true },
    })

    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, false)
    ).toBe(true)
    expect(usePlayerStore.getState().danmakuDialogOpen).toBe(false)
    expect(usePlayerStore.getState().playlistOpen).toBe(true)
    expect(usePlayerStore.getState().settingsOpen).toBe(true)
    expect(toggleMiniPlayer).not.toHaveBeenCalled()
    expect(toggleFullscreen).not.toHaveBeenCalled()

    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, false)
    ).toBe(true)
    expect(usePlayerStore.getState().playlistOpen).toBe(false)
    expect(usePlayerStore.getState().settingsOpen).toBe(true)

    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, false)
    ).toBe(true)
    expect(usePlayerStore.getState().settingsOpen).toBe(false)
    expect(toggleMiniPlayer).not.toHaveBeenCalled()
  })

  it('yields Escape when an inner MUI Popover or Menu is still open', () => {
    usePlayerStore.setState({ settingsOpen: true })
    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, true)
    ).toBe(false)
    expect(usePlayerStore.getState().settingsOpen).toBe(true)
  })

  it('exits miniPlayer then fullscreen once no overlay is open', () => {
    usePlayerStore.setState({
      miniPlayer: true,
      playback: { ...usePlayerStore.getState().playback, fullscreen: true },
    })
    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, false)
    ).toBe(true)
    expect(toggleMiniPlayer).toHaveBeenCalledTimes(1)
    expect(toggleFullscreen).not.toHaveBeenCalled()

    usePlayerStore.setState({ miniPlayer: false })
    expect(
      handleGlobalEscape({ toggleMiniPlayer, toggleFullscreen }, false)
    ).toBe(true)
    expect(toggleFullscreen).toHaveBeenCalledTimes(1)
  })
})
