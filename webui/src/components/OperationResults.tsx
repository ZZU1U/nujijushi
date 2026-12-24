import { useId, type ReactNode } from 'react'
import { CompactError } from './CompactError'
import './OperationResults.css'

export type OperationTone = 'success' | 'danger' | 'warning' | 'active' | 'neutral'

export interface OperationResult {
  id: string | number
  title: ReactNode
  status: string
  tone?: OperationTone
  message?: string | null
  meta?: ReactNode
  progress?: { completed: number; total: number; label?: string }
  liveState?: string
  jobId?: number
  className?: string
}

const icons: Record<OperationTone, string> = {
  success: 'M3.5 8l3 3 6-6',
  danger: 'M5 5l6 6m0-6-6 6',
  warning: 'M8 4.5v4m0 3h.01',
  active: 'M8 4v4l2.5 1.5',
  neutral: 'M4.5 5.5h7m-7 5h7',
}

export function OperationResults({ title, entries, id, className, headingLevel = 3 }: {
  title: string
  entries: OperationResult[]
  id?: string
  className?: string
  headingLevel?: 2 | 3 | 4
}) {
  const headingId = useId()
  const Heading = (`h${headingLevel}` as const)
  if (!entries.length) return null

  return <section className={['operation-results', className].filter(Boolean).join(' ')} aria-labelledby={headingId}>
    <Heading id={headingId} className="operation-results-heading">{title}</Heading>
    <ul className="operation-results-list" id={id} role="list">
      {entries.map((entry) => <ResultItem key={entry.id} entry={entry} />)}
    </ul>
  </section>
}

function ResultItem({ entry }: { entry: OperationResult }) {
  const { title, status, tone = 'neutral', message, meta, progress, liveState, jobId, className } = entry
  // Errors and warnings interrupt as alerts; every other tone is a polite
  // status. The list item keeps its listitem role — the live semantics sit
  // on the item's content wrapper so the list structure survives.
  const urgent = tone === 'danger' || tone === 'warning'
  return <li className={['operation-result', className].filter(Boolean).join(' ')}
    data-tone={tone} data-publish-job={jobId}>
    <div role={urgent ? 'alert' : 'status'} aria-live={urgent ? 'assertive' : 'polite'} aria-atomic="true">
      <div className="operation-result-header">
        <span className="operation-result-icon" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor"
            strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
            <path d={icons[tone]} />
          </svg>
        </span>
        <div className="operation-result-title">{title}</div>
        <span className="operation-result-status" data-live-state={liveState}>{status}</span>
      </div>
      {(meta || message || (progress && progress.total > 0)) && <div className="operation-result-body">
        {meta && <div className="operation-result-meta">{meta}</div>}
        {progress && progress.total > 0 && <ResultProgress {...progress} />}
        {message && <div className="operation-result-message">
          {tone === 'danger' || tone === 'warning' ? <CompactError message={message} /> : message}
        </div>}
      </div>}
    </div>
  </li>
}

function ResultProgress({ completed, total, label }: NonNullable<OperationResult['progress']>) {
  const value = Math.min(total, Math.max(0, completed))
  return <div className="operation-result-progress">
    <progress max={total} value={value} aria-label={label || 'Operation progress'} />
    <span aria-hidden="true">{value}/{total}{label && ` ${label}`}</span>
  </div>
}
