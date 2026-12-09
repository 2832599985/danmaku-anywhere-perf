import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { INITIAL_PLAYBACK_STATE } from '@/types/ipc'

const invokeMock = vi.fn()

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}))

import {
  engineCaptureRgba,
  engineClose,
  engineOpen,
  engineReadFileBytes,
} from './tauriIpc'

function makeCapturePayload(
  width: number,
  height: number,
  upscaled: boolean,
  fillByte = 0x7f
): Uint8Array {
  const buf = new ArrayBuffer(12 + width * height * 4)
  const view = new DataView(buf)
  view.setUint32(0, width, true)
  view.setUint32(4, height, true)
  view.setUint32(8, upscaled ? 1 : 0, true)
  const out = new Uint8Array(buf)
  out.fill(fillByte, 12)
  return out
}

describe('tauriIpc binary payloads & capture-before-open ordering', () => {
  beforeEach(() => {
    invokeMock.mockReset()
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {} })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('decodes header + RGBA pixels from Uint8Array subviews and ArrayBuffers', async () => {
    const raw = makeCapturePayload(2, 2, true, 42)
    // Shift backing buffer offset to confirm DataView honors byteOffset.
    const backing = new Uint8Array(raw.byteLength + 5)
    backing.set(raw, 5)
    invokeMock.mockResolvedValueOnce(backing.subarray(5))

    const frame = await engineCaptureRgba(false)
    expect(frame).not.toBeNull()
    expect(frame?.width).toBe(2)
    expect(frame?.height).toBe(2)
    expect(frame?.upscaled).toBe(true)
    expect(frame?.rgba.byteLength).toBe(16)
    expect(frame?.rgba[0]).toBe(42)

    invokeMock.mockResolvedValueOnce(new Uint8Array(8).buffer)
    expect(await engineCaptureRgba(true)).toBeNull()
  })

  it('waits for in-flight engineCaptureRgba before calling engine_open or engine_close', async () => {
    const order: string[] = []
    let resolveCapture: (val: ArrayBuffer) => void = () => {}
    const capturePromise = new Promise<ArrayBuffer>((resolve) => {
      resolveCapture = resolve
    })

    invokeMock.mockImplementation((cmd: string) => {
      order.push(cmd)
      if (cmd === 'engine_capture_rgba') return capturePromise
      return Promise.resolve({ ...INITIAL_PLAYBACK_STATE })
    })

    const cap = engineCaptureRgba(true)
    const open = engineOpen('D:\\Ep2.mkv')
    // Wait until capture is actually in-flight; engine_open must still be queued behind it.
    await vi.waitFor(() => {
      expect(order).toEqual(['engine_capture_rgba'])
    })

    resolveCapture(makeCapturePayload(1, 1, false).buffer as ArrayBuffer)
    await Promise.all([cap, open])
    expect(order).toEqual(['engine_capture_rgba', 'engine_open'])

    // Verify engineClose follows the same serialization.
    let resolveCap2: (val: ArrayBuffer) => void = () => {}
    invokeMock.mockImplementationOnce((cmd: string) => {
      order.push(cmd)
      return new Promise<ArrayBuffer>((resolve) => {
        resolveCap2 = resolve
      })
    })
    const cap2 = engineCaptureRgba(true)
    const close = engineClose()
    await vi.waitFor(() => {
      expect(order).toEqual([
        'engine_capture_rgba',
        'engine_open',
        'engine_capture_rgba',
      ])
    })
    resolveCap2(makeCapturePayload(1, 1, false).buffer as ArrayBuffer)
    await Promise.all([cap2, close])
    expect(order).toEqual([
      'engine_capture_rgba',
      'engine_open',
      'engine_capture_rgba',
      'engine_close',
    ])
  })

  it('decodes engineReadFileBytes and rejects outside Tauri runtime', async () => {
    invokeMock.mockResolvedValueOnce([1, 2, 3])
    expect(Array.from(await engineReadFileBytes('D:\\sub.ass'))).toEqual([
      1, 2, 3,
    ])

    invokeMock.mockResolvedValueOnce(new Uint8Array([9, 8]).buffer)
    expect(Array.from(await engineReadFileBytes('D:\\sub2.ass'))).toEqual([
      9, 8,
    ])

    vi.unstubAllGlobals()
    await expect(engineReadFileBytes('D:\\sub.ass')).rejects.toThrow()
  })
})
