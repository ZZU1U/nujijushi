import { useEffect, useState, type FormEvent } from 'react'
import { action, api, expired, friendly, type ActionFields, type ConfigEditor, type ConfigField } from '../api'
import { useActions, useIsOwner } from '../ui'
import { InfoTip } from '../components/InfoTip'
import { Switch } from '../components/Switch'

type FieldValue = string | boolean
type Values = Record<string, FieldValue>

function initialState(editor: ConfigEditor): Values {
  const state: Values = {}
  for (const section of editor.sections) {
    for (const field of section.fields) {
      if (field.kind === 'bool') state[field.key] = Boolean(field.value)
      else if (field.kind === 'secret') state[field.key] = ''
      else if (field.kind === 'list') state[field.key] = Array.isArray(field.value) ? field.value.join(', ') : ''
      else state[field.key] = field.value == null ? '' : String(field.value)
    }
  }
  return state
}

function isDirty(editor: ConfigEditor, values: Values, initial: Values, clears: Record<string, boolean>): boolean {
  for (const section of editor.sections) {
    for (const field of section.fields) {
      if (field.kind === 'secret') {
        if (Boolean(clears[field.key]) && field.clearable) return true
        if (String(values[field.key] ?? '').trim() !== '') return true
      } else if (String(values[field.key] ?? '') !== String(initial[field.key] ?? '')) {
        return true
      }
    }
  }
  return false
}

function fieldId(field: ConfigField) {
  return 'config-' + field.key.replaceAll('.', '-')
}

/** Owner-only structured editor for config.toml, embedded in Settings. */
export function ConfigEditorPanel() {
  const page = useActions()
  const owner = useIsOwner()
  const [editor, setEditor] = useState<ConfigEditor | null>(null)
  const [values, setValues] = useState<Values>({})
  const [initial, setInitial] = useState<Values>({})
  const [clears, setClears] = useState<Record<string, boolean>>({})
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState(false)

  function apply(next: ConfigEditor) {
    const state = initialState(next)
    setEditor(next)
    setValues(state)
    setInitial(state)
    setClears({})
  }

  async function load() {
    if (!owner) return
    setLoading(true)
    setError('')
    try {
      apply(await api<ConfigEditor>('/settings/config'))
    } catch (reason) {
      if (expired(reason)) page.expire()
      else setError(friendly(reason))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    if (owner) void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [owner])

  if (!owner) return null

  function update(key: string, value: FieldValue) {
    setSaved(false)
    setValues((current) => ({ ...current, [key]: value }))
  }

  function setClear(key: string, checked: boolean) {
    setSaved(false)
    setClears((current) => ({ ...current, [key]: checked }))
    if (checked) setValues((current) => ({ ...current, [key]: '' }))
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!editor || saving) return
    const fields: ActionFields = { revision: editor.revision }
    let changed = false
    for (const section of editor.sections) {
      for (const field of section.fields) {
        const key = field.key
        if (field.kind === 'secret') {
          if (clears[key] && field.clearable) {
            fields[key + '__clear'] = 'true'
            changed = true
          } else if (String(values[key] ?? '').trim() !== '') {
            fields[key] = String(values[key])
            changed = true
          }
        } else if (String(values[key] ?? '') !== String(initial[key] ?? '')) {
          fields[key] = String(values[key] ?? '')
          changed = true
        }
      }
    }
    if (!changed) {
      setError('No changes to save.')
      return
    }
    setSaving(true)
    setError('')
    try {
      await action('/settings/config', fields, page.csrf)
      await load()
      setSaved(true)
    } catch (reason) {
      if (expired(reason)) page.expire()
      else setError(friendly(reason))
    } finally {
      setSaving(false)
    }
  }

  const dirty = editor ? isDirty(editor, values, initial, clears) : false

  function control(field: ConfigField) {
    const id = fieldId(field)
    const value = values[field.key]
    if (field.kind === 'bool') {
      return <div className="setting-row config-bool">
        <label htmlFor={id}>
          <strong>{field.label}</strong>
          <span className="hint">{field.help}</span>
        </label>
        <Switch id={id} checked={Boolean(value)} onChange={(checked) => update(field.key, checked)}
          ariaLabel={field.label} disabled={saving} />
      </div>
    }
    const label = <label htmlFor={id}><strong>{field.label}</strong></label>
    if (field.kind === 'select') {
      return <>
        {label}
        <select id={id} value={String(value ?? '')} disabled={saving}
          onChange={(event) => update(field.key, event.target.value)}>
          {field.options.map((option) =>
            <option key={option.value} value={option.value}>{option.label}</option>)}
        </select>
        <span className="hint">{field.help}</span>
        {field.env_override && <EnvNote field={field} />}
      </>
    }
    if (field.kind === 'integer') {
      return <>
        {label}
        <input id={id} type="number" step="1" value={String(value ?? '')}
          min={field.min ?? undefined} max={field.max ?? undefined} disabled={saving}
          onChange={(event) => update(field.key, event.target.value)} />
        <span className="hint">{field.help}</span>
        {field.env_override && <EnvNote field={field} />}
      </>
    }
    if (field.kind === 'list') {
      return <>
        {label}
        <input id={id} type="text" inputMode="numeric" value={String(value ?? '')}
          placeholder={field.placeholder ?? undefined} disabled={saving}
          onChange={(event) => update(field.key, event.target.value)} />
        <span className="hint">{field.help}</span>
        {field.env_override && <EnvNote field={field} />}
      </>
    }
    const secret = field.kind === 'secret'
    const clearing = Boolean(clears[field.key])
    const placeholder = secret
      ? (field.configured ? 'Leave blank to keep the saved value' : (field.placeholder ?? 'Not set'))
      : (field.placeholder ?? undefined)
    return <>
      {label}
      <input id={id} type={secret ? 'password' : 'text'} autoComplete="off" spellCheck={false}
        value={String(value ?? '')} placeholder={placeholder} disabled={saving || clearing}
        onChange={(event) => {
          const next = event.target.value
          update(field.key, next)
          if (secret && next.trim() !== '') setClears((current) => ({ ...current, [field.key]: false }))
        }} />
      <span className="hint">{field.help}</span>
      {secret && <span className="hint">{field.configured
        ? 'A value is saved in config.toml. Leave blank to keep it.'
        : 'No value is saved in config.toml yet.'}</span>}
      {secret && field.clearable && field.configured && <label className="config-clear">
        <input type="checkbox" checked={clearing}
          disabled={saving || String(value ?? '').trim() !== ''}
          onChange={(event) => setClear(field.key, event.target.checked)} />
        Clear the saved value
      </label>}
      {field.env_override && <EnvNote field={field} />}
    </>
  }

  return <section className="panel settings-section" id="configuration">
    <div className="panel-heading">
      <h2>Configuration</h2>
      <InfoTip label="About the configuration editor">
        <p>These are the settings in <code>config.toml</code>. Saving validates every changed value and writes the
          file, preserving comments and keys this page does not manage. The running process keeps its
          current values until you restart nujijushi.</p>
        <p>Environment variables override file values while they are set. Secret fields are write-only:
          a saved secret is never shown again. This editor is only available to the owner session.</p>
      </InfoTip>
    </div>
    <p className="hint">File: <code>{editor?.path ?? 'config.toml'}</code>. Saved changes apply after restarting nujijushi.</p>
    {saved && <p className="config-saved" role="status">Configuration saved. Restart nujijushi to apply these changes.</p>}
    {error && <p className="action-error" role="alert">{error}</p>}
    {loading && !editor && <p className="hint">Loading configuration…</p>}
    {editor && <form onSubmit={submit}>
      {editor.sections.map((section) => <details className="settings-subsection config-section" key={section.id}>
        <summary>
          <strong>{section.title}</strong>
          <span className="hint">{section.description}</span>
        </summary>
        <div className="config-fields">
          {section.fields.map((field) => <div className="config-field" key={field.key}>
            {control(field)}
          </div>)}
        </div>
      </details>)}
      <div className="form-actions">
        <button type="submit" disabled={saving || loading || !dirty}>
          {saving ? 'Saving…' : 'Save configuration'}
        </button>
        <button type="button" className="ghost" onClick={() => void load()} disabled={saving || loading}>
          Reload
        </button>
        {!dirty && !saved && editor && <span className="hint">No unsaved changes.</span>}
      </div>
    </form>}
  </section>
}

function EnvNote({ field }: { field: ConfigField }) {
  return <p className="permission-note hint config-env" role="note">
    Overridden by environment variable <code>{field.env_var}</code>. Editing the file has no effect while it is set.
  </p>
}
