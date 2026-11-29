import { useEffect, useRef, useState } from 'react'
import { ACTION } from '../labels'

/** Telegram markup is HTML; the clipboard should get the readable text. */
export function plainCaption(html: string) {
  const template = document.createElement('template')
  template.innerHTML = html
  template.content.querySelectorAll('br').forEach((br) => br.replaceWith('\n'))
  return (template.content.textContent ?? '').replace(/[ \t]+\n/g, '\n').trim()
}

export function CopyCaption({ caption, label = ACTION.copyCaption }: {
  caption: string
  label?: string
}) {
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle')
  const timer = useRef(0)
  useEffect(() => () => window.clearTimeout(timer.current), [])

  async function copy() {
    try {
      await navigator.clipboard.writeText(plainCaption(caption))
      setState('copied')
    } catch {
      setState('failed')
    }
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => setState('idle'), 1800)
  }

  return <button type="button" className="small ghost copy-caption" onClick={copy} aria-live="polite">
    {state === 'copied' ? 'Copied' : state === 'failed' ? 'Copy failed' : label}
  </button>
}
