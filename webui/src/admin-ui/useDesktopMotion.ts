import { useSyncExternalStore } from 'react'

const query = '(min-width: 721px) and (prefers-reduced-motion: no-preference)'

function subscribe(notify: () => void) {
  const media = window.matchMedia(query)
  media.addEventListener('change', notify)
  return () => media.removeEventListener('change', notify)
}

export function useDesktopMotion() {
  return useSyncExternalStore(subscribe, () => window.matchMedia(query).matches, () => false)
}
