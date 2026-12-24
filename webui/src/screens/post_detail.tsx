import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { ActionForm, CaptionPreview, PageLink, useCan } from '../ui'
import { AiGeneratedBadge } from '../components/AiGenerated'
import { ApprovalSignal } from '../components/ApprovalMeter'
import { Badge } from '../components/Badge'
import { ChannelSelect } from '../components/ChannelSelect'
import { CopyCaption } from '../components/CopyCaption'
import { MoreLikeThis } from '../components/MoreLikeThis'
import { PostCard } from '../components/PostCard'
import { PostSource } from '../components/PostSource'
import { RatingSuggestion } from '../components/RatingSuggestion'
import { StatusBadge } from '../components/StatusBadge'
import type { PostDelivery, PostDetailPage } from '../api'
import { formatChannelSlot, formatCountdown } from '../time'
import { useNow } from '../use-now'
import { ACTION, postStateLabel, ratingLabel } from '../labels'
import { channelPath } from '../routes'
import { plural } from '../utils'
import { PostGallery } from './post_gallery'
import { PostTags } from './post_tags'
import { usePostAutosave, type PostAutosave } from './post_autosave'

const WIDE_GALLERY_MIN_ITEMS = 9

export function PostDetail({ data, reload }: { data: PostDetailPage; reload: (quiet?: boolean) => Promise<PostDetailPage | undefined> }) {
  const { post, outgoing_count, captions, default_channel, channels } = data
  const canCurate = useCan('curate')
  const now = useNow(10_000)
  const editor = usePostAutosave(data, reload)
  const wideGallery = data.media.length >= WIDE_GALLERY_MIN_ITEMS
  const detail = useRef<HTMLDivElement>(null)
  const sidebar = useRef<HTMLElement>(null)

  useLayoutEffect(() => {
    const area = detail.current
    const panel = sidebar.current
    if (!wideGallery || !area || !panel) return
    // A float reserves the editor's actual space without moving it ahead of the
    // artwork in DOM order. When tags or previews expand, later rows flow around it.
    const measure = () => area.style.setProperty('--post-editor-height', `${Math.ceil(panel.getBoundingClientRect().height)}px`)
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(panel)
    return () => observer.disconnect()
  }, [wideGallery])

  useEffect(() => {
    if (data.open_section !== 'tags') return
    const frame = requestAnimationFrame(() => {
      document.getElementById('post-tags')?.scrollIntoView({ block: 'start' })
    })
    return () => cancelAnimationFrame(frame)
  }, [data.open_section])
  const endpoint = '/posts/' + post.id
  return <>
    <header className="post-heading">
      <div>
        <PageLink href="/posts" className="hint" data-return-to-posts="">← Posts</PageLink>
        <h1>{post.title || 'Post #' + post.id}</h1>
        <div className="post-heading-meta">
          <span className="hint">#{post.id} · {post.source} / {post.source_id}</span>
          {post.ai_generated && <AiGeneratedBadge />}
        </div>
        <PostSource post={post} />
        <ApprovalSignal approval={data.approval} />
        <DeliverySummary queues={data.queues} />
      </div>
      <div className="post-heading-actions">
        <span className="hint" role="status">{editor.failure ? '' : editor.status}</span>
        <PostStateControl data={data} editor={editor} canCurate={canCurate} />
        {canCurate && <PageLink className="button small ghost post-delete-link" href={endpoint + '/delete'}>Delete post…</PageLink>}
      </div>
    </header>
    {editor.failure && <div className="post-save-error" role="alert">
      <span>{editor.failure}</span>
      <button type="button" className="small ghost" onClick={editor.retry}>Retry</button>
      {!editor.failedAfterSave && <button type="button" className="small ghost" onClick={editor.discard}>Discard pending edits</button>}
    </div>}
    {editor.orderWarning && <p className="post-save-error" role="alert">{editor.orderWarning}</p>}

    <div className={wideGallery ? 'detail detail-wide-gallery' : 'detail'} ref={detail}>
      <div><PostGallery data={data} editor={editor} wide={wideGallery} /></div>
      <aside ref={sidebar}>
        <DeliveryPanel queues={data.queues} now={now} />
        {channels.length > 0 && <section className="panel">
          <h2>Add to queue</h2>
          <ActionForm action={endpoint + '/queue'} className="post-buttons" beforeSubmit={editor.flush}>
            <label>Channel
              <ChannelSelect channels={channels} defaultValue={default_channel ?? ''} name="channel" aria-label="Channel" required />
            </label>
            <button type="submit" className="queue-add" disabled={!outgoing_count}>
              {data.guest_review && editor.field('state') === 'new' ? 'Approve and queue' : ACTION.addToQueue}
            </button>
          </ActionForm>
        </section>}
        <PostFields data={data} editor={editor} />
        <PostTags data={data} editor={editor} />
        <section className="panel post-captions">
          <h2>Caption previews</h2>
          {captions.length ? captions.map((caption, index) => <details key={caption.tg_id} className="caption-box" open={index === 0}>
            <summary>
              {caption.channel}
              <Badge tone={caption.allowed ? 'green' : 'red'}>{caption.allowed ? 'Sendable' : 'Vetoed'}</Badge>
              {caption.spoiler && <Badge>Spoiler</Badge>}
              {caption.truncated && <Badge tone="amber">Truncated</Badge>}
              {caption.eta_at && <span className="badge accent" title={caption.tz}>Est. {formatChannelSlot(caption.eta_at, caption.tz, now)} · {formatCountdown(caption.eta_at, now)}</span>}
            </summary>
            <CaptionPreview caption={caption.caption} />
            <div className="caption-actions">
              <p className="hint">{caption.length} chars · {plural(caption.messages, 'message')} · {caption.verdict}</p>
              <CopyCaption caption={caption.caption} />
            </div>
          </details>) : <p className="hint"><PageLink href="/channels#add-channel">Add a channel</PageLink> to preview a caption.</p>}
        </section>
      </aside>
    </div>
    {data.duplicates.length > 0 && <section className="panel post-duplicates"
      aria-labelledby="post-duplicates-title">
      <h2 id="post-duplicates-title">Possible duplicates</h2>
      <p className="hint">Matching artwork also appears in these posts. Open one to compare or curate it;
        dismiss pairs in <PageLink href="/duplicates">Duplicate artwork</PageLink>.</p>
      <ul className="post-duplicate-list">
        {data.duplicates.map((duplicate) => <li key={duplicate.id}>
          <div className="post-duplicate-main">
            <PageLink href={'/posts/' + duplicate.id}>
              <strong>Post #{duplicate.id}</strong>{duplicate.title ? ' · ' + duplicate.title : ''}
            </PageLink>
            <span className="hint">{duplicate.artist} · {duplicate.exact ? 'Exact file' : 'Visually similar'}{duplicate.matches > 1 ? ` · ${duplicate.matches} matching pairs` : ''}</span>
          </div>
          <StatusBadge state={duplicate.state} />
          <PageLink className="button small ghost" href={'/posts/' + duplicate.id}
            aria-label={'Open matching post #' + duplicate.id}>Open</PageLink>
        </li>)}
      </ul>
    </section>}
    <MoreLikeThis postId={post.id} enabled={Boolean(data.embeddings_enabled)}
      renderCards={(cards) => <div className="grid more-like-grid">
        {cards.map((card) => <PostCard key={card.id} card={card} selectable={false} />)}
      </div>} />
  </>
}

function deliveryTone(state: string) {
  if (state === 'sent') return 'green'
  if (state === 'unknown' || state === 'failed') return 'red'
  if (state === 'queued' || state === 'held' || state === 'sending') return 'accent'
  return ''
}

function DeliverySummary({ queues }: { queues: PostDelivery[] }) {
  if (!queues.length) return <span className="hint">Not queued</span>
  const unconfirmed = queues.filter((queue) => queue.state === 'unknown').length
  return <a className="hint" href="#post-delivery">
    {queues.length} {queues.length === 1 ? 'channel' : 'channels'}
    {unconfirmed > 0 && ' · ' + unconfirmed + ' unconfirmed'} · Delivery details
  </a>
}

function DeliveryPanel({ queues, now }: { queues: PostDelivery[]; now: Date }) {
  return <section className="panel post-delivery" id="post-delivery">
    <h2>Delivery</h2>
    {queues.length === 0
      ? <p className="hint">Not queued anywhere yet.</p>
      : <ul className="delivery-list">
        {queues.map((queue) => {
          const name = queue.alias || queue.channel
          const queueHref = channelPath(queue.channel_id, '/queue')
          return <li key={queue.channel_id}>
            <span className={'badge ' + deliveryTone(queue.state)}>{queue.state_label}</span>
            <PageLink className="delivery-channel" href={queueHref}
              title={'Open the ' + name + ' queue'}
              aria-label={'Open the ' + name + ' queue'}>{name}</PageLink>
            {queue.eta_at && <span className="hint" title={queue.tz}>Est. {formatChannelSlot(queue.eta_at, queue.tz, now)} · {formatCountdown(queue.eta_at, now)}</span>}
            {queue.state === 'unknown' && <PageLink className="hint" href={queueHref}
              aria-label={'Resolve the unconfirmed delivery in ' + name}>Resolve</PageLink>}
            {queue.url && <a className="hint" href={queue.url} target="_blank" rel="noopener noreferrer"
              title={'Open the Telegram message in ' + name}>Open message ↗</a>}
          </li>
        })}
      </ul>}
  </section>
}

function PostFields({ data, editor }: { data: PostDetailPage; editor: PostAutosave }) {
  const { ratings } = data
  const canCurate = useCan('curate')
  return <section className="panel post-fields">
    <h2>Post details</h2>
    <label>Title
      <input name="title" value={editor.field('title')} disabled={!canCurate}
        onChange={(event) => editor.changeField('title', event.target.value)} onBlur={editor.flush} />
    </label>
    <label>Description
      <textarea name="description" rows={5} value={editor.field('description')} disabled={!canCurate}
        onChange={(event) => editor.changeField('description', event.target.value)} onBlur={editor.flush} />
    </label>
    <div className="post-review-fields">
      <label>Rating
        <select name="rating" value={editor.field('rating')} disabled={!canCurate}
          onChange={(event) => editor.changeField('rating', event.target.value, true)}>
          {ratings.map((rating) => <option value={rating} key={rating}>{ratingLabel(rating)}</option>)}
        </select>
      </label>
      <label>Sensitivity
        <select name="nsfw" value={editor.field('nsfw')} disabled={!canCurate}
          onChange={(event) => editor.changeField('nsfw', event.target.value, true)}>
          <option value="auto">Automatic</option>
          <option value="yes">Force NSFW</option>
          <option value="no">Force SFW</option>
        </select>
      </label>
    </div>
    {canCurate && <RatingSuggestion data={data} beforeSubmit={editor.flush} />}
    <label>Notes
      <input name="notes" value={editor.field('notes')} disabled={!canCurate}
        onChange={(event) => editor.changeField('notes', event.target.value)} onBlur={editor.flush} />
    </label>
  </section>
}

function PostStateControl({ data, editor, canCurate }: {
  data: PostDetailPage; editor: PostAutosave; canCurate: boolean
}) {
  const menu = useRef<HTMLDetailsElement>(null)
  const [reviewing, setReviewing] = useState(false)
  const current = editor.field('state')
  const options = data.guest_review ? data.states.filter((state) => state === 'archived') : data.states

  function close() {
    if (!menu.current) return
    menu.current.open = false
    menu.current.querySelector('summary')?.focus()
  }

  if (!canCurate) {
    return <span className={'badge post-state-toggle state-' + current}
      aria-label={'Post state: ' + postStateLabel(current)}>
      <span>State</span><strong>{postStateLabel(current)}</strong>
    </span>
  }

  // Approve and Reject are the curation decision, so they stay visible in
  // the heading instead of hiding inside the state menu, which keeps the
  // rarer states (and the guest-review points field) one click further.
  const quick = (['approved', 'rejected'] as const)
    .filter((state) => options.includes(state) && state !== current)

  return <>
    {quick.map((state) => <button key={state} type="button"
      className={'small' + (state === 'rejected' ? ' danger' : '')}
      disabled={reviewing}
      onClick={() => { editor.changeField('state', state, true); close() }}>
      {state === 'approved' ? 'Approve' : 'Reject'}
    </button>)}
    <details ref={menu} className="post-state-menu" onKeyDown={(event) => {
      if (event.key === 'Escape' && menu.current?.open) close()
    }}>
    <summary className={'badge post-state-toggle state-' + current} aria-label={'Post state: ' + postStateLabel(current)}>
      <span>State</span><strong>{postStateLabel(current)}</strong>
    </summary>
    <div className="post-state-options">
      {data.guest_review && <GuestReview postId={data.post.id} flush={editor.flush} onSaved={close}
        busy={reviewing} onBusyChange={setReviewing} />}
      {options.map((state) => <button key={state} type="button" className="small ghost" disabled={state === current || reviewing}
        onClick={() => { editor.changeField('state', state, true); close() }}>{postStateLabel(state)}</button>)}
    </div>
  </details>
  </>
}

function GuestReview({ postId, flush, onSaved, busy, onBusyChange }: {
  postId: number; flush: () => Promise<boolean>; onSaved: () => void; busy: boolean; onBusyChange: (busy: boolean) => void
}) {
  const [points, setPoints] = useState('')
  const endpoint = '/posts/' + postId
  return <fieldset className="guest-review" disabled={busy}>
    <legend>Guest submission</legend>
    <label>Approval points <span className="hint">(optional)</span>
      <input type="number" min="5" max="20" step="1" placeholder="10" form="approve-guest"
        value={points} onChange={(event) => setPoints(event.target.value)} />
    </label>
    <div className="post-buttons">
      <ActionForm id="approve-guest" action={endpoint} fields={{ state: 'approved', approval_points: points }}
        onSaved={() => { setPoints(''); onSaved() }} beforeSubmit={flush} onBusyChange={onBusyChange} feedback="inline">
        <button type="submit" className="small">Approve</button>
      </ActionForm>
      <ActionForm action={endpoint} fields={{ state: 'rejected' }} onSaved={onSaved} beforeSubmit={flush} onBusyChange={onBusyChange} feedback="inline">
        <button type="submit" className="small ghost">Reject</button>
      </ActionForm>
    </div>
  </fieldset>
}
