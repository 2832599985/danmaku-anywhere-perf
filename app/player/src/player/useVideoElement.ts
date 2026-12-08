import { useEffect } from 'react'
import { extOf, REMUX_EXTENSIONS } from '@/platform'
import { usePlayerStore } from '@/store/playerStore'

const finiteOrZero = (n: number): number => (Number.isFinite(n) ? n : 0)

/**
 * Mirror the <video> element's state into the store. The video element is the
 * source of truth for playback; the UI reads the mirrored copy.
 */
export const useVideoElement = (video: HTMLVideoElement | null): void => {
  useEffect(() => {
    if (!video) return
    const patch = usePlayerStore.getState().patchPlayback

    const syncBuffered = () => {
      const buffered = video.buffered
      patch({
        bufferedEnd: buffered.length ? buffered.end(buffered.length - 1) : 0,
      })
    }

    const onTimeUpdate = () => patch({ currentTime: video.currentTime })
    const onDurationChange = () =>
      patch({ duration: finiteOrZero(video.duration) })
    const onPlay = () => patch({ playing: true })
    const onPlaying = () => patch({ playing: true, buffering: false })
    const onWaiting = () => {
      if (!video.paused && !video.ended) patch({ buffering: true })
    }
    const onCanPlay = () => patch({ buffering: false })
    const onPause = () => patch({ playing: false, buffering: false })
    const onEnded = () => patch({ playing: false, buffering: false })
    const onVolumeChange = () =>
      patch({ volume: video.volume, muted: video.muted })
    const onRateChange = () => patch({ playbackRate: video.playbackRate })
    const onLoadedMetadata = () =>
      patch({
        ready: true,
        buffering: false,
        duration: finiteOrZero(video.duration),
        videoWidth: video.videoWidth,
        videoHeight: video.videoHeight,
      })
    const onSeeked = () =>
      patch({ currentTime: video.currentTime, buffering: false })

    // A persistent history means entries routinely outlive the files they point
    // at, so a failed load must say so instead of leaving a black screen.
    const onError = () => {
      const code = video.error?.code
      // FLV/TS/AVI only reach the element after a container remux, so a failure
      // there is that conversion (missing ffmpeg, an undecodable codec) — say
      // so instead of blaming a moved file.
      const path = usePlayerStore.getState().media?.path ?? ''
      const converted = REMUX_EXTENSIONS.has(extOf(path))
      const message =
        code === MediaError.MEDIA_ERR_ABORTED
          ? '加载已中止 · Load aborted'
          : code === MediaError.MEDIA_ERR_NETWORK
            ? '读取文件失败 · Cannot read the file'
            : code === MediaError.MEDIA_ERR_DECODE
              ? '解码失败，文件可能已损坏 · Decode failed'
              : converted
                ? `${extOf(path).toUpperCase()} 容器转换失败：需要 ffmpeg，或文件内编码不受支持`
                : '无法播放：文件可能已被移动、删除，或格式不受支持'
      usePlayerStore.getState().setMediaError(message)
      patch({ playing: false, ready: false, buffering: false })
    }
    const onLoadedData = () => {
      patch({ buffering: false })
      usePlayerStore.getState().setMediaError(null)
    }

    video.addEventListener('timeupdate', onTimeUpdate)
    video.addEventListener('durationchange', onDurationChange)
    video.addEventListener('play', onPlay)
    video.addEventListener('playing', onPlaying)
    video.addEventListener('waiting', onWaiting)
    video.addEventListener('canplay', onCanPlay)
    video.addEventListener('pause', onPause)
    video.addEventListener('ended', onEnded)
    video.addEventListener('volumechange', onVolumeChange)
    video.addEventListener('ratechange', onRateChange)
    video.addEventListener('loadedmetadata', onLoadedMetadata)
    video.addEventListener('seeked', onSeeked)
    video.addEventListener('progress', syncBuffered)
    video.addEventListener('error', onError)
    video.addEventListener('loadeddata', onLoadedData)

    // Restore persisted volume/mute onto the <video> element before priming.
    const persisted = usePlayerStore.getState().playbackSettings
    const savedVolume = Math.max(0, Math.min(1, persisted.volume))
    if (Number.isFinite(savedVolume)) video.volume = savedVolume
    video.muted = Boolean(persisted.muted)

    // Prime the store with the element's current values.
    patch({
      playing: !video.paused && !video.ended,
      buffering: false,
      currentTime: video.currentTime,
      duration: finiteOrZero(video.duration),
      volume: video.volume,
      muted: video.muted,
      playbackRate: video.playbackRate,
      videoWidth: video.videoWidth,
      videoHeight: video.videoHeight,
    })

    return () => {
      video.removeEventListener('timeupdate', onTimeUpdate)
      video.removeEventListener('durationchange', onDurationChange)
      video.removeEventListener('play', onPlay)
      video.removeEventListener('playing', onPlaying)
      video.removeEventListener('waiting', onWaiting)
      video.removeEventListener('canplay', onCanPlay)
      video.removeEventListener('pause', onPause)
      video.removeEventListener('ended', onEnded)
      video.removeEventListener('volumechange', onVolumeChange)
      video.removeEventListener('ratechange', onRateChange)
      video.removeEventListener('loadedmetadata', onLoadedMetadata)
      video.removeEventListener('seeked', onSeeked)
      video.removeEventListener('progress', syncBuffered)
      video.removeEventListener('error', onError)
      video.removeEventListener('loadeddata', onLoadedData)
    }
  }, [video])
}
