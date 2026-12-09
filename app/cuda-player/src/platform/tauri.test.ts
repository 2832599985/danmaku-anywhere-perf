import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const invokeMock = vi.fn()
const listenMock = vi.fn()

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}))

vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}))

import {
  jpegBlobFromIpcPayload,
  mergeLaunchPaths,
  tauriPlatform,
} from './tauri'

describe('tauriPlatform resume thumbnails raw binary IPC', () => {
  beforeEach(() => {
    invokeMock.mockReset()
    listenMock.mockReset()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('sends raw Uint8Array payload and URL-encoded x-key header in saveResumeThumb', async () => {
    invokeMock.mockResolvedValueOnce(undefined)
    const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xd9])
    const videoPath = 'D:\\番剧\\葬送的芙莉莲 - 01 [1080p].mkv'

    await tauriPlatform.saveResumeThumb(videoPath, jpeg)

    expect(invokeMock).toHaveBeenCalledTimes(1)
    const [cmd, body, options] = invokeMock.mock.calls[0]
    expect(cmd).toBe('thumb_save')
    expect(body).toBe(jpeg)
    expect(Array.isArray(body)).toBe(false)
    expect(options).toEqual({
      headers: {
        'x-key': encodeURIComponent(videoPath),
      },
    })
    expect(decodeURIComponent(options.headers['x-key'])).toBe(videoPath)
  })

  it('decodes ArrayBuffer binary IPC responses into JPEG Blobs and treats empty buffers as null', async () => {
    const rawBytes = new Uint8Array([0xff, 0xd8, 0x01, 0x02, 0xff, 0xd9])
    invokeMock.mockResolvedValueOnce(rawBytes.buffer.slice(0))

    const blob = await tauriPlatform.loadResumeThumb('D:\\video.mkv')
    expect(invokeMock).toHaveBeenCalledWith('thumb_load', {
      key: 'D:\\video.mkv',
    })
    expect(blob).not.toBeNull()
    expect(blob?.type).toBe('image/jpeg')
    const roundTripped = new Uint8Array(await (blob as Blob).arrayBuffer())
    expect(Array.from(roundTripped)).toEqual(Array.from(rawBytes))

    // Empty ArrayBuffer (missing thumbnail on disk) returns null
    invokeMock.mockResolvedValueOnce(new ArrayBuffer(0))
    expect(await tauriPlatform.loadResumeThumb('D:\\missing.mkv')).toBeNull()
  })

  it('handles ArrayBuffer, Uint8Array views, and empty/null payloads in jpegBlobFromIpcPayload', async () => {
    expect(jpegBlobFromIpcPayload(null)).toBeNull()
    expect(jpegBlobFromIpcPayload(undefined)).toBeNull()
    expect(jpegBlobFromIpcPayload(new Uint8Array(0))).toBeNull()

    const backing = new Uint8Array([99, 10, 20, 30, 99])
    const subarray = backing.subarray(1, 4)
    const blob = jpegBlobFromIpcPayload(subarray)
    expect(blob).not.toBeNull()
    expect(
      Array.from(new Uint8Array(await (blob as Blob).arrayBuffer()))
    ).toEqual([10, 20, 30])
  })
})

describe('mergeLaunchPaths & onOpenFiles CLI integration', () => {
  beforeEach(() => {
    invokeMock.mockReset()
    listenMock.mockReset()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('merges videoPath, danmakuPath, and positional paths without duplicates', () => {
    const merged = mergeLaunchPaths(
      ['d:/Anime/Ep1.mkv', 'D:\\Anime\\Ep1.ass', '--muted', '-m'],
      {
        videoPath: 'D:\\Anime\\Ep1.mkv',
        danmakuPath: 'D:\\Anime\\Ep1.xml',
        muted: true,
      }
    )
    expect(merged).toEqual([
      'D:\\Anime\\Ep1.mkv',
      'D:\\Anime\\Ep1.xml',
      'D:\\Anime\\Ep1.ass',
    ])
  })

  it('delivers combined launch_files_take and engine_take_launch_args in onOpenFiles', async () => {
    const handlers: Array<(ev: { payload: string[] }) => void> = []
    listenMock.mockImplementationOnce(
      async (_event: string, handler: (ev: { payload: string[] }) => void) => {
        handlers.push(handler)
        return () => undefined
      }
    )
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'launch_files_take') return ['D:\\Ep1.ass']
      if (cmd === 'engine_take_launch_args') {
        return {
          videoPath: 'D:\\Ep1.mkv',
          danmakuPath: 'D:\\Ep1.xml',
          muted: true,
        }
      }
      return null
    })

    vi.stubGlobal('document', { readyState: 'complete' })
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
      cb(0)
      return 1
    })

    const received: string[][] = []
    const unlisten = tauriPlatform.onOpenFiles((paths) => {
      received.push(paths)
    })

    await vi.waitFor(() => {
      expect(received).toHaveLength(1)
    })
    expect(received[0]).toEqual(['D:\\Ep1.mkv', 'D:\\Ep1.xml', 'D:\\Ep1.ass'])

    expect(handlers).toHaveLength(1)
    handlers[0]({
      payload: ['--video=D:\\Ep2.mkv', '--danmaku=D:\\Ep2.xml', '--muted'],
    })
    expect(received[1]).toEqual(['D:\\Ep2.mkv', 'D:\\Ep2.xml'])
    unlisten()
  })
})
