import { expect, test, type Page } from '@playwright/test'
import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { createHmac } from 'node:crypto'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { crc32, deflateSync } from 'node:zlib'

const token = 'local-browser-test-token'
const botToken = '123456:local-browser-test-bot'
const binary = resolve(process.env.NUJIJUSHI_TEST_BIN || '../target/debug/nujijushi')
let directory: string
let server: ChildProcess
let base: string
let archiveEnv: NodeJS.ProcessEnv
let cli: (...args: string[]) => Buffer

function png(color: number, width = 16) {
  const height = 16
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width, 0)
  header.writeUInt32BE(height, 4)
  header.set([8, 2], 8)
  const stride = 1 + width * 3
  const rows = Buffer.alloc(height * stride)
  for (let y = 0; y < height; y++) rows.fill(color, y * stride + 1, (y + 1) * stride)
  function chunk(name: string, data: Buffer) {
    const value = Buffer.concat([Buffer.alloc(4), Buffer.from(name), data, Buffer.alloc(4)])
    value.writeUInt32BE(data.length)
    value.writeUInt32BE(crc32(value.subarray(4, -4)), value.length - 4)
    return value
  }
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', header), chunk('IDAT', deflateSync(rows)), chunk('IEND', Buffer.alloc(0))])
}

async function localPort() {
  const socket = createServer()
  return new Promise<number>((resolvePort, reject) => {
    socket.once('error', reject).listen(0, '127.0.0.1', () => {
      const address = socket.address()
      if (!address || typeof address === 'string') return reject(new Error('No loopback port'))
      socket.close(() => resolvePort(address.port))
    })
  })
}

async function startServer(basePath: string, env: NodeJS.ProcessEnv = archiveEnv) {
  const port = await localPort()
  const url = 'http://127.0.0.1:' + port + basePath
  const child = spawn(binary, ['serve', '--bind', '127.0.0.1:' + port], {
    env: { ...env, NUJIJUSHI_WEB_BASE_PATH: basePath || '/' }, stdio: ['ignore', 'ignore', 'inherit'],
  })
  try {
    await expect.poll(async () => {
      try { return (await fetch(url + '/app')).status } catch { return 0 }
    }).toBe(200)
    return { child, url }
  } catch (error) {
    await stopServer(child)
    throw error
  }
}

async function stopServer(child: ChildProcess) {
  if (child.exitCode === null && child.signalCode === null) {
    await new Promise<void>((resolveStop) => { child.once('exit', () => resolveStop()); child.kill() })
  }
}

function telegramInitData(userId: number, start?: string) {
  const authDate = Math.floor(Date.now() / 1000)
  const fields = new URLSearchParams({
    auth_date: String(authDate),
    query_id: 'AAHtest-query',
    user: JSON.stringify({ id: userId, first_name: 'Test', username: 'tester', language_code: 'en' }),
  })
  if (start) fields.set('start_param', start)
  const check = [...fields.entries()]
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([key, value]) => key + '=' + value)
    .join('\n')
  const secret = createHmac('sha256', 'WebAppData').update(botToken).digest()
  const hash = createHmac('sha256', secret).update(check).digest('hex')
  fields.set('hash', hash)
  return fields.toString()
}

async function stubTelegram(page: Page, initData: string, themeParams: Record<string, string> = {}) {
  await page.addInitScript(({ raw, themeParams }) => {
    const noop = () => {}
    ;(window as unknown as { Telegram: unknown }).Telegram = {
      WebApp: {
        initData: raw,
        colorScheme: 'dark',
        themeParams,
        ready: noop,
        expand: noop,
        close: noop,
        onEvent: noop,
        setHeaderColor: noop,
        setBackgroundColor: noop,
        disableVerticalSwipes: noop,
        BackButton: { isVisible: false, show: noop, hide: noop, onClick: noop, offClick: noop },
      },
    }
  }, { raw: initData, themeParams })
}

test.beforeAll(async () => {
  directory = await mkdtemp(join(tmpdir(), 'nujijushi-app-browser-'))
  const galleryDl = join(directory, 'gallery-dl')
  await writeFile(galleryDl, "#!/bin/sh\nprintf '[]\\n'\n", { mode: 0o700 })
  const env = {
    ...process.env,
    NUJIJUSHI_HOME: join(directory, 'archive'),
    NUJIJUSHI_UI_TOKEN: token,
    TG_BOT_TOKEN: botToken,
    NUJIJUSHI_ADMINS: '1',
    NUJIJUSHI_BOT: '0',
    NUJIJUSHI_BOT_MODE: 'polling',
    NUJIJUSHI_PROXY: '',
    NUJIJUSHI_GALLERY_DL: galleryDl,
    NUJIJUSHI_WEB_BASE_PATH: '/',
  }
  archiveEnv = env
  cli = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  cli('init')
  const config = join(env.NUJIJUSHI_HOME, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8'))
    .replace('guest_reputation = false', 'guest_reputation = true')
    .replace('guests = []', 'guests = [9]'))
  cli('channel', 'add', 'art', '@local_app_channel', '--no-verify')
  const posts = join(directory, 'posts')
  await mkdir(posts)
  await Promise.all(Array.from({ length: 4 }, (_, index) =>
    writeFile(join(posts, 'app-post-' + index + '.png'), png(20 + index * 30))))
  cli('import', posts)
  cli('queue', 'add', '1', '--channel', 'art')
  const db = new DatabaseSync(join(env.NUJIJUSHI_HOME, 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout = 5000')
    db.exec("UPDATE posts SET submitted_by = 9, state = 'approved' WHERE id = 2")
    db.exec("UPDATE posts SET submitted_by = 9, state = 'rejected' WHERE id = 3")
    db.exec("INSERT INTO reputation_events (user_id, delta, balance, reason) VALUES (9, 1250, 1250, 'approved'), (8, 900, 900, 'approved'), (1, 500, 500, 'approved')")
    const stamp = new Date().toISOString()
    const insert = db.prepare("INSERT INTO jobs (kind, payload, state, progress, total, created_at, updated_at) VALUES ('import', ?, 'done', 0, 0, ?, ?)")
    for (let index = 0; index < 25; index++) insert.run('/tmp/paged-' + index, stamp, stamp)
    db.prepare('UPDATE jobs SET started_at = ?, finished_at = ? WHERE payload = ?')
      .run(new Date(Date.parse(stamp) - 5_000).toISOString(), stamp, '/tmp/paged-24')
    db.prepare("INSERT INTO jobs (kind, payload, state, message, created_at, updated_at) VALUES ('import', ?, 'failed', ?, ?, ?)")
      .run('/tmp/failed-import', 'The source returned an error.\nThe complete details are visible here.', stamp, stamp)
  } finally {
    db.close()
  }
  const started = await startServer('')
  server = started.child
  base = started.url
})

test.afterAll(async () => {
  if (server) await stopServer(server)
  if (directory) await rm(directory, { recursive: true, force: true })
})

test.beforeEach(async ({ page }) => {
  // The real SDK is not needed in the browser tests; without this, the
  // render-blocking <script> waits for a network timeout.
  await page.route('https://telegram.org/**', (route) => route.abort())
})

async function phoneTab(page: Page, name: string) {
  const direct = page.getByRole('link', { name, exact: true })
  if (await direct.count()) {
    await direct.first().click()
    return
  }
  await page.getByRole('button', { name: 'More', exact: true }).click()
  await page.getByRole('link', { name, exact: true }).click()
}

test('signs in with the admin token and browses posts', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()

  await page.getByRole('link', { name: 'Posts', exact: true }).click()
  await expect(page).toHaveURL(base + '/app/posts')
  const first = page.locator('.app-post-card').first()
  await expect(first).toBeVisible()
  await first.getByRole('link').first().click()
  await expect(page.getByRole('heading', { name: 'Artwork' })).toBeVisible()
  await page.getByRole('button', { name: 'Approve', exact: true }).click()
  await expect(page.getByText('Changes saved')).toBeVisible()
})

test('the phone navigation underline follows the active tab', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  const nav = page.getByRole('navigation', { name: /main navigation/i })
  const underline = nav.locator('.nav-underline')
  const active = nav.locator('a.active')
  await expect(underline).toBeVisible()
  await expect(active).toContainText('Home')
  const start = await underline.evaluate((element) => getComputedStyle(element).transform)

  await nav.getByRole('link', { name: 'Posts', exact: true }).click()
  await expect(page).toHaveURL(base + '/app/posts')
  await expect(active).toContainText('Posts')
  await expect.poll(() => underline.evaluate((element) => getComputedStyle(element).transform)).not.toBe(start)
  await expect.poll(async () => {
    const [line, link] = await Promise.all([underline.boundingBox(), active.boundingBox()])
    if (!line || !link) return 99
    return Math.abs(line.x - link.x) + Math.abs((line.y + line.height) - (link.y + link.height))
  }).toBeLessThan(2)
  await expect(page.locator('.app-main')).toBeFocused()
  await expect(page.locator('.app-shell > div[role="status"]')).toContainText('posts')
})

test('post selection works from the keyboard', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: 'Posts', exact: true }).click()
  await page.getByRole('button', { name: 'Select', exact: true }).click()
  const dot = page.locator('.app-post-card .app-select-dot').first()
  await expect(dot).toHaveAttribute('aria-pressed', 'false')
  await dot.focus()
  await page.keyboard.press('Space')
  await expect(page.getByText('1 selected')).toBeVisible()
  await expect(dot).toHaveAttribute('aria-pressed', 'true')
})

test('long-press selects posts and bulk approval refreshes the grid', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: 'Posts', exact: true }).click()
  await expect(page.locator('.app-post-card').first()).toBeVisible()

  await page.locator('.app-post-card').first().click({ delay: 650 })
  await expect(page.getByText('1 selected')).toBeVisible()
  await expect(page).toHaveURL(base + '/app/posts')
  await page.locator('.app-post-card').nth(1).click()
  await expect(page.getByText('2 selected')).toBeVisible()
  await page.getByRole('button', { name: 'Approve', exact: true }).click()
  await expect(page.getByText(/2 posts -> approved/)).toBeVisible()
  await expect(page.getByText('2 selected')).toHaveCount(0)
})

test('signs in from Telegram initData and sends the bearer token', async ({ page }) => {
  const headers: Record<string, string> = {}
  page.on('request', (request) => {
    if (request.url().endsWith('/api/v1/dashboard')) headers.Authorization = request.headers()['authorization']
  })
  await stubTelegram(page, telegramInitData(1))
  await page.goto(base + '/app')
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()
  await expect(page.getByLabel(/token/i)).toHaveCount(0)
  await expect.poll(() => headers.Authorization).toMatch(/^Bearer /)
})

test('keeps the archive paper palette when Telegram reports another theme', async ({ page }) => {
  await stubTelegram(page, telegramInitData(1), {
    bg_color: '#0055ff',
    secondary_bg_color: '#112233',
    button_color: '#00ff00',
  })
  await page.goto(base + '/app')
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Home' })).toBeVisible()
  const palette = await page.evaluate(() => {
    const root = getComputedStyle(document.documentElement)
    const body = getComputedStyle(document.body)
    const heading = getComputedStyle(document.querySelector('.app-page-title')!)
    return {
      background: body.backgroundColor,
      accent: root.getPropertyValue('--accent').trim(),
      heading: heading.fontFamily,
    }
  })
  expect(palette.background).toBe('rgb(27, 23, 18)')
  expect(palette.accent).toBe('#d9b184')
  expect(palette.heading).toContain('Geist Serif')
})

test('post detail can swap full media for thumbnails', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: 'Posts', exact: true }).click()
  await page.locator('.app-post-card').first().getByRole('link').first().click()
  const media = page.locator('.app-media').first()
  await expect(media).toHaveAttribute('src', /\/media\//)
  const toggle = page.getByRole('button', { name: 'thumbnails only' })
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(page.locator('.app-media').first()).toHaveAttribute('src', /\/thumb\//)
})

test('the light theme keeps form controls and primary actions readable', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: 'Posts', exact: true }).click()
  await page.locator('.app-post-card').first().getByRole('link').first().click()
  await expect(page.getByRole('heading', { name: 'Details' })).toBeVisible()

  const pairs = await page.evaluate(() => {
    const read = (selector: string) => {
      const element = document.querySelector(selector)
      if (!element) return null
      const style = getComputedStyle(element)
      return { foreground: style.color, background: style.backgroundColor }
    }
    const button = [...document.querySelectorAll('button')].find((element) => /^(Add to queue|Approve and queue)$/.test(element.textContent?.trim() ?? ''))
    return {
      title: read('input[name="title"]'),
      description: read('textarea[name="description"]'),
      rating: read('select[name="rating"]'),
      button: button ? { foreground: getComputedStyle(button).color, background: getComputedStyle(button).backgroundColor } : null,
    }
  })

  function channels(color: string) {
    const match = color.match(/rgba?\(([^)]+)\)/)
    if (!match) throw new Error('not an rgb colour: ' + color)
    return match[1].split(',').slice(0, 3).map((part) => Number(part.trim()) / 255)
  }
  function luminance(color: string) {
    const [r, g, b] = channels(color).map((value) => (value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4))
    return 0.2126 * r + 0.7152 * g + 0.0722 * b
  }
  function contrast(first: string, second: string) {
    const [a, b] = [luminance(first), luminance(second)].sort((x, y) => y - x)
    return (a + 0.05) / (b + 0.05)
  }

  for (const name of ['title', 'description', 'rating'] as const) {
    const pair = pairs[name]
    expect(pair, name + ' should exist').not.toBeNull()
    expect(contrast(pair!.foreground, pair!.background), name + ' contrast').toBeGreaterThanOrEqual(7)
  }
  expect(pairs.button, 'Add to queue button should exist').not.toBeNull()
  expect(contrast(pairs.button!.foreground, pairs.button!.background), 'button contrast').toBeGreaterThanOrEqual(4.5)
})

test('a guest sees their submissions, rating, and rank', async ({ page }) => {
  await stubTelegram(page, telegramInitData(9))
  await page.goto(base + '/app')
  await page.getByRole('button', { name: 'My submissions' }).click()
  await expect(page.getByText('Your rating')).toBeVisible()
  await expect(page.getByText('12.5')).toBeVisible()
  await expect(page.getByText('#1 of 3 ranked contributors')).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Your submissions' })).toBeVisible()
  await expect(page.locator('.app-stat').filter({ hasText: 'submissions' })).toContainText('2')
  await expect(page.locator('.app-guest-post')).toHaveCount(2)
  await expect(page.locator('.app-guest-post').nth(0)).toContainText('Rejected')
  await expect(page.locator('.app-guest-post').nth(1)).toContainText('Approved')
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toHaveCount(0)
})

test('an unknown Telegram user is rejected with their id', async ({ page }) => {
  await stubTelegram(page, telegramInitData(77, 'artist_7_42'))
  await page.goto(base + '/app')
  await expect(page.getByText(/This app is for archive members/)).toBeVisible()
  await expect(page.getByText(/Telegram ID is 77/)).toBeVisible()
  await expect(page.getByLabel('Browse filters')).toHaveCount(0)
})

for (const [role, id] of [['guest', 9], ['admin', 1]] as const) {
  test(`artist gallery opens only the published catalogue for a Telegram ${role}`, async ({ page }) => {
    await stubTelegram(page, telegramInitData(id, 'artist_7_42'))
    const channel = { id: 7, alias: 'ink', title: 'Ink', indexed: 3 }
    const requests: URL[] = []
    page.on('request', (request) => {
      const url = new URL(request.url())
      if (url.pathname.startsWith('/api/v1/')) requests.push(url)
    })
    await page.route('**/api/v1/app/browse/channels', (route) => route.fulfill({ json: {
      channels: [{ ...channel, id: 1, title: 'Other' }, channel], sfw_only: role === 'guest', thumb_ticket: '',
    } }))
    await page.route(/\/api\/v1\/app\/browse\?/, (route) => {
      const params = new URL(route.request().url()).searchParams
      const artist = params.get('artist')
      const more = params.has('cursor')
      return route.fulfill({ json: {
        channel, coverage_start: null, sfw_only: role === 'guest', thumb_ticket: '', tags: [],
        posts: [{
          message_id: more ? 1 : 2, artist: 'Shared artist', title: !artist ? 'All artists' : more ? 'Older' : 'Latest',
          tags: [], artist_url: null, ai_generated: false, posted_at: '', url: null, thumb: null, media: [],
        }],
        next_cursor: more ? null : 'next',
      } })
    })
    await page.goto(base + '/app?tab=submissions&tgWebAppStartParam=artist_1_99#tgWebAppVersion=8.0')
    await expect(page.getByLabel('Channel')).toHaveValue('7')
    const artist = page.getByRole('button', { name: /Remove artist filter/ })
    await expect(artist).toContainText('Artist: Shared artist')
    await expect(page).toHaveURL(base + '/app?channel=7&artist=42#tgWebAppVersion=8.0')
    await page.getByRole('button', { name: 'Load more' }).click()
    await expect(page.locator('.app-browse-title')).toHaveText(['Latest', 'Older'])
    await page.getByLabel('Hide AI-generated').check()
    await expect(page.locator('.app-browse-title')).toHaveText(['Latest'])
    expect(requests.every((url) => url.pathname.startsWith('/api/v1/app/'))).toBe(true)
    const pages = requests.filter((url) => url.pathname.endsWith('/browse'))
    expect(pages.map((url) => url.search)).toEqual([
      '?channel=7&artist=42', '?channel=7&artist=42&cursor=next', '?channel=7&artist=42&hide_ai=true',
    ])
    if (role === 'guest') await artist.click()
    else await page.getByRole('button', { name: 'Clear filters' }).click()
    await expect(page.locator('.app-browse-title')).toHaveText(['All artists'])
    await expect(artist).toHaveCount(0)
    await expect(page.getByLabel('Hide AI-generated')).toBeChecked()
    await expect(page.getByRole('navigation', { name: 'Main navigation' })).toHaveCount(0)
    await page.getByRole('button', { name: 'Back', exact: true }).click()
    await expect(page.getByRole('navigation', { name: role === 'guest' ? 'Guest sections' : 'Main navigation' })).toBeVisible()
  })
}

test('a stale artist gallery channel does not fall back to another channel', async ({ page }) => {
  await stubTelegram(page, telegramInitData(9))
  await page.goto(base + '/app?tgWebAppStartParam=artist_999_42')
  await expect(page.getByRole('alert')).toContainText('Unknown channel')
  await expect(page.getByLabel('Channel')).toHaveValue('999')
  await expect(page.getByRole('button', { name: 'Remove artist filter: #42' })).toBeVisible()
})

test('a malformed artist gallery launch cannot select an admin route', async ({ page }) => {
  await stubTelegram(page, telegramInitData(9, 'artist_0_42'))
  await page.goto(base + '/app/artists/42')
  await expect(page.getByRole('button', { name: 'Browse', exact: true })).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Main navigation' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Remove artist filter/ })).toHaveCount(0)
})

test('queue, import, and jobs screens render', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()

  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Queue' })).toBeVisible()
  await page.locator('.app-channel').first().click()
  await expect(page.getByRole('heading', { name: 'art' })).toBeVisible()
  await expect(page.getByRole('button', { name: /publish now/i })).toBeVisible()

  await phoneTab(page, 'Import')
  await expect(page.getByRole('heading', { name: 'Import' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Start import' })).toBeVisible()

  await phoneTab(page, 'Jobs')
  await expect(page.getByRole('heading', { name: 'Jobs' })).toBeVisible()
  const job = page.locator('.app-job').filter({ hasText: '/tmp/paged-24' })
  await expect(job.getByText('Elapsed: 5s', { exact: true })).toBeVisible()
  await page.getByText('Job types', { exact: true }).click()
  await expect(page.getByText('Target: Source URL or server folder', { exact: true })).toBeVisible()
})

test('the queued channel on a mobile post opens its queue', async ({ page }) => {
  await page.goto(base + '/app/posts/1')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: /queued · art — open queue/i }).click()
  await expect(page).toHaveURL(base + '/app/queue/1')
  await expect(page.getByRole('heading', { name: 'art' })).toBeVisible()
})

test.describe('with touch input', () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 844 } })

  test('a job error expands without widening the page', async ({ page }) => {
    await page.goto(base + '/app/jobs')
    await page.getByLabel(/token/i).fill(token)
    await page.getByRole('button', { name: /sign in/i }).tap()
    const message = page.locator('.app-job').filter({ hasText: '/tmp/failed-import' })
      .getByRole('button', { name: 'Full error message' })
    await expect(message).toHaveCSS('white-space', 'nowrap')
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
    await message.tap()
    await expect(page.getByRole('tooltip')).toContainText('The complete details are visible here.')
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
    await message.tap()
    await expect(page.getByRole('tooltip')).toBeHidden()
  })

  test('publishing activity keeps status, progress, and errors readable on a phone', async ({ page }) => {
    const error = 'Telegram did not confirm delivery. ' + 'x'.repeat(240) + ' End of details.'
    await page.route('**/api/v1/channels/1/queue', async (route) => {
      const response = await route.fetch()
      const data = await response.json()
      data.activity.latest_attempt = { id: 1, post_id: 1, state: 'Delivery unconfirmed', error }
      data.activity.jobs = [{ id: 2, kind: 'flush_channel', queue_id: null, label: 'Running',
        state: 'running', message: null, progress: 2, total: 3 }]
      await route.fulfill({ response, json: data })
    })
    await page.goto(base + '/app/queue/1')
    await page.getByLabel(/token/i).fill(token)
    await page.getByRole('button', { name: /sign in/i }).tap()

    const activity = page.getByRole('region', { name: 'Publishing activity' })
    await expect(activity.getByRole('listitem')).toHaveCount(2)
    const attempt = activity.getByRole('listitem').filter({ hasText: 'Delivery unconfirmed' })
    await expect(attempt).toHaveAttribute('data-tone', 'warning')
    await expect(attempt.getByRole('link', { name: /post #1/i })).toHaveAttribute('href', '/app/posts/1')
    const flush = activity.getByRole('listitem').filter({ hasText: 'Flush queue' })
    await expect(flush).toHaveAttribute('data-tone', 'active')
    await expect(flush.getByRole('progressbar')).toHaveAttribute('value', '2')
    await expect(flush.getByRole('progressbar')).toHaveAttribute('max', '3')
    await attempt.getByRole('button', { name: 'Full error message' }).tap()
    await expect(attempt.getByRole('tooltip')).toContainText('End of details.')
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
  })
})

test('queue actions refresh the queue', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await page.locator('.app-channel').first().click()
  await page.getByRole('button', { name: 'Pin', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Unpin', exact: true })).toBeVisible()
})

test('jobs and import load more as the page scrolls', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await phoneTab(page, 'Jobs')
  await expect(page.locator('.app-job-wrap')).toHaveCount(20)
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight))
  await expect.poll(() => page.locator('.app-job-wrap').count()).toBeGreaterThan(20)

  await phoneTab(page, 'Import')
  await expect(page.locator('.app-import-job')).toHaveCount(10)
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight))
  await expect.poll(() => page.locator('.app-import-job').count()).toBeGreaterThan(10)
})

test('archive-only imports hide the queue controls on the phone and still submit without them', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'archive-only-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  execFileSync(binary, ['init'], { env, stdio: ['ignore', 'pipe', 'pipe'] })
  const config = join(home, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8'))
    .replace('create_saved_post = true', 'create_saved_post = false'))
  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/app')
    await page.getByLabel(/token/i).fill(token)
    await page.getByRole('button', { name: /sign in/i }).click()
    await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()

    const imported = page.waitForResponse((reply) =>
      reply.url().startsWith(url + '/api/v1/import?') && reply.request().method() === 'GET')
    await phoneTab(page, 'Import')
    await expect(page.getByRole('heading', { name: 'Import' })).toBeVisible()
    const payload = await (await imported).json() as { create_saved_post: boolean }
    expect(payload.create_saved_post).toBe(false)

    const form = page.locator('form').filter({ has: page.locator('textarea[name="targets"]') })
    await expect(form.getByText(/Saved posts are off/)).toBeVisible()
    await expect(form.getByText('Channel', { exact: true })).toHaveCount(0)
    await expect(form.getByText('Priority', { exact: true })).toHaveCount(0)
    await expect(form.locator('select[name="channel"]')).toHaveCount(0)
    await expect(form.locator('input[name="priority"]')).toHaveCount(0)

    const source = join(directory, 'archive-only-app-submit')
    await mkdir(source)
    await writeFile(join(source, 'piece.png'), png(42))
    await form.locator('textarea[name="targets"]').fill(source)
    const request = page.waitForRequest((sent) =>
      sent.url() === url + '/api/v1/import' && sent.method() === 'POST')
    const response = page.waitForResponse((reply) =>
      reply.url() === url + '/api/v1/import' && reply.request().method() === 'POST')
    await form.getByRole('button', { name: 'Start import' }).click()
    const body = new URLSearchParams((await request).postData() ?? '')
    expect(body.get('targets')).toBe(source)
    expect(body.get('csrf')).toBeTruthy()
    expect(body.has('channel')).toBe(false)
    expect(body.has('priority')).toBe(false)
    const accepted = await response
    expect(accepted.status()).toBe(202)
    const result = await accepted.json() as { message: string }
    expect(result.message).toContain('Sources will be archived without creating saved posts')
  } finally {
    await stopServer(child)
  }
})

test('the mobile layout has no horizontal overflow', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(base + '/app')
  await page.getByLabel(/token/i).fill(token)
  await page.getByRole('button', { name: /sign in/i }).click()
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()
  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Queue' })).toBeVisible()
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  expect(overflow).toBeLessThanOrEqual(1)
})

test('the Telegram admin can open an artist archive from a post', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'artist-archive-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const artwork = join(directory, 'artist-archive-app-artwork')
  await mkdir(artwork)
  await writeFile(join(artwork, 'piece.png'), png(71))
  await writeFile(join(artwork, 'post.json'), JSON.stringify({
    id: 'app-artist-work', title: 'App artist artwork', artist: 'App Artist', artist_id: 'app-artist', source: 'pixiv',
  }))
  run('import', artwork)
  await writeFile(join(artwork, 'post.json'), JSON.stringify({
    id: 'fanbox-app-work', title: 'App FANBOX artwork', artist: 'App Artist', creatorId: 'other-app-profile', source: 'fanbox',
  }))
  run('import', artwork)

  const { child, url } = await startServer('/archive', env)
  try {
    await stubTelegram(page, telegramInitData(1))
    await page.goto(url + '/app/posts/1')
    await page.getByRole('link', { name: 'Artist archive', exact: true }).click()
    await expect(page).toHaveURL(url + '/app/artists/1')
    await expect(page.getByRole('heading', { name: 'App Artist', exact: true })).toBeVisible()
    const saved = page.getByRole('link', { name: 'Open post #1', exact: true })
    await expect(saved).toBeVisible()
    await expect.poll(() => page.locator('main img').evaluateAll((imgs) =>
      imgs.some((img) => img instanceof HTMLImageElement && img.complete && img.naturalWidth > 0))).toBe(true)
    await page.getByRole('button', { name: 'Link artist account', exact: true }).click()
    await page.getByRole('searchbox', { name: 'Search artist accounts' }).fill('other-app-profile')
    await page.getByRole('button', { name: 'Search', exact: true }).click()
    await page.locator('[data-artist-match]').filter({ hasText: 'other-app-profile' })
      .getByRole('button', { name: 'Link', exact: true }).click()
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Source archive', exact: true }).click()
    await expect(page.getByRole('link', { name: 'Open saved post #2', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open saved post #1', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Open saved post #1', exact: true }).click()
    await expect(page).toHaveURL(url + '/app/posts/1')
  } finally {
    await stopServer(child)
  }
})

test('the Artists tab lists accounts and manages sources on the artist page', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'artist-watch-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const artwork = join(directory, 'artist-watch-app-artwork')
  await mkdir(artwork)
  await writeFile(join(artwork, 'piece.png'), png(80))
  await writeFile(join(artwork, 'post.json'), JSON.stringify({
    id: 'watch-app-work', title: 'Watch app artwork', artist: 'Watch App Artist',
    artist_id: 'watch-app-artist', source: 'pixiv',
  }))
  run('import', artwork)

  const { child, url } = await startServer('', env)
  try {
    await stubTelegram(page, telegramInitData(1))
    await page.goto(url + '/app')
    await page.getByRole('link', { name: 'Artists', exact: true }).click()
    await expect(page).toHaveURL(url + '/app/artists')
    await expect(page.getByRole('heading', { name: 'Artists', exact: true })).toBeVisible()
    const row = page.locator('[data-artist-row]').filter({ hasText: 'Watch App Artist' })
    await expect(row).toBeVisible()
    await expect(row).toContainText('Pixiv')
    await expect(row).toContainText('No sources')
    await row.click()
    await expect(page).toHaveURL(url + '/app/artists/1')

    const tags = page.getByRole('textbox', { name: 'Artist tag list' })
    await tags.fill('mobile_artist_tag')
    await page.getByRole('button', { name: 'Save artist tags' }).click()
    await expect(page.locator('.artist-page-tags .post-chip').filter({ hasText: 'mobile_artist_tag' })).toBeVisible()

    await page.getByRole('textbox', { name: 'Name', exact: true }).fill('Mobile feed')
    await page.getByRole('textbox', { name: 'Feed URL' }).fill('https://x.com/mobile_watch_artist')
    await page.getByRole('button', { name: 'Add source' }).click()
    const watch = page.locator('[data-watch]').filter({ hasText: 'Mobile feed' })
    await expect(watch.locator('.badge.source')).toHaveText('X')
    await expect(watch.getByText('First check will consider up to 10 posts.')).toBeVisible()

    await watch.getByRole('button', { name: 'Pause', exact: true }).click()
    await expect(watch.getByText('Paused', { exact: true })).toBeVisible()
    await watch.getByRole('button', { name: 'Resume', exact: true }).click()
    await expect(watch.getByText('Paused', { exact: true })).toHaveCount(0)

    await watch.getByRole('button', { name: 'Remove', exact: true }).click()
    await expect(watch.getByText('Remove this watched source?')).toBeVisible()
    await watch.getByRole('button', { name: 'Remove', exact: true }).click()
    await expect(watch).toHaveCount(0)
    await expect(page.getByText('No sources watched for this artist yet.')).toBeVisible()
  } finally {
    await stopServer(child)
  }
})

test('the mobile Artists tab opens similar artists for inspection', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'artist-merge-review-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  try {
    const insert = db.prepare(
      "INSERT INTO authors (source, source_id, name, created_at) VALUES ('manual', ?, 'Mobile Twin', '2026-01-01T00:00:00Z')",
    )
    insert.run('mobile-twin-one')
    insert.run('mobile-twin-two')
  } finally {
    db.close()
  }
  const { child, url } = await startServer('', env)
  try {
    await stubTelegram(page, telegramInitData(1))
    await page.goto(url + '/app/artists')
    await expect(page.getByRole('heading', { name: 'Artists', exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Check similar artists' }).click()
    const group = page.locator('[data-artist-merge-group="1"]')
    await expect(group).toBeVisible()
    const keeperLink = group.locator('[data-artist-merge-open="1"]')
    await expect(keeperLink).toHaveAttribute('href', '/app/artists/1')
    await expect(keeperLink).toHaveAttribute('aria-label', 'Open artist archive for Mobile Twin')
    const candidateLink = group.locator(
      '[data-artist-merge-review-candidate="2"] [data-artist-merge-open="2"]',
    )
    await expect(candidateLink).toHaveAttribute('href', '/app/artists/2')
    await expect(candidateLink).toContainText('Open →')
    await candidateLink.click()
    await expect(page).toHaveURL(url + '/app/artists/2')
    await expect(page.getByRole('heading', { name: 'Mobile Twin', exact: true })).toBeVisible()
  } finally {
    await stopServer(child)
  }
})

test('the Artists tab creates a manual artist and adds a source without a name', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'artist-create-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')

  const { child, url } = await startServer('', env)
  try {
    await stubTelegram(page, telegramInitData(1))
    await page.goto(url + '/app/artists')
    await page.getByRole('button', { name: 'Create artist', exact: true }).click()
    await page.getByRole('textbox', { name: 'Artist name' }).fill('App Created Artist')
    await page.getByRole('button', { name: 'Create artist', exact: true }).click()
    await expect(page).toHaveURL(/\/app\/artists\/\d+$/)
    await expect(page.getByRole('heading', { name: 'App Created Artist', exact: true })).toBeVisible()
    await expect(page.locator('.artist-archive-heading')
      .getByText('Created in this archive; no upstream profile.')).toBeVisible()

    const feed = 'https://x.com/app_created_artist/media'
    await page.getByRole('textbox', { name: 'Feed URL' }).fill(feed)
    await page.getByRole('button', { name: 'Add source', exact: true }).click()
    const watch = page.locator('[data-watch]').filter({ hasText: feed })
    await expect(watch).toBeVisible()
    await expect(watch.locator('.badge.source')).toHaveText('X')

    await page.getByRole('link', { name: 'Artists', exact: true }).click()
    await expect(page).toHaveURL(url + '/app/artists')
    const row = page.locator('[data-artist-row]').filter({ hasText: 'App Created Artist' })
    await expect(row).toBeVisible()
    await expect(row.locator('.badge.source')).toHaveText('Manual')
  } finally {
    await stopServer(child)
  }
})

test('the Artists tab filters by platform and watched source', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const home = join(directory, 'artist-filter-app')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = join(directory, title.replaceAll(' ', '-'))
    await mkdir(path)
    await writeFile(join(path, 'piece.png'), png(80))
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, ...meta }))
    run('import', path)
  }
  await importArtwork('Mobile Filter Alice', {
    artist: 'Mobile Filter Alice', source: 'pixiv', artist_id: 'mobile-filter-alice',
  })
  await importArtwork('Mobile Filter Bob', {
    artist: 'Mobile Filter Bob', source: 'fanbox', creatorId: 'mobile-filter-bob',
  })
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  try {
    const alice = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'mobile-filter-alice'").get()!.id)
    db.prepare("INSERT INTO watched_sources (name, url, initial_batch, author_id) VALUES (?, ?, 10, ?)")
      .run('Mobile feed', 'https://x.com/mobile_filter_alice/media', alice)
  } finally {
    db.close()
  }

  const { child, url } = await startServer('', env)
  try {
    await stubTelegram(page, telegramInitData(1))
    await page.goto(url + '/app/artists')
    const rows = page.locator('[data-artist-row]')
    await expect(rows).toHaveCount(2)
    await page.getByRole('button', { name: 'Filters', exact: true }).click()
    const panel = page.getByRole('region', { name: 'Artist filters' })
    await expect(panel).toBeVisible()
    await panel.getByRole('button', { name: 'FANBOX', exact: true }).click()
    await expect(rows).toHaveCount(1)
    await expect(rows.first()).toContainText('Mobile Filter Bob')
    await panel.getByRole('button', { name: 'No watched source', exact: true }).click()
    await expect(rows).toHaveCount(1)
    await panel.getByRole('button', { name: 'Has watched source', exact: true }).click()
    await expect(rows).toHaveCount(0)
    await expect(page.getByText('No artists match these filters.')).toBeVisible()
    await page.getByRole('button', { name: 'Clear filters', exact: true }).click()
    await expect(rows).toHaveCount(2)
    await page.getByRole('searchbox', { name: 'Search artists' }).fill('Bob')
    await page.getByRole('button', { name: 'Search', exact: true }).click()
    await expect(rows).toHaveCount(1)
    await expect(rows.first()).toContainText('Mobile Filter Bob')
  } finally {
    await stopServer(child)
  }
})

test('saving post details and tags refreshes the open caption in place', async ({ page }) => {
  const template = join(directory, 'post-caption.j2')
  await writeFile(template, '{{ post.title }}\n{{ post.description }}\n{{ hashtags }}')
  cli('channel', 'edit', 'art', '--template-file', template)
  await stubTelegram(page, telegramInitData(1))
  const url = base + '/app/posts/4'
  await page.goto(url)
  await page.locator('.app-caption summary').first().click()

  const caption = page.locator('.app-caption .caption').first()
  const description = page.getByRole('textbox', { name: 'Description' })
  const tags = page.getByRole('textbox', { name: 'Tags' })
  const save = page.getByRole('button', { name: 'Save changes' })
  await page.getByRole('textbox', { name: 'Title' }).fill('Updated artwork title')
  await description.fill('Updated from the Mini App')
  await tags.fill('mobile_caption_tag')
  await save.click()
  await expect(caption).toBeVisible()
  await expect(caption).toContainText('Updated artwork title')
  await expect(caption).toContainText('Updated from the Mini App')
  await expect(caption).toContainText('#mobile_caption_tag')
  await expect(page).toHaveURL(url)

  await description.clear()
  await tags.clear()
  await save.click()
  await expect(caption).not.toContainText('Updated from the Mini App')
  await expect(caption).not.toContainText('#mobile_caption_tag')
})
