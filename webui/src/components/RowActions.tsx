import type { ReactNode } from 'react'

export interface RowAction {
  label: string
  href?: string
  onSelect?: () => void
  danger?: boolean
  disabled?: boolean
}

/**
 * The overflow for a dense row: keep up to three actions inline and put the
 * rest behind one menu. Details/summary keeps it keyboard-operable without a
 * separate popover implementation.
 */
export function RowActions({ actions, label = 'More actions', children }: {
  actions: RowAction[]
  label?: string
  children?: ReactNode
}) {
  if (actions.length === 0) return null
  return <details className="row-menu">
    <summary className="button small ghost">{label}</summary>
    <div className="row-menu-pop" role="menu">
      {actions.map((action, index) => action.href
        ? <a key={index} role="menuitem" href={action.href} className={action.danger ? 'danger' : undefined}>{action.label}</a>
        : <button key={index} type="button" role="menuitem" disabled={action.disabled}
          className={action.danger ? 'danger' : undefined} onClick={action.onSelect}>{action.label}</button>)}
      {children}
    </div>
  </details>
}
