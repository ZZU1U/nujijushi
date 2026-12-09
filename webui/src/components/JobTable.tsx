import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { api, expired, type Job, type JobsPage } from '../api'
import { ActionForm, JobBar, JobState, useActions, PageLink } from '../ui'
import { Badge } from './Badge'
import { DataTable, type Column } from './DataTable'
import { JobElapsed, JobMessage, JobTargets, useLiveJobs, type DestinationKind } from './JobProgress'
import StatusMark from '../admin-ui/react-bits/StatusMark'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'
import { formatShortDateTime } from '../time'
import { ACTION, sentence } from '../labels'
import { channelPath, postPath } from '../routes'
import './JobTable.css'

function RetryImport({ job, fromImport = false }: { job: Job; fromImport?: boolean }) {
  if (!job.retryable) return null
  return <ActionForm action="/jobs/retry" className={fromImport ? undefined : 'inline'}
    fields={{ id: job.id, back: fromImport ? '/import' : undefined }}>
    <button type="submit" className="small" title="Run this import again as a new job">
      {fromImport ? 'Retry import' : ACTION.retry}
    </button>
  </ActionForm>
}

const id: Column<Job> = { label: '#', cell: (job) => job.id }
const kind: Column<Job> = {
  label: 'kind',
  className: 'job-kind',
  cell: (job) => {
    const label = sentence(job.kind_label)
    return <Badge title={label}>{label}</Badge>
  },
}
function linkTo(kind: DestinationKind, id: number, title: string) {
  const href = kind === 'channel' ? channelPath(id, '/queue') : kind === 'post' ? postPath(id) : `/watches#watch-${id}`
  return <PageLink href={href} title={kind === 'channel' ? 'View channel queue' : undefined}>{title}</PageLink>
}
const target: Column<Job> = {
  label: 'target', className: 'hint job-target', cell: (job) => <JobTargets job={job} linkTo={linkTo} />,
}
function TableJobState({ job, celebrate = false }: { job: Job; celebrate?: boolean }) {
  const desktopMotion = useDesktopMotion()
  const previousActive = useRef(job.active)
  const [observed, setObserved] = useState(job.active)
  const [burst, setBurst] = useState(false)
  useEffect(() => {
    if (job.active) setObserved(true)
    if (!desktopMotion) setBurst(false)
    else if (celebrate && previousActive.current && job.state === 'done') setBurst(true)
    previousActive.current = job.active
  }, [job.active, job.state, desktopMotion, celebrate])

  const { state } = job
  const marked = state === 'pending' || state === 'running' || state === 'done' || state === 'failed'
  return <span className="table-job-state" data-completing={desktopMotion && burst || undefined}
    onAnimationEnd={(event) => { if (event.animationName === 'import-complete') setBurst(false) }}>
    {desktopMotion && marked && (job.active || observed) && <span aria-hidden="true">
      <StatusMark status={state} progress={job.track ? job.percent / 100 : undefined}
        color="var(--accent)" doneColor="var(--ok)" errorColor="var(--err)" size={15} />
    </span>}
    <JobState state={state} />
  </span>
}

const state: Column<Job> = { label: 'state', cell: (job) => <TableJobState job={job} /> }
const progress: Column<Job> = {
  label: 'progress', className: 'progress-cell', cell: (job) => <JobBar job={job} />,
}
const elapsed: Column<Job> = {
  label: 'elapsed', className: 'nowrap', width: '6rem', cell: (job) => <JobElapsed job={job} />,
}
const result: Column<Job> = {
  label: 'result', className: 'hint job-result', cell: (job) => <JobMessage job={job} />,
}

/**
 * The cell keeps a full message available as a native hover title, while the
 * CSS ellipsizes it on one line. Failed jobs keep CompactError's richer
 * hover/focus/tap tooltip and must not gain a competing title.
 */
function ResultMessage({ job }: { job: Job }) {
  return <span className="job-result-text" title={job.state === 'failed' ? undefined : job.message ?? undefined}>
    <JobMessage job={job} />
  </span>
}

const history: Column<Job>[] = [
  { ...id, width: '8%' },
  { ...kind, width: '10%' },
  { ...target, width: '16%' },
  { ...state, width: '11%' },
  { ...progress, width: '15%' },
  { ...elapsed, width: '8%' },
  { ...result, width: '15%', cell: (job) => <ResultMessage job={job} /> },
  {
    label: 'age', className: 'hint nowrap', width: '8%', title: 'Time since the latest update',
    cell: (job) => <span data-role="age">{job.age}</span>,
  },
  {
    label: 'actions', hideLabel: true, className: 'actions', width: '9%',
    cell: (job) => <RetryImport job={job} />,
  },
]
const imports: Column<Job>[] = [
  { ...id, width: '8%' },
  { ...state, width: '11%', cell: (job) => <TableJobState job={job} celebrate={job.kind === 'import'} /> },
  { ...target, width: '16%' },
  { ...progress, width: '15%' },
  { ...elapsed, width: '8%' },
  {
    ...result, width: '27%',
    cell: (job) => <span className="job-result-line">
      <ResultMessage job={job} />
      <RetryImport job={job} fromImport />
    </span>,
  },
  { label: 'created', className: 'hint nowrap', width: '15%', cell: (job) => formatShortDateTime(job.created_at) },
]
const recent: Column<Job>[] = [
  { ...id, width: '7%', cell: (job) => '#' + job.id },
  { ...kind, width: '12%' },
  { ...state, width: '13%' },
  { ...progress, width: '17%' },
  {
    ...result, className: 'hint job-message', width: '15%',
    cell: (job) => <ResultMessage job={job} />,
  },
  { ...target, width: '15%', cell: (job) => <JobTargets job={job} linkTo={linkTo} relatedOnly /> },
  { ...elapsed, width: '21%', cell: (job) => <JobElapsed job={job} labeled /> },
]
const layouts = {
  history: { label: 'Job history', columns: history, className: 'job-table' },
  imports: { label: 'Import jobs', columns: imports, className: 'job-table job-imports' },
  recent: { label: 'Recent jobs', columns: recent, className: 'dashboard-jobs' },
}

export function JobTable({ jobs, layout, empty }: {
  jobs: Job[]
  layout: keyof typeof layouts
  empty: ReactNode
}) {
  return <DataTable {...layouts[layout]} rows={jobs} compact hideHeader={layout === 'recent'} empty={empty}
    scroll={layout === 'history' ? 'page' : 'bounded'}
    rowKey={(job) => job.id} rowAttributes={(job) => ({ 'data-job': job.id, 'data-state': job.state })} />
}


function jobPageUrl(path: string, limit: number, before: number) {
  const [head, search] = path.split('?')
  const params = new URLSearchParams(search)
  params.set('limit', String(limit))
  params.set('before', String(before))
  return head + '?' + params.toString()
}

/** Job-list paging shared by the Jobs and Import screens. */
export function useJobPages<T extends JobsPage>(data: T, path: string, limit: number) {
  const page = useActions()
  const [extra, setExtra] = useState<Job[]>([])
  const [cursor, setCursor] = useState<number | null>(data.next_cursor ?? null)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    setExtra([])
    setCursor(data.next_cursor ?? null)
    setFailed(false)
  }, [data])

  const jobs = useLiveJobs([...data.jobs, ...extra])

  const load = useCallback(async () => {
    if (!cursor || busy) return
    setBusy(true)
    setFailed(false)
    try {
      const next = await api<T>(jobPageUrl(path, limit, cursor))
      const seen = new Set([...data.jobs, ...extra].map((job) => job.id))
      const fresh = next.jobs.filter((job) => !seen.has(job.id))
      setExtra((current) => [...current, ...fresh])
      setCursor(next.next_cursor ?? null)
      for (const job of fresh) {
        if (job.active) void page.follow(job.id)
      }
    } catch (error) {
      if (expired(error)) page.expire()
      else setFailed(true)
    } finally {
      setBusy(false)
    }
  }, [busy, cursor, data, extra, limit, page, path])

  return { jobs, cursor, busy, failed, load }
}

export function LoadOlderJobs({ cursor, busy, failed, onLoad }: {
  cursor: number | null
  busy: boolean
  failed: boolean
  onLoad: () => void
}) {
  if (!cursor) return null
  return <p className="load-older">
    {failed && <span className="hint err">Could not load older jobs.</span>}{' '}
    <button type="button" className="small ghost" onClick={onLoad} disabled={busy}>
      {busy ? 'Loading…' : failed ? 'Retry' : 'Load older jobs'}
    </button>
  </p>
}
