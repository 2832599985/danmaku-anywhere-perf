import {
  type CommentEntity,
  zCombinedDanmaku,
  zCommentEntity,
  zGenericXml,
} from '@danmaku-anywhere/danmaku-converter'
import { DANMAKU_EXTENSIONS, VIDEO_EXTENSIONS } from '@/types/ipc'

export type DanmakuFormat = 'bilibili-xml' | 'json'

export interface ParsedDanmakuFile {
  comments: CommentEntity[]
  format: DanmakuFormat
}

const zCommentArray = zCommentEntity.array()

const extractCommentArray = (json: unknown): unknown[] | null => {
  if (Array.isArray(json)) return json
  if (json && typeof json === 'object') {
    const record = json as Record<string, unknown>
    if (Array.isArray(record.comments)) return record.comments
    if (Array.isArray(record.data)) return record.data
  }
  return null
}

/**
 * Parses Bilibili XML (`<i><d p="...">text</d></i>`) or JSON (`CommentEntity[]`,
 * `{ comments }`, `{ data }`, or `{ danmuku }`) using `@danmaku-anywhere/danmaku-converter`.
 */
export const parseDanmakuText = async (
  text: string
): Promise<ParsedDanmakuFile> => {
  const trimmed = text.trimStart()

  if (trimmed.startsWith('[') || trimmed.startsWith('{')) {
    let parsedJson: unknown
    try {
      parsedJson = JSON.parse(text)
    } catch (error) {
      throw new Error(
        `JSON 弹幕解析失败: ${error instanceof Error ? error.message : String(error)}`
      )
    }

    const arr = extractCommentArray(parsedJson)
    if (arr) {
      const comments = zCommentArray.parse(arr)
      if (comments.length === 0) {
        throw new Error('JSON 弹幕文件为空')
      }
      return { comments, format: 'json' }
    }

    const combined = zCombinedDanmaku.safeParse(parsedJson)
    if (combined.success) {
      if (combined.data.length === 0) {
        throw new Error('弹幕文件为空')
      }
      return { comments: combined.data, format: 'json' }
    }

    throw new Error(
      '不支持的 JSON 弹幕格式（需要 {p,m} 数组或 {comments} 对象）'
    )
  }

  const comments = await zGenericXml.parseAsync(text)
  if (comments.length === 0) {
    throw new Error('XML 弹幕文件中没有有效弹幕')
  }
  return { comments, format: 'bilibili-xml' }
}

export const pathBasename = (filePath: string): string => {
  const parts = filePath.split(/[\\/]/)
  return parts[parts.length - 1] || filePath
}

export const pathExtension = (filePath: string): string => {
  const name = pathBasename(filePath)
  const dot = name.lastIndexOf('.')
  return dot >= 0 ? name.slice(dot + 1).toLowerCase() : ''
}

export const isVideoPath = (filePath: string): boolean =>
  VIDEO_EXTENSIONS.has(pathExtension(filePath))

export const isDanmakuPath = (filePath: string): boolean =>
  DANMAKU_EXTENSIONS.has(pathExtension(filePath))

export const formatDuration = (seconds: number): string => {
  if (!Number.isFinite(seconds) || seconds < 0) return '00:00'
  const whole = Math.floor(seconds)
  const hrs = Math.floor(whole / 3600)
  const mins = Math.floor((whole % 3600) / 60)
  const secs = whole % 60
  const pad = (n: number) => String(n).padStart(2, '0')
  if (hrs > 0) return `${hrs}:${pad(mins)}:${pad(secs)}`
  return `${pad(mins)}:${pad(secs)}`
}
