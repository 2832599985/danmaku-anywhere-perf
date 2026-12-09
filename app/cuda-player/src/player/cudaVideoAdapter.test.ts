import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { INITIAL_PLAYBACK_STATE, type PlaybackStateSnapshot } from '@/types/ipc'

const {
  engineOpenMock,
  engineCloseMock,
  enginePlayMock,
  enginePauseMock,
  engineSeekMock,
  engineSetVolumeMock,
  engineSetMutedMock,
  engineSetRateMock,
  engineGetStateMock,
  listenHandlers,
} = vi.hoisted(() => ({
  engineOpenMock: vi.fn(),
  engineCloseMock: vi.fn(),
  enginePlayMock: vi.fn(),
  enginePauseMock: vi.fn(),
  engineSeekMock: vi.fn(),
  engineSetVolumeMock: vi.fn(),
  engineSetMutedMock: vi.fn(),
  engineSetRateMock: vi.fn(),
  engineGetStateMock: vi.fn(),
  listenHandlers: new Set<(snap: PlaybackStateSnapshot) => void>(),
}))

vi.mock('@/lib/tauriIpc', () => ({
  isTauriRuntime: () => true,
  engineOpen: (...args: unknown[]) => engineOpenMock(...args),
  engineClose: () => engineCloseMock(),
  enginePlay: () => enginePlayMock(),
  enginePause: () => enginePauseMock(),
  engineSeek: (...args: unknown[]) => engineSeekMock(...args),
  engineSetVolume: (...args: unknown[]) => engineSetVolumeMock(...args),
  engineSetMuted: (...args: unknown[]) => engineSetMutedMock(...args),
  engineSetRate: (...args: unknown[]) => engineSetRateMock(...args),
  engineGetState: () => engineGetStateMock(),
  listenPlaybackState: (cb: (snap: PlaybackStateSnapshot) => void) => {
    listenHandlers.add(cb)
    return () => listenHandlers.delete(cb)
  },
}))

import { CudaVideoAdapter } from './cudaVideoAdapter'

function emitSnap(patch: Partial<PlaybackStateSnapshot>): void {
  const snap: PlaybackStateSnapshot = {
    ...INITIAL_PLAYBACK_STATE,
    ...patch,
  }
  for (const h of listenHandlers) h(snap)
}

describe('CudaVideoAdapter', () => {
  beforeEach(() => {
    listenHandlers.clear()
    engineOpenMock.mockReset()
    engineCloseMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    enginePlayMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    enginePauseMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    engineSeekMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    engineSetVolumeMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    engineSetMutedMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    engineSetRateMock.mockReset().mockResolvedValue(INITIAL_PLAYBACK_STATE)
    engineGetStateMock.mockReset()
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('preserves boot --muted and awaits audio sync before engineOpen', async () => {
    const order: string[] = []
    engineGetStateMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      muted: true,
      volume: 1,
    })
    engineSetVolumeMock.mockImplementation(async (v: number) => {
      order.push(`vol:${v}`)
      return INITIAL_PLAYBACK_STATE
    })
    engineSetMutedMock.mockImplementation(async (m: boolean) => {
      order.push(`muted:${m}`)
      return INITIAL_PLAYBACK_STATE
    })
    engineOpenMock.mockImplementation(async (p: string) => {
      order.push(`open:${p}`)
      return {
        ...INITIAL_PLAYBACK_STATE,
        filePath: p,
        videoWidth: 1920,
        videoHeight: 1080,
        duration: 120,
        playing: true,
        // Simulate engine_open initially reporting default unmuted/1.0 before re-sync
        muted: false,
        volume: 1,
      }
    })

    const adapter = new CudaVideoAdapter()
    await adapter.hydrateInitialState()
    expect(adapter.bootMuted).toBe(true)

    adapter.restorePersistedAudio(0.35, false)
    await adapter.openPath('D:\\Ep1.mkv')

    // open:D:\Ep1.mkv must happen strictly AFTER initial persisted audio sync
    const openIdx = order.indexOf('open:D:\\Ep1.mkv')
    expect(openIdx).toBeGreaterThanOrEqual(2)
    expect(order.slice(0, openIdx)).toEqual(
      expect.arrayContaining(['vol:0.35', 'muted:true'])
    )
    expect(adapter.volume).toBeCloseTo(0.35)
    expect(adapter.muted).toBe(true)
    adapter.destroy()
  })

  it('emits seeking/timeupdate/seeked at 0 when replaying from ended state', async () => {
    const adapter = new CudaVideoAdapter()
    engineOpenMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      currentTime: 0,
      playing: true,
    })
    await adapter.openPath('D:\\Ep1.mkv')

    emitSnap({
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      currentTime: 120,
      playing: false,
      ended: true,
    })
    expect(adapter.ended).toBe(true)

    const events: string[] = []
    for (const ev of ['seeking', 'timeupdate', 'seeked', 'play', 'playing']) {
      adapter.addEventListener(ev, () => events.push(ev))
    }

    enginePlayMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      currentTime: 0,
      playing: true,
      ended: false,
    })
    await adapter.play()

    expect(events).toEqual([
      'seeking',
      'timeupdate',
      'seeked',
      'play',
      'playing',
    ])
    expect(adapter.ended).toBe(false)
    expect(adapter.paused).toBe(false)
    adapter.destroy()
  })

  it('prevents out-of-order play() completion from reverting a newer pause()', async () => {
    const adapter = new CudaVideoAdapter()
    engineOpenMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      playing: false,
    })
    await adapter.openPath('D:\\Ep1.mkv')

    let resolvePlay: (snap: PlaybackStateSnapshot) => void = () => {}
    enginePlayMock.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolvePlay = resolve
        })
    )
    enginePauseMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      playing: false,
    })

    const playPromise = adapter.play()
    adapter.pause()
    expect(adapter.paused).toBe(true)

    // Stale play() response arrives saying playing: true — must not resume UI state.
    resolvePlay({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep1.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 120,
      playing: true,
    })
    await playPromise
    expect(adapter.paused).toBe(true)
    adapter.destroy()
  })

  it('ignores snapshots from previous files and deduplicates identical error events', async () => {
    const adapter = new CudaVideoAdapter()
    engineOpenMock.mockResolvedValueOnce({
      ...INITIAL_PLAYBACK_STATE,
      filePath: 'D:\\Ep2.mkv',
      videoWidth: 1920,
      videoHeight: 1080,
      duration: 90,
      playing: true,
    })
    await adapter.openPath('D:\\Ep2.mkv')

    // Snapshot for Ep1 arrives late — must be ignored
    emitSnap({
      filePath: 'D:\\Ep1.mkv',
      duration: 240,
      videoWidth: 1280,
      videoHeight: 720,
    })
    expect(adapter.duration).toBe(90)
    expect(adapter.videoWidth).toBe(1920)

    let errorCount = 0
    adapter.addEventListener('error', () => {
      errorCount += 1
    })
    emitSnap({ filePath: 'D:\\Ep2.mkv', error: 'NVDEC decode failed' })
    emitSnap({ filePath: 'D:\\Ep2.mkv', error: 'NVDEC decode failed' })
    expect(errorCount).toBe(1)
    adapter.destroy()
  })
})
