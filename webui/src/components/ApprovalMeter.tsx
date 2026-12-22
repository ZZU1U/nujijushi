import type { ApprovalLikelihood } from '../api'
import { plural } from '../utils'

/**
 * Shows the approval-likelihood estimate from recorded manual review decisions.
 * It is informational only: it never changes a post's state or queues it.
 * Cards stay compact and hide the meter until there is enough review history;
 * the post page explains that more decisions are needed.
 */
export function ApprovalMeter({ approval, compact = false }: {
  approval: ApprovalLikelihood | null | undefined
  compact?: boolean
}) {
  if (!approval) {
    if (compact) return null
    return <p className="approval-meter approval-empty" data-approval-meter="empty">Not enough history yet</p>
  }
  const label = `Approval likelihood ${approval.score}% · based on ${plural(approval.sample_size, 'decision')}`
  return <p className={'approval-meter' + (compact ? ' compact' : '')} data-approval-meter={approval.score} title={label}>
    Approval likelihood <strong>{approval.score}%</strong> · based on {plural(approval.sample_size, 'decision')}
  </p>
}
