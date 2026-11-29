import { useState, type FormEvent } from 'react'
import { ActionForm, JobProgress, useActions } from '../ui'
import { ChannelSelect } from '../components/ChannelSelect'
import { Badge } from '../components/Badge'
import { api, expired, friendly, type CleanupPreview, type SettingsPage } from '../api'
import { useThumbnailsOnly } from '../preferences'
import { plural } from '../utils'
import { formatDateTime } from '../time'
import SquishSwitch from '../admin-ui/react-bits/SquishSwitch'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'

const archiveBytes = new Intl.NumberFormat(undefined, { notation: 'compact', style: 'unit', unit: 'byte' })
const thumbnailPreference = 'Use thumbnails for media previews'

export function Settings({ data }: { data: SettingsPage }) {
  const { channels, default_channel, system } = data
  const [thumbnailsOnly, setThumbnailsOnly] = useThumbnailsOnly()
  const desktopMotion = useDesktopMotion()
  return <>
    <section className="panel">
      <h2>Settings</h2>
      <ActionForm action="/settings" dirtyGuard>
        <label>Default queue channel
          <ChannelSelect channels={channels} defaultValue={default_channel ?? ''} name="channel" emptyLabel="No default" />
        </label>
        <button type="submit">Save settings</button>
      </ActionForm>
      {desktopMotion
        ? <SquishSwitch checked={thumbnailsOnly} onChange={setThumbnailsOnly} label={thumbnailPreference}
          width={44} height={24} trackColor="var(--field)" trackOnColor="var(--accent)"
          thumbColor="var(--muted)" thumbOnColor="var(--on-accent)" />
        : <label className="check">
          <input type="checkbox" checked={thumbnailsOnly} onChange={(event) => setThumbnailsOnly(event.target.checked)} />
          {thumbnailPreference}
        </label>}
      <p className="hint">Keep full-resolution media unloaded in the post gallery. Click a preview to open the original when needed. This preference is stored in this browser.</p>
    </section>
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

  return <section className="panel">
    <h2>Storage cleanup</h2>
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
  </section>
}

function SystemPanel({ system }: { system: SettingsPage['system'] }) {
  const scheduler = system.scheduler
  return <section className="panel">
    <h2>System</h2>
    <dl className="facts">
      <dt>version</dt>
      <dd>
        {system.version}
        {system.revision && <> · <code>{system.revision}</code></>}
        {system.dirty === true && <Badge tone="amber">dirty build</Badge>}
      </dd>
      <dt>scheduler</dt>
      <dd>
        {scheduler.stale ? <Badge tone="red">not running</Badge> : <Badge tone="green">running</Badge>}
        {scheduler.last_tick
          ? <> last tick {formatDateTime(scheduler.last_tick)} · {scheduler.age} ago</>
          : <> never ticked</>}
      </dd>
      <dt>bot</dt>
      <dd>
        {system.bot_enabled ? `enabled · ${system.bot_mode}` : 'disabled'}
        {!system.bot_token && <> <Badge tone="red">token missing</Badge></>}
      </dd>
      <dt>access</dt>
      <dd>{system.guest_reputation ? 'guest reputation on' : 'guest reputation off'} · {system.queue_alerts ? 'queue alerts on' : 'queue alerts off'}</dd>
      <dt>storage</dt>
      <dd>{system.storage_sinks.length > 0 ? system.storage_sinks.join(', ') : 'no sinks configured'}</dd>
      <dt>proxy</dt>
      <dd>{system.proxy ? 'configured' : 'direct connection'}</dd>
      <dt>web</dt>
      <dd><code>{system.base_path || '/'}</code>{system.secure_cookies ? ' · secure cookies' : ''}</dd>
      <dt>data</dt>
      <dd><code>{system.home}</code></dd>
    </dl>
  </section>
}
