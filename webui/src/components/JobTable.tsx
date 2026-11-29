import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { api, expired, type Job, type JobsPage } from '../api'
import { ActionForm, JobBar, JobState, useActions, PageLink } from '../ui'
import { Badge } from './Badge'
import { DataTable, type Column } from './DataTable'
import { useLiveJobs } from './JobProgress'
import StatusMark from '../admin-ui/react-bits/StatusMark'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'
import { formatShortDateTime } from '../time'
import { ACTION, sentence } from '../labels'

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
const kind: Column<Job> = { label: 'kind', cell: (job) => <Badge>{sentence(job.kind_label)}</Badge> }
const target: Column<Job> = { label: 'target', className: 'hint job-target', cell: (job) => job.watch_id ? 'watch #' + job.watch_id : job.payload }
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
const result: Column<Job> = {
  label: 'result', className: 'hint job-result', cell: (job) => <span data-role="message">{job.message}</span>,
}

const history: Column<Job>[] = [
  id, kind, target, state, progress, result,
  { label: 'age', className: 'hint nowrap', width: '5rem', cell: (job) => <span data-role="age">{job.age}</span> },
  {
    label: 'actions', hideLabel: true, className: 'actions',
    cell: (job) => <>
      {job.post_id && <PageLink className="button small ghost" href={'/posts/' + job.post_id}>post</PageLink>}
      <RetryImport job={job} />
    </>,
  },
]
const imports: Column<Job>[] = [
  id, { ...state, cell: (job) => <TableJobState job={job} celebrate={job.kind === 'import'} /> }, target, progress,
  {
    ...result,
    cell: (job) => <span className="job-result-line">
      <span data-role="message">{job.message}</span>
      {job.post_id && <PageLink href={'/posts/' + job.post_id}>Open post</PageLink>}
      <RetryImport job={job} fromImport />
    </span>,
  },
  { label: 'started', className: 'hint nowrap', width: '8rem', cell: (job) => formatShortDateTime(job.created_at) },
]
const recent: Column<Job>[] = [
  { ...id, cell: (job) => '#' + job.id }, kind, state, progress, { ...result, className: 'hint job-message' },
]
const layouts = {
  history: { label: 'Job history', columns: history, className: 'job-table' },
  imports: { label: 'Import jobs', columns: imports },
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
