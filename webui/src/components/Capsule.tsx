import { postStateLabel } from '../labels'
import { InlineIcon, type IconName } from './icons'

const stateIcon: Record<string, IconName> = {
  approved: 'check',
  rejected: 'cross',
  archived: 'archive',
}

/**
 * The fixed four-slot compact status: state, Sent, NSFW, AI-generated.
 * Slots always keep their place; empty slots are tinted, never hidden, so a
 * glance can compare cards. Words remain in detail and queue views.
 */
export function Capsule({ state, sent = false, nsfw = false, ai = false }: {
  state: string
  sent?: boolean
  nsfw?: boolean
  ai?: boolean
}) {
  const words = [postStateLabel(state), sent && 'Sent', nsfw && 'NSFW', ai && 'AI-generated']
    .filter(Boolean) as string[]
  return <span className="capsule" role="img" aria-label={words.join(' · ')}>
    <span className="capsule-slot" data-on="true" data-tip={postStateLabel(state)}>
      <InlineIcon name={stateIcon[state] ?? 'dot'} size={11} />
    </span>
    <span className="capsule-slot" data-on={sent || undefined} data-tip={sent ? 'Sent to Telegram' : 'Not sent'}>
      <InlineIcon name="plane" size={11} />
    </span>
    <span className="capsule-slot" data-on={nsfw || undefined} data-tip={nsfw ? 'NSFW' : 'SFW'}>
      <InlineIcon name="eyeOff" size={11} />
    </span>
    <span className="capsule-slot" data-on={ai || undefined} data-tip={ai ? 'AI-generated' : 'Not AI-generated'}>
      <InlineIcon name="sparkle" size={11} />
    </span>
  </span>
}
