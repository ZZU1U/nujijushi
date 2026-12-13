import { useEffect, useState } from 'react'
import { api, expired, type JobsPage } from '../api'
import { InfoTip } from '../components/InfoTip'
import { JobKinds } from '../components/JobKinds'
import { PageHeader } from '../components/PageHeader'
import { jobStateLabel, sentence } from '../labels'
import { PageLink } from '../components/PageLink'
import { JobTable, LoadOlderJobs, useJobPages } from '../components/JobTable'
import { useActions } from '../ui'

export function Jobs({ data }: { data: JobsPage }) {
  const { parallel, waiting } = data
  const page = useActions()
  const expire = page.expire
  const query = new URLSearchParams(page.path.split('?')[1] ?? '')
  const kind = query.get('kind') ?? ''
  const state = query.get('state') ?? ''
  const path = '/jobs' + (query.toString() ? '?' + query.toString() : '')
  const { jobs, cursor, busy, failed, load } = useJobPages(data, path, 25)
  const topId = jobs[0]?.id
  const [newCount, setNewCount] = useState(0)

  useEffect(() => {
    setNewCount(0)
    if (!topId) return
    const controller = new AbortController()
    const params = new URLSearchParams({ after: String(topId) })
    if (kind) params.set('kind', kind)
    if (state) params.set('state', state)
    const check = async () => {
      if (document.hidden) return
      try {
        const result = await api<{ count: number }>('/jobs/new?' + params, { signal: controller.signal })
        setNewCount(result.count)
      } catch (error) {
        if (expired(error)) expire()
      }
    }
    const timer = window.setInterval(() => void check(), 20_000)
    const onVisible = () => { if (!document.hidden) void check() }
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('focus', onVisible)
    void check()
    return () => {
      controller.abort()
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('focus', onVisible)
    }
  }, [expire, kind, state, topId])

  function apply(name: 'kind' | 'state', value: string) {
    const next = new URLSearchParams(query)
    if (value) next.set(name, value)
    else next.delete(name)
    page.navigate('/jobs' + (next.toString() ? '?' + next.toString() : ''))
  }

  function showNew() {
    setNewCount(0)
    void page.refresh()
  }

  return <>
    <PageHeader title="Jobs" info={<InfoTip label="About background jobs">
        <p>
          Publishing, uploading and importing all happen here, in the background: the page you
          clicked from returned at once and this list shows the real progress.
        </p>
        <p>
          {parallel} {parallel === 1 ? 'import runs' : 'imports run'} in parallel{waiting > 0 ? ', ' + waiting + ' waiting' : ''}.
          Raise <code>[import] max_concurrent</code> to do more at once.
        </p>
        <p>Active jobs update in place; new jobs started elsewhere appear with the banner above.</p>
        <p>Elapsed counts time after the worker starts the job. Age is time since its latest update.</p>
      </InfoTip>} />
    <section className="panel">
      <JobKinds kinds={data.kinds} />
    <form className="filters panel" onSubmit={(event) => event.preventDefault()}>
      <select name="kind" aria-label="Job kind" value={kind} onChange={(event) => apply('kind', event.target.value)}>
        <option value="">All kinds</option>
        {(data.kinds ?? []).map((option) => <option key={option.kind} value={option.kind}>{sentence(option.label)}</option>)}
      </select>
      <select name="state" aria-label="Job state" value={state} onChange={(event) => apply('state', event.target.value)}>
        <option value="">All states</option>
        {(data.states ?? []).map((value) => <option key={value} value={value}>{jobStateLabel(value)}</option>)}
      </select>
      <span className="hint">{jobs.length} shown{waiting > 0 ? ' · ' + waiting + ' waiting' : ''}</span>
    </form>
    {newCount > 0 && <div className="new-posts" role="status">
      <span><b>{newCount}</b> new job{newCount === 1 ? '' : 's'} {newCount === 1 ? 'matches' : 'match'} this view.</span>
      <button type="button" className="small" onClick={showNew}>Show new jobs</button>
      <button type="button" className="small ghost" onClick={() => setNewCount(0)}>Dismiss</button>
    </div>}
    <JobTable jobs={jobs} layout="history"
      empty={<p className="hint">{kind || state ? 'No jobs match these filters.' : <>No jobs yet. <PageLink href="/import">Import something</PageLink> or publish from the dashboard.</>}</p>} />
      <LoadOlderJobs cursor={cursor} busy={busy} failed={failed} onLoad={() => void load()} />
    </section>
  </>
}
