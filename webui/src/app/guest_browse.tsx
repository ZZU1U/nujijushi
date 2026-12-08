import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
} from 'react'
import { api, expired, friendly } from '../api'
import { appUrl } from '../paths'
import './guest_browse.css'

export interface BrowseChannel {
  id: number
  alias: string
  title: string
  indexed: number
}

export interface BrowsePost {
  message_id: number
  title: string | null
  artist: string | null
  tags: string[]
  posted_at: string
  url: string | null
  thumb: string | null
}

export interface BrowseTag {
  name: string
  count: number
}

interface BrowseChannelList {
  channels: BrowseChannel[]
  sfw_only: boolean
  thumb_ticket: string
}

interface BrowsePage {
  channel: { id: number; alias: string; title: string }
  coverage_start: string | null
  sfw_only: boolean
  thumb_ticket: string
  posts: BrowsePost[]
  tags: BrowseTag[]
  next_cursor: string | null
}

interface Filters {
  q: string
  tags: string[]
  since: string
  until: string
}

const emptyFilters = (): Filters => ({ q: '', tags: [], since: '', until: '' })

const MAX_SEARCH = 200
const MAX_TAG_QUERY = 80
const MAX_TAGS = 8
const MAX_SUGGESTIONS = 12
const DEBOUNCE_MS = 200

interface TelegramLinkWebApp {
  platform?: string
  openTelegramLink?: (url: string) => void
}

function telegramLinkWebApp(): TelegramLinkWebApp | undefined {
  if (typeof window === 'undefined') return undefined
  const webApp = (window as unknown as { Telegram?: { WebApp?: TelegramLinkWebApp } }).Telegram?.WebApp
  return webApp
}

/** Only original Telegram post links may leave the Mini App. */
const PUBLIC_POST_PATH = /^\/[A-Za-z][A-Za-z0-9_]{4,31}\/[1-9][0-9]*$/
const PRIVATE_POST_PATH = /^\/c\/[1-9][0-9]*\/[1-9][0-9]*$/

export function safeTelegramUrl(raw: string | null | undefined): string | null {
  if (!raw) return null
  let url: URL
  try {
    url = new URL(raw)
  } catch {
    return null
  }
  if (url.protocol !== 'https:') return null
  if (url.hostname !== 't.me') return null
  if (url.port !== '') return null
  if (url.username || url.password) return null
  if (url.search || url.hash) return null
  if (!PUBLIC_POST_PATH.test(url.pathname) && !PRIVATE_POST_PATH.test(url.pathname)) return null
  return url.href
}

export function openTelegramLink(event: MouseEvent<HTMLAnchorElement>, link: string) {
  // Modified and middle clicks keep the browser's own anchor behavior.
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  const app = telegramLinkWebApp()
  // A plain anchor stays the fallback outside Telegram (including Telegram Web
  // opened in a normal browser).
  if (!app || !app.platform || app.platform === 'unknown') return
  if (typeof app.openTelegramLink !== 'function') return
  try {
    app.openTelegramLink(link)
    event.preventDefault()
  } catch {
    // A broken SDK must not swallow the click: the anchor opens instead.
  }
}

function formatDay(value: string): string {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  // Both the date filters and coverage are UTC publish dates.
  return new Intl.DateTimeFormat(undefined, {
    day: 'numeric',
    month: 'short',
    year: 'numeric',
    timeZone: 'UTC',
  }).format(date)
}

function thumbnailUrl(thumb: string, ticket: string): string {
  const base = appUrl('/thumb/' + thumb)
  return ticket ? base + '?t=' + encodeURIComponent(ticket) : base
}

function mergePosts(current: BrowsePost[], incoming: BrowsePost[]): BrowsePost[] {
  const seen = new Set(current.map((post) => post.message_id))
  return [...current, ...incoming.filter((post) => !seen.has(post.message_id))]
}

function channelLabel(channel: BrowseChannel): string {
  const title = channel.title.trim() || channel.alias
  return title + ' (' + channel.indexed + ')'
}

function BrowseThumb({ post, ticket }: { post: BrowsePost; ticket: string }) {
  const [hidden, setHidden] = useState(false)
  useEffect(() => { setHidden(false) }, [post.thumb, ticket])
  if (!post.thumb || hidden) return null
  return <img
    className="app-browse-thumb"
    src={thumbnailUrl(post.thumb, ticket)}
    alt=""
    loading="lazy"
    decoding="async"
    draggable={false}
    onError={() => setHidden(true)}
  />
}

function BrowsePostCard({ post, ticket, onTag }: {
  post: BrowsePost
  ticket: string
  onTag: (tag: string) => void
}) {
  const artist = post.artist?.trim() ?? ''
  const title = post.title?.trim() || artist || 'Untitled'
  const link = safeTelegramUrl(post.url)
  return <article className="app-panel app-browse-post">
    <BrowseThumb post={post} ticket={ticket} />
    <div className="app-browse-post-body">
      <h3 className="app-browse-title">{title}</h3>
      {artist ? <p className="app-browse-artist hint">{artist}</p> : null}
      {post.tags.length ? <div className="app-browse-tags" aria-label="Post tags">
        {post.tags.map((tag) => <button
          key={tag}
          type="button"
          className="app-browse-tag"
          aria-label={'Filter by tag ' + tag}
          onClick={() => onTag(tag)}
        >{tag}</button>)}
      </div> : null}
      <div className="app-browse-post-foot">
        <time className="hint" dateTime={post.posted_at || undefined}>{formatDay(post.posted_at)}</time>
        {link ? <a
          className="app-browse-open"
          href={link}
          target="_blank"
          rel="noopener noreferrer"
          onClick={(event) => openTelegramLink(event, link)}
        >Open in Telegram</a> : null}
      </div>
    </div>
  </article>
}

export function GuestBrowse({ onExpire }: { onExpire: () => void }) {
  const [channels, setChannels] = useState<BrowseChannel[] | null>(null)
  const [channelsLoading, setChannelsLoading] = useState(true)
  const [channelError, setChannelError] = useState('')
  const [channelId, setChannelId] = useState<number | null>(null)
  const [filters, setFilters] = useState<Filters>(emptyFilters)
  const [tagDraft, setTagDraft] = useState('')
  const [posts, setPosts] = useState<BrowsePost[]>([])
  const [tags, setTags] = useState<BrowseTag[]>([])
  const [coverage, setCoverage] = useState<string | null>(null)
  const [sfwOnly, setSfwOnly] = useState(false)
  const [ticket, setTicket] = useState('')
  const [cursor, setCursor] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [listLoaded, setListLoaded] = useState(false)
  const [loadingMore, setLoadingMore] = useState(false)
  const [moreFailed, setMoreFailed] = useState(false)
  const [error, setError] = useState('')
  const [retryKey, setRetryKey] = useState(0)
  const activeRequest = useRef<AbortController | null>(null)

  const dateError = filters.since && filters.until && filters.since > filters.until
    ? 'The start date must be on or before the end date.'
    : ''

  const loadChannels = useCallback(async () => {
    setChannelsLoading(true)
    setChannelError('')
    try {
      const data = await api<BrowseChannelList>('/app/browse/channels')
      const next = Array.isArray(data.channels) ? data.channels : []
      // The ticket arrives on every browse response; always keep the latest.
      if (typeof data.thumb_ticket === 'string') setTicket(data.thumb_ticket)
      setChannels(next)
      setChannelId((current) => next.some((channel) => channel.id === current)
        ? current
        : next[0]?.id ?? null)
    } catch (reason) {
      if (expired(reason)) {
        onExpire()
        return
      }
      setChannels([])
      setChannelError(friendly(reason))
    } finally {
      setChannelsLoading(false)
    }
  }, [onExpire])

  useEffect(() => { void loadChannels() }, [loadChannels])

  const load = useCallback(async (channel: number, next: Filters, before: string | null, append: boolean) => {
    activeRequest.current?.abort()
    const controller = new AbortController()
    activeRequest.current = controller
    setMoreFailed(false)
    if (append) {
      setLoadingMore(true)
    } else {
      setLoading(true)
      setListLoaded(false)
      setPosts([])
      setCursor(null)
      setError('')
    }
    const params = new URLSearchParams()
    params.set('channel', String(channel))
    if (next.q.trim()) params.set('q', next.q.trim())
    if (next.tags.length) params.set('tags', next.tags.join(','))
    if (next.since) params.set('since', next.since)
    if (next.until) params.set('until', next.until)
    if (before) params.set('cursor', before)
    try {
      const data = await api<BrowsePage>('/app/browse?' + params.toString(), { signal: controller.signal })
      if (controller.signal.aborted) return
      // The ticket arrives on every browse response; always keep the latest.
      if (typeof data.thumb_ticket === 'string') setTicket(data.thumb_ticket)
      setSfwOnly(Boolean(data.sfw_only))
      setCoverage(data.coverage_start ?? null)
      setTags(Array.isArray(data.tags) ? data.tags : [])
      setPosts((current) => append
        ? mergePosts(current, Array.isArray(data.posts) ? data.posts : [])
        : (Array.isArray(data.posts) ? data.posts : []))
      setCursor(data.next_cursor ?? null)
      setError('')
      setListLoaded(true)
    } catch (reason) {
      if (controller.signal.aborted) return
      if (expired(reason)) {
        onExpire()
        return
      }
      if (append) setMoreFailed(true)
      else setError(friendly(reason))
    } finally {
      if (!controller.signal.aborted) {
        setLoading(false)
        setLoadingMore(false)
      }
    }
  }, [onExpire])

  useEffect(() => {
    if (channelId == null) {
      setLoading(false)
      return
    }
    if (dateError) {
      activeRequest.current?.abort()
      setLoading(false)
      setLoadingMore(false)
      return
    }
    setLoading(true)
    const timer = window.setTimeout(() => void load(channelId, filters, null, false), DEBOUNCE_MS)
    return () => {
      window.clearTimeout(timer)
      activeRequest.current?.abort()
    }
  }, [channelId, filters, dateError, retryKey, load])

  const addTag = useCallback((raw: string) => {
    const name = raw.trim()
    if (!name) return
    setFilters((current) => current.tags.includes(name) || current.tags.length >= MAX_TAGS
      ? current
      : { ...current, tags: [...current.tags, name] })
    setTagDraft('')
  }, [])

  const removeTag = useCallback((name: string) => {
    setFilters((current) => ({ ...current, tags: current.tags.filter((tag) => tag !== name) }))
  }, [])

  const clearFilters = useCallback(() => {
    setFilters(emptyFilters())
    setTagDraft('')
  }, [])

  const suggestions = useMemo(() => {
    const query = tagDraft.trim().toLowerCase()
    if (!query) return []
    return tags
      .filter((tag) => tag.name.toLowerCase().startsWith(query) && !filters.tags.includes(tag.name))
      .slice(0, MAX_SUGGESTIONS)
  }, [tagDraft, tags, filters.tags])

  const onTagKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== 'Enter') return
    event.preventDefault()
    const first = suggestions[0]
    if (first) addTag(first.name)
    else if (tagDraft.trim()) addTag(tagDraft)
  }

  const loadMore = useCallback(() => {
    if (channelId == null || !cursor || loadingMore) return
    void load(channelId, filters, cursor, true)
  }, [channelId, cursor, filters, loadingMore, load])

  const hasFilters = Boolean(filters.q || filters.tags.length || filters.since || filters.until)

  return <>
    <section className="app-panel app-browse-filters" aria-label="Browse filters">
      <label className="app-browse-field">
        <span>Channel</span>
        <select
          aria-label="Channel"
          value={channelId ?? ''}
          onChange={(event) => {
            const next = Number(event.target.value)
            if (!Number.isFinite(next)) return
            setLoading(true)
            setChannelId(next)
          }}
          disabled={!channels || channels.length === 0}
        >
          {(channels ?? []).map((channel) => <option key={channel.id} value={channel.id}>
            {channelLabel(channel)}
          </option>)}
        </select>
      </label>

      <label className="app-browse-field">
        <span>Search</span>
        <input
          type="search"
          aria-label="Search"
          value={filters.q}
          maxLength={MAX_SEARCH}
          placeholder="Title, artist or tag"
          autoComplete="off"
          onChange={(event) => setFilters((current) => ({ ...current, q: event.target.value }))}
        />
      </label>

      <div className="app-browse-field">
        <label htmlFor="guest-browse-tag">Tags</label>
        <input
          id="guest-browse-tag"
          type="text"
          value={tagDraft}
          maxLength={MAX_TAG_QUERY}
          placeholder="Add a tag"
          autoComplete="off"
          onChange={(event) => setTagDraft(event.target.value)}
          onKeyDown={onTagKeyDown}
        />
        {filters.tags.length ? <>
          <ul className="app-browse-chips" aria-label="Selected tags">
            {filters.tags.map((tag) => <li key={tag}>
              <button
                type="button"
                className="app-chip active"
                aria-label={'Remove tag ' + tag}
                onClick={() => removeTag(tag)}
              >{tag} <span aria-hidden="true">×</span></button>
            </li>)}
          </ul>
          <p className="hint">A post must match every selected tag.</p>
          {filters.tags.length >= MAX_TAGS
            ? <p className="hint">You can combine up to eight tags.</p>
            : null}
        </> : null}
        {filters.tags.length < MAX_TAGS && suggestions.length ? <div
          className="app-browse-suggestions"
          role="group"
          aria-label="Tag suggestions"
        >
          {suggestions.map((tag) => <button
            key={tag.name}
            type="button"
            className="app-chip"
            aria-label={'Add tag ' + tag.name}
            onClick={() => addTag(tag.name)}
          >{tag.name} <span className="hint">{tag.count}</span></button>)}
        </div> : null}
        {tagDraft.trim() && !suggestions.length && filters.tags.length < MAX_TAGS
          ? <p className="hint" role="status">No matching tags.</p>
          : null}
      </div>

      <div className="app-browse-dates">
        <label className="app-browse-field">
          <span>From</span>
          <input
            type="date"
            aria-label="From"
            value={filters.since}
            onChange={(event) => setFilters((current) => ({ ...current, since: event.target.value }))}
          />
        </label>
        <label className="app-browse-field">
          <span>To</span>
          <input
            type="date"
            aria-label="To"
            value={filters.until}
            onChange={(event) => setFilters((current) => ({ ...current, until: event.target.value }))}
          />
        </label>
      </div>

      <div className="app-browse-actions">
        <button type="button" className="ghost small" onClick={clearFilters} disabled={!hasFilters}>
          Clear filters
        </button>
      </div>
      {dateError ? <p className="app-browse-field-error" role="alert">{dateError}</p> : null}
    </section>

    <section className="app-browse-results" aria-busy={channelsLoading || loading || loadingMore}>
      {coverage ? <p className="app-browse-coverage">Coverage begins {formatDay(coverage)}.</p> : null}
      {sfwOnly ? <p className="hint">Sensitive posts are hidden for guests.</p> : null}

      {channelError ? <div className="app-error app-browse-error" role="alert">
        <p>{channelError}</p>
        <button type="button" className="ghost small" onClick={() => void loadChannels()}>Try again</button>
      </div> : null}

      {error ? <div className="app-error app-browse-error" role="alert">
        <p>{error}</p>
        <button type="button" className="ghost small" onClick={() => {
          setError('')
          setRetryKey((key) => key + 1)
        }}>Try again</button>
      </div> : null}

      {channelsLoading || loading ? <p className="app-browse-status" role="status">
        {channelsLoading ? 'Loading channels…' : 'Loading posts…'}
      </p> : null}

      {!channelsLoading && !loading && !channelError && !error && channels && channels.length === 0
        ? <p className="app-empty">No channels are available to browse yet.</p>
        : null}

      {!channelsLoading && !loading && !channelError && !error && listLoaded && posts.length === 0
        ? <p className="app-empty">No posts match these filters.</p>
        : null}

      {posts.length ? <div className="app-browse-posts">
        {posts.map((post) => <BrowsePostCard
          key={post.message_id}
          post={post}
          ticket={ticket}
          onTag={addTag}
        />)}
      </div> : null}

      {cursor && !loading ? <div className="app-load-more">
        <button type="button" className="ghost" onClick={loadMore} disabled={loadingMore}>
          {loadingMore ? 'Loading…' : moreFailed ? 'Retry loading' : 'Load more'}
        </button>
      </div> : null}
    </section>
  </>
}
