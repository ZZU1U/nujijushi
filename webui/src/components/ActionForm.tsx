import { useEffect, useRef, useState, type FormEvent, type FormHTMLAttributes, type ReactNode } from 'react'
import { action, expired, friendly, type ActionFields, type ActionResult } from '../api'
import { useActions } from '../context'
import { apiUrl } from '../paths'
import { can, endpointRequirement, isOwner, requirementLabel } from '../permissions'

type FormProps = Omit<FormHTMLAttributes<HTMLFormElement>, 'method' | 'action' | 'onSubmit'> & {
  action: string
  /** Request method for the API call; the form itself is always submitted by JS. */
  method?: 'POST' | 'DELETE'
  fields?: ActionFields
  beforeSubmit?: () => Promise<boolean>
  onBusyChange?: (busy: boolean) => void
  onSaved?: (result: ActionResult) => void
  onJobDone?: () => void
  feedback?: 'inline' | 'notice'
  /** Opt in to following a response that resets the query on the same page. */
  followLocationQuery?: boolean
  dirtyGuard?: boolean
  dirtyMessage?: string
  children?: ReactNode
}

function formValues(form: HTMLFormElement, fields: ActionFields | undefined, button: HTMLElement | null) {
  const values = new URLSearchParams()
  for (const [name, value] of new FormData(form).entries()) {
    if (typeof value === 'string') values.set(name, value)
  }
  for (const [name, value] of Object.entries(fields ?? {})) {
    if (value != null) values.set(name, String(value))
    else values.delete(name)
  }
  if (button instanceof HTMLButtonElement && button.name) values.set(button.name, button.value)
  return values
}

export function ActionForm({
  action: endpoint, method = 'POST', fields, beforeSubmit, onBusyChange, onSaved, onJobDone,
  feedback = 'notice', followLocationQuery = false,
  dirtyGuard = false, dirtyMessage = 'Discard unsaved changes?', children, ...props
}: FormProps) {
  const page = useActions()
  const requirement = endpointRequirement(endpoint, method)
  const permitted = requirement == null || requirement === 'authenticated'
    || (requirement === 'owner' ? isOwner(page.principal) : can(page.principal, requirement))
  const pending = useRef(false)
  const path = useRef(page.path)
  path.current = page.path
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [failed, setFailed] = useState(false)
  const [dirty, setDirty] = useState(false)
  // Confirmed actions arm on the first press and run on the second, in place
  // of a browser dialog: the warning sits next to the button it protects.
  const [armed, setArmed] = useState<string | null>(null)

  useEffect(() => {
    if (!dirtyGuard || !dirty) return
    const unregister = page.guardNavigation(async () => window.confirm(dirtyMessage))
    const beforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault()
      event.returnValue = ''
    }
    window.addEventListener('beforeunload', beforeUnload)
    return () => {
      unregister()
      window.removeEventListener('beforeunload', beforeUnload)
    }
  }, [dirty, dirtyGuard, dirtyMessage, page])

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (pending.current) return
    const form = event.currentTarget
    const submittedAt = page.path
    const button = (event.nativeEvent as SubmitEvent).submitter
    const confirm = button?.dataset.confirm || form.dataset.confirm
    // Arm per button, not per form: two confirmed buttons on one form each
    // need their own first press.
    const armKey = confirm == null ? null
      : confirm + '\u0000' + (button instanceof HTMLButtonElement ? button.name : '') + '\u0000' + (button instanceof HTMLButtonElement ? button.value || button.textContent?.trim() || '' : '')
    if (!confirm) {
      setArmed(null)
    } else if (armed !== armKey) {
      // First press arms the action; the warning renders where the button is.
      setArmed(armKey)
      if (button instanceof HTMLElement) button.dataset.armed = ''
      setMessage('Press again to confirm — ' + confirm)
      return
    }
    setArmed(null)
    if (button instanceof HTMLElement) delete button.dataset.armed
    pending.current = true
    setBusy(true)
    onBusyChange?.(true)
    setFailed(false)
    setMessage('')
    try {
      if (beforeSubmit && !await beforeSubmit()) return
      if (!form.isConnected || path.current !== submittedAt) return
      const values = formValues(form, fields, button)
      setMessage(form.hasAttribute('data-verify-destination') && values.get('tg_id')?.trim() !== form.dataset.verifyDestination
        ? 'Checking Telegram…' : 'Working…')
      const result = await action(endpoint, Object.fromEntries(values), page.csrf, undefined, method)
      if (!form.isConnected || path.current !== submittedAt) return
      if (endpoint === '/logout') {
        page.expire()
        return
      }
      setDirty(false)
      onSaved?.(result)
      const target = result.location ? new URL(result.location, location.origin) : undefined
      const current = new URL(page.path, location.origin)
      // Refresh the current resource when an action returns a section on the same page.
      if (target && target.pathname !== current.pathname) {
        page.navigate(result.location!)
      } else if (target && followLocationQuery && target.search !== current.search) {
        page.navigate(result.location!, true)
      } else {
        await page.refresh()
      }
      setMessage(feedback === 'inline' ? result.message : '')
      if (feedback === 'notice') page.notice(result.message)
      // Do not hold the form open until every job finishes: imports and other
      // background work can take minutes, and forms such as the import box must
      // stay usable while a previous job is still running. The relative ordering
      // of the refresh/error handling stays the same, just detached from submit.
      const jobTasks = result.job_ids.map((id) => page.follow(id))
      void Promise.all(jobTasks).then(async (jobs) => {
        if (!form.isConnected || path.current !== submittedAt) return
        const failure = jobs.find((job) => job?.state === 'failed')
        if (jobs.some((job) => job?.state === 'done')) {
          onJobDone?.()
          await page.refresh()
        }
        if (failure && feedback === 'inline') {
          setFailed(true)
          setMessage(failure.message || 'The job failed')
        }
      }).catch(() => { /* page.follow reports its own failures */ })
    } catch (error) {
      if (!form.isConnected || path.current !== submittedAt) return
      if (expired(error)) page.expire()
      else {
        setMessage(friendly(error))
        setFailed(true)
      }
    } finally {
      pending.current = false
      setBusy(false)
      onBusyChange?.(false)
    }
  }

  if (!permitted) {
    const label = requirementLabel(requirement!)
    const className = typeof props.className === 'string' ? props.className : undefined
    const inline = className?.split(/\s+/).includes('inline') ?? false
    return <form {...props} method="post" action={apiUrl(endpoint)} aria-disabled="true"
      data-requires-permission={requirement ?? undefined}
      className={[className, 'permission-denied'].filter(Boolean).join(' ')}
      onSubmit={(event) => event.preventDefault()}>
      {!inline && <p className="permission-note hint" role="note">Read only — this action requires <code>{label}</code>.</p>}
      <fieldset disabled className="permission-fieldset" title={'Requires ' + label}>{children}</fieldset>
    </form>
  }

  return <form {...props} method="post" action={apiUrl(endpoint)} aria-busy={busy || undefined}
    onInput={dirtyGuard ? () => { if (!dirty) setDirty(true) } : undefined} onSubmit={submit}>
    {children}
    {message && <span className={'action-feedback' + (failed ? ' action-error' : '')}
      role={failed ? 'alert' : 'status'}>{message}</span>}
  </form>
}
