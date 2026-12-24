import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent,
} from 'react'
import { api, expired, friendly } from '../api'
import { AiGeneratedBadge } from '../components/AiGenerated'
import { appUrl } from '../paths'
import { externalUrl } from '../utils'
import { PageHeader } from './components'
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
  artist_url: string | null
  tags: string[]
  ai_generated: boolean
  /** The post carries sensitive content; artwork stays behind a consent cover. */
  nsfw: boolean
  posted_at: string
  url: string | null
  thumb: string | null
  media: BrowseMediaItem[]
}

export interface BrowseMediaItem {
  hash: string
  token: string
  is_video: boolean
  poster: string | null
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
  artist: string | null
  q: string
  tags: string[]
  since: string
  until: string
  /** Remembered on this device; sent to the server so pages stay aligned. */
  hideAi: boolean
}

const emptyFilters = (hideAi = false): Filters => ({
  artist: null,
  q: '',
  tags: [],
  since: '',
  until: '',
  hideAi,
})

function filtersFromUrl(): Filters {
  const base = emptyFilters(storedHideAi())
  const params = new URLSearchParams(location.search)
  return {
    artist: params.get('artist'),
    q: params.get('q') ?? base.q,
    tags: (params.get('tags') ?? '').split(',').map((tag) => tag.trim()).filter(Boolean).slice(0, 8),
    since: params.get('since') ?? base.since,
    until: params.get('until') ?? base.until,
    hideAi: params.has('hide_ai') ? params.get('hide_ai') === 'true' : base.hideAi,
  }
}

const MAX_SEARCH = 200
const MAX_TAG_QUERY = 80
const MAX_TAGS = 8
const MAX_SUGGESTIONS = 12
const DEBOUNCE_MS = 200
const HIDE_AI_KEY = 'nujijushi.guest-browse-hide-ai'

function storedHideAi(): boolean {
  if (typeof window === 'undefined') return false
  try {
    return window.localStorage.getItem(HIDE_AI_KEY) === 'true'
  } catch {
    // Storage can be unavailable in a locked-down WebView.
    return false
  }
}

function storeHideAi(next: boolean) {
  try {
    window.localStorage.setItem(HIDE_AI_KEY, String(next))
  } catch {
    // The switch still applies to this session when storage is refused.
  }
}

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

function browseMediaUrl(item: BrowseMediaItem): string {
  const base = appUrl('/browse-media/' + item.hash)
  return item.token ? base + '?t=' + encodeURIComponent(item.token) : base
}

function mergePosts(current: BrowsePost[], incoming: BrowsePost[]): BrowsePost[] {
  const seen = new Set(current.map((post) => post.message_id))
  return [...current, ...incoming.filter((post) => !seen.has(post.message_id))]
}

function channelLabel(channel: BrowseChannel): string {
  const title = channel.title.trim() || channel.alias
  return title + ' (' + channel.indexed + ')'
}

function BrowseThumb({ post, ticket, onOpen }: {
  post: BrowsePost
  ticket: string
  onOpen: () => void
}) {
  const [hidden, setHidden] = useState(false)
  const [shown, setShown] = useState(false)
  useEffect(() => { setHidden(false) }, [post.thumb, ticket])
  useEffect(() => { setShown(false) }, [post.message_id, post.thumb, ticket])
  if (!post.thumb || hidden) return null
  const label = post.title?.trim() || post.artist?.trim() || 'this post'
  const image = <img
    className="app-browse-thumb"
    src={thumbnailUrl(post.thumb, ticket)}
    alt=""
    loading="lazy"
    decoding="async"
    draggable={false}
    onError={() => setHidden(true)}
  />
  // A sensitive post keeps its artwork behind a consent cover — in the card
  // and again in the full-size viewer — until the viewer asks for it.
  if (post.nsfw) {
    const action = shown ? 'Hide' : 'Show'
    return <div className="app-browse-media-wrap" data-covered={!shown || undefined}>
      {post.media.length
        ? <button type="button" className="app-browse-media-button" inert={!shown || undefined}
            aria-label={'View full-size artwork from ' + label} onClick={onOpen}>
            {image}
            <span className="app-browse-media-badge" aria-hidden="true">
              {post.media.length > 1 ? post.media.length + ' artworks' : 'View artwork'}
            </span>
          </button>
        : image}
      <button
        type="button"
        className="app-browse-cover-toggle"
        aria-label={action + ' sensitive artwork from ' + label}
        onClick={() => setShown(!shown)}
      >{action}</button>
    </div>
  }
  if (!post.media.length) return image
  return <button
    type="button"
    className="app-browse-media-button"
    aria-label={'View full-size artwork from ' + (post.title?.trim() || post.artist?.trim() || 'this post')}
    onClick={onOpen}
  >
    {image}
    <span className="app-browse-media-badge" aria-hidden="true">
      {post.media.length > 1 ? post.media.length + ' artworks' : 'View artwork'}
    </span>
  </button>
}

function BrowsePostCard({ post, ticket, onTag, onOpen }: {
  post: BrowsePost
  ticket: string
  onTag: (tag: string) => void
  onOpen: () => void
}) {
  const artist = post.artist?.trim() ?? ''
  const artistUrl = externalUrl(post.artist_url)
  const title = post.title?.trim() || artist || 'Untitled'
  const link = safeTelegramUrl(post.url)
  return <article className="app-panel app-browse-post">
    <BrowseThumb post={post} ticket={ticket} onOpen={onOpen} />
    <div className="app-browse-post-body">
      <div className="app-browse-heading">
        <h3 className="app-browse-title">{title}</h3>
        {post.ai_generated && <AiGeneratedBadge className="app-browse-ai-badge" />}
      </div>
      {artist ? <p className="app-browse-artist hint">{artistUrl
        ? <a href={artistUrl} target="_blank" rel="noopener noreferrer">{artist}</a>
        : artist}</p> : null}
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
        <span className="app-browse-post-links">
          {post.media.length ? <button
            type="button"
            className="app-browse-open"
            onClick={onOpen}
          >View artwork</button> : null}
          {link ? <a
            className="app-browse-open"
            href={link}
            target="_blank"
            rel="noopener noreferrer"
            onClick={(event) => openTelegramLink(event, link)}
          >Open in Telegram</a> : null}
        </span>
      </div>
    </div>
  </article>
}

function BrowseMediaViewer({ post, ticket, onClose }: {
  post: BrowsePost
  ticket: string
  onClose: () => void
}) {
  const [index, setIndex] = useState(0)
  const [failed, setFailed] = useState(false)
  const [revealed, setRevealed] = useState(false)
  const closeRef = useRef<HTMLButtonElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const media = post.media
  const item = media[index]
  const artist = post.artist?.trim() ?? ''
  const artistUrl = externalUrl(post.artist_url)
  const title = post.title?.trim() || artist || 'Untitled'
  const link = safeTelegramUrl(post.url)

  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null
    closeRef.current?.focus()
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      } else if (event.key === 'ArrowLeft') {
        setIndex((current) => Math.max(0, current - 1))
      } else if (event.key === 'ArrowRight') {
        setIndex((current) => Math.min(media.length - 1, current + 1))
      } else if (event.key === 'Tab') {
        const panel = panelRef.current
        if (!panel) return
        const focusable = Array.from(panel.querySelectorAll<HTMLElement>(
          'a[href], button:not([disabled]), video[controls], input, select, textarea, [tabindex]:not([tabindex="-1"])',
        ))
        if (!focusable.length) return
        const first = focusable[0]
        const last = focusable[focusable.length - 1]
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault()
          last.focus()
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault()
          first.focus()
        }
      }
    }
    document.addEventListener('keydown', onKey)
    const previousOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    return () => {
      document.removeEventListener('keydown', onKey)
      document.body.style.overflow = previousOverflow
      previous?.focus()
    }
  }, [media.length, onClose])

  useEffect(() => { setFailed(false) }, [index])

  if (!item) return null
  const src = browseMediaUrl(item)
  // Full-size files only load after the viewer has asked for sensitive
  // artwork: the cover renders no media element at all.
  const covered = post.nsfw && !revealed
  const step = (delta: number) => {
    setIndex((current) => Math.max(0, Math.min(media.length - 1, current + delta)))
  }

  return <div className="app-browse-viewer-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose()
  }}>
    <div ref={panelRef} className="app-browse-viewer" role="dialog" aria-modal="true" aria-label={title}>
      <header className="app-browse-viewer-head">
        <div className="app-browse-viewer-title">
          <div className="app-browse-heading">
            <h2>{title}</h2>
            {post.ai_generated && <AiGeneratedBadge className="app-browse-ai-badge" />}
          </div>
          {artist ? <p className="hint">{artistUrl
            ? <a href={artistUrl} target="_blank" rel="noopener noreferrer">{artist}</a>
            : artist}</p> : null}
        </div>
        <button
          ref={closeRef}
          type="button"
          className="ghost small"
          onClick={onClose}
          aria-label="Close artwork"
        >Close</button>
      </header>
      <div className="app-browse-viewer-stage" data-covered={covered || undefined}>
        {covered ? <div className="app-browse-viewer-cover">
          <p className="hint">Sensitive artwork</p>
          <button type="button" className="ghost small" onClick={() => setRevealed(true)}>
            Show artwork
          </button>
        </div> : failed ? <p className="app-browse-viewer-error" role="alert">
          <span>This artwork could not be loaded.</span>
          <button type="button" className="ghost small" onClick={() => setFailed(false)}>Retry</button>
        </p> : item.is_video ? <video
          key={item.hash + index}
          className="app-browse-viewer-media"
          controls
          playsInline
          preload="metadata"
          poster={item.poster ? thumbnailUrl(item.poster, ticket) : undefined}
          onError={() => setFailed(true)}
        >
          <source src={src} />
        </video> : <img
          key={item.hash + index}
          className="app-browse-viewer-media"
          src={src}
          alt={title}
          decoding="async"
          onError={() => setFailed(true)}
        />}
      </div>
      <footer className="app-browse-viewer-foot">
        {media.length > 1 ? <div className="app-browse-viewer-pager">
          <button
            type="button"
            className="ghost small"
            onClick={() => step(-1)}
            disabled={index === 0}
            aria-label="Previous artwork"
          >Previous</button>
          <span className="hint">{index + 1} of {media.length}</span>
          <button
            type="button"
            className="ghost small"
            onClick={() => step(1)}
            disabled={index === media.length - 1}
            aria-label="Next artwork"
          >Next</button>
        </div> : <span className="hint">{item.is_video ? 'Video' : 'Image'}</span>}
        <div className="app-browse-viewer-links">
          {!covered && <a className="hint" href={src} target="_blank" rel="noopener noreferrer">Open full size</a>}
          {link ? <a
            className="hint"
            href={link}
            target="_blank"
            rel="noopener noreferrer"
            onClick={(event) => openTelegramLink(event, link)}
          >Open in Telegram</a> : null}
        </div>
      </footer>
    </div>
  </div>
}

export function GuestBrowse({ onExpire }: { onExpire: () => void }) {
  const [channels, setChannels] = useState<BrowseChannel[] | null>(null)
  const [channelsLoading, setChannelsLoading] = useState(true)
  const [channelError, setChannelError] = useState('')
  const [channelId, setChannelId] = useState<number | null>(() => {
    const id = Number(new URLSearchParams(location.search).get('channel'))
    return Number.isFinite(id) && id > 0 ? id : null
  })
  const [filters, setFilters] = useState<Filters>(filtersFromUrl)
  const [artistChannel] = useState(() => filters.artist === null ? null : channelId)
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
  const [viewer, setViewer] = useState<BrowsePost | null>(null)
  const closeViewer = useCallback(() => setViewer(null), [])
  const [retryKey, setRetryKey] = useState(0)
  const activeRequest = useRef<AbortController | null>(null)

  useEffect(() => {
    const url = new URL(location.href)
    const put = (key: string, value: string) => {
      if (value) url.searchParams.set(key, value)
      else url.searchParams.delete(key)
    }
    put('channel', channelId == null ? '' : String(channelId))
    if (filters.artist !== null) url.searchParams.set('artist', filters.artist)
    else url.searchParams.delete('artist')
    put('q', filters.q.trim())
    put('tags', filters.tags.join(','))
    put('since', filters.since)
    put('until', filters.until)
    put('hide_ai', filters.hideAi ? 'true' : '')
    history.replaceState(history.state, '', url)
  }, [channelId, filters])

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
      setChannelId((current) => {
        // Never silently switch a stale gallery link to another channel.
        if (artistChannel !== null && current === artistChannel) return current
        return next.some((channel) => channel.id === current) ? current : next[0]?.id ?? null
      })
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
  }, [artistChannel, onExpire])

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
    if (next.artist !== null) params.set('artist', next.artist)
    if (next.q.trim()) params.set('q', next.q.trim())
    if (next.tags.length) params.set('tags', next.tags.join(','))
    if (next.hideAi) params.set('hide_ai', 'true')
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
    // The AI switch is a device preference, not one of the transient filters.
    setFilters((current) => emptyFilters(current.hideAi))
    setTagDraft('')
  }, [])

  const setHideAi = useCallback((next: boolean) => {
    setFilters((current) => ({ ...current, hideAi: next }))
    storeHideAi(next)
  }, [])

  const suggestions = useMemo(() => {
    const query = tagDraft.trim().toLowerCase()
    if (!query) return []
    return tags
      .filter((tag) => tag.name.toLowerCase().startsWith(query) && !filters.tags.includes(tag.name))
      .slice(0, MAX_SUGGESTIONS)
  }, [tagDraft, tags, filters.tags])

  const onTagKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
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

  const hasFilters = filters.artist !== null || Boolean(filters.q || filters.tags.length || filters.since || filters.until)
  const artistLabel = posts[0]?.artist?.trim() || '#' + filters.artist

  // The server owns pagination and facet counts, but the previous page can stay
  // on screen while a debounced request runs or after it fails. Filtering the
  // rendered list immediately keeps the switch honest in those moments.
  const visiblePosts = useMemo(
    () => filters.hideAi ? posts.filter((post) => !post.ai_generated) : posts,
    [filters.hideAi, posts],
  )

  return <>
    <PageHeader eyebrow="Published catalogue" title="Browse"
      description="Artwork delivered to this archive’s Telegram channels." />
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
          {channelId !== null && channels && !channels.some((channel) => channel.id === channelId)
            ? <option value={channelId} disabled>Unavailable channel</option> : null}
          {(channels ?? []).map((channel) => <option key={channel.id} value={channel.id}>
            {channelLabel(channel)}
          </option>)}
        </select>
      </label>

      {filters.artist !== null && <button
        type="button"
        className="app-chip active app-browse-artist-filter"
        aria-label={'Remove artist filter: ' + artistLabel}
        onClick={() => setFilters((current) => ({ ...current, artist: null }))}
      >Artist: {artistLabel} <span aria-hidden="true">×</span></button>}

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
        <label className="app-browse-toggle">
          <input
            type="checkbox"
            checked={filters.hideAi}
            onChange={(event) => setHideAi(event.target.checked)}
          />
          <span>Hide AI-generated</span>
        </label>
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

      {!channelsLoading && !loading && !channelError && !error && listLoaded && visiblePosts.length === 0
        ? <p className="app-empty">No posts match these filters.</p>
        : null}

      {visiblePosts.length ? <div className="app-browse-posts">
        {visiblePosts.map((post) => <BrowsePostCard
          key={post.message_id}
          post={post}
          ticket={ticket}
          onTag={addTag}
          onOpen={() => setViewer(post)}
        />)}
      </div> : null}

      {cursor && !loading ? <div className="app-load-more">
        <button type="button" className="ghost" onClick={loadMore} disabled={loadingMore}>
          {loadingMore ? 'Loading…' : moreFailed ? 'Retry loading' : 'Load more'}
        </button>
      </div> : null}
    </section>

    {viewer ? <BrowseMediaViewer
      post={viewer}
      ticket={ticket}
      onClose={closeViewer}
    /> : null}
  </>
}
