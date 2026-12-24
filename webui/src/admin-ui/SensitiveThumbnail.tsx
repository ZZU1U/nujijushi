import { useState } from 'react'
import { Thumbnail } from '../components/Thumbnail'

export function SensitiveThumbnail({ hash, postId }: { hash: string; postId: number }) {
  const [shown, setShown] = useState(false)
  const action = shown ? 'Hide' : 'Show'
  return <div className="sensitive-thumbnail" data-covered={!shown || undefined}>
    <div className="sensitive-thumbnail-preview">
      <div className="sensitive-thumbnail-image">{shown && <Thumbnail hash={hash} alt="" />}</div>
    </div>
    <button type="button" className="small sensitive-thumbnail-toggle"
      aria-label={action + ' NSFW thumbnail for post #' + postId} onClick={() => setShown(!shown)}>{action}</button>
  </div>
}
