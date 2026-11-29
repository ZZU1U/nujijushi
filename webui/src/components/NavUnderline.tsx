import { useLayoutEffect, useRef, useState, type CSSProperties } from 'react'

interface MarkerBox {
  x: number
  y: number
  width: number
  height: number
}

/**
 * Measure the link marked with `data-nav-active` and return its box relative
 * to the nav. The nav keeps that marker in sync with the route, so the
 * underline glides when the page changes and follows a resize without jumping.
 */
export function useNavUnderline<T extends HTMLElement>(activeKey: string) {
  const container = useRef<T>(null)
  const [marker, setMarker] = useState<MarkerBox>()

  useLayoutEffect(() => {
    const nav = container.current
    if (!nav) return undefined
    let alive = true
    let observed: HTMLElement | null = null
    const observer = new ResizeObserver(() => measure())
    const measure = () => {
      if (!alive) return
      const link = nav.querySelector<HTMLElement>('[data-nav-active]')
      if (!link) {
        setMarker(undefined)
        return
      }
      const box = link.getBoundingClientRect()
      const anchor = nav.getBoundingClientRect()
      if (box.width <= 0 || box.height <= 0) {
        setMarker(undefined)
        return
      }
      const next = {
        x: box.left - anchor.left,
        y: box.top - anchor.top,
        width: box.width,
        height: box.height,
      }
      setMarker((current) =>
        current && current.x === next.x && current.y === next.y
          && current.width === next.width && current.height === next.height
          ? current : next)
      if (link !== observed) {
        if (observed) observer.unobserve(observed)
        observer.observe(link)
        observed = link
      }
    }
    observer.observe(nav)
    measure()
    window.addEventListener('resize', measure)
    document.fonts?.ready?.then(measure).catch(() => {})
    return () => {
      alive = false
      observer.disconnect()
      window.removeEventListener('resize', measure)
    }
  }, [activeKey])

  return { container, marker }
}

export function NavUnderline({ marker }: { marker?: MarkerBox }) {
  if (!marker) return null
  return <span className="nav-underline" aria-hidden="true" style={{
    '--nav-underline-x': `${marker.x}px`,
    '--nav-underline-y': `${marker.y}px`,
    '--nav-underline-w': `${marker.width}px`,
    '--nav-underline-h': `${marker.height}px`,
  } as CSSProperties} />
}
