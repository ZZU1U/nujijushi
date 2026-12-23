import { useCallback, useEffect, useState, type FormEvent } from 'react'
import {
  action, api, expired, friendly,
  type ApprovalAttempt, type ApprovalMetrics, type ApprovalModel, type ApprovalRetrainResult, type ModelStatus,
} from '../api'
import { Badge } from '../components/Badge'
import { InfoTip } from '../components/InfoTip'
import { useActions } from '../ui'
import { sentence } from '../labels'
import { formatDateTime } from '../time'
import { plural } from '../utils'

type FeedbackTone = 'success' | 'warning' | 'info' | 'error'

const ATTEMPT_STATUS: Record<string, string> = {
  promoted: 'Promoted',
  rejected: 'Candidate rejected',
  unchanged: 'Unchanged',
  skipped: 'Skipped',
  insufficient_history: 'Not enough history',
  insufficient_labels: 'Not enough labels',
  zero_class: 'Missing a label class',
  class_balance: 'Class balance too low',
  failed: 'Failed',
  error: 'Failed',
  fallback: 'Fallback retained',
}

const ATTEMPT_DECISION: Record<string, string> = {
  promoted: 'Promoted learned model',
  learned: 'Use learned model',
  heuristic: 'Heuristic fallback',
  fallback: 'Heuristic fallback',
  unchanged: 'No change',
  rejected: 'Candidate rejected; heuristic retained',
  insufficient_history: 'Insufficient review history',
  skipped: 'Skipped',
}

function attemptStatusLabel(status: string) {
  return ATTEMPT_STATUS[status] ?? sentence(status.replace(/_/g, ' '))
}

function attemptDecisionLabel(decision: string) {
  return ATTEMPT_DECISION[decision] ?? sentence(decision.replace(/_/g, ' '))
}

function readyReasonLabel(reason: string, status: ModelStatus) {
  if (reason === 'not_enough_labeled_posts') return `Needs at least ${plural(status.minimum_labeled_posts, 'labeled post')}.`
  if (reason === 'not_enough_approved_examples') return `Needs at least ${plural(status.minimum_class_posts, 'approved post')}.`
  if (reason === 'not_enough_rejected_examples') return `Needs at least ${plural(status.minimum_class_posts, 'rejected post')}.`
  return sentence(reason.replace(/_/g, ' '))
}

function fallbackReasonLabel(reason: string, status: ModelStatus) {
  if (reason === 'not_enough_labeled_posts') return `Needs at least ${plural(status.minimum_labeled_posts, 'labeled post')}.`
  if (reason === 'not_enough_approved_examples') return `Needs at least ${plural(status.minimum_class_posts, 'approved post')}.`
  if (reason === 'not_enough_rejected_examples') return `Needs at least ${plural(status.minimum_class_posts, 'rejected post')}.`
  const labels: Record<string, string> = {
    holdout_too_small: 'Chronological validation holdout has fewer than 10 examples.',
    training_missing_approved: 'Training split has no approved examples.',
    training_missing_rejected: 'Training split has no rejected examples.',
    holdout_missing_approved: 'Validation split has no approved examples.',
    holdout_missing_rejected: 'Validation split has no rejected examples.',
    worse_log_loss: 'Candidate holdout log loss was not lower than the heuristic baseline.',
    worse_auc: 'Candidate holdout AUC was worse than the heuristic baseline.',
    worse_log_loss_and_auc: 'Candidate holdout log loss and AUC were not better than the heuristic baseline.',
    training_failed: 'Training failed; the heuristic fallback remains active.',
  }
  return labels[reason] ?? sentence(reason.replace(/_/g, ' '))
}

function attemptTone(attempt: ApprovalAttempt): 'green' | 'amber' | 'red' | undefined {
  const value = attempt.decision + ' ' + attempt.status
  if (/promoted|learned/.test(value)) return 'green'
  if (/failed|error/.test(value)) return 'red'
  if (/rejected|fallback|insufficient|zero_class|class_balance|skipped/.test(value)) return 'amber'
  return undefined
}

function metric(value: number | null | undefined) {
  return Number.isFinite(value) ? Number(value).toFixed(4) : '—'
}

function MetricsTable({ model }: { model: ApprovalModel }) {
  const rows: [string, keyof ApprovalMetrics][] = [
    ['Log loss', 'log_loss'],
    ['AUC', 'auc'],
    ['Brier score', 'brier'],
  ]
  return <div className="approval-metrics-scroll">
    <table className="approval-metrics">
      <thead>
        <tr><th scope="col">Metric</th><th scope="col">Learned model</th><th scope="col">Heuristic</th></tr>
      </thead>
      <tbody>
        {rows.map(([label, key]) => <tr key={key}>
          <th scope="row">{label}</th>
          <td>{metric(model.model_metrics?.[key])}</td>
          <td>{metric(model.heuristic_metrics?.[key])}</td>
        </tr>)}
      </tbody>
    </table>
  </div>
}

/**
 * Owner-only view of the learned approval model: the active estimate source,
 * review-label sample counts, holdout metrics against the heuristic baseline,
 * the latest training attempt and its fallback reason, and an explicit retrain
 * action. Retraining only updates the model; it never changes post states.
 */
export function SettingsApproval() {
  const page = useActions()
  const { csrf, expire } = page
  const [status, setStatus] = useState<ModelStatus | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState('')
  const [busy, setBusy] = useState(false)
  const [feedback, setFeedback] = useState<{ tone: FeedbackTone; message: string } | null>(null)

  const load = useCallback(async (signal?: AbortSignal) => {
    try {
      const data = await api<ModelStatus>('/approval/model', { signal })
      if (signal?.aborted) return
      setStatus(data)
      setLoadError('')
    } catch (error) {
      if (signal?.aborted) return
      if (expired(error)) expire()
      else setLoadError(friendly(error))
    } finally {
      if (!signal?.aborted) setLoading(false)
    }
  }, [expire])

  useEffect(() => {
    const controller = new AbortController()
    void load(controller.signal)
    return () => controller.abort()
  }, [load])

  async function retrain(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setFeedback(null)
    try {
      const result = await action('/approval/retrain', {}, csrf) as ApprovalRetrainResult
      const next = result.model ?? await api<ModelStatus>('/approval/model')
      setStatus(next)
      setLoadError('')
      const learned = next.active_source === 'learned'
      const outcome = result.status ?? (result.changed ? (learned ? 'promoted' : 'rejected') : 'unchanged')
      const tone: FeedbackTone = outcome === 'promoted' ? 'success'
        : outcome === 'unchanged' ? 'info' : 'warning'
      const defaultMessage = outcome === 'unchanged'
        ? 'No new review labels; the approval model was left unchanged.'
        : outcome === 'promoted'
          ? 'Approval model retrained and promoted.'
          : outcome === 'insufficient_history'
            ? 'Not enough review history to retrain; approval estimates continue using the heuristic fallback.'
            : 'Candidate rejected; approval estimates continue using the heuristic fallback.'
      setFeedback({ tone, message: result.message || defaultMessage })
      if (result.job_ids?.length) {
        const jobs = await Promise.all(result.job_ids.map((id) => page.follow(id)))
        if (jobs.some((job) => job?.state === 'done')) {
          setLoading(true)
          await load()
        }
      }
    } catch (error) {
      if (expired(error)) expire()
      else setFeedback({ tone: 'error', message: friendly(error) })
    } finally {
      setBusy(false)
    }
  }

  const source = status?.active_source === 'learned' ? 'learned' : 'heuristic'
  const model = status?.active_model ?? null
  const attempt = status?.latest_attempt ?? null
  const approved = status?.current_labeled_approved ?? 0
  const rejected = status?.current_labeled_rejected ?? 0
  const labeled = approved + rejected

  return <section className="panel settings-section settings-approval" id="approval-model"
    aria-labelledby="approval-model-heading">
    <div className="panel-heading">
      <h2 id="approval-model-heading">Approval model</h2>
      <InfoTip label="About the approval model">
        <p>Trains a local, metadata-only logistic regression model from recorded manual review verdicts.
          It uses archive, author, source, tag and post-metadata signals; no images, embeddings or external
          services are involved.</p>
        <p>A chronological holdout validates each candidate. It is promoted only when its holdout log loss
          is lower than the heuristic baseline and its AUC is no worse; otherwise estimates stay on the
          heuristic fallback.</p>
        <p>Retraining only updates the approval model and status. Estimates are advisory: they never
          approve, reject, queue or publish a post.</p>
      </InfoTip>
    </div>
    <p className="hint">Trains a local, metadata-only model from recorded manual review verdicts. Estimates
      are advisory only: they never change post states or queues.</p>

    {loading && !status && <p className="hint" role="status">Loading approval model status…</p>}
    {loadError && <p className="action-error" role="alert">{loadError}{' '}
      <button type="button" className="small ghost" onClick={() => { setLoading(true); void load() }}>Retry</button>
    </p>}

    {status && <div className="approval-model" data-approval-model-status={source}>
      <dl className="approval-model-facts">
        <dt>Active source</dt>
        <dd data-approval-active-source={source}>{source === 'learned'
          ? <>Learned model {model ? <code>{model.version}</code> : null}</>
          : 'Heuristic fallback'}</dd>
        <dt>Training readiness</dt>
        <dd>
          {status.training_ready
            ? <Badge tone="green">Ready to train</Badge>
            : <Badge tone="amber">Not ready to train</Badge>}
          {status.ready_reason && <span className="hint"> {readyReasonLabel(status.ready_reason, status)}</span>}
          {!status.training_ready && !status.ready_reason && <span className="hint">
            {' '}Needs at least {plural(status.minimum_labeled_posts, 'labeled post')} with at least
            {' '}{status.minimum_class_posts} approved and {status.minimum_class_posts} rejected.
          </span>}
        </dd>
        <dt>Review labels</dt>
        <dd><strong>{plural(labeled, 'labeled post')}</strong> · {approved} approved · {rejected} rejected</dd>
        <dt>Training thresholds</dt>
        <dd className="hint">Minimum {plural(status.minimum_labeled_posts, 'labeled post')} with at least
          {' '}{status.minimum_class_posts} approved and {status.minimum_class_posts} rejected, and both
          classes in each split. Validation holdout: {status.validation_fraction_percent}%.</dd>
      </dl>

      <div className="approval-model-grid">
        <div className="approval-model-card">
          <h3>Active model</h3>
          {model
            ? <>
                <p><code>{model.version}</code> · trained {formatDateTime(model.trained_at)}</p>
                <p className="hint">Training split: {model.training_approved} approved · {model.training_rejected} rejected.
                  Validation split: {model.validation_approved} approved · {model.validation_rejected} rejected.</p>
                {source !== 'learned' && <p className="hint">Heuristic fallback is active; these learned-model
                  details are not used for estimates.</p>}
                <h4>Holdout validation</h4>
                <MetricsTable model={model} />
              </>
            : <p className="hint">No learned model is active yet; approval estimates use the heuristic fallback.</p>}
        </div>

        <div className="approval-model-card">
          <h3>Latest training attempt</h3>
          {attempt
            ? <div className="approval-attempt" data-approval-attempt={attempt.status}
                data-attempt-decision={attempt.decision}>
                <p><Badge tone={attemptTone(attempt)}>{attemptStatusLabel(attempt.status)}</Badge>
                  <span className="hint"> · {formatDateTime(attempt.attempted_at)}</span></p>
                <p>Decision: <strong>{attemptDecisionLabel(attempt.decision)}</strong></p>
                <p className="hint">{plural(attempt.labeled_approved + attempt.labeled_rejected, 'labeled post')}:
                  {' '}{attempt.labeled_approved} approved · {attempt.labeled_rejected} rejected.</p>
                {attempt.fallback_reason && <p className="approval-fallback" role="note">
                  <strong>Fallback reason:</strong>{' '}
                  <span data-fallback-reason={attempt.fallback_reason}>
                    {fallbackReasonLabel(attempt.fallback_reason, status)}
                  </span>
                </p>}
              </div>
            : <p className="hint">No training attempt has been recorded yet.</p>}
        </div>
      </div>
    </div>}

    <form className="approval-retrain" onSubmit={retrain}>
      <div className="settings-control-row">
        <button type="submit" disabled={busy || (loading && !status)} aria-busy={busy || undefined}>
          {busy ? 'Retraining…' : 'Retrain approval model'}
        </button>
        <span className="hint">Retraining reads the latest manual review verdicts. It only updates the
          approval model and never changes post states or queues.</span>
      </div>
      {feedback && <p className={'action-feedback approval-feedback ' + feedback.tone}
        role={feedback.tone === 'error' ? 'alert' : 'status'} data-approval-feedback={feedback.tone}>
        {feedback.message}
      </p>}
    </form>
  </section>
}
