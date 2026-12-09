import type { ActionFields, ActionResult } from '../api'
import { apiUrl } from '../paths'

export class RequestError extends Error {
  constructor(public status: number, message: string) { super(message) }
}

// The mobile app authenticates with a bearer token because Telegram may run it
// in a context where cookies are blocked. The admin never sets this.
let bearer: string | null = null

export function setBearer(token: string | null) {
  bearer = token
}

export async function api<T>(path: string, options: RequestInit = {}): Promise<T> {
  const headers = new Headers(options.headers)
  if (!headers.has('Accept')) headers.set('Accept', 'application/json')
  if (bearer && !headers.has('Authorization')) headers.set('Authorization', 'Bearer ' + bearer)
  const response = await fetch(apiUrl(path), {
    ...options,
    credentials: 'same-origin',
    cache: 'no-store',
    headers,
  })
  const result = await response.json().catch(() => null)
  if (!response.ok) throw new RequestError(response.status, result?.error || 'Request failed (' + response.status + ')')
  return result as T
}

export const friendly = (error: unknown) => error instanceof Error ? error.message : 'Request failed'
export const expired = (error: unknown) => error instanceof RequestError && error.status === 401

export function action(path: string, fields: ActionFields, csrf: string, signal?: AbortSignal,
  method: 'POST' | 'DELETE' = 'POST') {
  const body = new URLSearchParams({ csrf })
  for (const [name, value] of Object.entries(fields)) {
    if (value != null) body.set(name, String(value))
  }
  return api<ActionResult>(path, { method, body, signal })
}
