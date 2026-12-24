import {
  useCallback, useEffect, useRef, useState,
  type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent,
} from 'react'
import {
  api, expired, friendly,
  type ActionFields, type Card, type CardsPage, type PostsPage,
} from '../../api'
import { Capsule } from '../../components/Capsule'
import { ClearedArtwork } from '../../components/ClearedArtwork'
import { ChannelSelect } from '../../components/ChannelSelect'
import { SemanticSearch } from '../../components/SemanticSearch'
import { Actions, useActions } from '../../context'
import { ActionForm } from '../../ui'
import { capitalize } from '../../utils'
import { ACTION, postStateLabel } from '../../labels'
import { AppLink, AppThumb, Empty, FilterChip, PageHeader } from '../components'
import { formatShortDateTime } from '../../time'

interface Filters {
  search: string
  state: string
  nsfw: string
  ai: string
  sent: string
}

const initialFilters: Filters = { search: '', state: '', nsfw: '', ai: '', sent: '' }

function query(filters: Filters): string {
  const params = new URLSearchParams({ per_page: '24' })
  if (filters.search.trim()) params.set('search', filters.search.trim())
  if (filters.state) params.set('state', filters.state)
  if (filters.nsfw) params.set('nsfw', filters.nsfw)
  if (filters.ai) params.set('ai', filters.ai)
  if (filters.sent) params.set('sent', filters.sent)
  return params.toString()
}

export function Posts() {
  const page = useActions()
  const [filters, setFilters] = useState<Filters>(initialFilters)
  const [applied, setApplied] = useState<Filters>(initialFilters)
  const [data, setData] = useState<PostsPage>()
  const [cards, setCards] = useState<Card[]>([])
  const [cursor, setCursor] = useState<string | null>(null)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(true)
  const [moreBusy, setMoreBusy] = useState(false)
  const [revision, setRevision] = useState(0)
  const [selecting, setSelecting] = useState(false)
  const [selected, setSelected] = useState<Set<number>>(new Set())
  const [queueChannel, setQueueChannel] = useState('')
  const [sheetOpen, setSheetOpen] = useState(false)
  const [semanticActive, setSemanticActive] = useState(false)
  const request = useRef<AbortController | null>(null)
  const refresh = useCallback(() => setRevision((value) => value + 1), [])

  useEffect(() => {
    const controller = new AbortController()
    request.current?.abort()
    request.current = controller
    setBusy(true)
    setError('')
    api<PostsPage>('/posts?' + query(applied), { signal: controller.signal }).then((result) => {
      if (controller.signal.aborted) return
      setData(result)
      setCards(result.cards)
      setCursor(result.next_cursor)
    }).catch((next) => {
      if (controller.signal.aborted) return
      if (expired(next)) page.expire()
      else setError(friendly(next))
    }).finally(() => {
      if (!controller.signal.aborted) setBusy(false)
    })
    return () => controller.abort()
  }, [applied, revision])

  function cancelSelection() {
    setSelecting(false)
    setSelected(new Set())
  }

  useEffect(() => {
    cancelSelection()
  }, [applied])

  useEffect(() => {
    if (!semanticActive) return
    cancelSelection()
    setSheetOpen(false)
  }, [semanticActive])

  async function more() {
    if (!cursor || moreBusy) return
    setMoreBusy(true)
    try {
      const result = await api<CardsPage>('/posts/cards?' + query(applied) + '&cursor=' + encodeURIComponent(cursor))
      const seen = new Set(cards.map((card) => card.id))
      setCards(cards.concat(result.cards.filter((card) => !seen.has(card.id))))
      setCursor(result.next_cursor)
    } catch (next) {
      if (expired(next)) page.expire()
      else setError(friendly(next))
    } finally {
      setMoreBusy(false)
    }
  }

  function apply(next: Filters) {
    setFilters(next)
    setApplied(next)
  }

  function toggle(id: number) {
    setSelected((current) => {
      const next = new Set(current)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const bulkFields: ActionFields = { back: '/posts' }
  for (const id of selected) bulkFields['sel_' + id] = 'on'
  if (queueChannel) bulkFields.channel = queueChannel
  const activeCount = [
    applied.state !== 'all',
    applied.nsfw !== '',
    applied.ai !== '',
    applied.sent !== 'all',
    applied.search.trim() !== '',
  ].filter(Boolean).length
  function showAllPosts() {
    apply({ search: '', state: 'all', nsfw: '', ai: '', sent: 'all' })
  }

  return <Actions.Provider value={{ ...page, refresh }}>
    <div className="app-stack">
      <PageHeader eyebrow="Saved artwork" title="Posts"
        actions={<button type="button" className="ghost small" onClick={() => {
          if (selecting) cancelSelection()
          else setSelecting(true)
        }}>{selecting ? 'Done' : 'Select'}</button>} />
      <form className="app-filters" onSubmit={(event) => { event.preventDefault(); apply(filters) }}>
        <input type="search" aria-label="Search title, tags, artist" placeholder="Search title, tags, artist" value={filters.search}
          onChange={(event) => setFilters({ ...filters, search: event.target.value })} />
        <button type="submit">Search</button>
      </form>

      <div className="app-filter-row">
        <button type="button" className="app-filter-button" aria-expanded={sheetOpen}
          aria-controls="app-filter-panel" onClick={() => setSheetOpen((open) => !open)}>
          Filters{activeCount > 0 ? ' · ' + activeCount : ''}
        </button>
        {activeCount > 0 && <button type="button" className="ghost small"
          onClick={showAllPosts}>Clear filters</button>}
        <span className="hint">{data && !semanticActive
          ? data.archive_total === 0 || data.total === data.archive_total
            ? `${data.total} post${data.total === 1 ? '' : 's'}`
            : `${data.total} of ${data.archive_total} posts`
          : ''}</span>
      </div>

      <SemanticSearch key={query(applied)} enabled={Boolean(data?.embeddings_enabled)}
        onActiveChange={setSemanticActive}
        renderCards={(resultCards) => <div className="app-posts">
          {resultCards.map((card) => <PostCard key={card.id} card={card} selecting={false} selected={false}
            onToggle={() => {}} onLongPress={() => {}} />)}
        </div>} />

      {sheetOpen && <section className="app-filter-panel" id="app-filter-panel" aria-label="Filters">
        <div className="app-row">
          <strong>Filters</strong>
          <button type="button" className="ghost small" onClick={() => setSheetOpen(false)}>Close</button>
        </div>
        <p className="hint">The default view hides sent and rejected posts. Clear filters shows the full archive.</p>
        <div className="app-chips" aria-label="Post state">
          <FilterChip active={!applied.state} onClick={() => apply({ ...filters, state: '' })}>Not rejected</FilterChip>
          <FilterChip active={applied.state === 'all'} onClick={() => apply({ ...filters, state: 'all' })}>Any</FilterChip>
          {(data?.states ?? []).map((state) => <FilterChip key={state} active={applied.state === state}
            onClick={() => apply({ ...filters, state })}>{postStateLabel(state)}</FilterChip>)}
        </div>
        <div className="app-chips" aria-label="Content filters">
          <FilterChip active={!applied.nsfw} onClick={() => apply({ ...filters, nsfw: '' })}>Any rating</FilterChip>
          <FilterChip active={applied.nsfw === 'yes'} onClick={() => apply({ ...filters, nsfw: 'yes' })}>NSFW</FilterChip>
          <FilterChip active={applied.nsfw === 'no'} onClick={() => apply({ ...filters, nsfw: 'no' })}>SFW</FilterChip>
          <FilterChip active={applied.sent === 'all'} onClick={() => apply({ ...filters, sent: applied.sent === 'all' ? '' : 'all' })}>Sent</FilterChip>
        </div>
        <div className="app-chips" aria-label="AI artwork filter">
          <span className="app-filter-label">AI artwork</span>
          <FilterChip active={!applied.ai} onClick={() => apply({ ...filters, ai: '' })}>All</FilterChip>
          <FilterChip active={applied.ai === 'yes'} onClick={() => apply({ ...filters, ai: 'yes' })}>Show only</FilterChip>
          <FilterChip active={applied.ai === 'no'} onClick={() => apply({ ...filters, ai: 'no' })}>Hide</FilterChip>
        </div>
        <button type="button" className="app-filter-apply" onClick={() => setSheetOpen(false)}>
          Show {data ? data.total : ''} posts
        </button>
      </section>}

      {!semanticActive && selecting && <section className="app-bulkbar" aria-label="Bulk actions">
        <div className="app-row">
          <strong role="status">{selected.size} selected</strong>
          <button type="button" className="ghost small" onClick={() => setSelected(new Set(cards.map((card) => card.id)))}>All loaded</button>
          <button type="button" className="ghost small" onClick={cancelSelection}>Cancel</button>
        </div>
        <ActionForm action="/posts" fields={bulkFields} className="app-bulk-actions" onSaved={cancelSelection}>
          <button name="action" value="approve" disabled={selected.size === 0}>Approve</button>
          <button name="action" value="reject" className="ghost" disabled={selected.size === 0}>Reject</button>
          <button name="action" value="nsfw_yes" className="ghost" disabled={selected.size === 0}>NSFW</button>
          <button name="action" value="nsfw_no" className="ghost" disabled={selected.size === 0}>SFW</button>
          <button name="action" value="nsfw_auto" className="ghost" disabled={selected.size === 0}>Auto</button>
          <ChannelSelect channels={data?.channels ?? []} name="channel" aria-label="Channel"
            emptyLabel="Choose a channel" value={queueChannel}
            onChange={(event) => setQueueChannel(event.target.value)} />
          <button name="action" value="queue" disabled={selected.size === 0 || !queueChannel}>{ACTION.addToQueue}</button>
          <button name="action" value="delete" className="ghost" disabled={selected.size === 0}
            data-confirm="Delete the selected posts and their media links?">Delete</button>
        </ActionForm>
        <p className="hint">Tap posts to select them. Long-press works too.</p>
      </section>}

      {!semanticActive && error && <div className="app-error" role="alert">{error} <button className="ghost small" onClick={refresh}>Retry</button></div>}
      {!semanticActive && (busy && cards.length === 0 ? <p className="hint">Loading…</p> : cards.length === 0 && !error
        ? <Empty>{data && data.archive_total > 0
          ? <>No posts match these filters. <button type="button" className="ghost small"
            onClick={showAllPosts}>Show all posts</button></>
          : 'No posts yet.'}</Empty>
        : <div className="app-posts">
          {cards.map((card) => <PostCard key={card.id} card={card} selecting={selecting}
            selected={selected.has(card.id)}
            onToggle={() => toggle(card.id)}
            onLongPress={() => {
              setSelecting(true)
              setSelected((current) => new Set(current).add(card.id))
            }} />)}
        </div>)}
      {!semanticActive && cursor && <button type="button" className="app-more" onClick={more} disabled={moreBusy}>
        {moreBusy ? 'Loading…' : 'Load more'}
      </button>}
    </div>
  </Actions.Provider>
}

export function PostCard({ card, selecting, selected, onToggle, onLongPress }: {
  card: Card
  selecting: boolean
  selected: boolean
  onToggle: () => void
  onLongPress: () => void
}) {
  const timer = useRef(0)
  const origin = useRef<{ x: number; y: number } | null>(null)
  const longPressed = useRef(false)
  const [revealed, setRevealed] = useState(false)

  useEffect(() => () => window.clearTimeout(timer.current), [])

  function cancelTimer() {
    window.clearTimeout(timer.current)
    origin.current = null
  }

  function down(event: ReactPointerEvent<HTMLElement>) {
    if (event.pointerType === 'mouse' && event.button !== 0) return
    longPressed.current = false
    origin.current = { x: event.clientX, y: event.clientY }
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => {
      longPressed.current = true
      try { navigator.vibrate?.(10) } catch { /* not supported */ }
      onLongPress()
    }, 500)
  }

  function move(event: ReactPointerEvent<HTMLElement>) {
    const start = origin.current
    if (start && (Math.abs(event.clientX - start.x) > 10 || Math.abs(event.clientY - start.y) > 10)) {
      cancelTimer()
    }
  }

  function click(event: ReactMouseEvent<HTMLElement>) {
    if (longPressed.current) {
      event.preventDefault()
      event.stopPropagation()
      longPressed.current = false
      return
    }
    if (selecting) {
      event.preventDefault()
      event.stopPropagation()
      onToggle()
    }
  }

  return <article
    className={'app-post-card' + (card.delivered ? ' pushed' : '') + (selected ? ' selected' : '')}
    onPointerDown={down} onPointerMove={move} onPointerUp={cancelTimer}
    onPointerCancel={cancelTimer} onPointerLeave={cancelTimer}
    onClickCapture={click}
    onContextMenu={(event) => { if (selecting || longPressed.current) event.preventDefault() }}>
    {selecting && <button type="button" className="app-select-dot"
      aria-label={'Select post #' + card.id} aria-pressed={selected}>{selected ? '✓' : ''}</button>}
    <div className="app-post-thumb">
      <AppLink className="app-post-thumb-link" to={'/posts/' + card.id} aria-label={'Open post #' + card.id}>
        {card.thumb
          ? <AppThumb hash={card.thumb} />
          : card.state === 'rejected' && card.media_count === 0
            ? <ClearedArtwork />
            : <span className="app-noimg">No media</span>}
        {card.media_count > 1 && <span className="app-count">{card.media_count}</span>}
      </AppLink>
      {card.nsfw && (revealed
        ? <button type="button" className="app-thumb-toggle" aria-label={'Hide NSFW thumbnail for post #' + card.id}
          onClick={() => setRevealed(false)}>Hide</button>
        : <div className="app-thumb-cover">
          <span>Sensitive</span>
          <button type="button" aria-label={'Show NSFW thumbnail for post #' + card.id}
            onClick={() => setRevealed(true)}>Show</button>
        </div>)}
    </div>
    <div className="app-post-meta">
      <div className="app-post-status">
        <AppLink className="app-post-id" to={'/posts/' + card.id}>#{card.id}</AppLink>
        <Capsule state={card.state} sent={card.delivered > 0} nsfw={card.nsfw} ai={card.ai_generated} />
      </div>
      <h3 className="app-post-title">
        <AppLink to={'/posts/' + card.id}>{card.title || card.snippet || 'Untitled'}</AppLink>
      </h3>
      <div className="app-post-byline hint">{card.artist || card.source}</div>
      <div className="app-post-date hint">{formatShortDateTime(card.imported_at)}</div>
    </div>
  </article>
}
