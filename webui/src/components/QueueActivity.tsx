import type { ReactNode } from 'react'
import type { QueueStatus } from '../api'
import type { OperationResult, OperationTone } from './OperationResults'

type PublishJob = QueueStatus['jobs'][number]

function jobTitle(job: PublishJob): ReactNode {
  if (job.queue_id != null) return 'Queue item #' + job.queue_id
  return job.kind === 'flush_channel' ? 'Flush queue' : 'Publish next'
}

function jobTone(job: PublishJob): OperationTone {
  if (job.state === 'running') return 'active'
  if (job.state === 'failed') return 'danger'
  // `done` can still mean every candidate was skipped, so it is not a success.
  return 'neutral'
}

/**
 * Map a channel's shared queue status (latest send attempt plus recent publish
 * jobs) onto `OperationResults` entries.
 *
 * The desktop admin and the phone app both render this panel; the caller
 * supplies the post link because each UI has its own router link component.
 */
export function queueActivityEntries(
  activity: QueueStatus,
  postLink: (postId: number) => ReactNode,
): OperationResult[] {
  const entries: OperationResult[] = []
  const attempt = activity.latest_attempt
  if (attempt) {
    entries.push({
      id: 'attempt-' + attempt.id,
      // Existing end-to-end hook: `.queue-attempt` carries the latest result.
      className: 'queue-attempt',
      title: <>Latest send attempt{attempt.post_id != null && <> for {postLink(attempt.post_id)}</>}</>,
      status: attempt.state,
      tone: attempt.state === 'Sent'
        ? 'success'
        : attempt.state === 'Delivery unconfirmed' ? 'warning' : 'danger',
      message: attempt.error,
    })
  }
  for (const job of activity.jobs) {
    entries.push({
      id: 'job-' + job.id,
      title: jobTitle(job),
      status: job.label,
      tone: jobTone(job),
      message: job.message,
      // Batch progress only: a single publish does not need a 0/1 counter.
      progress: job.kind === 'flush_channel' && (job.state === 'pending' || job.state === 'running') && job.total > 0
        ? { completed: job.progress, total: job.total, label: 'processed' }
        : undefined,
      liveState: job.state,
      jobId: job.id,
    })
  }
  return entries
}
