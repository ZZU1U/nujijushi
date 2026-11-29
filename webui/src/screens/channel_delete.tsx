import { ActionForm, PageLink, text } from '../ui'
import { plural } from '../utils'
import type { ChannelDeletePage } from '../api'

export function ChannelDelete({ data }: { data: ChannelDeletePage }) {
  const { id, title, alias, tg_id, queued, sends, sending } = data
  return <section className="panel confirm-post-delete">
    <h1>Remove channel {title}?</h1>
    <p><code>{alias}</code> · {tg_id}</p>
    <p>
      This permanently removes the channel link, its {plural(queued, 'queue entry', 'queue entries')} and
      its {plural(sends, 'send record')}. Archived posts and media stay in the archive. This cannot be undone.
    </p>
    {sending ? <>
      <p className="hint">A post is being sent to this channel. Wait for the send to finish, then refresh this page.</p>
      <PageLink className="button ghost" href={text('/channels/', id, '/edit')}>Back to channel</PageLink>
    </> : <>
      <ActionForm action={text('/channels/', id, '/delete')} className="post-buttons">
        <PageLink className="button ghost" href={text('/channels/', id, '/edit')}>Cancel</PageLink>
        <button className="danger" type="submit">Remove channel</button>
      </ActionForm>
    </>}
  </section>
}
