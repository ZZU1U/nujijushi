import { useEffect, useId, useRef, useState, type ReactNode } from 'react'
import { api, expired, friendly, type Card, type EmbeddingSearchResults } from '../api'
import { plural } from '../utils'

/**
 * Natural-language search over the archive's local image embeddings. Only
 * shown when the [embeddings] sidecar is enabled. Results are ordinary post
 * cards; clearing returns the caller to its normal grid, filters and pager.
 */
export function SemanticSearch({ enabled, onActiveChange, renderCards }: {
  enabled: boolean
  onActiveChange: (active: boolean) => void
  renderCards: (cards: Card[]) => ReactNode
}) {
  const inputId = useId()
  const [query, setQuery] = useState('')
  const [submitted, setSubmitted] = useState('')
  const [cards, setCards] = useState<Card[] | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const request = useRef<AbortController | null>(null)
  const active = submitted !== ''

  useEffect(() => {
    onActiveChange(active)
    return () => { if (active) onActiveChange(false) }
  }, [active, onActiveChange])

  useEffect(() => () => { request.current?.abort() }, [])

  async function run(raw: string) {
    const text = raw.trim()
    if (!text) {
      setError('Enter a description to search for.')
      return
    }
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setSubmitted(text)
    setLoading(true)
    setError('')
    setCards(null)
    try {
      const params = new URLSearchParams({ q: text, limit: '24' })
      const result = await api<EmbeddingSearchResults>('/embeddings/search?' + params, { signal: controller.signal })
      if (controller.signal.aborted) return
      setCards(result.cards)
    } catch (next) {
      if (controller.signal.aborted) return
      setError(expired(next)
        ? 'Your session expired. Reload the page to sign in again.'
        : friendly(next))
    } finally {
      if (request.current === controller) {
        request.current = null
        setLoading(false)
      }
    }
  }

  function clear() {
    request.current?.abort()
    request.current = null
    setQuery('')
    setSubmitted('')
    setCards(null)
    setError('')
    setLoading(false)
  }

  if (!enabled) return null
  return <>
    <form className="semantic-search" data-semantic-search="" onSubmit={(event) => {
      event.preventDefault()
      void run(query)
    }}>
      <label className="semantic-search-label" htmlFor={inputId}>
        Semantic search <span className="hint">local · describe the artwork or mood</span>
      </label>
      <div className="semantic-search-row">
        <input id={inputId} type="search" name="semantic_query"
          placeholder="e.g. warm sunset over the ocean"
          value={query} onChange={(event) => setQuery(event.target.value)} />
        <button type="submit" disabled={loading || !query.trim()}>
          {loading ? 'Searching…' : 'Search by meaning'}
        </button>
        {active && <button type="button" className="ghost" onClick={clear}>Clear semantic search</button>}
      </div>
    </form>
    {active && <section className="semantic-results" aria-label="Semantic search results"
      aria-busy={loading ? 'true' : 'false'} data-semantic-results="">
      {loading && <p className="hint" role="status">Searching artwork by meaning…</p>}
      {error && <div className="action-error" role="alert">
        {error} <button type="button" className="small ghost" onClick={() => void run(submitted)}>Retry</button>
      </div>}
      {!loading && !error && cards && cards.length === 0 &&
        <p className="hint semantic-empty" data-semantic-empty="">No artwork matches that description yet.</p>}
      {!loading && !error && cards && cards.length > 0 && <>
        <p className="hint semantic-results-summary">{plural(cards.length, 'match')} for “{submitted}”</p>
        {renderCards(cards)}
      </>}
    </section>}
  </>
}
