import { Fragment } from 'react'
import { ActionForm, TextField, text, listKey, externalUrl, useActions, PageLink } from '../ui'
import type { DuplicatesPage, DuplicatePost, DuplicateImage } from '../api'
import { Thumbnail } from '../components/Thumbnail'
import { postStateLabel, sentence } from '../labels'

function details(post: DuplicatePost) {
  return <>
    <div>
      <h3><PageLink href={text("/posts/", post.id)}>#{post.id}{post.title ? <> · {post.title}</> : null}</PageLink></h3>
      <p>{post.artist} · {post.url ? <><a href={externalUrl(post.url)} target="_blank" rel="noopener noreferrer">{post.source}</a></> : <>{post.source}</>}</p>
      <p><span className="badge">{postStateLabel(post.state)}</span>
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
    </figure>
  </>
}

export function Duplicates({ data }: { data: DuplicatesPage }) {
  const { pairs, previous, next, pending, failed } = data
  const { refresh } = useActions()
  return <>
    <section className="panel">
      <h1>Duplicate artwork</h1>
      <div className="post-buttons">
        <p className="hint" role="status">Visual checks · {pending} pending · {failed} failed{data.indexing ? ' · indexing now' : ''}</p>
        <button type="button" className="small ghost" onClick={refresh}>Refresh matches</button>
        {failed > 0 && <ActionForm action="/duplicates/retry">
          <button type="submit" className="small ghost">Retry failed checks</button>
        </ActionForm>}
      </div>
      {pairs.length === 0 ? <><p className="hint">No duplicate pairs right now.</p></> : null}
      {pairs.map((pair, index, all) => <Fragment key={pair.left.id + ":" + pair.right.id}>
        <article className="panel inset">
          <div className="duplicate-columns">{details(pair.left)}{details(pair.right)}</div>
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
            <p className="hint">Dismiss keeps both posts. Open either post to delete or merge it.</p>
          </ActionForm>
        </article>
      </Fragment>)}
      {(previous || next) && <nav className="pager">
        {previous ? <><PageLink href={text("/duplicates?page=", previous)}>Previous</PageLink></> : null}
        {next ? <><PageLink href={text("/duplicates?page=", next)}>Next</PageLink></> : null}
      </nav>}
    </section>
  </>
}
