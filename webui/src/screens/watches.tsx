import { useEffect, useState } from 'react'
import { ActionForm, TextField, JobProgress, PageLink, externalUrl, text } from '../ui'
import { Badge } from '../components/Badge'
import { DataTable, type Column } from '../components/DataTable'
import { formatDateTime, formatShortDateTime } from '../time'
import { plural } from '../utils'
import { sourceClass, sourceLabel } from '../labels'
import type { WatchesPage } from '../api'

type Watch = WatchesPage['watches'][number]

const columns: Column<Watch>[] = [
  {
    label: 'source', width: '6rem',
    cell: (watch) => <Badge className={'source ' + sourceClass(watch.source)}>{sourceLabel(watch.source)}</Badge>,
  },
  {
    label: 'name', width: '11rem',
    cell: (watch) => <span className="watch-name">{watch.name}</span>,
  },
  {
    label: 'feed', title: 'the page checked for newly published artwork', width: '14%',
    cell: (watch) => {
      const href = externalUrl(watch.url)
      return href
        ? <a className="watch-feed" href={href} target="_blank" rel="noopener noreferrer" title={watch.url}>{watch.url}</a>
        : <span className="hint">{watch.url}</span>
    },
  },
  {
    label: 'last check', className: 'hint nowrap', width: '7.5rem',
    cell: (watch) => watch.last_run_at
      ? <time dateTime={watch.last_run_at} title={formatDateTime(watch.last_run_at)}>{formatShortDateTime(watch.last_run_at)}</time>
      : 'Never',
  },
  {
    label: 'next check', className: 'hint nowrap', width: '8rem',
    cell: (watch) => {
      if (!watch.enabled) return <Badge tone="amber">Paused</Badge>
      if (watch.job?.active) return 'Checking now'
      return watch.next_run_at
        ? <time dateTime={watch.next_run_at} title={formatDateTime(watch.next_run_at)}>{formatShortDateTime(watch.next_run_at)}</time>
        : 'First check queued'
    },
  },
  {
    label: 'result', className: 'watch-result',
    cell: (watch) => watch.job
      ? <span className="watch-result-text" title={watch.job.message ?? undefined}><JobProgress initial={watch.job} /></span>
      : <span className="hint">{watch.last_run_at
        ? 'No check result recorded.'
        : 'First check will consider up to ' + watch.initial_batch + ' posts.'}</span>,
  },
  {
    label: 'actions', hideLabel: true, className: 'actions', width: '14.5rem',
    cell: (watch) => {
      const active = Boolean(watch.job?.active)
      return <>
        <ActionForm className="inline" action={text('/watches/', watch.id, '/check')}>
          <button type="submit" className="small"
            disabled={!watch.enabled || active}
            title={!watch.enabled
              ? 'Resume the watch before checking it'
              : active ? 'A check is already queued or running' : 'Queue a check now'}>
            Check now
          </button>
        </ActionForm>
        <ActionForm className="inline" action={text('/watches/', watch.id, '/toggle')}>
          {watch.enabled
            ? <button className="small ghost" type="submit" name="action" value="pause" title="Stop automatic checks; a queued check can still finish">Pause</button>
            : <button className="small" type="submit" name="action" value="resume" title="Resume automatic checks from the saved checkpoint">Resume</button>}
        </ActionForm>
        <ActionForm className="inline" action={text('/watches/', watch.id, '/remove')}>
          <button className="small danger" type="submit" disabled={active}
            data-confirm="Remove this watched source and its checkpoints? The posts already imported stay in the archive."
            title={active ? 'Wait for the running check to finish before removing the watch' : 'Remove this watched source'}>
            Remove
          </button>
        </ActionForm>
      </>
    },
  },
]

export function Watches({ data, reload }: { data: WatchesPage; reload: (quiet?: boolean) => Promise<WatchesPage | undefined> }) {
  const { watches } = data
  const [formKey, setFormKey] = useState(0)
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

  return <>
    <section className="panel">
      <h1>Watched sources</h1>
      <ActionForm key={formKey} action="/watches" className="fieldrow" dirtyGuard
        onSaved={(result) => { if (result.message === 'Watch added') setFormKey((key) => key + 1) }}>
        <label>Name <TextField name="name" maxLength={100} required /></label>
        <label>Feed URL <TextField name="url" type="url" required /></label>
        <label>First check limit <TextField name="initial_batch" type="number" min="1" max="3000" defaultValue="10" /></label>
        <button type="submit">Add watch</button>
      </ActionForm>
      <p className="hint">Pixiv, FANBOX, and Patreon creator pages, Pawchive creator pages (a post link watches its creator), X and Bluesky artist media feeds, and Danbooru and Gelbooru tag searches.</p>
    </section>
    <section className="panel">
      <p className="hint">
        {watches.length === 0
          ? 'No watched sources yet.'
          : plural(watches.length, 'source') + '. Enabled sources check automatically every 24 hours.'}
        {watches.length > 0 && <> <PageLink href="/jobs?kind=watch_check">View watch jobs</PageLink></>}
      </p>
      {watches.length > 0 && <DataTable label="Watched sources" className="watch-table" compact scroll="page"
        rows={watches} columns={columns} rowKey={(watch) => watch.id}
        rowAttributes={(watch) => ({
          id: 'watch-' + watch.id,
          'data-watch': watch.id,
          ...(watch.job ? { 'data-job': watch.job.id, 'data-state': watch.job.state } : {}),
        })} />}
    </section>
  </>
}
