import { expect, test, type Page } from '@playwright/test'
import { readFile, stat } from 'node:fs/promises'
import { createServer, type Server } from 'node:http'
import { createServer as createNetServer } from 'node:net'
import { extname, join, normalize, resolve, sep } from 'node:path'

// The Browse tab lives inside the Telegram Mini App (dist/app.html). These
// tests serve the built bundle and intercept the guest session plus the browse
// API, so they need no archive, database or running nujijushi server.

const dist = resolve(process.env.BROWSE_DIST || 'dist')
const mount = '/nujijushi'
const INIT_DATA = 'query_id=AAHtest&user=%7B%22id%22%3A9%7D&auth_date=1700000000&hash=test'
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
)

interface BrowseChannel {
  id: number
  alias: string
  title: string
  indexed: number
}

interface BrowsePost {
  message_id: number
  title: string | null
  artist: string | null
  artist_url: string | null
  tags: string[]
  ai_generated: boolean
  nsfw: boolean
  posted_at: string
  url: string | null
  thumb: string | null
  media: BrowseMediaItem[]
}

interface BrowseMediaItem {
  hash: string
  token: string
  is_video: boolean
  poster: string | null
}

interface BrowseTag {
  name: string
  count: number
}

const channels: BrowseChannel[] = [
  { id: 1, alias: 'nightowlart', title: 'Night Owl Art', indexed: 3 },
  { id: 2, alias: 'inkwell', title: 'Ink Well', indexed: 1 },
]

function makePost(
  id: number,
  title: string | null,
  artist: string | null,
  tags: string[],
  postedAt: string,
  url = 'https://t.me/nightowlart/' + id,
  extra: Partial<BrowsePost> = {},
): BrowsePost {
  return {
    message_id: id,
    title,
    artist,
    artist_url: null,
    tags,
    ai_generated: false,
    nsfw: false,
    posted_at: postedAt,
    url,
    thumb: 'thumb-' + id + '.jpg',
    media: [],
    ...extra,
  }
}

const defaultPosts: Record<number, BrowsePost[]> = {
  1: [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes', 'digital'], '2026-02-03T00:15:00Z'),
    makePost(2, 'Study in ink', 'Mika', ['ink'], '2026-01-20T10:00:00Z'),
    makePost(1, 'Cat nap', 'Rin', ['cats'], '2025-12-15T10:00:00Z'),
  ],
  2: [makePost(7, 'Ink wash', null, ['ink'], '2026-01-05T00:00:00Z', 'https://t.me/inkwell/7')],
}

const guestPage = {
  user: { id: 9, label: 'Test' },
  reputation: { enabled: true, balance: 1250, balance_label: '12.5', rank: 1, participants: 3 },
  submissions: { total: 2, approved: 1, pending: 0, rejected: 1, sent: 0 },
  posts: [
    {
      id: 3, source: 'local', source_id: '3', title: 'Rejected piece', author: null,
      state: 'rejected', rating: 'sfw', imported_at: '2026-01-03T00:00:00Z', url: null, media_count: 1,
    },
    {
      id: 2, source: 'local', source_id: '2', title: 'Approved piece', author: null,
      state: 'approved', rating: 'sfw', imported_at: '2026-01-02T00:00:00Z', url: null, media_count: 1,
    },
  ],
  next_cursor: null,
}

interface Scenario {
  posts?: BrowsePost[]
  coverage?: string | null
  sfwOnly?: boolean
  thumbStatus?: number
  pageSize?: number
  failStatus?: number
}

function channelInfo(id: number) {
  const channel = channels.find((entry) => entry.id === id) ?? channels[0]
  return { id: channel.id, alias: channel.alias, title: channel.title }
}

function tagCounts(posts: BrowsePost[]): BrowseTag[] {
  const counts = new Map<string, number>()
  for (const post of posts) {
    for (const tag of post.tags) counts.set(tag, (counts.get(tag) ?? 0) + 1)
  }
  return [...counts.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort((left, right) => left.name.localeCompare(right.name))
}

function pageFor(url: URL, scenario: Scenario) {
  const channelId = Number(url.searchParams.get('channel') ?? 1)
  const hideAi = url.searchParams.get('hide_ai') === 'true'
  const source = (scenario.posts ?? defaultPosts[channelId] ?? [])
    .filter((entry) => !hideAi || !entry.ai_generated)
  const q = (url.searchParams.get('q') ?? '').trim().toLowerCase()
  const tags = (url.searchParams.get('tags') ?? '')
    .split(',')
    .map((tag) => tag.trim())
    .filter(Boolean)
  const since = url.searchParams.get('since')
  const until = url.searchParams.get('until')

  const filtered = source.filter((entry) => {
    if (q && ![entry.title ?? '', entry.artist ?? '', ...entry.tags].join(' ').toLowerCase().includes(q)) {
      return false
    }
    if (tags.length && !tags.every((tag) => entry.tags.includes(tag))) return false
    const day = entry.posted_at.slice(0, 10)
    if (since && day < since) return false
    if (until && day > until) return false
    return true
  })

  const size = scenario.pageSize ?? 2
  const offset = url.searchParams.get('cursor') ? 2 : 0
  const posts = filtered.slice(offset, offset + size)
  return {
    channel: channelInfo(channelId),
    coverage_start: scenario.coverage === undefined ? '2025-12-15' : scenario.coverage,
    sfw_only: scenario.sfwOnly ?? false,
    thumb_ticket: 'ticket-list',
    posts,
    tags: tagCounts(source),
    next_cursor: offset + size < filtered.length ? 'page-2' : null,
  }
}

interface Capture {
  list: URL[]
  listAuth: (string | undefined)[]
  channels: URL[]
  channelsAuth: (string | undefined)[]
  thumbs: URL[]
  media: URL[]
  me: URL[]
  meAuth: (string | undefined)[]
}

async function intercept(page: Page, scenario: Scenario = {}): Promise<Capture> {
  const capture: Capture = {
    list: [], listAuth: [], channels: [], channelsAuth: [], thumbs: [], media: [], me: [], meAuth: [],
  }
  await page.route(/\/api\/v1\/app\/session$/, (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({
      token: 'guest-token',
      csrf: '',
      media_ticket: '',
      expires_in: 3600,
      role: 'guest',
      user: { id: 9, label: 'Test' },
    }),
  }))
  await page.route(/\/api\/v1\/app\/browse\/channels$/, (route) => {
    capture.channels.push(new URL(route.request().url()))
    capture.channelsAuth.push(route.request().headers()['authorization'])
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        channels,
        sfw_only: scenario.sfwOnly ?? false,
        thumb_ticket: 'ticket-channels',
      }),
    })
  })
  await page.route(/\/api\/v1\/app\/browse(?:\?.*)?$/, (route) => {
    const url = new URL(route.request().url())
    capture.list.push(url)
    capture.listAuth.push(route.request().headers()['authorization'])
    if (scenario.failStatus) {
      return route.fulfill({
        status: scenario.failStatus,
        contentType: 'application/json',
        body: JSON.stringify({ error: 'Catalogue is unavailable.' }),
      })
    }
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(pageFor(url, scenario)),
    })
  })
  await page.route(/\/thumb\/[^?]*(?:\?.*)?$/, (route) => {
    capture.thumbs.push(new URL(route.request().url()))
    if (scenario.thumbStatus) {
      return route.fulfill({ status: scenario.thumbStatus, body: '' })
    }
    return route.fulfill({ status: 200, contentType: 'image/png', body: PNG })
  })
  await page.route(/\/browse-media\/[^?]*(?:\?.*)?$/, (route) => {
    capture.media.push(new URL(route.request().url()))
    return route.fulfill({ status: 200, contentType: 'image/png', body: PNG })
  })
  await page.route(/\/api\/v1\/app\/me(?:\?.*)?$/, (route) => {
    capture.me.push(new URL(route.request().url()))
    capture.meAuth.push(route.request().headers()['authorization'])
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(guestPage),
    })
  })
  return capture
}

type TelegramMode = 'plain' | 'record' | 'throw'

async function stubTelegram(page: Page, mode: TelegramMode = 'plain', platform = 'unknown') {
  await page.addInitScript(({ raw, platform, mode }) => {
    const noop = () => {}
    const opened: string[] = []
    ;(window as unknown as { __opened: string[] }).__opened = opened
    ;(window as unknown as { Telegram: unknown }).Telegram = {
      WebApp: {
        initData: raw,
        platform,
        colorScheme: 'dark',
        themeParams: {},
        ready: noop,
        expand: noop,
        close: noop,
        onEvent: noop,
        setHeaderColor: noop,
        setBackgroundColor: noop,
        disableVerticalSwipes: noop,
        BackButton: { isVisible: false, show: noop, hide: noop, onClick: noop, offClick: noop },
        openTelegramLink: (url: string) => {
          if (mode === 'throw') throw new Error('sdk failure')
          opened.push(url)
        },
      },
    }
  }, { raw: INIT_DATA, platform, mode })
}

const mime: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.webp': 'image/webp',
}

let server: Server | undefined
let origin = ''
let tinyVideo: Buffer

async function localPort() {
  const socket = createNetServer()
  return new Promise<number>((resolvePort, reject) => {
    socket.once('error', reject).listen(0, '127.0.0.1', () => {
      const address = socket.address()
      if (!address || typeof address === 'string') return reject(new Error('No loopback port'))
      socket.close(() => resolvePort(address.port))
    })
  })
}

test.beforeAll(async () => {
  tinyVideo = await readFile(new URL('./fixtures/tiny.webm', import.meta.url))
  await readFile(join(dist, 'app.html')).catch(() => {
    throw new Error(
      'webui/dist/app.html is missing. Run npm run build --prefix webui before npm test.',
    )
  })
  const port = await localPort()
  server = createServer(async (request, response) => {
    try {
      const url = new URL(request.url ?? '/', 'http://127.0.0.1')
      let pathname: string
      try {
        pathname = decodeURIComponent(url.pathname)
      } catch {
        response.writeHead(400).end()
        return
      }
      const base = pathname === mount || pathname.startsWith(mount + '/') ? mount : ''
      let filePath = base ? pathname.slice(mount.length) || '/' : pathname
      if (filePath === '/app' || filePath === '/app/') filePath = '/app.html'
      const file = normalize(join(dist, filePath))
      if (file !== dist && !file.startsWith(dist + sep)) {
        response.writeHead(404).end()
        return
      }
      const info = await stat(file).catch(() => null)
      if (!info?.isFile()) {
        response.writeHead(404).end()
        return
      }
      let body: string | Buffer = await readFile(file)
      if (extname(file) === '.html') {
        body = body
          .toString('utf8')
          .replace(
            'name="nujijushi-base-path" content=""',
            'name="nujijushi-base-path" content="' + base + '"',
          )
      }
      response.writeHead(200, {
        'content-type': mime[extname(file).toLowerCase()] ?? 'application/octet-stream',
        'cache-control': 'no-store',
      })
      response.end(body)
    } catch {
      if (!response.headersSent) response.writeHead(500)
      response.end()
    }
  })
  await new Promise<void>((resolveListen, reject) => {
    server?.once('error', reject)
    server?.listen(port, '127.0.0.1', resolveListen)
  })
  origin = 'http://127.0.0.1:' + port
})

test.use({ locale: 'en-US', timezoneId: 'America/Los_Angeles' })

test.beforeEach(async ({ page }) => {
  // The official Mini App SDK is optional for these tests; a stub keeps the
  // suite offline while the app's own Telegram stub supplies initData.
  await page.route('https://telegram.org/**', (route) => route.fulfill({
    status: 200,
    contentType: 'text/javascript',
    body: 'window.Telegram = window.Telegram || {};',
  }))
})

test.afterAll(async () => {
  if (!server) return
  server.closeAllConnections()
  await new Promise<void>((resolveClose) => server?.close(() => resolveClose()))
})

async function start(page: Page, options: {
  scenario?: Scenario
  base?: string
  mode?: TelegramMode
  platform?: string
} = {}) {
  const capture = await intercept(page, options.scenario ?? {})
  await stubTelegram(page, options.mode ?? 'plain', options.platform ?? 'unknown')
  await page.goto(origin + (options.base ?? '') + '/app')
  return capture
}

function lastList(capture: Capture): URL | undefined {
  return capture.list.at(-1)
}

test('a guest lands on Browse with the channel picker loaded', async ({ page }) => {
  const capture = await start(page)

  await expect(page.getByRole('button', { name: 'Browse', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByLabel('Channel')).toHaveValue('1')
  await expect(page.getByLabel('Channel').locator('option')).toHaveText([
    'Night Owl Art (3)',
    'Ink Well (1)',
  ])
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
  await expect(page.getByText('Your rating')).toHaveCount(0)
  await expect(page.getByText('Sensitive posts are hidden for guests.')).toHaveCount(0)
  await expect(page.getByText('Coverage begins Dec 15, 2025.')).toBeVisible()
  await expect.poll(() => capture.list.length).toBeGreaterThan(0)
  expect(capture.list[0]?.searchParams.get('channel')).toBe('1')
  expect(capture.list[0]?.searchParams.get('q')).toBeNull()
  expect(capture.listAuth[0]).toBe('Bearer guest-token')
  expect(capture.channelsAuth[0]).toBe('Bearer guest-token')
})

test('switching channels reloads with the selected channel', async ({ page }) => {
  const capture = await start(page)
  const select = page.getByLabel('Channel')

  await select.selectOption('2')
  await expect.poll(() => lastList(capture)?.searchParams.get('channel') ?? '').toBe('2')
  await expect(page.locator('.app-browse-title')).toHaveText(['Ink wash'])

  await select.selectOption('1')
  await expect.poll(() => lastList(capture)?.searchParams.get('channel') ?? '').toBe('1')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
})

test('posts show titles, artist, thumbnails and the latest ticket', async ({ page }) => {
  const posts = [
    makePost(3, null, 'Mika', ['foxes'], '2026-02-03T00:15:00Z'),
    makePost(2, null, null, [], '2026-01-20T10:00:00Z'),
  ]
  const capture = await start(page, { scenario: { posts } })

  await expect(page.locator('.app-browse-title')).toHaveText(['Mika', 'Untitled'])
  await expect(page.locator('.app-browse-artist')).toHaveText(['Mika'])
  await expect(page.locator('.app-browse-thumb')).toHaveCount(2)
  await expect(page.locator('.app-browse-thumb').first())
    .toHaveAttribute('src', /\/thumb\/thumb-3\.jpg\?t=ticket-list$/)
  await expect(page.locator('.app-browse-post-foot time').first()).toHaveText('Feb 3, 2026')
  await expect.poll(() => capture.thumbs.length).toBeGreaterThan(0)
  expect(capture.thumbs[0]?.searchParams.get('t')).toBe('ticket-list')
})

test('marks AI-generated posts and remembers the hide switch', async ({ page }) => {
  const media = [{ hash: 'blob-ai', token: 'token-ai', is_video: false, poster: null }]
  const posts = [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes'], '2026-02-03T00:15:00Z', undefined, {
      ai_generated: true,
      media,
    }),
    makePost(2, 'Study in ink', 'Mika', ['ink'], '2026-01-20T10:00:00Z'),
  ]
  const capture = await start(page, { scenario: { posts } })

  const aiCard = page.locator('.app-browse-post').filter({ hasText: 'Fox at dusk' })
  const plainCard = page.locator('.app-browse-post').filter({ hasText: 'Study in ink' })
  await expect(aiCard.locator('.app-browse-ai-badge')).toHaveText('AI-generated')
  await expect(plainCard.locator('.app-browse-ai-badge')).toHaveCount(0)

  // The full-size viewer repeats the badge beside the title.
  await page.getByRole('button', { name: 'View full-size artwork from Fox at dusk' }).click()
  const dialog = page.getByRole('dialog', { name: 'Fox at dusk' })
  await expect(dialog.locator('.app-browse-ai-badge')).toHaveText('AI-generated')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)

  const hide = page.getByRole('checkbox', { name: 'Hide AI-generated' })
  await expect(hide).not.toBeChecked()
  await hide.check()
  await expect.poll(() => lastList(capture)?.searchParams.get('hide_ai') ?? '').toBe('true')
  await expect(page.locator('.app-browse-title')).toHaveText(['Study in ink'])
  await expect(page.locator('.app-browse-ai-badge')).toHaveCount(0)

  // The switch is remembered in this browser, not on the archive.
  expect(await page.evaluate(() => localStorage.getItem('nujijushi.guest-browse-hide-ai'))).toBe('true')
  await page.reload()
  await expect(page.getByRole('checkbox', { name: 'Hide AI-generated' })).toBeChecked()
  await expect(page.locator('.app-browse-title')).toHaveText(['Study in ink'])
  await expect.poll(() => lastList(capture)?.searchParams.get('hide_ai') ?? '').toBe('true')

  await page.getByRole('checkbox', { name: 'Hide AI-generated' }).uncheck()
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
  await expect.poll(() => lastList(capture)?.searchParams.get('hide_ai')).toBeNull()
  expect(await page.evaluate(() => localStorage.getItem('nujijushi.guest-browse-hide-ai'))).toBe('false')
})

test('hides AI cards immediately while the filtered reload is in flight', async ({ page }) => {
  const posts = [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes'], '2026-02-03T00:15:00Z', undefined, {
      ai_generated: true,
    }),
    makePost(2, 'Study in ink', 'Mika', ['ink'], '2026-01-20T10:00:00Z'),
  ]
  await start(page, { scenario: { posts } })
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])

  // The follow-up request is slow, so the old page is still on screen while
  // the switch already says AI-generated posts are hidden.
  await page.route(/\/api\/v1\/app\/browse(?:\?.*)?$/, async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 3000))
    await route.fulfill({
      status: 500,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'Catalogue is unavailable.' }),
    })
  })
  await page.getByRole('checkbox', { name: 'Hide AI-generated' }).check()
  await expect(page.locator('.app-browse-ai-badge')).toHaveCount(0)
  await expect(page.locator('.app-browse-title')).toHaveText(['Study in ink'])
  await expect(page.getByRole('alert')).toContainText('Catalogue is unavailable.')
})

test('artist names link only to safe archive author pages', async ({ page }) => {
  const posts = [
    makePost(3, 'Linked', 'Mika', [], '2026-02-03T00:15:00Z', undefined, {
      artist_url: 'https://example.com/artists/mika',
    }),
    makePost(2, 'Unsafe', 'Rin', [], '2026-01-20T10:00:00Z', undefined, {
      artist_url: 'javascript:alert(1)',
    }),
    makePost(1, 'Plain', 'Sol', [], '2025-12-15T10:00:00Z', undefined, {
      artist_url: null,
    }),
  ]
  await start(page, { scenario: { posts, pageSize: 20 } })

  const artists = page.locator('.app-browse-artist')
  await expect(artists).toHaveText(['Mika', 'Rin', 'Sol'])
  const links = artists.getByRole('link')
  await expect(links).toHaveCount(1)
  await expect(links).toHaveAttribute('href', 'https://example.com/artists/mika')
})

test('opens a post at full size with one signed link per item', async ({ page }) => {
  const media = [
    { hash: 'blob-one', token: 'token-one', is_video: false, poster: null },
    { hash: 'blob-two', token: 'token-two', is_video: true, poster: 'poster-two' },
  ]
  const posts = [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes'], '2026-02-03T00:15:00Z', undefined, { media }),
  ]
  const capture = await start(page, { scenario: { posts } })
  // Chromium can decode this short WebM; the catalogue route above answers
  // every file as PNG, so keep the video item realistic for the player.
  await page.route(/\/browse-media\/blob-two/, (route) => route.fulfill({
    status: 200,
    contentType: 'video/webm',
    body: tinyVideo,
  }))

  const open = page.getByRole('button', { name: 'View full-size artwork from Fox at dusk' })
  await expect(open).toBeVisible()
  await open.click()

  const dialog = page.getByRole('dialog', { name: 'Fox at dusk' })
  await expect(dialog).toBeVisible()
  const image = dialog.locator('img.app-browse-viewer-media')
  await expect(image).toHaveAttribute('src', /\/browse-media\/blob-one\?t=token-one$/)
  await expect(dialog.getByText('1 of 2')).toBeVisible()

  await dialog.getByRole('button', { name: 'Next artwork' }).click()
  const video = dialog.locator('video.app-browse-viewer-media')
  await expect(video).toBeVisible()
  await expect(video.locator('source')).toHaveAttribute('src', /\/browse-media\/blob-two\?t=token-two$/)
  await expect(video).toHaveAttribute('poster', /\/thumb\/poster-two\?t=ticket-list$/)
  await expect(dialog.getByText('2 of 2')).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Next artwork' })).toBeDisabled()

  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect.poll(() => capture.media.length).toBeGreaterThanOrEqual(1)
  expect(capture.media[0]?.searchParams.get('t')).toBe('token-one')
})

test('sensitive posts stay covered until the viewer asks', async ({ page }) => {
  const media = [{ hash: 'blob-one', token: 'token-one', is_video: false, poster: null }]
  const posts = [
    makePost(3, 'Late night study', 'Mika', ['ink'], '2026-02-03T00:15:00Z', undefined, {
      nsfw: true,
      media,
    }),
  ]
  const capture = await start(page, { scenario: { posts } })

  // The card shows a blurred thumbnail behind a Show toggle and fetches
  // no full-size file until the viewer asks.
  const show = page.getByRole('button', { name: 'Show sensitive artwork from Late night study' })
  await expect(show).toBeVisible()
  expect(capture.media).toHaveLength(0)

  await show.click()
  await expect(page.getByRole('button', { name: 'Hide sensitive artwork from Late night study' }))
    .toBeVisible()

  // The viewer keeps its own gate: no media element exists until reveal.
  await page.getByRole('button', { name: 'View full-size artwork from Late night study' }).click()
  const dialog = page.getByRole('dialog', { name: 'Late night study' })
  await expect(dialog).toBeVisible()
  expect(capture.media).toHaveLength(0)
  await expect(dialog.getByText('Sensitive artwork')).toBeVisible()
  await expect(dialog.locator('img.app-browse-viewer-media')).toHaveCount(0)

  await dialog.getByRole('button', { name: 'Show artwork' }).click()
  await expect(dialog.locator('img.app-browse-viewer-media'))
    .toHaveAttribute('src', /\/browse-media\/blob-one\?t=token-one$/)
  await expect(dialog.getByRole('link', { name: 'Open full size' })).toBeVisible()
  await expect.poll(() => capture.media.length).toBeGreaterThanOrEqual(1)
})

test('the viewer closes from its close button and the backdrop', async ({ page }) => {
  const media = [{ hash: 'blob-one', token: 'token-one', is_video: false, poster: null }]
  const posts = [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes'], '2026-02-03T00:15:00Z', undefined, { media }),
  ]
  await start(page, { scenario: { posts } })

  await page.getByRole('button', { name: 'View artwork' }).click()
  const dialog = page.getByRole('dialog', { name: 'Fox at dusk' })
  await expect(dialog).toBeVisible()
  const close = dialog.getByRole('button', { name: 'Close artwork' })
  await expect(close).toBeFocused()
  // Tab is trapped inside the dialog while it is open.
  await page.keyboard.press('Shift+Tab')
  expect(await page.evaluate(() =>
    document.activeElement?.closest('[role="dialog"]') !== null,
  )).toBe(true)
  await close.click()
  await expect(dialog).toHaveCount(0)
  // Focus returns to the control that opened the viewer.
  await expect(page.getByRole('button', { name: 'View artwork' })).toBeFocused()

  await page.getByRole('button', { name: 'View artwork' }).click()
  await expect(dialog).toBeVisible()
  await page.mouse.click(4, 4)
  await expect(dialog).toHaveCount(0)
})

test('tag suggestions, removable chips and post tags filter with match-all semantics', async ({ page }) => {
  const capture = await start(page)
  const tagInput = page.getByRole('textbox', { name: 'Tags' })

  await expect(page.getByRole('searchbox', { name: 'Search' })).toHaveAttribute('maxlength', '200')
  await expect(tagInput).toHaveAttribute('maxlength', '80')

  await tagInput.fill('in')
  const suggestions = page.getByRole('group', { name: 'Tag suggestions' })
  await expect(suggestions.getByRole('button', { name: 'Add tag ink' })).toBeVisible()
  await suggestions.getByRole('button', { name: 'Add tag ink' }).click()
  await expect(page.getByRole('button', { name: 'Remove tag ink' })).toBeVisible()
  await expect.poll(() => lastList(capture)?.searchParams.get('tags') ?? '').toBe('ink')
  await expect(page.locator('.app-browse-title')).toHaveText(['Study in ink'])

  await tagInput.fill('fox')
  await page.getByRole('button', { name: 'Add tag foxes' }).click()
  await expect.poll(() => lastList(capture)?.searchParams.get('tags') ?? '').toBe('ink,foxes')
  await expect(page.getByText('No posts match these filters.')).toBeVisible()

  await page.getByRole('button', { name: 'Remove tag foxes' }).click()
  await expect(page.getByRole('button', { name: 'Remove tag foxes' })).toHaveCount(0)
  await expect.poll(() => lastList(capture)?.searchParams.get('tags') ?? '').toBe('ink')

  await page.getByRole('button', { name: 'Remove tag ink' }).click()
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
  await page.getByRole('button', { name: 'Filter by tag foxes' }).click()
  await expect.poll(() => lastList(capture)?.searchParams.get('tags') ?? '').toBe('foxes')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk'])

  await page.getByRole('button', { name: 'Clear filters' }).click()
  await expect.poll(() => {
    const last = lastList(capture)
    return last ? [...last.searchParams.keys()].sort().join(',') : ''
  }).toBe('channel')
  await page.getByRole('searchbox', { name: 'Search' }).fill('mika')
  await expect.poll(() => lastList(capture)?.searchParams.get('q') ?? '').toBe('mika')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])

  await page.getByRole('button', { name: 'Clear filters' }).click()
  await expect.poll(() => {
    const last = lastList(capture)
    return last ? [...last.searchParams.keys()].sort().join(',') : ''
  }).toBe('channel')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
})

test('date filters are inclusive, report an inverted range and clear', async ({ page }) => {
  const capture = await start(page)

  await page.getByLabel('From').fill('2026-01-01')
  await page.getByLabel('To').fill('2026-01-31')
  await expect.poll(() => {
    const last = lastList(capture)
    return (last?.searchParams.get('since') ?? '') + '|' + (last?.searchParams.get('until') ?? '')
  }).toBe('2026-01-01|2026-01-31')
  await expect(page.locator('.app-browse-title')).toHaveText(['Study in ink'])

  await page.getByLabel('From').fill('2026-02-03')
  await page.getByLabel('To').fill('2026-02-03')
  await expect.poll(() => {
    const last = lastList(capture)
    return (last?.searchParams.get('since') ?? '') + '|' + (last?.searchParams.get('until') ?? '')
  }).toBe('2026-02-03|2026-02-03')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk'])
  await expect(page.locator('.app-browse-post-foot time')).toHaveText('Feb 3, 2026')

  // An inverted range is reported instead of requested.
  const before = capture.list.length
  await page.getByLabel('From').fill('2026-03-01')
  await expect(page.getByRole('alert')).toHaveText('The start date must be on or before the end date.')
  await page.waitForTimeout(450)
  expect(capture.list.length).toBe(before)

  await page.getByRole('button', { name: 'Clear filters' }).click()
  await expect.poll(() => {
    const last = lastList(capture)
    return last ? [...last.searchParams.keys()].sort().join(',') : ''
  }).toBe('channel')
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
})

test('Load more follows the next cursor and appends posts', async ({ page }) => {
  const capture = await start(page)

  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
  await page.getByRole('button', { name: 'Load more' }).click()
  await expect(page.locator('.app-browse-title')).toHaveText([
    'Fox at dusk',
    'Study in ink',
    'Cat nap',
  ])
  await expect.poll(() => lastList(capture)?.searchParams.get('cursor') ?? '').toBe('page-2')
  expect(lastList(capture)?.searchParams.get('channel')).toBe('1')
  await expect(page.getByRole('button', { name: 'Load more' })).toHaveCount(0)
})

test('switching to My submissions shows the rating and submissions view', async ({ page }) => {
  const capture = await start(page)

  await page.getByRole('button', { name: 'My submissions' }).click()
  await expect(page.locator('.app-reputation-hero')).toBeVisible()
  await expect(page.getByText('Your rating')).toBeVisible()
  await expect(page.getByText('12.5')).toBeVisible()
  await expect(page.getByText('#1 of 3 ranked contributors')).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Your submissions' })).toBeVisible()
  await expect(page.locator('.app-guest-post')).toHaveCount(2)
  await expect(page.locator('.app-browse-title')).toHaveCount(0)
  await expect.poll(() => page.title()).toBe('nujijushi · my submissions')
  await expect.poll(() => capture.me.length).toBe(1)
  expect(capture.meAuth[0]).toBe('Bearer guest-token')
  expect(capture.me[0]?.searchParams.get('limit')).toBe('20')
})

test('never renders an unsafe Telegram link', async ({ page }) => {
  const urls = [
    ['Safe public', 'https://t.me/nightowlart/3'],
    ['Plain http', 'http://t.me/nightowlart/4'],
    ['Lookalike host', 'https://t.me.evil.example/nightowlart/5'],
    ['Query string', 'https://t.me/nightowlart/6?single'],
    ['Hash', 'https://t.me/nightowlart/7#comments'],
    ['Script', 'javascript:alert(1)'],
    ['Port', 'https://t.me:8443/nightowlart/8'],
    ['Short user', 'https://t.me/abc/3'],
    ['Zero message', 'https://t.me/nightowlart/0'],
    ['Safe private', 'https://t.me/c/12345/3'],
    ['Zero internal', 'https://t.me/c/0/3'],
  ] as const
  const posts = urls.map(([title, url], index) =>
    makePost(100 + index, title, null, [], '2026-02-03T00:00:00Z', url))
  await start(page, { scenario: { posts, pageSize: 20 } })

  await expect(page.locator('.app-browse-title')).toHaveCount(urls.length)
  const hrefs = await page.locator('a.app-browse-open').evaluateAll(
    (anchors) => anchors.map((anchor) => anchor.getAttribute('href')),
  )
  expect(hrefs).toEqual(['https://t.me/nightowlart/3', 'https://t.me/c/12345/3'])
  await expect(page.getByRole('link', { name: 'Open in Telegram' })).toHaveCount(2)
})

test('opens a validated link through the Telegram WebApp on a plain click', async ({ page }) => {
  await start(page, { mode: 'record', platform: 'web' })

  const link = page.getByRole('link', { name: 'Open in Telegram' }).first()
  await expect(link).toHaveAttribute('href', 'https://t.me/nightowlart/3')
  await link.click()
  await expect.poll(() =>
    page.evaluate(() => (window as unknown as { __opened?: string[] }).__opened ?? []),
  ).toEqual(['https://t.me/nightowlart/3'])
})

test('falls back to the anchor when the Telegram WebApp call throws', async ({ page, context }) => {
  await context.route('https://t.me/**', (route) => route.fulfill({
    status: 200,
    contentType: 'text/html',
    body: '<title>Telegram fallback</title>',
  }))
  await start(page, { mode: 'throw', platform: 'web' })

  const popup = page.waitForEvent('popup')
  await page.getByRole('link', { name: 'Open in Telegram' }).first().click()
  await expect(await popup).toHaveURL('https://t.me/nightowlart/3')
})

test('hides a missing thumbnail without a broken image', async ({ page }) => {
  const posts = [
    makePost(3, 'Fox at dusk', 'Mika', ['foxes'], '2026-02-03T00:15:00Z'),
    { ...makePost(2, 'No thumb', null, [], '2026-01-20T10:00:00Z'), thumb: null },
  ]
  await start(page, { scenario: { posts, thumbStatus: 404 } })

  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'No thumb'])
  await expect(page.locator('.app-browse-thumb')).toHaveCount(0)
  await expect(page.locator('.app-browse-post').first()).toContainText('Fox at dusk')
})

test('shows an error and retries the catalogue request', async ({ page }) => {
  const scenario: Scenario = { failStatus: 500 }
  const capture = await start(page, { scenario })

  await expect(page.getByRole('alert')).toContainText('Catalogue is unavailable.')
  scenario.failStatus = undefined
  await page.getByRole('button', { name: 'Try again' }).click()
  await expect(page.locator('.app-browse-title')).toHaveText(['Fox at dusk', 'Study in ink'])
  await expect(page.getByRole('alert')).toHaveCount(0)
  expect(capture.list.length).toBeGreaterThan(1)
})

test('explains hidden sensitive posts and empty results', async ({ page }) => {
  await start(page, { scenario: { posts: [], sfwOnly: true } })

  await expect(page.getByText('Sensitive posts are hidden for guests.')).toBeVisible()
  await expect(page.getByText('Coverage begins Dec 15, 2025.')).toBeVisible()
  await expect(page.getByText('No posts match these filters.')).toBeVisible()
})

test('uses the injected base path for the app API and thumbnails', async ({ page }) => {
  const capture = await start(page, { base: mount })

  await expect(page.locator('.app-browse-title')).toHaveCount(2)
  expect(capture.channels[0]?.pathname).toBe(mount + '/api/v1/app/browse/channels')
  expect(capture.list[0]?.pathname).toBe(mount + '/api/v1/app/browse')
  await expect.poll(() => capture.thumbs.length).toBeGreaterThan(0)
  expect(capture.thumbs.some((url) => url.pathname === mount + '/thumb/thumb-3.jpg')).toBe(true)
})
