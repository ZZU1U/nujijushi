import { PageLink } from './PageLink'

/**
 * Page-mode navigation for discrete review lists. Appended feeds keep their
 * scroll-to-load sentinel instead; this is not a "load more" control.
 */
export function Pager({ previous, next, href, label = 'Pagination' }: {
  previous?: number | null
  next?: number | null
  href: (page: number) => string
  label?: string
}) {
  if (!previous && !next) return null
  return <nav className="pager" aria-label={label}>
    {previous ? <PageLink href={href(previous)}>Previous</PageLink> : null}
    {next ? <PageLink href={href(next)}>Next</PageLink> : null}
  </nav>
}
