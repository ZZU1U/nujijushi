import { useEffect } from 'react'
import { api, expired, friendly, type ChannelsPage, type QueuePage, type QueueRow, type QueueStatus } from '../../api'
import { useActions } from '../../context'
import { Badge } from '../../components/Badge'
import { DeliveryActions } from '../../components/DeliveryActions'
import { Resource } from '../../resource'
import { ActionForm } from '../../ui'
import { AppLink, AppThumb, ConfirmSubmit, Empty } from '../components'
import { formatChannelSlot, formatCountdown } from '../../time'
import { useNow } from '../../use-now'
import { ACTION } from '../../labels'

export function Queues({ data }: { data: ChannelsPage }) {
  const now = useNow(30_000)
  return <div className="app-stack">
    <h1 className="app-page-title">Queue</h1>
    {data.channels.length === 0
      ? <Empty>No channels yet. Add one in the admin UI.</Empty>
      : <div className="app-list">{data.channels.map((channel) => <AppLink key={channel.id} className="app-channel" to={'/queue/' + channel.id}>
        <span className="app-channel-main">
          <strong>{channel.title}</strong>
          <span className="hint">{channel.tg_id} · next {channel.next_at ? formatCountdown(channel.next_at, now) : channel.next}</span>
        </span>
        <span className="app-row">
          {channel.paused && <Badge tone="red">Paused</Badge>}
          {!channel.enabled && <Badge>Off</Badge>}
          <Badge tone="accent">{channel.queued}</Badge>
        </span>
      </AppLink>)}</div>}
  </div>
}

export function QueueScreen({ id }: { id: number }) {
  return <Resource<QueuePage> path={'/channels/' + id + '/queue'}>
    {(data, reload) => <LiveQueue data={data} reload={reload} />}
  </Resource>
}

function LiveQueue({ data, reload }: {
  data: QueuePage
  reload: (quiet?: boolean) => Promise<QueuePage | undefined>
}) {
  const page = useActions()
  const { channel, activity, items, eta_hint } = data
  const now = useNow(10_000)
  useEffect(() => {
    let timer = 0
    let inFlight = false
    let stopped = false
    const controller = new AbortController()
    async function poll() {
      if (stopped || inFlight || document.hidden || controller.signal.aborted) return
      inFlight = true
      try {
        const next = await api<QueueStatus>('/channels/' + channel.id + '/queue/status', { signal: controller.signal })
        if (!stopped && next.revision !== activity.revision) await reload()
      } catch (error) {
        if (stopped) return
        if (expired(error)) page.expire()
        else console.warn(friendly(error))
      } finally {
        inFlight = false
        if (!stopped && !controller.signal.aborted) timer = window.setTimeout(poll, 2500)
      }
    }
    timer = window.setTimeout(poll, 2500)
    return () => {
      stopped = true
      controller.abort()
      window.clearTimeout(timer)
    }
  }, [channel.id, activity.revision, reload, page])

  const flushing = activity.jobs.some((job) => job.kind === 'flush_channel'
    && (job.state === 'pending' || job.state === 'running'))

  return <div className="app-stack">
    <AppLink to="/queue" className="hint">← Queue</AppLink>
    <header className="app-post-heading">
      <h1>{channel.title}</h1>
      <div className="app-row">
        <span className="hint">{channel.tg_id}</span>
        {channel.paused && <Badge tone="red">Paused</Badge>}
        {!channel.enabled && <Badge>Scheduling off</Badge>}
        <Badge tone="accent">{activity.queued} queued</Badge>
      </div>
    </header>

    <section className="app-panel app-actions-panel">
      {channel.enabled && <ActionForm action={'/channels/' + channel.id + '/schedule'} className="app-inline-form">
        <button type="submit" name="action" value={channel.paused ? 'resume' : 'pause'} className="ghost">
          {channel.paused ? 'Resume schedule' : 'Pause schedule'}
        </button>
      </ActionForm>}
      <ActionForm action={'/channels/' + channel.id + '/flush'} className="app-inline-form">
        <ConfirmSubmit label={flushing ? 'Flushing…' : 'Flush queue'}
          disabled={activity.queued === 0 || flushing}
          confirmLabel={'Publish all ' + activity.queued + ' now'} />
      </ActionForm>
    </section>

    {activity.jobs.length > 0 && <section className="app-panel">
      <h2>Publishing</h2>
      {activity.jobs.map((job) => <div key={job.id} className="app-row">
        <Badge>{job.label}</Badge>
        {job.total > 0 && <span className="hint">{job.progress}/{job.total}</span>}
        {job.message && <span className="hint">{job.message}</span>}
      </div>)}
    </section>}

    {activity.latest_attempt && <section className="app-panel">
      <h2>Latest attempt</h2>
      <div className="app-row">
        <Badge tone={activity.latest_attempt.state === 'Sent' ? 'green' : 'red'}>{activity.latest_attempt.state}</Badge>
        {activity.latest_attempt.post_id && <AppLink to={'/posts/' + activity.latest_attempt.post_id}>post #{activity.latest_attempt.post_id}</AppLink>}
      </div>
      {activity.latest_attempt.error && <p className="hint err">{activity.latest_attempt.error}</p>}
    </section>}

    {items.length === 0 ? <Empty>Empty. Queue posts from the posts screen.</Empty> : <div className="app-list">
      {items.map((item) => <QueueItem key={item.id} item={item} channel={channel} now={now} />)}
    </div>}
    {eta_hint && <p className="hint">{eta_hint}</p>}
  </div>
}

function QueueItem({ item, channel, now }: { item: QueueRow; channel: QueuePage['channel']; now: Date }) {
  const busy = item.state === 'sending' && !item.stale_sending
  const review = item.state === 'unknown' || item.stale_sending
  return <article className="app-queue-item">
    <div className="app-queue-art">
      {item.thumb ? <AppThumb hash={item.thumb} /> : <span className="app-noimg">No media</span>}
      {item.nsfw && <Badge tone="red" className="app-corner">NSFW</Badge>}
    </div>
    <div className="app-queue-main">
      <div className="app-row">
        <AppLink to={'/posts/' + item.post_id}>#{item.post_id}</AppLink>
        <Badge tone={review ? 'red' : undefined}>{item.state_label}</Badge>
        {item.pinned && <Badge>Pinned</Badge>}
      </div>
      <div className="hint">{item.artist}</div>
      <div className="app-snippet">{item.snippet}</div>
      <div className="hint">{item.projected ? '#' + item.projected + ' · ' : ''}{item.eta_at ? 'Est. ' + formatChannelSlot(item.eta_at, channel.tz, now) + ' · ' + formatCountdown(item.eta_at, now) : 'not scheduled'}</div>
      {item.error && <p className="hint err">{item.error}</p>}
      {busy
        ? <p className="hint">Send in progress…</p>
        : <div className="app-queue-actions">
          {item.state === 'queued' && <ActionForm action="/publish" className="app-inline-form"
            fields={{ queue_id: item.id, back: '/channels/' + channel.id + '/queue' }}>
            <ConfirmSubmit label={ACTION.publishNow} confirmLabel="Send this post" />
          </ActionForm>}
          {review && <ActionForm action="/queue/action" className="app-inline-form"
            fields={{ id: item.id, channel: channel.id }}>
            {item.delivery?.messages.map((message, index) => <a key={message} href={message} target="_blank"
              rel="noopener noreferrer" className="hint">Message {index + 1}</a>)}
            {item.delivery?.public_channel && <a href={item.delivery.public_channel} target="_blank"
              rel="noopener noreferrer" className="hint">Open channel</a>}
            <DeliveryActions inputId={'message-' + item.id} />
          </ActionForm>}
          {!review && <ActionForm action="/queue/action" className="app-inline-form" fields={{ id: item.id, channel: channel.id }}>
            <button type="submit" name="action" value={item.pinned ? 'unpin' : 'pin'} className="ghost small">
              {item.pinned ? 'Unpin' : 'Pin'}
            </button>
            {item.state !== 'skipped' && <button type="submit" name="action" value="skip" className="ghost small">Skip</button>}
            {item.state !== 'queued' && <button type="submit" name="action" value="reset" className="ghost small">Requeue</button>}
            <ConfirmSubmit label="Remove" confirmLabel="Remove from queue" className="danger small"
              name="action" value="remove" />
          </ActionForm>}
        </div>}
    </div>
  </article>
}
