import { useCallback, useEffect, useState } from 'react'
import { api, expired, type Job, type JobsPage } from '../../api'
import { useLiveJobs } from '../../components/JobProgress'
import { useActions } from '../../context'
import { Resource } from '../../resource'
import { ActionForm } from '../../ui'
import { AppLink, Empty, JobLine, LoadMore, useInfiniteTrigger } from '../components'

export function Jobs() {
  return <Resource<JobsPage> path="/jobs?limit=20" initialJobs={(data) => data.jobs}>
    {(data) => <JobsList data={data} />}
  </Resource>
}

function JobsList({ data }: { data: JobsPage }) {
  const page = useActions()
  const [extra, setExtra] = useState<Job[]>([])
  const [cursor, setCursor] = useState<number | null>(data.next_cursor)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    setExtra([])
    setCursor(data.next_cursor)
    setFailed(false)
  }, [data])

  const jobs = useLiveJobs([...data.jobs, ...extra])

  const load = useCallback(async () => {
    if (!cursor || busy) return
    setBusy(true)
    setFailed(false)
    try {
      const next = await api<JobsPage>('/jobs?limit=20&before=' + cursor)
      const seen = new Set([...data.jobs, ...extra].map((job) => job.id))
      const fresh = next.jobs.filter((job) => !seen.has(job.id))
      setExtra((current) => [...current, ...fresh])
      setCursor(next.next_cursor)
      for (const job of fresh) {
        if (job.active) void page.follow(job.id)
      }
    } catch (error) {
      if (expired(error)) page.expire()
      else setFailed(true)
    } finally {
      setBusy(false)
    }
  }, [busy, cursor, data, extra, page])

  const sentinel = useInfiniteTrigger(failed ? null : cursor, load)

  return <div className="app-stack">
    <h1 className="app-page-title">Jobs</h1>
    <p className="hint">
      Imports, publish sends and backups run in the background. {data.parallel} {data.parallel === 1 ? 'import runs' : 'imports run'} in parallel{data.waiting ? ', ' + data.waiting + ' waiting' : ''}.
    </p>
    {jobs.length === 0 ? <Empty>No jobs yet.</Empty> : <div className="app-list">
      {jobs.map((job) => <div key={job.id} className="app-job-wrap">
        <JobLine job={job} />
        <div className="app-row">
          {job.post_id && <AppLink className="button small ghost" to={'/posts/' + job.post_id}>Open post</AppLink>}
          {job.retryable && <ActionForm action="/jobs/retry" className="app-inline-form" fields={{ id: job.id, back: '/jobs' }}>
            <button type="submit" className="ghost small">Retry import</button>
          </ActionForm>}
        </div>
      </div>)}
    </div>}
    <div ref={sentinel} className="app-sentinel" aria-hidden="true" />
    <LoadMore cursor={cursor} busy={busy} failed={failed} onLoad={() => void load()} />
  </div>
}
