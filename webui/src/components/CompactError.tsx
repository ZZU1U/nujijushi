import { useEffect, useId, useRef, useState } from 'react'

/** Keep a row compact; a top-layer popover can escape the scrolling table. */
export function CompactError({ message }: { message: string }) {
  const id = useId()
  const trigger = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLSpanElement>(null)
  const timer = useRef(0)
  const pinned = useRef(false)
  const [open, setOpen] = useState(false)

  function show() {
    const button = trigger.current
    const popup = panel.current
    if (!button || !popup?.showPopover || popup.matches(':popover-open')) return
    popup.showPopover()
    const rect = button.getBoundingClientRect()
    const { offsetWidth: width, offsetHeight: height } = popup
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8))
    const below = rect.bottom + 4
    const top = below + height <= window.innerHeight - 8 ? below : Math.max(8, rect.top - height - 4)
    popup.style.left = `${left}px`
    popup.style.top = `${top}px`
  }

  function close() {
    window.clearTimeout(timer.current)
    pinned.current = false
    if (panel.current?.hidePopover && panel.current.matches(':popover-open')) panel.current.hidePopover()
  }

  function enter() {
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(show, 250)
  }

  function leave() {
    window.clearTimeout(timer.current)
    if (!pinned.current && !trigger.current?.matches(':focus-visible')) {
      timer.current = window.setTimeout(close, 150)
    }
  }

  useEffect(() => () => window.clearTimeout(timer.current), [])
  useEffect(() => {
    if (!open) return
    function onScroll(event: Event) {
      if (event.target instanceof Node && panel.current?.contains(event.target)) return
      close()
    }
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', close)
    return () => {
      window.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('resize', close)
    }
  }, [open])

  return <span className="compact-error" onPointerEnter={(event) => { if (event.pointerType === 'mouse') enter() }}
    onPointerLeave={(event) => { if (event.pointerType === 'mouse') leave() }}>
    <button ref={trigger} type="button" className="compact-error-line" data-role="message" aria-controls={id}
      aria-label="Full error message" aria-describedby={id} aria-expanded={open}
      title={typeof HTMLElement.prototype.showPopover === 'function' ? undefined : message}
      onFocus={(event) => { if (event.currentTarget.matches(':focus-visible')) show() }}
      onBlur={() => { if (!pinned.current) close() }}
      onClick={() => {
        window.clearTimeout(timer.current)
        if (pinned.current) close()
        else { pinned.current = true; show() }
      }}>{message}</button>
    <span ref={panel} id={id} className="compact-error-tip" role="tooltip" popover="auto"
      onToggle={(event) => {
        setOpen(event.newState === 'open')
        if (event.newState === 'closed') pinned.current = false
      }}>{message}</span>
  </span>
}
