import type { JobKind } from '../api'
import { sentence } from '../labels'

export function JobKinds({ kinds }: { kinds?: JobKind[] }) {
  if (!kinds?.length) return null
  return <details className="job-kinds">
    <summary>Job types</summary>
    <dl>
      {kinds.map(({ kind, label, description, target }) => <div key={kind}>
        <dt>{sentence(label)}</dt>
        <dd>{description}</dd>
        <dd className="hint">Target: {target}</dd>
      </div>)}
    </dl>
  </details>
}
