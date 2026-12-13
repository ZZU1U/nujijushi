import { Badge } from './Badge'
import { postStateLabel } from '../labels'

/**
 * Post state, in words, with the state class the theme already styles.
 * The compact four-slot capsule uses the same vocabulary; detail and queue
 * screens keep the explicit word.
 */
export function StatusBadge({ state, className }: { state: string; className?: string }) {
  return <Badge className={['state-' + state, className].filter(Boolean).join(' ')}>
    {postStateLabel(state)}
  </Badge>
}
