import type { Post } from '../api'
import { AppLink } from '../app/components'
import { artistPath } from '../routes'
import { externalUrl } from '../utils'
import { PageLink } from './PageLink'

export function PostSource({ post, mobile = false }: { post: Post; mobile?: boolean }) {
  const profile = externalUrl(post.artist_url)
  const source = externalUrl(post.url)
  const archive = post.artist_id == null ? null : artistPath(post.artist_id)
  if (!post.artist && !source && !archive) return null

  const forwarded = post.source === 'telegram_forward'
  return <div className="hint post-source">
    {post.artist && <>
      {forwarded ? 'forwarded from ' : mobile ? '' : 'artist: '}
      {profile ? <a href={profile} target="_blank" rel="noopener noreferrer">{post.artist}</a> : post.artist}
      {(source || archive) && ' · '}
    </>}
    {source && <a href={source} target="_blank" rel="noopener noreferrer">{forwarded ? 'original post' : 'source'}</a>}
    {source && archive && ' · '}
    {archive && (mobile
      ? <AppLink to={archive}>Artist archive</AppLink>
      : <PageLink href={archive}>Artist archive</PageLink>)}
  </div>
}
