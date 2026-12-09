import type { QueuePage, QueueRow } from '../api'
import { Badge } from '../components/Badge'
import { CompactError } from '../components/CompactError'
import { DataTable, type Column } from '../components/DataTable'
import { DeliveryActions } from '../components/DeliveryActions'
import { ActionForm, PageLink } from '../ui'
import { Thumbnail } from '../components/Thumbnail'
import { channelPath, postPath } from '../routes'
import { SensitiveThumbnail } from '../admin-ui/SensitiveThumbnail'
import { formatChannelSlot, formatCountdown, formatDateTime, formatDateTimeInZone, formatShortDateTime } from '../time'
import { useNow } from '../use-now'
import { ACTION } from '../labels'

export function Queue({ data }: { data: QueuePage }) {
  const { channel, activity, items, eta_hint } = data
  const now = useNow(10_000)
  const attempt = activity.latest_attempt
  const channelRoot = channelPath(channel.id)
  const flushing = activity.jobs.some((job) => job.kind === 'flush_channel'
    && (job.state === 'pending' || job.state === 'running'))
  return <section className="panel" data-queue-revision={activity.revision}>
    <h2>Queue · {channel.title} <span className="hint">{channel.tg_id}</span></h2>
    <p className="hint">
      <PageLink href="/channels">All channels</PageLink> · <PageLink href={channelRoot + '/edit'}>Settings</PageLink> · <PageLink href={channelRoot + '/preview'}>Preview next slots</PageLink>
    </p>
    {channel.enabled
      ? <ActionForm action={channelRoot + '/schedule'} className="inline">
        <button className="small ghost" name="action" value={channel.paused ? 'resume' : 'pause'}>
          {channel.paused ? 'Resume schedule' : 'Pause schedule'}
        </button>
      </ActionForm>
      : <p className="hint">Scheduling is off. <PageLink href={channelRoot + '/preview'}>Review the preview to start</PageLink>.</p>}
    <ActionForm action={channelRoot + '/flush'} className="inline"
      data-confirm={`Publish all queued posts to ${channel.title} (${channel.tg_id}) now? This ignores the schedule and daily cap.`}>
      <button className="small" type="submit" disabled={activity.queued === 0 || flushing}>Flush queue</button>
    </ActionForm>
    {attempt && <p className="queue-attempt">
      Latest send attempt{attempt.post_id && <> for <PageLink href={postPath(attempt.post_id)}>post #{attempt.post_id}</PageLink></>}
      {' '}<Badge tone={attempt.state === 'Sent' ? 'green' : 'red'}>{attempt.state}</Badge>
      {attempt.error && <span className="hint">{attempt.error}</span>}
    </p>}
    {activity.jobs.length > 0 && <ul id="queue-publish-jobs" className="queue-jobs">
      {activity.jobs.map((job) => <li key={job.id} data-publish-job={job.id}>
        <span>{job.queue_id ? 'Queue item #' + job.queue_id : job.kind === 'flush_channel' ? 'Flush queue' : 'Publish next'}</span>
        <Badge tone={job.state === 'failed' ? 'red' : undefined} data-live-state={job.state}>{job.label}</Badge>
        {job.kind === 'flush_channel' && job.state === 'running' && job.total > 0 &&
          <span className="hint">{job.progress}/{job.total} processed</span>}
        {job.message && (job.state === 'failed' ? <CompactError message={job.message} /> : <span className="hint">{job.message}</span>)}
      </li>)}
    </ul>}
    <QueueTable channel={channel} activity={activity} items={items} now={now} />
    {items.length > 0 && <p className="hint">
      <b>Order</b> is the scheduler's projected pick order; <b>Est.</b> is when that post would
      go out if nobody interferes, in {channel.tz}. <b>Added</b> is your local time. The actual
      draw is fresh at send time; times come from the interval, the active hours and the daily
      cap{eta_hint && <> — {eta_hint}</>}.
    </p>}
  </section>
}

function QueueTable({ channel, activity, items, now }: Pick<QueuePage, 'channel' | 'activity' | 'items'> & { now: Date }) {
  const publishing = new Set(activity.jobs
    .filter((job) => job.state === 'pending' || job.state === 'running')
    .map((job) => job.queue_id))

  const columns: Column<QueueRow>[] = [
    { label: '#', width: '3.5rem', cell: (item) => item.id },
    {
      label: 'artwork', hideLabel: true, className: 'mini nowrap', width: '5rem',
      cell: (item) => <>
        {item.thumb && (item.nsfw
          ? <SensitiveThumbnail key={item.thumb} hash={item.thumb} postId={item.post_id} />
          : <Thumbnail hash={item.thumb} alt="" />)}
        {item.nsfw && <Badge tone="red">NSFW</Badge>}
      </>,
    },
    {
      label: 'post', className: 'queue-post',
      cell: (item) => <>
        <PageLink href={postPath(item.post_id)}>#{item.post_id}</PageLink>
        {item.pinned && <Badge>Pinned</Badge>}
        <Badge tone="accent" data-role="publishing" hidden={(item.state !== 'sending' || item.stale_sending) && !publishing.has(item.id)}>
          publishing…
        </Badge>
        <div className="hint">{item.artist} — {item.snippet}</div>
        {item.error && <CompactError message={item.error} />}
      </>,
    },
    {
      label: 'state', width: '9.5rem',
      cell: (item) => <Badge tone={item.state === 'unknown' || item.state === 'failed' || item.stale_sending ? 'red' : undefined}
        data-live-state={item.state}>{item.state_label}</Badge>,
    },
    { label: 'prio', width: '4rem', cell: (item) => item.priority },
    { label: 'order', width: '5rem', title: 'projected order if nobody interferes', cell: (item) => item.projected ?? '—' },
    { label: 'attempts', width: '5.5rem', cell: (item) => item.attempts },
    {
      label: 'added', title: 'when the post entered this queue (your local time)', className: 'hint nowrap', width: '8rem',
      cell: (item) => <span title={formatDateTime(item.added_at)}>{formatShortDateTime(item.added_at)}</span>,
    },
    {
      label: 'est.', title: 'when it would go out if nobody interferes, in ' + channel.tz,
      className: 'hint nowrap', width: '8.5rem',
      cell: (item) => item.eta_at && <span title={formatDateTimeInZone(item.eta_at, channel.tz)}>
        {formatChannelSlot(item.eta_at, channel.tz, now)} · {formatCountdown(item.eta_at, now)}
      </span>,
    },
    {
      label: 'actions', hideLabel: true, className: 'actions', width: '15rem',
      cell: (item) => <QueueActions item={item} channel={channel} />,
    },
  ]

  return <DataTable label="Channel queue" id="channel-queue-items" rows={items} columns={columns} scroll="page"
    rowKey={(item) => item.id}
    rowAttributes={(item) => ({ className: item.state === 'unknown' || item.stale_sending ? 'row-unknown' : undefined, 'data-queue': item.id })}
    empty={<p className="hint">Empty. Queue posts from <PageLink href="/posts">the posts grid</PageLink>.</p>} />
}

function QueueActions({ item, channel }: { item: QueueRow; channel: QueuePage['channel'] }) {
  const channelRoot = channelPath(channel.id)
  if (item.state === 'sending' && !item.stale_sending) return <span className="hint">Send in progress</span>
  const needsReview = item.state === 'unknown' || item.stale_sending

  return <>
    {item.state === 'queued' && <ActionForm action="/publish" className="inline"
      fields={{ queue_id: item.id, back: channelRoot + '/queue' }}
      data-confirm={`Publish post #${item.post_id} to ${channel.title} now? The worker sends it in the background; this returns immediately.`}>
      <button className="small" type="submit" title="publish this item now, ignoring the schedule">{ACTION.publishNow}</button>
    </ActionForm>}
    <ActionForm id={'queue-action-' + item.id} action="/queue/action" className="inline"
      fields={{ id: item.id, channel: channel.id }}>
      {needsReview
        ? <>
          <p className="hint">Check the Telegram channel before confirming delivery or sending again.</p>
          {item.delivery?.messages.map((message, index) => <a key={message} href={message} target="_blank" rel="noopener">
            Telegram message {index + 1}
          </a>)}
          {item.delivery?.public_channel && <a href={item.delivery.public_channel} target="_blank" rel="noopener">
            Open Telegram channel
          </a>}
          <DeliveryActions inputId={'telegram-message-' + item.id} />
        </>
        : <>
          {item.state === 'held'
            ? <PageLink className="button small" href={channelRoot + '/preview'}>Review preview</PageLink>
            : <>
              <button name="action" value={item.pinned ? 'unpin' : 'pin'} className="small ghost">
                {item.pinned ? ACTION.unpin : ACTION.pin}
              </button>
              {item.state !== 'skipped' && <button name="action" value="skip" className="small ghost">Skip</button>}
              {item.state !== 'queued' && <button name="action" value="reset" className="small ghost">Requeue</button>}
            </>}
          <button name="action" value="remove" className="small danger"
            data-confirm="Remove this entry from the queue? The post stays in the archive.">
            Remove
          </button>
        </>}
    </ActionForm>
  </>
}
