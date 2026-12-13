import type { ReactNode } from 'react'

/**
 * The one page heading for a collection or settings screen.
 *
 * `info` sits beside the title (an InfoTip is the usual content); `actions`
 * holds the page's primary action or a compact reference control. Section
 * headings below the header stay h2.
 */
export function PageHeader({ title, description, info, actions }: {
  title: string
  description?: string
  info?: ReactNode
  actions?: ReactNode
}) {
  return <header className="page-header">
    <div className="page-header-title">
      <div className="page-header-line">
        <h1>{title}</h1>
        {info}
      </div>
      {description && <p className="hint">{description}</p>}
    </div>
    {actions && <div className="page-header-actions">{actions}</div>}
  </header>
}
