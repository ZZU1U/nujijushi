import { useEffect, useState, type ReactNode } from 'react'
import { api, expired, friendly, type Card, type SimilarPosts } from '../api'

/**
 * Similar saved posts from the current post's first still image embedding.
 * The section fetches only when embeddings are enabled and shows a neutral
 * not-indexed message until the background worker has embedded the post.
 */
export function MoreLikeThis({ postId, enabled, renderCards, mobile = false }: {
  postId: number
  enabled: boolean
  renderCards: (cards: Card[]) => ReactNode
  mobile?: boolean
}) {
  const [attempt, setAttempt] = useState(0)
  const [state, setState] = useState<'loading' | 'error' | 'done'>('loading')
  const [cards, setCards] = useState<Card[]>([])
  const [indexed, setIndexed] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!enabled) return
    const controller = new AbortController()
    setState('loading')
    setError('')
    api<SimilarPosts>('/posts/' + postId + '/similar?limit=6', { signal: controller.signal }).then((result) => {
      if (controller.signal.aborted) return
      setCards(result.cards)
      setIndexed(result.indexed)
      setState('done')
    }).catch((next) => {
      if (controller.signal.aborted) return
      setError(expired(next)
        ? 'Your session expired. Reload the page to sign in again.'
        : friendly(next))
      setState('error')
    })
    return () => controller.abort()
  }, [postId, enabled, attempt])

  if (!enabled) return null
  const titleId = 'more-like-title-' + postId
  return <section className={mobile ? 'app-panel app-more-like-this' : 'panel more-like-this'}
    aria-labelledby={titleId} data-more-like-this={postId}>
    <h2 id={titleId}>More like this</h2>
    {state === 'loading' && <p className="hint" role="status">Finding similar artwork…</p>}
    {state === 'error' && <div className="action-error" role="alert">
      {error} <button type="button" className="small ghost" onClick={() => setAttempt((value) => value + 1)}>Retry</button>
    </div>}
    {state === 'done' && (!indexed
      ? <p className="hint more-like-empty" data-more-like-not-indexed="">
        Not indexed yet. Similar posts appear here after this post’s image has been embedded.
      </p>
      : cards.length === 0
        ? <p className="hint more-like-empty" data-more-like-empty="">No similar posts found yet.</p>
        : renderCards(cards))}
  </section>
}
