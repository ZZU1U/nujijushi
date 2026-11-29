import { Fragment, useEffect, useRef, useState } from 'react'
import { ActionForm, useActions, text, listKey, PageLink } from '../ui'
import type { DashboardChannel, DashboardPage, Job, UnknownDelivery } from '../api'
import { Badge } from '../components/Badge'
import { ChannelLinks } from '../components/ChannelLinks'
import { ACTION, nsfwPolicyLabel } from '../labels'
import { DataTable, type Column } from '../components/DataTable'
import { DeliveryActions } from '../components/DeliveryActions'
import { JobTable } from '../components/JobTable'
import { useLiveJobs } from '../components/JobProgress'
import Counter from '../admin-ui/react-bits/Counter'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'
import { formatChannelSlot, formatCountdown, formatDateTime } from '../time'
import { useNow } from '../use-now'

const countFormat = { useGrouping: false }

function Stat({ value, label, warn }: { value: number; label: string; warn?: boolean }) {
  const desktopMotion = useDesktopMotion()
  const previous = useRef(value)
  const [bump, setBump] = useState(false)
  useEffect(() => {
    const changed = previous.current !== value
    previous.current = value
    if (!desktopMotion) setBump(false)
    else if (changed) setBump(true)
  }, [value, desktopMotion])
  return <div className={warn ? 'stat warn' : 'stat'} data-bump={bump || undefined}
    onAnimationEnd={(event) => { if (event.animationName === 'stat-updated') setBump(false) }}>
    <span className="num">
      {desktopMotion
        ? <Counter value={value} format={countFormat} intro={false} motionBlur={false}
          fontSize="inherit" duration={0.35} bounce={0} stagger={0.02} />
        : value}
    </span>
    <span className="lbl">{label}</span>
  </div>
}

export function Dashboard({ data }: { data: DashboardPage }) {
  const { setup, scheduler, stats, channels, recent_unknown, sends, storage } = data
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
  return <>
    {setup ? <>
      <section className="panel setup">
        <div className="setup-heading">
          <div>
            <h2>First run setup</h2>
            <p className="hint">Complete these steps to publish your first post.</p>
          </div>
          {(setup.next && setup.next.href) ? <>
            <PageLink className="button" href={setup.next.href ?? undefined}>{setup.next.action} →</PageLink>
          </> : null}
        </div>
        <ol className="setup-steps">
          {setup.steps.map((step, index, all) => <Fragment key={listKey(step, index)}>
            <li className={(step.done ? "done" : "")}>
              <span className="setup-marker" role="img" aria-label={(step.done ? "Complete" : "Incomplete")}>{step.done ? <>✓</> : <>{(index + 1)}</>}</span>
              <div>
                <strong>{step.title}</strong>
                <div className="hint">{step.detail}</div>
              </div>
              {(index === all.length - 1 && scheduler.stale) ? <>
                <code className="setup-action">nujijushi run</code>
              </> : null}
            </li>
          </Fragment>)}
        </ol>
        {!(setup.connected) ? <>
          <div id="telegram-setup" className="panel inset">
            <h3>Configure Telegram</h3>
            <p>Create a bot with @BotFather. Set <code>[telegram] bot_token</code> in your <code>config.toml</code>
              or set <code>TG_BOT_TOKEN</code> in the environment. Restart nujijushi to load the token.</p>
            <p className="hint">To manage the archive from Telegram, find your user ID with <code>/whoami</code>
              in a private chat with the running bot, add it to <code>[access] admins</code>, and restart.</p>
          </div>
        </> : null}
      </section>
    </> : null}

    {scheduler.stale ? <>
      <section className="panel alert">
        <h2>Nothing is publishing on a schedule</h2>
        <p className="hint">
          {scheduler.last_tick ? <>The scheduler last ran {scheduler.age} ago.</> : <>The scheduler has never run in this data directory.</>}
          Scheduler slots are driven by <code>nujijushi run</code>; <code>nujijushi serve</code> only
          serves this UI. The queue, imports and the publish buttons keep working, but no post goes
          out on its own until that process runs. If it is running, check it is still alive.
        </p>
      </section>
    </> : null}

    <section className="stats">
      <Stat value={stats.posts} label="posts" />
      <Stat value={stats.approved} label="approved" />
      <Stat value={stats.queued} label="queued" />
      <Stat value={stats.sent} label="sent" />
      <Stat value={stats.unknown} label="unconfirmed" warn={stats.unknown > 0} />
    </section>

    {recent_unknown.length > 0 ? <>
      <section className="panel alert">
        <h2>Unconfirmed sends</h2>
        <p className="hint">These were interrupted mid-publish. Check the channel, then mark them delivered or not — nujijushi will never guess.</p>
        <DataTable label="Unconfirmed sends" rows={recent_unknown} columns={unconfirmedColumns}
          rowKey={(item) => item.id} />
      </section>
    </> : null}

    <section className="panel">
      <h2>Channels</h2>
      <DashboardChannels channels={channels} jobs={jobs} />
    </section>

    {storage.length > 0 ? <>
      <section className="panel">
        <h2>Storage mirrors</h2>
        <DataTable label="Storage mirrors" rows={storage} columns={storageColumns}
          rowKey={(sink) => sink.name} compact />
        <ActionForm action="/storage/drain" className="inline">
          <button className="small" type="submit" title="queue an upload of the pending mirrors">Upload pending</button>
          <span className="hint">queued as a job · mirrors are also drained automatically by the background worker</span>
        </ActionForm>
      </section>
    </> : null}

    <div className="cols">
      <section className="panel">
        <h2>Recent sends</h2>
        <DataTable label="Recent sends" rows={sends} columns={sendColumns} rowKey={(_, index) => index}
          compact hideHeader empty={<p className="hint">Nothing sent yet.</p>} />
      </section>

      <section className="panel">
        <h2>Jobs <PageLink className="hint" href="/jobs">all jobs →</PageLink></h2>
        <JobTable jobs={jobs} layout="recent"
          empty={<p className="hint">Nothing queued. <PageLink href="/import">Import something</PageLink>.</p>} />
      </section>
    </div>
  </>
}

const unconfirmedColumns: Column<UnknownDelivery>[] = [
  { label: 'queue', cell: (item) => '#' + item.id },
  {
    label: 'channel',
    cell: (item) => <>
      {item.public_channel
        ? <a href={item.public_channel} target="_blank" rel="noopener">{item.channel}</a>
        : item.channel}
      {item.messages.map((message, index) => <div key={message}>
        <a href={message} target="_blank" rel="noopener">Telegram message {index + 1}</a>
      </div>)}
    </>,
  },
  { label: 'post', cell: (item) => <PageLink href={'/posts/' + item.post_id}>#{item.post_id}</PageLink> },
  { label: 'note', className: 'hint', cell: (item) => item.error },
  {
    label: 'actions', hideLabel: true, className: 'actions',
    cell: (item) => <ActionForm action="/queue/action" className="inline" fields={{ id: item.id, channel: item.channel_id }}>
      <DeliveryActions />
    </ActionForm>,
  },
]

function DashboardChannels({ channels, jobs }: { channels: DashboardChannel[]; jobs: Job[] }) {
  const now = useNow(30_000)
  const publishing = new Set(jobs
    .filter((job) => job.active && (job.kind === 'publish_channel' || job.kind === 'flush_channel'))
    .map((job) => job.payload))
  const columns: Column<DashboardChannel>[] = [
    {
      label: 'channel',
      cell: (channel) => <>
        <PageLink href={text('/channels/', channel.id, '/edit')}>{channel.title}</PageLink>
        <span className="hint">{channel.tg_id}</span>
        {channel.paused && <Badge tone="red">Paused</Badge>}
        {channel.failures > 0 && <Badge tone="red">{channel.failures} {channel.failures === 1 ? 'failure' : 'failures'}</Badge>}
        <Badge tone="accent" data-role="publishing"
          hidden={!channel.publishing && !publishing.has(String(channel.id))}>Publishing…</Badge>
      </>,
    },
    { label: 'queue', cell: (channel) => <span data-role="queued">{channel.queued}</span> },
    { label: 'every', cell: (channel) => channel.interval + 'm' },
    { label: 'nsfw', cell: (channel) => <Badge>{nsfwPolicyLabel(channel.nsfw_policy)}</Badge> },
    {
      label: 'next', className: 'hint',
      cell: (channel) => {
        const reason = channel.reason ?? ''
        const at = formatChannelSlot(channel.next_at, channel.tz, now)
        const heading = channel.queued === 0
          ? channel.next
          : reason.startsWith('next slot at ')
            ? formatCountdown(channel.next_at, now)
            : reason || channel.next
        return <>
          {heading}
          {at !== '—' && <> · {at}</>}
          {at !== '—' && <> <span className="hint">{channel.tz}</span></>}
        </>
      },
    },
    {
      label: 'actions', hideLabel: true, className: 'actions',
      cell: (channel) => <>
        <ChannelLinks channelId={channel.id} />
        <ActionForm action="/publish" className="inline" fields={{ channel_id: channel.id, back: '/' }}
          data-confirm={text('Publish the next post to ', channel.title, ' now? This ignores the schedule; the worker sends it in the background and returns immediately.')}>
          <button className="small" type="submit" title="publish the next queued post for this channel, ignoring the schedule">{ACTION.publishNext}</button>
        </ActionForm>
      </>,
    },
  ]
  return <DataTable label="Channels" rows={channels} columns={columns} rowKey={(channel) => channel.id}
    rowAttributes={(channel) => ({ 'data-channel': channel.id })}
    empty={<p className="hint">No channels yet. <PageLink href="/channels">Create one</PageLink> — you need the bot as an admin in it.</p>} />
}

const storageColumns: Column<DashboardPage['storage'][number]>[] = [
  { label: 'sink', cell: (sink) => <code>{sink.name}</code> },
  { label: 'where', className: 'hint', cell: (sink) => sink.where },
  { label: 'done', cell: (sink) => sink.done },
  { label: 'pending', cell: (sink) => sink.pending },
  { label: 'failed', cell: (sink) => sink.failed > 0 ? <Badge tone="red">{sink.failed}</Badge> : 0 },
  { label: 'blocked', title: 'no outgoing media', cell: (sink) => sink.blocked },
]

const sendColumns: Column<DashboardPage['sends'][number]>[] = [
  { label: 'time (local)', title: 'when the send was attempted, in your timezone', cell: (send) => formatDateTime(send.at_iso) },
  { label: 'channel', cell: (send) => send.channel },
  { label: 'post', cell: (send) => send.post_id && <PageLink href={'/posts/' + send.post_id}>#{send.post_id}</PageLink> },
  { label: 'result', cell: (send) => send.ok ? <Badge tone="green">OK</Badge> : <Badge tone="red">Fail</Badge> },
  { label: 'note', className: 'hint', cell: (send) => send.error },
]
