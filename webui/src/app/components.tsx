import { useState, type AnchorHTMLAttributes, type ReactNode } from 'react'
import type { Job } from '../api'
import { Badge } from '../components/Badge'
import { JobBar, JobState } from '../components/JobProgress'
import { useActions } from '../context'
import { appHref } from './router'
import { mediaUrl } from './auth'

export function AppLink({ to, children, ...props }: Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> & {
  to: string
  children?: ReactNode
}) {
  const { navigate } = useActions()
  return <a {...props} href={appHref(to)} onClick={(event) => {
    props.onClick?.(event)
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return
    event.preventDefault()
    navigate(to)
  }}>{children}</a>
}

export function AppMedia({ hash, thumb, alt = '', video = false }: {
  hash: string
  thumb?: string | null
  alt?: string
  video?: boolean
}) {
  if (video) {
    return <video className="app-media" controls playsInline preload="metadata"
      poster={thumb ? mediaUrl('thumb', thumb) : undefined}>
      <source src={mediaUrl('media', hash)} />
    </video>
  }
  return <img className="app-media" src={mediaUrl('media', hash)} alt={alt} loading="lazy" decoding="async" />
}

export function AppThumb({ hash, alt = '', className = '' }: { hash: string; alt?: string; className?: string }) {
  return <img className={'app-thumb ' + className} src={mediaUrl('thumb', hash)} alt={alt} loading="lazy" decoding="async" />
}

export function ConfirmSubmit({ label, confirmLabel = 'Confirm', className = '', name, value }: {
  label: string
  confirmLabel?: string
  className?: string
  name?: string
  value?: string
}) {
  const [confirming, setConfirming] = useState(false)
  if (!confirming) {
    return <button type="button" className={className} onClick={() => setConfirming(true)}>{label}</button>
  }
  return <span className="app-confirm">
    <span>{confirmLabel}?</span>
    <button type="submit" name={name} value={value} className="danger">{label}</button>
    <button type="button" className="ghost" onClick={() => setConfirming(false)}>Cancel</button>
  </span>
}

export function FilterChip({ active, children, onClick }: {
  active: boolean
  children: ReactNode
  onClick: () => void
}) {
  return <button type="button" className={'app-chip' + (active ? ' active' : '')}
    aria-pressed={active} onClick={onClick}>{children}</button>
}

export function Empty({ children }: { children: ReactNode }) {
  return <p className="app-empty">{children}</p>
}

export function JobLine({ job }: { job: Job }) {
  return <div className="app-job" data-state={job.state}>
    <div className="app-job-head">
      <Badge>{job.kind_label}</Badge>
      <JobState state={job.state} />
      {job.post_id && <span className="hint">post #{job.post_id}</span>}
    </div>
    {job.payload && <div className="app-job-target">{job.payload}</div>}
    {job.track && <div className="app-job-progress"><JobBar job={job} /></div>}
    {job.message && <div className="hint">{job.message}</div>}
    <div className="hint">{job.age}</div>
  </div>
}

export function Loading() {
  return <div className="app-loading" role="status" aria-label="Loading">Loading…</div>
}
