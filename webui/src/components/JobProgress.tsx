import type { ReactNode } from 'react'
import type { Job } from '../api'
import { useActions } from '../context'
import { Badge } from './Badge'
import { jobStateLabel } from '../labels'
import { formatElapsed } from '../time'
import { CompactError } from './CompactError'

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

function jobTarget(job: Job) {
  const { kind, payload, watch_id } = job
  if (watch_id != null) return `Watch #${watch_id}`
  if (!payload) return null
  switch (kind) {
    case 'publish_channel':
    case 'flush_channel': return `Channel #${payload}`
    case 'publish_item': return `Queue item #${payload}`
    case 'suggest_tags': return `Post #${payload}`
    case 'suggest_rating': return `Post #${payload}`
    case 'storage_drain': return `Up to ${payload} mirrors`
    default: return payload
  }
}

export type DestinationKind = 'channel' | 'post' | 'watch'

export function JobTargets({ job, linkTo, relatedOnly = false }: {
  job: Job
  linkTo: (kind: DestinationKind, id: number, title: string) => ReactNode
  relatedOnly?: boolean
}) {
  const { channel, post_id: post, watch } = job.related ?? {}
  let target = relatedOnly ? null : jobTarget(job)
  if (watch || (post && ['suggest_tags', 'suggest_rating', 'merge_media', 'compress_media', 'compress_video'].includes(job.kind))
    || (channel && ['publish_channel', 'flush_channel'].includes(job.kind))) target = null
  if (channel && job.kind === 'import_queue') {
    const suffix = ` → channel #${channel.id}`
    if (target?.endsWith(suffix)) target = target.slice(0, -suffix.length)
  }
  if (!target && !channel && !post && !watch) return null
  return <span className="job-related">
    {target && <span className="job-related-target">{target}</span>}
    {channel && linkTo('channel', channel.id, channel.title)}
    {post && linkTo('post', post, `Post #${post}`)}
    {watch && linkTo('watch', watch.id, watch.title)}
  </span>
}

export function JobMessage({ job }: { job: Job }) {
  return job.state === 'failed' && job.message ? <CompactError message={job.message} />
    : <span data-role="message">{job.message}</span>
}

export function JobElapsed({ job, labeled = false }: { job: Job; labeled?: boolean }) {
  const title = job.elapsed_secs != null ? 'Worker runtime, excluding queue wait'
    : job.state === 'pending' ? 'Waiting to start' : 'Runtime was not recorded'
  return <span className="hint" data-role="elapsed" title={title}>
    {labeled && 'Elapsed: '}{formatElapsed(job.elapsed_secs)}
  </span>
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
