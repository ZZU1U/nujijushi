import type { ReactNode } from 'react'

/** The action row at the end of a form; one primary, quiet secondaries. */
export function FormActions({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={['form-actions', className].filter(Boolean).join(' ')}>{children}</div>
}
