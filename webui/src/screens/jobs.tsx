import { PageLink } from '../components/PageLink'
import type { JobsPage } from '../api'
import { JobTable, LoadOlderJobs, useJobPages } from '../components/JobTable'

export function Jobs({ data }: { data: JobsPage }) {
  const { parallel, waiting } = data
  const { jobs, cursor, busy, failed, load } = useJobPages(data, '/jobs', 25)
  return <section className="panel">
    <h2>Jobs</h2>
    <p className="hint">
      Publishing, uploading and importing all happen here, in the background: the page you
      clicked from returned at once and this list shows the real progress.
      {' '}{parallel} import{parallel === 1 ? '' : 's'} run in parallel{waiting > 0 ? ', ' + waiting + ' waiting' : ''}
      {' '}· raise <code>[import] max_concurrent</code> to do more at once.
    </p>
    <JobTable jobs={jobs} layout="history"
      empty={<p className="hint">No jobs yet. <PageLink href="/import">Import something</PageLink> or publish from the dashboard.</p>} />
    <LoadOlderJobs cursor={cursor} busy={busy} failed={failed} onLoad={() => void load()} />
    {jobs.length > 0 && <p className="hint" data-live-hint="">active jobs update in place; reload to see jobs started elsewhere</p>}
  </section>
}
