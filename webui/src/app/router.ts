import { useCallback, useEffect, useState } from 'react'
import { appPath, appUrl } from '../paths'

export const APP_ROOT = '/app'

export type Route =
  | { name: 'dashboard' }
  | { name: 'artists' }
  | { name: 'posts' }
  | { name: 'post'; id: number }
  | { name: 'artist'; id: number }
  | { name: 'queues' }
  | { name: 'queue'; id: number }
  | { name: 'import' }
  | { name: 'jobs' }
  | { name: 'missing' }

export function currentAppPath(): string {
  const path = appPath(location.pathname) ?? APP_ROOT
  const rest = path === APP_ROOT ? '/' : path.slice(APP_ROOT.length) || '/'
  return rest + location.search
}

export function readRoute(raw: string): Route {
  const path = raw.split(/[?#]/)[0].replace(/^\/app(?=\/|$)/, '') || '/'
  const parts = path.split('/').filter(Boolean)
  if (parts.length === 0) return { name: 'dashboard' }
  if (parts[0] === 'posts' && parts.length === 1) return { name: 'posts' }
  if (parts[0] === 'posts' && parts.length === 2 && /^\d+$/.test(parts[1])) {
    return { name: 'post', id: Number(parts[1]) }
  }
  if (parts[0] === 'artists' && parts.length === 1) return { name: 'artists' }
  if (parts[0] === 'artists' && parts.length === 2 && /^\d+$/.test(parts[1])) {
    return { name: 'artist', id: Number(parts[1]) }
  }
  if (parts[0] === 'queue' && parts.length === 1) return { name: 'queues' }
  if (parts[0] === 'queue' && parts.length === 2 && /^\d+$/.test(parts[1])) {
    return { name: 'queue', id: Number(parts[1]) }
  }
  if (parts[0] === 'import' && parts.length === 1) return { name: 'import' }
  if (parts[0] === 'jobs' && parts.length === 1) return { name: 'jobs' }
  return { name: 'missing' }
}

/** Translate a server action's `location` into this app's route space. */
export function serverToAppPath(location: string): string {
  const [rawPath, query] = location.split('?')
  let path = rawPath.replace(/^\/app(?=\/|$)/, '')
  const queue = path.match(/^\/channels\/(\d+)\/queue$/)
  if (path === '/') {
    // keep the dashboard
  } else if (path === '/channels') {
    path = '/queue'
  } else if (queue) {
    path = '/queue/' + queue[1]
  } else if (/^\/posts\/\d+\/delete$/.test(path)) {
    path = path.replace(/\/delete$/, '')
  } else if (path === '/jobs' || path === '/import' || path === '/posts' || path === '/artists'
    || /^\/(?:posts|artists)\/\d+$/.test(path) || /^\/queue(?:\/\d+)?$/.test(path)) {
    // already an app path
  } else {
    path = '/'
  }
  return path + (query ? '?' + query : '')
}

export function appHref(path: string): string {
  return appUrl(APP_ROOT + path)
}

export function useLocation(): { path: string; navigate: (next: string, replace?: boolean) => void } {
  const [path, setPath] = useState(currentAppPath)
  useEffect(() => {
    const pop = () => setPath(currentAppPath())
    window.addEventListener('popstate', pop)
    return () => window.removeEventListener('popstate', pop)
  }, [])
  const navigate = useCallback((next: string, replace = false) => {
    const target = serverToAppPath(next)
    const current = currentAppPath()
    if (target === current) return
    if (replace) history.replaceState(null, '', appHref(target))
    else history.pushState(null, '', appHref(target))
    setPath(target)
    scrollTo(0, 0)
  }, [])
  return { path, navigate }
}
