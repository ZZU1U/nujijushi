import { useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { api, expired, friendly, type ArtistIndexEntry, type ArtistsPage, type Watch } from '../api'
import { useActions } from '../context'
import { externalUrl } from '../utils'
import { ActionForm } from './ActionForm'
import { artistIdentity, ArtistPlatform } from './ArtistAccounts'
import { WatchRow } from './WatchRow'

type Search = { state: 'idle' | 'loading' }
  | { state: 'found'; artists: ArtistIndexEntry[] }
  | { state: 'failed'; message: string }

/**
 * Feeds watched before they had an artist page, or detached since. Each one can
 * be attached to an artist account found through the same bounded search the
 * index uses; the attach action then opens that artist's page.
 */
export function ArtistUnassigned({ watches, mobile = false, loading = false }: {
  watches: Watch[]; mobile?: boolean; loading?: boolean
}) {
  if (watches.length === 0) return null
  return <details className="artist-unassigned" data-mobile={mobile || undefined} open>
    <summary>Sources without an artist <span className="hint">({watches.length})</span></summary>
    <ul className="artist-watches-list" aria-label="Sources without an artist">
      {watches.map((watch) => <WatchRow key={watch.id} watch={watch} back="/artists" mobile={mobile}
        trailing={<AttachWatch watch={watch} mobile={mobile} loading={loading} />} />)}
    </ul>
  </details>
}

function AttachWatch({ watch, mobile, loading }: { watch: Watch; mobile: boolean; loading: boolean }) {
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

  useEffect(() => () => request.current?.abort(), [])
  useEffect(() => { if (open) input.current?.focus() }, [open])
  useEffect(() => {
    if (busy || open || !restoreFocus.current) return
    restoreFocus.current = false
    toggle.current?.focus()
  }, [busy, open])

  function closeSearch() {
    request.current?.abort()
    request.current = null
    setSearch({ state: 'idle' })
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
      const result = await api<ArtistsPage>('/artists?' + new URLSearchParams({ q }), { signal: controller.signal })
      if (!controller.signal.aborted) setSearch({ state: 'found', artists: result.artists })
    } catch (error) {
      if (controller.signal.aborted) return
      if (expired(error)) expire()
      else setSearch({ state: 'failed', message: friendly(error) })
    }
  }

  return <div className="artist-attach" aria-labelledby={heading}>
    <button type="button" className="small" ref={toggle} id={heading} aria-expanded={open} aria-controls={searchId}
      disabled={busy} onClick={() => open ? closeSearch() : setOpen(true)}>Attach</button>
    <div id={searchId} hidden={!open}>
      <form onSubmit={submitSearch} className="artist-account-search-form">
        <label>Search artists to attach
          <input ref={input} type="search" value={query} placeholder="Name, platform or account ID"
            disabled={busy} onChange={(event) => {
              request.current?.abort()
              request.current = null
              setSearch({ state: 'idle' })
              setQuery(event.target.value)
            }} />
        </label>
        <button type="submit" disabled={busy || !query.trim() || search.state === 'loading'}>Search</button>
      </form>
      {search.state === 'loading' && <p className="hint" role="status">Searching artists…</p>}
      {search.state === 'failed' && <p className="action-error" role="alert">{search.message}</p>}
      {search.state === 'found' && (search.artists.length > 0
        ? <ul className="artist-accounts-list" aria-label="Artists that can take this source">
          {search.artists.map((artist) => <li key={artist.id} className="artist-account-row" data-artist-attach-match={artist.id}>
            <div className="artist-archive-row">
              <ArtistPlatform source={artist.source} />
              <strong>{artist.name}</strong>
              <span className="hint">{artistIdentity(artist.source, artist.source_id)}</span>
              {artist.url && externalUrl(artist.url)
                && <a href={externalUrl(artist.url)} target="_blank" rel="noopener noreferrer">Open profile ↗</a>}
            </div>
            <ActionForm action={'/artists/' + artist.id + '/watches'}
              fields={{ action: 'attach', watch_id: watch.id, view: 'saved' }}
              onSaved={closeSearch} onBusyChange={setSaving}>
              <button type="submit" className="small" disabled={busy}
                title={'Attach ' + watch.name + ' to ' + artist.name}>Attach</button>
            </ActionForm>
          </li>)}
        </ul>
        : <p className="hint" role="status">No matching artist accounts.</p>)}
    </div>
  </div>
}
