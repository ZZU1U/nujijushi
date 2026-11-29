import { useState, type FormEvent } from 'react'
import { ActionForm, JobProgress, useActions, PageLink } from '../ui'
import { ChannelSelect } from '../components/ChannelSelect'
import { Switch } from '../components/Switch'
import { Badge } from '../components/Badge'
import { api, expired, friendly, type CleanupPreview, type SettingsPage } from '../api'
import { useThumbnailsOnly } from '../preferences'
import { plural } from '../utils'
import { formatDateTime } from '../time'

const archiveBytes = new Intl.NumberFormat(undefined, { notation: 'compact', style: 'unit', unit: 'byte' })
const thumbnailPreference = 'Use thumbnails for media previews'

const sections = [
  ['defaults', 'Defaults'],
  ['appearance', 'This browser'],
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

    <StorageCleanup job={data.cleanup_job} />
    <SystemPanel system={system} />
  </>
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

  return <section className="panel settings-section" id="maintenance">
    <h2>Maintenance</h2>
    <div className="settings-subsection">
      <h3>Storage cleanup</h3>
      <p className="hint">Keep the edited gallery of confirmed sent posts and reclaim the files retained for undo.</p>
      <form className="post-tool-row" onSubmit={check}>
        <label>Days since latest confirmed send
          <input type="number" min="0" step="1" required value={days} disabled={loading || active}
            onChange={(event) => { setDays(event.target.value); setPreview(undefined) }} />
        </label>
        <button type="submit" disabled={loading || active}>{loading ? 'Checking…' : 'Preview cleanup'}</button>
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
  </section>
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
