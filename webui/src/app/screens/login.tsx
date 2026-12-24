import { useState, type FormEvent } from 'react'
import { friendly } from '../../api'
import { signInWithToken, type AppSession } from '../auth'

export function Login({ message, telegramAvailable, onLogin, onTelegram }: {
  message?: string
  telegramAvailable?: boolean
  onLogin: (session: AppSession) => void
  onTelegram?: () => Promise<void>
}) {
  const [token, setToken] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError('')
    try {
      onLogin(await signInWithToken(token))
    } catch (next) {
      setError(friendly(next))
    } finally {
      setBusy(false)
    }
  }

  async function telegram() {
    if (!onTelegram || busy) return
    setBusy(true)
    setError('')
    try {
      await onTelegram()
    } catch (next) {
      setError(friendly(next))
    } finally {
      setBusy(false)
    }
  }

  return <main className="app-login">
    <p className="app-kicker">Telegram Mini App</p>
    <h1><span className="dot" />nujijushi</h1>
    <p className="hint app-login-lead">The archive in your pocket.</p>
    {message && <div className="app-login-message" role="alert">{message}</div>}
    {telegramAvailable && onTelegram && <section className="app-login-card">
      <h2>Telegram</h2>
      <p className="hint">Sign in with the Telegram account that belongs to this archive.</p>
      <button type="button" onClick={telegram} disabled={busy}>Continue in Telegram</button>
    </section>}
    <form className="app-login-card" onSubmit={submit}>
      <h2>Admin token</h2>
      <p className="hint">Use the UI token from your nujijushi configuration.</p>
      <label>Token
        <input name="token" type="password" value={token} onChange={(event) => setToken(event.target.value)}
          autoComplete="current-password" required autoFocus />
      </label>
      <button type="submit" disabled={busy}>{busy ? 'Signing in…' : 'Sign in'}</button>
      {error && <p className="action-error" role="alert">{error}</p>}
    </form>
  </main>
}
