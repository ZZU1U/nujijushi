import { useState } from 'react'
import SquishSwitch from '../admin-ui/react-bits/SquishSwitch'

/** The one switch look used across the admin. */
export function Switch({ checked, onChange, label, ariaLabel, disabled, id }: {
  checked: boolean
  onChange: (checked: boolean) => void
  label?: string
  ariaLabel?: string
  disabled?: boolean
  id?: string
}) {
  return <SquishSwitch checked={checked} onChange={onChange} label={label} ariaLabel={ariaLabel}
    disabled={disabled} id={id} width={44} height={24}
    trackColor="var(--field)" trackOnColor="var(--accent)"
    thumbColor="var(--muted)" thumbOnColor="var(--on-accent)" />
}

/** A switch that submits `name=true|false`, so it can replace a form checkbox. */
export function SwitchField({ name, label, defaultChecked = false, checked: controlled, onChange, disabled, hint }: {
  name: string
  label: string
  defaultChecked?: boolean
  checked?: boolean
  onChange?: (checked: boolean) => void
  disabled?: boolean
  hint?: string
}) {
  const [internal, setInternal] = useState(defaultChecked)
  const checked = controlled ?? internal
  const update = (next: boolean) => {
    if (controlled === undefined) setInternal(next)
    onChange?.(next)
  }
  return <div className="switch-field">
    <Switch checked={checked} onChange={update} label={label} disabled={disabled} />
    <input type="hidden" name={name} value={checked ? 'true' : 'false'} />
    {hint && <span className="field-hint">{hint}</span>}
  </div>
}
