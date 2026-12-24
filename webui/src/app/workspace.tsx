import { useCallback, useEffect, useRef, useState } from 'react'
import { api, expired, friendly, type ChannelsPage, type DashboardPage, type Job, type PostDetailPage } from '../api'
import { Actions, type PageActions } from '../context'
import { Resource } from '../resource'
import { artistPath } from '../routes'
import { ArtistArchive } from '../screens/artist_archive'
import { setBackButton } from './telegram'
import { readRoute, useLocation, type Route } from './router'
import { AppLink, Empty } from './components'
import { NavUnderline, useNavUnderline } from '../components/NavUnderline'
import type { AppSession } from './auth'
import { Dashboard } from './screens/dashboard'
import { Posts } from './screens/posts'
import { PostDetail } from './screens/post_detail'
import { QueueScreen, Queues } from './screens/queue'
import { ImportScreen } from './screens/import'
import { Jobs } from './screens/jobs'
import { ArtistsIndex } from './screens/artists'

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

/** The short section name shown in the phone top bar. */
function sectionTitle(name: Route['name']): string {
  switch (name) {
    case 'dashboard': return 'Home'
    case 'artists': return 'Artists'
    case 'posts': return 'Posts'
    case 'post': return 'Post'
    case 'artist': return 'Artist archive'
    case 'queues': return 'Queue'
    case 'queue': return 'Queue'
    case 'import': return 'Import'
    case 'jobs': return 'Jobs'
    default: return 'Archive'
  }
}

/** The API's own path for this route, used by ActionForm's refresh decision. */
function serverPath(route: Route): string {
  switch (route.name) {
    case 'dashboard': return '/'
    case 'artists': return '/artists'
    case 'posts': return '/posts'
    case 'post': return '/posts/' + route.id
    case 'artist': return artistPath(route.id)
    case 'queues': return '/channels'
    case 'queue': return '/channels/' + route.id + '/queue'
    case 'import': return '/import'
    case 'jobs': return '/jobs'
    default: return '/'
  }
}

type NavIconName = 'home' | 'posts' | 'artists' | 'queue' | 'more'

const navIconPaths: Record<NavIconName, string> = {
  home: 'M3 10.5 12 3l9 7.5M5 9.5V21h14V9.5M9.5 21v-6h5v6',
  posts: 'M4 5h16v14H4zM4 16l4.5-4 4 3.5 2.5-2L20 17M9 9.5h.01',
  artists: 'M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8M22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75',
  queue: 'M22 2 11 13M22 2l-7 20-4-9-9-4Z',
  more: 'M5 12h.01M12 12h.01M19 12h.01',
}

function NavIcon({ name }: { name: NavIconName }) {
  return <svg className="app-nav-icon" aria-hidden="true" focusable="false" viewBox="0 0 24 24"
    fill="none" stroke="currentColor" strokeWidth={name === 'more' ? 2.6 : 1.8}
    strokeLinecap="round" strokeLinejoin="round">
    <path d={navIconPaths[name]} />
  </svg>
}

const tabs: { path: string; label: string; match: string[]; icon: NavIconName }[] = [
  { path: '/', label: 'Home', match: ['dashboard'], icon: 'home' },
  { path: '/posts', label: 'Posts', match: ['posts', 'post'], icon: 'posts' },
  { path: '/queue', label: 'Queue', match: ['queues', 'queue'], icon: 'queue' },
  { path: '/import', label: 'Import', match: ['import'], icon: 'queue' },
  { path: '/jobs', label: 'Jobs', match: ['jobs'], icon: 'queue' },
  { path: '/artists', label: 'Artists', match: ['artists', 'artist'], icon: 'artists' },
]

const primaryTabs = ['/', '/posts', '/artists', '/queue']
  .map((path) => tabs.find((tab) => tab.path === path)!)
const overflowTabs = tabs.filter((tab) => !primaryTabs.includes(tab))

export function Workspace({ session, onExpire, onSignOut }: {
  session: AppSession
  onExpire: () => void
  onSignOut: () => void
}) {
  const { path, navigate } = useLocation()
  const [notice, setNotice] = useState('')
  const [moreOpen, setMoreOpen] = useState(false)
  const [jobs, setJobs] = useState(new Map<number, Job>())
  const polling = useRef(new Map<number, { task: Promise<Job | undefined>; controller: AbortController }>())
  const reported = useRef(new Set<number>())
  const mounted = useRef(true)
  const route = readRoute(path)
  const routeKey = route.name + ('id' in route ? ':' + route.id : '')
  const mainRef = useRef<HTMLElement>(null)
  const firstRoute = useRef(true)
  const [announcement, setAnnouncement] = useState('')
  const activeTab = primaryTabs.find((tab) => tab.match.includes(route.name))?.path ?? ''
  const moreActive = overflowTabs.some((tab) => tab.match.includes(route.name))
  const navUnderline = useNavUnderline<HTMLElement>(activeTab)

  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
      for (const { controller } of polling.current.values()) controller.abort()
    }
  }, [])

  useEffect(() => {
    if (!notice) return
    const timer = window.setTimeout(() => setNotice(''), 5000)
    return () => window.clearTimeout(timer)
  }, [notice])

  useEffect(() => {
    setBackButton(route.name !== 'dashboard')
  }, [route.name])

  useEffect(() => {
    setMoreOpen(false)
  }, [routeKey])

  useEffect(() => {
    document.title = 'nujijushi · ' + (route.name === 'dashboard' ? 'home' : sectionTitle(route.name).toLowerCase())
    if (firstRoute.current) {
      firstRoute.current = false
      return
    }
    mainRef.current?.focus()
    setAnnouncement(document.title)
  }, [route.name, routeKey])

  const follow = useCallback((id: number) => {
    const existing = polling.current.get(id)
    if (existing) return existing.task
    const controller = new AbortController()
    const task = (async () => {
      try {
        while (mounted.current) {
          if (document.hidden) {
            await sleep(1200)
            continue
          }
          const job = await api<Job>('/jobs/' + id + '/status', { signal: controller.signal })
          if (!mounted.current) return
          setJobs((previous) => new Map(previous).set(id, job))
          if (!job.active) {
            if (!reported.current.has(id)) {
              reported.current.add(id)
              setNotice(job.message || job.kind_label + ' ' + job.state)
            }
            return job
          }
          await sleep(job.kind.includes('import') ? 1800 : 1000)
        }
      } catch (error) {
        if (mounted.current) {
          if (expired(error)) onExpire()
          else setNotice('Could not check job status. ' + friendly(error))
        }
      } finally {
        polling.current.delete(id)
      }
    })()
    polling.current.set(id, { task, controller })
    return task
  }, [onExpire])

  const page: PageActions = {
    csrf: session.csrf,
    path: route.name === 'artist' ? path : serverPath(route),
    navigate,
    refresh: () => {},
    guardNavigation: () => () => {},
    expire: onExpire,
    notice: setNotice,
    follow,
    jobs,
    onReady: () => {},
  }

  return <Actions.Provider value={page}>
    <div className="app-shell">
      <a className="skip-link" href="#main">Skip to content</a>
      <header className="app-top">
        <span className="app-brand"><span className="dot" />nujijushi</span>
        <span className="app-top-title">{sectionTitle(route.name)}</span>
        <button type="button" className="app-signout" onClick={onSignOut} title="Sign out">Sign out</button>
      </header>
      <main id="main" className="app-main" key={routeKey} ref={mainRef} tabIndex={-1}>
        {route.name === 'artist'
          ? <ArtistArchive path={artistPath(route.id)} search={new URL(path, location.origin).search} mobile
            canViewThumbnails={session.source === 'cookie' || Boolean(session.mediaTicket)} />
          : <Screen route={route} />}
      </main>
      <div className="visually-hidden" role="status">{announcement}</div>
      <nav className="app-nav" aria-label="Main navigation" ref={navUnderline.container}>
        <NavUnderline marker={navUnderline.marker} />
        {primaryTabs.map((tab) => <AppLink key={tab.path} to={tab.path}
          className={tab.match.includes(route.name) ? 'active' : ''}
          data-nav-active={tab.match.includes(route.name) ? 'true' : undefined}
          aria-current={tab.match.includes(route.name) ? 'page' : undefined}>
          <NavIcon name={tab.icon} />
          <span className="app-nav-label">{tab.label}</span>
        </AppLink>)}
        <button type="button" className={'app-nav-more' + (moreActive ? ' active' : '')}
          aria-expanded={moreOpen} aria-controls="app-more-menu"
          data-nav-active={moreActive ? 'true' : undefined}
          aria-current={moreActive ? 'page' : undefined}
          onClick={() => setMoreOpen((open) => !open)}><NavIcon name="more" /><span className="app-nav-label">More</span></button>
        {moreOpen && <div className="app-more-menu" id="app-more-menu">
          {overflowTabs.map((tab) => <AppLink key={tab.path} to={tab.path}
            className={tab.match.includes(route.name) ? 'active' : ''}
            aria-current={tab.match.includes(route.name) ? 'page' : undefined}
            onClick={() => setMoreOpen(false)}>{tab.label}</AppLink>)}
        </div>}
      </nav>
      {notice && <div className="toasts" aria-live="polite">
        <div className="toast"><span>{notice}</span><button type="button" className="ghost small" onClick={() => setNotice('')}>Dismiss</button></div>
      </div>}
    </div>
  </Actions.Provider>
}

function Screen({ route }: { route: Route }) {
  if (route.name === 'dashboard') {
    return <Resource<DashboardPage> path="/dashboard" initialJobs={(data) => data.jobs}>
      {(data) => <Dashboard data={data} />}
    </Resource>
  }
  if (route.name === 'posts') return <Posts />
  if (route.name === 'post') {
    return <Resource<PostDetailPage> path={'/posts/' + route.id}
      initialJobs={(data) => [data.merge_job, data.tag_review?.job ?? null, data.rating_job]}>
      {(data, reload) => <PostDetail data={data} reload={reload} />}
    </Resource>
  }
  if (route.name === 'queues') {
    return <Resource<ChannelsPage> path="/channels">
      {(data) => <Queues data={data} />}
    </Resource>
  }
  if (route.name === 'artists') return <ArtistsIndex />
  if (route.name === 'queue') return <QueueScreen id={route.id} />
  if (route.name === 'import') return <ImportScreen />
  if (route.name === 'jobs') return <Jobs />
  return <div className="app-stack">
    <Empty>This page isn’t available on the phone. Open it on a desktop screen.</Empty>
    <AppLink className="button" to="/">Back to the archive</AppLink>
  </div>
}
