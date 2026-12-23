import { useState, type FormEvent } from 'react'
import { ActionForm, useActions, PageLink, useCan, useIsOwner } from '../ui'
import { ChannelSelect } from '../components/ChannelSelect'
import { InfoTip } from '../components/InfoTip'
import { OperationResults, type OperationResult } from '../components/OperationResults'
import { Switch } from '../components/Switch'
import { Badge } from '../components/Badge'
import {
  api, expired, friendly,
  type CleanupPreview, type Job, type PrunePreview, type RejectedMediaPreview, type SettingsPage, type SystemInfo,
} from '../api'
import { useGridDensity, useThumbnailsOnly, type GridDensity } from '../preferences'
import { plural } from '../utils'
import { jobStateLabel } from '../labels'
import { formatDateTime, formatShortDateTime } from '../time'
import { SettingsStorage } from './settings_storage'
import { ConfigEditorPanel } from './settings_config'
import { SettingsApproval } from './settings_approval'

const archiveBytes = new Intl.NumberFormat(undefined, { notation: 'compact', style: 'unit', unit: 'byte' })
const thumbnailPreference = 'Use thumbnails for media previews'

const baseSections = [
  ['defaults', 'Defaults'],
  ['appearance', 'This browser'],
  ['storage', 'Storage usage'],
  ['maintenance', 'Maintenance'],
  ['system', 'System'],
]

export function Settings({ data }: { data: SettingsPage }) {
  const { channels, default_channel, system } = data
  const [thumbnailsOnly, setThumbnailsOnly] = useThumbnailsOnly()
  const [gridDensity, setGridDensity] = useGridDensity()
  const isOwner = useIsOwner()
  const sections = isOwner
    ? [
        ...baseSections.slice(0, 2),
        ['configuration', 'Configuration'],
        ['approval-model', 'Approval model'],
        ...baseSections.slice(2),
      ]
    : baseSections
  return <>
    <div className="settings-toolbar">
      <h1>Settings</h1>
      <nav className="settings-nav" aria-label="Settings sections">
        {sections.map(([id, label]) => <a key={id} href={'#' + id}>{label}</a>)}
      </nav>
    </div>

    <div className="settings-grid">
      <section className="panel settings-section" id="defaults">
        <div className="panel-heading">
          <h2>Defaults</h2>
          <InfoTip label="About queue defaults">
            <p>A new queue item goes to this channel unless you pick another destination.</p>
            <p>Channel schedules, NSFW policy and spacing live under
              {' '}<PageLink href="/channels">Channels</PageLink>.</p>
          </InfoTip>
        </div>
        <ActionForm action="/settings" dirtyGuard>
          <label>Default queue channel
            <ChannelSelect channels={channels} defaultValue={default_channel ?? ''} name="channel" emptyLabel="No default" />
          </label>
          <div className="field-hint"><PageLink href="/channels">Manage channels →</PageLink></div>
          <div className="form-actions"><button type="submit">Save defaults</button></div>
        </ActionForm>
      </section>

      <section className="panel settings-section" id="appearance">
        <div className="panel-heading">
          <h2>This browser</h2>
          <InfoTip label="About browser preferences">
            <p>Keeps full-resolution media unloaded in the post gallery; click a preview to open the
              original when needed.</p>
            <p>The post grid density controls how many cards fit per row in Posts and artist archives.</p>
            <p>This preference is stored in this browser, not in the archive.</p>
          </InfoTip>
        </div>
        <div className="setting-row">
          <strong>{thumbnailPreference}</strong>
          <Switch checked={thumbnailsOnly} onChange={setThumbnailsOnly} ariaLabel={thumbnailPreference} />
        </div>
        <div className="setting-row">
          <strong>Post grid density</strong>
          <select aria-label="Post grid density" value={gridDensity}
            onChange={(event) => setGridDensity(event.target.value as GridDensity)}>
            <option value="compact">Compact</option>
            <option value="standard">Standard</option>
            <option value="large">Large</option>
          </select>
        </div>
      </section>
    </div>

    <ConfigEditorPanel />
    {isOwner && <SettingsApproval />}
    <SettingsStorage />
    <Maintenance data={data} />
    <SystemPanel system={system} />
  </>
}

function Maintenance({ data }: { data: SettingsPage }) {
  return <section className="panel settings-section" id="maintenance">
    <h2>Maintenance</h2>
    <StorageUpload sinks={data.system.storage_sinks} />
    <StoragePrune job={data.prune_job} system={data.system} />
    <StorageCleanup job={data.cleanup_job} />
    <RejectedMedia job={data.rejected_media_job} />
    <DuplicateIndex />
  </section>
}

// One entry per stored job, reusing the Jobs page wording so the Settings
// summary cannot drift from the job it describes.
function latestRunEntry(title: string, job: Job): OperationResult {
  const tone = job.state === 'done' ? 'success'
    : job.state === 'failed' ? 'danger'
      : job.active ? 'active' : 'neutral'
  const when = job.active
    ? job.started_at
      ? 'Started ' + formatShortDateTime(job.started_at)
      : 'Queued ' + formatShortDateTime(job.created_at)
    : job.finished_at ? 'Finished ' + formatShortDateTime(job.finished_at) : null
  return {
    id: job.id,
    title,
    status: jobStateLabel(job.state),
    tone,
    message: job.message,
    meta: when ?? undefined,
    progress: job.active && job.total > 0 ? { completed: job.progress, total: job.total } : undefined,
    liveState: job.active ? job.state : undefined,
  }
}

// Manual upload of pending mirrors, moved here from the dashboard. Hidden without
// a configured sink because the job would have nothing to upload.
function StorageUpload({ sinks }: { sinks: string[] }) {
  if (sinks.length === 0) return null
  return <div className="settings-subsection">
    <h3>Pending uploads</h3>
    <InfoTip label="About pending mirror uploads">
      <p>Mirrors upload in the background. Queue a sweep now to upload waiting files without waiting
        for the worker's next pass.</p>
      <p>Files go to every configured sink ({sinks.join(', ')}). Uploading does not delete local copies.</p>
    </InfoTip>
    <div className="setting-row">
      <span className="hint">
        Queues a background job. <PageLink href="/jobs?kind=storage_drain">View storage jobs →</PageLink>
      </span>
      <ActionForm action="/storage/drain" fields={{ back: '/settings' }} feedback="inline">
        <button type="submit" className="small" title="queue an upload of the pending mirrors">Upload pending mirrors</button>
      </ActionForm>
    </div>
  </div>
}

function StoragePrune({ job, system }: { job: SettingsPage['prune_job']; system: SystemInfo }) {
  const page = useActions()
  const canStorage = useCan('storage')
  const retentionDays = system.storage_retention_days ?? 0
  const systemSinks = system.storage_restorable_sinks ?? []
  const [days, setDays] = useState(String(retentionDays > 0 ? retentionDays : 1))
  const [preview, setPreview] = useState<PrunePreview>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const currentJob = job && (page.jobs.get(job.id) ?? job)
  const active = currentJob?.active ?? false
  const sinks = preview?.restorable_sinks ?? systemSinks
  const noSinks = sinks.length === 0
  const report = preview?.report
  const keptLegacy = report?.kept_legacy ?? 0

  async function check(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canStorage) return
    setLoading(true)
    setError('')
    setPreview(undefined)
    try {
      setPreview(await api<PrunePreview>(
        '/storage/prune?older_than_days=' + encodeURIComponent(days) + '&limit=500'))
    } catch (reason) {
      if (expired(reason)) page.expire()
      else setError(friendly(reason))
    } finally {
      setLoading(false)
    }
  }

  const blocked = report ? [
    report.kept_mirroring > 0 ? plural(report.kept_mirroring, 'file') + ' still mirroring' : '',
    report.kept_shared > 0 ? plural(report.kept_shared, 'file') + ' shared with posts that still need them locally' : '',
    report.failed > 0 ? plural(report.failed, 'file') + ' failed to remove' : '',
  ].filter(Boolean) : []

  return <div className="settings-subsection">
    <h3>Reclaim mirrored media</h3>
    <InfoTip label="About reclaiming mirrored media">
      <p>Removes local copies of files that every enabled restorable sink has already recorded. Archive
        metadata and undo records stay, and no S3, WebDAV or local-sink objects are deleted: the remote
        copies remain and files can be restored later. This pass works whether or not automatic
        reclamation is on.</p>
      <p>A file qualifies only when every enabled restorable sink records the exact same role, hash and
        key, so a post with an unmirrored edit keeps the files its sinks do not have yet.</p>
      {retentionDays > 0
        ? <p>The worker reclaims eligible local copies every 6 hours for posts confirmed sent at least
          {' '}{plural(retentionDays, 'day')} ago. Change <code>[storage] prune_sent_after_days</code> in
          {' '}<code>config.toml</code>; turning it off stops future sweeps but does not bring files back.</p>
        : <p>Uploading to S3, WebDAV or a local folder mirrors the files and does not delete the local
          copies. Automatic reclamation is off by default; set
          {' '}<code>[storage] prune_sent_after_days</code> in <code>config.toml</code> to opt in. This page
          never enables it.</p>}
      <p>A file is reclaimed only after the post's latest confirmed send is at least the selected number
        of days old, no delivery or job for the post is in flight, every enabled restorable sink has
        completed the upload, and a restored post has been local for 14 days.</p>
    </InfoTip>
    <div className="setting-row">
      <strong>Automatic reclamation</strong>
      <Badge tone={retentionDays > 0 ? 'green' : undefined}>
        {retentionDays > 0 ? 'After ' + plural(retentionDays, 'day') : 'Off'}
      </Badge>
    </div>
    {noSinks
      ? <p className="hint">
        Reclamation is unavailable because no restorable sink is enabled. Enable a local, WebDAV or S3
        sink, then run <code>nujijushi storage sync --refresh</code> so the ledger records the files
        before the local copies can be removed.
      </p>
      : <p className="hint">Restorable sinks checked: {sinks.join(', ')}.</p>}
    <form className="post-tool-row" onSubmit={check}>
      <label htmlFor="settings-prune-days">Days since latest confirmed send to reclaim</label>
      <div className="settings-control-row">
        <input id="settings-prune-days" type="number" min="0" step="1" required value={days}
          aria-describedby="settings-prune-days-hint"
          disabled={!canStorage || loading || active}
          onChange={(event) => { setDays(event.target.value); setPreview(undefined) }} />
        <button type="submit" disabled={!canStorage || loading || active}>{loading ? 'Checking…' : 'Preview reclamation'}</button>
      </div>
      {!canStorage && <p className="permission-note hint" role="note">Read only — reclaiming media requires the <code>storage</code> permission.</p>}
      <p className="hint" id="settings-prune-days-hint">Use 0 to include recent confirmed sends. This does not change automatic reclamation.</p>
    </form>
    {error && <p role="alert" className="action-error">{error}</p>}
    {preview && report && <div aria-live="polite">
      <p>
        {plural(report.posts, 'eligible post')} · {plural(report.files + report.retries, 'file')} ·{' '}
        {archiveBytes.format(report.bytes)} reclaimable
      </p>
      {blocked.length > 0 && <p className="hint">{blocked.join(' · ')}</p>}
      {keptLegacy > 0 && <p className="hint">
        {plural(keptLegacy, 'post')} kept because a completed mirror has no exact file ledger
        entry. Run <code>nujijushi storage sync --refresh</code> to rebuild the ledger, then preview
        again; their local copies are not treated as safely remote until then.
      </p>}
      {!noSinks && report.posts === 0 && <p className="hint">No eligible candidates yet.</p>}
      <ActionForm action="/storage/prune" fields={preview.confirmation} onSaved={() => setPreview(undefined)}
        data-confirm="Reclaim the local copies of these mirrored files? Every enabled restorable sink keeps the remote originals and archive metadata; no S3 objects are deleted. Restore from a sink to bring a file back.">
        <button type="submit" className="danger" disabled={active || noSinks || report.posts === 0}>
          Reclaim local media
        </button>
      </ActionForm>
    </div>}
    {currentJob && <OperationResults headingLevel={4} title="Latest run"
      entries={[latestRunEntry('Reclaim mirrored media', currentJob)]} />}
    <p className="hint">Reclamation runs as a background job; follow it on <PageLink href="/jobs">Jobs</PageLink>.</p>
  </div>
}

function StorageCleanup({ job }: { job: SettingsPage['cleanup_job'] }) {
  const page = useActions()
  const canStorage = useCan('storage')
  const [days, setDays] = useState('30')
  const [preview, setPreview] = useState<CleanupPreview>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const currentJob = job && (page.jobs.get(job.id) ?? job)
  const active = currentJob?.active ?? false

  async function check(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canStorage) return
    setLoading(true)
    setError('')
    setPreview(undefined)
    try {
      setPreview(await api<CleanupPreview>('/storage/cleanup?older_than_days=' + encodeURIComponent(days)))
    } catch (reason) {
      if (expired(reason)) page.expire()
      else setError(friendly(reason))
    } finally {
      setLoading(false)
    }
  }

  return <div className="settings-subsection">
    <h3>Undo-history cleanup</h3>
    <InfoTip label="About undo-history cleanup">
      <p>Keeps the edited gallery of confirmed sent posts and removes the local originals and
        intermediate versions retained only for undo.</p>
      <p>This is not an offload to S3: it uploads nothing and deletes no remote objects, and it can
        remove undo originals before any sink has archived them.</p>
    </InfoTip>
    <form className="post-tool-row" onSubmit={check}>
      <label htmlFor="settings-cleanup-days">Days since latest confirmed send</label>
      <div className="settings-control-row">
        <input id="settings-cleanup-days" type="number" min="0" step="1" required value={days}
          disabled={!canStorage || loading || active}
          onChange={(event) => { setDays(event.target.value); setPreview(undefined) }} />
        <button type="submit" disabled={!canStorage || loading || active}>{loading ? 'Checking…' : 'Preview cleanup'}</button>
      </div>
      {!canStorage && <p className="permission-note hint" role="note">Read only — cleanup requires the <code>storage</code> permission.</p>}
    </form>
    {error && <p role="alert" className="action-error">{error}</p>}
    {preview && <div aria-live="polite">
      <p>{plural(preview.posts, 'eligible post')} · {plural(preview.suggestions, 'suggestion')} · {archiveBytes.format(preview.estimated_bytes)} estimated reclaimable</p>
      <ActionForm action="/storage/cleanup" fields={preview.confirmation} onSaved={() => setPreview(undefined)}
        data-confirm="Keep the edited galleries and remove their undo files and unsaved suggestions? To get the originals again, re-import the post from its source.">
        <button type="submit" className="danger" disabled={active || (preview.posts === 0 && preview.files === 0)}>Apply cleanup</button>
      </ActionForm>
    </div>}
    {currentJob && <OperationResults headingLevel={4} title="Latest run"
      entries={[latestRunEntry('Undo-history cleanup', currentJob)]} />}
    <p className="hint">Cleanup runs as a background job; follow it on <PageLink href="/jobs">Jobs</PageLink>.</p>
  </div>
}

// Rejected posts are kept as records; this pass only drops their gallery files.
// It follows the undo-history cleanup form: preview first, then confirm a job
// whose revision still matches the previewed galleries.
function RejectedMedia({ job }: { job: SettingsPage['rejected_media_job'] }) {
  const page = useActions()
  const canStorage = useCan('storage')
  const [preview, setPreview] = useState<RejectedMediaPreview>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const currentJob = job && (page.jobs.get(job.id) ?? job)
  const active = currentJob?.active ?? false

  async function check(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canStorage) return
    setLoading(true)
    setError('')
    setPreview(undefined)
    try {
      setPreview(await api<RejectedMediaPreview>('/storage/rejected-media'))
    } catch (reason) {
      if (expired(reason)) page.expire()
      else setError(friendly(reason))
    } finally {
      setLoading(false)
    }
  }

  const gallery = preview?.posts === 1 ? 'saved gallery' : 'saved galleries'
  const confirmation = preview && 'Remove the ' + gallery + ' of ' + plural(preview.posts, 'rejected post')
    + ' from the archive? The rejected post records, their source details and independently archived or'
    + ' shared media stay, and existing mirrors and Telegram messages are not removed.'
    + ' This cannot be undone.'

  return <div className="settings-subsection">
    <h3>Rejected post media</h3>
    <InfoTip label="About rejected post media">
      <p>Removes the saved galleries of rejected posts while keeping the post, its rejection state and its
        source record. Rejected posts stay out of the default grid, a later import does not create them
        again, and their galleries are empty.</p>
      <p>A post counts even when its local bytes are already offloaded. Media that another saved post uses,
        or that is independently archived or shared, stays. Existing S3, WebDAV or local mirror copies and
        messages already sent to Telegram are not removed.</p>
      <p>The saved galleries are removed from the archive permanently; re-import the post from its source
        to get the artwork back.</p>
    </InfoTip>
    <form className="post-tool-row" onSubmit={check}>
      <div className="settings-control-row">
        <button type="submit" disabled={!canStorage || loading || active}>
          {loading ? 'Checking…' : 'Preview rejected media'}
        </button>
        <span className="hint">Shows how many rejected posts still have saved artwork. Nothing is removed until you confirm.</span>
      </div>
      {!canStorage && <p className="permission-note hint" role="note">Read only — clearing rejected media requires the <code>storage</code> permission.</p>}
    </form>
    {error && <p role="alert" className="action-error">{error}</p>}
    {preview && <div aria-live="polite">
      <p>{plural(preview.posts, 'rejected post')} with saved artwork · {preview.posts === 0
        ? 'nothing to remove'
        : 'their galleries will be emptied'}</p>
      {preview.posts > 0 && <p className="hint">Rejected post records, their source details and
        independently archived or shared media stay. Existing mirrors and Telegram messages are not
        removed.</p>}
      <ActionForm action="/storage/rejected-media" fields={{ revision: preview.revision }}
        onSaved={() => setPreview(undefined)} data-confirm={confirmation}>
        <button type="submit" className="danger" disabled={active || preview.posts === 0}>
          Clear rejected media
        </button>
      </ActionForm>
    </div>}
    {currentJob && <OperationResults headingLevel={4} title="Latest run"
      entries={[latestRunEntry('Rejected post media', currentJob)]} />}
    <p className="hint">Clearing runs as a background job; follow it on
      {' '}<PageLink href="/jobs?kind=storage_clear_rejected">Jobs</PageLink>.</p>
  </div>
}

function DuplicateIndex() {
  return <div className="settings-subsection">
    <h3>Duplicate review index</h3>
    <InfoTip label="About the duplicate review index">
      <p>Duplicate review compares exact file hashes immediately. Visual checks use a local 64-bit
        perceptual hash (pHash) to suggest still images that look like resized or recompressed copies
        across sources.</p>
      <p>Reindexing clears existing fingerprints, visual matches and retry history, then the worker rebuilds
        them in the background. Exact matches, posts, dismissals, recurring-media rules and stored files
        stay. Images that are only available remotely still cannot be fingerprinted.</p>
    </InfoTip>
    <div className="setting-row">
      <span className="hint">Rebuild the index after a check was interrupted or matches seem incomplete.
        Follow progress on <PageLink href="/duplicates">Duplicate artwork</PageLink>.</span>
      <ActionForm action="/duplicates/reindex">
        <button type="submit" className="small">Reindex visual checks</button>
      </ActionForm>
    </div>
  </div>
}

function SystemPanel({ system }: { system: SettingsPage['system'] }) {
  const scheduler = system.scheduler
  return <section className="panel settings-section" id="system">
    <h2>System</h2>
    <div className="system-grid">
      <div className="system-card">
        <h3>Build</h3>
        <dl className="facts">
          <dt>version</dt><dd>{system.version}</dd>
          {system.revision && <><dt>revision</dt><dd><code title={system.revision}>{system.revision.slice(0, 12)}</code></dd></>}
          <dt>source</dt><dd>{system.dirty === true ? <Badge tone="amber">Dirty build</Badge> : 'clean build'}</dd>
        </dl>
      </div>

      <div className="system-card">
        <h3>Scheduler</h3>
        <dl className="facts">
          <dt>state</dt>
          <dd>{scheduler.stale ? <Badge tone="red">Not running</Badge> : <Badge tone="green">Running</Badge>}</dd>
          <dt>last tick</dt>
          <dd>{scheduler.last_tick ? <>{formatDateTime(scheduler.last_tick)} <span className="hint">({scheduler.age} ago)</span></> : 'never'}</dd>
        </dl>
      </div>

      <div className="system-card">
        <h3>Telegram</h3>
        <dl className="facts">
          <dt>bot</dt><dd>{system.bot_enabled ? `enabled · ${system.bot_mode}` : 'disabled'}</dd>
          <dt>token</dt>
          <dd>{system.bot_token ? <Badge tone="green">Present</Badge> : <Badge tone="red">Missing</Badge>}</dd>
        </dl>
      </div>

      <div className="system-card">
        <h3>Access</h3>
        <dl className="facts">
          <dt>reputation</dt><dd>{system.guest_reputation ? 'Guest reputation on' : 'Guest reputation off'}</dd>
          <dt>alerts</dt><dd>{system.queue_alerts ? 'Queue alerts on' : 'Queue alerts off'}</dd>
        </dl>
      </div>

      <div className="system-card">
        <h3>Storage</h3>
        <dl className="facts">
          <dt>sinks</dt>
          <dd>{system.storage_sinks.length > 0 ? system.storage_sinks.join(', ') : 'None configured'}</dd>
        </dl>
      </div>

      <div className="system-card">
        <h3>Instance</h3>
        <dl className="facts">
          <dt>proxy</dt><dd>{system.proxy ? 'Configured' : 'Direct connection'}</dd>
          <dt>base path</dt><dd><code>{system.base_path || '/'}</code></dd>
          <dt>cookies</dt><dd>{system.secure_cookies ? <Badge tone="green">Secure</Badge> : <Badge tone="red">Not secure</Badge>}</dd>
          <dt>data</dt><dd><code>{system.home}</code></dd>
        </dl>
        {!system.secure_cookies && <p className="hint">
          The session cookie is not marked Secure. Serve the UI over HTTPS and set
          <code>[web] secure_cookies</code> (or <code>NUJIJUSHI_SECURE_COOKIES=1</code>).
        </p>}
      </div>
    </div>
  </section>
}
