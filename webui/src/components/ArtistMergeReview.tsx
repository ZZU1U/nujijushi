import { useCallback, useEffect, useId, useRef, useState } from 'react'
import {
  action, api, expired, friendly,
  type ArtistMergeDismissal, type ArtistMergeGroup, type ArtistMergeReview as Review,
} from '../api'
import { AppLink } from '../app/components'
import { useActions, useCan } from '../context'
import { appUrl } from '../paths'
import { artistPath } from '../routes'
import { plural } from '../utils'
import { ArtistPlatform } from './ArtistAccounts'
import { Badge } from './Badge'

const MAX_ACCOUNTS = 16

function ArtistOpenLink({ id, name, mobile, marked = false, compact = false }: {
  id: number
  name: string
  mobile: boolean
  marked?: boolean
  compact?: boolean
}) {
  const label = `Open artist archive for ${name}${mobile ? '' : ' in a new tab'}`
  const mark = marked ? id : undefined
  if (mobile) {
    return <AppLink className="artist-merge-artist-link" to={artistPath(id)}
      data-artist-merge-open={mark} aria-label={label} title="Open artist archive to compare">
      <strong>{name}</strong>
      {!compact && <span className="artist-merge-link-hint">Open →</span>}
    </AppLink>
  }
  return <a className="artist-merge-artist-link" href={appUrl(artistPath(id))}
    target="_blank" rel="noopener noreferrer"
    data-artist-merge-open={mark} aria-label={label}
    title="Open artist archive in a new tab to compare">
    <strong>{name}</strong>
    {!compact && <span className="artist-merge-link-hint">Open ↗</span>}
  </a>
}

export function ArtistMergeReview({ mobile = false }: { mobile?: boolean }) {
  const heading = useId()
  const shell = useActions()
  const canCurate = useCan('curate')
  const controller = useRef<AbortController | null>(null)
  const unselected = useRef(new Set<number>())
  const savingRef = useRef(false)
  const [open, setOpen] = useState(false)
  const [data, setData] = useState<Review | null>(null)
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [selected, setSelected] = useState<Set<number>>(new Set())
  const [error, setError] = useState('')
  // The merge arms on the first press and runs on the second, in place of a
  // browser dialog; the consequence text renders beside the button.
  const [armedMerge, setArmedMerge] = useState<{ id: number; text: string } | null>(null)

  useEffect(() => () => controller.current?.abort(), [])

  const load = useCallback(async () => {
    controller.current?.abort()
    const current = new AbortController()
    controller.current = current
    setLoading(true)
    setError('')
    try {
      const result = await api<Review>('/artist-merges', { signal: current.signal })
      if (current.signal.aborted) return
      setData(result)
      const next = new Set<number>()
      for (const group of result.groups) {
        let accounts = group.keeper.accounts
        for (const candidate of group.candidates) {
          if (unselected.current.has(candidate.id)) continue
          if (accounts + candidate.accounts <= MAX_ACCOUNTS) {
            next.add(candidate.id)
            accounts += candidate.accounts
          }
        }
      }
      setSelected(next)
    } catch (next) {
      if (current.signal.aborted) return
      if (expired(next)) shell.expire()
      else setError(friendly(next))
    } finally {
      if (controller.current === current) setLoading(false)
    }
  }, [shell.expire])

  if (!canCurate) return null

  function toggle() {
    if (open) {
      controller.current?.abort()
      controller.current = null
      setOpen(false)
      setData(null)
      setError('')
      setLoading(false)
      setSelected(new Set())
      unselected.current.clear()
    } else {
      unselected.current.clear()
      setOpen(true)
      void load()
    }
  }

  function report(error: unknown) {
    if (expired(error)) shell.expire()
    else setError(friendly(error))
  }

  function toggleCandidate(group: ArtistMergeGroup, id: number, checked: boolean) {
    if (savingRef.current) return
    if (checked) {
      const candidate = group.candidates.find((item) => item.id === id)
      if (!candidate) return
      const accounts = group.keeper.accounts + group.candidates
        .filter((item) => item.id !== id && selected.has(item.id))
        .reduce((total, item) => total + item.accounts, 0)
      if (accounts + candidate.accounts > MAX_ACCOUNTS) return
      const next = new Set(selected)
      next.add(id)
      setSelected(next)
      unselected.current.delete(id)
    } else {
      const next = new Set(selected)
      next.delete(id)
      setSelected(next)
      unselected.current.add(id)
    }
  }

  async function mergeSelected(group: ArtistMergeGroup) {
    if (savingRef.current) return
    const candidates = group.candidates.filter((item) => selected.has(item.id))
    if (candidates.length === 0) return
    const accounts = group.keeper.accounts + candidates.reduce((total, item) => total + item.accounts, 0)
    const description = candidates.length === 1
      ? `Merge ${candidates[0].name} into ${group.keeper.name}?`
      : `Merge ${candidates.length} artists into ${group.keeper.name}?`
    if (armedMerge?.id !== group.keeper.id) {
      const hint = `${description} ${plural(accounts, 'account')} will be linked under ${group.keeper.name}, which keeps its profile and tags. Posts, queues and watched feeds stay in place; accounts can be unlinked later.`
      setArmedMerge({ id: group.keeper.id, text: hint })
      return
    }
    setArmedMerge(null)
    savingRef.current = true
    setSaving(true)
    setError('')
    try {
      const result = await action('/artist-merges/merge', {
        artist_id: group.keeper.id,
        artist_ids: candidates.map((item) => item.id).join(','),
      }, shell.csrf)
      shell.notice(result.message)
      await Promise.all([load(), Promise.resolve(shell.refresh())])
    } catch (next) {
      report(next)
    } finally {
      savingRef.current = false
      setSaving(false)
    }
  }

  async function dismissCandidate(group: ArtistMergeGroup, candidateId: number) {
    if (savingRef.current) return
    savingRef.current = true
    setSaving(true)
    setError('')
    try {
      const result = await action('/artist-merges/dismiss', {
        artist_id: group.keeper.id,
        other_artist_id: candidateId,
      }, shell.csrf)
      shell.notice(result.message)
      await load()
    } catch (next) {
      report(next)
    } finally {
      savingRef.current = false
      setSaving(false)
    }
  }

  async function restorePair(pair: ArtistMergeDismissal) {
    if (savingRef.current) return
    savingRef.current = true
    setSaving(true)
    setError('')
    try {
      const result = await action('/artist-merges/restore', {
        artist_id: pair.artist_id,
        other_artist_id: pair.other_id,
      }, shell.csrf)
      shell.notice(result.message)
      unselected.current.delete(pair.artist_id)
      unselected.current.delete(pair.other_id)
      await load()
    } catch (next) {
      report(next)
    } finally {
      savingRef.current = false
      setSaving(false)
    }
  }

  return <section className={(mobile ? 'app-panel ' : 'panel ') + 'artist-merge-review'} aria-labelledby={heading}>
    <div className="artist-accounts-heading">
      <div>
        <h2 id={heading}>Similar artists</h2>
        <p className="hint">
          Check the archive for artists sharing a name or matching artwork. Review the suggestions
          before merging; nothing changes until you confirm.
        </p>
      </div>
      <button type="button" className="small ghost" aria-expanded={open} aria-controls={heading + '-panel'}
        disabled={saving} onClick={toggle}>{open ? 'Close' : 'Check similar artists'}</button>
    </div>
    {open && <div className="artist-merge-review-panel" id={heading + '-panel'}>
      {loading && !data && <p className="hint" role="status">Finding similar artists…</p>}
      {error && <p className="action-error" role="alert">{error} {' '}
        {data && <button type="button" className="link" disabled={loading || saving} onClick={() => { void load() }}>Retry</button>}
      </p>}
      {!data && !loading && error && <button type="button" className="small" disabled={loading}
        onClick={() => { void load() }}>Try again</button>}
      {data && <>
        {loading && <p className="hint" role="status">Refreshing suggestions…</p>}
        {data.groups.length === 0
          ? <p className="hint" role="status">No similar artists found.</p>
          : <div className="artist-merge-review-groups">
            {data.groups.map((group) => {
              const chosen = group.candidates.filter((candidate) => selected.has(candidate.id))
              const chosenAccounts = group.keeper.accounts + chosen.reduce((total, candidate) => total + candidate.accounts, 0)
              const allSelected = chosen.length === group.candidates.length
              return <article className="artist-merge-review-group" key={group.keeper.id}
                data-artist-merge-group={group.keeper.id}>
                <header className="artist-merge-review-keeper">
                  <div className="artist-archive-row">
                    <span className="hint">Merge into</span>
                    <ArtistOpenLink id={group.keeper.id} name={group.keeper.name} mobile={mobile} marked />
                    {group.keeper.sources.map((source) => <ArtistPlatform key={source} source={source} />)}
                  </div>
                  <p className="hint">
                    {plural(group.keeper.accounts, 'account')} · {plural(group.keeper.saved, 'saved post')}.
                    This artist keeps its profile and tags.
                  </p>
                </header>
                {group.hidden_by_limit && <p className="hint">
                  These suggestions together exceed the {MAX_ACCOUNTS}-account limit. Choose the ones that fit.
                </p>}
                <ul className="artist-accounts-list" aria-label="Similar artist suggestions">
                  {group.candidates.map((candidate) => {
                    const checked = selected.has(candidate.id)
                    const fits = checked || chosenAccounts + candidate.accounts <= MAX_ACCOUNTS
                    return <li key={candidate.id} className="artist-account-row artist-merge-review-row"
                      data-artist-merge-review-candidate={candidate.id}>
                      <div className="artist-merge-review-choice">
                        <input type="checkbox" checked={checked} disabled={saving || !fits}
                          aria-label={`Include ${candidate.name} in merge into ${group.keeper.name}`}
                          onChange={(event) => toggleCandidate(group, candidate.id, event.target.checked)} />
                        <div className="artist-merge-summary">
                          <div className="artist-archive-row">
                            <ArtistOpenLink id={candidate.id} name={candidate.name} mobile={mobile} marked />
                            {candidate.sources.map((source) => <ArtistPlatform key={source} source={source} />)}
                          </div>
                          <span className="artist-merge-meta hint">
                            {plural(candidate.accounts, 'account')} · {plural(candidate.saved, 'saved post')}
                            {candidate.matching_artwork > 0 && <> · {plural(candidate.matching_artwork, 'matching drawing')}</>}
                          </span>
                          {(candidate.same_name || candidate.matching_artwork > 0) && <span className="artist-merge-reasons">
                            {candidate.same_name && <Badge tone="accent">Same name</Badge>}
                            {candidate.matching_artwork > 0 && <Badge tone="green">Matching artwork</Badge>}
                          </span>}
                          {!fits && <span className="hint">Would exceed the {MAX_ACCOUNTS}-account limit for this artist.</span>}
                        </div>
                      </div>
                      <button type="button" className="small ghost" disabled={saving}
                        onClick={() => { void dismissCandidate(group, candidate.id) }}>Not similar</button>
                    </li>
                  })}
                </ul>
                <div className="artist-merge-review-actions">
                  <span className="hint">{chosen.length === 0
                    ? 'Select at least one suggestion to merge.'
                    : `${plural(chosen.length, 'artist')} selected · ${plural(chosenAccounts, 'account')} after merging`}</span>
                  {armedMerge?.id === group.keeper.id && <p className="hint" role="alert">
                    Press again to confirm — {armedMerge.text}
                  </p>}
                  <button type="button" className="small" disabled={saving || chosen.length === 0 || loading}
                    data-armed={armedMerge?.id === group.keeper.id || undefined}
                    onClick={() => { void mergeSelected(group) }}>
                    {allSelected ? 'Merge all' : 'Merge selected'} ({chosen.length})
                  </button>
                </div>
              </article>
            })}
          </div>}
        {data.dismissed.length > 0 && <details className="artist-merge-dismissed">
          <summary>Not similar ({data.dismissed.length})</summary>
          <p className="hint">These pairs stay out of suggestions and merge-all checks until restored.</p>
          <ul className="artist-accounts-list" aria-label="Dismissed similar artists">
            {data.dismissed.map((pair) => <li key={pair.artist_id + ':' + pair.other_id}
              className="artist-account-row" data-artist-merge-dismissed={`${pair.artist_id}:${pair.other_id}`}>
              <span>
                <ArtistOpenLink id={pair.artist_id} name={pair.artist_name} mobile={mobile} compact />
                {' '}<span className="hint">not similar to</span>{' '}
                <ArtistOpenLink id={pair.other_id} name={pair.other_name} mobile={mobile} compact />
              </span>
              <button type="button" className="small ghost" disabled={saving}
                onClick={() => { void restorePair(pair) }}>Restore</button>
            </li>)}
          </ul>
        </details>}
      </>}
    </div>}
  </section>
}
