import type { ReactNode } from 'react'

/**
 * One labelled form control: label, control, then optional help and error.
 * The label wraps the control, so existing id-less fields keep their
 * accessible name without extra wiring.
 */
export function Field({ label, hint, error, children, className }: {
  label: ReactNode
  hint?: ReactNode
  error?: ReactNode
  children: ReactNode
  className?: string
}) {
  return <label className={['field', className].filter(Boolean).join(' ')}>
    <span className="field-label">{label}</span>
    {children}
    {hint && <span className="field-hint">{hint}</span>}
    {error && <span className="field-error" role="alert">{error}</span>}
  </label>
}
