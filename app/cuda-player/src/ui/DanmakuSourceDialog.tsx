import { Box, Dialog, Stack, TextField, Typography } from '@mui/material'
import { alpha } from '@mui/material/styles'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  chooseSeason,
  episodeFromFilename,
  resolveEpisodeTarget,
} from '@/danmaku/autoMatch'
import { learnRule } from '@/danmaku/filenameRules'
import {
  adapterFor,
  enabledSources,
  SOURCE_LABELS,
  type SourceEpisode,
  type SourceSeason,
  searchAll,
} from '@/danmaku/sources'
import { getPlatform } from '@/platform'
import { usePlayerCommands } from '@/player/commands'
import { useFullscreenPortalContainer } from '@/player/fullscreenPortal'
import { usePlayerStore } from '@/store/playerStore'
import {
  GOLD,
  GREEN,
  hardShadow,
  INK,
  inkHold,
  inkHoldOn,
  LINE_STRONG,
  LINE_SUBTLE,
  MONO,
  PAPER,
  VERMILION,
} from '@/theme/theme'
import { InkLoadingTicks, InkNotice, InkPanelHeader } from '@/ui/ink'
import { ChevronUpIcon } from './icons'
import { errorMessage, usePreserveModalFocus } from './shared'

const LocalTab = ({ onDone }: { onDone: () => void }) => {
  const commands = usePlayerCommands()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const handlePick = async () => {
    setError(null)
    setLoading(true)
    const beforeSource = usePlayerStore.getState().danmakuSource
    try {
      await commands.loadDanmakuFromFile()
      if (usePlayerStore.getState().danmakuSource !== beforeSource) {
        onDone()
      }
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setLoading(false)
    }
  }

  return (
    <Stack spacing={2}>
      <Typography variant="body2" color="text.secondary">
        从本地导入弹幕文件（支持 Bilibili XML 与 JSON）。
      </Typography>

      {/* Drop zone */}
      <Box
        component="button"
        type="button"
        onClick={handlePick}
        disabled={loading}
        sx={{
          appearance: 'none',
          cursor: 'pointer',
          padding: '20px',
          border: `2px dashed ${alpha(PAPER, 0.3)}`,
          background: 'transparent',
          color: alpha(PAPER, 0.6),
          fontSize: 12,
          fontWeight: 700,
          transition: 'border 0ms, color 0ms',
          '&:hover': {
            borderColor: PAPER,
            color: PAPER,
          },
        }}
      >
        {loading ? (
          <Box sx={{ display: 'flex', justifyContent: 'center' }}>
            <InkLoadingTicks size={6} />
          </Box>
        ) : (
          '选择弹幕文件 (.xml / .json) · 或拖入'
        )}
      </Box>

      {error && <InkNotice tone="error">{error}</InkNotice>}
    </Stack>
  )
}

/** Stable key across sources (season ids are only unique per source). */
const seasonKey = (season: SourceSeason): string =>
  `${season.source}:${season.id}`

const OnlineTab = ({ onDone }: { onDone: () => void }) => {
  const prefill = usePlayerStore((s) => s.danmakuSearchPrefill)
  const dialogOpen = usePlayerStore((s) => s.danmakuDialogOpen)
  const mediaKey = usePlayerStore((s) => s.media?.path ?? s.media?.url ?? '')
  const [keyword, setKeyword] = useState('')
  const [searching, setSearching] = useState(false)
  const [results, setResults] = useState<SourceSeason[]>([])
  const [searched, setSearched] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [expanded, setExpanded] = useState<string | null>(null)
  const [episodes, setEpisodes] = useState<Record<string, SourceEpisode[]>>({})
  const [loadingSeason, setLoadingSeason] = useState<string | null>(null)
  const [fetchingId, setFetchingId] = useState<string | null>(null)

  const inputRef = useRef<HTMLInputElement | null>(null)
  const targetEpisodeRef = useRef<HTMLButtonElement | null>(null)
  const searchingRef = useRef(false)
  // The prefill we have already acted on — the dialog stays mounted between
  // opens, so this is what stops a re-search storm on every re-render.
  const handledRef = useRef<string | null>(null)
  const lastMediaRef = useRef(mediaKey)
  const episodesRef = useRef(episodes)
  episodesRef.current = episodes

  // Clear stale search results from a previous video when switching media.
  useEffect(() => {
    if (lastMediaRef.current === mediaKey) return
    lastMediaRef.current = mediaKey
    handledRef.current = null
    setKeyword('')
    setResults([])
    setSearched(false)
    setError(null)
    setExpanded(null)
  }, [mediaKey])

  // Auto-focus (and select any prefilled keyword) whenever the dialog opens so
  // the user can immediately type a show name and press Enter.
  useEffect(() => {
    if (!dialogOpen) return
    const timer = window.setTimeout(() => {
      const el = inputRef.current
      if (!el) return
      el.focus()
      if (el.value) el.select()
    }, 30)
    return () => window.clearTimeout(timer)
  }, [dialogOpen, prefill])

  const loadEpisodes = useCallback(async (season: SourceSeason) => {
    const key = seasonKey(season)
    if (episodesRef.current[key]) return
    setLoadingSeason(key)
    try {
      const list = await adapterFor(season.source).episodes(season)
      setEpisodes((prev) => ({ ...prev, [key]: list }))
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setLoadingSeason(null)
    }
  }, [])

  const runSearch = useCallback(
    async (raw: string) => {
      const trimmed = raw.trim()
      if (!trimmed || searchingRef.current) return
      searchingRef.current = true
      setSearching(true)
      setError(null)
      try {
        const settings = usePlayerStore.getState().danmakuSettings
        const sources = enabledSources(settings, getPlatform().isTauri)
        const seasons = await searchAll(trimmed, sources, 0)
        setResults(seasons)
        setSearched(true)
        // Expand the season the shared matcher would have chosen, so the
        // episode grid for the likely show is on screen immediately.
        const best = chooseSeason(seasons, trimmed, trimmed)
        setExpanded(best ? seasonKey(best) : null)
        if (best) void loadEpisodes(best)
      } catch (e) {
        setError(errorMessage(e))
        setResults([])
        setSearched(true)
      } finally {
        setSearching(false)
        searchingRef.current = false
      }
    },
    [loadEpisodes]
  )

  // The automatic matcher hands us a keyword + the episode it wanted; open
  // pre-searched so the user only has to click the right episode. When no
  // keyword could be parsed, clear stale results so the user gets a clean box.
  useEffect(() => {
    if (!dialogOpen || !prefill) return
    const key = `${mediaKey}|${prefill.keyword}|${prefill.targetEpisode ?? 0}|${prefill.note ?? ''}`
    if (handledRef.current === key) return
    handledRef.current = key
    setKeyword(prefill.keyword)
    if (prefill.keyword.trim()) {
      void runSearch(prefill.keyword)
    } else {
      setResults([])
      setSearched(false)
      setError(null)
      setExpanded(null)
    }
  }, [dialogOpen, prefill, mediaKey, runSearch])

  const handlePickEpisode = async (season: SourceSeason, ep: SourceEpisode) => {
    if (fetchingId !== null) return
    const expectedMediaKey = mediaKey
    setFetchingId(`${ep.source}:${ep.id}`)
    setError(null)
    try {
      const comments = await adapterFor(ep.source).comments(ep)
      const store = usePlayerStore.getState()
      const currentMediaKey = store.media?.path ?? store.media?.url ?? ''
      if (currentMediaKey !== expectedMediaKey) return
      store.setComments(comments, {
        label: `${season.title} · ${ep.title}`,
        count: comments.length,
      })
      // This is the only place a human picks a season + episode by hand, so it
      // is where the file-name shape becomes known. The next file of the same
      // batch then mounts without asking (see `filenameRules`).
      const path = store.media?.path
      if (path && store.danmakuSettings.learnFilenamePatterns) {
        // Learn the LOCAL episode number from the file name, not the source's
        // number: sequels are often numbered absolutely there (S2E11 = 35), and
        // a rule looking for `35` in `Show - 11` could never fire again.
        const parsedEpisode =
          episodeFromFilename(path) || prefill?.targetEpisode || 0
        const pickedEpisode = Number(ep.episodeNumber)
        // When `parseReleaseName` returned 0 (custom naming like `[Group] Show [10]`),
        // try the picked episode number — `learnRule` only succeeds if that
        // exact integer appears as a standalone candidate digit run in `path`.
        const localEpisode =
          parsedEpisode > 0
            ? parsedEpisode
            : Number.isInteger(pickedEpisode) && pickedEpisode > 0
              ? pickedEpisode
              : 0
        const rule = localEpisode
          ? learnRule({
              filePath: path,
              episode: localEpisode,
              season: {
                source: season.source,
                bangumiId: season.id,
                title: season.title,
                episodeCount: season.episodeCount,
              },
            })
          : null
        if (rule) {
          store.addFilenameRule(rule)
          store.showOsd('已记住此命名格式 · 下次自动匹配', '📐')
        }
      }
      onDone()
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setFetchingId(null)
    }
  }

  // Which season the shared matcher considers the best title match.
  const bestSeasonId = useMemo(() => {
    if (results.length === 0) return null
    const probe = keyword.trim() || prefill?.keyword || ''
    const best = chooseSeason(results, probe, probe)
    return best ? seasonKey(best) : null
  }, [results, keyword, prefill])

  const target = prefill?.targetEpisode ?? 0

  // When a long season expands (or finishes loading), scroll the predicted
  // target episode into view so the user doesn't have to hunt down a 100+ grid.
  useEffect(() => {
    if (!dialogOpen || !expanded || loadingSeason === expanded || target <= 0) {
      return
    }
    const list = episodes[expanded]
    if (!list?.length) return
    const raf = window.requestAnimationFrame(() => {
      targetEpisodeRef.current?.scrollIntoView({ block: 'nearest' })
    })
    return () => window.cancelAnimationFrame(raf)
  }, [dialogOpen, expanded, loadingSeason, episodes, target])

  const episodeLabel = (ep: SourceEpisode): string =>
    typeof ep.episodeNumber === 'number'
      ? `第${ep.episodeNumber}集`
      : ep.title || String(ep.episodeNumber)

  return (
    <Stack spacing={2}>
      {prefill?.note && (
        <Box
          sx={{
            border: `2px solid ${GOLD}`,
            background: alpha(GOLD, 0.08),
            color: GOLD,
            fontSize: 12,
            fontWeight: 700,
            padding: '8px 10px',
          }}
        >
          {prefill.note}
          {target > 0 ? ` · 猜测第 ${target} 集` : ''}
        </Box>
      )}

      {/* Search row — bordered input box + button as siblings (per design). */}
      <Box sx={{ display: 'flex', gap: '8px' }}>
        <Box
          sx={{
            flex: 1,
            display: 'flex',
            alignItems: 'center',
            border: `2px solid ${PAPER}`,
            background: alpha(PAPER, 0.06),
            padding: '0 12px',
            height: 44,
            gap: '8px',
          }}
        >
          <Typography
            sx={{
              fontFamily: MONO,
              fontSize: 12,
              fontWeight: 700,
              color: VERMILION,
              whiteSpace: 'nowrap',
              flexShrink: 0,
            }}
          >
            SEARCH
          </Typography>

          <TextField
            fullWidth
            inputRef={inputRef}
            placeholder="搜索番剧 / Search anime…"
            value={keyword}
            onChange={(e) => setKeyword(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void runSearch(keyword)
            }}
            variant="standard"
            slotProps={{
              input: {
                disableUnderline: true,
                sx: {
                  fontSize: 14,
                  fontWeight: 700,
                  color: PAPER,
                  '&::placeholder': {
                    color: alpha(PAPER, 0.4),
                    opacity: 1,
                  },
                },
              },
            }}
          />
        </Box>

        <Box
          component="button"
          type="button"
          onClick={() => void runSearch(keyword)}
          disabled={searching || !keyword.trim()}
          sx={{
            appearance: 'none',
            cursor: 'pointer',
            padding: '0 26px',
            border: `2px solid ${VERMILION}`,
            background: VERMILION,
            color: PAPER,
            fontSize: 14,
            fontWeight: 900,
            boxShadow: hardShadow(4, PAPER),
            transition: 'background 0ms, color 0ms',
            flexShrink: 0,
            '&:hover:not(:disabled)': {
              background: PAPER,
              color: VERMILION,
            },
            '&:disabled': {
              opacity: 0.4,
            },
          }}
        >
          {searching ? <InkLoadingTicks size={4} /> : '搜索'}
        </Box>
      </Box>

      {error && <InkNotice tone="error">{error}</InkNotice>}

      {searching && (
        <Stack alignItems="center" sx={{ py: 4 }}>
          <InkLoadingTicks size={7} />
        </Stack>
      )}

      {!searching && searched && results.length === 0 && !error && (
        <Typography
          sx={{
            py: 4,
            textAlign: 'center',
            fontSize: 12,
            color: alpha(PAPER, 0.5),
          }}
        >
          未找到相关结果 / No results
        </Typography>
      )}

      {!searching && results.length > 0 && (
        <Stack spacing={1} sx={{ maxHeight: 360, overflowY: 'auto' }}>
          {results.map((season) => {
            const key = seasonKey(season)
            const isExpanded = expanded === key
            const isBest = key === bestSeasonId
            const list = episodes[key]
            const loading = loadingSeason === key

            return isExpanded ? (
              // Expanded card
              <Box
                key={key}
                sx={{
                  border: `3px solid ${isBest ? GREEN : PAPER}`,
                  padding: '12px',
                  display: 'flex',
                  flexDirection: 'column',
                  gap: '8px',
                  position: 'relative',
                }}
              >
                {isBest && (
                  <Box
                    sx={{
                      position: 'absolute',
                      top: -10,
                      right: 8,
                      padding: '2px 6px',
                      border: `2px solid ${GREEN}`,
                      background: INK,
                      fontFamily: MONO,
                      fontSize: 9,
                      fontWeight: 700,
                      color: GREEN,
                      letterSpacing: '0.08em',
                    }}
                  >
                    BEST MATCH
                  </Box>
                )}

                {/* Title + metadata row */}
                <Stack sx={{ flex: 1, minWidth: 0, gap: 0.5 }}>
                  <Typography
                    sx={{
                      fontSize: 15,
                      fontWeight: 900,
                      color: PAPER,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      display: '-webkit-box',
                      WebkitLineClamp: 2,
                      WebkitBoxOrient: 'vertical',
                    }}
                  >
                    {season.title}
                  </Typography>

                  <Stack
                    direction="row"
                    alignItems="center"
                    gap={1}
                    sx={{ flexWrap: 'wrap' }}
                  >
                    <Typography
                      sx={{
                        fontFamily: MONO,
                        fontSize: 9,
                        fontWeight: 700,
                        letterSpacing: '0.08em',
                        color: GOLD,
                        border: `1px solid ${alpha(GOLD, 0.7)}`,
                        padding: '0 4px',
                      }}
                    >
                      {SOURCE_LABELS[season.source]}
                    </Typography>
                    <Typography
                      sx={{
                        fontSize: 10,
                        fontWeight: 700,
                        color: alpha(PAPER, 0.6),
                      }}
                    >
                      {season.typeDescription || season.type}
                    </Typography>
                    {Number.isFinite(season.year) && (
                      <Typography
                        sx={{
                          fontFamily: MONO,
                          fontSize: 10,
                          fontWeight: 700,
                          color: alpha(PAPER, 0.5),
                        }}
                      >
                        {season.year}
                      </Typography>
                    )}
                    <Typography
                      sx={{
                        fontFamily: MONO,
                        fontSize: 10,
                        fontWeight: 700,
                        color: alpha(PAPER, 0.5),
                      }}
                    >
                      {season.episodeCount} 集
                    </Typography>
                  </Stack>
                </Stack>

                {/* Episodes grid — loaded on demand for this season */}
                {loading && (
                  <Stack alignItems="center" sx={{ py: 2 }}>
                    <InkLoadingTicks size={5} />
                  </Stack>
                )}

                {!loading &&
                  list &&
                  (() => {
                    const resolvedTarget =
                      target > 0 ? resolveEpisodeTarget(list, target) : null
                    return (
                      <Box
                        sx={{
                          display: 'grid',
                          gridTemplateColumns: 'repeat(4, 1fr)',
                          gap: '6px',
                        }}
                      >
                        {list.map((ep) => {
                          const isTarget = resolvedTarget
                            ? ep.id === resolvedTarget.episode.id
                            : target > 0 &&
                              String(ep.episodeNumber) === String(target)
                          const isFetching =
                            fetchingId === `${ep.source}:${ep.id}`
                          // The visible label is swapped for loading ticks while
                          // this cell fetches, which used to leave it nameless.
                          const label = episodeLabel(ep)
                          return (
                            <Box
                              key={`${ep.source}:${ep.id}`}
                              ref={isTarget ? targetEpisodeRef : undefined}
                              component="button"
                              type="button"
                              onClick={() => void handlePickEpisode(season, ep)}
                              disabled={fetchingId !== null}
                              title={ep.title}
                              aria-label={
                                ep.title && ep.title !== label
                                  ? `${label} ${ep.title}`
                                  : label
                              }
                              sx={{
                                appearance: 'none',
                                cursor: 'pointer',
                                padding: '7px 4px',
                                border: `2px solid ${
                                  isTarget ? VERMILION : 'transparent'
                                }`,
                                boxShadow: isFetching
                                  ? hardShadow(3)
                                  : isTarget
                                    ? `inset 3px 0 0 ${VERMILION}, inset 0 0 0 1px ${alpha(PAPER, 0.22)}`
                                    : `inset 0 0 0 1px ${alpha(PAPER, 0.22)}`,
                                background: isFetching
                                  ? VERMILION
                                  : isTarget
                                    ? alpha(VERMILION, 0.18)
                                    : 'transparent',
                                color: isFetching
                                  ? PAPER
                                  : isTarget
                                    ? VERMILION
                                    : alpha(PAPER, 0.8),
                                fontSize: 11,
                                fontWeight: 700,
                                transition:
                                  'border-color 0ms, background 0ms, color 0ms, box-shadow 0ms',
                                display: 'flex',
                                alignItems: 'center',
                                justifyContent: 'center',
                                minHeight: 28,
                                '&:hover:not(:disabled)': {
                                  borderColor: isTarget ? VERMILION : PAPER,
                                  background: PAPER,
                                  color: INK,
                                },
                                '&:focus-visible': {
                                  outline: `2px solid ${VERMILION}`,
                                  outlineOffset: '2px',
                                },
                                '&:disabled': {
                                  opacity: 0.5,
                                },
                              }}
                            >
                              {isFetching ? (
                                <InkLoadingTicks size={3} />
                              ) : (
                                episodeLabel(ep)
                              )}
                            </Box>
                          )
                        })}
                      </Box>
                    )
                  })()}

                {/* Collapse button */}
                <Box
                  component="button"
                  type="button"
                  onClick={() => setExpanded(null)}
                  sx={{
                    appearance: 'none',
                    cursor: 'pointer',
                    padding: '4px 8px',
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: '4px',
                    border: `2px solid ${alpha(PAPER, 0.22)}`,
                    background: 'transparent',
                    color: alpha(PAPER, 0.6),
                    fontSize: 11,
                    fontWeight: 700,
                    transition: 'border-color 0ms, color 0ms',
                    alignSelf: 'flex-start',
                    marginTop: '4px',
                    '&:hover': { borderColor: PAPER, color: PAPER },
                  }}
                >
                  <ChevronUpIcon size={10} />
                  收起
                </Box>
              </Box>
            ) : (
              // Collapsed row
              <Box
                key={key}
                component="button"
                type="button"
                onClick={() => {
                  setExpanded(key)
                  void loadEpisodes(season)
                }}
                sx={{
                  appearance: 'none',
                  cursor: 'pointer',
                  padding: '9px 11px',
                  border: isBest ? `3px solid ${GREEN}` : LINE_SUBTLE,
                  background: 'transparent',
                  color: alpha(PAPER, 0.8),
                  fontSize: 12,
                  fontWeight: 700,
                  display: 'flex',
                  alignItems: 'center',
                  gap: 1,
                  transition: 'border 0ms, background 0ms',
                  '&:hover': {
                    border: LINE_STRONG,
                    background: alpha(PAPER, 0.06),
                  },
                }}
              >
                <Stack
                  sx={{ flex: 1, minWidth: 0, gap: 0.5, textAlign: 'left' }}
                >
                  <Typography
                    sx={{
                      fontSize: 13,
                      fontWeight: 700,
                      color: PAPER,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {season.title}
                  </Typography>
                  <Stack direction="row" alignItems="center" gap={0.75}>
                    <Typography
                      component="span"
                      sx={{
                        fontFamily: MONO,
                        fontSize: 9,
                        fontWeight: 700,
                        letterSpacing: '0.08em',
                        color: GOLD,
                        border: `1px solid ${alpha(GOLD, 0.7)}`,
                        padding: '0 4px',
                      }}
                    >
                      {SOURCE_LABELS[season.source]}
                    </Typography>
                    <Typography
                      component="span"
                      sx={{
                        fontFamily: MONO,
                        fontSize: 10,
                        fontWeight: 700,
                        color: alpha(PAPER, 0.5),
                      }}
                    >
                      {season.typeDescription || season.type}
                      {Number.isFinite(season.year) ? ` · ${season.year}` : ''}
                      {' · '}
                      {season.episodeCount} 集
                    </Typography>
                  </Stack>
                </Stack>

                <Typography
                  sx={{
                    fontSize: 12,
                    color: alpha(PAPER, 0.5),
                    flexShrink: 0,
                  }}
                >
                  ▸
                </Typography>
              </Box>
            )
          })}
        </Stack>
      )}
    </Stack>
  )
}
export const DanmakuSourceDialog = () => {
  const open = usePlayerStore((s) => s.danmakuDialogOpen)
  const setDanmakuDialogOpen = usePlayerStore((s) => s.setDanmakuDialogOpen)
  const prefill = usePlayerStore((s) => s.danmakuSearchPrefill)
  const container = useFullscreenPortalContainer()
  const [tab, setTab] = useState<0 | 1>(1)
  const paperRef = useRef<HTMLDivElement | null>(null)
  const handlePaperBlurCapture = usePreserveModalFocus(open, paperRef)

  // Opened by the automatic matcher → always land on the online tab, which is
  // where the pre-searched results are.
  useEffect(() => {
    if (open && prefill) setTab(1)
  }, [open, prefill])

  const close = () => setDanmakuDialogOpen(false)

  return (
    <Dialog
      open={open}
      onClose={close}
      onDoubleClick={(e) => e.stopPropagation()}
      slotProps={{
        root: { container },
        paper: {
          ref: paperRef,
          tabIndex: -1,
          onBlurCapture: handlePaperBlurCapture,
          sx: {
            width: 760,
            maxWidth: '90vw',
            maxHeight: '80vh',
            outline: 'none',
          },
        },
      }}
    >
      <Stack sx={{ height: '100%' }}>
        {/* Header */}
        <InkPanelHeader kicker="DANMAKU SOURCE" zh="挂载弹幕" onClose={close} />

        {/* Tab buttons */}
        <Stack direction="row" sx={{ borderBottom: LINE_STRONG }}>
          {[
            { value: 1 as const, label: '在线搜索 · 多源' },
            { value: 0 as const, label: '本地文件 · XML / JSON' },
          ].map((btn) => (
            <Box
              key={btn.value}
              component="button"
              type="button"
              onClick={() => setTab(btn.value)}
              sx={{
                appearance: 'none',
                flex: 1,
                cursor: 'pointer',
                padding: '12px 16px',
                border: 0,
                // Constant 3px top accent replaces the old 3px bottom edge that
                // stacked with the container's 2px rule into a 5px white bar.
                borderTop: `3px solid ${
                  tab === btn.value ? VERMILION : 'transparent'
                }`,
                background: tab === btn.value ? PAPER : 'transparent',
                color: tab === btn.value ? INK : alpha(PAPER, 0.6),
                fontSize: 12,
                fontWeight: 700,
                transition: 'background-color 0ms, color 0ms, border-color 0ms',
                '&:hover': {
                  background: tab === btn.value ? PAPER : alpha(PAPER, 0.06),
                },
              }}
            >
              {btn.label}
            </Box>
          ))}
        </Stack>

        {/* Content */}
        <Box
          sx={{
            flex: 1,
            overflowY: 'auto',
            padding: '16px',
          }}
        >
          {tab === 0 ? (
            <LocalTab onDone={close} />
          ) : (
            <OnlineTab onDone={close} />
          )}
        </Box>

        {/* Footer */}
        <Stack
          direction="row"
          alignItems="center"
          sx={{
            borderTop: LINE_STRONG,
            padding: '12px 16px',
            gap: 1,
          }}
        >
          <Typography
            sx={{
              fontSize: 11,
              fontWeight: 700,
              color: alpha(PAPER, 0.5),
              flex: 1,
            }}
          >
            同名 .xml / .json 会在打开视频时自动挂载
          </Typography>

          <Box
            component="button"
            type="button"
            onClick={close}
            sx={{
              appearance: 'none',
              cursor: 'pointer',
              padding: '7px 16px',
              ...inkHold(2),
              background: 'transparent',
              color: alpha(PAPER, 0.8),
              fontSize: 12,
              fontWeight: 700,
              transition: 'border-color 0ms, color 0ms, box-shadow 0ms',
              '&:hover': { ...inkHoldOn(PAPER), color: PAPER },
            }}
          >
            取消
          </Box>
        </Stack>
      </Stack>
    </Dialog>
  )
}
