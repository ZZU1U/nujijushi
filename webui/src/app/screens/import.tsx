import { useCallback, useEffect, useState } from 'react'
import { api, expired, friendly, type ChannelsPage, type ImportPage, type Job } from '../../api'
import { useLiveJobs } from '../../components/JobProgress'
import { useActions } from '../../context'
import { Resource } from '../../resource'
import { ActionForm } from '../../ui'
import { SwitchField } from '../../components/Switch'
import { JobLine, LoadMore, PageHeader, useInfiniteTrigger } from '../components'

export function ImportScreen() {
  return <Resource<ImportPage> path="/import?limit=10" initialJobs={(data) => data.jobs}>
    {(data) => <ImportForm data={data} />}
  </Resource>
}

function ImportForm({ data }: { data: ImportPage }) {
  const page = useActions()
  const [targets, setTargets] = useState('')
  const [targetError, setTargetError] = useState('')
  const [channels, setChannels] = useState<{ id: number; title: string }[]>([])
  const [channelError, setChannelError] = useState('')
  const [extra, setExtra] = useState<Job[]>([])
  const [cursor, setCursor] = useState<number | null>(data.next_cursor)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const createSavedPost = data.create_saved_post !== false

  useEffect(() => {
    if (!createSavedPost) return
    const controller = new AbortController()
    api<ChannelsPage>('/channels', { signal: controller.signal }).then((result) => {
      if (!controller.signal.aborted) setChannels(result.channels.map(({ id, title }) => ({ id, title })))
    }).catch((error) => {
      if (!controller.signal.aborted) setChannelError(friendly(error))
    })
    return () => controller.abort()
  }, [createSavedPost])

  useEffect(() => {
    setExtra([])
    setCursor(data.next_cursor)
    setFailed(false)
  }, [data])

  const jobs = useLiveJobs([...data.jobs, ...extra])

  const load = useCallback(async () => {
    if (!cursor || busy) return
    setBusy(true)
    setFailed(false)
    try {
      const next = await api<ImportPage>('/import?limit=10&before=' + cursor)
      const seen = new Set([...data.jobs, ...extra].map((job) => job.id))
      const fresh = next.jobs.filter((job) => !seen.has(job.id))
      setExtra((current) => [...current, ...fresh])
      setCursor(next.next_cursor)
      for (const job of fresh) {
        if (job.active) void page.follow(job.id)
      }
    } catch (error) {
      if (expired(error)) page.expire()
      else setFailed(true)
    } finally {
      setBusy(false)
    }
  }, [busy, cursor, data, extra, page])

  const sentinel = useInfiniteTrigger(failed ? null : cursor, load)

  return <div className="app-stack">
    <PageHeader eyebrow="Add to archive" title="Import" />
    <section className="app-panel">
      <p className="hint">
        One target per line: a post URL or a folder on the server. Cookies are read from
        <code> {data.cookies}</code> when a site needs them.
      </p>
      {createSavedPost && channelError && <p className="hint err">{channelError}</p>}
      <ActionForm action="/import" className="app-form" dirtyGuard beforeSubmit={async () => {
        if (targets.trim()) { setTargetError(''); return true }
        setTargetError('Enter at least one URL or path.')
        return false
      }} onSaved={(result) => {
        if (result.job_ids.length) { setTargets((draft) => draft === targets ? '' : draft); setTargetError('') }
      }}>
        <label>Targets
          <textarea name="targets" rows={6} spellCheck={false} value={targets}
            onChange={(event) => { setTargets(event.target.value); setTargetError('') }}
            placeholder={'https://www.pixiv.net/artworks/123456\n/Users/me/Pictures/dump/set-01'} />
        </label>
        {targetError && <p className="hint err" role="alert">{targetError}</p>}
        {createSavedPost ? (
          <div className="app-form-grid">
            <label>Channel
              <select name="channel" defaultValue="">
                <option value="">No channel</option>
                {channels.map((channel) => <option key={channel.id} value={channel.id}>{channel.title}</option>)}
              </select>
            </label>
            <label>Priority
              <input name="priority" type="number" defaultValue={0} min={0} />
            </label>
          </div>
        ) : (
          <p className="hint">
            Saved posts are off (<code>[import] create_saved_post = false</code>): imports archive the
            source and its media without creating a saved post, and import-and-queue is unavailable.
          </p>
        )}
        <SwitchField name="reuse_active" label="Reuse an active import target" />
        <button type="submit">Start import</button>
      </ActionForm>
      <p className="hint">{data.parallel} {data.parallel === 1 ? 'import runs' : 'imports run'} in parallel{data.waiting ? ', ' + data.waiting + ' waiting' : ''}.</p>
    </section>

    <section className="app-panel">
      <h2>Jobs</h2>
      {jobs.length === 0 ? <p className="hint">No jobs yet.</p> : <div className="app-list">
        {jobs.map((job) => <div key={job.id} className="app-import-job">
          <JobLine job={job} />
          {job.retryable && <ActionForm action="/jobs/retry" className="app-inline-form" fields={{ id: job.id, back: '/import' }}>
            <button type="submit" className="ghost small">Retry import</button>
          </ActionForm>}
        </div>)}
      </div>}
      <div ref={sentinel} className="app-sentinel" aria-hidden="true" />
      <LoadMore cursor={cursor} busy={busy} failed={failed} onLoad={() => void load()} />
    </section>
  </div>
}
