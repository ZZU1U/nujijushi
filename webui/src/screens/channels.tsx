import { Fragment } from 'react'
import { ActionForm, TextField, SelectField, Timezones, text, capitalize, listKey, PageLink } from '../ui'
import type { ChannelsPage, ChannelSummaryRow } from '../api'
import { Badge } from '../components/Badge'
import { ChannelLinks } from '../components/ChannelLinks'
import { DataTable, type Column } from '../components/DataTable'
import { Field } from '../components/Field'
import { FormActions } from '../components/FormActions'
import { SwitchField } from '../components/Switch'
import { NSFW_POLICY_OPTIONS, nsfwPolicyLabel } from '../labels'
import { PageHeader } from '../components/PageHeader'

const columns: Column<ChannelSummaryRow>[] = [
  {
    label: 'alias',
    cell: (channel) => <><code>{channel.alias}</code>{channel.discovered && <> <Badge>Discovered</Badge></>}</>,
  },
  {
    label: 'channel',
    cell: (channel) => <>
      <PageLink href={text('/channels/', channel.id, '/edit')}>{channel.title}</PageLink>
      <div className="hint">{channel.tg_id}</div>
      {channel.paused && <Badge tone="red">Paused</Badge>}
      {!channel.enabled && <Badge>Disabled</Badge>}
    </>,
  },
  { label: 'queue', cell: (channel) => channel.queued },
  { label: 'every', cell: (channel) => channel.interval + 'm' },
  { label: 'window', className: 'hint', cell: (channel) => channel.active },
  { label: 'nsfw', cell: (channel) => <Badge>{nsfwPolicyLabel(channel.nsfw_policy)}</Badge> },
  { label: 'tags', className: 'hint', cell: (channel) => text(channel.tag_style, ' · ', channel.attribution) },
  { label: 'next', className: 'hint', cell: (channel) => channel.next },
  {
    label: 'actions', hideLabel: true, className: 'actions',
    cell: (channel) => <ChannelLinks channelId={channel.id} />,
  },
]

export function Channels({ data }: { data: ChannelsPage }) {
  const { channels, timezones, templates } = data
  const browserTimeZone = Intl.DateTimeFormat().resolvedOptions().timeZone || 'Europe/Berlin'
  return <>
    <PageHeader title="Channels"
      description="Each channel has its own schedule, NSFW policy and caption template." />
    <section className="panel">
      <DataTable label="Channels" rows={channels} columns={columns} rowKey={(channel) => channel.id}
        empty={<p className="hint">None yet — add one below.</p>} />
    </section>

    <section className="panel" id="add-channel">
      <h2>Add a channel</h2>
      <p className="hint">
        Create the channel in Telegram, add your bot as an administrator with "post messages",
        then paste its <code>@username</code> or numeric id (<code>-100…</code>).
      </p>
      <ActionForm action="/channels" className="grid-form" data-verify-destination="" dirtyGuard>
        <Field label="alias"><TextField name="alias" required placeholder="night-shift" pattern={"[A-Za-z0-9_\\-]+"} /></Field>
        <Field label="title"><TextField name="title" required placeholder="Late night art" /></Field>
        <Field label="channel"><TextField name="tg_id" required placeholder="@mychannel" /></Field>
        <Field label="interval (minutes)"><TextField name="interval_minutes" type="number" min="1" defaultValue="180" /></Field>
        <Field label="active from"><TextField name="active_from" defaultValue="09:00" /></Field>
        <Field label="active to"><TextField name="active_to" defaultValue="23:00" /></Field>
        <Field label="timezone"><TextField name="tz" list="tz-zones" defaultValue={browserTimeZone} placeholder="Europe/Berlin" autoComplete="off" spellCheck="false" /></Field>
        <Field label="nsfw policy">
          <SelectField name="nsfw_policy" defaultValue="spoil">
            {NSFW_POLICY_OPTIONS.map((policy) => <option key={policy.value} value={policy.value}>{policy.label}</option>)}
          </SelectField>
        </Field>
        <Field label="caption template">
          <SelectField name="template_name">
            {templates.map((t, index) => <Fragment key={listKey(t, index)}><option value={t}>{capitalize(t)}</option></Fragment>)}
          </SelectField>
        </Field>
        <SwitchField name="enabled" label="Enable scheduled publishing now" />
        <SwitchField name="include_source_tag" label="Add source hashtag" defaultChecked />
        <FormActions><button type="submit">Create channel</button></FormActions>
      </ActionForm>
      <Timezones zones={timezones} />
    </section>
  </>
}
