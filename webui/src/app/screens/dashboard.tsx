import { useEffect } from 'react'
import type { DashboardPage } from '../../api'
import { ActionForm, useActions } from '../../ui'
import { Badge } from '../../components/Badge'
import { DeliveryActions } from '../../components/DeliveryActions'
import { useLiveJobs } from '../../components/JobProgress'
import { AppLink, JobLine } from '../components'
import { serverToAppPath } from '../router'
import { formatCountdown } from '../../time'
import { useNow } from '../../use-now'

export function Dashboard({ data }: { data: DashboardPage }) {
  const { setup, scheduler, stats, channels, recent_unknown, storage } = data
  const now = useNow(30_000)
  const jobs = useLiveJobs(data.jobs)
  const refresh = useActions().refresh
  useEffect(() => {
    const timer = window.setInterval(() => { if (!document.hidden) void refresh() }, 30_000)
    const onVisible = () => { if (!document.hidden) void refresh() }
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('focus', onVisible)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('focus', onVisible)
    }
  }, [refresh])
  return <div className="app-stack">
    {setup && <section className="app-panel app-setup">
      <h2>First run</h2>
      <p className="hint">{setup.next ? setup.next.detail : 'Everything is configured.'}</p>
      {setup.next && setup.next.href && <AppLink className="button" to={serverToAppPath(setup.next.href)}>{setup.next.action} →</AppLink>}
      <ol className="app-setup-steps">
        {setup.steps.map((step, index) => <li key={step.title} className={step.done ? 'done' : ''}>
          <span className="app-setup-marker">{step.done ? '✓' : index + 1}</span>
          <span><strong>{step.title}</strong><span className="hint">{step.detail}</span></span>
        </li>)}
      </ol>
    </section>}

    {scheduler.stale && <section className="app-panel app-alert">
      <h2>Nothing is publishing</h2>
      <p className="hint">The scheduler has not ticked{scheduler.age ? ' for ' + scheduler.age : ' yet'}. Run <code>nujijushi run</code> on the host.</p>
    </section>}

    <section className="app-stats">
      <div className="app-stat"><b>{stats.posts}</b><span>posts</span></div>
      <div className="app-stat"><b>{stats.approved}</b><span>approved</span></div>
      <div className="app-stat"><b>{stats.queued}</b><span>queued</span></div>
      <div className="app-stat"><b>{stats.sent}</b><span>sent</span></div>
      <div className={'app-stat' + (stats.unknown ? ' warn' : '')}><b>{stats.unknown}</b><span>unconfirmed</span></div>
    </section>

    {recent_unknown.length > 0 && <section className="app-panel app-alert">
      <h2>Unconfirmed sends</h2>
      <p className="hint">Check the channel before marking these delivered or not.</p>
      {recent_unknown.map((item) => <div key={item.id} className="app-unknown">
        <div className="app-row">
          <strong>{item.channel}</strong>
          <Badge tone="red">{item.post_id ? 'Post #' + item.post_id : 'Queue item'}</Badge>
        </div>
        {item.error && <p className="hint err">{item.error}</p>}
        <div className="app-links">
          {item.messages.map((message, index) => <a key={message} href={message} target="_blank" rel="noopener noreferrer">Message {index + 1}</a>)}
          {item.public_channel && <a href={item.public_channel} target="_blank" rel="noopener noreferrer">Open channel</a>}
        </div>
        <ActionForm action="/queue/action" fields={{ id: item.id, channel: item.channel_id }} className="app-unknown-actions">
          <DeliveryActions inputId={'message-' + item.id} />
        </ActionForm>
      </div>)}
    </section>}

    <section className="app-panel">
      <h2>Channels</h2>
      {channels.length === 0 ? <p className="hint">No channels yet.</p> : <div className="app-list">
        {channels.map((channel) => <AppLink key={channel.id} className="app-channel" to={'/queue/' + channel.id}>
          <span className="app-channel-main">
            <strong>{channel.title}</strong>
            <span className="hint">{channel.next_at ? 'next ' + formatCountdown(channel.next_at, now) : channel.next}</span>
          </span>
          <span className="app-row">
            {channel.paused && <Badge tone="red">Paused</Badge>}
            {!channel.enabled && <Badge>Off</Badge>}
            <Badge tone="accent">{channel.queued}</Badge>
          </span>
        </AppLink>)}
      </div>}
    </section>

    {storage.length > 0 && <section className="app-panel">
      <h2>Storage</h2>
      {storage.map((sink) => <div key={sink.name} className="app-row app-storage-row">
        <span><strong>{sink.name}</strong><span className="hint"> {sink.where}</span></span>
        <span className="hint">{sink.done} done · {sink.pending} pending{sink.failed ? ' · ' + sink.failed + ' failed' : ''}</span>
      </div>)}
      <ActionForm action="/storage/drain" className="app-form-actions"><button type="submit">Upload pending</button></ActionForm>
    </section>}

    <section className="app-panel">
      <h2>Recent jobs</h2>
      {jobs.length === 0 ? <p className="hint">No jobs yet.</p> : <div className="app-list">
        {jobs.slice(0, 6).map((job) => <JobLine key={job.id} job={job} />)}
      </div>}
      <AppLink className="hint" to="/jobs">All jobs →</AppLink>
    </section>
  </div>
}
