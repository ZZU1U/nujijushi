import { useEffect, useState } from 'react'
import { ActionForm } from './ActionForm'

/**
 * The artist page's own editor for the tags shared by this account's posts.
 * The post detail page offers the same list through the post form; editing here
 * does not touch linked accounts, which keep their own lists.
 */
export function ArtistPageTags({ artistId, artistName, artistTags, canEditTags, mobile = false }: {
  artistId: number
  artistName: string
  artistTags: string[] | null
  canEditTags: boolean
  mobile?: boolean
}) {
  if (!canEditTags) return null
  const saved = artistTags?.join(', ') ?? ''
  const [draft, setDraft] = useState(saved)
  useEffect(() => setDraft(saved), [saved])
  return <section className="artist-tags artist-page-tags" data-mobile={mobile || undefined} aria-label="Artist tags">
    <h2>Artist tags</h2>
    {artistTags === null
      ? <p className="hint">Shared tags are unavailable because this account has no stable identity across posts.</p>
      : <>
        {artistTags.length > 0 && <ul className="post-chips" aria-label="Current artist tags">
          {artistTags.map((tag) => <li key={tag} className="post-chip">#{tag}</li>)}
        </ul>}
        <p className="hint">
          Applies to every existing and future post attributed to {artistName}. Linking another
          account does not move or merge tags; each account keeps its own list. Comma-separate
          tags; save an empty field to clear.
        </p>
        <ActionForm action={'/artists/' + artistId + '/tags'} fields={{ action: 'replace_artist_tags' }}
          feedback="inline" className="artist-tags-form">
          <input name="tags" aria-label="Artist tag list" placeholder="tag1, tag2" value={draft}
            onChange={(event) => setDraft(event.target.value)} autoComplete="off" spellCheck={false} />
          <button type="submit" className="small ghost">Save artist tags</button>
        </ActionForm>
      </>}
  </section>
}
