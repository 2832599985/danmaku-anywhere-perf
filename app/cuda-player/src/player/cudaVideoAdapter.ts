import {
  engineClose,
  engineGetState,
  engineOpen,
  enginePause,
  enginePlay,
  engineSeek,
  engineSetMuted,
  engineSetRate,
  engineSetVolume,
  isTauriRuntime,
  listenPlaybackState,
} from '@/lib/tauriIpc'
import type { PlaybackStateSnapshot } from '@/types/ipc'

const normalizePath = (p: string): string =>
  p
    .trim()
    .replace(/[\\/]+/g, '\\')
    .toLowerCase()

export interface MediaErrorLike {
  code: number
  message: string
}

type VideoFrameCb = (now: number, metadata: { mediaTime: number }) => void

/**
 * EventTarget implementing the HTMLVideoElement read/control/event surface
 * backed by the native Rust NVDEC + CUDA + WASAPI `PlaybackEngine`.
 *
 * Plugs directly into `useVideoElement`, `DanmakuController`, and
 * `SubtitleController` without changing any of their contracts.
 */
export class CudaVideoAdapter extends EventTarget {
  private _playing = false
  private _ended = false
  private _seeking = false
  private _readyState = 0
  private _baseTime = 0
  private _basePerf = performance.now()
  private _duration = 0
  private _volume = 1
  private _muted = false
  private _bootMuted = false
  private _rate = 1
  private _defaultRate = 1
  private _videoWidth = 0
  private _videoHeight = 0
  private _isHdr = false
  private _hdrTransfer: string | null = null
  private _error: MediaErrorLike | null = null

  private unlistenState: (() => void) | null = null
  private rafId = 0
  private lastTimeUpdateAt = 0
  private seekSeq = 0
  private seekInFlight = false
  private pendingSeekTarget: number | null = null
  private activeSeekPromise: Promise<void> | null = null
  private openSeq = 0

  private nextRvfcId = 1
  private rvfcCallbacks = new Map<number, VideoFrameCb>()
  private destroyed = false

  private opening = false
  private closing = false
  private activeFilePath: string | null = null
  private playPauseSeq = 0
  private playingGuardUntil = 0
  private audioGuardUntil = 0
  private rateGuardUntil = 0
  private desiredVolume: number | null = null
  private desiredMuted: boolean | null = null
  private pendingAudioSync: Promise<void> = Promise.resolve()
  private lastErrorMessage: string | null = null

  constructor() {
    super()
    if (isTauriRuntime()) {
      this.unlistenState = listenPlaybackState((snap) => {
        this.applySnapshot(snap, false)
      })
    }
    this.startClockLoop()
  }

  /** Hydrate initial muted/volume/state from Rust before restoring persisted prefs. */
  async hydrateInitialState(): Promise<PlaybackStateSnapshot | null> {
    if (!isTauriRuntime()) return null
    try {
      const snap = await engineGetState()
      if (snap.muted) {
        this._bootMuted = true
        this._muted = true
        this.desiredMuted = true
      }
      this.applySnapshot(snap, true)
      return snap
    } catch {
      return null
    }
  }

  get bootMuted(): boolean {
    return this._bootMuted
  }

  get paused(): boolean {
    return !this._playing
  }

  get ended(): boolean {
    return this._ended
  }

  get seeking(): boolean {
    return this._seeking
  }

  get readyState(): number {
    return this._readyState
  }

  get duration(): number {
    return this._duration
  }

  get videoWidth(): number {
    return this._videoWidth
  }

  get videoHeight(): number {
    return this._videoHeight
  }

  get isHdr(): boolean {
    return this._isHdr
  }

  get hdrTransfer(): string | null {
    return this._hdrTransfer
  }

  get error(): MediaErrorLike | null {
    return this._error
  }

  get buffered(): TimeRanges {
    const dur = this._duration
    const has = this._readyState >= 1 && dur > 0
    return {
      length: has ? 1 : 0,
      start: () => 0,
      end: () => dur,
    } as TimeRanges
  }

  get currentTime(): number {
    if (!this._playing || this._seeking || this._ended) {
      return this._baseTime
    }
    const elapsedSec = Math.max(0, (performance.now() - this._basePerf) / 1000)
    const est = this._baseTime + elapsedSec * this._rate
    return this._duration > 0 ? Math.min(this._duration, est) : est
  }

  set currentTime(seconds: number) {
    if (!Number.isFinite(seconds)) return
    const clamped =
      this._duration > 0
        ? Math.max(0, Math.min(seconds, this._duration))
        : Math.max(0, seconds)
    if (this._ended && this._duration > 0 && clamped >= this._duration - 1e-4) {
      this._baseTime = this._duration
      this._basePerf = performance.now()
      this.emit('timeupdate')
      return
    }
    this._baseTime = clamped
    this._basePerf = performance.now()
    this._ended = false
    this._seeking = true
    this.emit('seeking')
    this.emit('timeupdate')

    if (!isTauriRuntime()) {
      this._seeking = false
      this.emit('seeked')
      this.flushRvfc(performance.now())
      return
    }

    this.pendingSeekTarget = clamped
    this.seekSeq += 1
    void this.flushSeekQueue()
  }

  private flushSeekQueue(): Promise<void> {
    if (this.activeSeekPromise) return this.activeSeekPromise
    this.seekInFlight = true
    const run = (async () => {
      try {
        while (this.pendingSeekTarget !== null && !this.destroyed) {
          const target = this.pendingSeekTarget
          const seq = this.seekSeq
          const playSeqAtDispatch = this.playPauseSeq
          this.pendingSeekTarget = null
          try {
            const snap = await engineSeek(target)
            if (this.seekSeq === seq) {
              this._seeking = false
              if (snap) {
                this._baseTime = snap.currentTime
                this._basePerf = performance.now()
                const preserveLocalPlayState =
                  this.playPauseSeq !== playSeqAtDispatch
                const localPlaying = this._playing
                this.applySnapshot(
                  preserveLocalPlayState
                    ? { ...snap, playing: localPlaying }
                    : snap,
                  false
                )
              }
              this.emit('seeked')
              this.emit('timeupdate')
              this.flushRvfc(performance.now())
            }
          } catch {
            if (this.seekSeq === seq) {
              this._seeking = false
              this.emit('seeked')
            }
          }
        }
      } finally {
        this.seekInFlight = false
        this.activeSeekPromise = null
      }
    })()
    this.activeSeekPromise = run
    return run
  }

  get volume(): number {
    return this._volume
  }

  set volume(value: number) {
    const clamped = Number.isFinite(value) ? Math.max(0, Math.min(1, value)) : 1
    this.desiredVolume = clamped
    if (Math.abs(clamped - this._volume) < 1e-4) return
    this._volume = clamped
    this.audioGuardUntil = performance.now() + 400
    this.emit('volumechange')
    if (isTauriRuntime()) {
      this.queueAudioSync(() => engineSetVolume(clamped))
    }
  }

  get muted(): boolean {
    return this._muted
  }

  set muted(value: boolean) {
    const next = Boolean(value)
    this._bootMuted = false
    this.desiredMuted = next
    if (next === this._muted) return
    this._muted = next
    this.audioGuardUntil = performance.now() + 400
    this.emit('volumechange')
    if (isTauriRuntime()) {
      this.queueAudioSync(() => engineSetMuted(next))
    }
  }

  /** Apply persisted volume/mute without overriding CLI `--muted` / `CUDA_PLAYER_MUTE=1`. */
  restorePersistedAudio(volume: number, muted: boolean): void {
    const v = Number.isFinite(volume) ? Math.max(0, Math.min(1, volume)) : 1
    const m = this._bootMuted ? true : Boolean(muted)
    const changed = Math.abs(v - this._volume) > 1e-4 || m !== this._muted
    this.desiredVolume = v
    this.desiredMuted = m
    this._volume = v
    this._muted = m
    this.audioGuardUntil = performance.now() + 400
    if (isTauriRuntime()) {
      this.queueAudioSync(async () => {
        await Promise.all([engineSetVolume(v), engineSetMuted(m)])
      })
    }
    if (changed || this._bootMuted) {
      this.emit('volumechange')
    }
  }

  private queueAudioSync(fn: () => Promise<unknown>): void {
    this.pendingAudioSync = this.pendingAudioSync
      .then(() => fn().then(() => undefined))
      .catch(() => undefined)
  }

  get playbackRate(): number {
    return this._rate
  }

  set playbackRate(value: number) {
    const clamped = Number.isFinite(value)
      ? Math.max(0.25, Math.min(4, value))
      : 1
    // Anchor currentTime before changing slope so interpolation never jumps.
    this._baseTime = this.currentTime
    this._basePerf = performance.now()
    if (Math.abs(clamped - this._rate) < 1e-4) return
    this._rate = clamped
    this.rateGuardUntil = performance.now() + 400
    this.emit('ratechange')
    if (isTauriRuntime()) {
      void engineSetRate(clamped).catch(() => undefined)
    }
  }

  get defaultPlaybackRate(): number {
    return this._defaultRate
  }

  set defaultPlaybackRate(value: number) {
    if (Number.isFinite(value) && value > 0) {
      this._defaultRate = Math.max(0.25, Math.min(4, value))
    }
  }

  async play(): Promise<void> {
    if (this._readyState === 0) return
    const seq = ++this.playPauseSeq
    const wasEnded = this._ended
    if (wasEnded) {
      this._ended = false
      this._baseTime = 0
      this.lastTimeUpdateAt = performance.now()
      // Reset cursor-based overlays (danmaku/subtitles) when replaying from EOF.
      this.emit('seeking')
      this.emit('timeupdate')
      this.emit('seeked')
    }
    this._basePerf = performance.now()
    this._playing = true
    this.playingGuardUntil = this._basePerf + 400
    this.emit('play')
    this.emit('playing')
    if (isTauriRuntime()) {
      try {
        // Wait for any in-flight rewind/scrub seeks to settle so playback never
        // starts briefly on stale pre-seek audio before the final seek lands.
        while (this.activeSeekPromise) {
          await this.activeSeekPromise
          if (
            seq !== this.playPauseSeq ||
            this.destroyed ||
            this.opening ||
            this.closing
          ) {
            return
          }
        }
        const snap = await enginePlay()
        if (snap && seq === this.playPauseSeq && !this.opening) {
          this.applySnapshot(snap, false)
        }
      } catch {
        // ignore transient errors
      }
    }
  }

  pause(): void {
    const seq = ++this.playPauseSeq
    this._baseTime = this.currentTime
    this._basePerf = performance.now()
    if (!this._playing) return
    this._playing = false
    this.playingGuardUntil = this._basePerf + 400
    this.emit('pause')
    if (isTauriRuntime()) {
      void enginePause()
        .then((snap) => {
          if (snap && seq === this.playPauseSeq && !this.opening) {
            this.applySnapshot(snap, false)
          }
        })
        .catch(() => undefined)
    }
  }

  async openPath(path: string, initialRate?: number): Promise<void> {
    const seq = ++this.openSeq
    this.playPauseSeq += 1
    this.seekSeq += 1
    this.pendingSeekTarget = null
    this.opening = true
    this.closing = false
    this.activeFilePath = path
    this.lastErrorMessage = null
    this._error = null
    this._ended = false
    this._seeking = false
    this._playing = false
    this._readyState = 0
    this._baseTime = 0
    this._basePerf = performance.now()
    this.emit('emptied')

    if (!isTauriRuntime()) {
      if (seq !== this.openSeq || this.destroyed) {
        this.opening = false
        return
      }
      this.opening = false
      this._duration = 120
      this._videoWidth = 1920
      this._videoHeight = 1080
      this._isHdr = false
      this._hdrTransfer = null
      this._readyState = 4
      this._playing = true
      this._baseTime = 0
      this._basePerf = performance.now()
      const targetRate =
        typeof initialRate === 'number' &&
        Number.isFinite(initialRate) &&
        initialRate > 0
          ? Math.max(0.25, Math.min(4, initialRate))
          : this._defaultRate
      this._rate = targetRate
      this.emit('loadedmetadata')
      this.emit('durationchange')
      this.emit('loadeddata')
      this.emit('canplay')
      this.emit('play')
      this.emit('playing')
      this.flushRvfc(performance.now())
      return
    }

    try {
      await this.pendingAudioSync
      if (seq !== this.openSeq || this.destroyed) return
      const snap = await engineOpen(path)
      if (seq !== this.openSeq || this.destroyed) return
      this.opening = false
      if (!snap) {
        throw new Error('CUDA 引擎未返回播放状态')
      }
      if (snap.error) {
        this.lastErrorMessage = snap.error
        this._error = { code: 3, message: snap.error }
        this._readyState = 0
        this._playing = false
        this.emit('error')
        return
      }
      const prevVol = this._volume
      const prevMuted = this._muted
      const prevRate = this._rate

      this._error = null
      this._duration = snap.duration
      this._videoWidth = snap.videoWidth
      this._videoHeight = snap.videoHeight
      this._isHdr = Boolean(snap.isHdr)
      this._hdrTransfer = snap.hdrTransfer ?? null
      this._baseTime = snap.currentTime
      this._basePerf = performance.now()
      this._playing = snap.playing
      this._ended = Boolean(snap.ended)
      this._readyState = 4
      this._rate = snap.rate

      if (this.desiredVolume !== null) {
        this._volume = this.desiredVolume
        if (Math.abs(snap.volume - this.desiredVolume) > 1e-4) {
          const targetVol = this.desiredVolume
          this.queueAudioSync(() => engineSetVolume(targetVol))
        }
      } else {
        this._volume = snap.volume
      }

      if (this._bootMuted) {
        this._muted = true
        if (!snap.muted) {
          this.queueAudioSync(() => engineSetMuted(true))
        }
      } else if (this.desiredMuted !== null) {
        this._muted = this.desiredMuted
        if (snap.muted !== this.desiredMuted) {
          const targetMuted = this.desiredMuted
          this.queueAudioSync(() => engineSetMuted(targetMuted))
        }
      } else {
        this._muted = snap.muted
      }

      const desiredRate =
        typeof initialRate === 'number' &&
        Number.isFinite(initialRate) &&
        initialRate > 0
          ? Math.max(0.25, Math.min(4, initialRate))
          : this._defaultRate
      if (Math.abs(desiredRate - this._rate) > 1e-4) {
        this.playbackRate = desiredRate
      } else if (Math.abs(this._rate - prevRate) > 1e-4) {
        this.emit('ratechange')
      }

      if (
        Math.abs(this._volume - prevVol) > 1e-4 ||
        this._muted !== prevMuted
      ) {
        this.emit('volumechange')
      }

      this.emit('loadedmetadata')
      this.emit('durationchange')
      this.emit('loadeddata')
      this.emit('canplay')
      this.emit('progress')
      if (this._playing) {
        this.emit('play')
        this.emit('playing')
      } else {
        this.emit('pause')
      }
      this.flushRvfc(performance.now())
    } catch (err) {
      if (seq !== this.openSeq || this.destroyed) return
      this.opening = false
      const msg = err instanceof Error ? err.message : String(err)
      this.lastErrorMessage = msg
      this._error = { code: 4, message: msg }
      this._readyState = 0
      this._playing = false
      this.emit('error')
    }
  }

  async closeMedia(): Promise<void> {
    this.openSeq += 1
    this.playPauseSeq += 1
    this.seekSeq += 1
    this.pendingSeekTarget = null
    this.opening = false
    this.closing = true
    this.activeFilePath = null
    this.lastErrorMessage = null
    this._playing = false
    this._ended = false
    this._seeking = false
    this._readyState = 0
    this._baseTime = 0
    this._duration = 0
    this._videoWidth = 0
    this._videoHeight = 0
    this._isHdr = false
    this._hdrTransfer = null
    this._error = null
    this.emit('emptied')
    if (isTauriRuntime()) {
      try {
        await engineClose()
      } catch {
        // ignore close failure
      } finally {
        this.closing = false
      }
    } else {
      this.closing = false
    }
  }

  requestVideoFrameCallback(cb: VideoFrameCb): number {
    const id = this.nextRvfcId++
    this.rvfcCallbacks.set(id, cb)
    return id
  }

  cancelVideoFrameCallback(id: number): void {
    this.rvfcCallbacks.delete(id)
  }

  private flushRvfc(now: number): void {
    if (this.rvfcCallbacks.size === 0) return
    const pending = Array.from(this.rvfcCallbacks.values())
    this.rvfcCallbacks.clear()
    const mediaTime = this.currentTime
    for (const cb of pending) {
      try {
        cb(now, { mediaTime })
      } catch {
        // ignore subscriber errors
      }
    }
  }

  private applySnapshot(snap: PlaybackStateSnapshot, initial: boolean): void {
    if (this.destroyed) return
    if (!initial && (this.opening || this.closing)) return
    if (
      !initial &&
      this.activeFilePath &&
      snap.filePath &&
      normalizePath(snap.filePath) !== normalizePath(this.activeFilePath)
    ) {
      return
    }
    if (!initial && !this.activeFilePath && snap.filePath) {
      return
    }

    if (snap.error && !initial) {
      this.playingGuardUntil = 0
      if (this.lastErrorMessage !== snap.error) {
        this.lastErrorMessage = snap.error
        this._error = { code: 3, message: snap.error }
        const wasPlaying = this._playing
        this._playing = false
        if (wasPlaying) {
          this.emit('pause')
        }
        this.emit('error')
      }
      return
    }
    if (
      !snap.error &&
      (this.lastErrorMessage !== null || this._error !== null)
    ) {
      this.lastErrorMessage = null
      this._error = null
    }

    const now = performance.now()
    const prevPlaying = this._playing
    const prevEnded = this._ended
    const prevDur = this._duration
    const prevVol = this._volume
    const prevMuted = this._muted
    const prevRate = this._rate

    if (!this._seeking && !this.seekInFlight) {
      // Tightly reconcile anchor with Rust's authoritative audio/master clock.
      const localEst = this.currentTime
      const drift = Math.abs(snap.currentTime - localEst)
      if (!snap.playing || drift > 0.025 || initial) {
        this._baseTime = snap.currentTime
        this._basePerf = now
      }
    }

    this._duration = snap.duration
    this._videoWidth = snap.videoWidth
    this._videoHeight = snap.videoHeight
    this._isHdr = Boolean(snap.isHdr)
    this._hdrTransfer = snap.hdrTransfer ?? null

    if (initial || now >= this.audioGuardUntil) {
      this._volume = snap.volume
      this._muted = this._bootMuted ? true : snap.muted
    }
    if (initial || now >= this.rateGuardUntil) {
      this._rate = snap.rate
    }
    if (snap.ended) {
      this.playingGuardUntil = 0
    }
    if (initial || snap.ended || now >= this.playingGuardUntil) {
      this._playing = snap.ended ? false : snap.playing
    }

    this._ended = Boolean(snap.ended)
    if (snap.filePath && snap.videoWidth > 0) {
      this._readyState = 4
    }

    if (Math.abs(this._duration - prevDur) > 0.01) {
      this.emit('durationchange')
      this.emit('progress')
    }
    if (Math.abs(this._volume - prevVol) > 1e-4 || this._muted !== prevMuted) {
      this.emit('volumechange')
    }
    if (Math.abs(this._rate - prevRate) > 1e-4) {
      this.emit('ratechange')
    }

    if (!initial) {
      if (this._playing && !prevPlaying) {
        this.emit('play')
        this.emit('playing')
      } else if (!this._playing && prevPlaying) {
        this.emit('pause')
      }
      if (this._ended && !prevEnded) {
        if (this._duration > 0) {
          this._baseTime = this._duration
        }
        this.emit('timeupdate')
        this.emit('ended')
        this.flushRvfc(now)
      } else if (
        this._playing &&
        !this._seeking &&
        !this._ended &&
        now - this.lastTimeUpdateAt >= 60
      ) {
        // Keep time-driven overlays moving if rAF is throttled while minimized.
        this.lastTimeUpdateAt = now
        this.emit('timeupdate')
        this.flushRvfc(now)
      }
    }
  }

  private startClockLoop(): void {
    if (
      typeof window === 'undefined' ||
      typeof window.requestAnimationFrame !== 'function'
    ) {
      return
    }
    const tick = (now: number) => {
      if (this.destroyed) return
      if (this._playing && !this._seeking && !this._ended) {
        if (
          !isTauriRuntime() &&
          this._duration > 0 &&
          this.currentTime >= this._duration
        ) {
          this._baseTime = this._duration
          this._playing = false
          this._ended = true
          this.emit('timeupdate')
          this.emit('pause')
          this.emit('ended')
        } else {
          if (now - this.lastTimeUpdateAt >= 60) {
            this.lastTimeUpdateAt = now
            this.emit('timeupdate')
          }
          this.flushRvfc(now)
        }
      }
      this.rafId = window.requestAnimationFrame(tick)
    }
    this.rafId = window.requestAnimationFrame(tick)
  }

  private emit(type: string): void {
    this.dispatchEvent(new Event(type))
  }

  /** Helper for type-casting where consumers expect HTMLVideoElement. */
  asMediaElement(): HTMLVideoElement {
    return this as unknown as HTMLVideoElement
  }

  destroy(): void {
    this.destroyed = true
    if (this.rafId) {
      window.cancelAnimationFrame(this.rafId)
      this.rafId = 0
    }
    this.unlistenState?.()
    this.unlistenState = null
    this.rvfcCallbacks.clear()
  }
}
