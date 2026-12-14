import { useEffect, useState, type FormEvent } from 'react'
import type { ArtistsPage } from '../api'
import { ActionForm, Actions, PageLink, TextField, useActions } from '../ui'
import { ArtistIndexSummary } from '../components/ArtistIndexSummary'
import { ArtistUnassigned } from '../components/ArtistUnassigned'
import { PageHeader } from '../components/PageHeader'
import { Field } from '../components/Field'
import { plural } from '../utils'
import { artistPath } from '../routes'
import './artists.css'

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
      description="Each artist has one profile for all linked accounts, artwork and watched sources."
      actions={<button type="button" className={creating ? 'small ghost' : 'small'} aria-expanded={creating}
        aria-controls="create-artist" onClick={() => setCreating(!creating)}>
        {creating ? 'Cancel' : 'Create artist'}
      </button>} />
    <section className="panel">
      {creating && <section className="artist-create" id="create-artist">
        <p className="hint">
          Imports create profiles automatically. Create one now to watch a feed and link accounts later.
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
          <input type="search" name="q" value={draft} placeholder="Name, handle, platform or watched feed"
            aria-label="Search artists" onChange={(event) => setDraft(event.target.value)} />
        </label>
        <button type="submit">Search</button>
        {q && <PageLink className="button ghost" href={indexHref('')}>Clear</PageLink>}
      </form>
      <p className="hint">
        {data.artists.length === 0
          ? (q ? 'No artists match this search.' : 'No artists yet. Import artwork with an identified artist, or create one above.')
          : plural(data.artists.length, 'artist') + ' on this page.'}
      </p>
      {data.artists.length > 0 && <ul className="artist-index-list" aria-label="Artists">
        {data.artists.map((artist) => <li key={artist.id}>
          <PageLink className="artist-index-row" href={artistPath(artist.id)} data-artist-row={artist.id}>
            <ArtistIndexSummary artist={artist} />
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
