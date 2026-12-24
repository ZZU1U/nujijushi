import { useState } from 'react'
import { ActionForm, TextArea, TextField, PageLink } from '../ui'
import { ChannelSelect } from '../components/ChannelSelect'
import { Field } from '../components/Field'
import { InfoTip } from '../components/InfoTip'
import { PageHeader } from '../components/PageHeader'
import { FormActions } from '../components/FormActions'
import { JobTable, LoadOlderJobs, useJobPages } from '../components/JobTable'
import { SwitchField } from '../components/Switch'
import type { ImportPage } from '../api'

export function Import({ data }: { data: ImportPage }) {
  const { parallel, waiting, cookies } = data
  const { jobs, cursor, busy, failed, load } = useJobPages(data, '/import', 10)
  const [targets, setTargets] = useState('')
  const [channel, setChannel] = useState('')
  const [targetError, setTargetError] = useState('')
  const createSavedPost = data.create_saved_post !== false
  return <>
    <PageHeader title="Import artwork" info={<InfoTip label="Import targets and options">
      <p>
        One target per line: a post URL or a folder on the server. Cookies are read from
        <code>{cookies}</code> when a site needs them.
      </p>
      <p>
        Patreon post links import natively and fall back to gallery-dl automatically; a Patreon
        creator page downloads through gallery-dl. Use <b>Watched sources</b> to follow a creator.
      </p>
      <p>
        Pawchive post links import natively. A Pawchive creator page downloads every post through
        gallery-dl; use <b>Watched sources</b> to follow a creator instead.
      </p>
      {createSavedPost ? (
        <p>
          Pick a channel under <b>After import</b> to queue the new posts there when the import
          finishes; <b>Queue priority</b> orders them. Without a channel, saved posts aren't queued.
        </p>
      ) : (
        <p>
          Saved posts are off, so imports archive the source and its media without creating a
          saved post and import-and-queue is unavailable.
        </p>
      )}
      <p>
        {parallel} import{parallel === 1 ? '' : 's'} {parallel === 1 ? 'runs' : 'run'} in parallel
        {waiting > 0 ? ', ' + waiting + ' waiting' : ''}. Raise <code>[import] max_concurrent</code> to
        run more at once — gallery-dl is network and disk heavy, so more is not always faster.
      </p>
    </InfoTip>} />
    <section className="panel">
      <ActionForm action="/import" fields={{ targets }} dirtyGuard beforeSubmit={async () => {
        if (targets.trim()) { setTargetError(''); return true }
        setTargetError('Enter at least one URL or path.')
        return false
      }} onSaved={(result) => {
        if (result.job_ids.length) { setTargets((draft) => draft === targets ? '' : draft); setTargetError('') }
      }}>
        <Field label="Import targets" hint="One URL or path per line; mixed sources are allowed." error={targetError}>
          <TextArea name={"targets"} rows={6} spellCheck={"false"} placeholder={"https://www.pixiv.net/artworks/123456\nhttps://www.patreon.com/posts/123456789\nhttps://pawchive.pw/patreon/user/2339026/post/176707628\nhttps://x.com/someone/status/1234567890\n/Users/me/Pictures/dump/set-01"} value={targets} onChange={(event) => { setTargets(event.target.value); setTargetError('') }}></TextArea>
        </Field>
        <p className="hint">Each line is one job; the worker picks it up within seconds.</p>
        {createSavedPost ? (
          <div className="grid-form">
            <Field label="After import">
              <ChannelSelect channels={data.channels ?? []} name="channel" value={channel}
                emptyLabel="Do not queue" onChange={(event) => setChannel(event.target.value)} />
            </Field>
            <Field label="Queue priority">
              <TextField name="priority" type="number" defaultValue={0} min="0" disabled={!channel} />
            </Field>
          </div>
        ) : (
          <p className="hint">
            Saved posts are off (<code>[import] create_saved_post = false</code>): imports archive the
            source and its media without creating a saved post, and import-and-queue is unavailable.
          </p>
        )}
        <SwitchField name="reuse_active" label="Reuse an active import target" />
        <FormActions>
          <button type="submit">Start import</button>
        </FormActions>
      </ActionForm>
    </section>

    <section className="panel">
      <div className="panel-heading">
        <h2>Jobs</h2>
        <span className="hint">{parallel} at a time{waiting > 0 ? ' · ' + waiting + ' waiting' : ''}</span>
        <PageLink className="hint" href="/jobs">All jobs →</PageLink>
      </div>
      <JobTable jobs={jobs} layout="imports" empty={<p className="hint">No jobs yet.</p>} />
      <LoadOlderJobs cursor={cursor} busy={busy} failed={failed} onLoad={() => void load()} />
    </section>
  </>
}
