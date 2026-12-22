import { useState } from 'react'
import type { AccessPage, AccessPrincipal } from '../api'
import {
  PERMISSIONS, PERMISSION_HINTS, PERMISSION_LABELS, type Permission,
} from '../permissions'
import { Badge } from '../components/Badge'
import { DataTable, type Column } from '../components/DataTable'
import { InfoTip } from '../components/InfoTip'
import { PageHeader } from '../components/PageHeader'
import { ActionForm } from '../ui'
import { formatDateTime } from '../time'

const columns: Column<AccessPrincipal>[] = [
  {
    label: 'admin',
    cell: (principal) => <>
      <strong>{principal.label}</strong>
      <div className="hint">#{principal.id}</div>
    </>,
  },
  {
    label: 'permissions',
    cell: (principal) => principal.permissions.length === 0
      ? <span className="hint">No permissions</span>
      : <span className="access-permissions">
        {principal.permissions.map((permission) => (
          <Badge key={permission}>{PERMISSION_LABELS[permission] ?? permission}</Badge>
        ))}
      </span>,
  },
  {
    label: 'status',
    cell: (principal) => <Badge tone={principal.disabled ? 'red' : 'green'}>
      {principal.disabled ? 'Disabled' : 'Active'}
    </Badge>,
  },
  {
    label: 'sessions',
    title: 'Active 30-day browser sessions',
    cell: (principal) => principal.active_sessions,
  },
  {
    label: 'created',
    className: 'hint nowrap',
    cell: (principal) => formatDateTime(principal.created_at),
  },
  {
    label: 'last used',
    className: 'hint nowrap',
    cell: (principal) => formatDateTime(principal.last_used_at),
  },
  {
    label: 'actions',
    hideLabel: true,
    className: 'actions',
    cell: (principal) => <div className="post-buttons access-row-actions">
      {principal.disabled
        ? <ActionForm action="/access" className="inline" fields={{ action: 'enable', id: principal.id }}>
          <button type="submit" className="small">Enable</button>
        </ActionForm>
        : <ActionForm action="/access" className="inline" fields={{ action: 'disable', id: principal.id }}>
          <button type="submit" className="small ghost"
            data-confirm={`Disable ${principal.label}? Existing sign-ins and its bearer token stop working immediately.`}>
            Disable
          </button>
        </ActionForm>}
      <ActionForm action="/access" className="inline" fields={{ action: 'revoke', id: principal.id }}>
        <button type="submit" className="small ghost"
          data-confirm={`Revoke all browser sessions for ${principal.label}? Its token can still be used to sign in again unless the admin is disabled.`}>
          Revoke sessions
        </button>
      </ActionForm>
    </div>,
  },
]

export function Access({ data }: { data: AccessPage }) {
  const [label, setLabel] = useState('')
  const [selected, setSelected] = useState<Set<Permission>>(() => new Set(['view']))
  const [issued, setIssued] = useState<{ id: number; label: string; token: string }>()
  const [copied, setCopied] = useState(false)
  const chosen = PERMISSIONS.filter((permission) => selected.has(permission))

  function toggle(permission: Permission, checked: boolean) {
    setSelected((current) => {
      const next = new Set(current)
      if (checked) next.add(permission)
      else next.delete(permission)
      return next
    })
  }

  async function copyToken() {
    if (!issued) return
    try {
      await navigator.clipboard.writeText(issued.token)
      setCopied(true)
    } catch {
      setCopied(false)
    }
  }

  return <>
    <PageHeader title="Admin access"
      info={<InfoTip label="About named admins">
        <p>The <code>[web] token</code> is the owner token. It always has every permission and is not listed here.</p>
        <p>Named admins sign in with their own token and only get the selected permissions. A token is shown once; only its hash is stored.</p>
        <p>Browser sessions expire after 30 days of inactivity. Disabling an admin or revoking its sessions stops existing sign-ins immediately; enabling a disabled admin does not restore old sessions.</p>
        <p>Telegram bot roles and the Mini App keep their existing access rules.</p>
      </InfoTip>} />

    {issued && <section className="panel access-token" role="status" aria-live="polite" data-issued-admin={issued.id}>
      <div className="panel-heading">
        <h2>Token for {issued.label}</h2>
        <Badge tone="amber">Shown once</Badge>
      </div>
      <p className="hint">
        Copy this token now. It is not stored in plaintext and cannot be shown again. If you lose it,
        create a new admin or disable this one and create another.
      </p>
      <div className="access-token-row">
        <code className="access-token-value" data-new-admin-token="">{issued.token}</code>
        <button type="button" className="small" onClick={() => { void copyToken() }}>
          {copied ? 'Copied' : 'Copy token'}
        </button>
        <button type="button" className="small ghost" onClick={() => { setIssued(undefined); setCopied(false) }}>
          Dismiss
        </button>
      </div>
    </section>}

    <section className="panel" id="create-admin">
      <div className="panel-heading">
        <h2>Create admin</h2>
        <span className="hint">The new token is shown once after creation.</span>
      </div>
      <ActionForm action="/access" fields={{
        action: 'create',
        label,
        permissions: chosen.join(','),
      }} onSaved={(result) => {
        if (!result.token || !result.principal) return
        setIssued({ id: result.principal.id, label: result.principal.label, token: result.token })
        setCopied(false)
        setLabel('')
        setSelected(new Set(['view']))
      }}>
        <div className="access-create-top">
          <label>Label
            <input name="label" value={label} maxLength={100} required autoComplete="off"
              placeholder="e.g. Night curator"
              onChange={(event) => setLabel(event.target.value)} />
          </label>
          <p className="hint">Choose a name the owner can recognize. Labels are not used to sign in.</p>
        </div>
        <fieldset className="permission-picker">
          <legend>Permissions</legend>
          <div className="permission-grid">
            {PERMISSIONS.map((permission) => <label key={permission} className="permission-choice">
              <input type="checkbox" checked={selected.has(permission)}
                onChange={(event) => toggle(permission, event.target.checked)} />
              <span>
                <strong>{PERMISSION_LABELS[permission]}</strong>
                <span className="hint">{PERMISSION_HINTS[permission]}</span>
              </span>
            </label>)}
          </div>
        </fieldset>
        <div className="form-actions">
          <button type="submit" disabled={!label.trim()}>Create admin</button>
          <span className="hint">{chosen.length === 0
            ? 'No permissions selected: this admin can read /api/v1/session only.'
            : chosen.map((permission) => PERMISSION_LABELS[permission]).join(' · ')}</span>
        </div>
      </ActionForm>
    </section>

    <section className="panel">
      <div className="panel-heading">
        <h2>Named admins</h2>
        <span className="hint">{data.principals.length} {data.principals.length === 1 ? 'admin' : 'admins'}</span>
      </div>
      <DataTable label="Named admins" rows={data.principals} columns={columns}
        rowKey={(principal) => principal.id}
        rowAttributes={(principal) => ({
          'data-admin-id': principal.id,
          className: principal.disabled ? 'access-disabled' : undefined,
        })}
        empty={<p className="hint">No named admins yet. Create one above, or keep signing in with the owner token.</p>} />
    </section>
  </>
}
