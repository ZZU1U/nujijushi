import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import {
  api, expired, friendly, type ArtistIndexEntry, type ArtistsPage,
} from '../../api'
import { Actions, useActions } from '../../context'
import { ArtistIndexSummary } from '../../components/ArtistIndexSummary'
import { ArtistMergeReview } from '../../components/ArtistMergeReview'
import { ArtistUnassigned } from '../../components/ArtistUnassigned'
import { artistPath } from '../../routes'
import { sourceLabel } from '../../labels'
import { ActionForm, TextField } from '../../ui'
import { AppLink, Empty, FilterChip, LoadMore } from '../components'
import { plural } from '../../utils'
import '../../screens/artists.css'

type Filters = { q: string; platform: string; watched: string }
const initialFilters: Filters = { q: '', platform: '', watched: '' }
const watchedOptions = [
  { value: '', label: 'Any' },
  { value: 'yes', label: 'Has watched source' },
  { value: 'active', label: 'Watching' },
  { value: 'paused', label: 'Paused' },
  { value: 'mixed', label: 'Mixed' },
  { value: 'none', label: 'No watched source' },
]

export function ArtistsIndex() {
  const shell = useActions()
  const [draft, setDraft] = useState('')
  const [filters, setFilters] = useState<Filters>(initialFilters)
  const [sheetOpen, setSheetOpen] = useState(false)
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

  const query = useCallback((next: Filters, page: number | null) => {
    const params = new URLSearchParams()
    if (next.q) params.set('q', next.q)
    if (next.platform) params.set('platform', next.platform)
    if (next.watched) params.set('watched', next.watched)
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
    api<ArtistsPage>(query(filters, null), { signal: controller.signal }).then((result) => {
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
  }, [filters, revision, query, shell.expire])

  async function more() {
    if (cursor == null || moreBusy || !data) return
    setMoreBusy(true)
    setMoreFailed(false)
    try {
      const result = await api<ArtistsPage>(query(filters, cursor))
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
    setFilters({ ...filters, q: draft.trim() })
    setExtra([])
    setCursor(null)
  }

  function apply(overrides: Partial<Filters>) {
    setFilters({ ...filters, q: draft.trim(), ...overrides })
    setExtra([])
    setCursor(null)
  }

  function clearFilters() {
    setDraft('')
    setFilters(initialFilters)
    setExtra([])
    setCursor(null)
  }

  const artists = data ? [...data.artists, ...extra] : []
  const activeCount = [filters.q, filters.platform, filters.watched].filter(Boolean).length

  return <Actions.Provider value={{ ...shell, refresh }}>
    <div className="app-stack">
      <div className="app-page-heading">
        <h1 className="app-page-title">Artists</h1>
        <button type="button" className="small ghost" aria-expanded={creating}
          aria-controls="create-artist" onClick={() => setCreating(!creating)}>
          {creating ? 'Cancel' : 'Create artist'}
        </button>
      </div>
      <ArtistMergeReview mobile />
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
      <form className="app-filters" onSubmit={search}>
        <input type="search" name="q" value={draft} placeholder="Search artists"
          aria-label="Search artists" onChange={(event) => setDraft(event.target.value)} />
        <button type="submit" disabled={busy && !data}>Search</button>
      </form>
      <div className="app-filter-row">
        <button type="button" className="app-filter-button" aria-expanded={sheetOpen}
          aria-controls="artist-filter-panel" onClick={() => setSheetOpen((open) => !open)}>
          Filters{activeCount > 0 ? ' · ' + activeCount : ''}
        </button>
        {activeCount > 0 && <button type="button" className="ghost small"
          onClick={clearFilters}>Clear filters</button>}
        <span className="hint">{data ? plural(artists.length, 'artist') + ' on this page' : ''}</span>
      </div>
      {sheetOpen && <section className="app-filter-panel" id="artist-filter-panel" aria-label="Artist filters">
        <div className="app-row">
          <strong>Filters</strong>
          <button type="button" className="ghost small" onClick={() => setSheetOpen(false)}>Close</button>
        </div>
        <div className="app-chips" aria-label="Platform filter">
          <span className="app-filter-label">Platform</span>
          <FilterChip active={!filters.platform} onClick={() => apply({ platform: '' })}>Any</FilterChip>
          {(data?.platforms ?? []).map((source) => <FilterChip key={source} active={filters.platform === source}
            onClick={() => apply({ platform: source === filters.platform ? '' : source })}>{sourceLabel(source)}</FilterChip>)}
        </div>
        <div className="app-chips" aria-label="Watched source filter">
          <span className="app-filter-label">Watched source</span>
          {watchedOptions.map(({ value, label }) => <FilterChip key={value} active={filters.watched === value}
            onClick={() => apply({ watched: value })}>{label}</FilterChip>)}
        </div>
        <button type="button" className="app-filter-apply" onClick={() => setSheetOpen(false)}>
          Show {data ? plural(artists.length, 'artist') : ''}
        </button>
      </section>}
      <section className="app-panel">
        {busy && artists.length === 0 ? <p className="hint" role="status">Loading…</p>
          : error ? <p className="app-error" role="alert">{error}</p>
          : artists.length === 0
            ? <Empty>{activeCount > 0 ? 'No artists match these filters.' : 'No artists yet. Import artwork with an identified artist, or create one above.'}</Empty>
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
