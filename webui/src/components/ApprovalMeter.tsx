import type { CSSProperties } from 'react'
import type { ApprovalLikelihood } from '../api'
import { plural } from '../utils'

/** 0 is red, 50 is gold, 100 is green — a smooth, readable color signal. */
function approvalHue(score: number) {
  const clamped = Math.max(0, Math.min(100, score))
  return Math.round(clamped <= 50
    ? 4 + clamped * (38 / 50)
    : 42 + (clamped - 50) * (104 / 50))
}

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
    return <p className="approval-meter approval-empty" data-approval-meter="empty"
      data-approval-source="heuristic">Not enough history yet</p>
  }
  const source = approval.source === 'learned' ? 'learned' : 'heuristic'
  const learned = source === 'learned'
  const model = approval.model_version ? ' ' + approval.model_version : ''
  const history = 'based on ' + plural(approval.sample_size, 'decision')
  const label = learned
    ? `Approval likelihood ${approval.score}% · learned model${model} · ${history}`
    : `Approval likelihood ${approval.score}% · ${history}`
  const style = {
    '--approval-hue': approvalHue(approval.score),
    '--approval-fill': approval.score + '%',
  } as CSSProperties
  return <p className={'approval-meter' + (compact ? ' compact' : '') + (learned ? ' learned' : '')}
    data-approval-meter={approval.score} data-approval-source={source}
    data-model-version={approval.model_version ?? undefined} title={label} style={style}>
    <span className="approval-meter-copy">
      Approval likelihood <strong>{approval.score}%</strong>
      {learned ? <> · learned model{model}</> : null} · {history}
    </span>
    <span className="approval-meter-track" aria-hidden="true"><span className="approval-meter-fill" /></span>
  </p>
}
