import { useEffect, useId, useRef, type ReactNode } from 'react'

/**
 * A small circled "i" that opens a styled note. Native `<details>` keeps it
 * keyboard- and touch-friendly; a pointer-down outside closes it again.
 */
export function InfoTip({ label, children, className }: {
  label: string
  children: ReactNode
  className?: string
}) {
  const id = useId()
  const ref = useRef<HTMLDetailsElement>(null)

  useEffect(() => {
    const node = ref.current
    if (!node) return undefined
    const close = (event: Event) => {
      if (node.open && event.target instanceof Node && !node.contains(event.target)) node.open = false
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !node.open) return
      node.open = false
      node.querySelector('summary')?.focus()
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', escape)
    return () => {
      document.removeEventListener('pointerdown', close)
      document.removeEventListener('keydown', escape)
    }
  }, [])

  return <details ref={ref} className={['info-tip', className].filter(Boolean).join(' ')}>
    <summary aria-label={label} title={label} aria-describedby={id}><span aria-hidden="true">i</span></summary>
    <div className="info-tip-body" id={id} role="note">{children}</div>
  </details>
}
