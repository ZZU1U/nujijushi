import { useEffect, useState } from 'react'
import { api, expired, type StorageUsage } from '../api'
import { useActions } from '../context'
import './settings_storage.css'

const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB', 'EiB']
const quantity = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 })
const percentage = new Intl.NumberFormat(undefined, { style: 'percent', maximumFractionDigits: 1 })

function size(bytes: number) {
  let unit = 0
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024
    unit++
  }
  return quantity.format(bytes) + '\u00a0' + units[unit]
}

export function SettingsStorage() {
  const { expire } = useActions()
  const [usage, setUsage] = useState<StorageUsage>()
  const [attempt, setAttempt] = useState(0)
  const [checking, setChecking] = useState(true)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    const controller = new AbortController()
    api<StorageUsage>('/settings/storage', { signal: controller.signal }).then((data) => {
      if (!controller.signal.aborted) setUsage(data)
    }).catch((error: unknown) => {
      if (controller.signal.aborted) return
      if (expired(error)) expire()
      else setFailed(true)
    }).finally(() => {
      if (!controller.signal.aborted) setChecking(false)
    })
    return () => controller.abort()
  }, [attempt, expire])

  return <section className="panel settings-section settings-storage" id="storage" aria-labelledby="storage-heading">
    <header className="settings-storage-header">
      <div>
        <h2 id="storage-heading">Storage usage</h2>
        <p className="hint">Disk space on the server volume that holds the archive, and how much the archive uses locally.</p>
      </div>
      <button type="button" className="small ghost" disabled={checking} aria-label="Refresh storage usage" onClick={() => {
        setChecking(true)
        setFailed(false)
        setAttempt((value) => value + 1)
      }}>Refresh</button>
    </header>
    <p className="hint settings-storage-status" role="status">{checking ? 'Checking storage usage…' : failed
      ? usage ? 'Could not refresh storage usage. Showing the previous reading.' : 'Could not load storage usage.'
      : usage ? <span className="visually-hidden">Storage usage updated.</span> : null}</p>
    {usage && <div className="settings-storage-grid">
      <Filesystem usage={usage.filesystem} />
      <Archive usage={usage.app} />
    </div>}
  </section>
}

function Filesystem({ usage }: { usage: StorageUsage['filesystem'] }) {
  const unavailable = usage.state === 'available' ? usage.total_bytes - usage.used_bytes - usage.available_bytes : 0
  return <div className="settings-storage-card">
    <h3>Archive filesystem</h3>
    {usage.state === 'available' ? <>
      <p className="settings-storage-headline"><strong>{size(usage.available_bytes)}</strong><span>available</span></p>
      {usage.total_bytes > 0 && <>
        <meter className="settings-storage-meter" aria-label="Filesystem space used" max={100} value={usage.used_percent} />
        <span className="hint">{percentage.format(usage.used_percent / 100)} used</span>
      </>}
      <dl className="settings-storage-metrics">
        <div><dt>Total capacity</dt><dd>{size(usage.total_bytes)}</dd></div>
        <div><dt>Used</dt><dd>{size(usage.used_bytes)}</dd></div>
        {unavailable > 0 && <div><dt>Unavailable</dt><dd>{size(unavailable)}</dd></div>}
      </dl>
    </> : <p className="hint settings-storage-note">Filesystem capacity is unavailable.</p>}
  </div>
}

function Archive({ usage }: { usage: StorageUsage['app'] }) {
  return <div className="settings-storage-card">
    <h3>Local archive</h3>
    {usage.state === 'available' ? <>
      <p className="settings-storage-headline"><strong>{size(usage.total_bytes)}</strong><span>in local files</span></p>
      <dl className="settings-storage-breakdown">
        <div><dt>Archived media</dt><dd>{size(usage.blobs_bytes)}</dd></div>
        <div><dt>Thumbnails</dt><dd>{size(usage.thumbs_bytes)}</dd></div>
        <div><dt>Database</dt><dd>{size(usage.database_bytes)}</dd></div>
        <div><dt>Staging</dt><dd>{size(usage.staging_bytes)}</dd></div>
      </dl>
      <p className="hint settings-storage-note">Archive size excludes exports and remote mirrors.</p>
    </> : <p className="hint settings-storage-note">Local archive size is unavailable.</p>}
  </div>
}
