import type { Card } from '../api'
import { AiGeneratedBadge } from './AiGenerated'
import { Badge } from './Badge'
import { PageLink } from './PageLink'
import { StatusBadge } from './StatusBadge'
import { Thumbnail } from './Thumbnail'
import { SensitiveThumbnail } from '../admin-ui/SensitiveThumbnail'
import { channelPath } from '../routes'
import { formatShortDateTime } from '../time'
import { ratingLabel } from '../labels'

/**
 * One saved-post card in a grid. Selection stays with the caller because the
 * grid owns radio/checkbox mode; the card only renders the pick affordance.
 */
export function PostCard({ card, setup, selected, select }: {
  card: Card
  setup: boolean
  selected: boolean
  select: () => void
}) {
  const label = 'Select post #' + card.id
  const inputId = 'post-pick-' + card.id
  return <article data-post-card={card.id} className={'card post' + (card.delivered ? ' pushed' : '')}>
    <input type={setup ? 'radio' : 'checkbox'} id={inputId} className="pick" aria-label={label}
      data-post-pick="" checked={selected} onChange={select} />
    <label className="post-pick-area" htmlFor={inputId} aria-hidden="true" />
    <div className="thumb">
      {card.thumb
        ? card.nsfw
          ? <SensitiveThumbnail key={card.thumb} hash={card.thumb} postId={card.id} />
          : <Thumbnail hash={card.thumb} alt="" />
        : <span className="noimg">No media</span>}
      {card.media_count > 1 && <span className="count">{card.media_count}</span>}
      {card.nsfw && <Badge tone="red" className="corner">NSFW</Badge>}
      {card.ai_generated && <AiGeneratedBadge className="ai-corner" />}
    </div>
    <div className="meta">
      <div className="row">
        <PageLink className="post-link" href={'/posts/' + card.id} aria-label={'Open post #' + card.id}>#{card.id}</PageLink>
        <StatusBadge state={card.state} />
        {card.queue_badges.map((badge) => <PageLink key={badge.channel_id}
          className={'post-link badge ' + (badge.class === 'sent' ? 'green' : badge.class === 'unknown' ? 'amber' : '')}
          href={channelPath(badge.channel_id, '/queue')} title={'Open the ' + badge.channel + ' queue'}>
          {badge.label} · {badge.channel}
        </PageLink>)}
        <Badge>{ratingLabel(card.rating)}</Badge>
        {card.submitter_guest && <span className="badge amber" title={'submitted through Telegram by ' + card.submitter + ', who is not an admin'}>Via {card.submitter}</span>}
      </div>
      <div className="hint">{card.artist}</div>
      <div className="snippet">{card.snippet}</div>
      {card.tags.length > 0 && <div className="post-card-tags">{card.tags.map((tag) => <PageLink key={tag.name} href={tag.url}>#{tag.name}</PageLink>)}</div>}
      <div className="hint">{card.source} · {formatShortDateTime(card.imported_at)}</div>
    </div>
  </article>
}
