import { action, api, RequestError, setBearer } from '../api'
import { apiUrl, appUrl } from '../paths'

export interface AppUser {
  id: number
  label: string
}

export type AppRole = 'admin' | 'guest'

export interface AppSession {
  token: string
  csrf: string
  mediaTicket: string
  expiresAt: number
  user?: AppUser
  role: AppRole
  source: 'telegram' | 'cookie'
}

interface SessionResponse {
  token: string
  csrf: string
  media_ticket: string
  expires_in: number
  role: string
  user: AppUser
}

const STORAGE_KEY = 'nujijushi.app.session'
let mediaTicket: string | null = null

export function applySession(session: AppSession) {
  setBearer(session.token || null)
  mediaTicket = session.mediaTicket || null
}

export function clearSession() {
  try {
    sessionStorage.removeItem(STORAGE_KEY)
  } catch {
    // Storage can be unavailable in a sandboxed iframe; the in-memory session
    // still works for this page.
  }
  setBearer(null)
  mediaTicket = null
}

export function readStoredSession(): AppSession | null {
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const session = JSON.parse(raw) as AppSession
    if (!session.token || !session.csrf || session.expiresAt <= Date.now() + 60_000) {
      clearSession()
      return null
    }
    // Sessions created before the guest role existed are admin sessions.
    return { ...session, role: session.role === 'guest' ? 'guest' : 'admin' }
  } catch {
    clearSession()
    return null
  }
}

function storeSession(session: AppSession) {
  try {
    sessionStorage.setItem(STORAGE_KEY, JSON.stringify(session))
  } catch {
    // Keep the session in memory for this page.
  }
}

/** Exchange Telegram's signed initData for a bearer session. */
export async function exchangeTelegram(initData: string): Promise<AppSession> {
  const response = await fetch(apiUrl('/app/session'), {
    method: 'POST',
    credentials: 'same-origin',
    cache: 'no-store',
    headers: {
      Accept: 'application/json',
      'Content-Type': 'application/x-www-form-urlencoded',
    },
    body: new URLSearchParams({ init_data: initData }),
  })
  const result = await response.json().catch(() => null) as SessionResponse | { error?: string } | null
  if (!response.ok) {
    const message = result && 'error' in result && result.error
      ? result.error
      : 'Telegram sign-in failed (' + response.status + ')'
    throw new RequestError(response.status, message)
  }
  const session = result as SessionResponse
  const stored: AppSession = {
    token: session.token,
    csrf: session.csrf,
    mediaTicket: session.media_ticket,
    expiresAt: Date.now() + session.expires_in * 1000,
    user: session.user,
    role: session.role === 'guest' ? 'guest' : 'admin',
    source: 'telegram',
  }
  storeSession(stored)
  applySession(stored)
  return stored
}

/** Read the normal cookie session used by the browser build. */
export async function cookieSession(): Promise<AppSession> {
  const { csrf } = await api<{ csrf: string }>('/session')
  return {
    token: '',
    csrf,
    mediaTicket: '',
    expiresAt: Number.MAX_SAFE_INTEGER,
    role: 'admin',
    source: 'cookie',
  }
}

export async function signInWithToken(token: string): Promise<AppSession> {
  setBearer(null)
  const { csrf } = await api<{ csrf: string }>('/login')
  await action('/login', { token: token.trim(), next: '/app' }, csrf)
  return cookieSession()
}

export function mediaUrl(kind: 'thumb' | 'media', hash: string): string {
  const base = appUrl('/' + kind + '/' + hash)
  return mediaTicket ? base + '?t=' + encodeURIComponent(mediaTicket) : base
}
