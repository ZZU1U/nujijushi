import { expect, test, type Page } from '@playwright/test'
import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { createHmac } from 'node:crypto'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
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

async function startServer(basePath: string) {
  const port = await localPort()
  const url = 'http://127.0.0.1:' + port + basePath
  const child = spawn(binary, ['serve', '--bind', '127.0.0.1:' + port], {
    env: { ...archiveEnv, NUJIJUSHI_WEB_BASE_PATH: basePath || '/' }, stdio: ['ignore', 'ignore', 'inherit'],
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

function telegramInitData(userId: number) {
  const authDate = Math.floor(Date.now() / 1000)
  const fields = new URLSearchParams({
    auth_date: String(authDate),
    query_id: 'AAHtest-query',
    user: JSON.stringify({ id: userId, first_name: 'Test', username: 'tester', language_code: 'en' }),
  })
  const check = [...fields.entries()]
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([key, value]) => key + '=' + value)
    .join('\n')
  const secret = createHmac('sha256', 'WebAppData').update(botToken).digest()
  const hash = createHmac('sha256', secret).update(check).digest('hex')
  fields.set('hash', hash)
  return fields.toString()
}

async function stubTelegram(page: Page, initData: string) {
  await page.addInitScript((raw) => {
    const noop = () => {}
    ;(window as unknown as { Telegram: unknown }).Telegram = {
      WebApp: {
        initData: raw,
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
      },
    }
  }, initData)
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
  cli('channel', 'add', 'art', '@local_app_channel', '--no-verify')
  const posts = join(directory, 'posts')
  await mkdir(posts)
  await Promise.all(Array.from({ length: 4 }, (_, index) =>
    writeFile(join(posts, 'app-post-' + index + '.png'), png(20 + index * 30))))
  cli('import', posts)
  cli('queue', 'add', '1', '--channel', 'art')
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

test('signs in with the admin token and browses posts', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/ui token/i).fill(token)
  await page.getByRole('button', { name: /unlock/i }).click()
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

test('signs in from Telegram initData and sends the bearer token', async ({ page }) => {
  const headers: Record<string, string> = {}
  page.on('request', (request) => {
    if (request.url().endsWith('/api/v1/dashboard')) headers.Authorization = request.headers()['authorization']
  })
  await stubTelegram(page, telegramInitData(1))
  await page.goto(base + '/app')
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()
  await expect(page.getByLabel(/ui token/i)).toHaveCount(0)
  await expect.poll(() => headers.Authorization).toMatch(/^Bearer /)
})

test('a guest sees the Telegram ID they must ask the owner to add', async ({ page }) => {
  await stubTelegram(page, telegramInitData(9))
  await page.goto(base + '/app')
  await expect(page.getByText(/This app is for archive admins/)).toBeVisible()
  await expect(page.getByText(/Telegram ID is 9/)).toBeVisible()
})

test('queue, import, and jobs screens render', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/ui token/i).fill(token)
  await page.getByRole('button', { name: /unlock/i }).click()
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()

  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Queues' })).toBeVisible()
  await page.locator('.app-channel').first().click()
  await expect(page.getByRole('heading', { name: 'art' })).toBeVisible()
  await expect(page.getByRole('button', { name: /publish now/i })).toBeVisible()

  await page.getByRole('link', { name: 'Import', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Import' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Start import' })).toBeVisible()

  await page.getByRole('link', { name: 'Jobs', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Jobs' })).toBeVisible()
})

test('queue actions refresh the queue', async ({ page }) => {
  await page.goto(base + '/app')
  await page.getByLabel(/ui token/i).fill(token)
  await page.getByRole('button', { name: /unlock/i }).click()
  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await page.locator('.app-channel').first().click()
  await page.getByRole('button', { name: 'Pin', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Unpin', exact: true })).toBeVisible()
})

test('the mobile layout has no horizontal overflow', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(base + '/app')
  await page.getByLabel(/ui token/i).fill(token)
  await page.getByRole('button', { name: /unlock/i }).click()
  await expect(page.getByRole('navigation', { name: /main navigation/i })).toBeVisible()
  await page.getByRole('link', { name: 'Queue', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Queues' })).toBeVisible()
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  expect(overflow).toBeLessThanOrEqual(1)
})
