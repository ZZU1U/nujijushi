import { useEffect, useId, useState } from 'react'
import type { ArtistArchivePage, ArtistArchiveView, ArtistWatchSuggestion, Watch } from '../api'
import { artistPath } from '../routes'
import { ActionForm, TextField } from '../ui'
import { ArtistPlatform } from './ArtistAccounts'
import { ExternalLink } from './ExternalLink'
import { WatchRow } from './WatchRow'

function FirstCheckLimit() {
  return <label>First check limit <TextField name="initial_batch" type="number" min="1" max="3000" defaultValue="10" /></label>
}

export function ArtistWatchSuggestions({ suggestions, view, back }: {
  suggestions: ArtistWatchSuggestion[]; view: ArtistArchiveView; back: string
}) {
  if (!suggestions.length) return null
  return <section className="artist-suggestions" aria-labelledby="artist-suggestions-title">
    <h2 id="artist-suggestions-title">From imported artwork</h2>
    {suggestions.map(({ account_id, name, url, source, watch_id }) =>
      <ActionForm key={account_id + ':' + url} className="artist-suggestion" data-watch-suggestion={account_id}
        action={artistPath(account_id) + '/watches'} fields={watch_id == null
          ? { action: 'add', url, name, view, back }
          : { action: 'attach', watch_id, view, back }}>
        <div className="artist-archive-row">
          <ArtistPlatform source={source} />
          {name !== url && <strong>{name}</strong>}
          <ExternalLink href={url}>{url} ↗</ExternalLink>
        </div>
        {watch_id == null ? <>
          <FirstCheckLimit />
          <button type="submit">Watch</button>
        </> : <button type="submit">Attach watch</button>}
      </ActionForm>)}
  </section>
}

/**
 * The watched feeds whose artist is this account (or one of its linked
 * accounts). Checks run through the existing watch endpoints and return here;
 * add, bulk pause/resume, and detach use the artist page's own action.
 */
export function ArtistWatchSources({ path, watches, view, mobile = false, reload }: {
  path: string
  watches: Watch[]
  view: ArtistArchiveView
  mobile?: boolean
  reload: (quiet?: boolean) => Promise<ArtistArchivePage | undefined>
}) {
  const heading = useId()
  const endpoint = path + '/watches'
  const back = path + (view === 'sources' ? '?view=sources' : '')
  const checking = watches.some((watch) => watch.job?.active)
  // A feed that has never run has no job in this payload yet: the scheduler
  // creates one within its next pass, so keep refreshing until it lands.
  const awaitingFirstCheck = watches.some((watch) => watch.enabled && !watch.last_run_at)
  const live = checking || awaitingFirstCheck
  const anyEnabled = watches.some((watch) => watch.enabled)
  const anyPaused = watches.some((watch) => !watch.enabled)
  const [formKey, setFormKey] = useState(0)

  // Live checks (or a first check the scheduler has not picked up yet) change
  // the row while they run; refresh quietly until they settle. Everything else
  // updates through the actions' own return location.
  useEffect(() => {
    if (!live) return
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
  }, [reload, live])

  return <section id="artist-watches" tabIndex={-1} className="artist-watches" aria-labelledby={heading} data-mobile={mobile || undefined}>
    <div className="artist-accounts-heading">
      <div>
        <h2 id={heading}>Watched sources</h2>
        <p className="hint">Enabled feeds check independently every 24 hours.</p>
      </div>
      <div className="artist-watch-bulk">
        {anyEnabled && <ActionForm className="inline" action={endpoint} fields={{ action: 'pause_all', view }} followLocationQuery>
          <button className="small ghost" type="submit" title="Pause every source listed for this artist">Pause all</button>
        </ActionForm>}
        {anyPaused && <ActionForm className="inline" action={endpoint} fields={{ action: 'resume_all', view }} followLocationQuery>
          <button className="small" type="submit" title="Resume every source listed for this artist">Resume all</button>
        </ActionForm>}
      </div>
    </div>
    <ActionForm key={formKey} action={endpoint} className="artist-watch-add" dirtyGuard fields={{ action: 'add', view }}
      onSaved={(result) => { if (result.message === 'Watch added') setFormKey((key) => key + 1) }}>
      <label>Name <TextField name="name" maxLength={100} placeholder="Defaults to the feed URL" /></label>
      <label>Feed URL <TextField name="url" type="url" required /></label>
      <FirstCheckLimit />
      <button type="submit">Add source</button>
    </ActionForm>
    <p className="hint">
      Pixiv, FANBOX, Patreon or Pawchive creator pages, Pawchive posts, X or Bluesky media feeds,
      and Danbooru or Gelbooru tag searches.
    </p>
    {watches.length === 0
      ? <p className="hint">No sources watched for this artist yet.</p>
      : <ul className="artist-watches-list" aria-label="Watched sources">
        {watches.map((watch) => <WatchRow key={watch.id} watch={watch} back={back} mobile={mobile}
          detach={{ endpoint, view }} />)}
      </ul>}
  </section>
}
