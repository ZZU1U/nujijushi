import { useEffect, useState, type ComponentProps } from 'react'
import type { ArtistArchivePage, ArtistArchiveView, ArtistSourceRecord, Card } from '../api'
import { AppLink, AppThumb } from '../app/components'
import { ArtistAccounts, ArtistPlatform } from '../components/ArtistAccounts'
import { ArtistPageTags } from '../components/ArtistPageTags'
import { ArtistWatchSources } from '../components/ArtistWatchSources'
import { Badge } from '../components/Badge'
import { ExternalLink } from '../components/ExternalLink'
import { Capsule } from '../components/Capsule'
import { InfoTip } from '../components/InfoTip'
import { PageLink } from '../components/PageLink'
import { StatusBadge } from '../components/StatusBadge'
import { Thumbnail } from '../components/Thumbnail'
import { TagAutocomplete } from '../components/TagAutocomplete'
import { Actions, useActions } from '../ui'
import { postStateLabel, ratingLabel, sourceLabel } from '../labels'
import { Resource } from '../resource'
import { postPath } from '../routes'
import { formatShortDateTime } from '../time'
import { externalUrl, plural } from '../utils'
import './artist_archive.css'

function ArchiveLink({ href, mobile, ...props }: ComponentProps<'a'> & { href: string; mobile: boolean }) {
  return mobile ? <AppLink {...props} to={href} /> : <PageLink {...props} href={href} />
}

export function ArtistArchive({ path, search, mobile = false, canViewThumbnails = true }: {
  path: string; search: string; mobile?: boolean; canViewThumbnails?: boolean
}) {
  // The shells provide a no-op refresh; panels on this page need the archive
  // resource's own reload when an action lands back on the same URL.
  const shell = useActions()
  const params = new URLSearchParams(search)
  const view: ArtistArchiveView = params.get('view') === 'sources' ? 'sources' : 'saved'
  const cursor = params.get('cursor')
  const limit = params.get('limit')
  const filters = {
    search: params.get('search') ?? '',
    tags: (params.get('tag') ?? '').split(',').map((tag) => tag.trim()).filter(Boolean).slice(0, 8),
    state: params.get('state') ?? '',
    source: params.get('source') ?? '',
    nsfw: params.get('nsfw') ?? '',
    ai: params.get('ai') ?? '',
    sent: params.get('sent') ?? '',
  }
  const [searchDraft, setSearchDraft] = useState(filters.search)
  const [tagDraft, setTagDraft] = useState('')
  const [filtersOpen, setFiltersOpen] = useState(false)
  const [labels, setLabels] = useState(false)
  useEffect(() => setSearchDraft(filters.search), [filters.search])

  function filterQuery(next = filters, nextView = view, nextCursor?: string | null) {
    const query = new URLSearchParams()
    if (nextView === 'sources') {
      query.set('view', 'sources')
    } else {
      if (next.search) query.set('search', next.search)
      if (next.tags.length) query.set('tag', next.tags.join(','))
      if (next.state) query.set('state', next.state)
      if (next.source) query.set('source', next.source)
      if (next.nsfw) query.set('nsfw', next.nsfw)
      if (next.ai) query.set('ai', next.ai)
      if (next.sent) query.set('sent', next.sent)
    }
    if (limit) query.set('limit', limit)
    if (nextCursor) query.set('cursor', nextCursor)
    return query.size ? path + '?' + query : path
  }

  function applyFilters(next = filters) {
    shell.navigate(filterQuery(next))
  }

  function archiveHref(nextView: ArtistArchiveView, nextCursor?: string | null) {
    return filterQuery(filters, nextView, nextCursor)
  }

  return <div className="artist-archive" data-mobile={mobile || undefined}>
    <ArchiveLink href="/posts" mobile={mobile} className="hint">← Posts</ArchiveLink>
    <Resource<ArtistArchivePage> path={archiveHref(view, cursor)}>{(data, reload, current) => {
      const artist = data.artist
      return <Actions.Provider value={{ ...shell, refresh: () => { void reload() } }}>
        <header className="artist-archive-heading">
          <span className="hint">Artist archive</span>
          <h1>{artist.name}</h1>
          <div className="artist-archive-row hint">
            <span>{artist.source === 'manual'
              ? 'Created in this archive; no upstream profile.'
              : 'Archive attribution: ' + sourceLabel(artist.source) + ' / ' + artist.source_id}</span>
          </div>
          <p className="hint artist-archive-note">
            Saved artwork, source records, and watched sources for this artist.
          </p>
        </header>
        {current && <>
          <div className="artist-feed-head">
            <div className="artist-feed-title">
              <h2>{data.view === 'saved' ? 'Saved posts' : 'Source archive'}</h2>
              {data.view === 'saved' && <InfoTip label="Capsule legend">
                <p><b>State:</b> dot New · check Approved · cross Rejected.</p>
                <p><b>Fixed slots:</b> Sent, NSFW and AI fill in place; empty slots stay tinted.</p>
                <p>Hover a slot for its name. Post detail and queue keep the words.</p>
              </InfoTip>}
            </div>
            <div className="artist-feed-actions">
              {data.view === 'saved' && <div className="artist-view-toggle" role="group" aria-label="Status display">
                <button type="button" aria-pressed={!labels} onClick={() => setLabels(false)}>Capsule</button>
                <button type="button" aria-pressed={labels} onClick={() => setLabels(true)}>Labels</button>
              </div>}
              <span className="hint">{data.view === 'saved'
                ? plural(data.saved.length, 'post')
                : plural(data.sources.length, 'record')}</span>
              <ArchiveLink mobile={mobile} className="hint"
                href={archiveHref(data.view === 'saved' ? 'sources' : 'saved')}>
                {data.view === 'saved' ? 'Source archive' : 'Saved posts'}
              </ArchiveLink>
            </div>
          </div>
          {data.view === 'saved' && <>
            <form className="artist-feed-tools" onSubmit={(event) => {
              event.preventDefault()
              applyFilters({ ...filters, search: searchDraft.trim() })
            }}>
              <input className="artist-feed-search" type="search" aria-label="Search saved posts"
                placeholder="Title, description or ID" value={searchDraft}
                onChange={(event) => setSearchDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Enter') return
                  event.preventDefault()
                  applyFilters({ ...filters, search: searchDraft.trim() })
                }}
                onBlur={() => { if (searchDraft.trim() !== filters.search) applyFilters({ ...filters, search: searchDraft.trim() }) }} />
              <div className="tag-filter">
                {filters.tags.map((tag) => <span className="tag-chip" key={tag}>
                  #{tag}
                  <button type="button" aria-label={'Remove tag filter ' + tag}
                    onClick={() => applyFilters({ ...filters, tags: filters.tags.filter((selected) => selected !== tag) })}>×</button>
                </span>)}
                <TagAutocomplete name="tag" aria-label="Tag filter" placeholder="Find a tag…"
                  value={tagDraft} exclude={new Set(filters.tags)}
                  onChange={setTagDraft}
                  onPick={(tag) => { setTagDraft(''); applyFilters({ ...filters, tags: [...filters.tags, tag] }) }} />
              </div>
              <button type="button" className="filter-toggle" aria-expanded={filtersOpen}
                aria-controls="artist-filters" onClick={() => setFiltersOpen((open) => !open)}>
                Filters{[filters.state, filters.source, filters.nsfw, filters.ai, filters.sent].filter(Boolean).length
                  ? ' · ' + [filters.state, filters.source, filters.nsfw, filters.ai, filters.sent].filter(Boolean).length
                  : ''}
              </button>
            </form>
            {filtersOpen && <div className="post-filter-panel" id="artist-filters">
              <div className="post-filter-grid">
                <label>State
                  <select value={filters.state} onChange={(event) => applyFilters({ ...filters, state: event.target.value })}>
                    <option value="">Any state</option>
                    {['new', 'approved', 'rejected', 'archived'].map((state) =>
                      <option key={state} value={state}>{postStateLabel(state)}</option>)}
                  </select>
                </label>
                <label>Source
                  <select value={filters.source} onChange={(event) => applyFilters({ ...filters, source: event.target.value })}>
                    <option value="">Any source</option>
                    {[...new Set(data.accounts.map((account) => account.source))].map((source) =>
                      <option key={source} value={source}>{sourceLabel(source)}</option>)}
                  </select>
                </label>
                <label>Sensitivity
                  <select value={filters.nsfw} onChange={(event) => applyFilters({ ...filters, nsfw: event.target.value })}>
                    <option value="">Any rating</option><option value="yes">NSFW</option><option value="no">SFW</option>
                  </select>
                </label>
                <label>AI artwork
                  <select value={filters.ai} onChange={(event) => applyFilters({ ...filters, ai: event.target.value })}>
                    <option value="">All</option><option value="yes">Show only</option><option value="no">Hide</option>
                  </select>
                </label>
                <label>Delivery
                  <select value={filters.sent} onChange={(event) => applyFilters({ ...filters, sent: event.target.value })}>
                    <option value="">Include sent</option><option value="not_queued">Not queued</option>
                    <option value="yes">Sent only</option>
                  </select>
                </label>
              </div>
              <div className="post-filter-actions">
                <button type="button" className="small ghost" onClick={() => {
                  setSearchDraft('')
                  applyFilters({ search: '', tags: [], state: '', source: '', nsfw: '', ai: '', sent: '' })
                }}>Clear filters</button>
                <button type="button" className="small" onClick={() => setFiltersOpen(false)}>Done</button>
              </div>
            </div>}
          </>}
          {data.view === 'saved'
            ? data.saved.length > 0
              ? <div className="artist-archive-gallery">
                {data.saved.map((card) => <SavedCard key={card.id} card={card} mobile={mobile}
                  canViewThumbnails={canViewThumbnails} labels={labels} />)}
              </div>
              : <p className="hint artist-archive-empty">{cursor ? 'No more saved posts.' : 'No saved posts for this artist.'}</p>
            : data.sources.length > 0
              ? <ul className="artist-archive-sources">
                {data.sources.map((record) => <SourceCard key={record.id} record={record} mobile={mobile} />)}
              </ul>
              : <p className="hint artist-archive-empty">{cursor ? 'No more source records.' : 'No source records for this artist.'}</p>}
          {(cursor || data.next_cursor) && <nav className="artist-archive-pages" aria-label="Artist archive pagination">
            {cursor && <ArchiveLink mobile={mobile} className="button ghost" href={archiveHref(view)}>First page</ArchiveLink>}
            {data.next_cursor && data.next_cursor !== cursor && <ArchiveLink mobile={mobile} className="button ghost"
              href={archiveHref(view, data.next_cursor)} rel="next">Next page</ArchiveLink>}
          </nav>}
        </>}
        <ArtistAccounts key={artist.id} artistId={artist.id} accounts={data.accounts}
          path={path} view={view} loading={!current} />
        <ArtistPageTags artistId={artist.id} artistName={artist.name} artistTags={data.artist_tags}
          canEditTags={data.can_edit_tags} mobile={mobile} />
        <ArtistWatchSources artistId={artist.id} watches={data.watches} view={view} mobile={mobile}
          reload={reload} />
      </Actions.Provider>
    }}</Resource>
  </div>
}

function SavedCard({ card, mobile, canViewThumbnails, labels }: {
  card: Card; mobile: boolean; canViewThumbnails: boolean; labels: boolean
}) {
  const [revealed, setRevealed] = useState(false)
  const label = 'Open post #' + card.id
  const thumbnail = canViewThumbnails ? card.thumb : null
  return <article className="artist-archive-card" data-artist-saved-post={card.id}>
    <div className="artist-archive-preview">
      {thumbnail && (!card.nsfw || revealed)
        ? mobile ? <AppThumb hash={thumbnail} /> : <Thumbnail hash={thumbnail} alt="" />
        : <span className="hint">{card.thumb ? canViewThumbnails ? 'Sensitive thumbnail' : 'Thumbnail unavailable' : 'No media'}</span>}
      {thumbnail && card.nsfw && <button type="button" className="small artist-preview-toggle"
        aria-label={`${revealed ? 'Hide' : 'Show'} NSFW thumbnail for post #${card.id}`}
        onClick={() => setRevealed(!revealed)}>{revealed ? 'Hide' : 'Show'}</button>}
    </div>
    <div className="artist-archive-card-detail">
      <div className="artist-saved-statusline">
        <span className="hint">Post / #{card.id}</span>
        {labels
          ? <StatusBadge state={card.state} />
          : <Capsule state={card.state} sent={card.delivered > 0} nsfw={card.nsfw} ai={card.ai_generated} />}
      </div>
      <h3 className="artist-saved-title">
        <ArchiveLink href={postPath(card.id)} mobile={mobile} aria-label={label}>
          {card.title || 'Post #' + card.id}
        </ArchiveLink>
      </h3>
      <div className="artist-saved-byline"><ArtistPlatform source={card.source} /></div>
      {card.tags.length > 0 && <div className="artist-saved-tags">
        {card.tags.map((tag) => <span key={tag.name}>#{tag.name}</span>)}
      </div>}
    </div>
  </article>
}

function SourceCard({ record, mobile }: { record: ArtistSourceRecord; mobile: boolean }) {
  const url = externalUrl(record.url)
  return <li className="artist-archive-source" data-artist-source-record={record.id}>
    <h2>{record.title || 'Source ' + record.source_id}</h2>
    <div className="artist-archive-row hint">
      <ArtistPlatform source={record.source} />
      <span>Source ID: {record.source_id}</span>
      <time dateTime={record.imported_at}>{formatShortDateTime(record.imported_at)}</time>
      <Badge tone={record.archive_only ? undefined : 'green'}>{record.archive_only ? 'Archive only' : 'Saved'}</Badge>
      <Badge>{ratingLabel(record.rating)}</Badge>
    </div>
    {(url || record.saved_post_id != null) && <div className="artist-archive-row">
      {url && <ExternalLink href={url}>Open source ↗</ExternalLink>}
      {record.saved_post_id != null && <ArchiveLink mobile={mobile} href={postPath(record.saved_post_id)}>
        Open saved post #{record.saved_post_id}
      </ArchiveLink>}
    </div>}
  </li>
}
