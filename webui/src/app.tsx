import { useCallback, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { api, expired, friendly, RequestError, setBearer } from './api'
import { applySession, clearSession, cookieSession, exchangeTelegram, readStoredSession, type AppSession } from './app/auth'
import { setBackButton, setupTelegram, telegram } from './app/telegram'
import { GuestHome } from './app/guest'
import { Login } from './app/screens/login'
import { Workspace } from './app/workspace'
import './theme.css'
import './app.css'
import './ui-foundation.css'

type AuthState =
  | { kind: 'loading' }
  | { kind: 'ready'; session: AppSession }
  | { kind: 'login'; message?: string }

function App() {
  const [auth, setAuth] = useState<AuthState>({ kind: 'loading' })
  const app = telegram()

  const boot = useCallback(async () => {
    setAuth({ kind: 'loading' })
    setBearer(null)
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
        setAuth({ kind: 'ready', session: await exchangeTelegram(initData) })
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
      <h1><span className="dot" />nujijushi</h1>
      <p className="hint">Loading…</p>
    </main>
  }
  if (auth.kind === 'ready') {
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
