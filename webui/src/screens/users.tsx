import type { UsersPage } from '../api'
import { Badge } from '../components/Badge'
import { DataTable, type Column } from '../components/DataTable'
import { InfoTip } from '../components/InfoTip'
import { ActionForm } from '../ui'
import { formatDateTime } from '../time'

const columns: Column<UsersPage['users'][number]>[] = [
  { label: 'user', cell: (user) => <>{user.label}{user.config_admin && <> <Badge>config</Badge></>}</> },
  { label: 'id', className: 'hint', cell: (user) => user.tg_id },
  {
    label: 'role',
    cell: (user) => <>
      <Badge tone={user.role === 'banned' ? 'red' : user.role === 'admin' ? 'green' : undefined}>{user.role}</Badge>
      {user.db_role !== user.role && <span className="hint"> db: {user.db_role}</span>}
    </>,
  },
  { label: 'archived', title: 'posts this user imported', cell: (user) => user.archived },
  { label: 'pushed', title: 'channel pushes of those posts', cell: (user) => user.pushed },
  { label: 'sent', title: 'pushes that already reached Telegram', cell: (user) => user.sent },
  { label: 'last seen', className: 'hint', cell: (user) => formatDateTime(user.last_seen_at) },
  {
    label: 'today (UTC)', className: 'hint',
    title: 'bot quota used today: imports and queueing',
    cell: (user) => user.quota_exempt ? '—' : <>
      {user.import_used}/{user.import_limit} imports · {user.queue_used}/{user.queue_limit} queue
    </>,
  },
  {
    label: 'actions', hideLabel: true, className: 'actions',
    cell: (user) => !user.config_admin && <ActionForm action="/users" className="inline" fields={{ tg_id: user.tg_id }}>
      <button name="role" value="admin" className="small ghost" disabled={user.role === 'admin'}>Make admin</button>
      <button name="role" value="guest" className="small ghost" disabled={user.role === 'guest'}>Guest</button>
      <button name="role" value="banned" className="small danger" disabled={user.role === 'banned'} data-confirm="Ban this user? They lose bot access until you set them back to Guest.">Ban</button>
    </ActionForm>,
  },
]

export function Users({ data }: { data: UsersPage }) {
  return <section className="panel">
    <div className="panel-heading">
      <h2>Bot users</h2>
      <InfoTip label="How bot access works">
        <p>
          Admins come from <code>[access] admins</code> in <code>config.toml</code> (or <code>$NUJIJUSHI_ADMINS</code>)
          and cannot be demoted here. Everyone else is a row in the <code>users</code> table.
        </p>
        <p>Guests only get what the <code>allow_*</code> switches permit — import by default.</p>
        <p><b>today (UTC)</b> counts bot imports and queue actions against the configured daily quotas; admins are exempt.</p>
      </InfoTip>
    </div>
    <DataTable label="Bot users" rows={data.users} columns={columns} rowKey={(user) => user.tg_id}
      empty={<p className="hint">Nobody has messaged the bot yet.</p>} />
  </section>
}
