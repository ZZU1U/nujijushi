import { useState, type ComponentProps } from 'react'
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
import { Thumbnail } from '../components/Thumbnail'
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
  function archiveHref(nextView: ArtistArchiveView, nextCursor?: string | null) {
    const query = new URLSearchParams()
    if (nextView === 'sources') query.set('view', nextView)
    if (limit) query.set('limit', limit)
    if (nextCursor) query.set('cursor', nextCursor)
    return query.size ? path + '?' + query : path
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
        <nav className="artist-archive-tabs" aria-label="Artist archive views">
          <ArchiveLink mobile={mobile} href={archiveHref('saved')}
            aria-current={view === 'saved' ? 'page' : undefined}>Saved posts</ArchiveLink>
          <ArchiveLink mobile={mobile} href={archiveHref('sources')}
            aria-current={view === 'sources' ? 'page' : undefined}>Source archive</ArchiveLink>
        </nav>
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
            <span className="hint">{data.view === 'saved'
              ? plural(data.saved.length, 'post')
              : plural(data.sources.length, 'record')}</span>
          </div>
          {data.view === 'saved'
            ? data.saved.length > 0
              ? <div className="artist-archive-gallery">
                {data.saved.map((card) => <SavedCard key={card.id} card={card} mobile={mobile}
                  canViewThumbnails={canViewThumbnails} />)}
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

function SavedCard({ card, mobile, canViewThumbnails }: { card: Card; mobile: boolean; canViewThumbnails: boolean }) {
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
        <Capsule state={card.state} sent={card.delivered > 0} nsfw={card.nsfw} ai={card.ai_generated} />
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
