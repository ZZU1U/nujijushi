import { useEffect, useState, type FormEvent } from 'react'
import type { ArtistsPage } from '../api'
import { Actions, ActionForm, PageLink, TextField, useActions, useCan } from '../ui'
import { ArtistIndexSummary } from '../components/ArtistIndexSummary'
import { ArtistMergeReview } from '../components/ArtistMergeReview'
import { ArtistUnassigned } from '../components/ArtistUnassigned'
import { PageHeader } from '../components/PageHeader'
import { Field } from '../components/Field'
import { plural } from '../utils'
import { sourceLabel } from '../labels'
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
  const canCurate = useCan('curate')
  const params = new URLSearchParams(new URL(path, location.origin).search)
  const q = params.get('q') ?? ''
  const platform = params.get('platform') ?? ''
  const watched = params.get('watched') ?? ''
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

  function indexHref(next: { q?: string; platform?: string; watched?: string; cursor?: string | null }) {
    const query = new URLSearchParams()
    if (next.q) query.set('q', next.q)
    if (next.platform) query.set('platform', next.platform)
    if (next.watched) query.set('watched', next.watched)
    if (next.cursor) query.set('cursor', next.cursor)
    return '/artists' + (query.size ? '?' + query.toString() : '')
  }

  function filterHref(overrides: { platform?: string; watched?: string } = {}) {
    return indexHref({
      q: draft.trim(),
      platform: overrides.platform ?? platform,
      watched: overrides.watched ?? watched,
    })
  }

  function search(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    shell.navigate(filterHref())
  }

  const filtered = Boolean(q || platform || watched)

  return <Actions.Provider value={{ ...shell, refresh: () => { void reload() } }}>
    <PageHeader title="Artists"
      description="Each artist has one profile for all linked accounts, artwork and watched sources."
      actions={canCurate && <button type="button" className={creating ? 'small ghost' : 'small'} aria-expanded={creating}
        aria-controls="create-artist" onClick={() => setCreating(!creating)}>
        {creating ? 'Cancel' : 'Create artist'}
      </button>} />
    <ArtistMergeReview />
    <section className="panel">
      {canCurate && creating && <section className="artist-create" id="create-artist">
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
      <form className="post-toolbar artist-index-toolbar" onSubmit={search} aria-label="Filter artists">
        <input className="post-search-input" type="search" name="q" value={draft}
          placeholder="Name, handle or watched feed"
          aria-label="Search artists" onChange={(event) => setDraft(event.target.value)} />
        <select name="platform" aria-label="Platform" value={platform}
          onChange={(event) => shell.navigate(filterHref({ platform: event.target.value }))}>
          <option value="">All platforms</option>
          {data.platforms.map((source) => <option key={source} value={source}>{sourceLabel(source)}</option>)}
        </select>
        <select name="watched" aria-label="Watched sources" value={watched}
          onChange={(event) => shell.navigate(filterHref({ watched: event.target.value }))}>
          <option value="">Any watched sources</option>
          <option value="yes">Has watched source</option>
          <option value="active">Watching</option>
          <option value="paused">Paused</option>
          <option value="mixed">Mixed</option>
          <option value="none">No watched source</option>
        </select>
        <button type="submit" className="small">Search</button>
        {filtered && <PageLink className="button ghost small" href={indexHref({})}>Clear</PageLink>}
        <span className="hint artist-index-count">{plural(data.artists.length, 'artist')} on this page</span>
      </form>
      {data.artists.length === 0 && <p className="hint">
        {filtered ? 'No artists match these filters.' : 'No artists yet. Import artwork with an identified artist, or create one above.'}
      </p>}
      {data.artists.length > 0 && <ul className="artist-index-list" aria-label="Artists">
        {data.artists.map((artist) => <li key={artist.id}>
          <PageLink className="artist-index-row" href={artistPath(artist.id)} data-artist-row={artist.id}>
            <ArtistIndexSummary artist={artist} />
          </PageLink>
        </li>)}
      </ul>}
      {(cursor || data.next_cursor) && <nav className="artist-archive-pages" aria-label="Artist index pagination">
        {cursor && <PageLink className="button ghost" href={indexHref({ q, platform, watched })}>First page</PageLink>}
        {data.next_cursor && <PageLink className="button ghost" rel="next"
          href={indexHref({ q, platform, watched, cursor: String(data.next_cursor) })}>Next page</PageLink>}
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
