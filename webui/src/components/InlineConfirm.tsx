import { useState } from 'react'

/**
 * A two-step confirm for reversible-but-easy-to-mistake actions. Entity
 * deletion uses a confirmation page; a dialog is reserved for long-running
 * effects without a preview. Never wrap this in a browser confirm as well.
 */
export function InlineConfirm({ label, confirmLabel = 'Confirm', cancelLabel = 'Cancel', onConfirm, className }: {
  label: string
  confirmLabel?: string
  cancelLabel?: string
  onConfirm: () => void
  className?: string
}) {
  const [armed, setArmed] = useState(false)
  if (!armed) {
    return <button type="button" className={['small ghost', className].filter(Boolean).join(' ')}
      onClick={() => setArmed(true)}>{label}</button>
  }
  return <span className={['inline-confirm', className].filter(Boolean).join(' ')} role="group" aria-label={label}>
    <button type="button" className="small danger" onClick={() => { setArmed(false); onConfirm() }}>{confirmLabel}</button>
    <button type="button" className="small ghost" onClick={() => setArmed(false)}>{cancelLabel}</button>
  </span>
}
