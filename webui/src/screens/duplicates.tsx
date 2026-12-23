import { Fragment } from 'react'
import { ActionForm, TextField, text, listKey, externalUrl, useActions, PageLink } from '../ui'
import type { DuplicatesPage, DuplicatePost, DuplicateImage, RecurringRule } from '../api'
import { Thumbnail } from '../components/Thumbnail'
import { Pager } from '../components/Pager'
import { StatusBadge } from '../components/StatusBadge'
import { PageHeader } from '../components/PageHeader'
import { postStateLabel, sentence } from '../labels'

function details(post: DuplicatePost, label: string) {
  return <>
    <div>
      <p className="hint duplicate-side-label">{label}</p>
      <h2><PageLink href={text("/posts/", post.id)}>#{post.id}{post.title ? <> · {post.title}</> : null}</PageLink></h2>
      <p>{post.artist} · {post.url ? <><a href={externalUrl(post.url)} target="_blank" rel="noopener noreferrer">{post.source}</a></> : <>{post.source}</>}</p>
      <p><StatusBadge state={post.state} />
        {post.queues.length ? post.queues.map((queue, index) => <Fragment key={listKey(queue, index)}><PageLink className="badge" href={text("/channels/", queue.channel_id, "/queue")}>{queue.alias} · {sentence(queue.state)}</PageLink></Fragment>) : <><span className="hint">No queue or delivery history</span></>}
      </p>
    </div>
  </>
}

function thumbnail(item: DuplicateImage, post_id: number) {
  return <>
    <figure>
      {item.thumb ? <>
        <PageLink href={text("/posts/", post_id)}><Thumbnail hash={item.hash} alt={text("Matched image ", item.position)} /></PageLink>
      </> : <>
        <PageLink href={text("/posts/", post_id)}>Open post #{post_id}</PageLink>
      </>}
      <figcaption className="hint">Post #{post_id} · image {item.position}</figcaption>
      <ActionForm action="/recurring" fields={{ post_id, blob_hash: item.hash }}>
        <button type="submit" className="small ghost">Always ignore this exact image</button>
      </ActionForm>
    </figure>
  </>
}

function RecurringRules({ rules }: { rules: RecurringRule[] }) {
  return <section className="panel">
    <h2>Recurring media</h2>
    <p className="hint">Exact images an artist reuses. They are hidden from outgoing copies in that artist's posts and ignored in duplicate review.</p>
    {rules.length === 0
      ? <p className="hint">No recurring-media rules yet. Use <strong>Always ignore this exact image</strong> on a match, or the post gallery, to add one.</p>
      : <ul className="recurring-media">
        {rules.map((rule) => <li key={rule.blob_hash + ':' + rule.author_id}>
          {rule.thumb
            ? <Thumbnail hash={rule.blob_hash} alt="" />
            : <span className="hint recurring-thumb-missing" aria-hidden="true">No thumbnail</span>}
          <span>{rule.author_name || 'Unknown artist'}</span>
          <code className="hint" title={rule.blob_hash}>{rule.blob_hash.slice(0, 12)}…</code>
          <ActionForm action="/recurring" method="DELETE" fields={{ blob_hash: rule.blob_hash, author_id: rule.author_id }}>
            <button type="submit" className="small ghost">Remove rule</button>
          </ActionForm>
        </li>)}
      </ul>}
  </section>
}

export function Duplicates({ data }: { data: DuplicatesPage }) {
  const { pairs, previous, next, pending, failed, recurring } = data
  const { refresh } = useActions()
  return <>
    <PageHeader title="Duplicate artwork"
      description="Exact and visually similar artwork; review each pair before deleting."
      actions={<div className="post-buttons">
        <button type="button" className="small ghost" onClick={refresh}>Refresh matches</button>
        {failed > 0 && <ActionForm action="/duplicates/retry">
          <button type="submit" className="small ghost">Retry failed checks</button>
        </ActionForm>}
      </div>} />
    <section className="panel">
      <p className="hint" role="status">Visual checks · {pending} pending · {failed} failed{data.indexing ? ' · indexing now' : ''}</p>
      {failed > 0 && <p className="duplicate-warning" role="alert">
        <strong>Visual checks are incomplete.</strong> {failed} failed. Exact file matches are complete,
        but similar-artwork matches may be missing. Use Retry failed checks above.
      </p>}
      {pairs.length === 0 ? <p className="hint">
        {failed > 0 ? 'No duplicate pairs were found among the completed checks yet.' : 'No duplicate pairs right now.'}
      </p> : null}
      {pairs.map((pair, index, all) => <Fragment key={pair.left.id + ":" + pair.right.id}>
        <article className="panel inset">
          <div className="duplicate-columns">{details(pair.left, 'Post A')}{details(pair.right, 'Post B')}</div>
          {pair.matches.map((match, index) => <Fragment key={listKey(match, index)}>
            <p className="hint">{(match.exact ? "Exact file" : "Visually similar")}</p>
            <div className="duplicate-columns">
              {thumbnail(match.left, pair.left.id)}
              {thumbnail(match.right, pair.right.id)}
            </div>
          </Fragment>)}
          <ActionForm action="/duplicates/dismiss">
            <TextField type="hidden" name="left" value={pair.left.id} />
            <TextField type="hidden" name="right" value={pair.right.id} />
            <button className="ghost" type="submit">Dismiss pair</button>
            <p className="hint">Dismiss hides this pair from the inbox and keeps both posts. Matching
              artwork still counts toward artist-merge suggestions; mark the artists Not similar in
              Similar artists to rule out a merge.</p>
          </ActionForm>
        </article>
      </Fragment>)}
      <Pager previous={previous} next={next} href={(page) => text("/duplicates?page=", page)} />
    </section>
    <RecurringRules rules={recurring} />
  </>
}
