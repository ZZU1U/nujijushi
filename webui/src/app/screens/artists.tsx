import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import {
  api, expired, friendly, type ArtistIndexEntry, type ArtistsPage,
} from '../../api'
import { Actions, useActions } from '../../context'
import { ArtistIndexSummary } from '../../components/ArtistIndexSummary'
import { ArtistUnassigned } from '../../components/ArtistUnassigned'
import { artistPath } from '../../routes'
import { ActionForm, TextField } from '../../ui'
import { AppLink, Empty, LoadMore } from '../components'
import '../../screens/artists.css'

export function ArtistsIndex() {
  const shell = useActions()
  const [draft, setDraft] = useState('')
  const [applied, setApplied] = useState('')
  const [creating, setCreating] = useState(false)
  const [data, setData] = useState<ArtistsPage>()
  const [extra, setExtra] = useState<ArtistIndexEntry[]>([])
  const [cursor, setCursor] = useState<number | null>(null)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(true)
  const [moreBusy, setMoreBusy] = useState(false)
  const [moreFailed, setMoreFailed] = useState(false)
  const [revision, setRevision] = useState(0)
  const request = useRef<AbortController | null>(null)
  const refresh = useCallback(() => setRevision((value) => value + 1), [])

  const query = useCallback((q: string, page: number | null) => {
    const params = new URLSearchParams()
    if (q) params.set('q', q)
    if (page != null) params.set('cursor', String(page))
    params.set('limit', '24')
    return '/artists' + (params.size ? '?' + params.toString() : '')
  }, [])

  useEffect(() => {
    const controller = new AbortController()
    request.current?.abort()
    request.current = controller
    setBusy(true)
    setError('')
    api<ArtistsPage>(query(applied, null), { signal: controller.signal }).then((result) => {
      if (controller.signal.aborted) return
      setData(result)
      setExtra([])
      setCursor(result.next_cursor)
    }).catch((next) => {
      if (controller.signal.aborted) return
      if (expired(next)) shell.expire()
      else setError(friendly(next))
    }).finally(() => {
      if (!controller.signal.aborted) setBusy(false)
    })
    return () => controller.abort()
  }, [applied, revision, query, shell.expire])

  async function more() {
    if (cursor == null || moreBusy || !data) return
    setMoreBusy(true)
    setMoreFailed(false)
    try {
      const result = await api<ArtistsPage>(query(applied, cursor))
      const seen = new Set(data.artists.map((artist) => artist.id))
      const fresh = result.artists.filter((artist) => !seen.has(artist.id))
      setExtra((current) => current.concat(fresh))
      setCursor(result.next_cursor)
    } catch (next) {
      if (expired(next)) shell.expire()
      else setMoreFailed(true)
    } finally {
      setMoreBusy(false)
    }
  }

  function search(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    setApplied(draft.trim())
    setExtra([])
    setCursor(null)
  }

  const artists = data ? [...data.artists, ...extra] : []

  return <Actions.Provider value={{ ...shell, refresh }}>
    <div className="app-stack">
      <div className="app-page-heading">
        <h1 className="app-page-title">Artists</h1>
        <button type="button" className="small ghost" aria-expanded={creating}
          aria-controls="create-artist" onClick={() => setCreating(!creating)}>
          {creating ? 'Cancel' : 'Create artist'}
        </button>
      </div>
      {creating && <section className="app-panel" id="create-artist">
        <p className="hint">
          Imports create profiles automatically. Create one now to watch a feed and link accounts later.
        </p>
        <ActionForm action="/artists" className="app-form">
          <label>Artist name
            <TextField name="name" required maxLength={100} placeholder="e.g. Paper Bird" />
          </label>
          <button type="submit">Create artist</button>
        </ActionForm>
      </section>}
      <section className="app-panel">
        <form className="app-form" onSubmit={search}>
          <label>Search artists
            <input type="search" name="q" value={draft} placeholder="Name, handle, platform or watched feed"
              aria-label="Search artists" onChange={(event) => setDraft(event.target.value)} />
          </label>
          <button type="submit" disabled={busy && !data}>Search</button>
        </form>
        {busy && artists.length === 0 ? <p className="hint" role="status">Loading…</p>
          : error ? <p className="app-error" role="alert">{error}</p>
          : artists.length === 0
            ? <Empty>{applied ? 'No artists match this search.' : 'No artists yet. Import artwork with an identified artist, or create one above.'}</Empty>
            : <div className="artist-index-list">
              {artists.map((artist) => <AppLink key={artist.id} className="artist-index-row" to={artistPath(artist.id)}
                data-artist-row={artist.id}>
                <ArtistIndexSummary artist={artist} />
              </AppLink>)}
            </div>}
        {data && <ArtistUnassigned watches={data.unassigned} mobile loading={busy} />}
        {cursor != null && <LoadMore cursor={cursor} busy={moreBusy} failed={moreFailed} onLoad={() => void more()} />}
      </section>
    </div>
  </Actions.Provider>
}
