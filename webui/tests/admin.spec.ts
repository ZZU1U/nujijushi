import { expect, test, type Locator, type Page } from '@playwright/test'
import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer as createHttpServer } from 'node:http'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { DatabaseSync } from 'node:sqlite'
import { join, resolve } from 'node:path'
import { crc32, deflateSync } from 'node:zlib'
import type {
  ApprovalLikelihood, ApprovalModel, Card, Job, Media, ModelStatus, PostDetailPage, PostsPage, SettingsPage, StorageUsage,
} from '../src/api'

const token = 'local-browser-test-token'
const binary = resolve(process.env.NUJIJUSHI_TEST_BIN || '../target/debug/nujijushi')
let directory: string
let server: ChildProcess
let base: string
let archiveEnv: NodeJS.ProcessEnv
let cli: (...args: string[]) => Buffer

function png(height: number, color: number, width = 16) {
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

async function gallery(name: string, heights: number[]) {
  const path = join(directory, name)
  await mkdir(path)
  await writeFile(join(path, 'post.json'), JSON.stringify({ id: name, title: name }))
  await Promise.all(heights.map((height, i) => writeFile(join(path, 'panel-' + i + '.png'), png(height, 30 + i * 20))))
  return path
}

async function archiveGallery(name: string) {
  const path = join(directory, name)
  await mkdir(path)
  // No post.json here: per-file sidecars group the images into one post and
  // carry the ZIP provenance that has to survive the local import.
  await Promise.all([0, 1, 2].map(async (index) => {
    const file = String(index + 1).padStart(3, '0') + '.png'
    const meta = index === 1 || index === 2
      ? { id: name, title: name, archive: 'pack.zip', archive_index: index + 1, entry: file }
      : { id: name, title: name }
    await writeFile(join(path, file), png(12, 30 + index * 20))
    await writeFile(join(path, file + '.json'), JSON.stringify(meta))
  }))
  cli('import', path)
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    return Number(db.prepare('SELECT id FROM posts WHERE title = ?').get(name)?.id)
  } finally {
    db.close()
  }
}

async function localPort() {
  const socket = createServer()
  return new Promise<number>((resolve, reject) => {
    socket.once('error', reject).listen(0, '127.0.0.1', () => {
      const address = socket.address()
      if (!address || typeof address === 'string') return reject(new Error('No loopback port'))
      socket.close(() => resolve(address.port))
    })
  })
}

async function startServer(basePath: string, env = archiveEnv) {
  const port = await localPort()
  const url = 'http://127.0.0.1:' + port + basePath
  const child = spawn(binary, ['serve', '--bind', '127.0.0.1:' + port], {
    env: { ...env, NUJIJUSHI_WEB_BASE_PATH: basePath || '/' }, stdio: ['ignore', 'ignore', 'inherit'],
  })
  try {
    await expect.poll(async () => {
      try { return (await fetch(url + '/login')).status } catch { return 0 }
    }).toBe(200)
    return { child, url }
  } catch (error) {
    await stopServer(child)
    throw error
  }
}

async function stopServer(child: ChildProcess) {
  if (child.exitCode === null && child.signalCode === null) {
    await new Promise<void>((resolve) => { child.once('exit', () => resolve()); child.kill() })
  }
}

test.beforeAll(async () => {
  directory = await mkdtemp(join(tmpdir(), 'nujijushi-browser-'))
  const galleryDl = join(directory, 'gallery-dl')
  await writeFile(galleryDl, "#!/bin/sh\nprintf '[]\\n'\n", { mode: 0o700 })
  const env = { ...process.env, NUJIJUSHI_HOME: join(directory, 'archive'),
    NUJIJUSHI_UI_TOKEN: token, TG_BOT_TOKEN: '', NUJIJUSHI_BOT_MODE: 'polling',
    NUJIJUSHI_BOT: '0', NUJIJUSHI_ADMINS: '', NUJIJUSHI_PROXY: '', NUJIJUSHI_GALLERY_DL: galleryDl,
    NUJIJUSHI_WEB_BASE_PATH: '/' }
  archiveEnv = env
  cli = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  cli('init')
  const config = join(env.NUJIJUSHI_HOME, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8'))
    .replace('guest_reputation = false', 'guest_reputation = true')
    .replace('pawchive_backend = "native"', 'pawchive_backend = "gallery-dl"'))
  cli('channel', 'add', 'art', '@local_test_channel', '--no-verify')
  const valid = await gallery('Merge panels', [12, 12, 12, 12])
  const invalid = await gallery('Different heights', [12, 16])
  cli('import', valid, invalid)
  const posts = join(directory, 'posts')
  await mkdir(posts)
  await Promise.all(Array.from({ length: 54 }, (_, i) =>
    writeFile(join(posts, 'piece-' + i + '-unique.png'), png(16, i))))
  cli('import', posts)
  const started = await startServer('')
  server = started.child
  base = started.url
})

test.afterAll(async () => {
  if (server) await stopServer(server)
  if (directory) await rm(directory, { recursive: true, force: true })
})

async function signIn(page: Page, path: string, origin = base) {
  await signInWith(page, path, token, origin)
}

async function signInWith(page: Page, path: string, credential: string, origin = base) {
  await page.goto(origin + path)
  await page.getByLabel('Token').fill(credential)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page).toHaveURL(origin + path)
}
function countDocuments(page: Page) {
  let documents = 0
  page.on('request', (request) => { if (request.resourceType() === 'document') documents++ })
  return () => documents
}

async function imageOptions(page: Page, position: number) {
  const name = 'Image ' + position + ' options'
  const button = page.getByRole('button', { name, exact: true })
  if (await button.getAttribute('aria-expanded') === 'false') await button.click()
  return page.getByRole('group', { name, exact: true })
}

async function imageCompression(page: Page, position: number, media: 'Image' | 'Video' = 'Image') {
  const name = media + ' ' + position + ' compression options'
  const button = page.getByRole('button', { name, exact: true })
  if (await button.getAttribute('aria-expanded') === 'false') await button.click()
  return page.getByRole('group', { name, exact: true })
}

async function browserPost(name: string, heights: number[]) {
  const artwork = await gallery(name, heights)
  cli('import', artwork)
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    return Number(db.prepare('SELECT id FROM posts WHERE title = ?').get(name)?.id)
  } finally {
    db.close()
  }
}

async function browserPostWithSource(name: string, meta: Record<string, unknown>) {
  const artwork = await gallery(name, [19])
  await writeFile(join(artwork, 'post.json'), JSON.stringify({ id: name, title: name, ...meta }))
  cli('import', artwork)
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    return Number(db.prepare('SELECT id FROM posts WHERE title = ?').get(name)?.id)
  } finally {
    db.close()
  }
}

async function browserVideoPost(name: string) {
  const artwork = join(directory, name)
  await mkdir(artwork)
  await writeFile(join(artwork, 'post.json'), JSON.stringify({ id: name, title: name }))
  await writeFile(join(artwork, '001.png'), png(19, 30))
  // The browser test only needs the import to mark the second item as a video;
  // staging and transcoding are covered by the Rust tests.
  await writeFile(join(artwork, '002.mp4'), Buffer.from('browser video fixture'))
  cli('import', artwork)
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    return Number(db.prepare('SELECT id FROM posts WHERE title = ?').get(name)?.id)
  } finally {
    db.close()
  }
}

test('post detail credits a forwarded source and links the original post', async ({ page }) => {
  const id = await browserPostWithSource('Source line', {
    artist: 'Some Artist',
    handle: '@some_artist',
    source_url: 'https://t.me/source_channel/77',
  })
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    db.exec(`UPDATE posts SET source = 'telegram_forward' WHERE id = ${id}`)
  } finally {
    db.close()
  }
  await signIn(page, '/posts/' + id)
  const line = page.locator('.post-source')
  await expect(line).toContainText('forwarded from Some Artist')
  await expect(line.getByRole('link', { name: 'original post' }))
    .toHaveAttribute('href', 'https://t.me/source_channel/77')
})

test('approval likelihood meter appears once review history is sufficient', async ({ page }) => {
  const home = join(directory, 'approval-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const artwork = await gallery('Approval history', [19])
  run('import', artwork)
  const dbPath = join(home, 'nujijushi.sqlite3')
  const lookup = new DatabaseSync(dbPath)
  let id: number
  try {
    id = Number(lookup.prepare('SELECT id FROM posts WHERE title = ?').get('Approval history')?.id)
  } finally {
    lookup.close()
  }

  const { child, url } = await startServer('', env)
  try {
    await signIn(page, '/posts?state=all&search=Approval+history', url)
    const card = page.locator(`[data-post-card="${id}"]`)
    await expect(card).toBeVisible()
    await expect(card.locator('[data-approval-meter]')).toHaveCount(0)
    await page.goto(url + '/posts/' + id)
    await expect(page.locator('.post-heading .approval-signal')).toHaveCount(0)

    const db = new DatabaseSync(dbPath)
    try {
      db.exec('PRAGMA busy_timeout=5000')
      const insert = db.prepare(
        "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at) VALUES (?, ?, 'browser-test', 'manual', ?)",
      )
      const now = new Date().toISOString()
      for (let index = 0; index < 10; index++) {
        insert.run(id, index % 2 === 0 ? 'approved' : 'rejected', now)
      }
    } finally {
      db.close()
    }

    await page.reload()
    const signal = page.locator('.post-heading .approval-signal')
    await expect(signal.locator('summary')).toHaveText('Review signal: 50% likely approved')
    await signal.locator('summary').click()
    const meter = signal.locator('.approval-meter')
    await expect(meter)
      .toHaveText('Approval likelihood 50% · based on 10 decisions')
    await expect(meter).toHaveAttribute('data-approval-source', 'heuristic')
    const meterStyle = (locator: Locator) => locator.evaluate((element) => {
      const fill = element.querySelector('.approval-meter-fill')!.getBoundingClientRect().width
      const track = element.querySelector('.approval-meter-track')!.getBoundingClientRect().width
      const style = getComputedStyle(element)
      return {
        hue: Number(style.getPropertyValue('--approval-hue')),
        fill: style.getPropertyValue('--approval-fill').trim(),
        accent: style.borderLeftColor,
        chip: getComputedStyle(element.querySelector('strong')!).color,
        ratio: fill / track,
      }
    })
    const midpoint = await meterStyle(meter)
    expect(midpoint).toMatchObject({ hue: 42, fill: '50%' })
    expect(midpoint.ratio).toBeCloseTo(0.5, 1)
    expect(midpoint.accent).toBe(midpoint.chip)
    await page.goto(url + '/posts?state=all&search=Approval+history')
    await expect(card).toBeVisible()
    await expect(card.locator('.approval-meter, .approval-signal')).toHaveCount(0)

    const addDecisions = (decision: 'approved' | 'rejected', count: number) => {
      const db = new DatabaseSync(dbPath)
      try {
        db.exec('PRAGMA busy_timeout=5000')
        const insert = db.prepare(
          "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at) VALUES (?, ?, 'browser-test', 'manual', ?)",
        )
        const now = new Date().toISOString()
        for (let index = 0; index < count; index++) insert.run(id, decision, now)
      } finally {
        db.close()
      }
    }
    addDecisions('rejected', 15)
    await page.goto(url + '/posts/' + id)
    await signal.locator('summary').click()
    await expect.poll(async () => Number(await meter.getAttribute('data-approval-meter'))).toBeLessThan(50)
    const low = await meterStyle(meter)
    expect(low.hue).toBeLessThan(42)
    expect(low.accent).not.toBe(midpoint.accent)
    expect(low.ratio).toBeCloseTo(Number(await meter.getAttribute('data-approval-meter')) / 100, 1)

    addDecisions('approved', 30)
    await page.reload()
    await signal.locator('summary').click()
    await expect.poll(async () => Number(await meter.getAttribute('data-approval-meter'))).toBeGreaterThan(50)
    const high = await meterStyle(meter)
    expect(high.hue).toBeGreaterThan(42)
    expect(high.accent).not.toBe(low.accent)
    expect(high.fill).toBe((await meter.getAttribute('data-approval-meter')) + '%')
  } finally {
    await stopServer(child)
  }
})

test('learned approval meter names its model version and keeps the colored scale', async ({ page }) => {
  const learned: ApprovalLikelihood = {
    score: 82, sample_size: 70, source: 'learned', model_version: 'approval-v7',
  }
  await page.route(/\/api\/v1\/posts\/\d+$/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const response = await route.fetch()
    const detail = await response.json()
    return route.fulfill({ response, json: { ...detail, approval: learned } })
  })
  await page.route(/\/api\/v1\/posts(?:\?.*)?$/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    const response = await route.fetch()
    const data = await response.json()
    const cards = (data.cards ?? []).map((card: Card, index: number) =>
      index === 0 ? { ...card, approval: learned } : card)
    return route.fulfill({ response, json: { ...data, cards } })
  })
  await signIn(page, '/posts/1')
  const signal = page.locator('.post-heading .approval-signal')
  await expect(signal.locator('summary')).toHaveText('Review signal: 82% likely approved')
  await signal.locator('summary').click()
  const meter = signal.locator('.approval-meter')
  await expect(meter)
    .toHaveText('Approval likelihood 82% · learned model approval-v7 · based on 70 decisions')
  await expect(meter).toHaveAttribute('data-approval-source', 'learned')
  await expect(meter).toHaveAttribute('data-approval-meter', '82')
  await expect(meter).toHaveAttribute('data-model-version', 'approval-v7')
  const meterStyle = (locator: Locator) => locator.evaluate((element) => {
    const fill = element.querySelector('.approval-meter-fill')!.getBoundingClientRect().width
    const track = element.querySelector('.approval-meter-track')!.getBoundingClientRect().width
    const style = getComputedStyle(element)
    return {
      hue: Number(style.getPropertyValue('--approval-hue')),
      fill: style.getPropertyValue('--approval-fill').trim(),
      accent: style.borderLeftColor,
      chip: getComputedStyle(element.querySelector('strong')!).color,
      ratio: fill / track,
    }
  })
  const style = await meterStyle(meter)
  expect(style).toMatchObject({ hue: 109, fill: '82%' })
  expect(style.accent).toBe(style.chip)
  expect(style.ratio).toBeCloseTo(0.82, 1)

  await page.goto(base + '/posts?state=all')
  const card = page.locator('[data-post-card]').first()
  await expect(card).toBeVisible()
  await expect(card.locator('.approval-meter, .approval-signal')).toHaveCount(0)
})

test('Recommended sort control preserves filters and pagination without changing default order', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 520 })
  const cards = Array.from({ length: 24 }, (_, index) => mockCard(400 + index, 'Ordered card ' + (index + 1)))
  const recommendedCards = [...cards].reverse()
  const appended = mockCard(500, 'More recommended card')
  const requests: URL[] = []
  const listRequests = () => requests.filter((url) => url.pathname.endsWith('/posts'))
  await page.route(/\/api\/v1\/posts\/new(?:\?.*)?$/, (route) => route.fulfill({ json: { count: 0 } }))
  await page.route(/\/api\/v1\/posts\/cards(?:\?.*)?$/, (route) => {
    const url = new URL(route.request().url())
    requests.push(url)
    return route.fulfill({
      json: { cards: url.searchParams.get('cursor') === 'mock-cursor' ? [appended] : [], next_cursor: null },
    })
  })
  await page.route(/\/api\/v1\/posts(?:\?.*)?$/, (route) => {
    const url = new URL(route.request().url())
    requests.push(url)
    const recommended = url.searchParams.get('sort') === 'recommended'
    return route.fulfill({
      json: postsFixture(recommended ? recommendedCards : cards, {
        next_cursor: 'mock-cursor', page_count: 2,
        next_page: '/posts?page=2&sort=' + (url.searchParams.get('sort') ?? ''),
      }),
    })
  })

  await signIn(page, '/posts?search=Ordered')
  const gridCards = page.locator('[data-post-card]')
  const titles = () => gridCards.locator('.post-card-title').allTextContents()
  await expect(gridCards).toHaveCount(24)
  await expect.poll(titles).toEqual(cards.map((card) => card.title))
  expect(listRequests().at(-1)?.searchParams.get('sort')).toBeNull()
  expect(listRequests().at(-1)?.searchParams.get('search')).toBe('Ordered')
  const toggle = page.getByRole('button', { name: 'Recommended', exact: true })
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(page.locator('[data-recommended-hint]')).toHaveCount(0)

  await toggle.click()
  await expect(page).toHaveURL(/\/posts\?.*sort=recommended/)
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect.poll(() => listRequests().at(-1)?.searchParams.get('sort')).toBe('recommended')
  expect(listRequests().at(-1)?.searchParams.get('search')).toBe('Ordered')
  await expect(gridCards).toHaveCount(24)
  await expect.poll(titles).toEqual(recommendedCards.map((card) => card.title))
  const hint = page.locator('[data-recommended-hint]')
  await expect(hint).toBeVisible()
  await expect(hint).toContainText('ranks only unreviewed (New) posts by predicted approval likelihood, highest first')
  await expect(hint).toContainText('Your other filters still apply.')
  await expect(hint).toContainText('It is advisory only: nothing is approved, rejected or queued.')

  await page.locator('[data-posts-more] button').dispatchEvent('click')
  await expect(gridCards).toHaveCount(25)
  await expect(gridCards.last()).toContainText('More recommended card')
  const moreRequest = requests.find((url) => url.pathname.endsWith('/posts/cards'))
  expect(moreRequest?.searchParams.get('sort')).toBe('recommended')
  expect(moreRequest?.searchParams.get('search')).toBe('Ordered')
  expect(moreRequest?.searchParams.get('cursor')).toBe('mock-cursor')

  await page.getByRole('button', { name: /Filters/ }).click()
  await page.getByRole('combobox', { name: 'Source' }).selectOption('local')
  await expect(page).toHaveURL(/source=local/)
  await expect(page).toHaveURL(/sort=recommended/)
  await expect(page).toHaveURL(/search=Ordered/)
  await expect.poll(() => listRequests().at(-1)?.searchParams.get('source')).toBe('local')
  expect(listRequests().at(-1)?.searchParams.get('sort')).toBe('recommended')
  await expect(hint).toBeVisible()
  await expect(gridCards).toHaveCount(24)

  await page.getByRole('textbox', { name: 'Search posts' }).fill('Ordered revised')
  await expect(page).toHaveURL(/search=Ordered\+revised/)
  await expect(page).toHaveURL(/sort=recommended/)
  await expect(page).toHaveURL(/source=local/)
  await expect.poll(() => listRequests().at(-1)?.searchParams.get('search')).toBe('Ordered revised')
  expect(listRequests().at(-1)?.searchParams.get('sort')).toBe('recommended')

  await toggle.click()
  await expect(page).not.toHaveURL(/sort=recommended/)
  await expect(page).toHaveURL(/search=Ordered\+revised/)
  await expect(page).toHaveURL(/source=local/)
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(hint).toHaveCount(0)
  await expect.poll(() => listRequests().at(-1)?.searchParams.has('sort')).toBe(false)
  await expect(gridCards).toHaveCount(24)
  await expect.poll(titles).toEqual(cards.map((card) => card.title))
})

test('Posts count and Show all make the default filters explicit', async ({ page }) => {
  const sent = mockCard(3617, 'Older pending post')
  const pending = mockCard(3716, 'Newer pending post')
  await page.route(/\/api\/v1\/posts\/new(?:\?.*)?$/, (route) => route.fulfill({ json: { count: 0 } }))
  await page.route(/\/api\/v1\/posts(?:\?.*)?$/, (route) => {
    const url = new URL(route.request().url())
    const search = url.searchParams.get('search') ?? ''
    const all = url.searchParams.get('state') === 'all' && url.searchParams.get('sent') === 'all'
    let cards = all ? [sent, pending] : [pending]
    let archive = 2
    if (search) {
      cards = [sent, pending].filter((card) => String(card.id) === search.replace(/^#/, ''))
      archive = 2
    }
    return route.fulfill({
      json: postsFixture(cards, { total: cards.length, archive_total: all ? 2 : archive }),
    })
  })

  await signIn(page, '/posts')
  await expect(page.locator('[data-post-card]')).toHaveCount(1)
  await expect(page.locator('[data-post-count]')).toHaveText('1 of 2 posts')
  await expect(page.getByRole('button', { name: 'Filters · 2' })).toBeVisible()

  const search = page.getByRole('textbox', { name: 'Search posts' })
  await search.fill('3617')
  await expect(page).toHaveURL(/search=3617/)
  await expect(page.locator('[data-post-card="3617"]')).toBeVisible()
  await expect(page.locator('[data-post-count]')).toHaveText('1 of 2 posts')

  await search.fill('9999')
  await expect(page).toHaveURL(/search=9999/)
  await expect(page.getByText('1 of 2 posts')).toHaveCount(0)
  await expect(page.getByText('No posts match your current search and filters.')).toBeVisible()
  await page.getByRole('button', { name: 'Show all posts' }).click()
  await expect(page).toHaveURL(/state=all/)
  await expect(page).toHaveURL(/sent=all/)
  await expect(page).not.toHaveURL(/search=/)
  await expect(page.locator('[data-post-card]')).toHaveCount(2)
  await expect(page.locator('[data-post-count]')).toHaveText('2 posts')
  await expect(page.getByRole('button', { name: 'Filters', exact: true })).toBeVisible()
})

test('approval model retrains from Settings and ranks Recommended posts', async ({ page }) => {
  const home = join(directory, 'approval-model-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const fixtureDir = join(directory, 'approval-model-fixtures')
  await mkdir(fixtureDir)
  const titles: string[] = []
  const add = async (title: string, landscape: boolean, color: number) => {
    const stem = 'piece-' + String(titles.length).padStart(3, '0')
    await writeFile(join(fixtureDir, stem + '.png'), landscape ? png(12, color, 32) : png(32, color, 12))
    await writeFile(join(fixtureDir, stem + '.png.json'), JSON.stringify({ id: stem, title }))
    titles.push(title)
  }
  for (let index = 0; index < 35; index++) {
    await add('Learned high ' + index, true, 20 + index)
    await add('Learned low ' + index, false, 70 + index)
  }
  await add('Unreviewed landscape A', true, 120)
  await add('Unreviewed landscape B', true, 121)
  await add('Unreviewed portrait A', false, 122)
  await add('Unreviewed portrait B', false, 123)
  run('import', fixtureDir)

  const dbPath = join(home, 'nujijushi.sqlite3')
  const db = new DatabaseSync(dbPath)
  const ids = new Map<string, number>()
  try {
    db.exec('PRAGMA busy_timeout=5000')
    const rows = db.prepare('SELECT id, title FROM posts').all() as { id: number; title: string }[]
    for (const row of rows) if (row.title) ids.set(row.title, Number(row.id))
    for (const title of titles) expect(ids.has(title), 'imported ' + title).toBe(true)
    const insert = db.prepare(
      "INSERT INTO post_review_decisions (post_id, decision, actor, origin, created_at) VALUES (?, ?, 'browser-test', 'manual', ?)",
    )
    const setState = db.prepare('UPDATE posts SET state = ? WHERE id = ?')
    for (let index = 0; index < 70; index++) {
      const approved = index % 2 === 0
      const title = (approved ? 'Learned high ' : 'Learned low ') + Math.floor(index / 2)
      const id = ids.get(title)!
      insert.run(id, approved ? 'approved' : 'rejected', new Date(Date.UTC(2026, 0, 1, 0, 0, index)).toISOString())
      setState.run(approved ? 'approved' : 'rejected', id)
    }
    // Operator imports start approved; Recommended only lists unreviewed posts,
    // so these four fixtures are explicitly put back into the new state.
    for (const title of ['Unreviewed landscape A', 'Unreviewed landscape B',
      'Unreviewed portrait A', 'Unreviewed portrait B']) {
      setState.run('new', ids.get(title)!)
    }
  } finally {
    db.close()
  }

  const { child, url } = await startServer('', env)
  try {
    await signIn(page, '/settings', url)
    const section = page.locator('#approval-model')
    await expect(section.getByRole('heading', { name: 'Approval model', exact: true })).toBeVisible()
    await expect(page.getByRole('navigation', { name: 'Settings sections' })
      .getByRole('link', { name: 'Approval model' })).toHaveAttribute('href', '#approval-model')
    await expect(section.locator('[data-approval-active-source]')).toHaveText('Heuristic fallback')
    await expect(section).toContainText('70 labeled posts')
    await expect(section).toContainText('35 approved · 35 rejected')
    await expect(section).toContainText('Ready to train')

    await section.getByRole('button', { name: 'Retrain approval model' }).click()
    await expect(section.locator('.approval-retrain button[type=submit]'))
      .toBeEnabled({ timeout: 30000 })
    await expect(section.locator('[data-approval-active-source]')).toHaveText(/^Learned model /)
    await expect(section.locator('[data-approval-feedback]')).toHaveAttribute('data-approval-feedback', 'success')
    await expect(section.locator('[data-approval-attempt]')).toHaveAttribute('data-approval-attempt', 'promoted')
    const modelCard = section.locator('.approval-model-card').first()
    await expect(modelCard.locator('.approval-metrics tbody tr')).toHaveCount(3)
    await expect(modelCard).toContainText('Training split: 28 approved · 28 rejected')
    await expect(modelCard).toContainText('Validation split: 7 approved · 7 rejected')

    const status = await (await page.request.get(url + '/api/v1/approval/model')).json() as ModelStatus
    expect(status.active_source).toBe('learned')
    expect(status.active_model?.version).toBeTruthy()
    expect(status.current_labeled_approved).toBe(35)
    expect(status.current_labeled_rejected).toBe(35)
    const version = status.active_model!.version

    const highId = ids.get('Unreviewed landscape A')!
    await page.goto(url + '/posts/' + highId)
    const signal = page.locator('.post-heading .approval-signal')
    await expect(signal.locator('summary')).toContainText('Review signal:')
    await signal.locator('summary').click()
    const meter = signal.locator('.approval-meter')
    await expect(meter).toHaveAttribute('data-approval-source', 'learned')
    await expect(meter).toHaveAttribute('data-model-version', version)
    await expect(meter).toContainText('learned model ' + version)
    await expect(meter).toContainText('based on 70 decisions')
    const style = await meter.evaluate((element) => {
      const computed = getComputedStyle(element)
      return {
        accent: computed.borderLeftColor,
        chip: getComputedStyle(element.querySelector('strong')!).color,
        fill: computed.getPropertyValue('--approval-fill').trim(),
      }
    })
    expect(style.accent).toBe(style.chip)
    expect(style.fill).toBe((await meter.getAttribute('data-approval-meter')) + '%')

    await page.goto(url + '/posts?state=all&search=' + encodeURIComponent('Unreviewed landscape A'))
    const learnedCard = page.locator(`[data-post-card="${highId}"]`)
    await expect(learnedCard).toBeVisible()
    await expect(learnedCard.locator('.approval-meter, .approval-signal')).toHaveCount(0)

    await page.goto(url + '/posts?search=' + encodeURIComponent('Unreviewed') + '&source=local')
    const grid = page.locator('[data-post-card]')
    await expect(grid).toHaveCount(4)
    const defaultResponse = await page.request.get(url + '/api/v1/posts?search=Unreviewed&source=local')
    expect(defaultResponse.ok()).toBe(true)
    const defaultPage = await defaultResponse.json() as PostsPage
    await expect.poll(() => grid.locator('.post-card-title').allTextContents())
      .toEqual(defaultPage.cards.map((card) => card.title || 'Post #' + card.id))
    const toggle = page.getByRole('button', { name: 'Recommended', exact: true })
    await expect(toggle).toHaveAttribute('aria-pressed', 'false')
    await expect(page.locator('[data-recommended-hint]')).toHaveCount(0)
    await toggle.click()
    await expect(page).toHaveURL(/sort=recommended/)
    await expect(page).toHaveURL(/search=Unreviewed/)
    await expect(page).toHaveURL(/source=local/)
    await expect(toggle).toHaveAttribute('aria-pressed', 'true')
    const hint = page.locator('[data-recommended-hint]')
    await expect(hint).toBeVisible()
    await expect(hint).toContainText('It is advisory only')
    const rankedResponse = await page.request.get(url + '/api/v1/posts?search=Unreviewed&source=local&sort=recommended')
    expect(rankedResponse.ok()).toBe(true)
    const ranked = await rankedResponse.json() as PostsPage
    expect(ranked.cards).toHaveLength(4)
    expect(ranked.cards.every((card) => card.state === 'new')).toBe(true)
    const scores = ranked.cards.map((card) => card.approval?.score ?? -1)
    expect(scores.every((score) => score >= 0)).toBe(true)
    expect(ranked.cards.every((card) => card.approval?.source === 'learned')).toBe(true)
    expect(scores).toEqual([...scores].sort((a, b) => b - a))
    await expect(grid).toHaveCount(4)
    await expect.poll(() => grid.locator('.post-card-title').allTextContents())
      .toEqual(ranked.cards.map((card) => card.title || 'Post #' + card.id))
    expect(ranked.cards[0].title).toMatch(/landscape/)
    expect(ranked.cards[ranked.cards.length - 1].title).toMatch(/portrait/)

    await page.getByRole('textbox', { name: 'Search posts' }).fill('Unreviewed landscape')
    await expect(page).toHaveURL(/sort=recommended/)
    await expect(page).toHaveURL(/source=local/)
    await expect(page).toHaveURL(/search=Unreviewed\+landscape/)
    await expect(grid).toHaveCount(2)
    await expect(hint).toBeVisible()
    await toggle.click()
    await expect(page).not.toHaveURL(/sort=recommended/)
    await expect(page).toHaveURL(/source=local/)
    await expect(page).toHaveURL(/search=Unreviewed\+landscape/)
    await expect(page.locator('[data-recommended-hint]')).toHaveCount(0)
    const defaultLandscape = await page.request.get(url + '/api/v1/posts?search=Unreviewed%20landscape&source=local')
    expect(defaultLandscape.ok()).toBe(true)
    const defaultLandscapePage = await defaultLandscape.json() as PostsPage
    await expect.poll(() => grid.locator('.post-card-title').allTextContents())
      .toEqual(defaultLandscapePage.cards.map((card) => card.title || 'Post #' + card.id))
  } finally {
    await stopServer(child)
  }
})

test('artist archive separates saved and source-only posts under a base path', async ({ page }) => {
  const home = join(directory, 'artist-archive-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, authorId: string) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({
      id: title, title, artist: 'Shared Name', artist_id: authorId, artist_url: 'https://example.com/artist/' + authorId,
      source_url: 'https://example.com/art/' + encodeURIComponent(title),
    }))
    run('import', path)
  }
  await importArtwork('Earlier saved artwork', 'shared-first')
  await importArtwork('Later saved artwork', 'shared-first')
  await importArtwork('Different account artwork', 'shared-second')
  const config = join(home, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8')).replace('create_saved_post = true', 'create_saved_post = false'))
  await importArtwork('Independent source artwork', 'shared-first')
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    db.exec('UPDATE posts SET nsfw_override = 1 WHERE id = 1')
  } finally {
    db.close()
  }

  const { child, url } = await startServer('/archive', env)
  try {
    await page.goto(url + '/posts/1')
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByRole('link', { name: 'Artist archive', exact: true }).click()
    await expect(page).toHaveURL(url + '/artists/1')
    await expect(page.getByRole('heading', { name: 'Shared Name', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open post #1', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open post #3', exact: true })).toHaveCount(0)
    await expect(page.getByText('Independent source artwork', { exact: true })).toHaveCount(0)
    const sensitive = page.locator('[data-artist-saved-post="1"]')
    await expect(sensitive.locator('img')).toHaveCount(0)
    await sensitive.getByRole('button', { name: 'Show NSFW thumbnail for post #1' }).click()
    await expect(sensitive.locator('img')).toBeVisible()

    await page.getByRole('searchbox', { name: 'Search saved posts' }).fill('Later saved artwork')
    await page.getByRole('searchbox', { name: 'Search saved posts' }).press('Enter')
    await expect(page).toHaveURL(/search=Later\+saved\+artwork/)
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open post #1', exact: true })).toHaveCount(0)

    await page.goto(url + '/artists/1?limit=1')
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Next page' }).click()
    await expect(page.getByRole('link', { name: 'Open post #1', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toHaveCount(0)
    await page.goBack()
    await expect(page.getByRole('link', { name: 'Open post #2', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Source archive', exact: true }).click()
    await expect(page.getByText('Independent source artwork', { exact: true })).toBeVisible()
    await expect(page.getByText('Archive only', { exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Next page' }).click()
    await expect(page.getByRole('link', { name: 'Open saved post #2', exact: true })).toBeVisible()
  } finally {
    await stopServer(child)
  }
})

test('artist accounts group Pixiv and FANBOX artwork without changing attribution', async ({ page }) => {
  const home = join(directory, 'artist-group-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, artist: 'Grouped Artist', ...meta }))
    run('import', path)
  }
  await importArtwork('Grouped Pixiv artwork', {
    source: 'pixiv', artist_id: 'grouped-pixiv', artist_url: 'https://example.com/grouped-pixiv',
  })
  await importArtwork('Grouped FANBOX artwork', {
    source: 'fanbox', creatorId: 'grouped-fanbox', source_url: 'https://example.com/fanbox/artwork',
  })
  await importArtwork('Unrelated artist artwork', {
    source: 'pixiv', artist_id: 'unrelated-pixiv',
  })
  const config = join(home, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8')).replace('create_saved_post = true', 'create_saved_post = false'))
  await importArtwork('FANBOX source-only artwork', {
    source: 'fanbox', creatorId: 'grouped-fanbox', source_url: 'https://example.com/fanbox/source-only',
  })
  await importArtwork('X source-only artwork', {
    source: 'twitter', artist_id: 'archive-only-x', source_url: 'https://example.com/x/source-only',
  })

  const { child, url } = await startServer('/archive', env)
  try {
    await page.goto(url + '/artists/1')
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    const pixiv = page.locator('[data-artist-saved-post="1"]')
    const fanbox = page.locator('[data-artist-saved-post="2"]')
    await expect(pixiv).toContainText('Pixiv')
    await expect(fanbox).toHaveCount(0)
    await expect(page.locator('[data-artist-account]')).toHaveCount(1)

    const link = async (account: string) => {
      const search = page.getByRole('searchbox', { name: 'Search artist accounts' })
      if (!await search.isVisible()) await page.getByRole('button', { name: 'Link artist account', exact: true }).click()
      await search.fill(account)
      await page.getByRole('button', { name: 'Search', exact: true }).click()
      const match = page.locator('[data-artist-match]').filter({ hasText: account })
      await expect(match).toHaveCount(1)
      await match.getByRole('button', { name: 'Link', exact: true }).click()
      await expect(page.locator('[data-artist-account]').filter({ hasText: account })).toBeVisible()
    }
    await link('grouped-fanbox')
    await expect(fanbox).toContainText('FANBOX')
    await expect(page.locator('[data-artist-saved-post="3"]')).toHaveCount(0)
    await page.getByRole('link', { name: 'Source archive', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'FANBOX source-only artwork' })).toBeVisible()
    await link('archive-only-x')
    await expect(page).toHaveURL(url + '/artists/1?view=sources')
    await expect(page.getByRole('heading', { name: 'X source-only artwork', exact: true })).toBeVisible()

    await page.goto(url + '/artists/2')
    await expect(pixiv).toBeVisible()
    await expect(fanbox).toBeVisible()
    const fanboxAccount = page.locator('[data-artist-account]').filter({ hasText: 'grouped-fanbox' })
    await fanboxAccount.getByRole('button', { name: 'Unlink', exact: true }).click()
    // Confirmed actions arm on the first press and run on the second.
    await fanboxAccount.getByRole('button', { name: 'Unlink', exact: true }).click()
    await expect(pixiv).toHaveCount(0)
    await expect(fanbox).toBeVisible()
    await fanbox.getByRole('link', { name: 'Open post #2' }).click()
    await expect(page).toHaveURL(url + '/posts/2')
    await expect(page.locator('.post-source')).toContainText('Grouped Artist')
  } finally {
    await stopServer(child)
  }
})

test('an artist profile unifies the name and starts a watch from imported artwork', async ({ page }) => {
  const home = join(directory, 'artist-profile-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, artist: 'Profile Artist', ...meta }))
    run('import', path)
  }
  await importArtwork('Profile Pixiv artwork', {
    source: 'pixiv', artist_id: '6001', artist_url: 'https://www.pixiv.net/users/6001',
  })
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  const artistId = Number(db.prepare("SELECT id FROM authors WHERE source_id = '6001'").get()!.id)
  const postId = Number(db.prepare("SELECT id FROM posts WHERE title = 'Profile Pixiv artwork'").get()!.id)
  db.close()

  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/artists/' + artistId)
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()

    // Start watching from the imported account without retyping the URL.
    await expect(page.getByRole('heading', { name: 'From imported artwork' })).toBeVisible()
    const suggestion = page.locator('[data-watch-suggestion]').filter({ hasText: '6001' })
    await expect(suggestion).toContainText('Pixiv')
    await expect(suggestion.getByRole('link')).toHaveAttribute('href', 'https://www.pixiv.net/users/6001/artworks')
    await expect(suggestion.getByRole('spinbutton', { name: 'First check limit' })).toHaveValue('10')
    await suggestion.getByRole('button', { name: 'Watch', exact: true }).click()
    const watch = page.locator('[data-watch]').filter({ hasText: '6001' })
    await expect(watch.locator('.badge.source')).toHaveText('Pixiv')

    // The curated name and the admin-only description persist across reloads.
    await page.getByRole('button', { name: 'Edit profile' }).click()
    await page.getByLabel('Artist name').fill('Unified Artist')
    await page.getByLabel('Private description').fill('Notes for the curator')
    await page.getByRole('button', { name: 'Save profile' }).click()
    await expect(page.getByRole('heading', { name: 'Unified Artist', exact: true })).toBeVisible()
    await expect(page.getByText('Notes for the curator')).toBeVisible()
    await page.reload()
    await expect(page.getByRole('heading', { name: 'Unified Artist', exact: true })).toBeVisible()

    // The index lists the artist once, under the curated name.
    await page.goto(url + '/artists')
    const row = page.locator('[data-artist-row]').filter({ hasText: 'Unified Artist' })
    await expect(row).toHaveCount(1)
    await expect(row.locator('.badge.source')).toHaveText('Pixiv')
    // The post keeps its original source account but credits the curated name.
    await page.goto(url + '/posts/' + postId)
    await expect(page.locator('.post-source')).toContainText('Unified Artist')
  } finally {
    await stopServer(child)
  }
})

test('an artist page merges a suggested same-name artist from its menu', async ({ page }) => {
  const home = join(directory, 'artist-merge-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, ...meta }))
    run('import', path)
  }
  await importArtwork('Merge Pixiv artwork', {
    artist: 'Merge Twin', source: 'pixiv', artist_id: 'merge-pixiv', artist_url: 'https://example.com/merge-pixiv',
  })
  await importArtwork('Merge Fanbox artwork', {
    artist: 'Merge Twin', source: 'fanbox', creatorId: 'merge-fanbox', artist_url: 'https://example.com/merge-fanbox',
  })
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  const pixiv = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'merge-pixiv'").get()!.id)
  const fanbox = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'merge-fanbox'").get()!.id)
  db.close()

  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/artists/' + pixiv)
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    await expect(page.getByRole('heading', { name: 'Merge artists' })).toBeVisible()
    await page.getByRole('button', { name: 'Merge artist', exact: true }).click()
    const candidate = page.locator('[data-artist-merge-candidate]').filter({ hasText: 'Merge Twin' })
    await expect(candidate).toHaveCount(1)
    await expect(candidate).toContainText('Same name')
    await expect(candidate).toContainText('FANBOX')
    await candidate.getByRole('button', { name: 'Merge', exact: true }).click()
    // The first press arms the merge and states the consequence in place.
    await expect(page.getByText('Merge Merge Twin into Merge Twin?')).toBeVisible()
    await candidate.getByRole('button', { name: 'Merge', exact: true }).click()
    await expect(page.locator('[data-artist-account]')).toHaveCount(2)
    await expect(page.locator('[data-artist-merge-candidate]')).toHaveCount(0)
    await expect(page.getByText('No other artists share a name or matching artwork yet.', { exact: false })).toBeVisible()
    // The old artist URL now opens the merged artist.
    await page.goto(url + '/artists/' + fanbox)
    await expect(page.locator('[data-artist-account]')).toHaveCount(2)
    await expect(page.getByRole('heading', { name: 'Merge Twin', exact: true })).toBeVisible()
  } finally {
    await stopServer(child)
  }
})

test('similar artists can be reviewed and merged in bulk from the artists index', async ({ page }) => {
  const home = join(directory, 'artist-merge-review-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const { child, url } = await startServer('', env)
  try {
    await signIn(page, '/artists', url)
    const session = await (await page.request.get(url + '/api/v1/session')).json() as { csrf: string }
    const createArtist = async (name: string) => {
      const response = await page.request.post(url + '/api/v1/artists', {
        form: { csrf: session.csrf, name },
      })
      expect(response.ok()).toBe(true)
      const result = await response.json() as { location: string }
      return Number(result.location.split('/').pop())
    }
    const a = await createArtist('Review Twin')
    const b = await createArtist('Review Twin')
    const c = await createArtist('Review Twin')
    const e = await createArtist('Review Twin')
    const d = await createArtist('Review Solo')
    await page.reload()

    await page.getByRole('button', { name: 'Check similar artists' }).click()
    const group = page.locator(`[data-artist-merge-group="${a}"]`)
    await expect(group).toBeVisible()
    await expect(group.locator('[data-artist-merge-review-candidate]')).toHaveCount(3)
    await expect(group.locator(`[data-artist-merge-review-candidate="${d}"]`)).toHaveCount(0)
    await expect(group.getByRole('button', { name: 'Merge all (3)' })).toBeVisible()
    await expect(group.locator('[data-artist-merge-review-candidate="' + b + '"]')).toContainText('Same name')
    const keeperLink = group.locator(`[data-artist-merge-open="${a}"]`)
    await expect(keeperLink).toHaveAttribute('href', '/artists/' + a)
    await expect(keeperLink).toHaveAttribute('target', '_blank')
    await expect(keeperLink).toContainText('Open')
    const bLink = group.locator(
      `[data-artist-merge-review-candidate="${b}"] [data-artist-merge-open="${b}"]`,
    )
    await expect(bLink).toHaveAttribute('href', '/artists/' + b)
    await expect(bLink).toHaveAttribute('target', '_blank')
    // Opening an artist for inspection keeps the review and its selections intact.
    const [opened] = await Promise.all([
      page.waitForEvent('popup'),
      keeperLink.click(),
    ])
    await opened.waitForLoadState()
    expect(opened.url()).toBe(url + '/artists/' + a)
    await expect(opened.getByRole('heading', { name: 'Review Twin', exact: true })).toBeVisible()
    await opened.close()
    await expect(group.getByRole('button', { name: 'Merge all (3)' })).toBeVisible()

    // Unchecking a candidate keeps it out of the batch; mark another as not similar.
    const cRow = group.locator(`[data-artist-merge-review-candidate="${c}"]`)
    await cRow.getByRole('checkbox').uncheck()
    await expect(group.getByRole('button', { name: 'Merge selected (2)' })).toBeVisible()
    const eRow = group.locator(`[data-artist-merge-review-candidate="${e}"]`)
    await eRow.getByRole('button', { name: 'Not similar', exact: true }).click()
    await expect(group.locator('[data-artist-merge-review-candidate]')).toHaveCount(2)
    await expect(group.locator(`[data-artist-merge-review-candidate="${e}"]`)).toHaveCount(0)
    await expect(page.getByText('Not similar (1)', { exact: true })).toBeVisible()
    await expect(group.getByRole('button', { name: 'Merge selected (1)' })).toBeVisible()
    await expect(cRow.getByRole('checkbox')).not.toBeChecked()
    await page.locator('.artist-merge-dismissed summary').click()
    await expect(page.locator('[data-artist-merge-dismissed]')).toHaveCount(1)
    await expect(page.locator('[data-artist-merge-dismissed]')).toContainText('Review Twin')

    await group.getByRole('button', { name: 'Merge selected (1)', exact: true }).click()
    const hint = group.getByText(/Press again to confirm — /)
    await expect(hint).toContainText('Merge Review Twin into Review Twin?')
    await expect(hint).toContainText('profile and tags')
    await group.getByRole('button', { name: 'Merge selected (1)', exact: true }).click()
    await expect(page.locator('.admin-notice')).toContainText('Merged 1 account into Review Twin')
    await expect(group.locator(`[data-artist-merge-review-candidate="${b}"]`)).toHaveCount(0)
    await expect(group.locator(`[data-artist-merge-review-candidate="${c}"]`)).toHaveCount(1)
    await expect(page.locator('[data-artist-row]')).toHaveCount(4)
    await expect(page.getByText('Not similar (1)', { exact: true })).toBeVisible()

    const bPage = await (await page.request.get(url + '/api/v1/artists/' + b)).json() as {
      artist: { id: number }; accounts: { id: number }[]
    }
    expect(bPage.artist.id).toBe(a)
    expect(bPage.accounts.map((account) => account.id).sort()).toEqual([a, b].sort())
    const cPage = await (await page.request.get(url + '/api/v1/artists/' + c)).json() as {
      accounts: { id: number }[]
    }
    expect(cPage.accounts.map((account) => account.id)).toEqual([c])
    const ePage = await (await page.request.get(url + '/api/v1/artists/' + e)).json() as {
      accounts: { id: number }[]
    }
    expect(ePage.accounts.map((account) => account.id)).toEqual([e])
    const dPage = await (await page.request.get(url + '/api/v1/artists/' + d)).json() as {
      accounts: { id: number }[]
    }
    expect(dPage.accounts.map((account) => account.id)).toEqual([d])
  } finally {
    await stopServer(child)
  }
})

test('profile description links appear as inactive sources until activated', async ({ page }) => {
  const home = join(directory, 'artist-description-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const { child, url } = await startServer('', env)
  try {
    await signIn(page, '/artists', url)
    const session = await (await page.request.get(url + '/api/v1/session')).json() as { csrf: string }
    const created = await page.request.post(url + '/api/v1/artists', {
      form: { csrf: session.csrf, name: 'Bio Links Artist' },
    })
    const { location } = await created.json() as { location: string }
    const id = Number(location.split('/').pop())
    await page.goto(url + '/artists/' + id)
    await page.getByRole('button', { name: 'Edit profile' }).click()
    await page.getByLabel('Private description').fill(
      'Pixiv: https://www.pixiv.net/users/8080\nFANBOX: https://bio-ui.fanbox.cc\nShop: https://example.com/nope',
    )
    await page.getByRole('button', { name: 'Save profile' }).click()
    await expect(page.getByRole('heading', { name: 'Found in description' })).toBeVisible()
    const found = page.locator('[data-source-suggestion]')
    await expect(found).toHaveCount(2)
    const pixivRow = found.filter({ hasText: 'pixiv.net/users/8080' })
    const fanboxRow = found.filter({ hasText: 'bio-ui.fanbox.cc' })
    await expect(pixivRow).toHaveCount(1)
    await expect(fanboxRow).toHaveCount(1)
    await expect(pixivRow).toContainText('Not active')
    await expect(pixivRow).toContainText('From private description')
    await expect(page.locator('[data-watch]')).toHaveCount(0)
    const before = await (await page.request.get(url + '/api/v1/artists/' + id)).json() as {
      watches: unknown[]
    }
    expect(before.watches).toHaveLength(0)

    await pixivRow.getByRole('button', { name: 'Activate', exact: true }).click()
    await expect(found).toHaveCount(1)
    const watch = page.locator('[data-watch]')
    await expect(watch).toHaveCount(1)
    await expect(watch).toContainText('pixiv.net/users/8080/artworks')
    await expect(watch.getByRole('button', { name: 'Pause', exact: true })).toBeVisible()
    const after = await (await page.request.get(url + '/api/v1/artists/' + id)).json() as {
      watches: { url: string; enabled: boolean; author_id: number }[]
    }
    expect(after.watches).toHaveLength(1)
    expect(after.watches[0]).toMatchObject({
      url: 'https://www.pixiv.net/users/8080/artworks', enabled: true, author_id: id,
    })

    await fanboxRow.getByRole('button', { name: 'Dismiss', exact: true }).click()
    await expect(found).toHaveCount(0)
    const dismissed = page.locator('.artist-dismissed-sources')
    await expect(dismissed.locator('summary')).toHaveText('Dismissed sources (1)')
    await dismissed.locator('summary').click()
    await expect(dismissed.locator('[data-dismissed-source-suggestion]')).toHaveCount(1)
    await expect(dismissed).toContainText('bio-ui.fanbox.cc/posts')
    await expect(watch).toHaveCount(1)
    await dismissed.getByRole('button', { name: 'Restore', exact: true }).click()
    await expect(found).toHaveCount(1)
    await expect(dismissed).toHaveCount(0)
    await expect(watch).toHaveCount(1)
  } finally {
    await stopServer(child)
  }
})

test('the artists index filters by platform and watched source alongside search', async ({ page }) => {
  const home = join(directory, 'artist-filter-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, ...meta }))
    run('import', path)
  }
  await importArtwork('Filter Alice pixiv', {
    artist: 'Filter Alice', source: 'pixiv', artist_id: 'filter-alice-pixiv', artist_url: 'https://example.com/filter-alice-pixiv',
  })
  await importArtwork('Filter Alice fanbox', {
    artist: 'Filter Alice', source: 'fanbox', creatorId: 'filter-alice-fanbox', artist_url: 'https://example.com/filter-alice-fanbox',
  })
  await importArtwork('Filter Bob pixiv', {
    artist: 'Filter Bob', source: 'pixiv', artist_id: 'filter-bob-pixiv', artist_url: 'https://example.com/filter-bob-pixiv',
  })
  await importArtwork('Filter Carol fanbox', {
    artist: 'Filter Carol', source: 'fanbox', creatorId: 'filter-carol-fanbox', artist_url: 'https://example.com/filter-carol-fanbox',
  })
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  const alice = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'filter-alice-pixiv'").get()!.id)
  const aliceFanbox = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'filter-alice-fanbox'").get()!.id)
  db.close()

  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/artists/' + alice)
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    const session = await (await page.request.get(url + '/api/v1/session')).json() as { csrf: string }
    const linked = await page.request.post(url + '/api/v1/artists/' + alice + '/accounts', {
      form: { csrf: session.csrf, action: 'link', account_id: String(aliceFanbox) },
    })
    expect(linked.status()).toBe(200)
    const watched = await page.request.post(url + '/api/v1/artists/' + alice + '/watches', {
      form: { csrf: session.csrf, action: 'add', url: 'https://x.com/filter_alice/media' },
    })
    expect(watched.status()).toBe(200)

    await page.goto(url + '/artists')
    const rows = page.locator('[data-artist-row]')
    const row = (name: string) => rows.filter({ hasText: name })
    await expect(rows).toHaveCount(3)
    await expect(page.getByRole('searchbox', { name: 'Search artists' })).toBeVisible()

    // Pixiv includes Alice through her linked account and Bob on his own.
    await page.getByLabel('Platform').selectOption('pixiv')
    await expect(page).toHaveURL(url + '/artists?platform=pixiv')
    await expect(rows).toHaveCount(2)
    await expect(row('Filter Alice')).toBeVisible()
    await expect(row('Filter Bob')).toBeVisible()
    await expect(row('Filter Carol')).toHaveCount(0)

    // FANBOX includes Alice too, proving the filter follows linked accounts.
    await page.getByLabel('Platform').selectOption('fanbox')
    await expect(page).toHaveURL(url + '/artists?platform=fanbox')
    await expect(rows).toHaveCount(2)
    await expect(row('Filter Alice')).toBeVisible()
    await expect(row('Filter Carol')).toBeVisible()
    await expect(row('Filter Bob')).toHaveCount(0)

    await page.getByLabel('Platform').selectOption('')
    await page.getByLabel('Watched sources').selectOption({ label: 'Has watched source' })
    await expect(page).toHaveURL(url + '/artists?watched=yes')
    await expect(rows).toHaveCount(1)
    await expect(row('Filter Alice')).toBeVisible()

    await page.getByLabel('Watched sources').selectOption({ label: 'No watched source' })
    await expect(page).toHaveURL(url + '/artists?watched=none')
    await expect(rows).toHaveCount(2)
    await expect(row('Filter Bob')).toBeVisible()
    await expect(row('Filter Carol')).toBeVisible()

    // Full-text search combines with the active filter.
    await page.getByRole('searchbox', { name: 'Search artists' }).fill('Alice')
    await page.getByRole('button', { name: 'Search', exact: true }).click()
    await expect(page).toHaveURL(url + '/artists?q=Alice&watched=none')
    await expect(rows).toHaveCount(0)
    await page.getByRole('link', { name: 'Clear', exact: true }).click()
    await expect(page).toHaveURL(url + '/artists')
    await expect(rows).toHaveCount(3)
  } finally {
    await stopServer(child)
  }
})

test('a linked account can be watched as a source from its row', async ({ page }) => {
  const home = join(directory, 'artist-linked-watch-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
  run('init')
  const importArtwork = async (title: string, meta: Record<string, unknown>) => {
    const path = await gallery(title, [19])
    await writeFile(join(path, 'post.json'), JSON.stringify({ id: title, title, ...meta }))
    run('import', path)
  }
  await importArtwork('Linked Watch Pixiv artwork', {
    artist: 'Linked Watch Artist', source: 'pixiv', artist_id: 'linked-watch-pixiv',
    artist_url: 'https://example.com/linked-watch-pixiv',
  })
  await importArtwork('Linked Watch Fanbox artwork', {
    artist: 'Linked Watch Artist', source: 'fanbox', creatorId: 'linked-watch-fanbox',
  })
  const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
  let pixiv: number
  let fanbox: number
  try {
    pixiv = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'linked-watch-pixiv'").get()!.id)
    fanbox = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'linked-watch-fanbox'").get()!.id)
  } finally {
    db.close()
  }

  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/artists/' + pixiv)
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    const session = await (await page.request.get(url + '/api/v1/session')).json() as { csrf: string }
    const linked = await page.request.post(url + '/api/v1/artists/' + pixiv + '/accounts', {
      form: { csrf: session.csrf, action: 'link', account_id: String(fanbox) },
    })
    expect(linked.status()).toBe(200)
    await page.goto(url + '/artists/' + pixiv)

    const fanboxRow = page.locator('[data-artist-account]').filter({ hasText: 'linked-watch-fanbox' })
    await expect(fanboxRow.getByRole('button', { name: 'Watch source', exact: true })).toBeVisible()
    await fanboxRow.getByRole('button', { name: 'Watch source', exact: true }).click()
    // The action attaches to the linked account but keeps the opened page.
    await expect(page).toHaveURL(url + '/artists/' + pixiv)
    await expect(fanboxRow.getByText('Watching', { exact: true })).toBeVisible()
    await expect(fanboxRow.getByRole('button', { name: 'Watch source', exact: true })).toHaveCount(0)
    await expect(page.locator('[data-watch-suggestion="' + fanbox + '"]')).toHaveCount(0)

    const check = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
    try {
      const row = check.prepare("SELECT author_id, name FROM watched_sources WHERE url = 'https://linked-watch-fanbox.fanbox.cc/posts'").get() as
        { author_id: number; name: string } | undefined
      expect(row?.author_id).toBe(fanbox)
      expect(row?.name).toBe('Linked Watch Artist')
    } finally {
      check.close()
    }
  } finally {
    await stopServer(child)
  }
})

test('users can be searched by name, handle or id', async ({ page }) => {
  const user = (tg_id: number, label: string) => ({
    tg_id, label, role: 'guest', db_role: 'guest', archived: 0, pushed: 0, sent: 0,
    config_admin: false, last_seen: '', last_seen_at: null, import_used: 0, queue_used: 0,
    import_limit: 10, queue_limit: 5, quota_exempt: false,
  })
  await page.route('**/api/v1/users', (route) => route.fulfill({
    json: { users: [user(4242, '@night_artist'), user(7, 'Quiet Reader'), user(99, '@someone_else')] },
  }))
  await signIn(page, '/users')
  const rows = page.locator('tbody tr')
  await expect(rows).toHaveCount(3)
  const search = page.getByLabel('Search users')
  await search.fill('artist')
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).toContainText('@night_artist')
  await search.fill('4242')
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).toContainText('@night_artist')
  await search.fill('zzz')
  await expect(page.getByText('No users match this search.')).toBeVisible()
})

test('the channel editor previews template edits and copies the caption', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await signIn(page, '/channels/1/edit')
  await page.getByText('Advanced channel settings').click()
  const preview = page.locator('[data-live-caption]')
  const template = page.getByLabel(/caption template/)
  await template.fill('<b>LIVE PREVIEW</b> {{ post.id }}')
  await expect(preview.locator('.caption')).toContainText('LIVE PREVIEW', { timeout: 5000 })
  await preview.getByRole('button', { name: 'copy caption' }).click()
  await expect(preview.getByRole('button', { name: 'copied' })).toBeVisible()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain('LIVE PREVIEW')

  await template.fill('{% if %}')
  await expect(preview.getByRole('alert')).toBeVisible()
  // form switches submit their hidden true/false value
  await template.fill('')
  const silent = page.getByRole('switch', { name: 'Silent', exact: true })
  await silent.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await page.getByText('Advanced channel settings').click()
  await expect(page.getByRole('switch', { name: 'Silent', exact: true })).toHaveAttribute('aria-checked', 'true')
  await page.getByRole('switch', { name: 'Silent', exact: true }).click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
})

test('caption spoilers stay concealed until activated', async ({ page }) => {
  await signIn(page, '/channels/1/edit')
  await page.getByText('Advanced channel settings').click()
  const preview = page.locator('[data-live-caption]')
  const template = page.getByLabel(/caption template/)

  await template.fill('Before <tg-spoiler>secret plan</tg-spoiler> after')
  const spoiler = preview.locator('.caption .tg-spoiler')
  await expect(spoiler).toContainText('secret plan', { timeout: 5000 })
  // Concealed: the text is painted out of sight and out of the a11y tree.
  await expect(spoiler).toHaveAttribute('aria-label', 'Spoiler, activate to reveal')
  expect(await spoiler.evaluate((el) => getComputedStyle(el).color))
    .toMatch(/rgba\(0, 0, 0, 0\)|transparent/)

  await spoiler.click()
  await expect(spoiler).toHaveAttribute('aria-pressed', 'true')
  await expect(spoiler).not.toHaveAttribute('aria-label')
  await expect(spoiler).toContainText('secret plan')

  // The keyboard path reveals and re-conceals too.
  await spoiler.press('Enter')
  await expect(spoiler).toHaveAttribute('aria-pressed', 'false')
  await expect(spoiler).toHaveAttribute('aria-label', 'Spoiler, activate to reveal')
  await spoiler.press('Enter')
  await expect(spoiler).toHaveAttribute('aria-pressed', 'true')
})

test('a channel can enable and disable queue shuffle by artist', async ({ page }) => {
  await signIn(page, '/channels/1/edit')
  const shuffle = page.getByRole('switch', { name: 'Shuffle queue by artist' })
  await expect(shuffle).toHaveAttribute('aria-checked', 'false')
  await shuffle.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await expect(shuffle).toHaveAttribute('aria-checked', 'true')
  await shuffle.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await expect(shuffle).toHaveAttribute('aria-checked', 'false')
})

test('a channel can enable and disable adaptive pacing', async ({ page }) => {
  await signIn(page, '/channels/1/edit')
  const adaptive = page.getByRole('switch', { name: 'Adaptive pacing' })
  await expect(adaptive).toHaveAttribute('aria-checked', 'false')
  await adaptive.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await expect(adaptive).toHaveAttribute('aria-checked', 'true')
  await adaptive.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await expect(adaptive).toHaveAttribute('aria-checked', 'false')
})

test('balance queue replaces artist shuffle and auto cover saves', async ({ page }) => {
  await signIn(page, '/channels/1/edit')
  const balance = page.getByRole('switch', { name: 'Balance queue' })
  const shuffle = page.getByRole('switch', { name: 'Shuffle queue by artist' })
  const cover = page.getByRole('switch', { name: 'Auto cover' })
  await expect(balance).toHaveAttribute('aria-checked', 'false')
  await expect(cover).toHaveAttribute('aria-checked', 'false')
  await shuffle.click()
  await expect(shuffle).toHaveAttribute('aria-checked', 'true')
  await balance.click()
  await expect(shuffle).toHaveAttribute('aria-checked', 'false')
  await expect(shuffle).toHaveAttribute('aria-disabled', 'true')
  await expect(page.getByText('Balance queue replaces artist shuffle on this channel.')).toBeVisible()
  await cover.click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
  await page.reload()
  await expect(balance).toHaveAttribute('aria-checked', 'true')
  await expect(cover).toHaveAttribute('aria-checked', 'true')
  await expect(shuffle).toHaveAttribute('aria-checked', 'false')
  await expect(shuffle).toHaveAttribute('aria-disabled', 'true')

  await page.goto(base + '/channels/1/queue')
  await expect(page.getByText('Balance queue')).toBeVisible()
  await expect(page.getByText('Auto cover')).toBeVisible()

  await page.goto(base + '/channels/1/edit')
  await page.getByRole('switch', { name: 'Balance queue' }).click()
  await page.getByRole('switch', { name: 'Auto cover' }).click()
  await page.getByRole('button', { name: 'Save channel' }).click()
  await expect(page.locator('.admin-notice')).toContainText('saved')
})

test('a channel with missing queued media still opens its editor and previews template changes', async ({ page }) => {
  const post = await browserPost('Unavailable preview artwork', [17])
  cli('channel', 'add', 'preview-missing', '@preview_missing_test', '--no-verify')
  cli('queue', 'add', String(post), '--channel', 'preview-missing')
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  let channel: number
  let hash: string
  try {
    channel = Number(db.prepare("SELECT id FROM channels WHERE alias = 'preview-missing'").get()!.id)
    hash = String(db.prepare('SELECT blob_hash FROM media WHERE post_id = ?').get(post)!.blob_hash)
  } finally {
    db.close()
  }
  const path = join(directory, 'archive', 'blobs', hash.slice(0, 2), hash + '.png')
  const artwork = await readFile(path)
  await rm(path)
  try {
    await signIn(page, '/channels/' + channel + '/edit')
    await expect(page.getByRole('button', { name: 'Save channel' })).toBeVisible()
    const preview = page.locator('[data-live-caption]')
    await expect(preview.getByText('sample post (no eligible queued post for this preview)')).toBeVisible()
    await page.getByText('Advanced channel settings').click()
    await page.getByLabel(/caption template/).fill('<b>STILL EDITABLE</b>')
    await expect(preview.locator('.caption')).toContainText('STILL EDITABLE')
  } finally {
    await writeFile(path, artwork)
  }
})

test('a channel can be removed from its confirmation page', async ({ page }) => {
  cli('channel', 'add', 'delete-me', '@delete_me_channel', '--no-verify')
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  let id = 0
  try {
    id = Number(db.prepare("SELECT id FROM channels WHERE alias = 'delete-me'").get()?.id)
  } finally {
    db.close()
  }
  await signIn(page, '/channels/' + id + '/delete')
  await expect(page.getByRole('heading', { name: /Remove channel delete-me/ })).toBeVisible()
  // A refresh is a real server navigation to the delete screen, not the SPA route.
  await page.reload()
  await expect(page.getByRole('heading', { name: /Remove channel delete-me/ })).toBeVisible()
  await expect(page.getByText(/cancel/i)).toBeVisible()
  await page.getByRole('button', { name: 'Remove channel' }).click()
  await expect(page).toHaveURL(base + '/channels')
  await expect(page.getByRole('link', { name: 'delete-me' })).toHaveCount(0)
})

test('the queue has a top-level screen in the desktop nav', async ({ page }) => {
  await signIn(page, '/queue')
  // The queue entry lights up both on the picker and inside a channel queue.
  await expect(page.locator('.desktop-nav').getByRole('link', { name: 'queue' }))
    .toHaveAttribute('data-nav-active', 'true')
  await expect(page.locator('h1')).toContainText('Queue')
  // One channel in this archive goes straight to its queue; with several
  // channels the picker leads with each channel's backlog.
  await expect(page.locator('body')).toContainText(/Queue|queued/)
})

test('active jobs on the jobs screen update in place from mount', async ({ page }) => {
  const base = {
    id: 987001, kind: 'import_queue', kind_label: 'Import', message: null, payload: 'folder',
    progress: 2, total: 9, percent: 22, age: '2s ago', created: 'just now',
    created_at: new Date().toISOString(), started_at: new Date().toISOString(), finished_at: null,
    elapsed_secs: 2, post_id: null, watch_id: null, related: undefined,
    active: true, retryable: false, track: true,
  }
  const running = { ...base, state: 'running' }
  const done = {
    ...base, state: 'done', message: '9 posts', progress: 9, percent: 100,
    finished_at: new Date().toISOString(), active: false,
  }
  let statusPolls = 0
  let listLoads = 0
  // The first list response carries a running job; after the follow loop
  // reports completion the refreshed list carries the finished one.
  await page.route(/\/api\/v1\/jobs\?/, (route) => {
    listLoads += 1
    const job = listLoads >= 2 ? done : running
    return route.fulfill({
      status: 200, contentType: 'application/json',
      body: JSON.stringify({ jobs: [job], parallel: 2, waiting: 0, next_cursor: null }),
    })
  })
  await page.route(/\/api\/v1\/jobs\/987001\/status$/, (route) => {
    statusPolls += 1
    return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(statusPolls >= 2 ? done : running) })
  })

  await signIn(page, '/jobs')
  const row = page.locator('[data-job="987001"]')
  await expect(row).toHaveAttribute('data-state', 'running')
  // The mount-time follow polls the job; the row flips in place, no reload.
  await expect(row).toHaveAttribute('data-state', 'done', { timeout: 15_000 })
  expect(statusPolls).toBeGreaterThanOrEqual(2)
})

test('preview slots show the outgoing artwork', async ({ page }) => {
  const id = await browserPost('Preview thumbs', [19])
  cli('channel', 'add', 'preview-thumbs', '@preview_thumbs_test', '--no-verify')
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  let channel = 0
  try {
    channel = Number(db.prepare("SELECT id FROM channels WHERE alias = 'preview-thumbs'").get()?.id)
  } finally {
    db.close()
  }
  cli('queue', 'add', String(id), '--channel', 'preview-thumbs')
  await signIn(page, '/channels/' + channel + '/preview')
  await expect(page.locator('.slot .preview-media img').first()).toBeVisible()
  await expect(page.locator('.slot .preview-media img').first()).toHaveAttribute('src', /\/thumb\//)
})

test('the admin works at a nested URL prefix', async ({ page }) => {
  const prefix = '/tools/archive'
  const { child, url } = await startServer(prefix)
  try {
    const documents = countDocuments(page)
    const paths = new Set<string>()
    page.on('request', (request) => paths.add(new URL(request.url()).pathname))
    const grid = url + '/posts?source=local'
    await page.goto(grid)
    await expect(page).toHaveURL(url + '/login?next=%2Fposts%3Fsource%3Dlocal')
    await expect(page.locator('link[rel="stylesheet"]').first()).toHaveAttribute('href', new RegExp('^' + prefix + '/admin-assets/'))
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    await expect(page).toHaveURL(grid)

    const thumbnail = page.locator('.card.post img').first()
    await expect(thumbnail).toHaveAttribute('src', new RegExp('^' + prefix + '/thumb/'))
    await expect.poll(() => thumbnail.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0)
    const link = page.getByRole('link', { name: /Open post/ }).first()
    const href = await link.getAttribute('href')
    expect(href).toMatch(new RegExp('^' + prefix + '/posts/'))
    await link.click()
    await expect(page).toHaveURL(new URL(href!, url).href)
    const fullSize = page.locator('.media-grid img').first()
    await expect(fullSize).toHaveAttribute('src', new RegExp('^' + prefix + '/media/'))
    await expect.poll(() => fullSize.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0)
    await page.goBack()
    await expect(page).toHaveURL(grid)

    await page.getByRole('button', { name: 'Sign out' }).click()
    await expect(page.getByLabel('Token')).toBeVisible()
    await expect(page.getByLabel('Token')).toHaveAttribute('autocomplete', 'current-password')
    await expect(page).toHaveURL(url + '/login?next=%2Fposts%3Fsource%3Dlocal')
    expect((await page.request.get(url + '/api/v1/session')).status()).toBe(401)
    expect(documents()).toBe(1)
    expect([...paths].filter((path) => !path.startsWith(prefix + '/'))).toEqual([])
  } finally {
    await stopServer(child)
  }
})

async function openWatchArtist(page: Page, title: string) {
  const id = await browserPostWithSource(title, {
    artist: 'Watch Artist', artist_id: 'watch-artist', artist_url: 'https://example.com/watch-artist',
  })
  await signIn(page, '/posts/' + id)
  await page.getByRole('link', { name: 'Artist archive', exact: true }).click()
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    return Number(db.prepare("SELECT id FROM authors WHERE source_id = 'watch-artist'").get()!.id)
  } finally {
    db.close()
  }
}

test('an artist page adds a FANBOX source that checks automatically and shows its last run', async ({ page }) => {
  await openWatchArtist(page, 'FANBOX watch artwork')
  const watchName = 'Paper Bird FANBOX'
  const name = page.getByRole('textbox', { name: 'Name', exact: true })
  const url = page.getByRole('textbox', { name: 'Feed URL' })
  const limit = page.getByRole('spinbutton', { name: 'First check limit' })
  const add = page.getByRole('button', { name: 'Add source' })
  await expect(limit).toHaveAttribute('max', '3000')
  await expect(limit).toHaveValue('10')
  await name.fill(watchName)
  await url.fill('https://www.fanbox.cc/@paper-bird/')
  await add.click()
  const watch = page.locator('[data-watch]').filter({ hasText: watchName })
  await expect(watch.locator('.badge.source')).toHaveText('FANBOX')
  await expect(watch.getByRole('link')).toHaveAttribute('href', 'https://paper-bird.fanbox.cc/posts')
  // The scheduler picks up the new feed within one 15 s pass, and the row
  // refreshes on the panel's active-job poll; give both time to land.
  await expect(watch.locator('time').first()).toHaveAttribute('datetime', /^\d{4}-\d{2}-\d{2}T/, { timeout: 40000 })
  await expect(watch.getByText('0 added · 0 skipped (already archived) · 0 failed · 0 pending')).toBeVisible()
  await expect(watch.getByRole('button', { name: 'Check now' })).toBeEnabled()
  await name.fill('Same FANBOX feed')
  await url.fill('https://paper-bird.fanbox.cc/posts')
  await add.click()
  await expect(page.getByText('This feed is already watched')).toBeVisible()
  await expect(watch).toHaveCount(1)
})

test('an artist page shares a Pawchive post link as a watch for its creator', async ({ page }) => {
  await openWatchArtist(page, 'Pawchive watch artwork')
  const watchName = 'Pawchive Creator'
  const name = page.getByRole('textbox', { name: 'Name', exact: true })
  const url = page.getByRole('textbox', { name: 'Feed URL' })
  const add = page.getByRole('button', { name: 'Add source' })
  await expect(page.getByText('Pawchive creator pages', { exact: false })).toBeVisible()
  await name.fill(watchName)
  await url.fill('https://pawchive.pw/patreon/user/2339026/post/176707628')
  await add.click()
  const watch = page.locator('[data-watch]').filter({ hasText: watchName })
  await expect(watch.locator('.badge.source')).toHaveText('Pawchive')
  await expect(watch.getByRole('link')).toHaveAttribute('href', 'https://pawchive.pw/patreon/user/2339026')
  await name.fill('Same Pawchive creator')
  await url.fill('https://pawchive.pw/patreon/user/2339026')
  await add.click()
  await expect(page.getByText('This feed is already watched')).toBeVisible()
  await expect(watch).toHaveCount(1)
})

test('watched sources label every provider with its own colour', async ({ page }) => {
  await openWatchArtist(page, 'Colour watch artwork')
  const name = page.getByRole('textbox', { name: 'Name', exact: true })
  const url = page.getByRole('textbox', { name: 'Feed URL' })
  const add = page.getByRole('button', { name: 'Add source' })
  const sources = [
    ['Colour check X', 'https://x.com/colour_check'],
    ['Colour check Bluesky', 'https://bsky.app/profile/colour-check.bsky.social/media'],
  ]
  for (const [watchName, feedUrl] of sources) {
    await name.fill(watchName)
    await url.fill(feedUrl)
    await add.click()
    // The form remounts after each save; the row is the reliable sync point
    // (the 'Watch added' notice can still be the previous add's).
    await expect(page.locator('[data-watch]').filter({ hasText: watchName })).toBeVisible()
  }
  const chip = (watchName: string) => page.locator('[data-watch]').filter({ hasText: watchName }).locator('.badge.source')
  await expect(chip('Colour check X')).toHaveText('X')
  await expect(chip('Colour check Bluesky')).toHaveText('Bluesky')
  const colours = await Promise.all(['Colour check X', 'Colour check Bluesky'].map(async (watchName) =>
    chip(watchName).evaluate((node) => getComputedStyle(node).color)))
  expect(colours[0]).not.toBe(colours[1])
})

test('the artists index searches accounts and shows watched-source state', async ({ page }) => {
  await signIn(page, '/artists')
  const row = page.locator('[data-artist-row]').filter({ hasText: 'Watch Artist' })
  await expect(row).toBeVisible()
  await expect(row).toContainText('Local')
  await expect(row).toContainText('saved post')
  await expect(row.locator('.badge.green')).toHaveText('Watching')
  await expect(page.getByText('Sources without an artist')).toHaveCount(0)

  const search = page.getByRole('searchbox', { name: 'Search artists' })
  await search.fill('Watch Artist')
  await page.getByRole('button', { name: 'Search', exact: true }).click()
  await expect(page).toHaveURL(base + '/artists?q=Watch+Artist')
  await expect(page.locator('[data-artist-row]')).toHaveCount(1)
  await page.getByRole('link', { name: 'Clear', exact: true }).click()
  await expect(page).toHaveURL(base + '/artists')
  // Clear returns to the unfiltered first page. 'Some Artist' is not asserted
  // here: that fixture never carried an account id, so it is deliberately not
  // an identified artist and stays out of the index.
  await expect(page.locator('[data-artist-row]').filter({ hasText: 'Watch Artist' })).toBeVisible()
})

test('the artists index creates a manual artist and adds a source without a name', async ({ page }) => {
  await signIn(page, '/artists')
  const name = 'Manual Paper Bird'
  await page.getByRole('button', { name: 'Create artist', exact: true }).click()
  await page.getByRole('textbox', { name: 'Artist name' }).fill(name)
  await page.getByRole('button', { name: 'Create artist', exact: true }).click()
  await expect(page).toHaveURL(/\/artists\/\d+$/)
  await expect(page.getByRole('heading', { name, exact: true })).toBeVisible()
  const heading = page.locator('.artist-archive-heading')
  await expect(heading.getByText('Created in this archive; no upstream profile.')).toBeVisible()
  // The profile link moved into the accounts panel; a manual artist has none.
  await expect(page.getByRole('link', { name: 'Open artist profile ↗' })).toHaveCount(0)

  const feed = 'https://x.com/manual_paper_bird/media'
  await page.getByRole('textbox', { name: 'Feed URL' }).fill(feed)
  await page.getByRole('button', { name: 'Add source', exact: true }).click()
  const watch = page.locator('[data-watch]').filter({ hasText: feed })
  await expect(watch).toBeVisible()
  await expect(watch.locator('.badge.source')).toHaveText('X')

  await page.goto(base + '/artists')
  const row = page.locator('[data-artist-row]').filter({ hasText: name })
  await expect(row).toBeVisible()
  await expect(row.locator('.badge.source')).toHaveText('Manual')
  await expect(row).toContainText('Created in this archive')
})

test('a source without an artist is attached from the artists index', async ({ page }) => {
  await signIn(page, '/artists')
  const session = await (await page.request.get(base + '/api/v1/session')).json() as { csrf: string }
  const created = await page.request.post(base + '/api/v1/watches', {
    form: { name: 'Loose feed', url: 'https://x.com/loose_artist', csrf: session.csrf },
  })
  expect(created.status()).toBe(200)
  await page.reload()

  const panel = page.locator('.artist-unassigned')
  await expect(panel).toBeVisible()
  const row = panel.locator('[data-watch]').filter({ hasText: 'Loose feed' })
  await expect(row.locator('.badge.source')).toHaveText('X')
  await row.getByRole('button', { name: 'Attach', exact: true }).click()
  await page.getByRole('searchbox', { name: 'Search artists to attach' }).fill('Watch Artist')
  await row.getByRole('button', { name: 'Search', exact: true }).click()
  const match = page.locator('[data-artist-attach-match]').filter({ hasText: 'Watch Artist' })
  await expect(match).toHaveCount(1)
  await match.getByRole('button', { name: 'Attach', exact: true }).click()

  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    const artistId = Number(db.prepare("SELECT id FROM authors WHERE source_id = 'watch-artist'").get()!.id)
    await expect(page).toHaveURL(new RegExp('/artists/' + artistId + '($|\\?)'))
  } finally {
    db.close()
  }
  await expect(page.locator('[data-watch]').filter({ hasText: 'Loose feed' })).toBeVisible()
  await page.goto(base + '/artists')
  await expect(page.locator('.artist-unassigned').locator('[data-watch]').filter({ hasText: 'Loose feed' })).toHaveCount(0)
})

test('artist page actions pause, check, detach, and remove sources', async ({ page }) => {
  await openWatchArtist(page, 'Watch actions artwork')
  const addFeed = async (feedName: string, feedUrl: string) => {
    await page.getByRole('textbox', { name: 'Name', exact: true }).fill(feedName)
    await page.getByRole('textbox', { name: 'Feed URL' }).fill(feedUrl)
    await page.getByRole('button', { name: 'Add source' }).click()
    // The add form remounts to clear itself after each save; wait for the row
    // so the next fill cannot race the previous request and get dropped.
    const row = page.locator('[data-watch]').filter({ hasText: feedName })
    await expect(row).toBeVisible()
    return row
  }
  const removeFeed = await addFeed('Remove me feed', 'https://x.com/remove_me_artist')
  const detachFeed = await addFeed('Detach me feed', 'https://x.com/detach_me_artist')
  await expect(removeFeed.locator('.badge.source')).toHaveText('X')

  await removeFeed.getByRole('button', { name: 'Pause', exact: true }).click()
  // Exact match: the row also shows "Pause" beside a "Detach" action, and the
  // case-insensitive substring "PauseD" would otherwise always match.
  await expect(removeFeed.getByText('Paused', { exact: true })).toBeVisible()
  await expect(removeFeed.getByRole('button', { name: 'Check now' })).toBeDisabled()
  await removeFeed.getByRole('button', { name: 'Resume', exact: true }).click()
  await expect(removeFeed.getByText('Paused', { exact: true })).toHaveCount(0)

  await detachFeed.getByRole('button', { name: 'Check now' }).click()
  await expect(page.getByText('Watch check queued')).toBeVisible()
  await expect(detachFeed.getByRole('button', { name: 'Check now' })).toBeEnabled({ timeout: 20000 })

  await page.getByRole('button', { name: 'Pause all' }).click()
  await expect(removeFeed.getByText('Paused', { exact: true })).toBeVisible()
  await expect(detachFeed.getByText('Paused', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Resume all' }).click()
  await expect(removeFeed.getByText('Paused', { exact: true })).toHaveCount(0)
  await expect(detachFeed.getByText('Paused', { exact: true })).toHaveCount(0)

  await removeFeed.getByRole('button', { name: 'Remove', exact: true }).click()
  await removeFeed.getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(removeFeed).toHaveCount(0)

  await detachFeed.getByRole('button', { name: 'Detach', exact: true }).click()
  await expect(detachFeed).toHaveCount(0)
  await page.goto(base + '/artists')
  const unassigned = page.locator('.artist-unassigned').locator('[data-watch]').filter({ hasText: 'Detach me feed' })
  await expect(unassigned).toBeVisible()
  await unassigned.getByRole('button', { name: 'Remove', exact: true }).click()
  await unassigned.getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(unassigned).toHaveCount(0)
})

test('new imports are offered with a button instead of moving the grid', async ({ page }) => {
  await signIn(page, '/posts?source=local')
  const first = page.locator('[data-post-card]').first()
  const original = await first.getAttribute('data-post-card')
  const artwork = await gallery('New import banner', [12])
  await writeFile(join(artwork, 'post.json'), JSON.stringify({
    id: 'New import banner',
    title: 'New import banner',
    description: 'Fresh arrival',
  }))
  cli('import', artwork)

  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  const banner = page.locator('.new-posts')
  await expect(banner).toContainText('1 new post matches this view')
  await expect(first).toHaveAttribute('data-post-card', original!)

  await banner.getByRole('button', { name: 'Show new posts' }).click()
  await expect(page.locator('[data-post-card]').first()).toContainText('New import banner')
  await expect(page.locator('.new-posts')).toHaveCount(0)
})

test('queue on page 3 and return from a post in the same browser document', async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 520 })
  const documents = countDocuments(page)
  const path = '/posts?page=3&per_page=24&source=local'
  await signIn(page, path)
  await expect(page.locator('#bulk')).toHaveAttribute('data-grid-page', '3')
  const card = page.locator('.card.post').last()
  await card.locator('label.post-pick-area').click()
  await page.getByLabel('Channel').selectOption('1')
  await page.getByRole('button', { name: 'Add to queue', exact: true }).click()
  const queue = card.getByRole('link', { name: /queued · art/i })
  await expect(queue).toHaveAttribute('href', '/channels/1/queue')
  await expect(card).not.toHaveClass(/pushed/)
  await expect(page).toHaveURL(base + path)
  const post = card.getByRole('link', { name: /Open post/ })
  await post.scrollIntoViewIfNeeded()
  const savedScroll = await page.evaluate(() => scrollY)
  expect(savedScroll).toBeGreaterThan(0)
  await post.click()
  await expect(page.getByRole('heading', { name: 'Add to queue' })).toBeVisible()
  await page.getByRole('link', { name: '← Posts' }).click()
  await expect(page).toHaveURL(base + path)
  await expect(page.locator('#bulk')).toHaveAttribute('data-grid-page', '3')
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(savedScroll)
  await queue.click()
  await expect(page).toHaveURL(base + '/channels/1/queue')
  expect(documents()).toBe(1)
})

test('settings groups its sections and jumps between them', async ({ page }) => {
  await signIn(page, '/settings')
  const nav = page.getByRole('navigation', { name: 'Settings sections' })
  await expect(nav.getByRole('link')).toHaveCount(7)
  await expect(nav.getByRole('link', { name: 'Defaults' })).toBeVisible()
  await expect(nav.getByRole('link', { name: 'Configuration' })).toBeVisible()
  await expect(nav.getByRole('link', { name: 'Approval model' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Defaults', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'This browser', exact: true })).toBeVisible()
  await nav.getByRole('link', { name: 'Approval model' }).click()
  await expect(page).toHaveURL(/#approval-model$/)
  await expect(page.getByRole('heading', { name: 'Approval model', exact: true })).toBeInViewport()
  await nav.getByRole('link', { name: 'Storage usage' }).click()
  await expect(page).toHaveURL(/#storage$/)
  await expect(page.getByRole('heading', { name: 'Storage usage' })).toBeInViewport()
  await expect(page.getByRole('heading', { name: 'Maintenance', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Reclaim mirrored media', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Undo-history cleanup', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Rejected post media', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Duplicate review index', exact: true })).toBeVisible()
  for (const card of ['Build', 'Scheduler', 'Telegram', 'Access', 'Storage', 'Instance']) {
    await expect(page.getByRole('heading', { name: card, exact: true })).toBeVisible()
  }
  await nav.getByRole('link', { name: 'System' }).click()
  await expect(page).toHaveURL(/#system$/)
  await expect(page.getByRole('heading', { name: 'System', exact: true })).toBeInViewport()
})

test('owner retrains the approval model and handles promoted, unchanged, fallback and error responses', async ({ page }) => {
  const learnedModel = approvalModelFixture()
  const learnedStatus = modelStatusFixture({
    active_source: 'learned',
    active_model: learnedModel,
    current_labeled_approved: 48,
    current_labeled_rejected: 48,
    latest_attempt: {
      id: 2, attempted_at: '2026-06-01T10:00:00Z', status: 'promoted', decision: 'promoted',
      version: 'approval-v1-20260601', fallback_reason: null, labeled_approved: 48, labeled_rejected: 48,
    },
  })
  const initialStatus = modelStatusFixture({
    current_labeled_approved: 12,
    current_labeled_rejected: 8,
    training_ready: false,
    ready_reason: 'not_enough_labeled_posts',
    latest_attempt: {
      id: 1, attempted_at: '2026-05-31T09:30:00Z', status: 'insufficient_history', decision: 'insufficient_history',
      fallback_reason: 'not_enough_labeled_posts', labeled_approved: 12, labeled_rejected: 8,
    },
  })
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })
  const retrainBodies: URLSearchParams[] = []
  const replies: { wait?: boolean; status?: number; json: unknown }[] = []
  await page.route('**/api/v1/approval/model', (route) => route.fulfill({ json: initialStatus }))
  await page.route('**/api/v1/approval/retrain', async (route) => {
    retrainBodies.push(new URLSearchParams(route.request().postData() ?? ''))
    const reply = replies.shift()
    if (!reply) return route.fulfill({ status: 500, json: { error: 'No scripted response' } })
    if (reply.wait) await firstGate
    return route.fulfill({ status: reply.status ?? 200, json: reply.json })
  })

  await signIn(page, '/settings')
  const section = page.locator('#approval-model')
  await expect(section.getByRole('heading', { name: 'Approval model', exact: true })).toBeVisible()
  await expect(section.locator('[data-approval-active-source]')).toHaveText('Heuristic fallback')
  await expect(section).toContainText('20 labeled posts')
  await expect(section).toContainText('12 approved · 8 rejected')
  await expect(section).toContainText('Minimum 60 labeled posts with at least 10 approved and 10 rejected')
  await expect(section).toContainText('Validation holdout: 20%')
  await expect(section).toContainText('Not ready to train')
  await expect(section.locator('.approval-model-facts')).toContainText('Needs at least 60 labeled posts.')
  const attempt = section.locator('[data-approval-attempt]')
  await expect(attempt).toHaveAttribute('data-approval-attempt', 'insufficient_history')
  await expect(attempt).toContainText('Not enough history')
  await expect(attempt).toContainText('Insufficient review history')
  await expect(attempt.locator('.approval-fallback')).toContainText('Needs at least 60 labeled posts.')
  await expect(attempt.locator('[data-fallback-reason]')).toHaveAttribute('data-fallback-reason', 'not_enough_labeled_posts')
  const button = () => section.locator('.approval-retrain button[type=submit]')
  await expect(button()).toBeEnabled()

  replies.push({
    wait: true,
    json: {
      message: 'Approval model retrained and promoted.', location: '/settings', job_ids: [],
      changed: true, status: 'promoted', model: learnedStatus,
    },
  })
  await button().click()
  await expect(button()).toBeDisabled()
  await expect(button()).toHaveText('Retraining…')
  releaseFirst()
  const feedback = section.locator('[data-approval-feedback]')
  await expect(feedback).toHaveAttribute('data-approval-feedback', 'success')
  await expect(feedback).toContainText('Approval model retrained and promoted.')
  await expect(button()).toBeEnabled()
  await expect(button()).toHaveText('Retrain approval model')
  await expect(section.locator('[data-approval-active-source]')).toHaveText('Learned model approval-v1-20260601')
  await expect(section.locator('.approval-model-facts')).toContainText('96 labeled posts · 48 approved · 48 rejected')
  const modelCard = section.locator('.approval-model-card').first()
  await expect(modelCard).toContainText('approval-v1-20260601')
  await expect(modelCard).toContainText('Training split: 40 approved · 40 rejected')
  await expect(modelCard).toContainText('Validation split: 8 approved · 8 rejected')
  const metricRows = section.locator('.approval-metrics tbody tr')
  await expect(metricRows).toHaveCount(3)
  await expect(metricRows.nth(0)).toContainText('Log loss')
  await expect(metricRows.nth(0)).toContainText('0.3210')
  await expect(metricRows.nth(0)).toContainText('0.5500')
  await expect(metricRows.nth(1)).toContainText('AUC')
  await expect(metricRows.nth(1)).toContainText('0.8400')
  await expect(metricRows.nth(1)).toContainText('0.7000')
  await expect(metricRows.nth(2)).toContainText('Brier score')
  await expect(metricRows.nth(2)).toContainText('0.2100')
  await expect(metricRows.nth(2)).toContainText('0.2400')
  await expect(section.locator('[data-approval-attempt]')).toHaveAttribute('data-approval-attempt', 'promoted')
  await expect(section.locator('[data-approval-attempt]')).toContainText('Promoted learned model')
  expect(retrainBodies).toHaveLength(1)
  expect([...retrainBodies[0].keys()]).toEqual(['csrf'])
  expect(retrainBodies[0].get('csrf')).toBeTruthy()

  replies.push({
    json: {
      message: 'No new review labels; model unchanged.', location: '/settings', job_ids: [],
      changed: false, status: 'unchanged', model: learnedStatus,
    },
  })
  await button().click()
  await expect(feedback).toHaveAttribute('data-approval-feedback', 'info')
  await expect(feedback).toContainText('No new review labels; model unchanged.')
  await expect(section.locator('[data-approval-active-source]')).toHaveText('Learned model approval-v1-20260601')

  const fallbackStatus = modelStatusFixture({
    active_source: 'heuristic',
    active_model: null,
    current_labeled_approved: 60,
    current_labeled_rejected: 60,
    latest_attempt: {
      id: 3, attempted_at: '2026-06-02T10:00:00Z', status: 'fallback', decision: 'rejected',
      fallback_reason: 'worse_log_loss',
      labeled_approved: 60, labeled_rejected: 60,
    },
  })
  replies.push({
    json: {
      message: 'Candidate rejected; heuristic fallback retained.', location: '/settings', job_ids: [],
      changed: false, status: 'rejected', model: fallbackStatus,
    },
  })
  await button().click()
  await expect(feedback).toHaveAttribute('data-approval-feedback', 'warning')
  await expect(feedback).toContainText('Candidate rejected; heuristic fallback retained.')
  await expect(section.locator('[data-approval-active-source]')).toHaveText('Heuristic fallback')
  await expect(section.locator('.approval-fallback'))
    .toContainText('Candidate holdout log loss was not lower than the heuristic baseline.')
  await expect(modelCard).toContainText('No learned model is active yet; approval estimates use the heuristic fallback.')

  replies.push({ status: 503, json: { error: 'Approval retraining is temporarily unavailable.' } })
  await button().click()
  await expect(feedback).toHaveAttribute('data-approval-feedback', 'error')
  await expect(feedback).toContainText('Approval retraining is temporarily unavailable.')
  await expect(feedback).toHaveAttribute('role', 'alert')
  await expect(button()).toBeEnabled()
  expect(retrainBodies).toHaveLength(4)
})

test('settings edits config.toml for the owner and shows the restart notice', async ({ page }) => {
  const configPath = join(directory, 'archive', 'config.toml')
  const original = await readFile(configPath, 'utf8')
  try {
    await signIn(page, '/settings')
    const nav = page.getByRole('navigation', { name: 'Settings sections' })
    await nav.getByRole('link', { name: 'Configuration' }).click()
    const panel = page.locator('#configuration')
    await expect(panel.getByRole('heading', { name: 'Configuration', exact: true })).toBeVisible()
    await expect(panel).toContainText('Saved changes apply after restarting nujijushi')

    await panel.locator('summary').filter({ hasText: 'Tag suggestions' }).click()
    const toggle = panel.getByRole('switch', { name: 'Enable tag suggestions' })
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await toggle.click()

    await panel.locator('summary').filter({ hasText: 'Telegram' }).first().click()
    const botToken = panel.getByLabel('Bot token')
    await expect(botToken).toHaveAttribute('type', 'password')
    await expect(botToken).toHaveValue('')

    await panel.getByRole('button', { name: 'Save configuration' }).click()
    await expect(panel.getByRole('status')).toContainText('Restart nujijushi')
    const saved = await readFile(configPath, 'utf8')
    expect(saved).toMatch(/\[tag_suggestions\][\s\S]*enabled = true/)

    await page.reload()
    await page.locator('#configuration summary').filter({ hasText: 'Tag suggestions' }).click()
    await expect(page.getByRole('switch', { name: 'Enable tag suggestions' }))
      .toHaveAttribute('aria-checked', 'true')
  } finally {
    await writeFile(configPath, original)
  }
})

test('settings can reindex visual duplicate checks', async ({ page }) => {
  const requests: URLSearchParams[] = []
  page.on('request', (request) => {
    if (request.method() === 'POST' && request.url().endsWith('/api/v1/duplicates/reindex')) {
      requests.push(new URLSearchParams(request.postData() ?? ''))
    }
  })

  await signIn(page, '/settings')
  const section = page.locator('.settings-subsection')
    .filter({ has: page.getByRole('heading', { name: 'Duplicate review index' }) })
  await section.getByLabel('About the duplicate review index').click()
  await expect(section.getByRole('note')).toContainText('pHash')
  await page.keyboard.press('Escape')
  await section.getByRole('button', { name: 'Reindex visual checks' }).click()
  await expect(page.locator('.admin-notice')).toContainText('Visual checks queued for reindexing')
  await expect.poll(() => requests.length).toBe(1)
  expect(requests[0].get('csrf')).toBeTruthy()
})

test('post grid density is a per-browser setting', async ({ page }) => {
  for (let index = 1; index <= 5; index += 1) await browserPost('Grid density ' + index, [19])
  await signIn(page, '/settings')
  const density = page.getByRole('combobox', { name: 'Post grid density' })
  await density.selectOption('large')
  await page.reload()
  await expect(density).toHaveValue('large')
  await expect(page.locator('html')).toHaveAttribute('data-post-grid', 'large')

  await page.goto(base + '/posts?search=Grid+density')
  await expect(page.locator('[data-post-card]')).toHaveCount(5)
  await expect.poll(() => page.locator('.grid').evaluate((grid) =>
    getComputedStyle(grid).gridTemplateColumns.split(' ').length)).toBe(3)

  await page.goto(base + '/settings')
  await page.getByRole('combobox', { name: 'Post grid density' }).selectOption('compact')
  await page.goto(base + '/posts?search=Grid+density')
  await expect.poll(() => page.locator('.grid').evaluate((grid) =>
    getComputedStyle(grid).gridTemplateColumns.split(' ').length)).toBe(5)
})

test('settings keeps numeric fields compact and centers the shared switch thumb', async ({ page }) => {
  await signIn(page, '/settings')
  const numbers = page.getByRole('spinbutton')
  await expect(numbers).toHaveCount(2)
  async function checkWidths() {
    for (const field of await numbers.all()) {
      await expect(field).toBeVisible()
      expect((await field.boundingBox())!.width).toBeLessThan(150)
    }
  }
  await checkWidths()
  await page.setViewportSize({ width: 360, height: 800 })
  await checkWidths()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360)

  const toggle = page.getByRole('switch', { name: 'Use thumbnails for media previews' })
  async function alignmentError(on: boolean) {
    return toggle.evaluate((button, on) => {
      const track = button.querySelector('.squish-switch__track')!.getBoundingClientRect()
      const thumb = button.querySelector('.squish-switch__thumb')!.getBoundingClientRect()
      const top = thumb.top - track.top
      const side = on ? track.right - thumb.right : thumb.left - track.left
      return Math.max(Math.abs(top - (track.bottom - thumb.bottom)), Math.abs(top - side))
    }, on)
  }
  await expect(toggle).not.toBeChecked()
  await expect.poll(() => alignmentError(false)).toBeLessThan(.6)
  await toggle.press('Space')
  await expect(toggle).toBeChecked()
  await expect.poll(() => alignmentError(true)).toBeLessThan(.6)
})

test('settings separates filesystem space from local archive usage and can refresh', async ({ page }) => {
  const mib = 1024 ** 2
  const gib = 1024 ** 3
  const usage: StorageUsage = {
    filesystem: { state: 'available', scope: 'archive_home', total_bytes: 200 * gib, used_bytes: 120 * gib,
      available_bytes: 75 * gib, used_percent: 60 },
    app: { state: 'available', scope: 'app_managed', total_bytes: 2 * gib, blobs_bytes: 1.5 * gib,
      thumbs_bytes: 128 * mib, database_bytes: 256 * mib, staging_bytes: 128 * mib },
  }
  let requests = 0
  await page.route('**/api/v1/settings/storage', (route) => {
    requests++
    if (requests === 1) return route.fulfill({ json: usage })
    if (requests === 2) return route.fulfill({ status: 503 })
    return route.fulfill({ json: { ...usage, filesystem: { state: 'unavailable', scope: 'archive_home' } } })
  })
  await signIn(page, '/settings')
  const section = page.getByRole('region', { name: 'Storage usage' })
  const refresh = section.getByRole('button', { name: 'Refresh storage usage' })
  await expect(section.getByText('75 GiB')).toBeVisible()
  await expect(section.getByText('120 GiB')).toBeVisible()
  await expect(section.getByText('200 GiB')).toBeVisible()
  await expect(section.getByText('2 GiB', { exact: true })).toBeVisible()
  await expect(section.getByText('60% used')).toBeVisible()
  await expect(section.getByRole('meter', { name: 'Filesystem space used' })).toHaveJSProperty('value', 60)
  await expect(section.getByText('Database')).toBeVisible()

  await refresh.click()
  await expect(section.getByRole('status')).toContainText('Showing the previous reading')
  await expect(section.getByText('75 GiB')).toBeVisible()
  await refresh.click()
  await expect(section.getByText('Filesystem capacity is unavailable.')).toBeVisible()
  await expect(section.getByText('2 GiB', { exact: true })).toBeVisible()
  await expect(section.getByRole('meter')).toHaveCount(0)
})

test('manual mirror uploads moved from the dashboard to Settings', async ({ page }) => {
  await page.route('**/api/v1/dashboard', async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...await response.json(), storage: [
      { name: 'local', location: 'Fixture mirror', done: 2, pending: 1, failed: 0, blocked: 0 },
    ] } })
  })
  await page.route('**/api/v1/settings', (route) => route.fulfill({ json: settingsFixture({ storage_sinks: ['local'] }) }))
  await page.route('**/api/v1/storage/drain', (route) => {
    const values = new URLSearchParams(route.request().postData() ?? '')
    expect(values.get('back')).toBe('/settings')
    expect(values.get('csrf')).toBeTruthy()
    return route.fulfill({ json: { location: '/settings', message: 'Upload queued', job_ids: [] } })
  })
  await signIn(page, '/')
  await expect(page.getByRole('heading', { name: /^Jobs/ })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Storage mirrors' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /upload pending/i })).toHaveCount(0)

  await page.getByRole('link', { name: 'settings', exact: true }).click()
  const upload = page.getByRole('button', { name: 'Upload pending mirrors' })
  await expect(upload).toBeVisible()
  await expect(page.getByRole('link', { name: /View storage jobs/ })).toHaveAttribute('href', '/jobs?kind=storage_drain')
  await upload.click()
  await expect(page.getByRole('status').filter({ hasText: 'Upload queued' })).toBeVisible()
  await expect(page).toHaveURL(base + '/settings')
})

test('reclaim mirrored media previews at zero days, confirms, and follows a separate job', async ({ page }) => {
  const settings = settingsFixture({
    storage_sinks: ['s3', 'local'], storage_restorable_sinks: ['s3', 'local'],
  })
  const preview = {
    confirmation: { cutoff: '2026-01-01T00:00:00Z', limit: 500, revision: 'a'.repeat(64) },
    report: { posts: 2, files: 3, bytes: 12 * 1024 * 1024, retries: 1, kept_mirroring: 4, kept_shared: 2, failed: 0 },
    restorable_sinks: ['s3', 'local'],
  }
  const running = browserJob(8100, {
    kind: 'storage_prune', kind_label: 'reclaim mirrored media', progress: 1, total: 2, percent: 50,
  })
  const done = browserJob(8100, {
    kind: 'storage_prune', kind_label: 'reclaim mirrored media', state: 'done', active: false,
    message: '2 posts · 3 files · 12 MiB reclaimed', progress: 2, total: 2, percent: 100,
  })
  let posted: URLSearchParams | undefined
  let previewDays: string | null = null
  let jobState = running
  let cleanupPosts = 0
  page.on('request', (request) => {
    if (request.method() === 'POST' && request.url().endsWith('/api/v1/storage/cleanup')) cleanupPosts += 1
  })
  await page.route('**/api/v1/settings', (route) => route.fulfill({ json: settings }))
  await page.route(/\/api\/v1\/storage\/prune(\?|$)/, async (route) => {
    if (route.request().method() === 'POST') {
      posted = new URLSearchParams(route.request().postData() ?? '')
      settings.prune_job = running
      await route.fulfill({
        status: 202,
        json: { location: '/settings', message: 'Reclaiming mirrored media queued', job_ids: [running.id] },
      })
      return
    }
    previewDays = new URL(route.request().url()).searchParams.get('older_than_days')
    await route.fulfill({ json: preview })
  })
  await page.route(/\/api\/v1\/jobs\/8100\/status$/, (route) => route.fulfill({ json: jobState }))

  await signIn(page, '/settings')
  const section = page.locator('.settings-subsection').filter({ has: page.getByRole('heading', { name: 'Reclaim mirrored media' }) })
  await expect(section.getByText('Automatic reclamation', { exact: true })).toBeVisible()
  await expect(section.getByText('Off', { exact: true })).toBeVisible()
  const tip = section.getByRole('note')
  await expect(tip).toBeHidden()
  await section.getByLabel('About reclaiming mirrored media').click()
  await expect(tip).toContainText('Automatic reclamation is off by default')
  await expect(tip).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(tip).toBeHidden()
  await expect(section.getByLabel('Days since latest confirmed send to reclaim')).toHaveValue('1')
  await expect(page.getByRole('button', { name: 'Preview cleanup' })).toBeVisible()

  await section.getByLabel('Days since latest confirmed send to reclaim').fill('0')
  await section.getByRole('button', { name: 'Preview reclamation' }).click()
  await expect(section.getByText(/2 eligible posts · 4 files ·/)).toBeVisible()
  expect(previewDays).toBe('0')
  await expect(section.getByText('Off', { exact: true })).toBeVisible()
  await expect(section.getByText(/4 files still mirroring · 2 files shared with posts that still need them locally/)).toBeVisible()

  await section.getByRole('button', { name: 'Reclaim local media' }).click()
  // The first press arms the action and states the warning in place.
  await expect(section.getByText(/Press again to confirm — /)).toContainText('no S3 objects are deleted')
  await section.getByRole('button', { name: 'Reclaim local media' }).click()
  await expect.poll(() => posted?.get('csrf')).toBeTruthy()
  expect(posted?.get('cutoff')).toBe(preview.confirmation.cutoff)
  expect(posted?.get('limit')).toBe('500')
  expect(posted?.get('revision')).toBe(preview.confirmation.revision)
  expect(posted?.has('confirmation')).toBe(false)
  expect(cleanupPosts).toBe(0)

  const result = section.getByRole('region', { name: 'Latest run' })
  const run = result.getByRole('listitem')
  await expect(run).toHaveAttribute('data-tone', 'active')
  await expect(result.getByText('Running', { exact: true })).toBeVisible()
  await expect(result.getByRole('progressbar')).toHaveAttribute('value', '1')
  await expect(result.getByRole('progressbar')).toHaveAttribute('max', '2')
  jobState = done
  await expect(run).toHaveAttribute('data-tone', 'success')
  await expect(result.getByText('Done', { exact: true })).toBeVisible()
  await expect(result).toContainText('2 posts · 3 files · 12 MiB reclaimed')
  await expect(result.getByRole('progressbar')).toHaveCount(0)
})

test('reclaim mirrored media explains blockers and resets a stale preview', async ({ page }) => {
  const settings = settingsFixture({
    storage_sinks: ['s3'], storage_restorable_sinks: ['s3'], storage_retention_days: 5,
  })
  await page.route('**/api/v1/settings', (route) => route.fulfill({ json: settings }))
  await page.route(/\/api\/v1\/storage\/prune(\?|$)/, (route) => route.fulfill({
    json: {
      confirmation: { cutoff: '2026-01-01T00:00:00Z', limit: 500, revision: 'b'.repeat(64) },
      report: {
        posts: 0, files: 0, bytes: 0, retries: 0, kept_mirroring: 3, kept_shared: 2, failed: 0,
        kept_legacy: 2,
      },
      restorable_sinks: ['s3'],
    },
  }))

  await signIn(page, '/settings')
  const section = page.locator('.settings-subsection').filter({ has: page.getByRole('heading', { name: 'Reclaim mirrored media' }) })
  await expect(section.getByText('After 5 days', { exact: true })).toBeVisible()
  await expect(section.getByLabel('Days since latest confirmed send to reclaim')).toHaveValue('5')
  await section.getByRole('button', { name: 'Preview reclamation' }).click()
  await expect(section.getByText(/3 files still mirroring · 2 files shared with posts that still need them locally/)).toBeVisible()
  const legacy = section.locator('p.hint').filter({ hasText: 'completed mirror has no exact file ledger entry' })
  await expect(legacy).toContainText('2 posts kept')
  await expect(legacy).toContainText('nujijushi storage sync --refresh')
  await expect(section.getByText(/No eligible candidates yet/)).toBeVisible()
  await expect(section.getByRole('button', { name: 'Reclaim local media' })).toBeDisabled()

  await section.getByLabel('Days since latest confirmed send to reclaim').fill('2')
  await expect(section.getByText(/No eligible candidates yet/)).toHaveCount(0)
  await expect(section.getByRole('button', { name: 'Reclaim local media' })).toHaveCount(0)
})

test('reclaim mirrored media stays disabled without a restorable sink', async ({ page }) => {
  const settings = settingsFixture()
  await page.route('**/api/v1/settings', (route) => route.fulfill({ json: settings }))
  await page.route(/\/api\/v1\/storage\/prune(\?|$)/, (route) => route.fulfill({
    json: {
      confirmation: { cutoff: '2026-01-01T00:00:00Z', limit: 500, revision: 'c'.repeat(64) },
      report: { posts: 0, files: 0, bytes: 0, retries: 0, kept_mirroring: 0, kept_shared: 0, failed: 0 },
      restorable_sinks: [],
    },
  }))

  await signIn(page, '/settings')
  const section = page.locator('.settings-subsection').filter({ has: page.getByRole('heading', { name: 'Reclaim mirrored media' }) })
  await expect(section.getByText(/Reclamation is unavailable because no restorable sink is enabled/)).toBeVisible()
  await section.getByRole('button', { name: 'Preview reclamation' }).click()
  await expect(section.getByText(/0 eligible posts · 0 files/)).toBeVisible()
  await expect(section.getByRole('button', { name: 'Reclaim local media' })).toBeDisabled()
  await expect(section.getByText(/No eligible candidates yet/)).toHaveCount(0)
})

test('clearing rejected media keeps the rejected record and empties its gallery', async ({ page }) => {
  const id = await browserPost('Rejected media cleanup example', [12, 14])
  cli('reject', String(id))
  let submitted: URLSearchParams | undefined
  let posts = 0
  page.on('request', (request) => {
    if (request.method() !== 'POST' || !request.url().endsWith('/api/v1/storage/rejected-media')) return
    posts += 1
    submitted = new URLSearchParams(request.postData() ?? '')
  })

  await signIn(page, '/settings')
  const section = page.locator('.settings-subsection')
    .filter({ has: page.getByRole('heading', { name: 'Rejected post media' }) })
  const preview = section.getByRole('button', { name: 'Preview rejected media' })
  await expect(preview).toBeVisible()
  await expect(section.getByText(/Shows how many rejected posts still have saved artwork/)).toBeVisible()
  await preview.click()
  await expect(section.getByText(/[1-9]\d* rejected posts? with saved artwork · their galleries will be emptied/)).toBeVisible()
  await expect(section.getByText(/independently archived or shared media stay/)).toBeVisible()
  const clear = section.getByRole('button', { name: 'Clear rejected media' })
  await expect(clear).toBeEnabled()

  // The first press only arms the action; nothing is submitted.
  await clear.click()
  await expect(section.getByText(/Press again to confirm — /)).toContainText(/rejected post/)
  await expect.poll(() => posts).toBe(0)

  await clear.click()
  await expect(section.getByText(/Press again to confirm — /)).not.toBeVisible()
  await expect.poll(() => posts).toBe(1)
  expect(submitted?.get('revision')).toMatch(/^[0-9a-f]{64}$/)
  expect(submitted?.get('csrf')).toBeTruthy()

  const result = section.getByRole('region', { name: 'Latest run' })
  await expect(result.getByRole('listitem')).toHaveAttribute('data-tone', 'success', { timeout: 15_000 })
  await expect(result).toContainText(/Cleared media from [1-9]\d* rejected posts?/)

  const detail: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + id)).json()
  expect(detail.post.state).toBe('rejected')
  expect(detail.media).toHaveLength(0)

  await page.goto(base + '/posts?state=rejected&search=Rejected+media+cleanup')
  const card = page.locator('[data-post-card="' + id + '"]')
  await expect(card).toHaveCount(1)
  await expect(card.locator('.capsule')).toHaveAttribute('aria-label', /Rejected/)
  await expect(card.locator('[data-cleared-artwork]')).toBeVisible()
  await expect(card.locator('[data-cleared-artwork]')).toContainText('Artwork cleared')

  await page.goto(base + '/posts/' + id)
  await expect(page.locator('.post-heading .post-state-menu summary')).toHaveAccessibleName('Post state: Rejected')
  const placeholder = page.locator('#media-tools [data-cleared-artwork]')
  await expect(placeholder).toBeVisible()
  await expect(placeholder).toContainText('This artwork was cleared')
  await expect(placeholder).toContainText('rejected')
  await expect(page.locator('.media-grid figure')).toHaveCount(0)
})

test('the active navigation underline slides to the current page', async ({ page }) => {
  await signIn(page, '/')
  const nav = page.locator('.desktop-nav')
  const underline = nav.locator('.nav-underline')
  const active = nav.locator('a.active')
  await expect(underline).toBeVisible()
  await expect(active).toHaveText('dashboard')
  const start = await underline.evaluate((element) => getComputedStyle(element).transform)

  await nav.getByRole('link', { name: 'posts', exact: true }).click()
  await expect(page).toHaveURL(base + '/posts')
  await expect(active).toHaveText('posts')
  await expect.poll(() => underline.evaluate((element) => getComputedStyle(element).transform)).not.toBe(start)
  await expect.poll(async () => {
    const [line, link] = await Promise.all([underline.boundingBox(), active.boundingBox()])
    if (!line || !link) return 99
    return Math.abs(line.x - link.x) + Math.abs((line.y + line.height) - (link.y + link.height))
  }).toBeLessThan(2)
})

test('navigation moves focus to the new screen and announces it', async ({ page }) => {
  await signIn(page, '/')
  await page.getByRole('link', { name: 'posts', exact: true }).first().click()
  await expect(page.locator('.admin-shell main')).toBeFocused()
  await expect(page.locator('.admin-shell > div[role="status"]')).toContainText('posts')
})

test('the skip link is the first tab stop and takes the focus ring', async ({ page }) => {
  await signIn(page, '/')
  await page.keyboard.press('Tab')
  const skip = page.getByRole('link', { name: 'Skip to content' })
  await expect(skip).toBeFocused()
  await expect(skip).toBeVisible()
  expect(await skip.evaluate((element) => getComputedStyle(element).outlineWidth)).toBe('3px')
  await page.keyboard.press('Enter')
  await expect(page.locator('#main')).toBeFocused()
})

test('thumbnail preference keeps full-resolution media unloaded in the gallery', async ({ page }) => {
  await signIn(page, '/settings')
  const name = 'Use thumbnails for media previews'
  const preference = page.getByRole('switch', { name })
  await expect(preference).not.toBeChecked()
  await preference.press('Space')
  await page.reload()
  await expect(preference).toBeChecked()
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect(page.getByRole('switch', { name })).toBeChecked()

  await page.goto(base + '/posts/2')
  await expect(page.locator('.media-grid img').first()).toHaveAttribute('src', /\/thumb\//)
  await expect(page.locator('.media-grid img[src^="/media/"]')).toHaveCount(0)
  await expect(page.locator('.media-grid a[href^="/media/"]').first()).toBeVisible()
})

test('artwork corners reveal icons, tooltips and hover-only metadata', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await signIn(page, '/posts/1')
  const tile = page.locator('#media-1')
  const info = tile.locator('.artwork-hover-info')
  const merge = tile.getByRole('switch', { name: 'Include image 1 in merge' })
  const mergeCorner = tile.locator('.artwork-corner[data-corner="top-left"]')
  const mergeTip = mergeCorner.locator('.artwork-tooltip')

  await expect(info).toHaveCSS('opacity', '0')
  await expect(info).toContainText('png')
  await expect(info).toContainText('16×12')
  await expect(info).toContainText(/KiB|MiB/)
  await expect(info.locator('.artwork-hover-format')).toHaveCSS('text-transform', 'uppercase')
  await expect(tile.locator('figcaption')).toHaveCount(0)
  await expect(merge.locator('svg')).toHaveCSS('opacity', '0')
  await expect(tile.locator('.artwork-corner-button')).toHaveCount(4)
  await expect(mergeCorner).toHaveCount(1)
  await expect(tile.locator('.artwork-corner[data-corner="top-right"]')).toHaveCount(1)
  await expect(tile.locator('.artwork-corner[data-corner="bottom-left"]')).toHaveCount(1)
  await expect(tile.locator('.artwork-corner[data-corner="bottom-right"]')).toHaveCount(1)
  expect(await tile.locator('.artwork-corner-button--merge').evaluate((element) => getComputedStyle(element).backgroundImage))
    .toContain('gradient')
  await expect(tile.getByRole('button', { name: 'Move earlier' })).toHaveCount(0)

  await tile.locator('img').hover()
  await expect(info).toHaveCSS('opacity', '1')
  await expect(merge.locator('svg')).toHaveCSS('opacity', '1')
  await expect(tile.getByRole('button', { name: 'Image 1 compression options' }).locator('svg')).toHaveCSS('opacity', '1')
  await expect(tile.getByRole('button', { name: 'Hide image 1 from outgoing copies' }).locator('svg')).toHaveCSS('opacity', '1')
  await expect(tile.getByRole('button', { name: 'Image 1 options' }).locator('svg')).toHaveCSS('opacity', '1')

  await merge.hover()
  await expect(mergeTip).toHaveCSS('opacity', '1')
  await expect(mergeTip).toContainText('Include in merge')
  await expect(info).toHaveCSS('opacity', '0')
  await tile.locator('img').hover()
  await expect(mergeTip).toHaveCSS('opacity', '0')
  await expect(info).toHaveCSS('opacity', '1')

  await merge.click()
  await expect(merge).toHaveAttribute('aria-checked', 'true')
  await expect(mergeTip).toContainText('Included in merge')
  await expect(page.getByText('1 selected')).toBeVisible()
})

test('oversized artwork gets a red accent and an explanatory warning tooltip', async ({ page }) => {
  await page.route('**/api/v1/posts/1', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback()
    const response = await route.fetch()
    const data = await response.json() as PostDetailPage
    Object.assign(data.media[0], {
      width: 12000, height: 4000, kib: 20480,
      over_photo_limit: true, over_upload_limit: true,
    })
    await route.fulfill({ response, json: data })
  })
  await signIn(page, '/posts/1')
  const tile = page.locator('#media-1')
  await expect(tile).toHaveAttribute('data-warning', '')
  const warning = tile.locator('.artwork-warning')
  const tip = warning.locator('.artwork-tooltip')
  await expect(warning).toBeVisible()
  await expect(tip).toHaveCSS('opacity', '0')
  await expect(tip).toContainText('16000 px')
  await expect(tip).toContainText("Telegram's photo limit is 10,000 px combined")

  const accent = await tile.evaluate((element) => {
    const cover = element.querySelector<HTMLElement>('.artwork-tile')!
    const overlay = getComputedStyle(cover, '::after')
    return {
      shadow: getComputedStyle(cover).boxShadow,
      border: overlay.borderColor,
      background: overlay.backgroundImage,
    }
  })
  expect(accent.shadow).not.toBe('none')
  expect(accent.border).not.toBe('rgba(0, 0, 0, 0)')
  expect(accent.background).toContain('gradient')

  await tile.locator('img').hover()
  await expect(tile.locator('.artwork-hover-info')).toContainText('12000×4000')
  await expect(tile.locator('.artwork-hover-info')).toContainText('20 MiB')
  await expect(tile.locator('.artwork-hover-info')).toHaveCSS('opacity', '1')
  await warning.hover()
  await expect(tip).toHaveCSS('opacity', '1')
  await expect(tip).toBeVisible()
  await page.mouse.move(0, 0)
  await expect(tip).toHaveCSS('opacity', '0')
  await warning.focus()
  await expect(tip).toHaveCSS('opacity', '1')
})

test('a failed merge keeps selection and its error beside the controls', async ({ page }) => {
  const documents = countDocuments(page)
  await signIn(page, '/posts/2')
  for (const index of [1, 2]) await page.getByLabel('Include image ' + index + ' in merge').click()
  await page.getByRole('button', { name: 'Merge side by side' }).click()
  await expect(page.locator('#merge-gallery .action-error')).toContainText('same height')
  for (const index of [1, 2]) await expect(page.getByLabel('Include image ' + index + ' in merge')).toHaveAttribute('aria-checked', 'true')
  await expect(page).toHaveURL(base + '/posts/2')
  expect(documents()).toBe(1)
})

test('merge 1, 2, and 4, then hide the remaining image in place', async ({ page }) => {
  const documents = countDocuments(page)
  await signIn(page, '/posts/1')
  const draft = page.getByLabel('Title', { exact: true })
  await draft.fill('Merge panels, edited')
  for (const index of [1, 2, 4]) await page.getByLabel('Include image ' + index + ' in merge').click()
  await page.getByRole('button', { name: 'Merge side by side' }).click()
  await expect(page.locator('.media-grid figure')).toHaveCount(2)
  await expect(draft).toHaveValue('Merge panels, edited')
  await expect(page.locator('.media-grid figure').first()).toContainText('48×12')
  const tiles = page.locator('.media-grid figure')
  const tile = tiles.nth(1)
  const image = tile.locator('img')
  await expect(page.getByRole('button', { name: /Hide image \d+ from outgoing copies/ })).toHaveCount(2)
  await expect(tile.getByRole('button', { name: 'Image 2 options' })).toHaveAttribute('aria-expanded', 'false')
  const hide = tile.getByRole('button', { name: 'Hide image 2 from outgoing copies' })
  await expect(hide.locator('svg')).toBeVisible()
  await expect(hide).toHaveAttribute('aria-describedby', /artwork-hide-tip-/)
  await hide.click()
  await expect(image).toHaveCSS('filter', 'grayscale(1) brightness(0.6)')
  await expect(tile.getByText('Hidden from outgoing copies', { exact: true })).toBeVisible()
  await expect(tiles.first().locator('img')).toHaveCSS('filter', 'none')
  const post = async () => (await page.request.get(base + '/api/v1/posts/1')).json()
  expect((await post()).outgoing_count).toBe(1)
  const restore = tile.getByRole('button', { name: 'Restore image 2 to outgoing copies' })
  await expect(restore.locator('svg')).toBeVisible()
  await expect(restore).toHaveAttribute('aria-describedby', /artwork-hide-tip-/)
  await restore.click()
  await expect(image).toHaveCSS('filter', 'none')
  await expect(tile.getByText('Hidden from outgoing copies', { exact: true })).toHaveCount(0)
  expect((await post()).outgoing_count).toBe(2)
  expect(documents()).toBe(1)
})

test('archive provenance badges hide and restore one whole ZIP in the saved gallery', async ({ page }) => {
  const postId = await archiveGallery('Archive provenance gallery')
  await signIn(page, '/posts/' + postId)
  const detail: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + postId)).json()
  type Archive = PostDetailPage['gallery_archives'][number]
  expect(detail.gallery_archives).toHaveLength(2)
  const [first, second] = detail.gallery_archives
  expect(first.name).toBe('pack.zip')
  expect(second.name).toBe('pack.zip')
  expect(first.id).not.toBe(second.id)
  expect(first.count).toBe(1)
  expect(second.count).toBe(1)
  const archived = detail.media.filter((item) => item.archive_ids.length > 0)
  const standalone = detail.media.find((item) => item.archive_ids.length === 0)!
  expect(archived).toHaveLength(2)
  const archivedMedia = (archive: Archive) =>
    detail.media.find((item) => item.archive_ids.includes(archive.id))!
  const tile = (item: Media) => page.locator(`.media-grid figure[data-media-id="${item.id}"]`)
  const label = (archive: Archive) => `pack.zip (#${archive.id})`
  const section = page.locator('#media-tools')
  const row = (archive: Archive) => section.locator(`.gallery-archive[data-archive-id="${archive.id}"]`)
  const hide = (archive: Archive) =>
    row(archive).getByRole('button', { name: `Hide archive ${label(archive)} from outgoing copies` })
  const restore = (archive: Archive) =>
    row(archive).getByRole('button', { name: `Restore archive ${label(archive)} to outgoing copies` })

  await expect(section.getByText('Archive controls affect outgoing copies only; original files stay in the archive.')).toBeVisible()
  await expect(tile(archivedMedia(first)).locator('.artwork-archive')).toHaveText(label(first))
  await expect(tile(archivedMedia(second)).locator('.artwork-archive')).toHaveText(label(second))
  await expect(tile(standalone).locator('.artwork-archive')).toHaveCount(0)
  for (const archive of [first, second]) {
    await expect(row(archive)).toContainText('0 of 1 hidden')
    await expect(hide(archive)).toBeVisible()
    await expect(restore(archive)).toHaveCount(0)
  }

  const submitted = page.waitForRequest((request) => request.url().endsWith(`/api/v1/posts/${postId}/media`)
    && request.method() === 'POST')
  await hide(first).click()
  const hideBody = new URLSearchParams((await submitted).postData() ?? '')
  expect(hideBody.get('action')).toBe('hide_archive')
  expect(hideBody.get('archive_id')).toBe(String(first.id))
  expect(hideBody.get('gallery_version')).toBe(detail.gallery_version)
  expect(hideBody.get('csrf')).toBeTruthy()
  await expect(row(first)).toContainText('1 of 1 hidden')
  await expect(restore(first)).toBeVisible()
  await expect(hide(first)).toHaveCount(0)
  await expect(row(first).getByRole('status')).toHaveText('ZIP contents hidden from outgoing copies')
  await expect(tile(archivedMedia(first)).getByText('Hidden from outgoing copies')).toBeVisible()
  await expect(tile(archivedMedia(second)).getByText('Hidden from outgoing copies')).toHaveCount(0)
  await expect(tile(standalone).getByText('Hidden from outgoing copies')).toHaveCount(0)
  await expect(row(second)).toContainText('0 of 1 hidden')
  await expect(hide(second)).toBeVisible()

  const hidden: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + postId)).json()
  expect(hidden.gallery_archives.find((archive) => archive.id === first.id)?.hidden_count).toBe(1)
  expect(hidden.gallery_archives.find((archive) => archive.id === second.id)?.hidden_count).toBe(0)
  const undone = page.waitForRequest((request) => request.url().endsWith(`/api/v1/posts/${postId}/media`)
    && request.method() === 'POST')
  await restore(first).click()
  const restoreBody = new URLSearchParams((await undone).postData() ?? '')
  expect(restoreBody.get('action')).toBe('restore_archive')
  expect(restoreBody.get('archive_id')).toBe(String(first.id))
  expect(restoreBody.get('gallery_version')).toBe(hidden.gallery_version)
  expect(restoreBody.get('csrf')).toBeTruthy()
  await expect(row(first)).toContainText('0 of 1 hidden')
  await expect(hide(first)).toBeVisible()
  await expect(restore(first)).toHaveCount(0)
  await expect(tile(archivedMedia(first)).getByText('Hidden from outgoing copies')).toHaveCount(0)
  await expect(tile(archivedMedia(first)).locator('.artwork-archive')).toHaveText(label(first))
})

for (const width of [390, 1440]) test('every admin screen fits a ' + width + 'px viewport', async ({ page }) => {
  await page.setViewportSize({ width, height: 844 })
  await signIn(page, '/')
  const routes = ['/', '/posts', '/posts/1', '/posts/1/delete', '/duplicates', '/channels',
    '/channels/1/edit', '/settings', '/channels/1/queue', '/channels/1/preview', '/import', '/jobs', '/artists', '/access', '/users']
  for (const path of routes) {
    await page.goto(base + path)
    await expect(page.locator('.admin-shell main :is(h1, h2, form)').first(), { message: path }).toBeAttached()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth), { message: path }).toBe(width)
  }
})

test('unknown admin URLs show the not-found screen', async ({ page }) => {
  await signIn(page, '/')
  await page.goto(base + '/no-such-page')
  await expect(page.getByRole('heading', { name: 'Page not found' })).toBeVisible()
  await page.getByRole('link', { name: 'Back to the dashboard' }).click()
  await expect(page).toHaveURL(base + '/')
})

test('wide dashboard job columns scroll inside the table on mobile', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route('**/api/v1/dashboard', async (route) => {
    const response = await route.fetch()
    const dashboard = await response.json()
    const jobs = [{
      id: 123, kind: 'watch', kind_label: 'Import artwork discovered by a watched source',
      state: 'done', message: 'Imported artwork', payload: null, post_id: null,
      age: '1m', created: '2026-01-01', progress: 1, total: 1, percent: 100,
      active: false, retryable: false, track: false,
    }]
    await route.fulfill({ response, json: { ...dashboard, jobs } })
  })
  await signIn(page, '/')
  const recentJobs = page.getByRole('region', { name: 'Recent jobs' })
  await expect(recentJobs.getByRole('columnheader', { name: 'result' })).toBeAttached()
  await expect.poll(() => recentJobs.evaluate((table) => table.scrollWidth - table.clientWidth)).toBeGreaterThan(0)
  await expect(page.getByText('Scroll sideways to see every column →').first()).toBeVisible()
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
})

test('mobile navigation opens a two-column menu and closes after navigation', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, '/')
  const menu = page.locator('.top .mobile-nav')
  await expect(menu).toBeVisible()
  await menu.locator('summary').click()
  await expect(menu.locator('nav')).toBeVisible()
  await expect(menu.getByRole('link', { name: 'posts', exact: true })).toBeVisible()
  await menu.getByRole('link', { name: 'posts', exact: true }).click()
  await expect(page).toHaveURL(base + '/posts')
  await expect(menu).not.toHaveAttribute('open', '')
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
})

test('JPEG quality only appears in exact mode and remembers the draft', async ({ page }) => {
  await signIn(page, '/posts/2')
  const options = await imageCompression(page, 1)
  await expect(options.getByText('Compress image', { exact: true })).toBeVisible()
  const mode = options.getByLabel('Mode')
  const quality = options.getByLabel('JPEG quality', { exact: true })
  await expect(mode).toHaveValue('fit')
  await expect(quality).toBeHidden()
  await mode.selectOption('quality')
  await expect(quality).toBeVisible()
  await quality.fill('67')
  await mode.selectOption('fit')
  await expect(quality).toBeHidden()
  await expect(quality).toBeDisabled()
  await mode.selectOption('quality')
  await expect(quality).toHaveValue('67')

  await page.getByLabel('Include image 1 in merge').click()
  await page.getByText('Merge output options', { exact: true }).click()
  const merge = page.locator('#merge-gallery')
  await expect(merge.getByLabel('Output')).toHaveValue('lossless')
  await expect(merge.getByLabel('JPEG quality', { exact: true })).toBeHidden()
  await merge.getByLabel('Output').selectOption('fit')
  await expect(merge.getByLabel('JPEG quality', { exact: true })).toBeHidden()
  await merge.getByLabel('Output').selectOption('quality')
  await expect(merge.getByLabel('JPEG quality', { exact: true })).toBeVisible()
})

test('both channel forms suggest scheduler timezones and creation preserves failed input', async ({ page }) => {
  const documents = countDocuments(page)
  await signIn(page, '/channels')
  function timezone() { return page.locator('input[name="tz"]') }
  async function suggestions() {
    return timezone().evaluate((element: HTMLInputElement) => Array.from(element.list?.options || [], (option) => option.value))
  }
  const browserTimeZone = await page.evaluate(() => Intl.DateTimeFormat().resolvedOptions().timeZone || 'Europe/Berlin')
  await expect(timezone()).toHaveValue(browserTimeZone)
  const initial = await suggestions()
  expect(initial).toContain('Pacific/Chatham')
  expect(initial).toContain('Europe/Moscow')

  const form = page.locator('#add-channel form')
  await form.getByLabel('alias').fill('new-art')
  await form.getByLabel('title').fill('New Art')
  await form.locator('input[name="tg_id"]').fill('@mock_channel')
  await timezone().fill('Pacific/Chatham')
  let finish: () => void = () => {}
  const verification = new Promise<void>((resolve) => { finish = resolve })
  await page.route('**/api/v1/channels', async (route) => {
    if (route.request().method() === 'POST') await verification
    await route.continue()
  })
  await form.getByRole('button', { name: 'create channel' }).click()
  try {
    await expect(form.getByText('Checking Telegram…')).toBeVisible()
  } finally {
    finish()
  }
  await expect(form.locator('.action-error')).toContainText('Configure a Telegram bot token')
  await expect(timezone()).toHaveValue('Pacific/Chatham')
  await expect(form.getByLabel('title')).toHaveValue('New Art')
  page.once('dialog', (dialog) => void dialog.accept())
  await page.getByRole('link', { name: 'art', exact: true }).click()
  await expect(page).toHaveURL(base + '/channels/1/edit')
  await expect.poll(suggestions).toEqual(initial)
  await expect(page.getByRole('heading', { name: 'Activity' })).toBeVisible()
  await expect(page.getByText('No sends recorded for this channel yet.')).toBeVisible()
  expect(documents()).toBe(1)
})

test('a completed import displays its summary exactly once', async ({ page }) => {
  const documents = countDocuments(page)
  await signIn(page, '/import')
  await page.locator('textarea[name="targets"]').fill(join(directory, 'Different heights'))
  const response = page.waitForResponse((reply) => reply.url().endsWith('/api/v1/import') && reply.request().method() === 'POST')
  await page.getByRole('button', { name: 'start import' }).click()
  const queued = await (await response).json() as { job_ids: number[] }
  const row = page.locator('[data-job="' + queued.job_ids[0] + '"]')
  await expect(row.getByRole('link', { name: /^Post #\d+$/ })).toBeVisible({ timeout: 10_000 })
  await expect(row.locator('[data-role="message"]')).toHaveText('updated post · 2 files')
  await expect(page.locator('textarea[name="targets"]')).toBeEmpty()
  expect(documents()).toBe(1)
})

test('archive-only imports hide the queue controls and still submit without channel or priority', async ({ page }) => {
  const home = join(directory, 'archive-only-admin')
  const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
  execFileSync(binary, ['init'], { env, stdio: ['ignore', 'pipe', 'pipe'] })
  const config = join(home, 'config.toml')
  await writeFile(config, (await readFile(config, 'utf8'))
    .replace('create_saved_post = true', 'create_saved_post = false'))
  const { child, url } = await startServer('', env)
  try {
    await page.goto(url + '/import')
    const imported = page.waitForResponse((reply) =>
      reply.url().startsWith(url + '/api/v1/import?') && reply.request().method() === 'GET')
    await page.getByLabel('Token').fill(token)
    await page.getByRole('button', { name: 'Sign in' }).click()
    await expect(page).toHaveURL(url + '/import')
    const payload = await (await imported).json() as { create_saved_post: boolean }
    expect(payload.create_saved_post).toBe(false)

    const form = page.locator('form').filter({ has: page.locator('textarea[name="targets"]') })
    await expect(form.getByText(/Saved posts are off/)).toBeVisible()
    await expect(form.locator('select[name="channel"]')).toHaveCount(0)
    await expect(form.locator('input[name="priority"]')).toHaveCount(0)
    await expect(page.getByText('After import', { exact: true })).toHaveCount(0)
    await expect(page.getByText('Queue priority', { exact: true })).toHaveCount(0)

    const source = await gallery('Archive-only submit', [12])
    await page.locator('textarea[name="targets"]').fill(source)
    const request = page.waitForRequest((sent) =>
      sent.url() === url + '/api/v1/import' && sent.method() === 'POST')
    const response = page.waitForResponse((reply) =>
      reply.url() === url + '/api/v1/import' && reply.request().method() === 'POST')
    await page.getByRole('button', { name: 'Start import' }).click()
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

test('queue reflects publishes from both tabs and scheduler delivery without reloading', async ({ page, context }) => {
  for (const post of [20, 21, 22, 23]) cli('queue', 'add', String(post), '--channel', 'art')
  const documents = countDocuments(page)
  await signIn(page, '/channels/1/queue')
  const queueRow = (tab: Page, post: number) => tab.locator('[data-queue]').filter({ has: tab.getByRole('link', { name: '#' + post, exact: true }) })
  const own = queueRow(page, 20)
  const ownId = await own.getAttribute('data-queue')
  await own.getByRole('button', { name: 'Publish now', exact: true }).click()
  await own.getByRole('button', { name: 'Publish now', exact: true }).click()
  const activity = page.getByRole('region', { name: 'Publishing activity' })
  const publishJob = (id: string | null) => activity.locator('[data-publish-job]').filter({ hasText: 'Queue item #' + id })
  await expect(publishJob(ownId)).toContainText('Failed', { timeout: 12_000 })
  await expect(publishJob(ownId)).toHaveAttribute('data-tone', 'danger')

  const other = await context.newPage()
  await other.goto(base + '/channels/1/queue')
  const elsewhere = queueRow(other, 21)
  const otherId = await elsewhere.getAttribute('data-queue')
  other.once('dialog', (dialog) => void dialog.accept())
  const queuedElsewhere = other.waitForResponse((response) =>
    response.url().endsWith('/api/v1/publish') && response.request().method() === 'POST')
  await elsewhere.getByRole('button', { name: 'Publish now', exact: true }).click()
  await elsewhere.getByRole('button', { name: 'Publish now', exact: true }).click()
  expect((await queuedElsewhere).status()).toBe(202)
  await page.bringToFront()
  await expect(publishJob(otherId)).toContainText('Failed', { timeout: 12_000 })
  await other.close()

  const running = queueRow(page, 22)
  const uncertain = queueRow(page, 23)
  const runningId = Number(await running.getAttribute('data-queue'))
  const unknownId = Number(await uncertain.getAttribute('data-queue'))
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout = 5000')
    // Write the intermediate states a worker in a separate process would commit.
    db.prepare("UPDATE queue SET state = 'sending', lease_at = ? WHERE id = ?")
      .run(new Date().toISOString(), runningId)
    db.prepare("UPDATE queue SET state = 'unknown' WHERE id = ?").run(unknownId)
    await expect(running.getByText('Sending', { exact: true })).toBeVisible()
    await expect(uncertain.getByText('Delivery unconfirmed', { exact: true })).toBeVisible()
    const messageId = uncertain.getByLabel('Telegram message ID (optional)')
    await messageId.fill('4321')
    await messageId.scrollIntoViewIfNeeded()
    db.exec('BEGIN')
    db.prepare("UPDATE queue SET state = 'sent', sent_at = ? WHERE id = ?").run(new Date().toISOString(), runningId)
    db.prepare('INSERT INTO sends (channel_id, queue_id, post_id, sent_at, ok) VALUES (1, ?, 22, ?, 1)')
      .run(runningId, new Date().toISOString())
    db.exec('COMMIT')
    await expect(running).toHaveCount(0)
    const attempt = activity.locator('.queue-attempt')
    await expect(attempt).toContainText('Sent')
    await expect(attempt).toHaveAttribute('data-tone', 'success')
    await expect(attempt.getByRole('link', { name: /post #22/i })).toHaveAttribute('href', '/posts/22')
    await expect(messageId).toHaveValue('4321')
  } finally {
    db.close()
  }
  expect(documents()).toBe(1)
})

test('a stale interrupted send can be resolved from the queue', async ({ page }) => {
  cli('queue', 'add', '24', '--channel', 'art')
  await signIn(page, '/channels/1/queue')
  const row = page.locator('[data-queue]').filter({
    has: page.getByRole('link', { name: '#24', exact: true }),
  })
  const id = Number(await row.getAttribute('data-queue'))
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout = 5000')
    db.prepare("UPDATE queue SET state = 'sending', lease_token = 'dead', lease_at = ? WHERE id = ?")
      .run(new Date(Date.now() - 3_600_000).toISOString(), id)
  } finally {
    db.close()
  }

  await page.reload()
  await expect(row.getByText('Interrupted send', { exact: true })).toBeVisible()
  await row.getByRole('button', { name: 'Confirm delivered', exact: true }).click()
  await expect(page.getByText('marked as delivered')).toBeVisible()
  await expect(row).toHaveCount(0, { timeout: 5000 })
})

test('navigation motion follows the reduced-motion preference', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await signIn(page, '/channels')
  await expect(page.locator('#add-channel')).toBeVisible()
  await expect(page.locator('main')).toHaveCSS('animation-name', 'none')
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await page.getByRole('link', { name: 'import', exact: true }).click()
  await expect(page).toHaveURL(base + '/import')
  await expect(page.locator('main')).toHaveCSS('animation-name', 'view-in')
})

test('Posts appends batches, clears its selection on navigation, and cancels an obsolete batch', async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 600 })
  const documents = countDocuments(page)
  await signIn(page, '/posts')
  const cards = page.locator('[data-post-card]')
  await expect(cards).toHaveCount(24)
  const pick = cards.first().locator('[data-post-pick]')
  const loadMore = page.locator('[data-posts-more] button')
  await pick.check({ force: true })
  await expect(loadMore).toBeEnabled()
  await loadMore.dispatchEvent('click')
  await expect(cards).toHaveCount(48)
  await expect(pick).toBeChecked()

  const post = cards.nth(32).getByRole('link', { name: /Open post/ })
  await post.click()
  await page.getByRole('link', { name: '← Posts' }).click()
  await expect(cards).toHaveCount(48)
  await expect(pick).not.toBeChecked()
  await expect(page.getByText('1 selected')).toHaveCount(0)

  let started: () => void = () => {}
  let finish: () => void = () => {}
  const startedBatch = new Promise<void>((resolve) => { started = resolve })
  const releaseBatch = new Promise<void>((resolve) => { finish = resolve })
  await page.route('**/api/v1/posts/cards?*', async (route) => {
    started()
    await releaseBatch
    await route.continue().catch(() => {})
  })
  // Start this owned request directly instead of racing a scroll observer.
  await expect(loadMore).toBeEnabled()
  await loadMore.dispatchEvent('click')
  await startedBatch
  try {
    await page.getByRole('textbox', { name: 'Search posts' }).fill('Different heights')
    await page.getByRole('textbox', { name: 'Search posts' }).press('Enter')
    await expect(cards).toHaveCount(1)
    await expect(page).toHaveURL(/search=Different\+heights/)
  } finally {
    finish()
  }
  await expect(cards).toHaveCount(1)
  expect(documents()).toBe(1)
})

test('leaving a Posts view drops its selection before a bulk queue action', async ({ page }) => {
  const skipped = await browserPost('Selection scope A', [19])
  const wanted = await browserPost('Selection scope B', [23])
  await signIn(page, '/posts?search=Selection+scope')
  const cards = page.locator('[data-post-card]')
  await expect(cards).toHaveCount(2)

  await page.locator(`[data-post-card="${skipped}"] [data-post-pick]`).check({ force: true })
  await expect(page.getByText('1 selected')).toBeVisible()
  await page.locator(`[data-post-card="${skipped}"]`).getByRole('link', { name: /Open post/ }).click()
  await page.getByRole('link', { name: '← Posts' }).click()
  await expect(page).toHaveURL(/search=Selection\+scope/)
  await expect(page.getByText('1 selected')).toHaveCount(0)
  await expect(page.locator(`[data-post-card="${skipped}"] [data-post-pick]`)).not.toBeChecked()

  await page.locator(`[data-post-card="${skipped}"] [data-post-pick]`).check({ force: true })
  await page.getByRole('textbox', { name: 'Search posts' }).fill('Selection scope B')
  await page.getByRole('textbox', { name: 'Search posts' }).press('Enter')
  await expect(page).toHaveURL(/search=Selection\+scope\+B/)
  await expect(page.getByText('1 selected')).toHaveCount(0)

  await page.locator(`[data-post-card="${wanted}"] [data-post-pick]`).check({ force: true })
  await page.getByLabel('Channel', { exact: true }).selectOption({ label: 'art' })
  await page.getByRole('button', { name: 'Add to queue', exact: true }).click()
  await expect(page.locator('.admin-notice')).toContainText(/queued/)
  await expect(page.getByText('1 selected')).toHaveCount(0)

  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    const queued = db.prepare('SELECT post_id FROM queue WHERE post_id IN (?, ?)').all(skipped, wanted)
    expect(queued.map((row) => Number(row.post_id))).toEqual([wanted])
  } finally {
    db.close()
  }
})

test('bulk actions need a selection and drop cards hidden by their own action', async ({ page }) => {
  const first = await browserPost('Bulk prune A', [19])
  await browserPost('Bulk prune B', [23])
  await signIn(page, '/posts?search=Bulk+prune')
  const cards = page.locator('[data-post-card]')
  await expect(cards).toHaveCount(2)

  const approve = page.getByRole('button', { name: 'Approve', exact: true })
  await expect(approve).toHaveCount(0)
  await page.locator(`[data-post-card="${first}"] [data-post-pick]`).check({ force: true })
  await expect(page.getByText('1 selected')).toBeVisible()
  await expect(approve).toBeEnabled()

  await page.getByRole('button', { name: 'Reject', exact: true }).click()
  await expect(page.locator(`[data-post-card="${first}"]`)).toHaveCount(0)
  await expect(cards).toHaveCount(1)
  await expect(page.getByText('0 selected')).toHaveCount(0)
  await expect(approve).toHaveCount(0)
})

test('the import form stays usable while a previous import is running', async ({ page }) => {
  const running = {
    id: 999999, kind: 'import', kind_label: 'import', state: 'running', message: null,
    payload: '/tmp/slow-import', progress: 0, total: 1, percent: 0, age: 'now',
    created: '2026-01-01 00:00:00', created_at: '2026-01-01T00:00:00Z',
    post_id: null, watch_id: null, active: true, retryable: false, track: false,
  }
  let posts = 0
  await page.route('**/api/v1/import', async (route) => {
    if (route.request().method() !== 'POST') return route.continue()
    posts += 1
    await route.fulfill({
      status: 202,
      json: { location: '/import', message: '1 import job queued', job_ids: [running.id] },
    })
  })
  await page.route('**/api/v1/jobs/' + running.id + '/status', (route) => route.fulfill({ json: running }))

  await signIn(page, '/import')
  const targets = page.locator('textarea[name="targets"]')
  const form = targets.locator('xpath=ancestor::form')
  await targets.fill('https://x.test/first')
  await page.getByRole('button', { name: 'Start import' }).click()
  await expect.poll(() => posts).toBe(1)
  await expect(targets).toHaveValue('')
  await expect(form).not.toHaveAttribute('aria-busy', 'true')

  await targets.fill('https://x.test/second')
  await page.getByRole('button', { name: 'Start import' }).click()
  await expect.poll(() => posts).toBe(2)
})

test('Posts applies card tags and archive queue defaults with overrides', async ({ page }) => {
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec("PRAGMA busy_timeout=5000; INSERT OR IGNORE INTO tags (name) VALUES ('browser_tag');")
    db.exec("INSERT OR IGNORE INTO post_tags (post_id,tag_id,origin) SELECT 2,id,'manual' FROM tags WHERE name='browser_tag';")
  } finally {
    db.close()
  }
  cli('channel', 'add', 'second', '@local_suggestion', '--no-verify')
  await signIn(page, '/settings')
  await page.getByLabel('Default queue channel').selectOption('2')
  await page.getByRole('button', { name: 'Save defaults' }).click()
  await expect(page.getByText('Queue preference saved')).toBeVisible()
  await page.getByRole('link', { name: 'posts', exact: true }).click()
  await page.getByRole('button', { name: /Filters/ }).click()
  await page.getByRole('combobox', { name: 'Source', exact: true }).selectOption('local')
  await expect(page).toHaveURL(/source=local/)
  await page.getByRole('textbox', { name: 'Search posts' }).fill('Different heights')
  await expect(page.locator('[data-post-card]')).toHaveCount(1)
  const card = page.locator('[data-post-card]').first()
  await card.getByRole('link', { name: '#browser_tag' }).click()
  await expect(page).toHaveURL(/source=local.*tag=browser_tag/)
  await expect(page.locator('#posts-tag-menu .tagcloud a').first()).toHaveAttribute('aria-current', 'true')
  await page.getByRole('link', { name: 'Clear tag' }).click()
  await expect(page).toHaveURL(/source=local/)
  expect(new URL(page.url()).searchParams.has('tag')).toBe(false)
  await card.locator('[data-post-pick]').check({ force: true })
  await expect(page.getByLabel('Channel')).toHaveValue('2')
  await card.getByRole('link', { name: /Open post/ }).click()
  const queue = page.getByLabel('Channel', { exact: true })
  await expect(queue).toHaveValue('2')
  await queue.selectOption('1')
  await page.getByRole('button', { name: 'Add to queue' }).click()
  await expect(page.getByText(/queued.*art/i)).toBeVisible()
  await page.getByRole('link', { name: 'Delete post…' }).click()
  await page.getByRole('button', { name: 'Delete post', exact: true }).click()
  await expect(page).toHaveURL(/search=Different\+heights.*source=local/)
  await expect(page.locator('[data-post-card]')).toHaveCount(0)
})

test('Posts ANDs multiple tag filters and removes one chip at a time', async ({ page }) => {
  const first = await browserPost('AND filter alpha', [12])
  const second = await browserPost('AND filter beta', [12])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    db.exec("INSERT OR IGNORE INTO tags (name) VALUES ('and_alpha'), ('and_beta');")
    db.exec(`INSERT OR IGNORE INTO post_tags (post_id,tag_id,origin)
      SELECT ${first},id,'manual' FROM tags WHERE name IN ('and_alpha','and_beta');`)
    db.exec(`INSERT OR IGNORE INTO post_tags (post_id,tag_id,origin)
      SELECT ${second},id,'manual' FROM tags WHERE name='and_beta';`)
  } finally {
    db.close()
  }

  await signIn(page, '/posts?tag=and_alpha,and_beta')
  await expect(page.getByRole('heading', { name: 'Posts', exact: true })).toBeVisible()
  await expect(page.locator(`[data-post-card="${first}"]`)).toBeVisible()
  await expect(page.locator(`[data-post-card="${second}"]`)).toHaveCount(0)
  await expect(page.locator('.tag-chip')).toHaveCount(2)
  await expect(page.locator('.tag-chip').filter({ hasText: 'and_alpha' })).toHaveCount(1)
  await expect(page.locator('.tag-chip').filter({ hasText: 'and_beta' })).toHaveCount(1)

  await page.getByRole('button', { name: 'Remove tag filter and_beta' }).click()
  await expect(page).toHaveURL(/tag=and_alpha/)
  await expect(page.locator(`[data-post-card="${second}"]`)).toHaveCount(0)

  const tagFilter = page.getByRole('combobox', { name: 'Tag filter' })
  await tagFilter.fill('and_beta')
  await tagFilter.press('Enter')
  await expect(page).toHaveURL(/and_beta/)
  await expect(page.locator('.tag-chip')).toHaveCount(2)
  await expect(page.locator('.tag-chip').filter({ hasText: 'and_beta' })).toHaveCount(1)
  await expect(page.locator(`[data-post-card="${first}"]`)).toBeVisible()
  await expect(page.locator(`[data-post-card="${second}"]`)).toHaveCount(0)
})

test('artist archive tag filter accepts Enter and caps the list at eight tags', async ({ page }) => {
  const first = await browserPostWithSource('Artist typed tag first', {
    artist: 'Typed Tag Artist',
    artist_id: 'typed-tag-artist',
  })
  const second = await browserPostWithSource('Artist typed tag second', {
    artist: 'Typed Tag Artist',
    artist_id: 'typed-tag-artist',
  })
  const tags = Array.from({ length: 9 }, (_, index) => 'archive_tag_' + (index + 1))
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  let artistId = 0
  try {
    db.exec('PRAGMA busy_timeout=5000')
    artistId = Number(db.prepare('SELECT author_id FROM posts WHERE id = ?').get(first)?.author_id)
    const insertTag = db.prepare('INSERT OR IGNORE INTO tags (name) VALUES (?)')
    const attach = db.prepare(`INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin)
      SELECT ?, id, 'manual' FROM tags WHERE name = ?`)
    for (const tag of tags) insertTag.run(tag)
    attach.run(first, tags[0])
    attach.run(first, tags[1])
    attach.run(second, tags[1])
  } finally {
    db.close()
  }

  await signIn(page, '/artists/' + artistId)
  const filter = page.getByRole('combobox', { name: 'Tag filter' })
  await filter.fill(tags[0])
  await filter.press('Enter')
  await expect(page).toHaveURL(new RegExp('tag=' + tags[0]))
  await expect(page.locator('.tag-chip')).toHaveCount(1)
  await expect(page.locator(`[data-artist-saved-post="${first}"]`)).toBeVisible()
  await expect(page.locator(`[data-artist-saved-post="${second}"]`)).toHaveCount(0)

  await page.goto(base + '/artists/' + artistId + '?tag=' + tags.slice(0, 8).join(','))
  await expect(page.locator('.tag-chip')).toHaveCount(8)
  await expect(page.getByText('8 tags max')).toBeVisible()
  await filter.fill(tags[8])
  await filter.press('Enter')
  await expect(page.locator('.tag-chip')).toHaveCount(8)
  await expect(page.locator('.tag-chip').filter({ hasText: tags[8] })).toHaveCount(0)
  await expect(page).not.toHaveURL(new RegExp(tags[8]))
})

test('table headers align with their rows and stay put while the table scrolls', async ({ page }) => {
  const jobs = Array.from({ length: 40 }, (_, index) => ({
    id: index + 1, kind: 'import', kind_label: 'import', state: 'done', payload: '/archive/artwork',
    message: 'Imported', progress: 1, total: 1, percent: 100, age: '1m', created: '2026-01-01',
    post_id: null, active: false, retryable: false, track: false,
  }))
  const jobPage = { jobs, parallel: 2, waiting: 0 }
  await page.route(/\/api\/v1\/jobs\?/, (route) => route.fulfill({ json: { ...jobPage, next_cursor: null } }))
  await page.route(/\/api\/v1\/import\?/, (route) => route.fulfill({ json: { ...jobPage, cookies: '/archive/cookies', next_cursor: null } }))
  await page.setViewportSize({ width: 390, height: 740 })
  await signIn(page, '/jobs')

  const table = page.getByRole('table', { name: 'Job history' })
  const scrollport = page.getByRole('region', { name: 'Job history' })
  const header = table.getByRole('columnheader', { name: '#', exact: true })
  await expect(header).toBeVisible()
  await expect.poll(() => header.evaluate((cell) => {
    const row = cell.closest('tr')!
    return Math.abs(cell.getBoundingClientRect().top - row.getBoundingClientRect().top)
  })).toBeLessThan(1)

  await scrollport.evaluate((element) => element.scrollTo(80, 0))
  await expect.poll(() => scrollport.evaluate((element) => element.scrollLeft)).toBeGreaterThan(0)
  const alignment = await header.evaluate((cell) => {
    const table = cell.closest('table')!
    const viewport = table.parentElement!.getBoundingClientRect()
    const firstDataCell = table.tBodies[0].rows[0].cells[0].getBoundingClientRect()
    const label = cell.getBoundingClientRect()
    return { top: Math.abs(label.top - viewport.top), left: Math.abs(label.left - firstDataCell.left) }
  })
  expect(alignment.top).toBeLessThanOrEqual(1)
  expect(alignment.left).toBeLessThanOrEqual(1)

  await page.setViewportSize({ width: 1440, height: 740 })
  await page.getByRole('link', { name: 'import', exact: true }).click()
  const imports = page.getByRole('region', { name: 'Import jobs' })
  const importHeader = imports.getByRole('columnheader', { name: 'state', exact: true })
  await expect(importHeader).toBeVisible()
  await imports.evaluate((element) => element.scrollTo(0, 240))
  await expect.poll(() => imports.evaluate((element) => element.scrollTop)).toBeGreaterThan(0)
  await expect.poll(() => importHeader.evaluate((cell) =>
    Math.abs(cell.getBoundingClientRect().top - cell.closest('[role=region]')!.getBoundingClientRect().top),
  )).toBeLessThan(1)
})

test('flushing a channel queue asks for confirmation and shows the job result', async ({ page }) => {
  cli('channel', 'add', 'flush-test', '@flush_test_channel', '--no-verify')
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'), { readOnly: true })
  const channel = db.prepare("SELECT id FROM channels WHERE alias = 'flush-test'").get()!
  db.close()
  const path = `/channels/${channel.id}/queue`
  await signIn(page, path)
  const button = page.getByRole('button', { name: 'Flush queue', exact: true })
  await expect(button).toBeDisabled()
  cli('queue', 'add', '20', '21', '--channel', 'flush-test')
  await expect(button).toBeEnabled()

  // The first press arms the flush and names the channel; nothing is queued.
  await button.click()
  await expect(page.getByText(/Press again to confirm — /)).toContainText('@flush_test_channel')
  await expect(page.locator('[data-publish-job]')).toHaveCount(0)

  const response = page.waitForResponse((reply) => reply.url().endsWith(`/api/v1/channels/${channel.id}/flush`)
    && reply.request().method() === 'POST')
  await button.click()
  expect((await response).status()).toBe(202)
  const activity = page.getByRole('region', { name: 'Publishing activity' })
  const job = activity.locator('[data-publish-job]').filter({ hasText: 'Flush queue' })
  await expect(job).toContainText('Failed', { timeout: 12_000 })
  const error = job.getByRole('button', { name: 'Full error message' })
  await error.click()
  await expect(activity.getByRole('tooltip')).toContainText('0 published · 0 skipped')
  await page.keyboard.press('Escape')
  await expect(activity.getByRole('tooltip')).toBeHidden()
  await expect(button).toBeEnabled()
})

test('the archive grid caches thumbnails and the post gallery loads full-resolution images', async ({ page }) => {
  const artwork = join(directory, 'Full resolution')
  await mkdir(artwork)
  await writeFile(join(artwork, 'post.json'), JSON.stringify({ id: 'full-resolution', title: 'Full resolution' }))
  await writeFile(join(artwork, 'artwork.png'), png(640, 200, 1024))
  cli('import', artwork)

  await signIn(page, '/posts?search=Full+resolution')
  const card = page.locator('[data-post-card]')
  const thumbnail = card.locator('img')
  await expect(thumbnail).toHaveAttribute('src', /^\/thumb\//)
  await expect.poll(() => thumbnail.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(512)
  const thumbnailPath = (await thumbnail.getAttribute('src'))!

  await card.getByRole('link', { name: /Open post/ }).click()
  const fullSizeLink = page.getByRole('link', { name: 'Open image 1 at full size' })
  const image = fullSizeLink.locator('img')
  const mediaPath = thumbnailPath.replace('/thumb/', '/media/')
  await expect(fullSizeLink).toHaveAttribute('href', mediaPath)
  await expect(fullSizeLink).toHaveAttribute('target', '_blank')
  await expect(image).toHaveAttribute('src', mediaPath)
  await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBe(1024)
  await expect.poll(() => page.evaluate(async (path) => {
    const cached = await fetch(path, { cache: 'only-if-cached', mode: 'same-origin' })
    return cached.status
}, thumbnailPath)).toBe(200)
})

test('the gallery opens a full-size preview in place', async ({ page }) => {
  const postId = await browserPost('In-place viewer', [12, 13])
  await signIn(page, '/posts/' + postId)

  const first = page.getByRole('link', { name: 'Open image 1 at full size' })
  await first.click()
  const dialog = page.getByRole('dialog', { name: 'Artwork preview' })
  await expect(dialog).toBeVisible()
  await expect(dialog).toContainText('1 / 2')

  await page.keyboard.press('ArrowRight')
  await expect(dialog).toContainText('2 / 2')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(first).toBeFocused()
})

test('a long post gallery uses the space below the editor without losing the footer details', async ({ page }) => {
  // Enough tiles to wrap below the sidebar even when it grows with more
  // channels, caption boxes or a larger primary action.
  const id = await browserPost('Wide gallery example', Array.from({ length: 40 }, (_, i) => 10 + i % 8))
  await page.setViewportSize({ width: 1600, height: 900 })
  await signIn(page, '/posts/' + id)
  await expect(page.locator('.media-grid figure')).toHaveCount(40)
  await expect(page.locator('.media-grid')).toHaveCSS('display', 'block')
  await page.evaluate(() => document.fonts.ready)

  const geometry = () => page.locator('.detail').evaluate((detail) => {
    const sidebar = detail.querySelector('aside')!.getBoundingClientRect()
    const footer = detail.querySelector('.post-gallery-facts')!.getBoundingClientRect()
    const tiles = [...detail.querySelectorAll('.media-grid figure')].map((tile) => tile.getBoundingClientRect())
    return {
      width: document.documentElement.scrollWidth,
      overlap: tiles.some((tile) => tile.top < sidebar.bottom - 1 && tile.right > sidebar.left + 1
        && tile.bottom > sidebar.top + 1),
      galleryBesideEditor: tiles.some((tile) => tile.top < sidebar.bottom - 1 && tile.right <= sidebar.left + 1),
      galleryBelowEditor: tiles.some((tile) => tile.top >= sidebar.bottom - 1 && tile.left >= sidebar.left - 1),
      footerBelowGallery: footer.top >= Math.max(...tiles.map((tile) => tile.bottom)),
      sidebarBelowFooter: sidebar.top >= footer.bottom,
    }
  })
  await expect.poll(geometry).toMatchObject({ width: 1600, overlap: false, galleryBesideEditor: true,
    galleryBelowEditor: true, footerBelowGallery: true, sidebarBelowFooter: false })
  await expect(page.locator('.post-gallery-facts')).toContainText('Rating')
  await expect(page.locator('.post-gallery-facts')).toContainText('Imported')

  await page.setViewportSize({ width: 390, height: 844 })
  await expect.poll(geometry).toMatchObject({ width: 390, overlap: false, footerBelowGallery: true, sidebarBelowFooter: true })
})

test('compress all updates the post and Settings cleans a confirmed sent gallery', async ({ page }) => {
  const artwork = await gallery('Cleanup example', [14, 14])
  cli('import', artwork)
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  db.exec('PRAGMA busy_timeout = 5000')
  const item = db.prepare("SELECT id FROM posts WHERE title = 'Cleanup example'").get()!
  const id = String(item.id)
  try {
    await signIn(page, '/posts/' + id)
    await trackArtworkReveals(page)
    await (await imageOptions(page, 2)).getByRole('button', { name: 'Move earlier' }).click()
    await expect(page.getByText('All changes saved')).toBeVisible()
    await page.getByText('Compress all images', { exact: true }).click()
    await page.getByRole('button', { name: 'Compress all', exact: true }).click()
    await expect(page.locator('#media-tools .post-job-status')).toContainText('2 compressed · 0 skipped')
    await expect(page.locator('button[value="undo_compression"]')).toHaveCount(2)
    expect(await artworkReveals(page)).toEqual([])
    const sources = await page.locator('.media-grid img').evaluateAll((images) => images.map((image) => image.getAttribute('src')))

    cli('queue', 'add', id, '--channel', 'art')
    db.prepare('UPDATE posts SET imported_at = ? WHERE id = ?')
      .run(new Date(Date.now() - 32 * 86400000).toISOString(), item.id)
    db.prepare("UPDATE queue SET state = 'sent', sent_at = ?, tg_message_ids = '123' WHERE post_id = ?")
      .run(new Date(Date.now() - 31 * 86400000).toISOString(), item.id)
    await page.getByRole('link', { name: 'settings', exact: true }).click()
    const cleanup = page.getByRole('heading', { name: 'Undo-history cleanup' }).locator('..')
    await expect(cleanup.getByRole('spinbutton')).toHaveValue('30')
    await cleanup.getByRole('button', { name: 'Preview cleanup' }).click()
    await expect(cleanup.getByText(/1 eligible post/)).toBeVisible()
    // The first press arms the cleanup; nothing runs until the second.
    await cleanup.getByRole('button', { name: 'Apply cleanup' }).click()
    await expect(cleanup.getByText(/Press again to confirm — /)).toBeVisible()
    await cleanup.getByRole('button', { name: 'Apply cleanup' }).click()
    const result = cleanup.getByRole('region', { name: 'Latest run' })
    await expect(result.getByRole('listitem')).toHaveAttribute('data-tone', 'success')
    await expect(result.getByText(/1 post cleaned.*0 files to retry/)).toBeVisible()

    await page.goto(base + '/posts/' + id)
    await expect(page.locator('.media-grid .artwork-hover-info').first()).toContainText('jpg')
    await expect(page.locator('button[value="undo_compression"]')).toHaveCount(0)
    expect(await page.locator('.media-grid img').evaluateAll((images) => images.map((image) => image.getAttribute('src')))).toEqual(sources)
  } finally {
    db.close()
  }
})

test('artwork reorders by drag and by keyboard from the corner menu', async ({ page }) => {
  const id = await browserPost('Reorder example', [12, 14, 16])
  const path = '/posts/' + id
  await page.setViewportSize({ width: 1440, height: 900 })
  await signIn(page, path)
  const tiles = page.locator('.media-grid figure')
  await expect(tiles).toHaveCount(3)
  const ids = () => tiles.evaluateAll((items) => items.map((item) => item.getAttribute('data-media-id')))
  const [first, second, third] = await ids()
  await tiles.first().locator('img').dragTo(tiles.nth(2).locator('img'))
  await expect.poll(ids).toEqual([second, third, first])
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()

  await page.setViewportSize({ width: 390, height: 844 })
  const options = await imageOptions(page, 2)
  const earlier = options.getByRole('button', { name: 'Move earlier' })
  const later = options.getByRole('button', { name: 'Move later' })
  for (const button of [earlier, later]) {
    await expect(button.locator('svg')).toBeVisible()
    await expect(button).toContainText(/Move (earlier|later)/)
  }
  await earlier.focus()
  await earlier.press('Enter')
  await expect.poll(ids).toEqual([third, second, first])
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.reload()
  await expect.poll(ids).toEqual([third, second, first])
  const popover = await imageOptions(page, 1)
  await expect(popover).toBeVisible()
  await expect(popover.getByRole('button', { name: 'Move earlier' })).toBeDisabled()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('button', { name: 'Image 1 options' })).toBeFocused()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
})

test('a conflicting artwork order reloads the gallery and lets the editor move again', async ({ page }) => {
  const id = await browserPost('Ordering conflict', [12, 14, 16])
  const endpoint = base + '/api/v1/posts/' + id
  await signIn(page, '/posts/' + id)
  const current = await (await page.request.get(endpoint)).json()
  const { csrf } = await (await page.request.get(base + '/api/v1/session')).json()
  const [first, second, third] = current.media.map((item: { id: number }) => item.id)
  const otherOrder = [third, first, second]
  await page.route(endpoint + '/media', async (route) => {
    const concurrent = await page.request.post(endpoint + '/media', {
      form: { csrf, action: 'reorder', gallery_version: current.gallery_version, media_ids: otherOrder.join(',') },
    })
    expect(concurrent.ok()).toBeTruthy()
    await route.continue()
  }, { times: 1 })
  await (await imageOptions(page, 2)).getByRole('button', { name: 'Move earlier' }).click()
  await expect(page.getByRole('alert')).toContainText('The gallery changed')
  const ids = () => page.locator('.media-grid figure').evaluateAll((items) => items.map((item) => Number(item.getAttribute('data-media-id'))))
  await expect.poll(ids).toEqual(otherOrder)
  await (await imageOptions(page, 1)).getByRole('button', { name: 'Move later' }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await expect.poll(ids).toEqual([first, third, second])
})

test('post autosave retains a failed draft, refreshes multiline captions, and flushes before leaving', async ({ page }) => {
  const id = await browserPost('Autosave example', [15])
  const path = '/posts/' + id
  await signIn(page, path)
  const title = page.getByLabel('Title', { exact: true })
  let rejected = false
  const writes: URLSearchParams[] = []
  await page.route(base + '/api/v1' + path, async (route) => {
    if (route.request().method() === 'POST') {
      writes.push(new URLSearchParams(route.request().postData() ?? ''))
      if (!rejected) {
        rejected = true
        return route.fulfill({ status: 500, json: { error: 'The save failed' } })
      }
    }
    await route.continue()
  })
  await title.fill('Autosave with retry')
  await title.press('Tab')
  await expect(page.getByRole('alert')).toContainText('The save failed')
  await expect(title).toHaveValue('Autosave with retry')
  const back = page.getByRole('link', { name: '← Posts' })
  await back.click()
  await expect(page).toHaveURL(base + path)
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Autosave with retry' })).toBeVisible()
  expect(writes.slice(0, 2).map((write) => [...write.keys()].sort())).toEqual([['csrf', 'title'], ['csrf', 'title']])

  const description = 'First line\n\nThird line with <b>literal angle brackets</b>'
  await page.getByLabel('Description').fill(description)
  const caption = page.locator('.post-captions .caption').first()
  await expect.poll(() => caption.textContent()).toContain(description)
  await expect(caption).toHaveCSS('white-space', 'pre-wrap')
  await expect(caption.locator('b')).toHaveCount(0)

  await page.route(base + '/api/v1' + path + '/queue', async (route) => {
    const saved = await (await page.request.get(base + '/api/v1' + path)).json()
    expect(saved.post.notes).toBe('Flushed before queueing')
    await route.continue()
  }, { times: 1 })
  await page.getByLabel('Channel', { exact: true }).selectOption({ label: 'art' })
  await page.getByLabel('Notes', { exact: true }).fill('Flushed before queueing')
  await page.getByRole('button', { name: 'Add to queue', exact: true }).click()
  await expect(page.locator('.admin-notice')).toContainText(/queued/)

  await page.getByLabel('Notes', { exact: true }).fill('Flushed on navigation')
  await back.click()
  await expect(page).toHaveURL(base + '/posts')
  const saved = await (await page.request.get(base + '/api/v1' + path)).json()
  expect(saved.post.notes).toBe('Flushed on navigation')
})

test('tags use one chip per canonical tag with source undo and inline suggestions', async ({ page }) => {
  const id = await browserPost('Tag chips example', [13])
  const path = '/posts/' + id
  const endpoint = base + '/api/v1' + path
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec("PRAGMA busy_timeout=5000; INSERT INTO tag_aliases (from_tag, to_tag) VALUES ('browser_alias', 'browser_canonical');")
    const source = db.prepare("INSERT INTO tags (name) VALUES ('browser_source')").run().lastInsertRowid
    db.prepare("INSERT INTO post_tags (post_id, tag_id, origin) VALUES (?, ?, 'source'), (?, ?, 'manual')").run(id, source, id, source)
  } finally {
    db.close()
  }
  let suggested = false
  let reviewed = false
  let discarded = false
  await page.route(endpoint, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.can_suggest_tags = true
    if (suggested) data.tag_review = {
      job: { id: 10000, state: 'done', total: 1, progress: 1, message: '2 tags suggested', active: false },
      stale: false,
      suggestions: [
        ...(!reviewed ? [{ id: 1, kind: 'character', tag: 'suggested_name', evidence: 'Local catalog', images: [1] }] : []),
        ...(!discarded ? [{ id: 2, kind: 'character', tag: 'another_name', evidence: 'Local catalog', images: [] }] : []),
      ],
    }
    await route.fulfill({ response, json: data })
  })
  await page.route(endpoint + '/tag-suggestions', async (route) => {
    const fields = new URLSearchParams(route.request().postData() ?? '')
    if (fields.get('action') === 'generate') suggested = true
    else if (fields.get('action') === 'discard_all') {
      expect(fields.get('job_id')).toBe('10000')
      discarded = true
    }
    else {
      expect(fields.get('action')).toBe('accept')
      expect(fields.get('tag')).toBe('edited_suggestion')
      const added = await page.request.post(endpoint + '/tags', {
        form: { csrf: fields.get('csrf')!, action: 'add', tags: fields.get('tag')! },
      })
      expect(added.ok()).toBeTruthy()
      reviewed = true
    }
    await route.fulfill({ json: { location: path + '?section=suggestions', message: 'Suggestion updated', job_ids: [] } })
  })
  await signIn(page, path)
  const tags = page.locator('#post-tags')
  const input = tags.getByRole('combobox', { name: 'Add a tag' })
  const caption = page.locator('.post-captions .caption').first()
  await expect(caption).toContainText('#browser_source')
  await tags.getByRole('button', { name: 'Remove tag browser_source' }).click()
  await expect(tags.getByRole('link', { name: '#browser_source' })).toHaveCount(0)
  await expect(caption).not.toContainText('#browser_source')
  await tags.getByText(/Removed source tags/).click()
  await tags.getByRole('button', { name: 'Restore source tag browser_source' }).click()
  await expect(tags.getByRole('link', { name: '#browser_source' })).toHaveCount(1)
  await expect(caption).toContainText('#browser_source')

  await input.fill('#Browser Alias')
  await input.press('Enter')
  await expect(tags.getByRole('link', { name: '#browser_canonical' })).toBeVisible()
  await expect(caption).toContainText('#browser_canonical')
  await input.fill('Comma tag,')
  await expect(tags.getByRole('link', { name: '#comma_tag' })).toBeVisible()
  await input.evaluate((element) => {
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/plain', 'Paste One\nPaste Two, paste one')
    element.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }))
  })
  await expect(tags.getByRole('link', { name: '#paste_one' })).toHaveCount(1)
  await expect(tags.getByRole('link', { name: '#paste_two' })).toBeVisible()

  await tags.getByRole('button', { name: 'Suggest tags', exact: true }).click()
  await expect(tags.getByRole('link', { name: 'Image 1' })).toHaveAttribute('href', '#media-1')
  const suggestion = tags.locator('form').filter({ has: page.getByRole('textbox', { name: 'Edit suggested character tag suggested_name' }) })
  await suggestion.getByRole('textbox').fill('edited_suggestion')
  await suggestion.getByRole('button', { name: 'Accept tag' }).click()
  await expect(tags.getByRole('link', { name: '#edited_suggestion' })).toBeVisible()
  await expect(caption).toContainText('#edited_suggestion')
  const removeAll = tags.getByRole('button', { name: 'Remove all tags' })
  await removeAll.click()
  await expect(tags.getByRole('list', { name: 'Post tags' })).toHaveCount(0)
  await expect(caption).not.toContainText('#edited_suggestion')
  await expect(tags.getByRole('textbox', { name: 'Edit suggested character tag another_name' })).toBeVisible()

  const restore = tags.getByRole('button', { name: 'Restore source tag browser_source' })
  if (!await restore.isVisible()) await tags.getByText(/Removed source tags/).click()
  await restore.click()
  await expect(tags.getByRole('link', { name: '#browser_source' })).toBeVisible()
  await tags.getByRole('button', { name: 'Discard all suggestions' }).click()
  await expect(tags.getByRole('button', { name: 'Accept tag' })).toHaveCount(0)
  await expect(tags.getByRole('button', { name: 'Discard all suggestions' })).toHaveCount(0)
  await expect(tags.getByRole('link', { name: '#browser_source' })).toBeVisible()
})

test('rating suggestion is advisory until apply and clears on apply or dismiss', async ({ page }) => {
  const id = await browserPost('Rating suggestion example', [13])
  const path = '/posts/' + id
  const endpoint = base + '/api/v1' + path
  let suggested = false
  let stale = false
  let runs = 0
  const actions: string[] = []
  const job: Job = {
    id: 10001, kind: 'suggest_rating', kind_label: 'suggest rating', state: 'done',
    message: 'Suggested explicit · 1 analyzed · 0 skipped', payload: String(id),
    progress: 1, total: 1, percent: 100, age: 'now', created: 'now',
    created_at: new Date().toISOString(), started_at: null, finished_at: null,
    elapsed_secs: 1, post_id: id, watch_id: null, active: false, retryable: false, track: false,
  }
  await page.route(endpoint, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.can_suggest_rating = true
    data.rating_job = suggested ? job : null
    data.rating_suggestion = suggested ? {
      label: 'explicit', score: 0.8,
      scores: { sfw: 0.05, questionable: 0.15, explicit: 0.8 },
      model: 'mock-rating@1', images: [1], stale, created_at: new Date().toISOString(),
    } : null
    await route.fulfill({ response, json: data })
  })
  await page.route(endpoint + '/rating-suggestion', async (route) => {
    const fields = new URLSearchParams(route.request().postData() ?? '')
    expect(fields.get('csrf')).toBeTruthy()
    const action = fields.get('action') ?? ''
    actions.push(action)
    if (action === 'run') {
      runs += 1
      suggested = true
      stale = runs > 1
    } else if (action === 'apply') {
      expect(stale).toBe(false)
      suggested = false
      stale = false
    } else if (action === 'dismiss') {
      suggested = false
      stale = false
    } else {
      throw new Error('unexpected rating suggestion action: ' + action)
    }
    await route.fulfill({
      json: { location: path, message: 'Rating suggestion ' + action, job_ids: [] },
    })
  })
  await signIn(page, path)
  const panel = page.locator('.rating-suggestion')
  await expect(panel).toBeVisible()
  const run = panel.getByRole('button', { name: 'Run check', exact: true })
  await run.click()
  await expect(panel.getByText('Explicit', { exact: true })).toBeVisible()
  await expect(panel.getByText(/80% confidence/)).toBeVisible()
  await expect(panel.getByText(/Questionable 15%/)).toBeVisible()
  await expect(panel.getByRole('link', { name: 'Image 1' })).toHaveAttribute('href', '#media-1')
  await expect(panel.getByRole('button', { name: 'Apply as rating' })).toBeEnabled()
  await panel.getByRole('button', { name: 'Apply as rating' }).click()
  await expect(panel.getByText('No rating check yet.')).toBeVisible()
  await expect(panel.getByRole('button', { name: 'Apply as rating' })).toHaveCount(0)
  await panel.getByRole('button', { name: 'Run check', exact: true }).click()
  await expect(panel.getByText(/Run check again before applying/)).toBeVisible()
  await expect(panel.getByRole('button', { name: 'Apply as rating' })).toBeDisabled()
  await panel.getByRole('button', { name: 'Dismiss', exact: true }).click()
  await expect(panel.getByText('No rating check yet.')).toBeVisible()
  expect(actions).toEqual(['run', 'apply', 'run', 'dismiss'])
})

test('AI artwork can be marked from the tags editor, badged, and filtered on Posts', async ({ page }) => {
  const aiId = await browserPostWithSource('AI filter example', {
    artist: 'Filter Artist',
    handle: '@filter_artist',
    tags: ['illustration'],
  })
  const plainId = await browserPostWithSource('Plain filter example', {
    artist: 'Plain Artist',
    handle: '@plain_artist',
    tags: ['illustration'],
  })

  await signIn(page, '/posts/' + aiId)
  const tags = page.locator('#post-tags')
  await tags.getByRole('button', { name: 'Mark as AI-generated' }).click()
  await expect(tags.locator('.ai-badge')).toHaveText('AI-generated')
  await expect(page.locator('.post-heading-actions [role="status"]')).toHaveText('All changes saved')
  await expect(page.locator('.post-heading-meta .ai-badge')).toBeVisible()

  const detail: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + aiId)).json()
  expect(detail.post.ai_generated).toBe(true)
  expect(detail.post.tags.find((tag) => tag.name === 'ai_generated')).toMatchObject({
    manual: true, source: false, artist: false,
  })

  await page.goto(base + '/posts?search=filter+example')
  const aiCard = page.locator(`[data-post-card="${aiId}"]`)
  const plainCard = page.locator(`[data-post-card="${plainId}"]`)
  await expect(aiCard.locator('.capsule')).toHaveAttribute('aria-label', /AI-generated/)
  await expect(plainCard.locator('.capsule')).not.toHaveAttribute('aria-label', /AI-generated/)

  await page.getByRole('button', { name: /Filters/ }).click()
  const filter = page.getByRole('radiogroup', { name: 'AI artwork' })
  const all = filter.getByRole('radio', { name: 'All', exact: true })
  const only = filter.getByRole('radio', { name: 'Show only', exact: true })
  const hide = filter.getByRole('radio', { name: 'Hide', exact: true })
  await expect(all).toBeChecked()
  await all.press('ArrowRight')
  await expect(only).toBeChecked()
  await expect(page).toHaveURL(/search=filter.*ai=yes/)
  await expect(aiCard).toHaveCount(1)
  await expect(plainCard).toHaveCount(0)

  const filtered = await (await page.request.get(base + '/api/v1/posts?search=filter+example&ai=yes')).json()
  expect(filtered.filters.ai).toBe('yes')
  expect(filtered.cards.map((card: { id: number }) => card.id)).toEqual([aiId])

  await only.press('ArrowRight')
  await expect(hide).toBeChecked()
  await expect(page).toHaveURL(/search=filter.*ai=no/)
  await expect(aiCard).toHaveCount(0)
  await expect(plainCard).toHaveCount(1)
})

test('artist tags apply to every post by the artist and survive tag removal', async ({ page }) => {
  const first = await browserPostWithSource('Artist tags first', {
    artist: 'Tag Artist',
    handle: '@tag_artist',
    tags: ['shared_source', 'keep_source'],
  })
  const second = await browserPostWithSource('Artist tags second', {
    artist: 'Tag Artist',
    handle: '@tag_artist',
  })

  await signIn(page, '/posts/' + first)
  const tags = page.locator('#post-tags')
  await expect(tags.getByRole('heading', { name: 'Artist tags' })).toBeVisible()
  await expect(tags.getByText(/existing and future post by Tag Artist/)).toBeVisible()

  const input = tags.getByRole('textbox', { name: 'Artist tag list' })
  await input.fill('landscape, shared_source')
  await tags.getByRole('button', { name: 'Save artist tags' }).click()
  await expect(tags.getByRole('link', { name: '#landscape' })).toBeVisible()
  const shared = tags.locator('.post-chip').filter({ has: page.getByRole('link', { name: '#shared_source' }) })
  await expect(shared).toHaveAttribute('data-artist', 'true')
  await expect(shared.getByRole('button', { name: 'Remove tag shared_source' })).toBeVisible()

  const saved: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + first)).json()
  expect(saved.post.artist_tags).toEqual(['landscape', 'shared_source'])

  // The same artist's other post inherits the tags.
  await page.goto(base + '/posts/' + second)
  const secondTags = page.locator('#post-tags')
  await expect(secondTags.getByRole('link', { name: '#landscape' })).toBeVisible()
  await expect(secondTags.getByRole('button', { name: 'Remove tag landscape' })).toHaveCount(0)
  await expect(secondTags.getByRole('textbox', { name: 'Artist tag list' })).toHaveValue('landscape, shared_source')

  // Removing the post's own tag still leaves the inherited copy visible.
  await page.goto(base + '/posts/' + first)
  const firstTags = page.locator('#post-tags')
  const firstShared = firstTags.locator('.post-chip').filter({ has: page.getByRole('link', { name: '#shared_source' }) })
  await firstShared.getByRole('button', { name: 'Remove tag shared_source' }).click()
  await expect(firstTags.getByRole('link', { name: '#shared_source' })).toBeVisible()
  await expect(firstTags.locator('.post-chip').filter({ has: page.getByRole('link', { name: '#shared_source' }) }))
    .toHaveAttribute('data-artist', 'true')
  await expect(firstTags.getByRole('button', { name: 'Remove tag shared_source' })).toHaveCount(0)

  // Remove-all clears source/manual tags only, never the inherited ones.
  const removeAll = firstTags.getByRole('button', { name: 'Remove all source and manual tags' })
  await removeAll.click()
  await expect(firstTags.getByRole('link', { name: '#landscape' })).toBeVisible()
  await expect(firstTags.getByRole('link', { name: '#shared_source' })).toBeVisible()
  await expect(firstTags.getByRole('link', { name: '#keep_source' })).toHaveCount(0)
  await expect(firstTags.getByRole('button', { name: 'Remove all source and manual tags' })).toHaveCount(0)

  await input.fill('')
  await firstTags.getByRole('button', { name: 'Save artist tags' }).click()
  await expect(firstTags.getByRole('link', { name: '#landscape' })).toHaveCount(0)
  await expect(firstTags.getByRole('link', { name: '#shared_source' })).toHaveCount(0)
  const cleared: PostDetailPage = await (await page.request.get(base + '/api/v1/posts/' + first)).json()
  expect(cleared.post.artist_tags).toEqual([])
})

test('the mobile post header shows the state control and confirmed Telegram delivery', async ({ page }) => {
  const id = await browserPost('Posted artwork example', [19])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    db.prepare("UPDATE posts SET state = 'new' WHERE id = ?").run(id)
    db.prepare(`INSERT INTO queue (post_id, channel_id, state, added_at, sent_at, delivery_target, tg_message_ids)
      VALUES (?, 1, 'sent', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, '@local_test_channel', '321,322')`).run(id)
  } finally {
    db.close()
  }
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, '/posts/' + id)
  const header = page.locator('.post-heading')
  const state = header.locator('.post-state-menu summary')
  await expect(state).toHaveAccessibleName('Post state: New')
  await expect(header.getByRole('link', { name: /Delete post/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /View post in .* on Telegram/ })).toHaveAttribute('href', 'https://t.me/local_test_channel/321')
  await expect(page.getByRole('heading', { name: 'Delivery' })).toBeVisible()
  await expect(header.getByRole('link', { name: /1 channel · Delivery details/ })).toBeVisible()
  const delivery = page.locator('.post-delivery')
  await expect(delivery.getByText('Sent', { exact: true })).toBeVisible()
  await expect(delivery.getByRole('link', { name: 'open message ↗' })).toHaveAttribute('href', 'https://t.me/local_test_channel/321')
  for (const verdict of ['Rejected', 'Archived', 'Approved']) {
    await state.click()
    await expect(header.getByRole('button', { name: 'New', exact: true })).toHaveCount(0)
    await header.getByRole('button', { name: verdict, exact: true }).click()
    await expect(state).toHaveAccessibleName('Post state: ' + verdict)
    await expect(header.getByText('All changes saved', { exact: true })).toBeVisible()
  }
})

test('approve and reject sit beside the state menu on a new post', async ({ page }) => {
  const id = await browserPost('Quick verdict buttons', [17])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    // Later imports may auto-approve from the learned model; the decision
    // under test is the operator's, so start from an undecided post.
    db.prepare('UPDATE posts SET state = ? WHERE id = ?').run('new', id)
  } finally {
    db.close()
  }
  await signIn(page, '/posts/' + id)
  const header = page.locator('.post-heading')
  await expect(header.getByRole('button', { name: 'Approve', exact: true })).toBeVisible()
  await expect(header.getByRole('button', { name: 'Reject', exact: true })).toBeVisible()
  // The menu keeps the rarer states one click further.
  const summary = header.locator('.post-state-menu summary')
  await summary.click()
  await expect(header.getByRole('button', { name: 'Archived', exact: true })).toBeVisible()
  await header.getByRole('button', { name: 'Approve', exact: true }).click()
  await expect(summary).toHaveAccessibleName('Post state: Approved')
  await expect(header.getByText('All changes saved', { exact: true })).toBeVisible()
})

test('guest reputation requires an explicit verdict and uses the entered points', async ({ page }) => {
  const id = await browserPost('Guest review example', [17])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    db.prepare("UPDATE posts SET state = 'new' WHERE id = ?").run(id)
    const subject = db.prepare('INSERT INTO reputation_subjects (reviewable) VALUES (1)').run().lastInsertRowid
    db.prepare('INSERT INTO reputation_posts (post_id, subject_id) VALUES (?, ?)').run(id, subject)
    db.prepare('INSERT INTO reputation_suggestions (subject_id, user_id, review_member) VALUES (?, 99, 1)').run(subject)
    const balance = () => db.prepare('SELECT balance FROM reputation_events WHERE user_id = 99 ORDER BY id DESC LIMIT 1').get()?.balance
    await signIn(page, '/posts/' + id)
    const state = page.locator('.post-heading .post-state-menu summary')
    await expect(state).toHaveAccessibleName('Post state: New')
    await state.click()
    const points = page.getByRole('spinbutton', { name: /Approval points/ })
    await points.fill('17')
    await page.getByLabel('Notes', { exact: true }).fill('Reviewed the source')
    await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
    expect(balance()).toBeUndefined()
    await expect(state).toHaveAccessibleName('Post state: New')
    await page.getByRole('button', { name: 'Approve', exact: true }).click()
    await expect(state).toHaveAccessibleName('Post state: Approved')
    expect(balance()).toBe(1700)
    await state.click()
    await page.getByRole('button', { name: 'Reject', exact: true }).click()
    await expect(state).toHaveAccessibleName('Post state: Rejected')
    expect(balance()).toBeLessThan(1700)
  } finally {
    db.close()
  }
})

test('tag autocomplete filters posts and adds a known tag from the editor', async ({ page }) => {
  const first = await browserPost('Autocomplete first', [12])
  const second = await browserPost('Autocomplete second', [14])
  const third = await browserPost('Autocomplete third', [16])
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, '/posts?search=Autocomplete&source=local')
  const { csrf } = await (await page.request.get(base + '/api/v1/session')).json()
  for (const [id, tags] of [[first, 'shared_landscape'], [second, 'shared_landscape'], [third, 'shared_portrait']]) {
    const response = await page.request.post(base + '/api/v1/posts/' + id + '/tags', {
      form: { csrf, action: 'add', tags },
    })
    expect(response.ok()).toBeTruthy()
  }

  const filter = page.getByRole('combobox', { name: 'Tag filter' })
  await filter.fill('#Shared')
  const options = page.getByRole('listbox', { name: 'Matching tags' })
  await expect(options.getByRole('option')).toHaveText(['shared_landscape2 posts', 'shared_portrait1 post'])
  await filter.press('Escape')
  await expect(filter).toHaveAttribute('aria-expanded', 'false')
  await filter.press('ArrowDown')
  await expect(options.getByRole('option', { selected: true })).toContainText('shared_landscape')
  await filter.press('Enter')
  await expect(page).toHaveURL(/search=Autocomplete.*source=local.*tag=shared_landscape/)
  await expect(page.locator('[data-post-card]')).toHaveCount(2)

  await page.goto(base + '/posts/' + third)
  const input = page.getByRole('combobox', { name: 'Add a tag' })
  await input.fill('shared')
  await expect(options.getByRole('option')).toHaveCount(1)
  await options.getByRole('option', { name: /shared_landscape/ }).click()
  await expect(input).toHaveValue('')
  await expect(page.getByRole('link', { name: '#shared_landscape' })).toBeVisible()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
})

test('duplicate review shows same-source exact matches and retries failed visual checks', async ({ page }) => {
  const first = await browserPost('Duplicate review first', [29])
  const second = await browserPost('Duplicate review second', [29])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    const indexed = db.prepare('SELECT COUNT(*) AS count FROM media WHERE post_id IN (?, ?) AND duplicate_indexed = 1')
    await expect.poll(() => Number(indexed.get(first, second)!.count), { timeout: 20_000 }).toBe(2)
    db.exec('BEGIN IMMEDIATE')
    const blob = db.prepare('SELECT blob_hash FROM media WHERE post_id = ?').get(first)!.blob_hash
    db.prepare('DELETE FROM image_fingerprints WHERE blob_hash = ?').run(blob)
    db.prepare('UPDATE media SET duplicate_indexed = 0 WHERE blob_hash = ?').run(blob)
    db.prepare('INSERT INTO duplicate_fingerprint_failures VALUES (?, 1, unixepoch() + 3600)').run(blob)
    db.exec('COMMIT')
  } finally {
    db.close()
  }

  await signIn(page, '/duplicates')
  const status = page.getByRole('status').filter({ hasText: /^Visual checks/ })
  await expect(status).toContainText('2 failed')
  const pair = page.locator('article').filter({ has: page.getByRole('link', { name: '#' + first + ' · Duplicate review first' }) })
    .filter({ has: page.getByRole('link', { name: '#' + second + ' · Duplicate review second' }) })
  await expect(pair.getByText('Exact file', { exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toContainText('Visual checks are incomplete.')
  await expect(page.getByRole('alert')).toContainText('2 failed')
  await page.getByRole('button', { name: 'Retry failed checks' }).click()
  await expect(page.getByText('Failed visual checks queued for retry')).toBeVisible()
  await expect(status).toContainText('0 failed')
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect.poll(async () => {
    const response = await page.request.get(base + '/api/v1/duplicates')
    return (await response.json()).pending
  }).toBe(0)
  await page.getByRole('button', { name: 'Refresh matches' }).click()
  await expect(status).toContainText('0 pending')

  const setState = (id: number, state: string) => {
    const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
    try {
      db.exec('PRAGMA busy_timeout=5000')
      db.prepare('UPDATE posts SET state = ? WHERE id = ?').run(state, id)
    } finally {
      db.close()
    }
  }
  setState(second, 'rejected')
  await page.getByRole('button', { name: 'Refresh matches' }).click()
  await expect(pair).toHaveCount(0)
  await page.goto(base + '/posts/' + first)
  const duplicates = page.locator('.post-duplicates')
  await expect(duplicates.getByRole('heading', { name: 'Possible duplicates' })).toBeVisible()
  await expect(duplicates).toContainText('Duplicate review second')
  await expect(duplicates).toContainText('Exact file')
  await expect(duplicates).toContainText('Rejected')
  setState(second, 'new')
  await page.goto(base + '/duplicates')
  await expect(pair).toBeVisible()
  await pair.getByRole('button', { name: 'Dismiss pair' }).click()
  await expect(page.getByText('Pair dismissed', { exact: true })).toBeVisible()
  await expect(pair).toHaveCount(0)
  await page.goto(base + '/posts/' + first)
  await expect(page.getByRole('heading', { name: 'Possible duplicates' })).toHaveCount(0)
})

test('recurring media rules hide a repeated artist image and can be removed', async ({ page }) => {
  const first = await browserPost('Recurring review first', [29])
  const second = await browserPost('Recurring review second', [29])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout=5000')
    const source = String(db.prepare('SELECT source FROM posts WHERE id = ?').get(first)!.source)
    db.prepare('INSERT INTO authors (source, source_id, name, created_at) VALUES (?, ?, ?, ?)')
      .run(source, 'recurring-artist', 'Recurring Artist', new Date().toISOString())
    const author = Number(db.prepare('SELECT id FROM authors WHERE source_id = ?').get('recurring-artist')!.id)
    db.prepare('UPDATE posts SET author_id = ? WHERE id IN (?, ?)').run(author, first, second)
  } finally {
    db.close()
  }

  await signIn(page, '/duplicates')
  const pair = page.locator('article').filter({ has: page.getByRole('link', { name: '#' + first + ' · Recurring review first' }) })
    .filter({ has: page.getByRole('link', { name: '#' + second + ' · Recurring review second' }) })
  await expect(pair.getByText('Exact file', { exact: true })).toBeVisible()
  await pair.getByRole('button', { name: 'Always ignore this exact image' }).first().click()
  await expect(page.getByText('Recurring Artist will always hide this image')).toBeVisible()
  await expect(pair).toHaveCount(0)

  const rules = page.getByRole('heading', { name: 'Recurring media' }).locator('..')
  await expect(rules.getByText('Recurring Artist')).toBeVisible()
  expect((await (await page.request.get(base + '/api/v1/recurring')).json()).rules).toHaveLength(1)

  await rules.getByRole('button', { name: 'Remove rule' }).click()
  await expect(page.getByText('Recurring media rule removed')).toBeVisible()
  await expect(rules.getByText('No recurring-media rules yet.')).toBeVisible()
  expect((await (await page.request.get(base + '/api/v1/recurring')).json()).rules).toHaveLength(0)
})

test('jobs and imports load older pages', async ({ page }) => {
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    db.exec('PRAGMA busy_timeout = 5000')
    const stamp = new Date().toISOString()
    const insert = db.prepare("INSERT INTO jobs (kind, payload, state, progress, total, created_at, updated_at) VALUES ('import', ?, 'done', 0, 0, ?, ?)")
    for (let index = 0; index < 30; index++) insert.run('/tmp/paged-' + index, stamp, stamp)
  } finally {
    db.close()
  }

  await signIn(page, '/jobs')
  const history = page.getByRole('table', { name: 'Job history' })
  const rows = history.locator('tbody tr')
  await expect(rows).toHaveCount(25)
  await page.getByRole('button', { name: 'Load older jobs' }).click()
  await expect.poll(() => rows.count()).toBeGreaterThan(25)

  await page.getByRole('link', { name: 'import', exact: true }).click()
  const imports = page.getByRole('table', { name: 'Import jobs' })
  const importRows = imports.locator('tbody tr')
  await expect(importRows).toHaveCount(10)
  await page.getByRole('button', { name: 'Load older jobs' }).click()
  await expect.poll(() => importRows.count()).toBeGreaterThan(10)
})


test('jobs can be filtered by kind and state', async ({ page }) => {
  await signIn(page, '/jobs')
  await page.getByRole('combobox', { name: 'Job kind' }).selectOption('import')
  await expect(page).toHaveURL(/kind=import/)
  await expect(page.getByText(/\d+ shown/)).toBeVisible()
  await page.getByRole('combobox', { name: 'Job state' }).selectOption('done')
  await expect(page).toHaveURL(/state=done/)
  const kinds = page.getByRole('table', { name: 'Job history' }).locator('tbody tr td:nth-child(2)')
  await expect(kinds.first()).toContainText('Import')
  expect((await kinds.allTextContents()).every((kind) => kind === 'Import')).toBeTruthy()
  await expect(page.getByRole('table', { name: 'Job history' })).toBeVisible()
})

test('job history explains each kind and updates elapsed runtime from live status', async ({ page }) => {
  const pending = browserJob(100011, { state: 'pending', kind: 'publish_item', kind_label: 'publish item', payload: '7' })
  const legacy = browserJob(100012, { state: 'done', active: false })
  let current = pending
  await page.route(/\/api\/v1\/jobs\?/, async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...await response.json(), jobs: [current, legacy], next_cursor: null } })
  })
  await page.route('**/api/v1/jobs/100011/status', (route) => route.fulfill({ json: current }))

  await signIn(page, '/jobs')
  const elapsed = page.locator('[data-job="100011"] [data-role="elapsed"]')
  await expect(page.getByRole('columnheader', { name: 'elapsed' })).toBeVisible()
  await expect(page.getByRole('cell', { name: 'Queue item #7' })).toBeVisible()
  await expect(elapsed).toHaveText('—')
  await expect(elapsed).toHaveAttribute('title', 'Waiting to start')
  await expect(page.locator('[data-job="100012"] [data-role="elapsed"]')).toHaveText('—')

  current = { ...current, state: 'running', started_at: '2026-01-01T00:00:00Z', elapsed_secs: 0 }
  await expect(elapsed).toHaveText('0s')
  current = { ...current, elapsed_secs: 12 }
  await expect(elapsed).toHaveText('12s')
  current = { ...current, state: 'done', active: false, finished_at: '2026-01-01T00:01:05Z', elapsed_secs: 65 }
  await expect(elapsed).toHaveText('1m 05s')

  await page.getByText('Job types', { exact: true }).click()
  const kinds = page.locator('.job-kinds')
  await expect(kinds.locator('dt')).toHaveCount(15)
  await expect(kinds.getByText('Clear rejected media', { exact: true })).toBeVisible()
  await expect(kinds.getByText('Suggest rating', { exact: true })).toBeVisible()
  await expect(kinds.getByText('Target: Queue item', { exact: true })).toBeVisible()
})

test('job targets open the related post and channel, and errors expand on hover or focus', async ({ page }) => {
  const error = 'Telegram refused this send: ' + 'A long error that must stay on one line. '.repeat(9) + '\nFinal diagnostic.'
  const failed = browserJob(100021, {
    state: 'failed', active: false, kind: 'publish_item', kind_label: 'publish item', payload: '7', message: error,
    related: { channel: { id: 1, title: 'art' }, post_id: 1, watch: null },
  })
  await page.route(/\/api\/v1\/jobs\?/, async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...await response.json(), jobs: [failed], next_cursor: null } })
  })
  await page.route('**/api/v1/posts/1', async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...await response.json(), queues: [{
      queue_id: 7, channel_id: 1, channel: 'art', alias: 'art', state: 'queued', state_label: 'Queued',
      eta: null, eta_at: null, eta_in: null, tz: 'UTC', url: null,
    }] } })
  })
  await signIn(page, '/jobs')
  const row = page.locator('[data-job="100021"]')
  const message = row.getByRole('button', { name: 'Full error message' })
  await expect(message).toHaveCSS('white-space', 'nowrap')
  await expect(message).toHaveCSS('text-overflow', 'ellipsis')
  expect(await message.evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true)
  const tooltip = page.getByRole('tooltip')
  await expect(tooltip).toBeHidden()
  await message.hover()
  await expect(tooltip).toBeVisible()
  expect(await tooltip.textContent()).toBe(error)
  await page.keyboard.press('Escape')
  await expect(tooltip).toBeHidden()
  await message.focus()
  await page.keyboard.press('Enter')
  await expect(tooltip).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(tooltip).toBeHidden()

  const post = row.getByRole('link', { name: 'Post #1', exact: true })
  await expect(post).toHaveAttribute('href', '/posts/1')
  await expect(row.getByRole('link', { name: 'art', exact: true })).toHaveAttribute('href', '/channels/1/queue')
  await post.click()
  await expect(page).toHaveURL(base + '/posts/1')
  await page.getByRole('link', { name: 'Open the art queue' }).click()
  await expect(page).toHaveURL(base + '/channels/1/queue')
  await page.getByRole('link', { name: 'All channels' }).click()
  await expect(page).toHaveURL(base + '/channels')
})

test('the admin follows the browser colour scheme', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' })
  await signIn(page, '/')
  await expect.poll(() => page.evaluate(() => getComputedStyle(document.body).backgroundColor))
    .toBe('rgb(247, 241, 230)')

  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(() => page.evaluate(() => getComputedStyle(document.body).backgroundColor))
    .toBe('rgb(27, 23, 18)')
  await expect.poll(() => page.evaluate(() => getComputedStyle(document.body).color))
    .toBe('rgb(236, 227, 211)')
})

test('the sensitivity filter and thumbnail reveal work from the keyboard on Posts and Queue', async ({ page }) => {
  const postId = await browserPost('Sensitivity preview test', [19, 23])
  cli('nsfw', String(postId), 'yes')
  cli('channel', 'add', 'sensitivity-test', '@sensitivity_test_channel', '--no-verify')
  cli('queue', 'add', String(postId), '--channel', 'sensitivity-test')
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  try {
    const channel = db.prepare("SELECT id FROM channels WHERE alias = 'sensitivity-test'").get()!
    await signIn(page, '/posts?search=Sensitivity+preview+test')
    await page.getByRole('button', { name: /Filters/ }).click()
    const filter = page.getByRole('radiogroup', { name: 'Sensitivity' })
    const all = filter.getByRole('radio', { name: 'All', exact: true })
    const sfw = filter.getByRole('radio', { name: 'SFW', exact: true })
    const nsfw = filter.getByRole('radio', { name: 'NSFW', exact: true })
    await expect(all).toBeChecked()
    await all.press('ArrowRight')
    await expect(sfw).toBeFocused()
    await expect(page).toHaveURL(/nsfw=no/)
    await expect(page.locator('[data-post-card]')).toHaveCount(0)
    await sfw.press('ArrowRight')
    await expect(nsfw).toBeChecked()
    await expect(page).toHaveURL(/nsfw=yes/)
    await page.goBack()
    await expect(sfw).toBeChecked()
    await page.goForward()
    await expect(nsfw).toBeChecked()

    const card = page.locator(`[data-post-card="${postId}"]`)
    const show = page.getByRole('button', { name: 'Show NSFW thumbnail for post #' + postId })
    const hide = page.getByRole('button', { name: 'Hide NSFW thumbnail for post #' + postId })
    const art = page.locator('.sensitive-thumbnail-image')
    const select = card.getByRole('checkbox', { name: 'Select post #' + postId })
    await expect(art).toHaveCSS('filter', 'blur(22px)')
    await show.press('Enter')
    await expect(art).toHaveCSS('filter', 'none')
    await expect(select).not.toBeChecked()
    await expect(hide).toBeFocused()
    await hide.press('Space')
    await expect(art).toHaveCSS('filter', 'blur(22px)')
    await select.check()
    await expect(select).toBeChecked()
    await card.getByRole('link', { name: 'Open post #' + postId }).click()
    await expect(page.locator('.media-grid img').first()).toBeVisible()
    await expect(page.locator('.media-grid .sensitive-thumbnail')).toHaveCount(0)

    await page.goto(base + '/channels/' + channel.id + '/queue')
    const row = page.locator('[data-queue]').filter({ has: page.getByRole('link', { name: '#' + postId, exact: true }) })
    await expect(row.locator('.sensitive-thumbnail-image')).toHaveCSS('filter', 'blur(22px)')
    await show.press('Enter')
    await expect(row.locator('.sensitive-thumbnail-image')).toHaveCSS('filter', 'none')
    await hide.press('Space')
    await row.getByRole('button', { name: 'More', exact: true }).click()
    await row.getByRole('menuitem', { name: 'Pin', exact: true }).click()
    await expect(row.getByText('Pinned', { exact: true })).toBeVisible()
    await expect(row.locator('.sensitive-thumbnail-image')).toHaveCSS('filter', 'blur(22px)')

    db.prepare("UPDATE queue SET state = 'sent', sent_at = ? WHERE post_id = ? AND channel_id = ?")
      .run(new Date().toISOString(), postId, Number(channel.id))
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await page.setViewportSize({ width: 390, height: 844 })
    await page.goto(base + '/posts?search=Sensitivity+preview+test&sent=all')
    await page.getByRole('button', { name: /Filters/ }).click()
    await expect(page.getByRole('combobox', { name: 'Sensitivity' })).toHaveValue('')
    await expect(card).toHaveClass(/pushed/)
    await card.hover()
    await expect(art).toHaveCSS('filter', 'blur(22px)')
    await show.click()
    await expect(art).toHaveCSS('filter', 'none')
  } finally {
    db.close()
  }
})

function browserJob(id: number, changes: Partial<Job> = {}): Job {
  return {
    id, kind: 'import', kind_label: 'import', state: 'running', payload: '/art/import',
    message: null, progress: 1, total: 4, percent: 25, age: 'now', created: '2026-01-01',
    created_at: '2026-01-01T00:00:00Z', started_at: null, finished_at: null, elapsed_secs: null,
    post_id: null, watch_id: null, active: true, retryable: false, track: true, ...changes,
  }
}

function settingsFixture(overrides: Partial<SettingsPage['system']> = {}): SettingsPage {
  return {
    channels: [], default_channel: null, cleanup_job: null, prune_job: null, rejected_media_job: null,
    system: {
      version: 'test', revision: null, dirty: null,
      scheduler: { last_tick: null, age_secs: null, age: 'never', stale: false },
      bot_enabled: false, bot_mode: 'polling', bot_token: false,
      guest_reputation: false, queue_alerts: false, storage_sinks: [],
      storage_retention_days: 0, storage_restorable_sinks: [],
      proxy: false, base_path: '/', secure_cookies: true, home: '/tmp/archive',
      ...overrides,
    },
  }
}

function approvalModelFixture(overrides: Partial<ApprovalModel> = {}): ApprovalModel {
  return {
    version: 'approval-v1-20260601', trained_at: '2026-06-01T10:00:00Z',
    training_approved: 40, training_rejected: 40, validation_approved: 8, validation_rejected: 8,
    model_metrics: { log_loss: 0.321, auc: 0.84, brier: 0.21 },
    heuristic_metrics: { log_loss: 0.55, auc: 0.7, brier: 0.24 },
    ...overrides,
  }
}

function modelStatusFixture(overrides: Partial<ModelStatus> = {}): ModelStatus {
  return {
    active_source: 'heuristic', active_model: null, latest_attempt: null,
    current_labeled_approved: 48, current_labeled_rejected: 48,
    minimum_labeled_posts: 60, minimum_class_posts: 10, validation_fraction_percent: 20,
    training_ready: true, ready_reason: null, ...overrides,
  }
}

function mockCard(id: number, title: string, approval: ApprovalLikelihood | null = null): Card {
  return {
    id, source: 'local', title, rating: 'sfw', state: 'new', artist: null, artist_id: null,
    submitter: null, submitter_guest: false, media_count: 1, thumb: null, nsfw: false, snippet: null,
    pushed: 0, delivered: 0, ai_generated: false, queue_badges: [], tags: [], approval,
    imported: '2026-06-01T00:00:00Z', imported_at: '2026-06-01T00:00:00Z',
  }
}

function postsFixture(cards: Card[], overrides: Partial<PostsPage> = {}): PostsPage {
  return {
    cards, next_cursor: null, total: cards.length, archive_total: cards.length, page_number: 1, page_count: 1,
    per_page: 24, page_sizes: [24, 48, 96], default_channel: null, grid_url: '/posts',
    previous_page: null, next_page: null,
    filters: { state: null, source: null, tag: null, nsfw: null, sent: null, search: null, ai: null },
    sources: ['local'], top_tags: [], clear_tag_url: '/posts', channels: [],
    states: ['new', 'approved', 'rejected', 'archived'], setup: false, embeddings_enabled: false,
    ...overrides,
  }
}

test('import feedback follows job state and celebrates observed success once', async ({ page }) => {
  const jobs = new Map([
    [100001, browserJob(100001)],
    [100002, browserJob(100002)],
    [100003, browserJob(100003, { state: 'done', active: false, progress: 4, percent: 100 })],
    [100004, browserJob(100004)],
  ])
  await page.addInitScript(() => {
    document.addEventListener('animationstart', (event) => {
      if (event.animationName !== 'import-complete' || !(event.target instanceof Element)) return
      const id = event.target.closest('tr')?.dataset.job
      document.documentElement.dataset.importEffects = (document.documentElement.dataset.importEffects ?? '') + id + ' '
    })
  })
  await page.route(/\/api\/v1\/import\?/, (route) => route.fulfill({
    json: { jobs: [...jobs.values()], parallel: 2, waiting: 0, cookies: '/archive/cookies', next_cursor: null },
  }))
  await page.route(/\/api\/v1\/jobs\/10000[1-4]\/status$/, (route) => {
    const id = Number(new URL(route.request().url()).pathname.split('/').at(-2))
    return route.fulfill({ json: jobs.get(id) })
  })
  await signIn(page, '/import')
  const row = (id: number) => page.locator(`[data-job="${id}"]`)
  const effects = () => page.locator('html').getAttribute('data-import-effects')
  await expect(row(100001).locator('.status-mark')).toHaveAttribute('data-status', 'running')
  await expect(row(100001).getByRole('progressbar')).toHaveAttribute('aria-valuenow', '1')
  jobs.set(100001, browserJob(100001, { progress: 4, percent: 100 }))
  await expect(row(100001).getByRole('progressbar')).toHaveAttribute('aria-valuenow', '4')
  expect(await effects()).toBeNull()
  jobs.set(100001, browserJob(100001, { state: 'done', active: false, progress: 4, percent: 100 }))
  jobs.set(100002, browserJob(100002, { state: 'failed', active: false }))
  await expect(row(100001).locator('.status-mark')).toHaveAttribute('data-status', 'done')
  await expect(row(100002).locator('.status-mark')).toHaveAttribute('data-status', 'failed')
  await expect.poll(effects).toBe('100001 ')
  await expect(row(100001).locator('[data-completing]')).toHaveCount(0)
  await expect(row(100003).locator('.status-mark')).toHaveCount(0)

  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect(row(100004).locator('.status-mark')).toHaveCount(0)
  jobs.set(100004, browserJob(100004, { state: 'done', active: false, progress: 4, percent: 100 }))
  await expect(row(100004)).toHaveAttribute('data-state', 'done')
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  expect(await effects()).toBe('100001 ')
})

test('page explanations open in a closable info tip', async ({ page }) => {
  await signIn(page, '/jobs')
  const jobs = page.getByLabel('About background jobs')
  const jobsNote = page.getByRole('note').filter({ hasText: 'Publishing, uploading and importing' })
  await expect(jobsNote).toBeHidden()
  await jobs.hover()
  await expect(jobsNote).toBeVisible()
  await page.mouse.move(5, 5)
  await expect(jobsNote).toBeHidden()

  await jobs.click()
  await expect(jobsNote).toBeVisible()
  await page.mouse.move(5, 5)
  await expect(jobsNote).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(jobsNote).toBeHidden()

  await page.goto(base + '/import')
  await page.getByLabel('Import targets and options').click()
  await expect(page.getByRole('note').filter({ hasText: 'One target per line' })).toBeVisible()
  await page.mouse.click(5, 5)
  await expect(page.getByRole('note').filter({ hasText: 'One target per line' })).toBeHidden()

  await page.goto(base + '/users')
  await page.getByLabel('How bot access works').click()
  await expect(page.getByRole('note').filter({ hasText: 'today (UTC)' })).toBeVisible()
})

test('dashboard counters show exact totals on load and after a live refresh', async ({ page }) => {
  let job = browserJob(100099)
  let posts = 98
  await page.route('**/api/v1/dashboard', async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    await route.fulfill({ response, json: { ...data, stats: { ...data.stats, posts, unknown: 1 }, jobs: [job] } })
  })
  await page.route('**/api/v1/jobs/100099/status', (route) => route.fulfill({ json: job }))
  await signIn(page, '/')
  const stat = page.locator('.stat').filter({ has: page.getByText('posts', { exact: true }) })
  const value = stat.locator('.counter__sr')
  await expect(value).toHaveText('98')
  await expect(page.locator('.stat.warn')).toContainText('unconfirmed')
  await value.evaluate((element) => element.setAttribute('data-observed', 'true'))
  await page.evaluate(() => {
    document.documentElement.dataset.digitMoves = '0'
    new MutationObserver((mutations) => {
      for (const mutation of mutations) {
        if (mutation.target instanceof HTMLElement && mutation.target.matches('.counter__numeral')) {
          document.documentElement.dataset.digitMoves = String(Number(document.documentElement.dataset.digitMoves) + 1)
        }
      }
    }).observe(document.body, { subtree: true, attributes: true, attributeFilter: ['style'] })
  })
  posts = 101
  job = { ...job, state: 'done', active: false }
  await expect(value).toHaveText('101')
  await expect(value).toHaveAttribute('data-observed', 'true')
  await expect.poll(async () => Number(await page.locator('html').getAttribute('data-digit-moves'))).toBeGreaterThan(5)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect(stat.locator('.num')).toHaveText('101')
  await expect(stat.locator('.counter')).toHaveCount(0)
  const notice = await page.request.get(base + '/admin-assets/assets/react-bits-LICENSE.txt')
  expect(notice.ok()).toBeTruthy()
  expect(await notice.text()).toContain('David Haz')
})

async function trackArtworkReveals(page: Page) {
  await page.evaluate(() => {
    document.documentElement.dataset.revealedArtwork = '[]'
    new MutationObserver((mutations) => {
      const values: string[] = JSON.parse(document.documentElement.dataset.revealedArtwork ?? '[]')
      for (const { target } of mutations) {
        if (target instanceof HTMLCanvasElement && target.matches('.refine-frame[data-painting]')) {
          const tile = target.closest('figure')
          if (tile?.id) values.push(tile.id)
        }
      }
      document.documentElement.dataset.revealedArtwork = JSON.stringify(values)
    }).observe(document.body, { subtree: true, attributes: true, attributeFilter: ['data-painting'] })
  })
}

async function artworkReveals(page: Page): Promise<string[]> {
  return JSON.parse(await page.locator('html').getAttribute('data-revealed-artwork') ?? '[]')
}

test('a missing image without a mirror shows a thumbnail and no full-size link', async ({ page }) => {
  const postId = await browserPost('Remote only badge test', [21, 25])
  const db = new DatabaseSync(join(directory, 'archive', 'nujijushi.sqlite3'))
  let hash = ''
  try {
    const row: any = db
      .prepare('SELECT blob_hash FROM media WHERE post_id = ? ORDER BY ordinal LIMIT 1')
      .get(postId)
    hash = String(row?.blob_hash ?? '')
  } finally {
    db.close()
  }
  expect(hash).not.toBe('')
  await rm(join(directory, 'archive', 'blobs', hash.slice(0, 2), hash + '.png'))

  await signIn(page, '/posts/' + postId)
  const tile = page.locator('#media-1')
  await expect(tile.locator('.media-remote-badge')).toHaveText('Remote only')
  const warning = tile.locator('.artwork-warning')
  await expect(warning).toBeVisible()
  await warning.hover()
  await expect(warning.locator('.artwork-tooltip')).toContainText('nujijushi storage restore --post ' + postId)
  // No link when there is neither a local file nor a mirror on record.
  await expect(tile.getByRole('link')).toHaveCount(0)
  // the untouched item keeps its preview and link
  const second = page.locator('#media-2')
  await expect(second.locator('.media-remote-badge')).toHaveCount(0)
  await expect(second.getByRole('link', { name: 'Open image 2 at full size' })).toBeVisible()
})

test('an S3-only gallery identifies hidden artwork and opens the full-size file', async ({ page }) => {
  const objects = new Map<string, Buffer>()
  const gets: string[] = []
  const s3 = createHttpServer((request, response) => {
    const key = request.url ?? ''
    const bytes = objects.get(key)
    if (request.method !== 'GET' || !bytes || !request.headers.authorization?.startsWith('AWS4-HMAC-SHA256 ')) {
      response.writeHead(404).end()
      return
    }
    gets.push(key)
    response.end(bytes)
  })
  await new Promise<void>((resolve, reject) => s3.once('error', reject).listen(0, '127.0.0.1', resolve))
  let child: ChildProcess | undefined
  try {
    const address = s3.address()
    if (!address || typeof address === 'string') throw new Error('No S3 fixture port')
    const home = join(directory, 's3-archive')
    const env = { ...archiveEnv, NUJIJUSHI_HOME: home }
    const run = (...args: string[]) => execFileSync(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] })
    run('init')
    run('import', await gallery('S3 artwork', [19, 23]))
    const config = join(home, 'config.toml')
    await writeFile(config, (await readFile(config, 'utf8')) + `
[storage.s3]
enabled = true
bucket = "art"
endpoint = "http://127.0.0.1:${address.port}"
path_style = true
access_key = "fixture-key"
secret_key = "fixture-secret"
`)

    // Record the exact archived paths, then leave both blobs only in S3.
    const hiddenKey = 'local/artist/post/originals/00.png'
    const db = new DatabaseSync(join(home, 'nujijushi.sqlite3'))
    const blobs: string[] = []
    let postId: number
    try {
      db.exec('PRAGMA busy_timeout=5000')
      const rows = db.prepare('SELECT post_id, blob_hash FROM media ORDER BY ordinal').all()
      expect(rows).toHaveLength(2)
      postId = Number(rows[0].post_id)
      db.prepare('INSERT INTO media_hidden_sources (post_id, blob_hash, occurrence) VALUES (?, ?, 0)')
        .run(postId, rows[0].blob_hash)
      for (const [index, row] of rows.entries()) {
        const hash = String(row.blob_hash)
        const key = index === 0 ? hiddenKey : 'local/artist/post/00.png'
        const path = join(home, 'blobs', hash.slice(0, 2), hash + '.png')
        const bytes = await readFile(path)
        db.prepare(`INSERT INTO mirror_files (post_id, sink, role, blob_hash, object_key, bytes, archived_at)
          VALUES (?, 's3', ?, ?, ?, ?, CURRENT_TIMESTAMP)`).run(postId, index === 0 ? 'originals' : 'published', hash, key, bytes.length)
        objects.set('/art/' + key, bytes)
        await rm(path)
        blobs.push(path)
      }
    } finally { db.close() }

    const { child: app, url } = await startServer('/archive', env)
    child = app
    await signIn(page, '/posts/' + postId, url)
    const tile = page.locator('#media-1')
    await expect(tile.getByText('Hidden from outgoing copies', { exact: true })).toBeVisible()
    await expect(page.locator('#media-2').getByText('Hidden from outgoing copies', { exact: true })).toHaveCount(0)
    await expect(page.locator('.media-remote-badge')).toHaveCount(2)
    await expect(tile.getByText('Remote only', { exact: true })).toBeVisible()
    await expect(tile.locator('img')).toHaveAttribute('src', /\/archive\/thumb\//)
    expect(gets).toEqual([])

    const link = tile.getByRole('link', { name: 'Open image 1 at full size' })
    const href = await link.getAttribute('href')
    await link.click()
    const preview = page.getByRole('dialog', { name: 'Artwork preview' })
    await expect(preview).toBeVisible()
    await expect(preview.getByRole('link', { name: 'Open original in new tab' })).toHaveAttribute('href', href!)
    await expect.poll(() => preview.locator('img').evaluate((img: HTMLImageElement) => img.naturalHeight)).toBe(19)
    expect(gets).toEqual(['/art/' + hiddenKey])
    for (const path of blobs) await expect(readFile(path)).rejects.toMatchObject({ code: 'ENOENT' })

    await page.goto(url + '/app/posts/' + postId)
    const phoneTile = page.locator('.app-media-item').first()
    await expect(phoneTile.getByText('Hidden from outgoing copies', { exact: true })).toBeVisible()
    await expect(phoneTile.getByRole('link', { name: 'Open image 1 at full size' })).toHaveAttribute('href', href!)
    await expect(phoneTile.locator('img')).toHaveAttribute('src', /\/archive\/thumb\//)
    expect(gets).toEqual(['/art/' + hiddenKey])
  } finally {
    if (child) await stopServer(child)
    await new Promise<void>((resolve, reject) => s3.close((error) => error ? reject(error) : resolve()))
  }
})

test('single image compression submits native JPEG quality and reveals only the changed preview', async ({ page }) => {
  const postId = await browserPost('Compression reveal test', [19, 23])
  const path = '/posts/' + postId
  await page.addInitScript(() => localStorage.setItem('nujijushi.thumbnails-only', 'true'))
  const requests = new Set<string>()
  page.on('request', (request) => {
    if (request.resourceType() === 'image') requests.add(new URL(request.url()).pathname)
  })
  await signIn(page, path)
  await trackArtworkReveals(page)
  const openCompression = async () => {
    const options = await imageCompression(page, 2)
    await options.getByLabel('Mode').selectOption('quality')
    return options
  }
  const options = await openCompression()
  const quality = options.getByRole('spinbutton', { name: 'JPEG quality' })
  await expect(quality).toHaveValue('85')
  const compress = options.getByRole('button', { name: 'Compress', exact: true })
  await quality.fill('101')
  expect(await quality.evaluate((input: HTMLInputElement) => input.validity.rangeOverflow)).toBeTruthy()
  await quality.fill('67')
  const scrubHandle = options.locator('.scrub-field__handle')
  await scrubHandle.scrollIntoViewIfNeeded()
  const handle = await scrubHandle.boundingBox()
  expect(handle).not.toBeNull()
  const x = handle!.x + handle!.width / 2
  const y = handle!.y + handle!.height / 2
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x + 16, y, { steps: 4 })
  await page.mouse.up()
  await expect(quality).toHaveValue('75')
  const submitted = page.waitForRequest((request) => request.url().endsWith(`/api/v1/posts/${postId}/media`)
    && request.method() === 'POST')
  await compress.click()
  expect(new URLSearchParams((await submitted).postData() ?? '').get('quality')).toBe('75')

  const tile = page.locator('#media-2')
  await expect(tile.locator('.artwork-hover-info')).toContainText('jpg')
  await expect.poll(() => artworkReveals(page)).toEqual(['media-2'])
  await expect(tile.locator('.refine-frame')).toHaveCount(0)
  await expect(tile.getByRole('link', { name: 'Open image 2 at full size' })).toBeVisible()
  await expect(tile.locator('img')).toHaveAttribute('src', /^\/thumb\//)
  expect([...requests].filter((url) => url.startsWith('/media/'))).toEqual([])

  const duplicate = await openCompression()
  await duplicate.getByRole('spinbutton', { name: 'JPEG quality' }).fill('75')
  await duplicate.getByRole('button', { name: 'Compress', exact: true }).click()
  await expect(page.locator('#media-tools .post-job-status')).toContainText('The gallery already has this compressed image')
  await expect(tile.locator('.refine-frame')).toHaveCount(0)
  expect(await artworkReveals(page)).toEqual(['media-2'])

  const jobId = 100005
  const failure = browserJob(jobId, { kind: 'compress_media', state: 'failed', active: false,
    message: 'Compression fixture failed', post_id: postId, progress: 0, total: 1, percent: 0, track: false })
  let accepted = false
  await page.route(`**/api/v1/posts/${postId}`, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    await route.fulfill({ response, json: accepted ? { ...data, merge_job: failure } : data })
  })
  await page.route(`**/api/v1/posts/${postId}/media`, (route) => {
    accepted = true
    return route.fulfill({ status: 202, json: { location: path, message: 'Image compression queued', job_ids: [jobId] } })
  })
  await page.route(`**/api/v1/jobs/${jobId}/status`, (route) => route.fulfill({ json: failure }))
  await duplicate.getByRole('button', { name: 'Compress', exact: true }).click()
  await expect(tile.getByRole('alert')).toHaveText('Compression fixture failed')
  await expect(page.locator('#media-tools .post-job-status')).toContainText('Compression fixture failed')
  expect(await artworkReveals(page)).toEqual(['media-2'])
})

test('an oversized video can be fitted to Telegram and undone', async ({ page }) => {
  const postId = await browserVideoPost('Video fit test')
  const path = '/posts/' + postId
  const jobId = 100007
  let base: PostDetailPage | undefined
  let video: Media | undefined
  let phase: 'initial' | 'compressing' | 'compressed' | 'restored' = 'initial'
  const job = (changes: Partial<Job>) => browserJob(jobId, {
    kind: 'compress_video', kind_label: 'compress video', post_id: postId, ...changes,
  })
  const data = () => {
    const next = structuredClone(base!)
    if (phase === 'compressing') {
      next.merge_job = job({ state: 'running', progress: 1, total: 2, percent: 50, message: 'Fitting video to Telegram' })
    }
    if (phase === 'compressed') {
      const item = next.media.find((entry) => entry.id === video!.id)!
      item.compressed = true
      item.can_compress_video = false
      item.over_upload_limit = false
      next.merge_job = job({ state: 'done', active: false, progress: 2, total: 2, percent: 100, message: 'Video fitted to Telegram' })
    }
    if (phase === 'restored') {
      const item = next.media.find((entry) => entry.id === video!.id)!
      item.compressed = false
      item.can_compress_video = true
      item.over_upload_limit = true
      next.merge_job = null
    }
    return next
  }

  await page.route(`**/api/v1/posts/${postId}`, async (route) => {
    if (route.request().method() === 'POST') return route.fallback()
    const response = await route.fetch()
    const fetched = await response.json() as PostDetailPage
    if (!base) {
      base = fetched
      video = base.media.find((item) => item.is_video)
      expect(video, 'imported video media').toBeTruthy()
      video!.can_compress = false
      video!.can_compress_video = true
      video!.over_upload_limit = true
    }
    await route.fulfill({ response, json: data() })
  })
  await page.route(`**/api/v1/posts/${postId}/media`, (route) => {
    const body = new URLSearchParams(route.request().postData() ?? '')
    if (body.get('action') === 'compress_video') {
      phase = 'compressing'
      return route.fulfill({ status: 202, json: { location: path, message: 'Video compression queued', job_ids: [jobId] } })
    }
    if (body.get('action') === 'undo_compression') {
      phase = 'restored'
      return route.fulfill({ json: { location: path, message: 'Media restored', job_ids: [] } })
    }
    return route.fallback()
  })
  let finish = false
  await page.route(`**/api/v1/jobs/${jobId}/status`, (route) => {
    if (!finish) {
      return route.fulfill({ json: job({ state: 'running', progress: 1, total: 2, percent: 50, message: 'Fitting video to Telegram' }) })
    }
    phase = 'compressed'
    return route.fulfill({
      json: job({ state: 'done', active: false, progress: 2, total: 2, percent: 100, message: 'Video fitted to Telegram' }),
    })
  })

  await signIn(page, path)
  const videoTile = page.locator('#media-2')
  const videoOptions = async () => imageCompression(page, 2, 'Video')

  const warning = videoTile.locator('.artwork-warning')
  await expect(warning).toBeVisible()
  await warning.hover()
  await expect(warning.locator('.artwork-tooltip')).toContainText("Video exceeds Telegram's upload limit")
  await expect(warning.locator('.artwork-tooltip')).toHaveCSS('opacity', '1')
  // JPEG controls remain on still images only.
  const imagePanel = await imageCompression(page, 1)
  await expect(imagePanel.getByText('Compress image', { exact: true })).toBeVisible()
  await expect(imagePanel.getByRole('button', { name: 'Fit video to Telegram', exact: true })).toHaveCount(0)

  let options = await videoOptions()
  await expect(options.getByText('Creates an H.264/AAC MP4', { exact: false })).toBeVisible()
  await expect(options.getByLabel('JPEG quality')).toHaveCount(0)
  await expect(options.getByText('Compress image', { exact: true })).toHaveCount(0)
  const submitted = page.waitForRequest((request) => request.url().endsWith(`/api/v1/posts/${postId}/media`)
    && request.method() === 'POST')
  await options.getByRole('button', { name: 'Fit video to Telegram', exact: true }).click()
  const compressBody = new URLSearchParams((await submitted).postData() ?? '')
  expect(compressBody.get('action')).toBe('compress_video')
  expect(compressBody.get('media_id')).toBe(String(video!.id))
  expect(compressBody.get('gallery_version')).toBe(base!.gallery_version)
  expect(compressBody.get('csrf')).toBeTruthy()

  const status = page.locator('#media-tools .post-job-status')
  await expect(status).toContainText('Fitting video to Telegram')
  await expect(status).toContainText('1/2')
  await expect(options.getByRole('button', { name: 'Fit video to Telegram', exact: true })).toBeDisabled()
  finish = true
  await expect(status).toContainText('Video fitted to Telegram', { timeout: 5000 })
  options = await videoOptions()
  await expect(videoTile.locator('.artwork-warning')).toHaveCount(0)
  const undone = page.waitForRequest((request) => request.url().endsWith(`/api/v1/posts/${postId}/media`)
    && request.method() === 'POST')
  await options.getByRole('button', { name: 'Undo compression', exact: true }).click()
  const undoBody = new URLSearchParams((await undone).postData() ?? '')
  expect(undoBody.get('action')).toBe('undo_compression')
  expect(undoBody.get('media_id')).toBe(String(video!.id))
  expect(undoBody.get('gallery_version')).toBe(base!.gallery_version)
  await expect(videoTile.getByRole('button', { name: 'Undo compression', exact: true })).toHaveCount(0)
  await expect(videoTile.locator('.artwork-warning')).toBeVisible()
})


test('queue and job tables keep rows compact and scroll with the page', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  cli('channel', 'add', 'layout-test', '@layout_test_channel', '--no-verify')
  for (const post of [50, 51, 52]) cli('queue', 'add', String(post), '--channel', 'layout-test')
  await signIn(page, '/channels')
  await page.getByRole('row', { name: /layout-test/ }).getByRole('link', { name: 'View queue' }).click()
  await expect(page).toHaveURL(/\/channels\/\d+\/queue/)

  const table = page.getByRole('table', { name: 'Channel queue' })
  const rows = table.locator('tbody tr')
  await expect(rows).toHaveCount(3)
  const heights = await rows.evaluateAll((elements) => elements.map((element) => element.getBoundingClientRect().height))
  expect(Math.max(...heights), 'queue row height').toBeLessThan(70)

  const region = page.getByRole('region', { name: 'Channel queue' })
  expect(await region.evaluate((element) => element.scrollHeight - element.clientHeight), 'queue inner scroll').toBeLessThan(2)
  for (const column of [8, 9]) {
    const cells = await table.locator('tbody tr td:nth-child(' + column + ')').allInnerTexts()
    expect(cells).toHaveLength(3)
    for (const text of cells) expect(text, 'column ' + column).not.toContain('\n')
  }

  await page.getByRole('link', { name: 'jobs', exact: true }).click()
  const jobRegion = page.getByRole('region', { name: 'Job history' })
  await expect(jobRegion.locator('tbody tr').first()).toBeVisible()
  expect(await jobRegion.evaluate((element) => element.scrollHeight - element.clientHeight), 'jobs inner scroll').toBeLessThan(2)
  for (const dataRole of ['age', 'elapsed']) {
    const cells = jobRegion.locator(`[data-role="${dataRole}"]`)
    await expect(cells.first()).toHaveCSS('white-space', 'nowrap')
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(1440)
})

test('job history keeps equal row heights and column widths with verbose results', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const running = browserJob(200004, { progress: 1234, total: 5678, elapsed_secs: 122 })
  const jobs = [
    running,
    browserJob(200003, { state: 'done', active: false, track: false, elapsed_secs: 1, message: 'Imported' }),
    browserJob(200002, { state: 'done', active: false, elapsed_secs: 3, kind: 'storage_prune',
      kind_label: 'reclaim mirrored media', message: 'A verbose result.\n' + 'X'.repeat(1024),
      payload: 'A very long target '.repeat(30),
      related: { channel: { id: 1, title: 'An unusually long channel name '.repeat(8) }, post_id: 1, watch: null },
    }),
    browserJob(200001, { state: 'failed', active: false, retryable: true, elapsed_secs: 7,
      message: 'Import failed.\n' + 'A long error message. '.repeat(40), payload: '/tmp/' + 'x'.repeat(400),
    }),
  ]
  await page.route(/\/api\/v1\/jobs\?/, (route) => route.fulfill({ json: { jobs, parallel: 2, waiting: 0, next_cursor: null } }))
  await page.route('**/api/v1/jobs/200004/status', (route) => route.fulfill({ json: running }))
  await signIn(page, '/jobs')

  const table = page.getByRole('table', { name: 'Job history' })
  const heights = () => table.locator('tbody tr').evaluateAll((rows) => rows.map((row) => row.getBoundingClientRect().height))
  const target = table.locator('[data-job="200002"] .job-related')
  const linksFitTarget = () => target.evaluate((group) => {
    const { right } = group.getBoundingClientRect()
    return [...group.querySelectorAll('a')].every((link) => link.getBoundingClientRect().right <= right + 1)
  })
  await expect(table.locator('tbody tr')).toHaveCount(jobs.length)
  const rowHeights = await heights()
  expect(new Set(rowHeights).size, `row heights: ${rowHeights}`).toBe(1)
  expect(rowHeights[0]).toBeLessThan(50)
  const columns = await table.locator('thead th').evaluateAll((headers) =>
    Object.fromEntries(headers.map((header) => [header.textContent?.trim(), header.getBoundingClientRect().width])))
  expect(columns.state).toBeGreaterThan(70)
  expect(columns.kind).toBeGreaterThan(95)
  expect(columns.progress).toBeGreaterThan(80)
  expect(columns.result).toBeLessThan(420)
  await expect(table.getByRole('button', { name: /retry/i })).toBeVisible()
  await expect(table.getByRole('link', { name: 'Post #1', exact: true })).toBeVisible()
  expect(await linksFitTarget()).toBe(true)

  await page.setViewportSize({ width: 390, height: 844 })
  expect(new Set(await heights()).size).toBe(1)
  expect(await linksFitTarget()).toBe(true)
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390)
})

test('semantic search and more like this render normal cards and restore the grid', async ({ page }) => {
  const first = await browserPost('Semantic First', [17])
  const second = await browserPost('Semantic Second', [21])
  let baseCards: Card[] = []
  const queries: string[] = []
  await page.route(/\/api\/v1\/posts(?:\?|$)/, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.embeddings_enabled = true
    baseCards = data.cards
    await route.fulfill({ response, json: data })
  })
  const ordered = () => {
    const byId = new Map(baseCards.map((card) => [card.id, card]))
    return [byId.get(second), byId.get(first)].filter((card): card is Card => Boolean(card))
  }
  await page.route(/\/api\/v1\/embeddings\/search\?/, async (route) => {
    const query = new URL(route.request().url()).searchParams.get('q') ?? ''
    queries.push(query)
    if (query === 'empty') {
      await route.fulfill({ json: { cards: [], model: 'mock-model', dimensions: 2 } })
    } else if (query === 'broken') {
      await route.fulfill({ status: 503, json: { error: 'Cannot reach the embedding sidecar.' } })
    } else {
      await route.fulfill({ json: { cards: ordered(), model: 'mock-model', dimensions: 2 } })
    }
  })
  await signIn(page, '/posts')
  const semantic = page.locator('.semantic-search')
  await expect(semantic).toBeVisible()
  const input = semantic.locator('input[type="search"]')
  await input.fill('warm sunset')
  await semantic.getByRole('button', { name: 'Search by meaning' }).click()
  const results = page.locator('.semantic-results')
  await expect(results).toBeVisible()
  await expect(results.locator('[data-post-card]')).toHaveCount(2)
  await expect(results.locator('.post-card-title')).toHaveText(['Semantic Second', 'Semantic First'])
  await expect(page.locator('[data-post-card]')).toHaveCount(2)
  await expect(page.locator('[data-post-pick]')).toHaveCount(0)

  await input.fill('empty')
  await semantic.getByRole('button', { name: 'Search by meaning' }).click()
  await expect(results.locator('[data-semantic-empty]')).toContainText('No artwork matches')
  await input.fill('broken')
  await semantic.getByRole('button', { name: 'Search by meaning' }).click()
  await expect(results.getByRole('alert')).toContainText('Cannot reach the embedding sidecar.')
  expect(queries).toEqual(['warm sunset', 'empty', 'broken'])

  await semantic.getByRole('button', { name: 'Clear semantic search' }).click()
  await expect(results).toHaveCount(0)
  await expect(input).toHaveValue('')
  await expect(page.locator(`[data-post-card="${first}"] [data-post-pick]`)).toBeVisible()
  await expect(page.locator('.post-toolbar')).toBeVisible()

  let similarCards: Card[] = []
  let similarIndexed = false
  await page.route(/\/api\/v1\/posts\/\d+\/similar\?/, async (route) => {
    await route.fulfill({ json: { cards: similarCards, indexed: similarIndexed } })
  })
  await page.route(/\/api\/v1\/posts\/\d+$/, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.embeddings_enabled = true
    await route.fulfill({ response, json: data })
  })
  await page.goto(base + '/posts/' + first)
  const similar = page.locator('.more-like-this')
  await expect(similar).toBeVisible()
  await expect(similar.getByRole('heading', { name: 'More like this' })).toBeVisible()
  await expect(similar.locator('[data-more-like-not-indexed]')).toContainText('Not indexed yet')

  similarIndexed = true
  similarCards = ordered().filter((card) => card.id !== second)
  await page.goto(base + '/posts/' + second)
  await expect(similar.locator('[data-post-card]')).toHaveCount(1)
  await expect(similar.locator('.post-card-title')).toHaveText(['Semantic First'])
})

test('owner creates named admins and limited admins only see allowed screens and actions', async ({ browser, context, page }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await signIn(page, '/access')
  await expect(page.getByRole('heading', { name: 'Admin access' })).toBeVisible()
  await expect(page.locator('.desktop-nav').getByRole('link', { name: 'access', exact: true })).toHaveClass(/active/)
  await expect(page.locator('.desktop-nav').getByRole('link', { name: 'users', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Create admin' })).toBeDisabled()

  await page.getByLabel('Label', { exact: true }).fill('Night curator')
  await page.getByRole('checkbox', { name: /Curate/ }).check()
  await page.getByRole('button', { name: 'Create admin' }).click()
  const tokenPanel = page.locator('.access-token')
  await expect(tokenPanel).toBeVisible()
  await expect(tokenPanel).toContainText('Shown once')
  await expect(tokenPanel).toContainText('Copy this token now')
  const curatorToken = (await page.locator('[data-new-admin-token]').innerText()).trim()
  expect(curatorToken).toMatch(/^[a-f0-9]{64}$/)
  await tokenPanel.getByRole('button', { name: 'Copy token' }).click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(curatorToken)
  const curatorRow = page.locator('tr', { hasText: 'Night curator' })
  await expect(curatorRow).toContainText('View')
  await expect(curatorRow).toContainText('Curate')
  await expect(curatorRow).toContainText('Active')
  await expect(curatorRow).toContainText('0')
  await expect(page.locator('table')).not.toContainText(curatorToken)

  await page.getByLabel('Label', { exact: true }).fill('Quiet viewer')
  await page.getByRole('checkbox', { name: /Curate/ }).uncheck()
  await page.getByRole('button', { name: 'Create admin' }).click()
  await expect(tokenPanel).toContainText('Quiet viewer')
  const viewerToken = (await page.locator('[data-new-admin-token]').innerText()).trim()
  expect(viewerToken).toMatch(/^[a-f0-9]{64}$/)
  expect(viewerToken).not.toBe(curatorToken)
  const viewerRow = page.locator('tr', { hasText: 'Quiet viewer' })
  await expect(viewerRow).toContainText('View')
  await expect(viewerRow).not.toContainText('Curate')
  await expect(page.locator('tbody tr')).toHaveCount(2)
  await expect(page.locator('tbody tr', { hasText: 'Owner' })).toHaveCount(0)

  const curatorContext = await browser.newContext()
  try {
    const curator = await curatorContext.newPage()
    await signInWith(curator, '/', curatorToken)
    const nav = curator.locator('.desktop-nav')
    await expect(nav.getByRole('link', { name: 'posts', exact: true })).toBeVisible()
    await expect(nav.getByRole('link', { name: 'settings', exact: true })).toBeVisible()
    await expect(nav.getByRole('link', { name: 'import', exact: true })).toHaveCount(0)
    await expect(nav.getByRole('link', { name: 'access', exact: true })).toHaveCount(0)
    await expect(nav.getByRole('link', { name: 'users', exact: true })).toHaveCount(0)

    await curator.evaluate(() => {
      history.pushState(null, '', '/access')
      dispatchEvent(new PopStateEvent('popstate'))
    })
    await expect(curator.getByRole('heading', { name: 'Access denied' })).toBeVisible()
    await expect(curator.locator('[data-access-denied]')).toContainText('Only the owner can manage admin accounts and bot users.')
    const forbidden = await curator.goto(base + '/access')
    expect(forbidden?.status()).toBe(403)
    await expect(curator.locator('body')).toContainText('Only the owner')

    await curator.goto(base + '/posts')
    await expect(curator.getByRole('button', { name: 'Select all loaded' })).toBeVisible()
    await curator.goto(base + '/posts/1')
    await expect(curator.locator('.post-fields input[name="title"]')).toBeEnabled()
    await expect(curator.getByRole('link', { name: 'Delete post…' })).toBeVisible()
    await expect(curator.locator('form[action$="/posts/1/queue"] button[type="submit"]')).toBeDisabled()

    await curator.goto(base + '/channels/1/queue')
    await expect(curator.getByRole('button', { name: 'Flush queue' })).toBeDisabled()
    await expect(curator.locator('form[action$="/channels/1/schedule"] button')).toBeDisabled()

    await curator.goto(base + '/channels')
    await expect(curator.getByRole('button', { name: 'Create channel' })).toBeDisabled()

    await curator.goto(base + '/settings')
    await expect(curator.locator('#configuration')).toHaveCount(0)
    await expect(curator.locator('#approval-model')).toHaveCount(0)
    await expect(curator.getByRole('navigation', { name: 'Settings sections' })
      .getByRole('link', { name: 'Configuration' })).toHaveCount(0)
    await expect(curator.getByRole('navigation', { name: 'Settings sections' })
      .getByRole('link', { name: 'Approval model' })).toHaveCount(0)
    await expect(curator.getByRole('button', { name: 'Retrain approval model' })).toHaveCount(0)
    await expect(curator.getByRole('button', { name: 'Save defaults' })).toBeDisabled()
    await expect(curator.getByRole('button', { name: 'Preview reclamation' })).toBeDisabled()
    await expect(curator.getByRole('button', { name: 'Reindex visual checks' })).toBeEnabled()

    await curator.goto(base + '/channels/1/edit')
    await expect(curator.getByRole('heading', { name: 'Access denied' })).toBeVisible()
    await expect(curator.locator('[data-access-denied]')).toContainText('Channel editing needs the channels permission.')
  } finally {
    await curatorContext.close()
  }

  const viewerContext = await browser.newContext()
  try {
    const viewer = await viewerContext.newPage()
    await signInWith(viewer, '/', viewerToken)
    const nav = viewer.locator('.desktop-nav')
    await expect(nav.getByRole('link', { name: 'posts', exact: true })).toBeVisible()
    await expect(nav.getByRole('link', { name: 'channels', exact: true })).toBeVisible()
    await expect(nav.getByRole('link', { name: 'settings', exact: true })).toHaveCount(0)
    await expect(nav.getByRole('link', { name: 'import', exact: true })).toHaveCount(0)
    await expect(nav.getByRole('link', { name: 'access', exact: true })).toHaveCount(0)
    await expect(nav.getByRole('link', { name: 'users', exact: true })).toHaveCount(0)

    const settingsPage = await viewer.goto(base + '/settings')
    expect(settingsPage?.status()).toBe(200)
    await expect(viewer.getByRole('heading', { name: 'Access denied' })).toBeVisible()
    await expect(viewer.locator('[data-access-denied]')).toContainText('Settings needs the settings, storage, or curate permission.')

    await viewer.goto(base + '/posts')
    await expect(viewer.locator('#bulk')).toHaveAttribute('data-requires-permission', 'curate')
    await expect(viewer.locator('#bulk .permission-note')).toContainText('curate permission')
    await expect(viewer.locator('#bulk [data-post-pick]').first()).toBeDisabled()
    await viewer.goto(base + '/posts/1')
    await expect(viewer.locator('.post-fields input[name="title"]')).toBeDisabled()
    await expect(viewer.getByRole('link', { name: 'Delete post…' })).toHaveCount(0)
    await expect(viewer.locator('.post-state-menu')).toHaveCount(0)
    await expect(viewer.locator('form[action$="/posts/1/queue"] button[type="submit"]')).toBeDisabled()
  } finally {
    await viewerContext.close()
  }

  await viewerRow.getByRole('button', { name: 'Disable', exact: true }).click()
  await viewerRow.getByRole('button', { name: 'Disable', exact: true }).click()
  await expect(viewerRow).toContainText('Disabled')
  await expect(viewerRow.getByRole('button', { name: 'Enable', exact: true })).toBeVisible()
  await viewerRow.getByRole('button', { name: 'Enable', exact: true }).click()
  await expect(viewerRow).toContainText('Active')

  await curatorRow.getByRole('button', { name: 'Revoke sessions', exact: true }).click()
  await curatorRow.getByRole('button', { name: 'Revoke sessions', exact: true }).click()
  await expect(page.getByText('Revoked 1 session for "Night curator"')).toBeVisible()
  await expect(curatorRow.locator('td').nth(3)).toHaveText('0')
})
