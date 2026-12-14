import { useEffect, useState } from 'react'
import { ActionForm } from './ActionForm'

export function ArtistPageTags({ path, artistTags }: { path: string; artistTags: string[] }) {
  const saved = artistTags.join(', ')
  const [draft, setDraft] = useState(saved)
  useEffect(() => setDraft(saved), [saved])
  return <section id="artist-tags" tabIndex={-1} className="artist-tags artist-page-tags" aria-label="Artist tags">
    <h2>Artist tags</h2>
    <p className="hint">Shared by existing and future posts across all linked accounts. Separate tags with commas; save an empty list to clear.</p>
    {artistTags.length > 0 && <ul className="post-chips" aria-label="Current artist tags">
      {artistTags.map((tag) => <li key={tag} className="post-chip">#{tag}</li>)}
    </ul>}
    <ActionForm action={path + '/tags'} fields={{ action: 'replace_artist_tags' }}
      feedback="inline" className="artist-tags-form">
      <input name="tags" aria-label="Artist tag list" placeholder="tag1, tag2" value={draft}
        onChange={(event) => setDraft(event.target.value)} autoComplete="off" spellCheck={false} />
      <button type="submit" className="small ghost">Save artist tags</button>
    </ActionForm>
  </section>
}
