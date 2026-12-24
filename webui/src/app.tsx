import { useCallback, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { api, expired, friendly, RequestError, setBearer } from './api'
import { applySession, clearSession, cookieSession, exchangeTelegram, readStoredSession, type AppSession } from './app/auth'
import { artistLaunch, setBackButton, setupTelegram, telegram } from './app/telegram'
import { ArtistGallery, GuestHome } from './app/guest'
import { Login } from './app/screens/login'
import { Workspace } from './app/workspace'
import { appUrl } from './paths'
import './theme.css'
import './app.css'
import './ui-foundation.css'

type AuthState =
  | { kind: 'loading' }
  | { kind: 'ready'; session: AppSession }
  | { kind: 'login'; message?: string }

function App() {
  const [auth, setAuth] = useState<AuthState>({ kind: 'loading' })
  const [gallery, setGallery] = useState(false)
  const app = telegram()

  const boot = useCallback(async () => {
    setAuth({ kind: 'loading' })
    setBearer(null)
    // A Telegram link must use the current viewer's signed launch, not an
    // earlier admin session that may still be in the same WebView.
    const launch = artistLaunch(app)
    if (launch) clearSession()
    const stored = readStoredSession()
    if (stored) {
      applySession(stored)
      try {
        const { csrf } = await api<{ csrf: string }>('/session')
        const session = { ...stored, csrf }
        applySession(session)
        setAuth({ kind: 'ready', session })
        return
      } catch {
        clearSession()
      }
    }
    const initData = app?.initData
    if (initData) {
      try {
        const session = await exchangeTelegram(initData)
        if (launch && history.state?.start !== launch.start) {
          // Both Telegram Back and browser Back should return to this user's
          // ordinary home. Keep the SDK fragment and only copy the two IDs.
          const url = new URL(location.href)
          url.pathname = appUrl('/app')
          url.search = ''
          history.replaceState({ start: launch.start }, '', url)
          url.searchParams.set('channel', launch.channel)
          url.searchParams.set('artist', launch.artist)
          history.pushState({ start: launch.start, gallery: true }, '', url)
        }
        setGallery(Boolean(history.state?.gallery))
        setAuth({ kind: 'ready', session })
        return
      } catch (error) {
        const message = error instanceof RequestError && error.status === 403
          ? friendly(error)
          : 'Telegram sign-in is unavailable. Sign in with the admin token.'
        setAuth({ kind: 'login', message })
        return
      }
    }
    try {
      const session = await cookieSession()
      applySession(session)
      setAuth({ kind: 'ready', session })
    } catch (error) {
      setAuth({ kind: 'login', message: expired(error) ? undefined : friendly(error) })
    }
  }, [app])

  useEffect(() => { void boot() }, [boot])
  useEffect(() => setupTelegram(() => history.back()), [])
  useEffect(() => {
    const sync = () => setGallery(Boolean(history.state?.gallery))
    window.addEventListener('popstate', sync)
    return () => window.removeEventListener('popstate', sync)
  }, [])
  useEffect(() => {
    if (auth.kind !== 'ready') setBackButton(false)
  }, [auth.kind])

  const signOut = useCallback(() => {
    clearSession()
    setAuth({ kind: 'login', message: 'Signed out.' })
  }, [])

  const expire = useCallback(() => {
    clearSession()
    void boot()
  }, [boot])

  if (auth.kind === 'loading') {
    return <main className="app-boot">
      <p className="app-kicker">Telegram Mini App</p>
      <h1><span className="dot" />nujijushi</h1>
      <p className="hint">Loading…</p>
    </main>
  }
  if (auth.kind === 'ready') {
    if (gallery && auth.session.source === 'telegram') {
      return <ArtistGallery onExpire={expire} onSignOut={signOut} />
    }
    if (auth.session.role === 'guest') {
      return <GuestHome session={auth.session} onExpire={expire} onSignOut={signOut} />
    }
    return <Workspace session={auth.session} onExpire={expire} onSignOut={signOut} />
  }
  return <Login message={auth.message} telegramAvailable={Boolean(app?.initData)}
    onLogin={(session) => {
      applySession(session)
      setAuth({ kind: 'ready', session })
    }}
    onTelegram={app?.initData ? boot : undefined} />
}

const root = document.getElementById('app')
if (root) createRoot(root).render(<App />)
