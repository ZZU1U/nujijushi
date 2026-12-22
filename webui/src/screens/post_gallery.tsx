import { lazy, Suspense, useEffect, useRef, useState, type DragEvent, type ReactNode } from 'react'
import type { ActionFields, ActionResult, GalleryArchive, Media, PostDetailPage } from '../api'
import { Thumbnail, thumbnailUrl } from '../components/Thumbnail'
import { Badge } from '../components/Badge'
import { ClearedArtwork } from '../components/ClearedArtwork'
import { nsfwOverrideLabel, ratingLabel } from '../labels'
import { Switch } from '../components/Switch'
import { useThumbnailsOnly } from '../preferences'
import { appUrl } from '../paths'
import { ActionForm, JobProgress, externalUrl, useCan } from '../ui'
import { CompressionOptions } from '../admin-ui/CompressionOptions'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'
import { formatDateTime } from '../time'
import type { PostAutosave } from './post_autosave'

const RefineFrame = lazy(() => import('../admin-ui/react-bits/RefineFrame').catch(() => ({ default: () => null })))

const artworkIconPaths = {
  earlier: 'M19 12H5 M12 5l-7 7 7 7',
  later: 'M5 12h14 M12 5l7 7-7 7',
  hide: 'M3 3l18 18 M6.5 7.5C4.8 8.6 3.3 10.1 2 12c2.7 4 6 6 10 6 1.4 0 2.7-.2 3.9-.8 M10 6.2c.6-.1 1.3-.2 2-.2 4 0 7.3 2 10 6-1.1 1.6-2.3 2.9-3.6 3.9',
  restore: 'M2 12c2.7-4 6-6 10-6s7.3 2 10 6c-2.7 4-6 6-10 6s-7.3-2-10-6Z M14.5 12a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z',
  recurring: 'M4.9 4.9l14.2 14.2 M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20Z',
}

/**
 * Archive names identify where a tile came from, but two imports can carry the
 * same ZIP name. The snapshot id only appears when it is needed to tell them apart.
 */
function archiveLabels(archives: GalleryArchive[]) {
  const names = new Map<string, number>()
  for (const archive of archives) names.set(archive.name, (names.get(archive.name) ?? 0) + 1)
  return new Map(archives.map((archive) => [archive.id,
    names.get(archive.name)! > 1 ? `${archive.name} (#${archive.id})` : archive.name]))
}

interface Compression {
  jobId: number
  slot: number
  hashes: string[]
}

export function PostGallery({ data, editor, wide = false }: { data: PostDetailPage; editor: PostAutosave; wide?: boolean }) {
  const { post, media, media_total, outgoing_count, merge_job, submitter, gallery_version, deliveries } = data
  const canCurate = useCan('curate')
  const archives = data.gallery_archives
  const labels = archiveLabels(archives)
  const [selected, setSelected] = useState(new Set<number>())
  const [thumbnailsOnly] = useThumbnailsOnly()
  const desktopMotion = useDesktopMotion()
  const [compression, setCompression] = useState<Compression>()
  const [open, setOpen] = useState<number>()
  const [viewing, setViewing] = useState<number | null>(null)
  const [busy, setBusy] = useState(false)
  const [dragTarget, setDragTarget] = useState<number>()
  const dragging = useRef<number>(undefined)
  const canonical = new Map(media.map((item) => [item.id, item]))
  const ordered = editor.order?.length === media.length && editor.order.every((id) => canonical.has(id))
    ? editor.order.map((id) => canonical.get(id)!) : media
  const endpoint = '/posts/' + post.id + '/media'
  const selectedItems = ordered.filter((item) => item.can_select && selected.has(item.id))
  const editing = busy || Boolean(merge_job?.active) || !canCurate
  const commandsDisabled = editing || Boolean(editor.order)
  const compressionDone = compression && merge_job?.id === compression.jobId && merge_job.state === 'done'
  // Rebuilding the gallery can replace every media ID. Match the changed slot by its hashes.
  const reveal = compressionDone && media.length === compression.hashes.length
    && media.every((item, index) => index === compression.slot
      ? item.compressed && item.hash !== compression.hashes[index]
      : item.hash === compression.hashes[index])
    ? media[compression.slot] : undefined

  useEffect(() => {
    if (!compression) return
    if (!desktopMotion || (merge_job && merge_job.id > compression.jobId)
      || (merge_job?.id === compression.jobId && !merge_job.active && !reveal)) setCompression(undefined)
  }, [compression, desktopMotion, merge_job, reveal])

  function move(source: number, target: number) {
    const ids = ordered.map((item) => item.id)
    const index = ids.indexOf(source)
    if (editing || target < 0 || target >= ids.length || index < 0 || index === target) return
    ids.splice(index, 1)
    ids.splice(target, 0, source)
    editor.reorder(ids)
  }

  function startDrag(event: DragEvent, id: number) {
    if (editing || (event.target instanceof Element && event.target.closest('[data-media-controls]'))) {
      event.preventDefault()
      return
    }
    setOpen(undefined)
    dragging.current = id
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', String(id))
  }

  function endDrag() {
    dragging.current = undefined
    setDragTarget(undefined)
  }

  function toggleSelection(id: number) {
    if (!canCurate) return
    setSelected((previous) => {
      const next = new Set(previous)
      if (!next.delete(id)) next.add(id)
      return next
    })
  }

  function command(name: string, label: string, fields: ActionFields, options?: ReactNode,
    onSaved?: (result: ActionResult) => void) {
    return <ActionForm action={endpoint} fields={{ ...fields, gallery_version }} onBusyChange={setBusy} feedback="inline" onSaved={onSaved}>
      {options}
      <button type="submit" name="action" value={name} className="small ghost" disabled={commandsDisabled}>{label}</button>
    </ActionForm>
  }

  return <section className="panel" id="media-tools">
    {wide && <div aria-hidden="true" className="post-gallery-editor-space" />}
    <div className="post-panel-heading">
      <h2>Artwork <span className="hint">{media.length} {media.length === 1 ? 'item' : 'items'} · {media_total}</span></h2>
      {media.some((item) => item.can_compress) && <details className="gallery-batch">
        <summary>Compress all images</summary>
        {command('compress_all', 'Compress all', {}, <CompressionOptions />)}
      </details>}
    </div>
    {archives.length > 0 && <div className="gallery-archives" role="group" aria-label="Archive visibility">
      <p className="hint">Archive controls affect outgoing copies only; original files stay in the archive.</p>
      <ul className="gallery-archive-list">
        {archives.map((archive) => {
          const label = labels.get(archive.id) ?? archive.name
          return <li key={archive.id} className="gallery-archive" data-archive-id={archive.id}>
            <span className="gallery-archive-name">{label}</span>
            <span className="hint">{archive.hidden_count} of {archive.count} hidden</span>
            {archive.count > 0 && <ActionForm action={endpoint} fields={{ gallery_version, archive_id: archive.id }}
              onBusyChange={setBusy} feedback="inline" className="gallery-archive-actions">
              {archive.hidden_count < archive.count && <button type="submit" name="action" value="hide_archive"
                className="small ghost" aria-label={`Hide archive ${label} from outgoing copies`}
                disabled={commandsDisabled}>Hide archive</button>}
              {archive.hidden_count > 0 && <button type="submit" name="action" value="restore_archive"
                className="small ghost" aria-label={`Restore archive ${label} to outgoing copies`}
                disabled={commandsDisabled}>Restore archive</button>}
            </ActionForm>}
          </li>
        })}
      </ul>
    </div>}
    {deliveries.length > 0 && <div className="post-deliveries">
      <span className="hint">Posted on Telegram</span>
      {deliveries.map(({ channel_id, channel, url }) => <a key={channel_id} href={url} target="_blank" rel="noopener noreferrer"
        aria-label={'View post in ' + channel + ' on Telegram'}>{channel}<span aria-hidden="true"> ↗</span></a>)}
    </div>}
    {merge_job && <div className="hint post-job-status"><JobProgress initial={merge_job} /></div>}
    {outgoing_count === 0 && media.length > 0 && <p className="hint">No outgoing media</p>}
    {data.can_merge && selectedItems.length > 0 && <ActionForm
      action={endpoint} id="merge-gallery" className="gallery-merge" feedback="inline" onBusyChange={setBusy}
      fields={{ gallery_version, ...Object.fromEntries(selectedItems.map(({ id }) => ['sel_' + id, 'on'])) }}
      onJobDone={() => setSelected(new Set())}>
      <span>{selectedItems.length} selected</span>
      <button type="submit" name="action" value="merge" className="small" disabled={commandsDisabled || selectedItems.length < 2}>Merge side by side</button>
      <button type="button" className="small ghost" onClick={() => setSelected(new Set())} disabled={editing}>Clear selection</button>
      <details className="post-inline-options">
        <summary>Merge output options</summary>
        <CompressionOptions merge />
      </details>
    </ActionForm>}
    {ordered.length === 0
      ? post.state === 'rejected'
        ? <ClearedArtwork detail />
        : <p className="hint">No media archived for this post.</p>
      :
      <div className="media-grid">
        {ordered.map((item, index) => <figure
          key={item.id}
          id={'media-' + (index + 1)}
          data-media-id={item.id}
          data-hidden={item.hidden || undefined}
          data-selected={selected.has(item.id) || undefined}
          data-drop-target={dragTarget === item.id || undefined}
          draggable={ordered.length > 1 && !editing}
          onDragStart={(event) => startDrag(event, item.id)}
          onDragOver={(event) => {
            if (dragging.current == null || editing) return
            event.preventDefault()
            event.dataTransfer.dropEffect = 'move'
            setDragTarget(item.id)
          }}
          onDrop={(event) => {
            if (dragging.current == null) return
            event.preventDefault()
            move(dragging.current, index)
            endDrag()
          }}
          onDragEnd={endDrag}>
          <div className="artwork-tile">
            <GalleryPreview item={item} position={index + 1} thumbnailsOnly={thumbnailsOnly}
              onOpen={() => setViewing(index)}
              onRevealed={desktopMotion && reveal?.id === item.id ? () => {
                setCompression((current) => current === compression ? undefined : current)
              } : undefined} />
            <MediaOptions item={item} position={index + 1} open={open === item.id}
              setOpen={(show) => setOpen((current) => show ? item.id : current === item.id ? undefined : current)}>
              {ordered.length > 1 && <div className="artwork-order">
                <button type="button" className="ghost artwork-icon-button" aria-label="Move earlier" title="Move earlier"
                  disabled={editing || index === 0} onClick={() => move(item.id, index - 1)}>
                  <ArtworkIcon name="earlier" />
                </button>
                <button type="button" className="ghost artwork-icon-button" aria-label="Move later" title="Move later"
                  disabled={editing || index === ordered.length - 1} onClick={() => move(item.id, index + 1)}>
                  <ArtworkIcon name="later" />
                </button>
              </div>}
              {item.can_select && <Switch label="Include in merge" ariaLabel={`Include image ${index + 1} in merge`}
                checked={selected.has(item.id)} onChange={() => toggleSelection(item.id)} disabled={editing} />}
              {item.can_compress && <details className="post-inline-options">
                <summary>Compress image</summary>
                {command('compress', 'Compress', { media_id: item.id }, <CompressionOptions />, ({ job_ids }) => {
                  const jobId = job_ids[0]
                  const slot = media.findIndex(({ id }) => id === item.id)
                  if (desktopMotion && jobId && slot >= 0) setCompression({ jobId, slot, hashes: media.map(({ hash }) => hash) })
                })}
              </details>}
              {item.is_video && item.can_compress_video && !item.compressed && !item.remote_only && <>
                <p className="hint">Creates an H.264/AAC MP4 up to 50 MB (or a lower configured limit), keeps the original, and may lower the quality of long videos.</p>
                {command('compress_video', 'Fit video to Telegram', { media_id: item.id })}
              </>}
              {item.compressed
                ? command('undo_compression', 'Undo compression', { media_id: item.id })
                : item.undo_id != null && command('undo', 'Undo merge', { merge_id: item.undo_id })}
            </MediaOptions>
          </div>
          <figcaption className="hint">
            <span className="artwork-caption">
              <span>{item.ext} {item.width}×{item.height} · {item.kib} KiB</span>
              {item.archive_ids.length > 0 && <span className="artwork-archive-badges">
                {item.archive_ids.map((id) => {
                  const label = labels.get(id)
                  return label ? <Badge key={id} tone="accent" className="artwork-archive" data-archive-id={id}
                    title={'Archive: ' + label} aria-label={'Archive ' + label}>{label}</Badge> : null
                })}
              </span>}
              {item.hidden && <Badge tone="amber">Hidden from outgoing copies</Badge>}
            </span>
            <ActionForm action={endpoint} fields={{ gallery_version, media_id: item.id }} onBusyChange={setBusy}
              className="artwork-visibility" data-media-controls="">
              <button type="submit" name="action" value={item.hidden ? 'restore' : 'hide'} className="ghost artwork-icon-button"
                title={item.hidden ? 'Restore to outgoing copies' : 'Hide from outgoing copies'}
                aria-label={`${item.hidden ? 'Restore' : 'Hide'} ${item.is_video ? 'video' : 'image'} ${index + 1} ${item.hidden ? 'to' : 'from'} outgoing copies`}
                disabled={commandsDisabled}>
                <ArtworkIcon name={item.hidden ? 'restore' : 'hide'} />
              </button>
            </ActionForm>
            <ActionForm action="/recurring" fields={{ post_id: post.id, blob_hash: item.hash }} onBusyChange={setBusy}
              className="artwork-recurring" data-media-controls="">
              <button type="submit" className="ghost artwork-icon-button"
                title="Always hide this image for this author"
                aria-label={`Always hide ${item.is_video ? 'video' : 'image'} ${index + 1} for this author`}
                disabled={commandsDisabled}>
                <ArtworkIcon name="recurring" />
              </button>
            </ActionForm>
          </figcaption>
          {item.is_video
            ? item.over_upload_limit && <p className="hint">Exceeds the upload limit</p>
            : item.over_photo_limit && <p className="hint">Exceeds the photo upload limits</p>}
          {item.remote_only && !item.can_open_full_size &&
            <p className="hint">Full-size file unavailable · try: nujijushi storage restore --post {post.id}</p>}
        </figure>)}
      </div>}
    <ImageViewer items={ordered} index={viewing} onChange={setViewing} onClose={() => setViewing(null)} />
    <dl className="facts post-gallery-facts">
      {post.artist && <><dt>Artist</dt><dd>{post.artist_url
        ? <a href={externalUrl(post.artist_url)} target="_blank">{post.artist}</a> : post.artist}</dd></>}
      {post.url && <><dt>Source</dt><dd><a href={externalUrl(post.url)} target="_blank">Open original post</a></dd></>}
      <dt>Rating</dt><dd><Badge tone={post.nsfw ? 'red' : 'green'}>{ratingLabel(post.rating)}</Badge>
        {' '}<span className="hint">override: {nsfwOverrideLabel(post.nsfw_override)}</span></dd>
      <dt>Imported</dt><dd className="hint">{formatDateTime(post.imported_at)}{submitter && <> · via Telegram {submitter.label}
        {!submitter.admin && <> <Badge tone="amber">Guest</Badge></>}</>}</dd>
    </dl>
  </section>
}

function ArtworkIcon({ name }: { name: keyof typeof artworkIconPaths }) {
  return <svg aria-hidden="true" focusable="false" width="18" height="18" viewBox="0 0 24 24"
    fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
    <path d={artworkIconPaths[name]} />
  </svg>
}

function ImageViewer({ items, index, onChange, onClose }: {
  items: Media[]
  index: number | null
  onChange: (index: number) => void
  onClose: () => void
}) {
  const body = useRef<HTMLDivElement>(null)
  const closeButton = useRef<HTMLButtonElement>(null)
  const opener = useRef<HTMLElement | null>(null)
  const open = index != null

  useEffect(() => {
    if (!open) return
    opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const previous = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    closeButton.current?.focus()
    return () => {
      document.body.style.overflow = previous
      opener.current?.focus()
    }
  }, [open])

  useEffect(() => {
    if (!open || index == null) return
    const key = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      } else if (event.key === 'ArrowLeft' && index > 0) {
        event.preventDefault()
        onChange(index - 1)
      } else if (event.key === 'ArrowRight' && index < items.length - 1) {
        event.preventDefault()
        onChange(index + 1)
      } else if (event.key === 'Tab' && body.current) {
        const focusable = [...body.current.querySelectorAll<HTMLElement>('button, a[href]')]
          .filter((element) => !element.hasAttribute('disabled'))
        const first = focusable[0]
        const last = focusable[focusable.length - 1]
        if (!first || !last) return
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault()
          last.focus()
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault()
          first.focus()
        }
      }
    }
    document.addEventListener('keydown', key)
    return () => document.removeEventListener('keydown', key)
  }, [open, index, items.length, onChange, onClose])

  if (index == null) return null
  const item = items[index]
  if (!item) return null
  const mediaUrl = appUrl('/media/' + item.hash)
  return <div className="image-viewer" role="dialog" aria-modal="true" aria-label="Artwork preview">
    <div className="image-viewer-backdrop" onClick={onClose} />
    <div className="image-viewer-body" ref={body}>
      <button ref={closeButton} type="button" className="image-viewer-close" aria-label="Close preview" onClick={onClose}>×</button>
      {index > 0 && <button type="button" className="image-viewer-prev" aria-label="Previous image"
        onClick={() => onChange(index - 1)}>‹</button>}
      {item.is_video
        ? <video className="image-viewer-media" src={mediaUrl} controls autoPlay={false} />
        : <img className="image-viewer-media" src={mediaUrl} alt="" draggable={false} />}
      {index < items.length - 1 && <button type="button" className="image-viewer-next" aria-label="Next image"
        onClick={() => onChange(index + 1)}>›</button>}
      <div className="image-viewer-bar">
        <span>{index + 1} / {items.length}</span>
        <span>{item.width}×{item.height} · {item.kib} KiB</span>
        <a href={mediaUrl} target="_blank" rel="noopener noreferrer">Open original in new tab ↗</a>
      </div>
    </div>
  </div>
}

function GalleryPreview({ item, position, thumbnailsOnly, onRevealed, onOpen }: {
  item: Media; position: number; thumbnailsOnly: boolean; onRevealed?: () => void; onOpen?: () => void
}) {
  const image = useRef<HTMLImageElement>(null)
  const mediaUrl = appUrl('/media/' + item.hash)
  const openLabel = `Open ${item.is_video ? 'video' : 'image'} ${position} at full size`
  const dimensions = { width: item.width ?? undefined, height: item.height ?? undefined }
  // Keep the gallery on local thumbnails after reclamation. Only a click
  // should read the full-size file from a storage sink.
  if (item.remote_only) {
    const preview = <Thumbnail hash={item.thumb} {...dimensions} alt="" draggable={false} />
    return <div className="artwork-tile-media remote-only" data-remote-only>
      {item.can_open_full_size ? <a href={mediaUrl} target="_blank" rel="noopener noreferrer" draggable={false}
        aria-label={openLabel} onClick={(event) => {
          if (!onOpen || event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return
          event.preventDefault()
          onOpen()
        }}>{preview}</a> : preview}
      <span className="media-remote-badge">Remote only</span>
    </div>
  }
  if (item.is_video && !thumbnailsOnly) {
    return <video controls preload="none" poster={thumbnailUrl(item.thumb)} src={mediaUrl} />
  }
  return <>
    <a href={mediaUrl} target="_blank" rel="noopener noreferrer" draggable={false} aria-label={openLabel}
      onClick={(event) => {
        if (!onOpen || event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return
        event.preventDefault()
        onOpen()
      }}>
      {thumbnailsOnly
        ? <Thumbnail ref={image} hash={item.thumb} {...dimensions} alt="" draggable={false} />
        : <img ref={image} loading="lazy" decoding="async" src={mediaUrl} {...dimensions} alt="" draggable={false} />}
    </a>
    {onRevealed && <Suspense fallback={null}>
      <RefineFrame key={thumbnailsOnly ? item.thumb : mediaUrl} image={image} onSettled={onRevealed} />
    </Suspense>}
  </>
}

function MediaOptions({ item, position, open, setOpen, children }: {
  item: Media; position: number; open: boolean; setOpen: (open: boolean) => void; children: ReactNode
}) {
  const container = useRef<HTMLDivElement>(null)
  const button = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (!open) return
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !container.current?.contains(event.target)) setOpen(false)
    }
    document.addEventListener('pointerdown', outside)
    return () => document.removeEventListener('pointerdown', outside)
  }, [open, setOpen])
  const label = (item.is_video ? 'Video ' : 'Image ') + position + ' options'
  return <div ref={container} data-media-controls="" className="artwork-options"
    onKeyDown={(event) => {
      if (event.key !== 'Escape' || !open) return
      event.stopPropagation()
      setOpen(false)
      button.current?.focus()
    }}>
    <button ref={button} type="button" className="artwork-options-button" aria-label={label}
      aria-expanded={open} aria-controls={'artwork-options-' + item.id} onClick={() => setOpen(!open)}>
      <span aria-hidden="true">⋯</span>
    </button>
    <div id={'artwork-options-' + item.id} className="artwork-popover" hidden={!open} role="group" aria-label={label}>
      {children}
    </div>
  </div>
}
