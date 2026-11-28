import type { JobsPage } from '../../api'
import { useLiveJobs } from '../../components/JobTable'
import { ActionForm } from '../../ui'
import { AppLink, Empty, JobLine } from '../components'

export function Jobs({ data }: { data: JobsPage }) {
  const jobs = useLiveJobs(data.jobs)
  return <div className="app-stack">
    <h1 className="app-page-title">Jobs</h1>
    <p className="hint">
      Imports, publish sends and backups run in the background. {data.parallel} import
      {data.parallel === 1 ? '' : 's'} run in parallel{data.waiting ? ', ' + data.waiting + ' waiting' : ''}.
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
  </div>
}
