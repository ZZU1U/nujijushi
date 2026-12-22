import { useState } from 'react'
import type { ArtistArchivePage } from '../api'
import { useCan } from '../context'
import { sourceLabel } from '../labels'
import { artistPath } from '../routes'
import { ActionForm } from './ActionForm'
import { ExternalLink } from './ExternalLink'
import { TextArea, TextField } from './FormFields'

export function ArtistProfile({ data, path }: { data: ArtistArchivePage; path: string }) {
  const { artist, accounts, profile, watches } = data
  const canCurate = useCan('curate')
  const [editing, setEditing] = useState(false)
  const [saving, setSaving] = useState(false)
  const defaultName = accounts.find((account) => account.id === artist.id)?.name
  // Saving from an old alias URL redirects to the representative page; the
  // dirty guard would otherwise confirm a navigation the save itself causes.
  const canonical = artistPath(artist.id)
  const defaultLink = profile.gallery_enabled ? 'Telegram Mini App gallery' : 'Plain text (no link)'
  const destinations = [
    { label: 'Artist accounts', items: accounts.flatMap((account) => account.url
      ? [{ value: 'account:' + account.id, source: account.source, name: account.name, url: account.url }]
      : []) },
    { label: 'Watched sources', items: watches.map((watch) => ({
      value: 'watch:' + watch.id, source: watch.source, name: watch.name, url: watch.url,
    })) },
  ]
  const selected = destinations.flatMap((group) => group.items).find((item) => item.value === profile.main_source)

  return <header className="artist-archive-heading">
    <div className="artist-profile-title">
      <h1>{artist.name}</h1>
      {canCurate && <button type="button" className="small ghost" aria-expanded={editing} aria-controls="artist-profile-editor"
        disabled={saving} onClick={() => setEditing(!editing)}>{editing ? 'Cancel' : 'Edit profile'}</button>
      }
    </div>
    {canCurate && editing ? <ActionForm id="artist-profile-editor" className="artist-profile-editor" action={path + '/profile'}
      fields={{ view: data.view }} dirtyGuard={path === canonical} onBusyChange={setSaving}
      onSaved={() => setEditing(false)}>
      <div>
        <label htmlFor="artist-name">Artist name</label>
        <TextField id="artist-name" name="name" autoFocus maxLength={100} defaultValue={profile.name ?? ''}
          placeholder={defaultName} aria-describedby="artist-name-hint" />
        <span id="artist-name-hint" className="hint">Leave blank to use the original name.</span>
      </div>
      <div>
        <label htmlFor="artist-link">Caption link</label>
        <select id="artist-link" name="main_source" defaultValue={profile.main_source} aria-describedby="artist-link-hint">
          <option value="">{defaultLink}</option>
          {destinations.map(({ label, items }) => items.length > 0 && <optgroup key={label} label={label}>
            {items.map(({ value, source, name, url }) => <option key={value} value={value}>
              {sourceLabel(source)} · {name === url ? url : name + ' · ' + url}
            </option>)}
          </optgroup>)}
        </select>
        <span id="artist-link-hint" className="hint">Where the artist’s name links in captions.</span>
      </div>
      <label className="artist-description-field">Private description
        <TextArea name="description" rows={3} maxLength={2000} defaultValue={profile.description}
          placeholder="Notes for admins only" />
        <span className="hint">Links to Pixiv, FANBOX and other supported profile pages become inactive source suggestions.</span>
      </label>
      <button type="submit" disabled={saving}>Save profile</button>
    </ActionForm> : <>
      {artist.source === 'manual' && accounts.length === 1 && <span className="hint">Created in this archive; no upstream profile.</span>}
      {data.source_description && <p className="artist-description artist-source-description">
        <span className="hint">Source description · </span>{data.source_description}
      </p>}
      {profile.description && <p className="artist-description"><span className="hint">Private description · </span>{profile.description}</p>}
      <div className="hint">Caption link: {selected
        ? <ExternalLink href={selected.url}>{selected.url} ↗</ExternalLink>
        : defaultLink}</div>
    </>}
    <nav className="artist-shortcuts" aria-label="Manage artist">
      <Shortcut target="artist-accounts" label="Accounts" count={accounts.length} />
      {data.can_edit_tags && data.artist_tags && <Shortcut target="artist-tags" label="Artist tags" count={data.artist_tags.length} />}
      <Shortcut target="artist-watches" label="Watched sources" count={watches.length} />
    </nav>
  </header>
}

// Navigate within a long archive without replacing Telegram's launch fragment.
function Shortcut({ target, label, count }: { target: string; label: string; count: number }) {
  return <button type="button" className="link" aria-controls={target} onClick={() => {
    const section = document.getElementById(target)
    section?.focus({ preventScroll: true })
    section?.scrollIntoView()
  }}>{label} ({count})</button>
}
