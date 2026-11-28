import { useEffect, useState } from 'react'
import { api, friendly, type ChannelsPage, type ImportPage } from '../../api'
import { useLiveJobs } from '../../components/JobTable'
import { Resource } from '../../resource'
import { ActionForm } from '../../ui'
import { JobLine } from '../components'

export function ImportScreen() {
  return <Resource<ImportPage> path="/import" initialJobs={(data) => data.jobs}>
    {(data) => <ImportForm data={data} />}
  </Resource>
}

function ImportForm({ data }: { data: ImportPage }) {
  const [targets, setTargets] = useState('')
  const [channels, setChannels] = useState<{ id: number; title: string }[]>([])
  const [channelError, setChannelError] = useState('')
  const jobs = useLiveJobs(data.jobs)

  useEffect(() => {
    const controller = new AbortController()
    api<ChannelsPage>('/channels', { signal: controller.signal }).then((page) => {
      if (!controller.signal.aborted) setChannels(page.channels.map(({ id, title }) => ({ id, title })))
    }).catch((error) => {
      if (!controller.signal.aborted) setChannelError(friendly(error))
    })
    return () => controller.abort()
  }, [])

  return <div className="app-stack">
    <h1 className="app-page-title">Import</h1>
    <section className="app-panel">
      <p className="hint">
        One target per line: a post URL or a folder on the server. Cookies are read from
        <code> {data.cookies}</code> when a site needs them.
      </p>
      {channelError && <p className="hint err">{channelError}</p>}
      <ActionForm action="/import" className="app-form" onSaved={(result) => {
        if (result.job_ids.length) setTargets((draft) => draft === targets ? '' : draft)
      }}>
        <label>Targets
          <textarea name="targets" rows={6} spellCheck={false} value={targets}
            onChange={(event) => setTargets(event.target.value)}
            placeholder={'https://www.pixiv.net/artworks/123456\n/Users/me/Pictures/dump/set-01'} />
        </label>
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
        <label className="check"><input type="checkbox" name="reuse_active" value="true" /> reuse an active import target</label>
        <button type="submit">Start import</button>
      </ActionForm>
      <p className="hint">{data.parallel} import{data.parallel === 1 ? '' : 's'} run in parallel{data.waiting ? ', ' + data.waiting + ' waiting' : ''}.</p>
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
    </section>
  </div>
}
