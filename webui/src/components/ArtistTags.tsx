import { useEffect, useState } from 'react'
import type { Post } from '../api'
import { ActionForm } from './ActionForm'

function tagText(tags: string[] | null): string {
  return tags?.join(', ') ?? ''
}

/**
 * Artist-wide tags use the same tag editor action as the post tags, but the
 * form replaces the whole list for the post's artist. It is only offered when
 * the post has a stable artist (`artist_tags === null` otherwise).
 */
export function ArtistTags({ post, beforeSubmit }: {
  post: Post
  beforeSubmit?: () => Promise<boolean>
}) {
  const saved = tagText(post.artist_tags)
  const [draft, setDraft] = useState(saved)
  useEffect(() => setDraft(saved), [saved])
  if (post.artist_tags === null) {
    return <div className="artist-tags">
      <h3>Artist tags</h3>
      <p className="hint">Unavailable for this post because it has no stable artist to share tags across posts.</p>
    </div>
  }
  return <div className="artist-tags">
    <h3>Artist tags</h3>
    <p className="hint">
      Applies to every existing and future post by {post.artist ?? 'this artist'} across all linked accounts.
      Separate tags with commas; save an empty list to clear.
    </p>
    <ActionForm action={'/posts/' + post.id + '/tags'} fields={{ action: 'replace_artist_tags' }}
      beforeSubmit={beforeSubmit} feedback="inline" className="artist-tags-form">
      {/* "Artist tag list" keeps the phone's existing "Tags" textbox lookup unique. */}
      <input name="tags" aria-label="Artist tag list" placeholder="tag1, tag2" value={draft}
        onChange={(event) => setDraft(event.target.value)} autoComplete="off" spellCheck={false} />
      <button type="submit" className="small ghost">Save artist tags</button>
    </ActionForm>
  </div>
}
