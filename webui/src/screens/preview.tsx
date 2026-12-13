import { Fragment } from 'react'
import { ActionForm, TextField, CaptionPreview, text, listKey, PageLink } from '../ui'
import type { PreviewPage } from '../api'
import { formatChannelSlot, formatCountdown } from '../time'
import { useNow } from '../use-now'
import { Thumbnail } from '../components/Thumbnail'
import { SensitiveThumbnail } from '../admin-ui/SensitiveThumbnail'
import { plural } from '../utils'
import { ACTION } from '../labels'
import { PageHeader } from '../components/PageHeader'

export function Preview({ data }: { data: PreviewPage }) {
  const { channel, held, stopped, enable_item, items } = data
  const now = useNow(10_000)
  return <>
    <PageHeader title={'Preview · ' + channel.title}
      description={'Next slots in ' + channel.tz + '.'} />
    <section className="panel">
      <p className="hint"><PageLink href={text("/channels/", channel.id, "/edit")}>Settings</PageLink> · <PageLink href={text("/channels/", channel.id, "/queue")}>{ACTION.viewQueue}</PageLink> · Times in {channel.tz}</p>
      {stopped ? <>
        <p className="hint">Scheduling is off for this channel. These times show when posts could go out after scheduling is enabled.</p>
      </> : null}
      {held ? <>
        <article className="slot">
          <header>
            <span className="badge">Held for review</span>
            <PageLink href={text("/posts/", held.post_id)}>View artwork #{held.post_id}</PageLink>
            <span className="hint">{plural(held.media, 'item')} · {plural(held.messages, 'message')} · {held.reason}</span>
          </header>
          <CaptionPreview caption={held.caption}></CaptionPreview>
        </article>
      </> : null}
      {items.length > 0 ? <>
        {items.map((item, index) => <Fragment key={listKey(item, index)}>
          <article className="slot">
            <header>
              <span className="badge">Slot {item.slot}</span>
              <span className="hint">{formatChannelSlot(item.eta_at, channel.tz, now)} · {formatCountdown(item.eta_at, now)}</span>
              <PageLink href={text("/posts/", item.post_id)}>#{item.post_id}</PageLink>
              <span className="hint">{plural(item.media, 'item')} · {plural(item.messages, 'message')} · {item.reason}</span>
              {item.spoiler ? <><span className="badge">Spoiler</span></> : null}
              {item.nsfw ? <><span className="badge red">NSFW</span></> : null}
            </header>
            {item.thumbs.length > 0 && <div className="preview-media">
              {item.thumbs.map((hash) => item.nsfw
                ? <SensitiveThumbnail key={hash} hash={hash} postId={item.post_id} />
                : <Thumbnail key={hash} hash={hash} alt="" />)}
              {item.media > item.thumbs.length && <span className="hint">+{item.media - item.thumbs.length}</span>}
            </div>}
            <CaptionPreview caption={item.caption}></CaptionPreview>
          </article>
        </Fragment>)}
      </> : <>{!(held) ? <>
        <p className="hint">The queue has no posts eligible for publishing.</p>
      </> : null}</>}
      {enable_item ? <>
        <ActionForm action={text("/channels/", channel.id, "/preview")}>
          <TextField type="hidden" name="queue_id" value={enable_item.queue_id} />
          <TextField type="hidden" name="post_id" value={enable_item.post_id} />
          <TextField type="hidden" name="target" value={channel.tg_id} />
          <TextField type="hidden" name="held" value={(held ? "true" : "false")} />
          <p className="hint">Confirming allows scheduled publishing for {channel.title}.
            If the scheduler is running, queued posts can go out as soon as a slot is due.</p>
          <button type="submit">{(stopped ? "Confirm preview and enable scheduling" : "Confirm preview and release post")}</button>
        </ActionForm>
      </> : <>{Boolean((held && !(held.allowed))) ? <>
        <p className="hint">This post cannot be released. Review the post or remove it from the <PageLink href={text("/channels/", channel.id, "/queue")}>queue</PageLink>.</p>
      </> : null}</>}
    </section>
  </>
}
