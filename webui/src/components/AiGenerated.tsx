import { ActionForm } from './ActionForm'
import { Badge } from './Badge'

export function AiGeneratedBadge({ className }: { className?: string }) {
  return <Badge className={['ai-badge', className].filter(Boolean).join(' ')}>AI-generated</Badge>
}

/**
 * The one-tap mark. The desktop editor passes `save` so the tag joins its
 * autosave queue; screens without an editor (the phone detail view) fall back
 * to the ordinary tag form.
 */
export function AiGeneratedControls({ postId, marked, save }: {
  postId: number
  marked: boolean
  save?: () => void
}) {
  if (marked) return <AiGeneratedBadge />
  if (save) return <button type="button" className="small ai-mark" onClick={save}>Mark as AI-generated</button>
  return <ActionForm action={'/posts/' + postId + '/tags'} fields={{ action: 'add', tags: 'ai_generated' }}
    feedback="inline" className="ai-mark-form">
    <button type="submit" className="small ai-mark">Mark as AI-generated</button>
  </ActionForm>
}
