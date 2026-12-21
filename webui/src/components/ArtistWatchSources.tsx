import { useEffect, useId, useState } from 'react'
import type {
  ArtistArchivePage, ArtistArchiveView, ArtistSourceSuggestion, ArtistWatchSuggestion, Watch,
} from '../api'
import { artistPath } from '../routes'
import { externalUrl } from '../utils'
import { ActionForm, TextField } from '../ui'
import { ArtistPlatform } from './ArtistAccounts'
import { Badge } from './Badge'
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
export function ArtistWatchSources({
  path, watches, view, mobile = false, reload, suggestions, dismissedSuggestions,
}: {
  path: string
  watches: Watch[]
  view: ArtistArchiveView
  mobile?: boolean
  reload: (quiet?: boolean) => Promise<ArtistArchivePage | undefined>
  suggestions: ArtistSourceSuggestion[]
  dismissedSuggestions: ArtistSourceSuggestion[]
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
  const [sourceBusy, setSourceBusy] = useState(false)
  const suggestionEndpoint = path + '/source-suggestions'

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
    {(suggestions.length > 0 || dismissedSuggestions.length > 0) && <div className="artist-description-sources">
      <div className="artist-description-sources-heading">
        <h3>Found in description</h3>
        <span className="hint">Profile links are saved as suggestions. Activate one to start watching it.</span>
      </div>
      {suggestions.length > 0 && <ul className="artist-source-suggestions" aria-label="Inactive sources found in descriptions">
        {suggestions.map((item) => {
          const href = externalUrl(item.url)
          return <li key={item.id} className="artist-source-suggestion" data-source-suggestion={item.id}>
            <div className="artist-watch-main">
              <div className="artist-archive-row">
                <ArtistPlatform source={item.source} />
                {href
                  ? <ExternalLink href={href}>{item.url} ↗</ExternalLink>
                  : <span>{item.url}</span>}
                <Badge>Not active</Badge>
              </div>
              <span className="hint">
                {item.origin === 'profile' ? 'From private description' : 'From source description'}
              </span>
            </div>
            <div className="artist-source-suggestion-actions">
              <ActionForm className="inline" action={suggestionEndpoint}
                fields={{ action: 'activate', suggestion_id: item.id }} onBusyChange={setSourceBusy}>
                <button type="submit" className="small" disabled={sourceBusy}>Activate</button>
              </ActionForm>
              <ActionForm className="inline" action={suggestionEndpoint}
                fields={{ action: 'dismiss', suggestion_id: item.id }} onBusyChange={setSourceBusy}>
                <button type="submit" className="small ghost" disabled={sourceBusy}>Dismiss</button>
              </ActionForm>
            </div>
          </li>
        })}
      </ul>}
      {dismissedSuggestions.length > 0 && <details className="artist-dismissed-sources">
        <summary>Dismissed sources ({dismissedSuggestions.length})</summary>
        <ul className="artist-source-suggestions" aria-label="Dismissed description sources">
          {dismissedSuggestions.map((item) => {
            const href = externalUrl(item.url)
            return <li key={item.id} className="artist-source-suggestion" data-dismissed-source-suggestion={item.id}>
              <div className="artist-archive-row">
                <ArtistPlatform source={item.source} />
                {href ? <ExternalLink href={href}>{item.url} ↗</ExternalLink> : <span>{item.url}</span>}
              </div>
              <ActionForm className="inline" action={suggestionEndpoint}
                fields={{ action: 'restore', suggestion_id: item.id }} onBusyChange={setSourceBusy}>
                <button type="submit" className="small ghost" disabled={sourceBusy}>Restore</button>
              </ActionForm>
            </li>
          })}
        </ul>
      </details>}
    </div>}
    {watches.length === 0
      ? <p className="hint">No sources watched for this artist yet.</p>
      : <ul className="artist-watches-list" aria-label="Watched sources">
        {watches.map((watch) => <WatchRow key={watch.id} watch={watch} back={back} mobile={mobile}
          detach={{ endpoint, view }} />)}
      </ul>}
  </section>
}
