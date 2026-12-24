import { useEffect, useRef, useState, type AnchorHTMLAttributes, type ReactNode } from 'react'
import type { Job } from '../api'
import { Badge } from '../components/Badge'
import { JobBar, JobElapsed, JobMessage, JobTargets, type DestinationKind } from '../components/JobProgress'
import { useActions } from '../context'
import { capitalize } from '../utils'
import { jobStateLabel, sentence } from '../labels'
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

export function AppMedia({ hash, thumb, alt = '', video = false, thumbnailsOnly = false }: {
  hash: string
  thumb?: string | null
  alt?: string
  video?: boolean
  thumbnailsOnly?: boolean
}) {
  if (thumbnailsOnly && thumb) {
    return <img className="app-media" src={mediaUrl('thumb', thumb)} alt={alt}
      loading="lazy" decoding="async" draggable={false} />
  }
  if (video) {
    return <video className="app-media" controls playsInline preload="metadata"
      poster={thumb ? mediaUrl('thumb', thumb) : undefined}>
      <source src={mediaUrl('media', hash)} />
    </video>
  }
  return <img className="app-media" src={mediaUrl('media', hash)} alt={alt} loading="lazy" decoding="async" draggable={false} />
}

export function AppThumb({ hash, alt = '', className = '' }: { hash: string; alt?: string; className?: string }) {
  return <img className={'app-thumb ' + className} src={mediaUrl('thumb', hash)} alt={alt} loading="lazy" decoding="async" draggable={false} />
}

export function ConfirmSubmit({ label, confirmLabel = 'Confirm', className = '', name, value, disabled = false }: {
  label: string
  confirmLabel?: string
  className?: string
  name?: string
  value?: string
  disabled?: boolean
}) {
  const [confirming, setConfirming] = useState(false)
  if (!confirming) {
    return <button type="button" className={className} disabled={disabled} onClick={() => setConfirming(true)}>{label}</button>
  }
  return <span className="app-confirm" role="group" aria-live="polite">
    <span>{confirmLabel}?</span>
    <button type="submit" name={name} value={value} className="danger" autoFocus>{label}</button>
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

export function PageHeader({ eyebrow, title, description, actions }: {
  eyebrow?: string
  title: string
  description?: ReactNode
  actions?: ReactNode
}) {
  return <header className="app-page-header">
    <div className="app-page-header-copy">
      {eyebrow && <p className="app-kicker">{eyebrow}</p>}
      <h1 className="app-page-title">{title}</h1>
      {description && <p className="hint">{description}</p>}
    </div>
    {actions && <div className="app-page-actions">{actions}</div>}
  </header>
}

export function StateBadge({ state }: { state: string }) {
  const tone = state === 'failed' ? 'red' : state === 'done' ? 'green' : undefined
  return <Badge tone={tone}>{jobStateLabel(state)}</Badge>
}

function jobLink(kind: DestinationKind, id: number, title: string) {
  if (kind === 'watch') return <span>{title}</span> // Watches are available in the desktop admin.
  return <AppLink to={kind === 'channel' ? `/queue/${id}` : `/posts/${id}`}>{title}</AppLink>
}

export function JobLine({ job }: { job: Job }) {
  return <div className="app-job" data-state={job.state}>
    <div className="app-job-head">
      <Badge>{sentence(job.kind_label)}</Badge>
      <StateBadge state={job.state} />
    </div>
    <div className="app-job-target"><JobTargets job={job} linkTo={jobLink} /></div>
    {job.track && <div className="app-job-progress"><JobBar job={job} /></div>}
    {job.message && <div className="hint"><JobMessage job={job} /></div>}
    <div className="hint"><JobElapsed job={job} labeled /> · Last update: {job.age} ago</div>
  </div>
}

export function Loading() {
  return <div className="app-loading" role="status" aria-label="Loading">Loading…</div>
}


/** Observe a sentinel and call `load` when it nears the viewport. */
export function useInfiniteTrigger(cursor: number | null | undefined, load: () => void) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!cursor || !ref.current || typeof IntersectionObserver === 'undefined') return
    const node = ref.current
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) load()
    }, { rootMargin: '360px' })
    observer.observe(node)
    return () => observer.disconnect()
  }, [cursor, load])
  return ref
}

export function LoadMore({ cursor, busy, failed, onLoad }: {
  cursor: number | null | undefined
  busy: boolean
  failed?: boolean
  onLoad: () => void
}) {
  if (!cursor) return null
  return <div className="app-load-more">
    <button type="button" className="ghost" onClick={onLoad} disabled={busy}>
      {busy ? 'Loading…' : failed ? 'Retry loading' : 'Load more'}
    </button>
  </div>
}
