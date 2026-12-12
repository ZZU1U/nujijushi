import { useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { api, expired, friendly, type ArtistAccount, type ArtistAccountMatches, type ArtistArchiveView } from '../api'
import { useActions } from '../context'
import { sourceClass, sourceLabel } from '../labels'
import { externalUrl } from '../utils'
import { ActionForm } from './ActionForm'
import { Badge } from './Badge'

type Search = { state: 'idle' | 'loading' }
  | { state: 'found'; accounts: ArtistAccount[] }
  | { state: 'failed'; message: string }

export function ArtistAccounts({ artistId, accounts, path, view, loading }: {
  artistId: number; accounts: ArtistAccount[]; path: string; view: ArtistArchiveView; loading: boolean
}) {
  const endpoint = path + '/accounts'
  const { expire } = useActions()
  const heading = useId()
  const searchId = useId()
  const toggle = useRef<HTMLButtonElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const restoreFocus = useRef(false)
  const request = useRef<AbortController | null>(null)
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [search, setSearch] = useState<Search>({ state: 'idle' })
  const [saving, setSaving] = useState(false)
  const busy = loading || saving

  useEffect(() => () => request.current?.abort(), [endpoint])
  useEffect(() => { if (open) input.current?.focus() }, [open])
  useEffect(() => {
    if (busy || open || !restoreFocus.current) return
    restoreFocus.current = false
    toggle.current?.focus()
  }, [busy, open])

  function resetSearch() {
    request.current?.abort()
    request.current = null
    setSearch({ state: 'idle' })
  }

  function closeSearch() {
    resetSearch()
    setQuery('')
    setOpen(false)
    restoreFocus.current = true
  }

  async function submitSearch(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const q = query.trim()
    if (!q || busy) return
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setSearch({ state: 'loading' })
    try {
      const result = await api<ArtistAccountMatches>(endpoint + '?' + new URLSearchParams({ q }), { signal: controller.signal })
      if (!controller.signal.aborted) setSearch({ state: 'found', accounts: result.accounts })
    } catch (error) {
      if (controller.signal.aborted) return
      if (expired(error)) expire()
      else setSearch({ state: 'failed', message: friendly(error) })
    }
  }

  return <section className="artist-accounts" aria-labelledby={heading}>
    <div className="artist-accounts-heading">
      <div>
        <h2 id={heading}>Artist accounts</h2>
        <p className="hint">
          The accounts this artwork is attributed to. Profile links are attribution, not watched
          sources. Discovered posts keep their own source account; link that account here to
          browse it under this artist. Linking leaves posts, queues, and artist tags in place.
        </p>
      </div>
      <button type="button" className="small ghost" ref={toggle} aria-expanded={open} aria-controls={searchId}
        disabled={busy} onClick={() => open ? closeSearch() : setOpen(true)}>Link artist account</button>
    </div>
    <ul className="artist-accounts-list" aria-label="Accounts in this archive">
      {accounts.map((account) => <li key={account.id} className="artist-account-row" data-artist-account={account.id}>
        <AccountSummary account={account} current={account.id === artistId} />
        {accounts.length > 1 && <ActionForm action={endpoint} fields={{ action: 'unlink', account_id: account.id, view }}
          followLocationQuery onSaved={closeSearch} onBusyChange={setSaving}>
          <button type="submit" className="small ghost" disabled={busy}
            data-confirm={`Unlink ${account.name} (${sourceLabel(account.source)})? Its artwork will stay in its own archive.`}>Unlink</button>
        </ActionForm>}
      </li>)}
    </ul>
    <div className="artist-account-search" id={searchId} hidden={!open}>
      <form onSubmit={submitSearch} className="artist-account-search-form">
        <label>Search artist accounts
          <input ref={input} type="search" value={query} placeholder="Name, handle, platform, ID or profile URL"
            disabled={busy} onChange={(event) => {
              resetSearch()
              setQuery(event.target.value)
            }} />
        </label>
        <button type="submit" disabled={busy || !query.trim() || search.state === 'loading'}>Search</button>
      </form>
      {search.state === 'loading' && <p className="hint" role="status">Searching artist accounts…</p>}
      {search.state === 'failed' && <p className="action-error" role="alert">{search.message}</p>}
      {search.state === 'found' && (search.accounts.length > 0
        ? <ul className="artist-accounts-list" aria-label="Matching artist accounts">
          {search.accounts.map((account) => <li key={account.id} className="artist-account-row" data-artist-match={account.id}>
            <AccountSummary account={account} />
            <ActionForm action={endpoint} fields={{ action: 'link', account_id: account.id, view }}
              followLocationQuery onSaved={closeSearch} onBusyChange={setSaving}>
              <button type="submit" className="small" disabled={busy}>Link</button>
            </ActionForm>
          </li>)}
        </ul>
        : <p className="hint" role="status">No matching accounts available to link.</p>)}
    </div>
  </section>
}

export function ArtistPlatform({ source }: { source: string }) {
  return <Badge className={'source ' + sourceClass(source)}>{sourceLabel(source)}</Badge>
}

/** A manual artist has no upstream account, so its generated ID is noise. */
export function artistIdentity(source: string, sourceId: string): string {
  return source === 'manual' ? 'Created in this archive' : 'ID: ' + sourceId
}

function AccountSummary({ account, current = false }: { account: ArtistAccount; current?: boolean }) {
  const profile = externalUrl(account.url)
  return <div className="artist-archive-row">
    <ArtistPlatform source={account.source} />
    <strong>{account.name}</strong>
    <span className="hint">{artistIdentity(account.source, account.source_id)}</span>
    {current && <span className="hint">Current account</span>}
    {profile && <a href={profile} target="_blank" rel="noopener noreferrer">Open profile ↗</a>}
  </div>
}
