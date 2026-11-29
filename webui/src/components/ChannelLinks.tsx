import { PageLink } from './PageLink'
import { channelPath } from '../routes'
import { ACTION } from '../labels'

export function ChannelLinks({ channelId }: { channelId: number }) {
  return <>
    <PageLink className="button small ghost" href={channelPath(channelId, '/queue')}>{ACTION.viewQueue}</PageLink>
    <PageLink className="button small ghost" href={channelPath(channelId, '/preview')}>{ACTION.preview}</PageLink>
  </>
}
