import { useEffect } from 'react'
import type { ChannelsPage, QueuePage, QueueRow } from '../api'
import { useActions } from '../ui'
import { Badge } from '../components/Badge'
import { CompactError } from '../components/CompactError'
import { DataTable, type Column } from '../components/DataTable'
import { DeliveryActions } from '../components/DeliveryActions'
import { OperationResults } from '../components/OperationResults'
import { queueActivityEntries } from '../components/QueueActivity'
import { ActionForm, PageLink } from '../ui'
import { Thumbnail } from '../components/Thumbnail'
import { channelPath, postPath } from '../routes'
import { SensitiveThumbnail } from '../admin-ui/SensitiveThumbnail'
import { formatChannelSlot, formatCountdown, formatDateTime, formatDateTimeInZone, formatShortDateTime } from '../time'
import { useNow } from '../use-now'
import { ACTION } from '../labels'
import { PageHeader } from '../components/PageHeader'
import { RowActions } from '../components/RowActions'

/**
 * The queue's front door: one channel goes straight to its queue, several
 * channels pick from a compact overview that leads with the backlog.
 */
export function Queues({ data }: { data: ChannelsPage }) {
  const page = useActions()
  const now = useNow(30_000)
  const channels = data.channels
  const single = channels.length === 1 ? channels[0] : null
  useEffect(() => {
    if (single) page.navigate(channelPath(single.id, '/queue'), true)
  }, [single, page])
  if (single) return null
  const columns: Column<ChannelsPage['channels'][number]>[] = [
    {
      label: 'channel',
      cell: (channel) => <>
        <PageLink href={channelPath(channel.id, '/queue')}>{channel.title || channel.alias}</PageLink>
        <span className="hint">{channel.tg_id}</span>
        {channel.paused && <Badge tone="red">Paused</Badge>}
        {!channel.enabled && <Badge>Scheduling off</Badge>}
      </>,
    },
    {
      label: 'queued', width: '6rem',
      cell: (channel) => <Badge tone={channel.queued > 0 ? 'accent' : undefined}>{channel.queued}</Badge>,
    },
    {
      label: 'next', className: 'hint', width: '10rem',
      cell: (channel) => channel.next_at
        ? formatCountdown(channel.next_at, now)
        : (channel.next || '—'),
    },
    {
      label: 'actions', hideLabel: true, className: 'actions',
      cell: (channel) => <PageLink className="button small ghost"
        href={channelPath(channel.id, '/queue')}
        aria-label={'Open the ' + (channel.title || channel.alias) + ' queue'}>View queue</PageLink>,
    },
  ]
  return <>
    <PageHeader title="Queue"
      description="Per-channel publish queues: what is scheduled and when it goes out." />
    <section className="panel">
      <DataTable label="Channel queues" rows={channels} columns={columns} rowKey={(channel) => channel.id}
        empty={<p className="hint">No channels yet. <PageLink href="/channels">Create a channel</PageLink> to start queueing.</p>} />
    </section>
  </>
}

export function Queue({ data }: { data: QueuePage }) {
  const { channel, activity, items, eta_hint } = data
  const now = useNow(10_000)
  const channelRoot = channelPath(channel.id)
  const flushing = activity.jobs.some((job) => job.kind === 'flush_channel'
    && (job.state === 'pending' || job.state === 'running'))
  const entries = queueActivityEntries(activity,
    (postId) => <PageLink href={postPath(postId)}>post #{postId}</PageLink>)
  return <>
    <PageHeader title={'Queue · ' + channel.title}
      description={'Scheduled posts for ' + channel.tg_id + '.'} />
    <section className="panel" data-queue-revision={activity.revision}>
    <p className="hint">
      <PageLink href="/channels">All channels</PageLink> · <PageLink href={channelRoot + '/edit'}>Settings</PageLink> · <PageLink href={channelRoot + '/preview'}>Preview next slots</PageLink>
      {channel.balance_queue
        ? <> · <Badge>Balance queue</Badge></>
        : channel.shuffle_queue && <> · <Badge>Shuffling by artist</Badge></>}
      {channel.auto_cover && <> · <Badge>Auto cover</Badge></>}
      {channel.adaptive_pacing && <> · <Badge>Adaptive pacing</Badge></>}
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
    <QueueTable channel={channel} activity={activity} items={items} now={now} />
    {entries.length > 0 && <OperationResults title="Publishing activity" id="queue-publish-jobs"
      headingLevel={3} entries={entries} />}
    {items.length > 0 && <p className="hint">
      <b>Order</b> is the scheduler's projected pick order; <b>Est.</b> is when that post would
      go out if nobody interferes, in {channel.tz}. <b>Added</b> is your local time. The order can
      change at send time; times come from the interval, the active hours and the daily
      cap{eta_hint && <> — {eta_hint}</>}.
    </p>}
    </section>
  </>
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
    {needsReview
      ? <ActionForm id={'queue-action-' + item.id} action="/queue/action" className="inline"
        fields={{ id: item.id, channel: channel.id }}>
          <p className="hint">Check the Telegram channel before confirming delivery or sending again.</p>
          {item.delivery?.messages.map((message, index) => <a key={message} href={message} target="_blank" rel="noopener">
            Telegram message {index + 1}
          </a>)}
          {item.delivery?.public_channel && <a href={item.delivery.public_channel} target="_blank" rel="noopener">
            Open Telegram channel
          </a>}
          <DeliveryActions inputId={'telegram-message-' + item.id} />
        </ActionForm>
      : item.state === 'held'
        ? <PageLink className="button small" href={channelRoot + '/preview'}>Review preview</PageLink>
        : <ActionForm id={'queue-action-' + item.id} action="/queue/action" className="inline"
          fields={{ id: item.id, channel: channel.id }}>
          <RowActions label="More" actions={[
            { label: item.pinned ? ACTION.unpin : ACTION.pin, name: 'action', value: item.pinned ? 'unpin' : 'pin' },
            ...(item.state !== 'skipped' ? [{ label: 'Skip', name: 'action', value: 'skip' }] : []),
            ...(item.state !== 'queued' ? [{ label: 'Requeue', name: 'action', value: 'reset' }] : []),
            {
              label: 'Remove', name: 'action', value: 'remove', danger: true,
              confirm: 'Remove this entry from the queue? The post stays in the archive.',
            },
          ]} />
        </ActionForm>}
  </>
}
