import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { api, expired, friendly, type Card, type CardsPage, type PostsPage } from '../api'
import { Actions, ActionForm, useActions, PageLink, useCan } from '../ui'
import { PostCard } from '../components/PostCard'
import { SemanticSearch } from '../components/SemanticSearch'
import { PageHeader } from '../components/PageHeader'
import { InfoTip } from '../components/InfoTip'
import { ChannelSelect } from '../components/ChannelSelect'
import { TagAutocomplete } from '../components/TagAutocomplete'
import RubberSegment from '../admin-ui/react-bits/RubberSegment'
import { useDesktopMotion } from '../admin-ui/useDesktopMotion'
import { plural } from '../utils'
import { ACTION, postStateLabel } from '../labels'

export interface GridSnapshot {
  page: PostsPage
  appended: Card[]
  cursor: string | null
  channel: string
}

/** Selection belongs to the gallery view where it was made, never to a cached snapshot. */
const NO_SELECTION: Set<number> = new Set()

const filterNames = ['search', 'state', 'source', 'nsfw', 'ai', 'sent', 'tag'] as const
type FilterName = typeof filterNames[number]
type PostSort = 'newest' | 'recommended'
const sensitivityOptions = [
  { value: '', label: 'All' }, { value: 'no', label: 'SFW' }, { value: 'yes', label: 'NSFW' },
]
const aiOptions = [
  { value: '', label: 'All' }, { value: 'yes', label: 'Show only' }, { value: 'no', label: 'Hide' },
]

function filtersAt(path: string) {
  const search = new URL(path, location.origin).searchParams
  return Object.fromEntries(filterNames.map((name) => [name, search.get(name) ?? ''])) as Record<FilterName, string>
}

function sortAt(path: string): PostSort {
  return new URL(path, location.origin).searchParams.get('sort') === 'recommended' ? 'recommended' : 'newest'
}

function postsUrl(next: Record<FilterName, string>, sort: PostSort, setup: boolean) {
  const params = new URLSearchParams()
  for (const name of filterNames) {
    const value = next[name].trim()
    if (value) params.set(name, value)
  }
  if (sort === 'recommended') params.set('sort', 'recommended')
  if (setup) params.set('setup', 'true')
  const query = params.toString()
  return '/posts' + (query ? '?' + query : '')
}

export function Posts({ path, snapshots }: { path: string; snapshots: Map<string, GridSnapshot> }) {
  const page = useActions()
  const canCurate = useCan('curate')
  const desktopMotion = useDesktopMotion()
  const [filter, setFilter] = useState(() => filtersAt(path))
  const [sort, setSort] = useState<PostSort>(() => sortAt(path))
  const [grid, setGrid] = useState(() => snapshots.get(path))
  const [selection, setSelection] = useState<{ path: string; ids: Set<number> }>(
    () => ({ path, ids: new Set() }),
  )
  const [loadedPath, setLoadedPath] = useState(() => snapshots.has(path) ? path : '')
  const [loading, setLoading] = useState(!snapshots.has(path))
  const [error, setError] = useState('')
  const [batch, setBatch] = useState<'idle' | 'loading' | 'failed'>('idle')
  const [newCount, setNewCount] = useState(0)
  const [tagDraft, setTagDraft] = useState('')
  const [filtersOpen, setFiltersOpen] = useState(false)
  const [semanticActive, setSemanticActive] = useState(false)
  const [revision, change] = useState(0)
  const searchTimer = useRef(0)
  const append = useRef<AbortController | null>(null)
  const sentinel = useRef<HTMLDivElement>(null)
  const searchInput = useRef<HTMLInputElement>(null)
  const latest = useRef(page)
  latest.current = page
  const currentPath = useRef(path)
  currentPath.current = path
  const refresh = () => change((value) => value + 1)
  const previousPath = useRef(path)

  // A filter or search change is a new view: do not carry a selection into it,
  // and do not bring an old view's selection back when navigating to it again.
  useEffect(() => {
    setSelection((current) => current.path === path ? current : { path, ids: new Set() })
  }, [path])

  useEffect(() => {
    if (semanticActive) setSelection({ path, ids: new Set() })
  }, [semanticActive, path])

  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if (event.key === '/' && !event.ctrlKey && !event.metaKey && !event.altKey
        && !(event.target instanceof HTMLElement && event.target.matches('input, textarea, select, [contenteditable]'))) {
        event.preventDefault()
        searchInput.current?.focus()
        searchInput.current?.select()
      }
    }
    window.addEventListener('keydown', keyboard)
    return () => window.removeEventListener('keydown', keyboard)
  }, [])

  useEffect(() => {
    window.clearTimeout(searchTimer.current)
    setFilter(filtersAt(path))
    setSort(sortAt(path))
    return () => window.clearTimeout(searchTimer.current)
  }, [path])

  useEffect(() => {
    const requested = new AbortController()
    append.current?.abort()
    append.current = null
    setBatch('idle')
    setError('')
    const cached = snapshots.get(path)
    if (previousPath.current !== path) {
      previousPath.current = path
      setGrid(cached)
      setLoadedPath(cached ? path : '')
    }
    setLoading(!cached)
    api<PostsPage>(path, { signal: requested.signal }).then(async (data) => {
      const current = new URL(path, location.origin)
      if (current.searchParams.has('page') && current.searchParams.get('page') !== String(data.page_number)) {
        current.searchParams.set('page', String(data.page_number))
        latest.current.navigate(current.pathname + current.search, true)
        return
      }
      const before = snapshots.get(path)
      const appended: Card[] = []
      let cursor = data.next_cursor
      if (revision > 0 && before?.appended.length) {
        const ids = new Set(data.cards.map((card) => card.id))
        while (cursor && appended.length < before.appended.length && !requested.signal.aborted) {
          const parameters = new URL(path, location.origin).searchParams
          parameters.set('cursor', cursor)
          const result = await api<CardsPage>('/posts/cards?' + parameters, { signal: requested.signal })
          appended.push(...result.cards.filter((card) => {
            if (ids.has(card.id)) return false
            ids.add(card.id)
            return true
          }))
          cursor = result.next_cursor === cursor ? null : result.next_cursor
        }
      }
      if (requested.signal.aborted) return
      const restored = revision === 0 && before?.appended.length
        ? { appended: before.appended, cursor: before.cursor }
        : { appended, cursor }
      // A bulk action can remove cards from the current filter (reject, delete,
      // a delivery change). Keep only selections that are still on screen, or a
      // second action could hit posts the operator can no longer see.
      const visible = new Set([...data.cards, ...restored.appended].map((card) => card.id))
      const grid: GridSnapshot = {
        page: data, ...restored,
        channel: before?.channel ?? String(data.default_channel ?? ''),
      }
      snapshots.set(path, grid)
      setGrid(grid)
      setLoadedPath(path)
      setSelection((current) => current.path === path
        ? { path, ids: new Set([...current.ids].filter((id) => visible.has(id))) }
        : current)
    }).catch((error) => {
      if (requested.signal.aborted) return
      if (expired(error)) latest.current.expire()
      else setError(friendly(error))
    }).finally(() => { if (!requested.signal.aborted) setLoading(false) })
    return () => { requested.abort(); append.current?.abort(); append.current = null }
  }, [path, revision, snapshots])

  useLayoutEffect(() => {
    if (loadedPath === path && grid) page.onReady?.()
  }, [path, loadedPath, grid, page.onReady])

  function updateGrid(next: GridSnapshot) {
    if (currentPath.current !== path) return
    snapshots.set(path, next)
    setGrid(next)
  }

  async function more() {
    if (!grid?.cursor || append.current || loading || loadedPath !== path) return
    const controller = new AbortController()
    append.current = controller
    setBatch('loading')
    const params = new URL(path, location.origin).searchParams
    params.set('cursor', grid.cursor)
    try {
      const data = await api<CardsPage>('/posts/cards?' + params, { signal: controller.signal })
      if (controller.signal.aborted || path !== currentPath.current) return
      const latest = snapshots.get(path) ?? grid
      const seen = new Set([...latest.page.cards, ...latest.appended].map((card) => card.id))
      const appended = latest.appended.concat(data.cards.filter((card) => {
        if (seen.has(card.id)) return false
        seen.add(card.id)
        return true
      }))
      updateGrid({ ...latest, appended, cursor: data.next_cursor === grid.cursor ? null : data.next_cursor })
      setBatch('idle')
    } catch (error) {
      if (controller.signal.aborted) return
      if (expired(error)) latest.current.expire()
      else setBatch('failed')
    } finally {
      if (append.current === controller) append.current = null
    }
  }

  useEffect(() => {
    if (!sentinel.current || !grid?.cursor || batch !== 'idle' || loading || typeof IntersectionObserver === 'undefined') return
    const observer = new IntersectionObserver(([entry]) => { if (entry.isIntersecting) void more() }, { rootMargin: '320px 0px' })
    observer.observe(sentinel.current)
    return () => observer.disconnect()
  }, [grid, loadedPath, batch, loading])

  function apply(next: Record<FilterName, string>, replace = false, nextSort: PostSort = sort) {
    window.clearTimeout(searchTimer.current)
    const setupParam = new URL(path, location.origin).searchParams.get('setup') === 'true'
    page.navigate(postsUrl(next, nextSort, setupParam), replace)
  }

  function toggleRecommended() {
    const nextSort: PostSort = sort === 'recommended' ? 'newest' : 'recommended'
    setSort(nextSort)
    apply(filter, false, nextSort)
  }

  function showAllPosts() {
    window.clearTimeout(searchTimer.current)
    setSort('newest')
    apply({ search: '', state: 'all', source: '', nsfw: '', ai: '', sent: 'all', tag: '' }, false, 'newest')
  }

  function edit(name: FilterName, value: string, immediately = false) {
    const next = { ...filter, [name]: value }
    setFilter(next)
    window.clearTimeout(searchTimer.current)
    if (immediately) apply(next)
    else searchTimer.current = window.setTimeout(() => apply(next, true), 300)
  }

  function setTagList(tags: string[]) {
    edit('tag', tags.join(','), true)
  }

  function addTags(raw: string) {
    const next = [...selectedTags]
    for (const value of raw.split(',')) {
      const name = value.trim().replace(/^#+/, '')
      if (!name || next.includes(name) || next.length >= 8) continue
      next.push(name)
    }
    setTagDraft('')
    if (next.length !== selectedTags.length) setTagList(next)
  }

  const data = grid?.page
  const cards = grid ? [...grid.page.cards, ...grid.appended] : []
  const selected = selection.path === path ? selection.ids : NO_SELECTION
  const selectedTags = [...new Set(filter.tag.split(',').map((tag) => tag.trim()).filter(Boolean))].slice(0, 8)
  const activeFilters = [
    filter.state !== 'all',
    filter.source !== '',
    filter.nsfw !== '',
    filter.ai !== '',
    filter.sent !== 'all',
  ].filter(Boolean).length
  const setup = data?.setup ?? false
  const topId = data?.cards[0]?.id
  const firstPage = data?.page_number === 1
  const recommended = sort === 'recommended'
  const filtering = Boolean(data && data.total !== data.archive_total)

  // Light probe so an import from the bot, a watch, or another tab is visible.
  // Never prepend automatically: it would move cards under the pointer.
  useEffect(() => {
    setNewCount(0)
    if (!topId || !firstPage || setup || recommended) return
    const params = new URL(path, location.origin).searchParams
    for (const key of ['page', 'cursor', 'flash']) params.delete(key)
    params.set('after', String(topId))
    const controller = new AbortController()
    let cancelled = false
    const check = async () => {
      if (document.hidden) return
      try {
        const result = await api<{ count: number }>('/posts/new?' + params, { signal: controller.signal })
        if (!cancelled) setNewCount(result.count)
      } catch (error) {
        if (!cancelled && expired(error)) latest.current.expire()
        // A failed probe is not worth an error banner; the next tick retries.
      }
    }
    const timer = window.setInterval(() => void check(), 20_000)
    const onVisible = () => { if (!document.hidden) void check() }
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('focus', onVisible)
    void check()
    return () => {
      cancelled = true
      controller.abort()
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('focus', onVisible)
    }
  }, [path, topId, firstPage, setup, recommended])

  function showNewPosts() {
    const params = new URL(path, location.origin).searchParams
    for (const key of ['page', 'cursor', 'flash']) params.delete(key)
    const query = params.toString()
    page.navigate('/posts' + (query ? '?' + query : ''))
    refresh()
    setNewCount(0)
    window.scrollTo({ top: 0, behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' })
  }

  const fields = {
    back: data?.grid_url, channel: grid?.channel,
    ...(setup ? { post_id: selected.values().next().value } : Object.fromEntries([...selected].map((id) => ['sel_' + id, 'on']))),
  }
  const setSelected = (ids: Set<number>) => { setSelection({ path, ids }) }
  const clearSelection = () => setSelection({ path, ids: new Set() })

  return <Actions.Provider value={{ ...page, refresh }}>
    {loading && <div className="navigation-progress" role="status" aria-label="Loading page" />}
    {error && <p className="action-error" role="alert">{error} <button onClick={refresh}>Retry</button></p>}
    {!setup && <PageHeader title="Posts"
      description="Saved artwork, newest first. Filters apply as you change them."
      info={<InfoTip label="Capsule legend">
        <p><b>State:</b> dot New · check Approved · cross Rejected.</p>
        <p><b>Fixed slots:</b> Sent, NSFW and AI fill in place; empty slots stay tinted so every capsule is the same width.</p>
        <p>Hover a slot for its name. Post detail and queue keep the words.</p>
      </InfoTip>} />}
    {setup && <section className="panel">
      <h2>Choose your first post</h2>
      <p>Select one post and its Telegram channel. The post stays on hold until you confirm its preview.</p>
      <PageLink href="/">Back to setup</PageLink>
    </section>}
    {newCount > 0 && !semanticActive && <div className="new-posts" role="status">
      <span><b>{newCount}</b> new post{newCount === 1 ? '' : 's'} {newCount === 1 ? 'matches' : 'match'} this view.</span>
      <span className="new-posts-actions">
        <button type="button" className="small" onClick={showNewPosts}>Show new posts</button>
        <button type="button" className="small ghost" onClick={() => setNewCount(0)}>Dismiss</button>
      </span>
    </div>}
    <form className="post-toolbar" data-post-filters="" data-post-sort={recommended ? 'recommended' : 'newest'}
      onSubmit={(event) => { event.preventDefault(); apply(filter) }}>
      <input ref={searchInput} className="post-search-input" name="search" aria-label="Search posts"
        placeholder="title, description, artist or Post #"
        value={filter.search} onChange={(event) => edit('search', event.target.value)} />
      <div className="tag-filter">
        {selectedTags.map((tag) => <span className="tag-chip" key={tag}>
          #{tag}
          <button type="button" aria-label={'Remove tag filter ' + tag}
            onClick={() => setTagList(selectedTags.filter((selected) => selected !== tag))}>×</button>
        </span>)}
        <TagAutocomplete name="tag" aria-label="Tag filter"
          placeholder={selectedTags.length ? 'Add another tag' : 'Search tags'}
          value={tagDraft} exclude={new Set(selectedTags)}
          onChange={setTagDraft}
          onPick={addTags} onEnter={addTags} />
        {selectedTags.length >= 8 && <span className="hint">8 tags max</span>}
      </div>
      <button type="button" className="filter-toggle" aria-expanded={filtersOpen}
        aria-controls="post-filters" onClick={() => setFiltersOpen((open) => !open)}>
        Filters{activeFilters > 0 ? ' · ' + activeFilters : ''}
      </button>
      <button type="button" className="filter-toggle post-sort-toggle" aria-pressed={recommended}
        data-post-sort-toggle="" title={recommended ? 'Switch back to newest first' : 'Rank unreviewed posts by predicted approval likelihood'}
        onClick={toggleRecommended}>Recommended</button>
      {data && !semanticActive && <span className="hint" data-post-count="">{data.archive_total === 0 || data.total === data.archive_total
        ? plural(data.total, 'post')
        : `${data.total.toLocaleString()} of ${data.archive_total.toLocaleString()} posts`}</span>}
      {canCurate && cards.length > 0 && !setup && !semanticActive && selected.size === 0 && <button type="button" className="small ghost"
        onClick={() => setSelected(new Set(cards.map((card) => card.id)))}>Select all loaded</button>}
      <PageLink className="hint post-duplicates-link" href="/duplicates">Review duplicates</PageLink>
    </form>
    {recommended && !semanticActive && <p className="recommended-hint" role="note" data-recommended-hint="">
      <strong>Recommended</strong> ranks only unreviewed (New) posts by predicted approval likelihood,
      highest first. Your other filters still apply. It is advisory only: nothing is approved, rejected
      or queued.
    </p>}
    {!setup && <SemanticSearch key={path} enabled={Boolean(data?.embeddings_enabled)}
      onActiveChange={setSemanticActive}
      renderCards={(resultCards) => <div className="grid semantic-grid">
        {resultCards.map((card) => <PostCard key={card.id} card={card} selectable={false} />)}
      </div>} />}
    {filtersOpen && <div className="post-filter-panel" id="post-filters">
      <div className="post-filter-grid">
        <label>State
          <select name="state" aria-label="Post state" value={recommended ? 'new' : filter.state}
            onChange={(event) => edit('state', event.target.value, true)}>
            <option value="">Not rejected</option><option value="all">Any state</option>
            {data?.states.map((state) => <option key={state} value={state}>{postStateLabel(state)}</option>)}
          </select>
        </label>
        <label>Source
          <select name="source" aria-label="Source" value={filter.source} onChange={(event) => edit('source', event.target.value, true)}>
            <option value="">Any source</option>
            {data?.sources.map((source) => <option key={source} value={source}>{source}</option>)}
          </select>
        </label>
        <div className="filter-field">
          <span className="hint">Sensitivity</span>
          {desktopMotion
            ? <RubberSegment items={sensitivityOptions} value={filter.nsfw} aria-label="Sensitivity" size="sm"
              draggable={false} trackColor="var(--field)" thumbColor="var(--accent)"
              textColor="var(--text)" activeTextColor="var(--on-accent)"
              onChange={(value) => edit('nsfw', value, true)} />
            : <select name="nsfw" aria-label="Sensitivity" value={filter.nsfw}
              onChange={(event) => edit('nsfw', event.target.value, true)}>
              {sensitivityOptions.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
            </select>}
        </div>
        <div className="filter-field">
          <span className="hint">AI artwork</span>
          {desktopMotion
            ? <RubberSegment items={aiOptions} value={filter.ai} aria-label="AI artwork" size="sm"
              draggable={false} trackColor="var(--field)" thumbColor="var(--accent)"
              textColor="var(--text)" activeTextColor="var(--on-accent)"
              onChange={(value) => edit('ai', value, true)} />
            : <select name="ai" aria-label="AI artwork" value={filter.ai}
              onChange={(event) => edit('ai', event.target.value, true)}>
              {aiOptions.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
            </select>}
        </div>
        <label>Delivery
          <select name="sent" aria-label="Delivery" value={filter.sent} onChange={(event) => edit('sent', event.target.value, true)}>
            <option value="">Hide sent</option><option value="not_queued">Not queued</option>
            <option value="all">With sent</option><option value="yes">Sent only</option>
          </select>
        </label>
      </div>
      <div className="post-filter-actions">
        <button type="button" className="small ghost" onClick={showAllPosts}>Show all posts</button>
        <button type="button" className="small" onClick={() => setFiltersOpen(false)}>Done</button>
      </div>
    </div>}
    {data && data.top_tags.length > 0 && <details id="posts-tag-menu" className="panel" key={data.filters.tag ?? ''} open={Boolean(data.filters.tag)}>
      <summary>Tags{data.filters.tag && ' · #' + data.filters.tag}</summary>
      {filtering && <p className="hint tagcloud-hint" role="note">Tag counts are archive-wide totals. Your current
        search and filters still apply after you choose a tag.</p>}
      <div className="tagcloud">
        {data.top_tags.map((tag) => <PageLink key={tag.tag} href={tag.url} aria-current={tag.active || undefined} className={tag.active ? 'active' : ''}>
          #{tag.tag} <span className="hint">{tag.count}</span>
        </PageLink>)}
        {data.filters.tag && <PageLink href={data.clear_tag_url}>Clear tag</PageLink>}
      </div>
    </details>}
    {!semanticActive && grid && data && <ActionForm action={setup ? '/setup/queue' : '/posts'} fields={fields} id="bulk"
      data-grid-page={data.page_number} onSaved={clearSelection}>
      {(setup || selected.size > 0) && <div className="bulkbar panel">
        {!setup && <div className="bulk-selection">
          <button type="button" className="small ghost" onClick={() => setSelected(new Set())}>Clear</button>
          <span className="hint" aria-live="polite">{selected.size} selected</span>
        </div>}
        {!setup && <>
          <span className="hint">Select posts, then:</span>
          <button name="action" value="approve" className="small" disabled={selected.size === 0}>Approve</button>
          <button name="action" value="reject" className="small ghost" disabled={selected.size === 0}>Reject</button>
          <button name="action" value="nsfw_yes" className="small ghost" disabled={selected.size === 0}>Mark NSFW</button>
          <button name="action" value="nsfw_no" className="small ghost" disabled={selected.size === 0}>Mark SFW</button>
          <button name="action" value="nsfw_auto" className="small ghost" disabled={selected.size === 0}>Automatic</button>
        </>}
        <ChannelSelect channels={data.channels} aria-label="Channel" emptyLabel="Choose a channel"
          value={grid.channel} onChange={(event) => updateGrid({ ...grid, channel: event.target.value })} />
        <button name="action" value="queue" disabled={selected.size === 0 || !grid.channel}>{setup ? 'Hold for preview' : ACTION.addToQueue}</button>
        {!setup && <button name="action" value="delete" className="small danger" disabled={selected.size === 0} data-confirm="Delete the selected posts and their media links?">Delete</button>}
      </div>}
      {cards.length ? <div className="grid">
        {cards.map((card) => <PostCard key={card.id} card={card} setup={setup} selected={selected.has(card.id)} select={() => {
          const next = new Set(setup ? [] : selected)
          if (selected.has(card.id) && !setup) next.delete(card.id)
          else next.add(card.id)
          setSelected(next)
        }} />)}
      </div> : data.archive_total === 0
        ? <p className="hint">Nothing here. <PageLink href="/import">Import some artwork</PageLink>.</p>
        : <p className="hint">{recommended ? 'No unreviewed posts match these filters.' : 'No posts match your current search and filters.'}
          {' '}<button type="button" className="small ghost" onClick={showAllPosts}>Show all posts</button></p>}
    </ActionForm>}
    {!semanticActive && grid?.cursor && <div ref={sentinel} data-posts-more="" className="pager">
      <button type="button" disabled={batch === 'loading'} onClick={() => void more()}>Load more</button>
      <span role="status">{batch === 'loading' ? 'Loading more posts…' : batch === 'failed' ? 'Could not load more posts.' : ''}</span>
    </div>}
  </Actions.Provider>
}
