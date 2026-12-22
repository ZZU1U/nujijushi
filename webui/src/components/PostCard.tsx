import type { Card } from '../api'
import { ApprovalMeter } from './ApprovalMeter'
import { Capsule } from './Capsule'
import { PageLink } from './PageLink'
import { artistPath } from '../routes'
import { Thumbnail } from './Thumbnail'
import { SensitiveThumbnail } from '../admin-ui/SensitiveThumbnail'
import { ClearedArtwork } from './ClearedArtwork'
import { channelPath } from '../routes'

/**
 * One saved-post card in a grid. Selection stays with the caller because the
 * grid owns radio/checkbox mode; the card only renders the pick affordance.
 */
export function PostCard({ card, setup = false, selected = false, select, selectable = true }: {
  card: Card
  setup?: boolean
  selected?: boolean
  select?: () => void
  selectable?: boolean
}) {
  const label = 'Select post #' + card.id
  const inputId = 'post-pick-' + card.id
  return <article data-post-card={card.id} className={'card post' + (card.delivered ? ' pushed' : '')}>
    {selectable && <>
      <input type={setup ? 'radio' : 'checkbox'} id={inputId} className="pick" aria-label={label}
        data-post-pick="" checked={selected} onChange={() => select?.()} />
      <label className="post-pick-area" htmlFor={inputId} aria-hidden="true" />
    </>}
    <div className="thumb">
      {card.thumb
        ? card.nsfw
          ? <SensitiveThumbnail key={card.thumb} hash={card.thumb} postId={card.id} />
          : <Thumbnail hash={card.thumb} alt="" />
        : card.state === 'rejected' && card.media_count === 0
          ? <ClearedArtwork />
          : <span className="noimg">No media</span>}
      {card.media_count > 1 && <span className="count">{card.media_count}</span>}
    </div>
    <div className="post-card-body">
      <div className="post-card-status">
        <span className="post-card-id">Post / #{card.id}</span>
        <Capsule state={card.state} sent={card.delivered > 0} nsfw={card.nsfw} ai={card.ai_generated} />
      </div>
      <h3 className="post-card-title">
        <PageLink href={'/posts/' + card.id} aria-label={'Open post #' + card.id}>
          {card.title || 'Post #' + card.id}
        </PageLink>
      </h3>
      <div className="post-card-byline">
        {card.artist_id ? <PageLink href={artistPath(card.artist_id)}>{card.artist}</PageLink> : card.artist}
        <span>{card.artist ? '· ' : ''}{card.source}</span>
      </div>
      <ApprovalMeter approval={card.approval} compact />
      {card.queue_badges.length > 0 && <div className="post-card-delivery">
        {card.queue_badges.map((badge) => <PageLink key={badge.channel_id}
          className={'post-link badge ' + (badge.class === 'sent' ? 'green' : badge.class === 'unknown' ? 'amber' : '')}
          href={channelPath(badge.channel_id, '/queue')} title={'Open the ' + badge.channel + ' queue'}>
          {badge.label} · {badge.channel}
        </PageLink>)}
      </div>}
      {card.submitter_guest && <span className="hint" title={'submitted through Telegram by ' + card.submitter + ', who is not an admin'}>Via {card.submitter}</span>}
      {card.tags.length > 0 && <div className="post-card-tags">{card.tags.map((tag) => <PageLink key={tag.name} href={tag.url}>#{tag.name}</PageLink>)}</div>}
    </div>
  </article>
}
