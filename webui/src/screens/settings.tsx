import { useState, type FormEvent } from 'react'
import { ActionForm, JobProgress, useActions, PageLink } from '../ui'
import { ChannelSelect } from '../components/ChannelSelect'
import { Switch } from '../components/Switch'
import { Badge } from '../components/Badge'
import {
  api, expired, friendly,
  type CleanupPreview, type PrunePreview, type SettingsPage, type SystemInfo,
} from '../api'
import { useThumbnailsOnly } from '../preferences'
import { plural } from '../utils'
import { formatDateTime } from '../time'
import { SettingsStorage } from './settings_storage'

const archiveBytes = new Intl.NumberFormat(undefined, { notation: 'compact', style: 'unit', unit: 'byte' })
const thumbnailPreference = 'Use thumbnails for media previews'

const sections = [
  ['defaults', 'Defaults'],
  ['appearance', 'This browser'],
  ['storage', 'Storage usage'],
  ['maintenance', 'Maintenance'],
  ['system', 'System'],
]

export function Settings({ data }: { data: SettingsPage }) {
  const { channels, default_channel, system } = data
  const [thumbnailsOnly, setThumbnailsOnly] = useThumbnailsOnly()
  return <>
    <div className="settings-toolbar">
      <div>
        <h1>Settings</h1>
        <p className="hint">Archive defaults, browser preferences, maintenance and runtime status.</p>
      </div>
      <nav className="settings-nav" aria-label="Settings sections">
        {sections.map(([id, label]) => <a key={id} href={'#' + id}>{label}</a>)}
      </nav>
    </div>

    <div className="settings-grid">
      <section className="panel settings-section" id="defaults">
        <h2>Defaults</h2>
        <ActionForm action="/settings" dirtyGuard>
          <label>Default queue channel
            <ChannelSelect channels={channels} defaultValue={default_channel ?? ''} name="channel" emptyLabel="No default" />
            <span className="field-hint">
              Preselected when you queue a post without choosing a destination.
              {' '}<PageLink href="/channels">Manage channels →</PageLink>
            </span>
          </label>
          <div className="form-actions"><button type="submit">Save defaults</button></div>
        </ActionForm>
      </section>

      <section className="panel settings-section" id="appearance">
        <h2>This browser</h2>
        <div className="setting-row">
          <div>
            <strong>{thumbnailPreference}</strong>
            <p className="hint">
              Keep full-resolution media unloaded in the post gallery. Click a preview to open the
              original when needed. This preference is stored in this browser, not in the archive.
            </p>
          </div>
          <Switch checked={thumbnailsOnly} onChange={setThumbnailsOnly} ariaLabel={thumbnailPreference} />
        </div>
      </section>
    </div>

    <SettingsStorage />
    <Maintenance data={data} />
    <SystemPanel system={system} />
  </>
}

function Maintenance({ data }: { data: SettingsPage }) {
  return <section className="panel settings-section" id="maintenance">
    <h2>Maintenance</h2>
    <StoragePrune job={data.prune_job} system={data.system} />
    <StorageCleanup job={data.cleanup_job} />
  </section>
}

function StoragePrune({ job, system }: { job: SettingsPage['prune_job']; system: SystemInfo }) {
  const page = useActions()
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
    <p className="hint">
      Remove local copies of files that every enabled restorable sink has already recorded.
      Archive metadata and undo records stay, and no S3, WebDAV or local-sink objects are
      deleted: the remote copies remain and files can be restored later. This pass works
      whether or not automatic reclamation is on.
    </p>
    <div className="setting-row">
      <div>
        <strong>Automatic reclamation</strong>
        <p className="hint">
          {retentionDays > 0
            ? <>The worker reclaims eligible local copies every 6 hours for posts confirmed sent at least
              {' '}{plural(retentionDays, 'day')} ago. Change <code>[storage] prune_sent_after_days</code> in
              {' '}<code>config.toml</code>; turning it off stops future sweeps but does not bring files back.</>
            : <>Uploading to S3, WebDAV or a local folder mirrors the files and does not delete the local
              copies. Automatic reclamation is off by default; set
              {' '}<code>[storage] prune_sent_after_days</code> in <code>config.toml</code> to opt in. This page
              never enables it.</>}
        </p>
      </div>
      <Badge tone={retentionDays > 0 ? 'green' : undefined}>
        {retentionDays > 0 ? 'After ' + plural(retentionDays, 'day') : 'Off'}
      </Badge>
    </div>
    <p className="hint">
      A file qualifies only when every enabled restorable sink records the exact same role, hash and
      key, so a post with an unmirrored edit keeps the files its sinks do not have yet.
    </p>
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
        <input id="settings-prune-days" type="number" min="1" step="1" required value={days}
          disabled={loading || active}
          onChange={(event) => { setDays(event.target.value); setPreview(undefined) }} />
        <button type="submit" disabled={loading || active}>{loading ? 'Checking…' : 'Preview reclamation'}</button>
      </div>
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
      {!noSinks && report.posts === 0 && <p className="hint">
        No eligible candidates yet. A file is reclaimed only after the post's latest confirmed send is
        at least the selected number of days old, no delivery or job for the post is in flight, every
        enabled restorable sink has completed the upload, and a restored post has been local for 14 days.
      </p>}
      <ActionForm action="/storage/prune" fields={preview.confirmation} onSaved={() => setPreview(undefined)}
        data-confirm="Reclaim the local copies of these mirrored files? Every enabled restorable sink keeps the remote originals and archive metadata; no S3 objects are deleted. Restore from a sink to bring a file back.">
        <button type="submit" className="danger" disabled={active || noSinks || report.posts === 0}>
          Reclaim local media
        </button>
      </ActionForm>
    </div>}
    {currentJob && <JobProgress initial={currentJob} />}
    <p className="hint">Reclamation runs as a background job; follow it on <PageLink href="/jobs">Jobs</PageLink>.</p>
  </div>
}

function StorageCleanup({ job }: { job: SettingsPage['cleanup_job'] }) {
  const page = useActions()
  const [days, setDays] = useState('30')
  const [preview, setPreview] = useState<CleanupPreview>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const currentJob = job && (page.jobs.get(job.id) ?? job)
  const active = currentJob?.active ?? false

  async function check(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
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
    <p className="hint">
      Keep the edited gallery of confirmed sent posts and remove the local originals and intermediate
      versions retained only for undo. This is not an offload to S3: it uploads nothing and deletes no
      remote objects, and it can remove undo originals before any sink has archived them.
    </p>
    <form className="post-tool-row" onSubmit={check}>
      <label htmlFor="settings-cleanup-days">Days since latest confirmed send</label>
      <div className="settings-control-row">
        <input id="settings-cleanup-days" type="number" min="0" step="1" required value={days}
          disabled={loading || active}
          onChange={(event) => { setDays(event.target.value); setPreview(undefined) }} />
        <button type="submit" disabled={loading || active}>{loading ? 'Checking…' : 'Preview cleanup'}</button>
      </div>
    </form>
    {error && <p role="alert" className="action-error">{error}</p>}
    {preview && <div aria-live="polite">
      <p>{plural(preview.posts, 'eligible post')} · {plural(preview.suggestions, 'suggestion')} · {archiveBytes.format(preview.estimated_bytes)} estimated reclaimable</p>
      <ActionForm action="/storage/cleanup" fields={preview.confirmation} onSaved={() => setPreview(undefined)}
        data-confirm="Keep the edited galleries and remove their undo files and unsaved suggestions? To get the originals again, re-import the post from its source.">
        <button type="submit" className="danger" disabled={active || (preview.posts === 0 && preview.files === 0)}>Apply cleanup</button>
      </ActionForm>
    </div>}
    {currentJob && <JobProgress initial={currentJob} />}
    <p className="hint">Cleanup runs as a background job; follow it on <PageLink href="/jobs">Jobs</PageLink>.</p>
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
