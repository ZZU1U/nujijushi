import type { ReactNode } from 'react'

/**
 * Global or page-level feedback. Errors that belong to a trigger stay with
 * the trigger; this is the shell-wide successful/background notice.
 */
export function Notice({ children, onDismiss, className, role = 'status' }: {
  children: ReactNode
  onDismiss?: () => void
  className?: string
  role?: 'status' | 'alert'
}) {
  return <div className={['notice', className].filter(Boolean).join(' ')} role={role}>
    <span>{children}</span>
    {onDismiss && <button type="button" className="small ghost" onClick={onDismiss}>Dismiss</button>}
  </div>
}
