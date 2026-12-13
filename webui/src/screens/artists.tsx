import { useEffect, useState, type FormEvent } from 'react'
import type { ArtistIndexEntry, ArtistsPage } from '../api'
import { ActionForm, Actions, PageLink, TextField, useActions } from '../ui'
import { artistIdentity, ArtistPlatform } from '../components/ArtistAccounts'
import { ArtistUnassigned } from '../components/ArtistUnassigned'
import { Badge } from '../components/Badge'
import { PageHeader } from '../components/PageHeader'
import { Field } from '../components/Field'
import { plural } from '../utils'
import { artistPath } from '../routes'
import './artists.css'

function WatchStateChip({ state }: { state: ArtistIndexEntry['watch_state'] }) {
  if (state === 'active') return <Badge tone="green">Watching</Badge>
  if (state === 'paused') return <Badge tone="amber">Paused</Badge>
  if (state === 'mixed') return <Badge tone="accent">Mixed</Badge>
  return <span className="hint">No sources</span>
}

export function Artists({ data, reload, path }: {
  data: ArtistsPage
  reload: (quiet?: boolean) => Promise<ArtistsPage | undefined>
  path: string
}) {
  // The shell's refresh is a no-op; watch actions land back on this page and
  // need the resource's own reload.
  const shell = useActions()
  const params = new URLSearchParams(new URL(path, location.origin).search)
  const q = params.get('q') ?? ''
  const cursor = params.get('cursor')
  const [draft, setDraft] = useState(q)
  const [creating, setCreating] = useState(false)
  useEffect(() => setDraft(q), [q])

  // Keep live checks current, like the watched-sources table this page replaced.
  useEffect(() => {
    let inFlight = false
    function refresh() {
      if (document.hidden || inFlight) return
      inFlight = true
      void reload(true).catch(() => undefined).finally(() => { inFlight = false })
    }
    const timer = window.setInterval(refresh, 5000)
    document.addEventListener('visibilitychange', refresh)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [reload])

  function indexHref(nextQ: string, nextCursor?: string) {
    const query = new URLSearchParams()
    if (nextQ) query.set('q', nextQ)
    if (nextCursor) query.set('cursor', nextCursor)
    return '/artists' + (query.size ? '?' + query.toString() : '')
  }

  function search(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    shell.navigate(indexHref(draft.trim()))
  }

  return <Actions.Provider value={{ ...shell, refresh: () => { void reload() } }}>
    <PageHeader title="Artists"
      description="Accounts with saved posts, source records and watched feeds."
      actions={<button type="button" className={creating ? 'small ghost' : 'small'} aria-expanded={creating}
        aria-controls="create-artist" onClick={() => setCreating(!creating)}>
        {creating ? 'Cancel' : 'Create artist'}
      </button>} />
    <section className="panel">
      {creating && <section className="artist-create" id="create-artist">
        <p className="hint">
          Imported artwork with an identified artist adds one automatically. Create one to add
          watched sources before the first import; imported accounts can be linked later from the
          artist page.
        </p>
        <ActionForm action="/artists" className="fieldrow">
          <Field label="Artist name">
            <TextField name="name" required maxLength={100} placeholder="e.g. Paper Bird" />
          </Field>
          <button type="submit">Create artist</button>
        </ActionForm>
      </section>}
      <form className="filters" onSubmit={search}>
        <label>Search artists
          <input type="search" name="q" value={draft} placeholder="Name, platform or account ID"
            aria-label="Search artists" onChange={(event) => setDraft(event.target.value)} />
        </label>
        <button type="submit">Search</button>
        {q && <PageLink className="button ghost" href={indexHref('')}>Clear</PageLink>}
      </form>
      <p className="hint">
        {data.artists.length === 0
          ? (q ? 'No artist accounts match this search.' : 'No artist accounts yet. Import artwork with an identified artist, or create one above.')
          : plural(data.artists.length, 'account') + ' on this page.'
            + (data.next_cursor ? ' Older accounts are on the next page.' : '')}
      </p>
      {data.artists.length > 0 && <ul className="artist-index-list" aria-label="Artist accounts">
        {data.artists.map((artist) => <li key={artist.id}>
          <PageLink className="artist-index-row" href={artistPath(artist.id)} data-artist-row={artist.id}>
            <span className="artist-index-main">
              <ArtistPlatform source={artist.source} />
              <strong>{artist.name}</strong>
              <span className="hint">{artistIdentity(artist.source, artist.source_id)}</span>
            </span>
            <span className="artist-index-counts hint">
              {plural(artist.saved, 'saved post')} · {plural(artist.source_records, 'source record')} · {plural(artist.watches, 'watched source')}
            </span>
            <WatchStateChip state={artist.watch_state} />
          </PageLink>
        </li>)}
      </ul>}
      {(cursor || data.next_cursor) && <nav className="artist-archive-pages" aria-label="Artist index pagination">
        {cursor && <PageLink className="button ghost" href={indexHref(q)}>First page</PageLink>}
        {data.next_cursor && <PageLink className="button ghost" rel="next"
          href={indexHref(q, String(data.next_cursor))}>Next page</PageLink>}
      </nav>}
    </section>
    <section className="panel">
      <h2>Watched sources</h2>
      <p className="hint">Enabled sources check automatically every 24 hours. Add one from an artist's page; feeds without an artist are listed below.</p>
      <ArtistUnassigned watches={data.unassigned} />
      <p className="hint"><PageLink href="/jobs?kind=watch_check">View watch jobs</PageLink></p>
    </section>
  </Actions.Provider>
}
