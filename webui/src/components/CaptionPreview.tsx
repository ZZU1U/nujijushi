import { createElement, memo, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react'
import { externalUrl } from '../utils'

const captionTags = new Set(['b', 'strong', 'i', 'em', 'u', 'ins', 's', 'strike', 'del', 'code', 'pre', 'blockquote', 'br'])
const discardedTags = new Set(['script', 'style', 'iframe', 'object', 'embed', 'template'])

/**
 * Telegram conceals a spoiler until it is tapped, so the preview does too:
 * the text stays in the DOM but painted over and out of the accessibility
 * tree, and a keyboard-operable toggle swaps in the content. Tapping again
 * conceals it, like the client does; a revealed link still follows its href
 * instead of toggling.
 */
function Spoiler({ children }: { children: ReactNode }) {
  const [revealed, setRevealed] = useState(false)
  const onInnerLink = (target: EventTarget | null) =>
    target instanceof Element && target.closest('a') !== null
  return <span
    className="tg-spoiler"
    data-revealed={revealed || undefined}
    role="button"
    tabIndex={0}
    aria-pressed={revealed}
    aria-label={revealed ? undefined : 'Spoiler, activate to reveal'}
    onClick={(event) => {
      if (revealed && onInnerLink(event.target)) return
      // A concealed spoiler must not act: a click inside — including on a
      // link — only toggles the cover.
      event.preventDefault()
      setRevealed(!revealed)
    }}
    onKeyDown={(event: ReactKeyboardEvent<HTMLSpanElement>) => {
      if (event.key !== 'Enter' && event.key !== ' ') return
      if (revealed && onInnerLink(event.target)) return
      event.preventDefault()
      setRevealed(!revealed)
    }}
  >{children}</span>
}

function captionNodes(parent: ParentNode): ReactNode[] {
  return Array.from(parent.childNodes, (node, key) => {
    if (node.nodeType === Node.TEXT_NODE) return node.textContent
    if (!(node instanceof Element) || discardedTags.has(node.localName)) return null
    const tag = node.localName
    if (tag === 'br') return <br key={key} />
    const children = captionNodes(node)
    if (tag === 'a') {
      const href = externalUrl(node.getAttribute('href'))
      return href ? <a key={key} href={href} target="_blank" rel="noopener noreferrer">{children}</a> : <span key={key}>{children}</span>
    }
    if (tag === 'tg-spoiler' || (tag === 'span' && node.classList.contains('tg-spoiler'))) {
      return <Spoiler key={key}>{children}</Spoiler>
    }
    return captionTags.has(tag) ? createElement(tag, { key }, children) : <span key={key}>{children}</span>
  })
}

export const CaptionPreview = memo(function CaptionPreview({ caption }: { caption: string }) {
  const template = document.createElement('template')
  template.innerHTML = caption
  return <div className="caption">{captionNodes(template.content)}</div>
})
