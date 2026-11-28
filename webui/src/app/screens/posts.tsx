import { useEffect, useRef, useState } from 'react'
import { api, expired, friendly, type Card, type CardsPage, type PostsPage } from '../../api'
import { Badge } from '../../components/Badge'
import { useActions } from '../../context'
import { AppLink, AppThumb, Empty, FilterChip } from '../components'

interface Filters {
  search: string
  state: string
  nsfw: string
  sent: string
}

const initialFilters: Filters = { search: '', state: '', nsfw: '', sent: '' }

function query(filters: Filters): string {
  const params = new URLSearchParams({ per_page: '24' })
  if (filters.search.trim()) params.set('search', filters.search.trim())
  if (filters.state) params.set('state', filters.state)
  if (filters.nsfw) params.set('nsfw', filters.nsfw)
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
  const request = useRef<AbortController | null>(null)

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
  }, [applied])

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

  return <div className="app-stack">
    <form className="app-filters" onSubmit={(event) => { event.preventDefault(); apply(filters) }}>
      <input type="search" placeholder="Search title, tags, artist" value={filters.search}
        onChange={(event) => setFilters({ ...filters, search: event.target.value })} />
      <button type="submit">Search</button>
    </form>

    <div className="app-chips" aria-label="Post state">
      <FilterChip active={!applied.state} onClick={() => apply({ ...filters, state: '' })}>Not rejected</FilterChip>
      <FilterChip active={applied.state === 'all'} onClick={() => apply({ ...filters, state: 'all' })}>Any</FilterChip>
      {(data?.states ?? []).map((state) => <FilterChip key={state} active={applied.state === state}
        onClick={() => apply({ ...filters, state })}>{state}</FilterChip>)}
    </div>
    <div className="app-chips" aria-label="Content filters">
      <FilterChip active={!applied.nsfw} onClick={() => apply({ ...filters, nsfw: '' })}>Any rating</FilterChip>
      <FilterChip active={applied.nsfw === 'yes'} onClick={() => apply({ ...filters, nsfw: 'yes' })}>NSFW</FilterChip>
      <FilterChip active={applied.nsfw === 'no'} onClick={() => apply({ ...filters, nsfw: 'no' })}>SFW</FilterChip>
      <FilterChip active={applied.sent === 'all'} onClick={() => apply({ ...filters, sent: applied.sent === 'all' ? '' : 'all' })}>Sent</FilterChip>
    </div>

    {error && <div className="app-error" role="alert">{error} <button className="ghost small" onClick={() => setApplied({ ...applied })}>Retry</button></div>}
    {data && <p className="hint">{data.total} post{data.total === 1 ? '' : 's'}</p>}
    {busy && cards.length === 0 ? <p className="hint">Loading…</p> : cards.length === 0 && !error
      ? <Empty>No posts match these filters.</Empty>
      : <div className="app-posts">
        {cards.map((card) => <article key={card.id} className={'app-post-card' + (card.delivered ? ' pushed' : '')}>
          <AppLink className="app-post-thumb" to={'/posts/' + card.id} aria-label={'Open post #' + card.id}>
            {card.thumb ? <AppThumb hash={card.thumb} /> : <span className="app-noimg">no media</span>}
            {card.media_count > 1 && <span className="app-count">{card.media_count}</span>}
            {card.nsfw && <Badge tone="red" className="app-corner">nsfw</Badge>}
          </AppLink>
          <div className="app-post-meta">
            <div className="app-row">
              <AppLink className="app-post-id" to={'/posts/' + card.id}>#{card.id}</AppLink>
              <Badge className={'state-' + card.state}>{card.state}</Badge>
              <Badge>{card.rating}</Badge>
            </div>
            <div className="hint">{card.artist || card.source}</div>
            <div className="app-snippet">{card.snippet}</div>
            <div className="hint">{card.imported}</div>
          </div>
        </article>)}
      </div>}
    {cursor && <button type="button" className="app-more" onClick={more} disabled={moreBusy}>
      {moreBusy ? 'Loading…' : 'Load more'}
    </button>}
  </div>
}
