import { createContext, useContext } from 'react'
import type { Job } from './api'
import { can, isOwner, type Permission, type Principal } from './permissions'

export interface PageActions {
  csrf: string
  /** Present in the desktop admin; absent in the mobile app, which keeps its current full UI. */
  principal?: Principal
  path: string
  navigate: (path: string, replace?: boolean) => void
  refresh: () => void | Promise<void>
  guardNavigation: (guard: () => Promise<boolean>) => () => void
  expire: () => void
  notice: (message: string) => void
  follow: (id: number) => Promise<Job | undefined>
  jobs: ReadonlyMap<number, Job>
  onReady?: () => void
}

export const Actions = createContext<PageActions | null>(null)

export function useActions() {
  const context = useContext(Actions)
  if (!context) throw new Error('Missing admin page context')
  return context
}

export function usePrincipal(): Principal | undefined {
  return useContext(Actions)?.principal
}

export function useCan(permission: Permission): boolean {
  const context = useContext(Actions)
  return can(context?.principal, permission)
}

export function useIsOwner(): boolean {
  const context = useContext(Actions)
  return isOwner(context?.principal)
}
