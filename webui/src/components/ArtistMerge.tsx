import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { api, expired, friendly, type ArtistArchiveView, type ArtistMergeCandidate, type ArtistMergeCandidates } from '../api'
import { useActions, useCan } from '../context'
import { plural } from '../utils'
import { ActionForm } from './ActionForm'
import { ArtistPlatform } from './ArtistAccounts'
import { Badge } from './Badge'

type Failed = { status: 'failed'; message: string }
type Found = { status: 'found'; candidates: ArtistMergeCandidate[]; remaining: number }
type MergeResult = { status: 'loading' } | Failed | Found

export function ArtistMerge({ path, artistName, view }: {
  path: string
  artistName: string
  view: ArtistArchiveView
}) {
  const heading = useId()
  const { expire } = useActions()
  const canCurate = useCan('curate')
  const endpoint = path + '/merge'
  const request = useRef<AbortController | null>(null)
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [applied, setApplied] = useState('')
  const [result, setResult] = useState<MergeResult | null>(null)
  const [saving, setSaving] = useState(false)

  useEffect(() => () => request.current?.abort(), [endpoint])

  const load = useCallback(async (search: string) => {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    const q = search.trim()
    setResult({ status: 'loading' })
    try {
      const suffix = q ? '?' + new URLSearchParams({ q }) : ''
      const data = await api<ArtistMergeCandidates>(endpoint + suffix, { signal: controller.signal })
      if (controller.signal.aborted) return
      setApplied(q)
      setResult({ status: 'found', candidates: data.candidates, remaining: data.remaining_accounts })
    } catch (error) {
      if (controller.signal.aborted) return
      if (expired(error)) expire()
      else setResult({ status: 'failed', message: friendly(error) })
    }
  }, [endpoint, expire])

  function toggle() {
    if (open) {
      request.current?.abort()
      request.current = null
      setOpen(false)
      setQuery('')
      setApplied('')
      setResult(null)
    } else {
      setOpen(true)
      void load('')
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const q = query.trim()
    if (q) void load(q)
  }

  const loading = result?.status === 'loading'
  const found = result?.status === 'found' ? result : null
  const busy = saving || loading
  if (!canCurate) return null
  return <section className="artist-merge" aria-labelledby={heading}>
    <div className="artist-accounts-heading">
      <div>
        <h2 id={heading}>Merge artists</h2>
        <p className="hint">
          Combine another artist’s accounts into this one. This artist keeps its name, profile and tags;
          posts, queues and watched feeds stay in place. Linked accounts can be unlinked again later.
        </p>
      </div>
      <button type="button" className="small ghost" aria-expanded={open} aria-controls={heading + '-panel'}
        disabled={saving} onClick={toggle}>{open ? 'Close' : 'Merge artist'}</button>
    </div>
    {open && <div className="artist-merge-panel" id={heading + '-panel'}>
      <form className="artist-account-search-form artist-merge-search" onSubmit={submit}>
        <label>Find an artist to merge
          <input type="search" value={query} placeholder="Name, handle, platform or account ID"
            disabled={busy} onChange={(event) => setQuery(event.target.value)} />
        </label>
        <button type="submit" disabled={busy || !query.trim()}>Search</button>
      </form>
      {loading && <p className="hint" role="status">Finding artists…</p>}
      {result?.status === 'failed' && <p className="action-error" role="alert">{result.message}</p>}
      {found && <>
        <p className="hint artist-merge-context">
          {applied ? <>Search results for “{applied}”.</> : <>Suggested by matching names or previously found duplicate artwork.</>}
          {' '}{(applied || found.candidates.length > 0) && <button type="button" className="link"
            disabled={busy} onClick={() => { setQuery(''); void load('') }}>{applied ? 'Show suggestions' : 'Refresh'}</button>}
        </p>
        {found.candidates.length === 0
          ? <p className="hint" role="status">{applied
            ? 'No other artist matches this search.'
            : 'No other artists share a name or matching artwork yet. Search by name or handle to find one.'}</p>
          : <ul className="artist-accounts-list" aria-label={applied ? 'Matching artists to merge' : 'Suggested artists to merge'}>
            {found.candidates.map((candidate) => {
              const tooMany = candidate.accounts > found.remaining
              return <li key={candidate.id} className="artist-account-row artist-merge-row"
                data-artist-merge-candidate={candidate.id}>
                <div className="artist-merge-summary">
                  <div className="artist-archive-row">
                    <strong>{candidate.name}</strong>
                    {candidate.sources.map((source) => <ArtistPlatform key={source} source={source} />)}
                  </div>
                  <div className="artist-merge-meta hint">
                    {plural(candidate.accounts, 'account')} · {plural(candidate.saved, 'saved post')}
                    {candidate.matching_artwork > 0 && <> · {plural(candidate.matching_artwork, 'matching drawing')}</>}
                  </div>
                  {(candidate.same_name || candidate.matching_artwork > 0) && <div className="artist-merge-reasons">
                    {candidate.same_name && <Badge tone="accent">Same name</Badge>}
                    {candidate.matching_artwork > 0 && <Badge tone="green">Matching artwork</Badge>}
                  </div>}
                  {tooMany && <span className="hint">Merging this artist would exceed the account limit for one artist.</span>}
                </div>
                <ActionForm className="inline" action={endpoint}
                  fields={{ artist_id: candidate.id, view }} onBusyChange={setSaving}
                  onSaved={() => { void load(applied) }}>
                  <button type="submit" className="small" disabled={busy || tooMany}
                    data-confirm={`Merge ${candidate.name} into ${artistName}? ${candidate.accounts === 1 ? 'Its account' : 'Its ' + candidate.accounts + ' accounts'} will join this artist and share its profile and tags. Posts, queues and watched feeds stay in place; accounts can be unlinked later.`}>Merge</button>
                </ActionForm>
              </li>
            })}
          </ul>}
      </>}
    </div>}
  </section>
}
