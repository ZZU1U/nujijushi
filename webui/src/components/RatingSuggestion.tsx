import type { PostDetailPage } from '../api'
import { ratingLabel } from '../labels'
import { ActionForm, JobProgress } from '../ui'
import { Badge } from './Badge'

const TONES = {
  sfw: 'green',
  questionable: 'amber',
  explicit: 'red',
} as const

function percent(score: number) {
  return Math.round(score * 100) + '%'
}

/**
 * Advisory local rating-detector check for a post. The suggestion never changes
 * the post until Apply is clicked; Apply uses the regular rating update action.
 */
export function RatingSuggestion({ data, beforeSubmit, mobile = false }: {
  data: PostDetailPage
  beforeSubmit?: () => Promise<boolean>
  mobile?: boolean
}) {
  const { post, rating_suggestion: suggestion, rating_job: job, can_suggest_rating: enabled } = data
  if (!enabled) return null
  const endpoint = '/posts/' + post.id + '/rating-suggestion'
  const busy = Boolean(job?.active)
  const titleId = 'rating-suggestion-title-' + post.id
  return <section className={'rating-suggestion' + (mobile ? ' app-panel app-rating-suggestion' : '')} aria-labelledby={titleId}>
    <div className="post-panel-heading">
      <h2 id={titleId}>Rating suggestion</h2>
      <div className="post-buttons">
        <ActionForm action={endpoint} fields={{ action: 'run' }} beforeSubmit={beforeSubmit} feedback="inline">
          <button type="submit" className="small ghost" disabled={busy}>{busy ? 'Checking…' : 'Run check'}</button>
        </ActionForm>
      </div>
    </div>
    <p className="hint">Suggestion only — nothing changes until you apply it.</p>
    {job && <div className="rating-suggestion-job"><JobProgress initial={job} /></div>}
    {suggestion
      ? <div className="rating-suggestion-result" data-rating-suggestion={suggestion.label} data-stale={suggestion.stale || undefined}>
        <p className="rating-suggestion-label">
          <Badge tone={TONES[suggestion.label]}>{ratingLabel(suggestion.label)}</Badge>
          <strong>{percent(suggestion.score)} confidence</strong>
        </p>
        <p className="hint rating-suggestion-scores">
          SFW {percent(suggestion.scores.sfw)} · Questionable {percent(suggestion.scores.questionable)} · Explicit {percent(suggestion.scores.explicit)}
        </p>
        {suggestion.images.length > 0 && <p className="hint rating-suggestion-evidence">
          Evidence: {suggestion.images.map((position) => <span key={position}> · <a href={'#media-' + position}>Image {position}</a></span>)}
        </p>}
        <p className="hint rating-suggestion-model" title={suggestion.model}>Model: {suggestion.model}</p>
        {suggestion.stale && <p className="hint rating-suggestion-stale" role="status">The artwork or source metadata changed. Run check again before applying.</p>}
        <div className="post-buttons rating-suggestion-actions">
          <ActionForm action={endpoint} fields={{ action: 'apply' }} beforeSubmit={beforeSubmit} feedback="inline">
            <button type="submit" className="small" disabled={busy || suggestion.stale}>Apply as rating</button>
          </ActionForm>
          <ActionForm action={endpoint} fields={{ action: 'dismiss' }} feedback="inline">
            <button type="submit" className="small ghost" disabled={busy}>Dismiss</button>
          </ActionForm>
        </div>
      </div>
      : !busy && <p className="hint">No rating check yet.</p>}
  </section>
}
