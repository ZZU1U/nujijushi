import { useState } from 'react'
import { api, friendly, type Media, type PostDeletePage, type PostDetailPage } from '../../api'
import { AiGeneratedBadge, AiGeneratedControls } from '../../components/AiGenerated'
import { ApprovalSignal } from '../../components/ApprovalMeter'
import { ArtistTags } from '../../components/ArtistTags'
import { Badge } from '../../components/Badge'
import { ClearedArtwork } from '../../components/ClearedArtwork'
import { StatusBadge } from '../../components/StatusBadge'
import { CaptionPreview } from '../../components/CaptionPreview'
import { ChannelSelect } from '../../components/ChannelSelect'
import { MoreLikeThis } from '../../components/MoreLikeThis'
import { PostSource } from '../../components/PostSource'
import { RatingSuggestion } from '../../components/RatingSuggestion'
import { ActionForm } from '../../ui'
import { capitalize } from '../../utils'
import { ACTION, nsfwOverrideLabel, postStateLabel, ratingLabel } from '../../labels'
import { formatCountdown } from '../../time'
import { useNow } from '../../use-now'
import { plural } from '../../utils'
import { useThumbnailsOnly } from '../../preferences'
import { mediaUrl } from '../auth'
import { AppLink, AppMedia, ConfirmSubmit, Empty, FilterChip } from '../components'
import { PostCard } from './posts'

export function PostDetail({ data }: { data: PostDetailPage; reload: (quiet?: boolean) => Promise<PostDetailPage | undefined> }) {
  const { post, media, channels, captions, queues } = data
  const now = useNow(10_000)
  const [thumbnailsOnly, setThumbnailsOnly] = useThumbnailsOnly()
  return <div className="app-stack">
    <AppLink to="/posts" className="app-back-link">← Posts</AppLink>
    <header className="app-post-heading">
      <p className="app-kicker">Saved post</p>
      <h1>{post.title || 'Post #' + post.id}</h1>
      <div className="app-row">
        <StatusBadge state={post.state} />
        {post.nsfw && <Badge tone="red">NSFW</Badge>}
        {post.ai_generated && <AiGeneratedBadge />}
        <Badge>{ratingLabel(post.rating)}</Badge>
        <span className="hint">#{post.id} · {post.source}</span>
      </div>
      <PostSource post={post} mobile />
      <ApprovalSignal approval={data.approval} />
      {data.guest_review && <p className="hint">Submitted through Telegram by a guest; review before queuing.</p>}
    </header>

    <section className="app-panel">
      <div className="app-panel-heading">
        <h2>Artwork <span className="hint">{data.media_total}</span></h2>
        <FilterChip active={thumbnailsOnly} onClick={() => setThumbnailsOnly(!thumbnailsOnly)}>
          thumbnails only
        </FilterChip>
      </div>
      {media.length === 0
        ? post.state === 'rejected'
          ? <ClearedArtwork detail />
          : <Empty>No media archived for this post.</Empty>
        : <div className="app-media-strip">
        {media.map((item, index) => <MediaTile key={item.id} item={item} index={index}
          postId={post.id} sensitive={post.nsfw} thumbnailsOnly={thumbnailsOnly} />)}
      </div>}
    </section>

    <section className="app-panel">
      <h2>Queue</h2>
      {data.outgoing_count === 0
        ? <p className="hint">No outgoing media yet.</p>
        : channels.length === 0
          ? <p className="hint">Add a channel in the admin UI first.</p>
          : <ActionForm action={'/posts/' + post.id + '/queue'} className="app-form">
            <label>Channel
              <ChannelSelect channels={channels} defaultValue={data.default_channel ?? ''} name="channel" required />
            </label>
            <button type="submit">{data.guest_review && post.state === 'new' ? 'Approve and queue' : ACTION.addToQueue}</button>
          </ActionForm>}
      {queues.length === 0 ? <p className="hint">Not queued anywhere.</p> : <div className="app-list">
        {queues.map((queue) => {
          const name = queue.alias || queue.channel
          return <div key={queue.channel_id} className="app-delivery">
            <div className="app-row">
              <Badge tone={queue.state === 'sent' ? 'green' : queue.state === 'unknown' || queue.state === 'failed' ? 'red' : 'accent'}>
                {queue.state_label}
              </Badge>
              <AppLink className="app-delivery-channel" to={'/queue/' + queue.channel_id}
                title={'Open the ' + name + ' queue'}
                aria-label={queue.state_label + ' · ' + name + ' — open queue'}>{name}</AppLink>
              {queue.eta_at && <span className="hint">{formatCountdown(queue.eta_at, now)}</span>}
            </div>
            {queue.url && <a href={queue.url} target="_blank" rel="noopener noreferrer" className="hint"
              title={'Open the Telegram message in ' + name}>Open message ↗</a>}
          </div>
        })}
      </div>}
    </section>

    {data.duplicates.length > 0 && <section className="app-panel" aria-labelledby="app-post-duplicates">
      <h2 id="app-post-duplicates">Possible duplicates</h2>
      <div className="app-list">
        {data.duplicates.map((duplicate) => <AppLink key={duplicate.id}
          className="app-duplicate" to={'/posts/' + duplicate.id}
          aria-label={'Open matching post #' + duplicate.id}>
          <div className="app-row">
            <strong>Post #{duplicate.id}</strong>
            <StatusBadge state={duplicate.state} />
          </div>
          {duplicate.title && <span>{duplicate.title}</span>}
          <span className="hint">{duplicate.artist} · {duplicate.exact ? 'Exact file' : 'Visually similar'}{duplicate.matches > 1 ? ` · ${duplicate.matches} matching pairs` : ''}</span>
        </AppLink>)}
      </div>
      <p className="hint">Review duplicate pairs in the desktop Duplicate artwork screen.</p>
    </section>}

    <section className="app-panel">
      <h2>Details</h2>
      <ActionForm action={'/posts/' + post.id} className="app-form" dirtyGuard>
        <label>Title<input name="title" defaultValue={post.title ?? ''} /></label>
        <label>Description<textarea name="description" rows={4} defaultValue={post.description ?? ''} /></label>
        <div className="app-form-grid">
          <label>Rating
            <select name="rating" defaultValue={post.rating}>
              {data.ratings.map((rating) => <option key={rating} value={rating}>{rating}</option>)}
            </select>
          </label>
          <label>NSFW
            <select name="nsfw" defaultValue={post.nsfw_override || 'auto'}>
              <option value="auto">{nsfwOverrideLabel('auto')}</option>
              <option value="yes">{nsfwOverrideLabel('yes')}</option>
              <option value="no">{nsfwOverrideLabel('no')}</option>
            </select>
          </label>
        </div>
        <label>Tags<input name="tags" defaultValue={post.manual_tags} placeholder="tag1, tag2" autoComplete="off" /></label>
        <label>Notes<textarea name="notes" rows={2} defaultValue={post.notes ?? ''} /></label>
        <button type="submit">Save changes</button>
      </ActionForm>
    </section>

    <RatingSuggestion data={data} mobile />

    <section className="app-panel" aria-label="AI and artist tags">
      <h2>AI and artist tags</h2>
      <AiGeneratedControls postId={post.id} marked={post.ai_generated} />
      <ArtistTags post={post} />
    </section>

    <section className="app-panel">
      <h2>Review</h2>
      <div className="app-review">
        {data.states.filter((state) => state !== 'new').map((state) =>
          <ActionForm key={state} action={'/posts/' + post.id} className="app-inline-form" fields={{ state }}>
            <button type="submit" className={state === 'rejected' ? 'danger' : state === 'approved' ? '' : 'ghost'}>
              {state === 'approved' ? 'Approve' : state === 'rejected' ? 'Reject' : capitalize(state)}
            </button>
          </ActionForm>)}
      </div>
      <p className="hint">A queued item still follows the channel schedule; publish it immediately from the queue.</p>
    </section>

    <MoreLikeThis postId={post.id} enabled={Boolean(data.embeddings_enabled)} mobile
      renderCards={(cards) => <div className="app-posts">
        {cards.map((card) => <PostCard key={card.id} card={card} selecting={false} selected={false}
          onToggle={() => {}} onLongPress={() => {}} />)}
      </div>} />

    <section className="app-panel">
      <h2>Captions</h2>
      {captions.length === 0 ? <p className="hint">Add a channel to preview captions.</p> : captions.map((caption) => <details key={caption.tg_id} className="app-caption">
        <summary>
          <span>{caption.channel}</span>
          <Badge tone={caption.allowed ? 'green' : 'red'}>{caption.allowed ? 'Sendable' : 'Vetoed'}</Badge>
          {caption.spoiler && <Badge>Spoiler</Badge>}
          {caption.truncated && <Badge tone="amber">Truncated</Badge>}
        </summary>
        <CaptionPreview caption={caption.caption} />
        <p className="hint">{caption.length} chars · {plural(caption.messages, 'message')} · {caption.verdict}{caption.truncated ? ' · truncated' : ''}</p>
      </details>)}
    </section>

    <DeletePost id={post.id} />
  </div>
}

/**
 * One artwork tile in the detail strip. A sensitive post keeps every tile
 * behind a consent cover: while covered only the blurred thumbnail renders,
 * and the full-size file or video element loads after the viewer presses
 * Show. The reveal lives here so a quiet reload does not re-cover a tile.
 */
function MediaTile({ item, index, postId, sensitive, thumbnailsOnly }: {
  item: Media
  index: number
  postId: number
  sensitive: boolean
  thumbnailsOnly: boolean
}) {
  const [shown, setShown] = useState(false)
  const previewOnly = thumbnailsOnly || item.remote_only
  const inlineVideo = item.is_video && !previewOnly
  const covered = sensitive && !shown
  const preview = covered
    ? <img className="app-media" alt=""
        src={item.thumb ? mediaUrl('thumb', item.thumb) : mediaUrl('media', item.hash)}
        loading="lazy" decoding="async" draggable={false} />
    : <AppMedia hash={item.hash} thumb={item.thumb} video={item.is_video} thumbnailsOnly={previewOnly} />
  return <div className="app-media-item" data-hidden={item.hidden || undefined}>
    {!covered && !inlineVideo && item.can_open_full_size
      ? <a href={mediaUrl('media', item.hash)} target="_blank" rel="noopener noreferrer" draggable={false}
          aria-label={`Open ${item.is_video ? 'video' : 'image'} ${index + 1} at full size`}>{preview}</a>
      : covered
        ? <div className="app-media-sensitive" data-covered>
            {preview}
            <button type="button" className="small app-media-sensitive-toggle"
              aria-label={`Show NSFW ${item.is_video ? 'video' : 'image'} for post #${postId}`}
              onClick={() => setShown(true)}>Show</button>
          </div>
        : preview}
    {(inlineVideo || item.remote_only || item.hidden) && <div className="app-media-badges">
      {inlineVideo && <Badge>Video</Badge>}
      {item.remote_only && <Badge>Remote only</Badge>}
      {item.hidden && <Badge tone="amber">Hidden from outgoing copies</Badge>}
    </div>}
  </div>
}

function DeletePost({ id }: { id: number }) {
  const [page, setPage] = useState<PostDeletePage>()
  const [error, setError] = useState('')
  if (!page) {
    return <section className="app-panel app-danger-zone">
      <h2>Danger zone</h2>
      {error && <p className="action-error" role="alert">{error}</p>}
      <button type="button" className="danger" onClick={() => {
        api<PostDeletePage>('/posts/' + id + '/delete').then(setPage).catch((next) => setError(friendly(next)))
      }}>Delete post…</button>
    </section>
  }
  return <section className="app-panel app-danger-zone">
    <h2>Delete post</h2>
    {page.sending
      ? <p className="action-error">This post is being sent right now. Try again after the send settles.</p>
      : <p className="hint">Delete “{page.title || 'post #' + id}” and its archived media? This cannot be undone.</p>}
    <ActionForm action={'/posts/' + id + '/delete'} fields={{ imported_at: page.imported_at }} className="app-form-actions">
      <ConfirmSubmit label={page.sending ? 'Sending…' : 'Delete post'} confirmLabel="Delete permanently" className="danger" />
    </ActionForm>
    <button type="button" className="ghost" onClick={() => setPage(undefined)}>Cancel</button>
  </section>
}
