import type { ReactNode } from 'react'
import { externalUrl } from '../utils'

/**
 * A link that leaves the app. Invalid or missing URLs render their label as
 * plain text; every valid one gets target and rel consistently.
 */
export function ExternalLink({ href, children, className, title }: {
  href: string | null | undefined
  children: ReactNode
  className?: string
  title?: string
}) {
  const url = externalUrl(href)
  if (!url) return <>{children}</>
  return <a href={url} className={className} title={title} target="_blank" rel="noopener noreferrer">
    {children}
  </a>
}
