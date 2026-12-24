import { lazy, Suspense, useEffect, useRef, useState, type DragEvent, type ReactNode } from 'react'
import type { ActionFields, ActionResult, GalleryArchive, Media, PostDetailPage } from '../api'
import { Thumbnail, thumbnailUrl } from '../components/Thumbnail'
import { Badge } from '../components/Badge'
import { ClearedArtwork } from '../components/ClearedArtwork'
import { nsfwOverrideLabel, ratingLabel } from '../labels'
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
  merge: 'M4 5h6v14H4z M14 5h6v14h-6z',
  check: 'M5 12l4 4L19 6',
  compress: 'M4 4l5 5 M4 9h5V4 M20 4l-5 5 M20 9h-5V4 M4 20l5-5 M4 15h5v5 M20 20l-5-5 M20 15h-5v5',
  more: 'M5 12h.01 M12 12h.01 M19 12h.01',
  undo: 'M9 7 4 12l5 5 M4 12h10a6 6 0 0 1 6 6',
  warning: 'M12 3 2.5 20h19L12 3Z M12 9v5 M12 17h.01',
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

function formatArtworkSize(kib: number) {
  if (kib < 1024) return kib + ' KiB'
  const mib = kib / 1024
  return (mib >= 10 ? mib.toFixed(0) : mib.toFixed(1)) + ' MiB'
}

/**
 * Explain the same media limits the publisher enforces. The tile uses these
 * for its warning accent, so a red edge always has a reason on hover/focus.
 */
function artworkProblems(item: Media, postId: number) {
  const problems: string[] = []
  if (item.is_video) {
    if (item.over_upload_limit) {
      problems.push(item.can_compress_video && !item.remote_only
        ? "Video exceeds Telegram's upload limit. Use Fit video to Telegram to make a smaller copy."
        : "Video exceeds Telegram's upload limit.")
    }
  } else if (item.over_photo_limit || item.over_upload_limit) {
    const width = item.width ?? 0
    const height = item.height ?? 0
    const longest = Math.max(width, height)
    const shortest = Math.min(width, height)
    if (width === 0 || height === 0) {
      problems.push('The image has invalid dimensions.')
    } else if (width + height > 10_000) {
      problems.push(`Width and height total ${width + height} px; Telegram's photo limit is 10,000 px combined.`)
    } else if (shortest > 0 && longest > shortest * 20) {
      problems.push(`Aspect ratio is ${(longest / shortest).toFixed(1)}:1; Telegram's photo limit is 20:1.`)
    } else if (item.can_compress) {
      problems.push('File is too large for a Telegram photo. Use Compress image with Fit to Telegram or choose a lower JPEG quality.')
    } else {
      problems.push("File exceeds Telegram's photo limits and cannot be compressed in this format.")
    }
  }
  if (item.remote_only && !item.can_open_full_size) {
    problems.push(`Full-size file unavailable — try: nujijushi storage restore --post ${postId}.`)
  }
  return problems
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
  const [open, setOpen] = useState<string>()
  const [viewing, setViewing] = useState<number | null>(null)
  const [busy, setBusy] = useState(false)
  const [dragTarget, setDragTarget] = useState<number>()
  const dragging = useRef<number>(undefined)
  // Sensitive artwork stays covered until the curator asks for each item;
  // the reveal lives here so a quiet reload does not re-cover the gallery.
  const [revealedSensitive, setRevealedSensitive] = useState<Set<number>>(new Set())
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
        {ordered.map((item, index) => {
          const problems = artworkProblems(item, post.id)
          const mediaName = item.is_video ? 'Video' : 'Image'
          const position = index + 1
          const selectedForMerge = selected.has(item.id)
          const compressionKey = item.id + '-compression'
          const moreKey = item.id + '-more'
          const canFitVideo = item.is_video && item.can_compress_video && !item.remote_only
          const hasCompression = item.can_compress || canFitVideo || item.compressed
          const compressionTip = item.can_compress
            ? "Compress image — fit it to Telegram's photo limits or choose an exact JPEG quality."
            : canFitVideo
              ? 'Fit video to Telegram — create an H.264/AAC copy sized for upload.'
              : 'Undo compression — restore the retained original.'
          return <figure
            key={item.id}
            id={'media-' + position}
            data-media-id={item.id}
            data-hidden={item.hidden || undefined}
            data-selected={selectedForMerge || undefined}
            data-warning={problems.length > 0 ? '' : undefined}
            data-open={open === compressionKey || open === moreKey ? '' : undefined}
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
              <GalleryPreview item={item} position={position} thumbnailsOnly={thumbnailsOnly}
                postId={post.id}
                sensitive={post.nsfw}
                revealed={revealedSensitive.has(item.id)}
                onReveal={() => setRevealedSensitive((current) => {
                  if (current.has(item.id)) return current
                  const next = new Set(current)
                  next.add(item.id)
                  return next
                })}
                onRevealed={desktopMotion && reveal?.id === item.id ? () => {
                  setCompression((current) => current === compression ? undefined : current)
                } : undefined}
                onOpen={() => setViewing(index)}
              />
              <div className="artwork-controls" data-media-controls="">
                {item.can_select && <div className="artwork-corner" data-corner="top-left">
                  <button type="button"
                    className="artwork-corner-button artwork-corner-button--merge"
                    role="switch" aria-checked={selectedForMerge}
                    aria-label={`Include image ${position} in merge`}
                    aria-describedby={`artwork-merge-tip-${item.id}`}
                    disabled={editing} onClick={() => toggleSelection(item.id)}>
                    <ArtworkIcon name={selectedForMerge ? 'check' : 'merge'} />
                  </button>
                  <span className="artwork-tooltip" role="tooltip" id={`artwork-merge-tip-${item.id}`}>
                    {selectedForMerge
                      ? 'Included in merge — click to remove this image from the selection.'
                      : 'Include in merge — select still images of the same height, then choose Merge side by side.'}
                  </span>
                </div>}
                {hasCompression && <ArtworkCornerMenu
                  id={`artwork-compression-${item.id}`}
                  label={`${mediaName} ${position} compression options`}
                  tip={compressionTip}
                  icon={item.compressed && !item.can_compress && !canFitVideo ? 'undo' : 'compress'}
                  tone="compress" corner="top-right"
                  open={open === compressionKey}
                  setOpen={(show) => setOpen((current) => show ? compressionKey : current === compressionKey ? undefined : current)}
                  disabled={commandsDisabled}>
                  {item.can_compress && <>
                    <p className="artwork-popover-heading">Compress image</p>
                    {command('compress', 'Compress', { media_id: item.id }, <CompressionOptions />, ({ job_ids }) => {
                      const jobId = job_ids[0]
                      const slot = media.findIndex(({ id }) => id === item.id)
                      if (desktopMotion && jobId && slot >= 0) setCompression({ jobId, slot, hashes: media.map(({ hash }) => hash) })
                    })}
                  </>}
                  {canFitVideo && <>
                    <p className="hint">Creates an H.264/AAC MP4 up to 50 MB (or a lower configured limit), keeps the original, and may lower the quality of long videos.</p>
                    {!item.compressed && command('compress_video', 'Fit video to Telegram', { media_id: item.id })}
                  </>}
                  {item.compressed && command('undo_compression', 'Undo compression', { media_id: item.id })}
                </ArtworkCornerMenu>}
                <ActionForm action={endpoint} fields={{ gallery_version, media_id: item.id }} onBusyChange={setBusy}
                  className="artwork-corner artwork-corner--hide" data-corner="bottom-left" data-media-controls="">
                  <button type="submit" name="action" value={item.hidden ? 'restore' : 'hide'}
                    className="artwork-corner-button artwork-corner-button--hide"
                    data-active={item.hidden || undefined}
                    aria-label={`${item.hidden ? 'Restore' : 'Hide'} ${mediaName.toLowerCase()} ${position} ${item.hidden ? 'to' : 'from'} outgoing copies`}
                    aria-describedby={`artwork-hide-tip-${item.id}`} disabled={commandsDisabled}>
                    <ArtworkIcon name={item.hidden ? 'restore' : 'hide'} />
                  </button>
                  <span className="artwork-tooltip" role="tooltip" id={`artwork-hide-tip-${item.id}`}>
                    {item.hidden
                      ? 'Restore to outgoing copies — the original has stayed in the archive.'
                      : 'Hide from outgoing copies — the original stays in the archive.'}
                  </span>
                </ActionForm>
                <ArtworkCornerMenu
                  id={`artwork-options-${item.id}`}
                  label={`${mediaName} ${position} options`}
                  tip="More actions — move this tile, undo a merge, or always hide it for this author."
                  icon="more" tone="more" corner="bottom-right"
                  open={open === moreKey}
                  setOpen={(show) => setOpen((current) => show ? moreKey : current === moreKey ? undefined : current)}
                  disabled={editing}>
                  <p className="artwork-popover-heading">More actions</p>
                  {item.undo_id != null && <div onClick={() => setOpen(undefined)}>
                    {command('undo', 'Undo merge', { merge_id: item.undo_id })}
                  </div>}
                  {ordered.length > 1 && <div className="artwork-order">
                    <button type="button" className="ghost artwork-menu-action" aria-label="Move earlier"
                      disabled={editing || index === 0}
                      onClick={() => { setOpen(undefined); move(item.id, index - 1) }}>
                      <ArtworkIcon name="earlier" /> Move earlier
                    </button>
                    <button type="button" className="ghost artwork-menu-action" aria-label="Move later"
                      disabled={editing || index === ordered.length - 1}
                      onClick={() => { setOpen(undefined); move(item.id, index + 1) }}>
                      <ArtworkIcon name="later" /> Move later
                    </button>
                  </div>}
                  <ActionForm action="/recurring" fields={{ post_id: post.id, blob_hash: item.hash }} onBusyChange={setBusy}
                    className="artwork-recurring">
                    <button type="submit" className="ghost artwork-menu-action"
                      aria-label={`Always hide ${mediaName.toLowerCase()} ${position} for this author`}
                      title="Always hide this image for this author"
                      disabled={commandsDisabled}>
                      <ArtworkIcon name="recurring" /> Always hide for this author
                    </button>
                  </ActionForm>
                </ArtworkCornerMenu>
                {problems.length > 0 && <span className="artwork-warning" tabIndex={0} role="note"
                  aria-label="Artwork warning" aria-describedby={`artwork-warning-tip-${item.id}`}>
                  <ArtworkIcon name="warning" />
                  <span className="artwork-tooltip" role="tooltip" id={`artwork-warning-tip-${item.id}`}>
                    {problems.map((problem) => <span key={problem}>{problem}</span>)}
                  </span>
                </span>}
              </div>
              <div className="artwork-hover-info">
                <span className="artwork-hover-format">{item.ext}</span>
                <span>{item.width ?? '—'}×{item.height ?? '—'}</span>
                <span>{formatArtworkSize(item.kib)}</span>
              </div>
            </div>
            {(item.archive_ids.length > 0 || item.hidden) && <figcaption className="hint">
              {item.archive_ids.length > 0 && <span className="artwork-archive-badges">
                {item.archive_ids.map((id) => {
                  const label = labels.get(id)
                  return label ? <Badge key={id} tone="accent" className="artwork-archive" data-archive-id={id}
                    title={'Archive: ' + label} aria-label={'Archive ' + label}>{label}</Badge> : null
                })}
              </span>}
              {item.hidden && <Badge tone="amber">Hidden from outgoing copies</Badge>}
            </figcaption>}
          </figure>
        })}
      </div>}
    <ImageViewer items={ordered} index={viewing} onChange={setViewing} onClose={() => setViewing(null)}
      sensitive={post.nsfw} />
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

function ImageViewer({ items, index, onChange, onClose, sensitive }: {
  items: Media[]
  index: number | null
  onChange: (index: number) => void
  onClose: () => void
  sensitive: boolean
}) {
  const body = useRef<HTMLDivElement>(null)
  const closeButton = useRef<HTMLButtonElement>(null)
  const opener = useRef<HTMLElement | null>(null)
  const [revealed, setRevealed] = useState<Set<number>>(new Set())
  const open = index != null

  useEffect(() => {
    if (!open) return
    // Each open starts from the consent cover again, even for revealed tiles.
    setRevealed(new Set())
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
  // A sensitive item loads nothing until the curator presses Show; the
  // cover replaces the media element instead of hiding it.
  const covered = sensitive && !revealed.has(index)
  return <div className="image-viewer" role="dialog" aria-modal="true" aria-label="Artwork preview">
    <div className="image-viewer-backdrop" onClick={onClose} />
    <div className="image-viewer-body" ref={body}>
      <button ref={closeButton} type="button" className="image-viewer-close" aria-label="Close preview" onClick={onClose}>×</button>
      {index > 0 && <button type="button" className="image-viewer-prev" aria-label="Previous image"
        onClick={() => onChange(index - 1)}>‹</button>}
      {covered
        ? <div className="image-viewer-cover">
          <p className="hint">Sensitive artwork</p>
          <button type="button" className="small" onClick={() => setRevealed((current) => {
            const next = new Set(current)
            next.add(index)
            return next
          })}>Show artwork</button>
        </div>
        : item.is_video
          ? <video className="image-viewer-media" src={mediaUrl} controls autoPlay={false} />
          : <img className="image-viewer-media" src={mediaUrl} alt="" draggable={false} />}
      {index < items.length - 1 && <button type="button" className="image-viewer-next" aria-label="Next image"
        onClick={() => onChange(index + 1)}>›</button>}
      <div className="image-viewer-bar">
        <span>{index + 1} / {items.length}</span>
        <span>{item.width}×{item.height} · {item.kib} KiB</span>
        {!covered && <a href={mediaUrl} target="_blank" rel="noopener noreferrer">Open original in new tab ↗</a>}
      </div>
    </div>
  </div>
}

function GalleryPreview({ item, position, thumbnailsOnly, postId, sensitive, revealed, onReveal, onRevealed, onOpen }: {
  item: Media; position: number; thumbnailsOnly: boolean
  postId: number; sensitive: boolean; revealed: boolean; onReveal: () => void; onRevealed?: () => void; onOpen?: () => void
}) {
  const image = useRef<HTMLImageElement>(null)
  const mediaUrl = appUrl('/media/' + item.hash)
  const openLabel = `Open ${item.is_video ? 'video' : 'image'} ${position} at full size`
  const dimensions = { width: item.width ?? undefined, height: item.height ?? undefined }
  // A sensitive item shows its thumbnail behind a consent cover; the
  // full-size file only loads after the curator presses Show.
  if (sensitive && !revealed) {
    return <div className="sensitive-gallery" data-covered>
      <img loading="lazy" decoding="async"
        src={item.thumb ? thumbnailUrl(item.thumb) : mediaUrl}
        alt="" draggable={false} />
      <button type="button" className="small sensitive-gallery-toggle"
        aria-label={`Show NSFW ${item.is_video ? 'video' : 'image'} ${position} for post #${postId}`}
        onClick={onReveal}>Show</button>
    </div>
  }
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

function ArtworkCornerMenu({ id, label, tip, icon, tone, corner, open, setOpen, disabled, children }: {
  id: string; label: string; tip: string; icon: keyof typeof artworkIconPaths
  tone: 'compress' | 'more'; corner: 'top-right' | 'bottom-right'
  open: boolean; setOpen: (open: boolean) => void; disabled?: boolean; children: ReactNode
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
  const tipId = id + '-tip'
  return <div ref={container} data-media-controls="" className="artwork-corner" data-corner={corner}
    onKeyDown={(event) => {
      if (event.key !== 'Escape' || !open) return
      event.stopPropagation()
      setOpen(false)
      button.current?.focus()
    }}>
    <button ref={button} type="button" className={`artwork-corner-button artwork-corner-button--${tone}`}
      aria-label={label} aria-expanded={open} aria-controls={id} aria-describedby={tipId}
      disabled={disabled} onClick={() => setOpen(!open)}>
      <ArtworkIcon name={icon} />
    </button>
    <span id={tipId} className="artwork-tooltip" role="tooltip">{tip}</span>
    <div id={id} className="artwork-popover" hidden={!open} role="group" aria-label={label}>
      {children}
    </div>
  </div>
}
