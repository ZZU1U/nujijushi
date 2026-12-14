import type { ArtistIndexEntry } from '../api'
import { plural } from '../utils'
import { artistIdentity, ArtistPlatform } from './ArtistAccounts'
import { Badge } from './Badge'

export function ArtistIndexIdentity({ artist }: { artist: ArtistIndexEntry }) {
  return <span className="artist-index-main">
    <strong>{artist.name}</strong>
    {artist.sources.map((source) => <ArtistPlatform key={source} source={source} />)}
    {artist.sources.length === 1 && <span className="hint">{artistIdentity(artist.source, artist.source_id)}</span>}
  </span>
}

export function ArtistIndexSummary({ artist }: { artist: ArtistIndexEntry }) {
  return <>
    <ArtistIndexIdentity artist={artist} />
    <span className="artist-index-counts hint">
      {plural(artist.saved, 'saved post')} · {plural(artist.source_records, 'source record')}
      {artist.watches > 0 && ' · ' + plural(artist.watches, 'watched source')}
    </span>
    <span className="artist-index-state">
      {artist.watch_state === 'active' ? <Badge tone="green">Watching</Badge>
        : artist.watch_state === 'paused' ? <Badge tone="amber">Paused</Badge>
        : artist.watch_state === 'mixed' ? <Badge tone="accent">Mixed</Badge>
        : <span className="hint">No sources watched</span>}
    </span>
  </>
}
