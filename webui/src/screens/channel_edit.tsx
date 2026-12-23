import { Fragment, useEffect, useRef, useState } from 'react'
import { ActionForm, TextField, SelectField, TextArea, CaptionPreview, Timezones, text, capitalize, listKey, PageLink, useActions } from '../ui'
import { action, friendly } from '../api'
import { Badge } from '../components/Badge'
import { CopyCaption } from '../components/CopyCaption'
import { DataTable, type Column } from '../components/DataTable'
import { SwitchField } from '../components/Switch'
import { PageHeader } from '../components/PageHeader'
import { formatDateTimeInZone } from '../time'
import { plural } from '../utils'
import { ACTION, attributionLabel, nsfwPolicyOptionLabel, parseModeLabel } from '../labels'
import type { ChannelEditPage, ChannelSend, TemplatePreview } from '../api'

function sendColumns(timeZone: string): Column<ChannelSend>[] {
  return [
  { label: 'time (' + timeZone + ')', className: 'hint nowrap', width: '11rem',
    cell: (send) => formatDateTimeInZone(send.at_iso, timeZone) },
  {
    label: 'post',
    cell: (send) => send.post_id
      ? <PageLink href={'/posts/' + send.post_id}>#{send.post_id}</PageLink>
      : '—',
  },
  { label: 'result', cell: (send) => send.ok ? <Badge tone="green">OK</Badge> : <Badge tone="red">Fail</Badge> },
  { label: 'note', className: 'hint', cell: (send) => send.error },
  {
    label: 'telegram', hideLabel: true,
    cell: (send) => send.url
      ? <a href={send.url} target="_blank" rel="noopener noreferrer">Open message ↗</a>
      : '—',
  },
  ]
}

export function ChannelEdit({ data }: { data: ChannelEditPage }) {
  const { channel, timezones, policies, tag_styles, attributions, parse_modes, templates, default_template, sample, sample_error, analytics } = data
  const { csrf } = useActions()
  const [template, setTemplate] = useState(channel.template ?? '')
  const [templateName, setTemplateName] = useState(channel.template_name)
  const [preview, setPreview] = useState<TemplatePreview | null>(null)
  const [previewError, setPreviewError] = useState(sample_error ?? '')
  const [previewing, setPreviewing] = useState(false)
  const [balanceQueue, setBalanceQueue] = useState(channel.balance_queue)
  const [shuffleQueue, setShuffleQueue] = useState(channel.shuffle_queue && !channel.balance_queue)
  // The initial response may already have a queued preview or a render error.
  // Without either, fetch a preview with a synthetic post.
  const initial = useRef(sample != null || Boolean(sample_error))
  useEffect(() => {
    if (initial.current) {
      initial.current = false
      return
    }
    const controller = new AbortController()
    const timer = window.setTimeout(async () => {
      setPreviewing(true)
      try {
        const result = await action(
          text('/channels/', channel.id, '/template-preview'),
          { template, template_name: templateName },
          csrf,
          controller.signal,
        ) as unknown as TemplatePreview
        if (controller.signal.aborted) return
        setPreviewError(result.error ?? '')
        if (!result.error) setPreview(result)
      } catch (error) {
        if (!controller.signal.aborted) setPreviewError(friendly(error))
      } finally {
        if (!controller.signal.aborted) setPreviewing(false)
      }
    }, 350)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [channel.id, csrf, template, templateName])
  return <>
    <PageHeader title={channel.title}
      description={channel.tg_id + ' · ' + channel.alias} />
    <div className="cols wide-left">
      <section className="panel">
        <p className="hint">
          <PageLink href={text("/channels/", channel.id, "/queue")}>{ACTION.viewQueue}</PageLink> ·{' '}
          <PageLink href={text("/channels/", channel.id, "/preview")}>Preview next slots</PageLink>
          {channel.paused ? <>
            <span className="badge red">
              {channel.failures > 0
                ? 'Paused after ' + channel.failures + (channel.failures === 1 ? ' failure' : ' failures')
                : 'Paused manually'}
            </span>
          </> : null}
        </p>
        <ActionForm action={text("/channels/", channel.id, "/edit")} data-verify-destination={channel.tg_id} dirtyGuard>
          <h2>Basics</h2>
          <div className="grid-form">
            <label>alias<TextField name="alias" defaultValue={channel.alias} required pattern={"[A-Za-z0-9_\\-]+"} /></label>
            <label>title<TextField name="title" defaultValue={channel.title} required /></label>
            <label>channel id<TextField name="tg_id" defaultValue={channel.tg_id} required /></label>
            <label>interval (minutes)<TextField name="interval_minutes" type="number" min="1" defaultValue={channel.interval_minutes} /></label>
            <label>active from<TextField name="active_from" defaultValue={channel.active_from} /></label>
            <label>active to<TextField name="active_to" defaultValue={channel.active_to} /></label>
            <label>timezone
              <TextField name="tz" list="tz-zones" defaultValue={channel.tz} placeholder="Europe/Berlin" autoComplete="off" spellCheck="false" aria-describedby="tz-hint" />
              <span className="field-hint" id="tz-hint">IANA zone name (e.g. <code>Europe/Berlin</code>) — it sets the clock the active hours and daily cap run on.</span>
            </label>
            <label>nsfw policy
              <SelectField defaultValue={channel.nsfw_policy} name="nsfw_policy">
                {policies.map((policy, index) => <Fragment key={listKey(policy, index)}><option value={policy}>{nsfwPolicyOptionLabel(policy)}</option></Fragment>)}
              </SelectField>
            </label>
          </div>
          <SwitchField name="adaptive_pacing" label="Adaptive pacing" defaultChecked={channel.adaptive_pacing}
            hint="Publish faster while the queue is long and slower when it is short. The interval above sets the normal pace." />
          <SwitchField name="balance_queue" label="Balance queue" defaultChecked={channel.balance_queue}
            onChange={setBalanceQueue}
            hint="Avoid the last artist and favor priority, wait time and fresh tags. Pinned posts still go first." />
          <SwitchField name="shuffle_queue" label="Shuffle queue by artist"
            checked={balanceQueue ? false : shuffleQueue} onChange={setShuffleQueue} disabled={balanceQueue}
            hint={balanceQueue
              ? 'Balance queue replaces artist shuffle on this channel.'
              : 'Prefer a different artist after each send. Pinned posts still go first.'} />
          <SwitchField name="auto_cover" label="Auto cover" defaultChecked={channel.auto_cover}
            hint="Put the best outgoing image first: stills before videos, landscape or square before portrait, then larger images. A saved manual gallery order wins." />
          <details className="panel inset">
            <summary>Advanced channel settings</summary>
            <div className="grid-form">
              <label>daily cap (0 = off)<TextField name="daily_cap" type="number" min="0" defaultValue={channel.daily_cap} /></label>
              <label>jitter (seconds)<TextField name="jitter_secs" type="number" min="0" defaultValue={channel.jitter_secs ?? undefined} /></label>
              <label>artist cooldown<TextField name="artist_cooldown" type="number" min="0" defaultValue={channel.artist_cooldown ?? undefined} />
                <span className="field-hint">Used when shuffle is off.</span>
              </label>
              <label>min media<TextField name="min_media" type="number" min="0" defaultValue={channel.min_media} /></label>
              <label>tag style
                <SelectField defaultValue={channel.tag_style} name="tag_style">
                  {tag_styles.map((t, index) => <Fragment key={listKey(t, index)}><option value={t}>{capitalize(t)}</option></Fragment>)}
                </SelectField>
              </label>
              <label>max tags
                <TextField name="max_tags" type="number" min="0" defaultValue={channel.max_tags} aria-describedby="max-tags-hint" />
              </label>
              <label>attribution
                <SelectField defaultValue={channel.attribution} name="attribution">
                  {attributions.map((a, index) => <Fragment key={listKey(a, index)}><option value={a}>{attributionLabel(a)}</option></Fragment>)}
                </SelectField>
              </label>
              <label>parse mode
                <SelectField defaultValue={channel.parse_mode} name="parse_mode">
                  {parse_modes.map((m, index) => <Fragment key={listKey(m, index)}><option value={m}>{parseModeLabel(m)}</option></Fragment>)}
                </SelectField>
                <span className="field-hint">Must match the template's markup — the built-in presets use HTML.</span>
              </label>
              <label>blocked tags (csv)<TextField name="blocked_tags" defaultValue={channel.blocked_tags} aria-describedby="max-tags-hint" /></label>
              <label>required tags (csv)<TextField name="required_tags" defaultValue={channel.required_tags} /></label>
              <label>built-in template
                <SelectField defaultValue={channel.template_name} name="template_name"
                  onChange={(event) => setTemplateName(event.target.value)}>
                  {templates.map((t, index) => <Fragment key={listKey(t, index)}><option value={t}>{capitalize(t)}</option></Fragment>)}
                </SelectField>
              </label>
            </div>
            <p className="hint" id="max-tags-hint">The AI-generated label is always included for tagged posts and does not count toward the tag limit. Add <code>ai_generated</code> to blocked tags to keep these posts out of this channel.</p>
            <Timezones zones={timezones} />

            <label>caption template (leave empty to use the built-in one)
              <TextArea name={"template"} rows={12} spellCheck={"false"} placeholder={default_template}
                defaultValue={channel.template ?? undefined}
                onChange={(event) => setTemplate(event.target.value)}></TextArea>
            </label>
            <p className="hint">
              Available: <code>author.credit</code>, <code>author.label</code>, <code>author.name</code>, <code>author.given</code>,
              <code>author.handle</code>, <code>author.mention</code>, <code>author.url</code>,
              <code>post.title</code>, <code>post.description</code>, <code>post.url</code>,
              <code>post.date</code>, <code>post.media_count</code>, <code>post.source</code>,
              <code>channel.title</code>, <code>tags</code>, <code>hashtags</code>,
              <code>source_label</code>, <code>source_link</code>, <code>attribution_inline</code>,
              <code>attribution_footer</code>, <code>nsfw</code>, <code>spoiler</code>, <code>ai_generated</code>.
              Filters: <code>truncate_words(n)</code>, <code>hashtags</code>, <code>one_line</code>.
            </p>

          </details>
          <h2>Publishing</h2>
          <div className="switches">
            <SwitchField name="enabled" label="Enabled" defaultChecked={channel.enabled} />
            <SwitchField name="include_source_tag" label="Source hashtag" defaultChecked={channel.include_source_tag} />
            <SwitchField name="silent" label="Silent" defaultChecked={channel.silent} />
            <SwitchField name="protect" label="Protect content" defaultChecked={channel.protect} />
          </div>
          <div className="form-actions">
            <button type="submit">Save channel</button>
            <PageLink className="button small ghost" href={text('/channels/', channel.id, '/delete')}>Remove channel…</PageLink>
          </div>
        </ActionForm>
      </section>

      <aside className="panel" data-live-caption="">
        <h2>Caption preview</h2>
        {previewError && <p className="action-error" role="alert">{previewError}</p>}
        {preview ? <>
          <div className="hint">
            {preview.queued
              ? <>next queued post · {plural(preview.messages, 'message')}</>
              : 'sample post (no eligible queued post for this preview)'}
            {preview.spoiler ? <> · spoiler</> : null}
            {previewing ? <> · updating…</> : null}
          </div>
          <CaptionPreview caption={preview.caption}></CaptionPreview>
          <div className="caption-actions">
            <span className="hint">{preview.length} chars{preview.truncated ? ' · truncated' : ''}</span>
            <CopyCaption caption={preview.caption} />
          </div>
        </> : sample ? <>
          <div className="hint">
            {sample.reason} · {plural(sample.media, 'item')} · {plural(sample.messages, 'message')}
            {sample.spoiler ? <> · spoiler</> : null}
            {previewing ? <> · updating…</> : null}
          </div>
          <CaptionPreview caption={sample.caption}></CaptionPreview>
          <div className="caption-actions">
            <span />
            <CopyCaption caption={sample.caption} />
          </div>
        </> : !previewError && <p className="hint">Preparing caption preview…</p>}
      </aside>
    </div>

    <section className="panel">
      <h2>Activity</h2>
      <div className="stats">
        <div className="stat"><span className="num">{analytics.sent_7d}</span><span className="lbl">sent · 7 days</span></div>
        <div className={analytics.failed_7d > 0 ? 'stat warn' : 'stat'}>
          <span className="num">{analytics.failed_7d}</span><span className="lbl">failed · 7 days</span>
        </div>
        <div className="stat"><span className="num">{analytics.sent_30d}</span><span className="lbl">sent · 30 days</span></div>
        <div className={analytics.failed_30d > 0 ? 'stat warn' : 'stat'}>
          <span className="num">{analytics.failed_30d}</span><span className="lbl">failed · 30 days</span>
        </div>
      </div>
      <DataTable label="Recent sends" rows={analytics.sends} columns={sendColumns(channel.tz)} compact
        rowKey={(_, index) => index}
        empty={<p className="hint">No sends recorded for this channel yet.</p>} />
    </section>
  </>
}
