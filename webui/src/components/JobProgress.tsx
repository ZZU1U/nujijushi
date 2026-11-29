import type { Job } from '../api'
import { useActions } from '../context'
import { Badge } from './Badge'
import { jobStateLabel } from '../labels'

export function useJob(initial: Job): Job {
  return useActions().jobs.get(initial.id) ?? initial
}

export function useLiveJobs(jobs: Job[]) {
  const { jobs: updates } = useActions()
  return jobs.map((job) => updates.get(job.id) ?? job)
}

export function JobState({ state }: Pick<Job, 'state'>) {
  const tone = state === 'failed' ? 'red' : state === 'done' ? 'green' : undefined
  return <Badge tone={tone} data-role="state">{jobStateLabel(state)}</Badge>
}

export function JobBar({ job }: { job: Job }) {
  if (!job.track) return <span className="hint">—</span>
  return <>
    <div className="progress" role="progressbar" aria-label="Job progress" aria-valuemin={0}
      aria-valuemax={job.total} aria-valuenow={job.progress} aria-valuetext={job.percent + '%'}>
      <span style={{ width: job.percent + '%' }} />
    </div>
    <span className="hint" data-role="counts">{job.progress}/{job.total}</span>
  </>
}

export function JobProgress({ initial }: { initial: Job }) {
  const job = useJob(initial)
  return <span className="job-progress" aria-live="polite">
    <JobState state={job.state} />
    {job.total > 0 && <span className="hint">{job.progress}/{job.total}</span>}
    {job.message && <span>{job.message}</span>}
  </span>
}
