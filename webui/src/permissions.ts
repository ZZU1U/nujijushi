export const PERMISSIONS = [
  'view', 'import', 'curate', 'queue', 'publish', 'channels', 'storage', 'settings',
] as const

export type Permission = (typeof PERMISSIONS)[number]

export interface Principal {
  label: string
  owner: boolean
  permissions: Permission[]
}

export const PERMISSION_LABELS: Record<Permission, string> = {
  view: 'View',
  import: 'Import',
  curate: 'Curate',
  queue: 'Queue',
  publish: 'Publish',
  channels: 'Channels',
  storage: 'Storage',
  settings: 'Settings',
}

export const PERMISSION_HINTS: Record<Permission, string> = {
  view: 'Open admin screens and browse posts, artists, channels, jobs and settings reads.',
  import: 'Submit imports and retry failed import jobs.',
  curate: 'Review and edit posts, tags, artwork, artists, watches and duplicate rules.',
  queue: 'Add, pin, skip, requeue or remove queue entries.',
  publish: 'Publish now and flush channel queues.',
  channels: 'Create, edit, schedule and delete channels.',
  storage: 'Upload pending mirrors and reclaim, clean up or clear media.',
  settings: 'Save archive defaults.',
}

/** Mobile and legacy contexts without a principal keep the current full UI. */
export function can(principal: Principal | null | undefined, permission: Permission): boolean {
  if (!principal) return true
  return principal.owner || principal.permissions.includes(permission)
}

export function isOwner(principal: Principal | null | undefined): boolean {
  return !principal || principal.owner
}

export type Requirement = Permission | 'owner' | 'authenticated' | null

const RULES: { method: 'POST' | 'DELETE'; pattern: RegExp; requirement: Requirement }[] = [
  { method: 'POST', pattern: /^\/logout$/, requirement: 'authenticated' },
  { method: 'POST', pattern: /^\/posts$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+\/delete$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+\/tags$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+\/queue$/, requirement: 'queue' },
  { method: 'POST', pattern: /^\/posts\/\d+\/media$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+\/tag-suggestions$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/posts\/\d+\/rating-suggestion$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/setup\/queue$/, requirement: 'queue' },
  { method: 'POST', pattern: /^\/queue\/action$/, requirement: 'queue' },
  { method: 'POST', pattern: /^\/publish$/, requirement: 'publish' },
  { method: 'POST', pattern: /^\/channels$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/channels\/\d+\/edit$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/channels\/\d+\/template-preview$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/channels\/\d+\/delete$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/channels\/\d+\/flush$/, requirement: 'publish' },
  { method: 'POST', pattern: /^\/channels\/\d+\/schedule$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/channels\/\d+\/preview$/, requirement: 'channels' },
  { method: 'POST', pattern: /^\/storage\/(?:drain|cleanup|prune|rejected-media)$/, requirement: 'storage' },
  { method: 'POST', pattern: /^\/import$/, requirement: 'import' },
  { method: 'POST', pattern: /^\/jobs\/retry$/, requirement: 'import' },
  { method: 'POST', pattern: /^\/settings$/, requirement: 'settings' },
  { method: 'POST', pattern: /^\/duplicates\/(?:reindex|retry|dismiss)$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/recurring$/, requirement: 'curate' },
  { method: 'DELETE', pattern: /^\/recurring$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/artists$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/artists\/\d+\/(?:profile|tags|watches|source-suggestions|merge|accounts)$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/artist-merges\/(?:merge|dismiss|restore)$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/watches$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/watches\/resolve$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/watches\/\d+\/(?:check|toggle|remove)$/, requirement: 'curate' },
  { method: 'POST', pattern: /^\/users$/, requirement: 'owner' },
  { method: 'POST', pattern: /^\/access$/, requirement: 'owner' },
]

/** Map an ActionForm endpoint to the permission the server requires for it. */
export function endpointRequirement(endpoint: string, method: 'POST' | 'DELETE' = 'POST'): Requirement {
  const path = endpoint.split(/[?#]/)[0].replace(/\/+$/, '') || '/'
  return RULES.find((rule) => rule.method === method && rule.pattern.test(path))?.requirement ?? null
}

export function requirementLabel(requirement: Exclude<Requirement, null>): string {
  if (requirement === 'owner') return 'owner access'
  if (requirement === 'authenticated') return 'signed-in access'
  return `${requirement} permission`
}

export interface ScreenAccess {
  allowed: boolean
  message?: string
}

/** Central UI screen guard mirroring the server's read and owner-only route map. */
export function screenAccess(principal: Principal | undefined, pathname: string): ScreenAccess {
  if (!principal) return { allowed: true }
  const path = pathname.replace(/\/+$/, '') || '/'
  if (path === '/login') return { allowed: true }
  if (path === '/access' || path === '/users') {
    return principal.owner
      ? { allowed: true }
      : { allowed: false, message: 'Only the owner can manage admin accounts and bot users.' }
  }
  if (!can(principal, 'view')) {
    return {
      allowed: false,
      message: 'This admin account needs the view permission to open archive screens.',
    }
  }
  if (/^\/channels\/\d+\/(?:edit|delete)$/.test(path) && !can(principal, 'channels')) {
    return { allowed: false, message: 'Channel editing needs the channels permission.' }
  }
  if (/^\/posts\/\d+\/delete$/.test(path) && !can(principal, 'curate')) {
    return { allowed: false, message: 'Deleting posts needs the curate permission.' }
  }
  if (path === '/import' && !can(principal, 'import')) {
    return { allowed: false, message: 'The import screen needs the import permission.' }
  }
  if (path === '/settings' && !PERMISSIONS.some((permission) =>
    (permission === 'settings' || permission === 'storage' || permission === 'curate') && can(principal, permission))) {
    return {
      allowed: false,
      message: 'Settings needs the settings, storage, or curate permission.',
    }
  }
  return { allowed: true }
}
