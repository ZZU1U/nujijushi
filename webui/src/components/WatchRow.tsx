import type { ReactNode } from 'react'
import type { ArtistArchiveView, Watch } from '../api'
import { ConfirmSubmit } from '../app/components'
import { formatDateTime, formatShortDateTime } from '../time'
import { externalUrl } from '../utils'
import { ActionForm } from './ActionForm'
import { ArtistPlatform } from './ArtistAccounts'
import { Badge } from './Badge'
import { JobProgress } from './JobProgress'

/** One watched feed, on the artist page or in the index's unassigned panel. */
export function WatchRow({ watch, back, mobile = false, detach, trailing }: {
  watch: Watch
  /** Where the reused watch actions return to after saving. */
  back: string
  mobile?: boolean
  /** Offered on artist pages: keep the watch, stop showing it for this artist. */
  detach?: { artistId: number; view: ArtistArchiveView }
  /** Extra controls rendered inside this row, e.g. the unassigned Attach flow. */
  trailing?: ReactNode
}) {
  const active = Boolean(watch.job?.active)
  const href = externalUrl(watch.url)
  return <li className="artist-watch" data-watch={watch.id} data-mobile={mobile || undefined}>
    <div className="artist-watch-main">
      <div className="artist-archive-row">
        <ArtistPlatform source={watch.source} />
        <strong className="watch-name">{watch.name}</strong>
        {href
          ? <a className="watch-feed" href={href} target="_blank" rel="noopener noreferrer" title={watch.url}>{watch.url}</a>
          : <span className="hint">{watch.url}</span>}
      </div>
      <div className="artist-archive-row hint">
        <span>{watch.last_run_at
          ? <>Last <time dateTime={watch.last_run_at} title={formatDateTime(watch.last_run_at)}>{formatShortDateTime(watch.last_run_at)}</time></>
          : 'Never checked'}</span>
        {!watch.enabled
          ? <Badge tone="amber">Paused</Badge>
          : active
            ? <span>Checking now</span>
            : watch.next_run_at
              ? <>Next <time dateTime={watch.next_run_at} title={formatDateTime(watch.next_run_at)}>{formatShortDateTime(watch.next_run_at)}</time></>
              : <span>First check queued</span>}
      </div>
      <div className="watch-result-text">
        {watch.job
          ? <span title={watch.job.message ?? undefined}><JobProgress initial={watch.job} /></span>
          : <span className="hint">{watch.last_run_at
            ? 'No check result recorded.'
            : 'First check will consider up to ' + watch.initial_batch + ' posts.'}</span>}
      </div>
    </div>
    <div className="artist-watch-actions">
      <ActionForm className="inline" action={'/watches/' + watch.id + '/check'} fields={{ back }}>
        <button type="submit" className="small"
          disabled={!watch.enabled || active}
          title={!watch.enabled
            ? 'Resume the watch before checking it'
            : active ? 'A check is already queued or running' : 'Queue a check now'}>
          Check now
        </button>
      </ActionForm>
      <ActionForm className="inline" action={'/watches/' + watch.id + '/toggle'} fields={{ back }}>
        {watch.enabled
          ? <button className="small ghost" type="submit" name="action" value="pause" title="Stop automatic checks; a queued check can still finish">Pause</button>
          : <button className="small" type="submit" name="action" value="resume" title="Resume automatic checks from the saved checkpoint">Resume</button>}
      </ActionForm>
      {detach && <ActionForm className="inline" action={'/artists/' + detach.artistId + '/watches'}
        fields={{ action: 'detach', watch_id: watch.id, view: detach.view }} followLocationQuery>
        <button className="small ghost" type="submit"
          title="Stop listing this source for this artist; the watch itself is kept">Detach</button>
      </ActionForm>}
      <ActionForm className="inline" action={'/watches/' + watch.id + '/remove'} fields={{ back }}>
        {mobile
          ? <ConfirmSubmit label="Remove" confirmLabel="Remove this watched source" className="small danger" disabled={active} />
          : <button className="small danger" type="submit" disabled={active}
              data-confirm="Remove this watched source and its checkpoints? The posts already imported stay in the archive."
              title={active ? 'Wait for the running check to finish before removing the watch' : 'Remove this watched source'}>
              Remove
            </button>}
      </ActionForm>
    </div>
    {trailing}
  </li>
}
