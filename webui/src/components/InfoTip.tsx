import { useEffect, useId, useRef, useState, type MouseEvent, type PointerEvent, type ReactNode } from 'react'

const HOVER_OPEN_MS = 300
const HOVER_CLOSE_MS = 120

/**
 * A small circled "i" that opens a styled note. Hovering opens it after 0.3 s;
 * clicking pins it open for touch and keyboard use. A pointer-down outside,
 * Escape, focus leaving the trigger and note, or another click closes it again.
 */
export function InfoTip({ label, children, className }: {
  label: string
  children: ReactNode
  className?: string
}) {
  const id = useId()
  const ref = useRef<HTMLDetailsElement>(null)
  const [open, setOpen] = useState(false)
  const pinned = useRef(false)
  const openTimer = useRef(0)
  const closeTimer = useRef(0)

  const clearTimers = () => {
    window.clearTimeout(openTimer.current)
    window.clearTimeout(closeTimer.current)
  }

  useEffect(() => {
    const node = ref.current
    if (!node) return undefined
    const close = (event: Event) => {
      if (!open || !(event.target instanceof Node) || node.contains(event.target)) return
      clearTimers()
      pinned.current = false
      setOpen(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !open) return
      clearTimers()
      pinned.current = false
      setOpen(false)
      node.querySelector('summary')?.focus()
    }
    const focusOut = (event: FocusEvent) => {
      if (!open || !(event.target instanceof Node) || !node.contains(event.target)) return
      if (event.relatedTarget instanceof Node && node.contains(event.relatedTarget)) return
      clearTimers()
      pinned.current = false
      setOpen(false)
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', escape)
    document.addEventListener('focusout', focusOut)
    return () => {
      document.removeEventListener('pointerdown', close)
      document.removeEventListener('keydown', escape)
      document.removeEventListener('focusout', focusOut)
    }
  }, [open])

  useEffect(() => clearTimers, [])

  function hover(event: PointerEvent<HTMLDetailsElement>) {
    if (event.pointerType !== 'mouse') return
    window.clearTimeout(closeTimer.current)
    if (open || pinned.current) return
    window.clearTimeout(openTimer.current)
    openTimer.current = window.setTimeout(() => setOpen(true), HOVER_OPEN_MS)
  }

  function leave(event: PointerEvent<HTMLDetailsElement>) {
    if (event.pointerType !== 'mouse') return
    window.clearTimeout(openTimer.current)
    if (pinned.current) return
    window.clearTimeout(closeTimer.current)
    closeTimer.current = window.setTimeout(() => setOpen(false), HOVER_CLOSE_MS)
  }

  function toggle(event: MouseEvent<HTMLElement>) {
    event.preventDefault()
    clearTimers()
    if (pinned.current) {
      pinned.current = false
      setOpen(false)
    } else {
      pinned.current = true
      setOpen(true)
    }
  }

  return <details ref={ref} className={['info-tip', className].filter(Boolean).join(' ')} open={open}
    onPointerEnter={hover} onPointerLeave={leave}>
    <summary aria-label={label} title={label} aria-describedby={id} onClick={toggle}>
      <span aria-hidden="true">i</span>
    </summary>
    <div className="info-tip-body" id={id} role="note">{children}</div>
  </details>
}
