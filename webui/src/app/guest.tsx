import { useCallback, useEffect, useState } from 'react'
import { api, expired, friendly } from '../api'
import { Badge } from '../components/Badge'
import { ExternalLink } from '../components/ExternalLink'
import { StatusBadge } from '../components/StatusBadge'
import { externalUrl } from '../utils'
import { postStateLabel, ratingLabel } from '../labels'
import type { AppSession } from './auth'
import { LoadMore, PageHeader, useInfiniteTrigger } from './components'
import { GuestBrowse } from './guest_browse'
import { setBackButton } from './telegram'

interface GuestPost {
  id: number
  source: string
  source_id: string
  title: string | null
  author: string | null
  state: string
  rating: string
  imported_at: string
  url: string | null
  media_count: number
}

interface GuestPage {
  user: { id: number; label: string }
  reputation: {
    enabled: boolean
    balance: number
    balance_label: string
    rank: number | null
    participants: number
  }
  submissions: { total: number; approved: number; pending: number; rejected: number; sent: number }
  posts: GuestPost[]
  next_cursor: number | null
}

type GuestTab = 'browse' | 'submissions'

function shortDate(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })
}

/** The same published-only catalogue for both roles when following a caption. */
export function ArtistGallery({ onExpire, onSignOut }: {
  onExpire: () => void
  onSignOut: () => void
}) {
  useEffect(() => {
    document.title = 'nujijushi · browse'
    setBackButton(true)
  }, [])

  return <div className="app-shell app-guest-shell">
    <a className="skip-link" href="#main">Skip to content</a>
    <header className="app-top">
      <button type="button" className="ghost small" onClick={() => history.back()}>Back</button>
      <span className="app-top-title">Browse</span>
      <button type="button" className="app-signout" onClick={onSignOut}>Sign out</button>
    </header>
    <main id="main" className="app-main app-stack">
      <GuestBrowse onExpire={onExpire} />
    </main>
  </div>
}

export function GuestHome({ session, onExpire, onSignOut }: {
  session: AppSession
  onExpire: () => void
  onSignOut: () => void
}) {
  const tabFromUrl = (): GuestTab => new URLSearchParams(location.search).get('tab') === 'submissions'
    ? 'submissions' : 'browse'
  const [tab, setTab] = useState<GuestTab>(tabFromUrl)

  useEffect(() => {
    const sync = () => {
      const next = tabFromUrl()
      setTab(next)
      setBackButton(next === 'submissions')
    }
    sync()
    window.addEventListener('popstate', sync)
    return () => window.removeEventListener('popstate', sync)
  }, [])

  function selectTab(next: GuestTab) {
    if (next === tab) return
    const url = new URL(location.href)
    if (next === 'submissions') url.searchParams.set('tab', 'submissions')
    else url.searchParams.delete('tab')
    history.pushState({ tab: next }, '', url)
    setTab(next)
    setBackButton(next === 'submissions')
  }
  useEffect(() => {
    document.title = tab === 'browse' ? 'nujijushi · browse' : 'nujijushi · my submissions'
  }, [tab])

  const title = session.user?.label ?? 'Your account'

  return <div className="app-shell app-guest-shell">
    <a className="skip-link" href="#main">Skip to content</a>
    <header className="app-top">
      <span className="app-brand"><span className="dot" />nujijushi</span>
      <span className="app-top-title">{title}</span>
      <button type="button" className="app-signout" onClick={onSignOut}>Sign out</button>
    </header>
    <nav className="app-tabs" aria-label="Guest sections">
      <button
        type="button"
        className={'app-tab' + (tab === 'browse' ? ' active' : '')}
        aria-pressed={tab === 'browse'}
        onClick={() => selectTab('browse')}
      >Browse</button>
      <button
        type="button"
        className={'app-tab' + (tab === 'submissions' ? ' active' : '')}
        aria-pressed={tab === 'submissions'}
        onClick={() => selectTab('submissions')}
      >My submissions</button>
    </nav>
    <main id="main" className="app-main app-stack">
      {tab === 'browse'
        ? <GuestBrowse onExpire={onExpire} />
        : <GuestSubmissions onExpire={onExpire} />}
    </main>
  </div>
}

function GuestSubmissions({ onExpire }: {
  onExpire: () => void
}) {
  const [page, setPage] = useState<GuestPage>()
  const [posts, setPosts] = useState<GuestPost[]>([])
  const [cursor, setCursor] = useState<number | null>(null)
  const [loading, setLoading] = useState(true)
  const [moreBusy, setMoreBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const [error, setError] = useState('')

  const load = useCallback(async () => {
    setLoading(true)
    setError('')
    try {
      const result = await api<GuestPage>('/app/me?limit=20')
      setPage(result)
      setPosts(result.posts)
      setCursor(result.next_cursor)
      setFailed(false)
    } catch (next) {
      if (expired(next)) onExpire()
      else setError(friendly(next))
    } finally {
      setLoading(false)
    }
  }, [onExpire])

  useEffect(() => { void load() }, [load])

  const more = useCallback(async () => {
    if (!cursor || moreBusy) return
    setMoreBusy(true)
    setFailed(false)
    try {
      const result = await api<GuestPage>('/app/me?limit=20&before=' + cursor)
      const seen = new Set(posts.map((post) => post.id))
      setPosts((current) => [...current, ...result.posts.filter((post) => !seen.has(post.id))])
      setCursor(result.next_cursor)
    } catch (next) {
      if (expired(next)) onExpire()
      else setFailed(true)
    } finally {
      setMoreBusy(false)
    }
  }, [cursor, moreBusy, onExpire, posts])

  const sentinel = useInfiniteTrigger(failed ? null : cursor, more)

  return <>
    <PageHeader eyebrow="Guest account" title="My submissions"
      description="Your submissions, review states and reputation." />
    {loading && !page ? <p className="app-loading" role="status">Loading your submissions…</p> : <>
      {error && <div className="app-error" role="alert">{error} <button className="ghost small" onClick={() => void load()}>Retry</button></div>}
      {page && <>
        {page.reputation.enabled ? <section className="app-reputation-hero">
          <div>
            <p className="app-reputation-label">Your rating</p>
            <p className="app-reputation-value">{page.reputation.balance_label}<span>points</span></p>
          </div>
          <div className="app-reputation-position">
            {page.reputation.rank
              ? <>#{page.reputation.rank} of {page.reputation.participants} ranked contributors</>
              : page.reputation.participants > 0
                ? 'No scored submissions yet'
                : 'No ratings yet'}
          </div>
        </section> : <section className="app-panel">
          <h2>Rating</h2>
          <p className="hint">Rating is currently off for this archive. Your submissions are still listed below.</p>
        </section>}

        <section className="app-stats app-stats-guest">
          <div className="app-stat"><b>{page.submissions.total}</b><span>submissions</span></div>
          <div className="app-stat"><b>{page.submissions.approved}</b><span>approved</span></div>
          <div className="app-stat"><b>{page.submissions.pending}</b><span>pending</span></div>
          <div className="app-stat"><b>{page.submissions.rejected}</b><span>rejected</span></div>
        </section>
        <p className="hint app-guest-sent">
          {page.submissions.sent === 0
            ? 'None of your submissions have been delivered yet.'
            : page.submissions.sent + ' channel deliveries from your submissions.'}
        </p>

        <section className="app-panel">
          <h2>Your submissions</h2>
          {posts.length === 0
            ? <p className="app-empty">Nothing yet. Send a link or forward a post to the bot to submit artwork.</p>
            : <div className="app-list">
              {posts.map((post) => <article key={post.id} className="app-guest-post">
                <div className="app-row">
                  <StatusBadge state={post.state} />
                  <Badge>{ratingLabel(post.rating)}</Badge>
                  <span className="hint">{post.media_count} item{post.media_count === 1 ? '' : 's'}</span>
                </div>
                <strong>{post.title || post.source + ' / ' + post.source_id}</strong>
                <span className="hint">{post.author ? post.author + ' · ' : ''}{post.source} · {shortDate(post.imported_at)}</span>
                <ExternalLink className="hint" href={post.url}>Open original ↗</ExternalLink>
              </article>)}
            </div>}
          <div ref={sentinel} className="app-sentinel" aria-hidden="true" />
          <LoadMore cursor={cursor} busy={moreBusy} failed={failed} onLoad={() => void more()} />
        </section>
      </>}
    </>}
  </>
}
