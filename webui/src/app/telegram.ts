// Minimal Telegram Mini App bridge. The official SDK is loaded from
// telegram.org; every method is optional so the browser build still works.

export interface TelegramThemeParams {
  bg_color?: string
  secondary_bg_color?: string
  section_bg_color?: string
  text_color?: string
  hint_color?: string
  link_color?: string
  button_color?: string
  button_text_color?: string
  header_bg_color?: string
  accent_text_color?: string
  destructive_text_color?: string
  section_separator_color?: string
}

export interface TelegramBackButton {
  isVisible: boolean
  show(): void
  hide(): void
  onClick(callback: () => void): void
  offClick(callback: () => void): void
}

export interface TelegramWebApp {
  initData: string
  initDataUnsafe?: { start_param?: string }
  colorScheme?: 'light' | 'dark'
  themeParams?: TelegramThemeParams
  ready?(): void
  expand?(): void
  close?(): void
  onEvent?(event: string, callback: () => void): void
  setHeaderColor?(color: string): void
  setBackgroundColor?(color: string): void
  disableVerticalSwipes?(): void
  BackButton?: TelegramBackButton
}

declare global {
  interface Window {
    Telegram?: { WebApp?: TelegramWebApp }
  }
}

export function telegram(): TelegramWebApp | undefined {
  return window.Telegram?.WebApp
}

/** A launch is only a navigation hint. Never use it to pick a user, role or route. */
export function artistLaunch(app: TelegramWebApp | undefined) {
  if (!app?.initData) return null
  const query = new URLSearchParams(location.search)
  const start = new URLSearchParams(app.initData).get('start_param')
    ?? app.initDataUnsafe?.start_param ?? query.get('tgWebAppStartParam') ?? query.get('startapp')
  const match = start?.match(/^artist_([1-9]\d*)_([1-9]\d*)$/)
  if (!match || !Number.isSafeInteger(Number(match[1])) || !Number.isSafeInteger(Number(match[2]))) return null
  return { start, channel: match[1], artist: match[2] }
}

function applyTheme(app: TelegramWebApp) {
  const root = document.documentElement
  root.dataset.theme = app.colorScheme === 'light' ? 'light' : 'dark'
  // The Mini App shares the desktop admin's paper palette. Telegram's generic
  // theme colours stay on the client chrome only, next to our header and
  // background; they must not repaint the app's own controls and surfaces.
  const background = app.colorScheme === 'light' ? '#f7f1e6' : '#1b1712'
  try {
    app.setHeaderColor?.(background)
    app.setBackgroundColor?.(background)
  } catch {
    // Older Telegram versions reject unsupported colors; the CSS fallback is fine.
  }
}

export function setupTelegram(onBack: () => void): () => void {
  const app = telegram()
  if (!app) return () => {}
  try {
    app.ready?.()
    app.expand?.()
    app.disableVerticalSwipes?.()
  } catch {
    // Some clients expose the API but reject methods outside a real Mini App.
  }
  applyTheme(app)
  app.onEvent?.('themeChanged', () => applyTheme(app))
  const button = app.BackButton
  const handler = () => onBack()
  button?.onClick(handler)
  return () => {
    button?.offClick(handler)
  }
}

export function setBackButton(visible: boolean) {
  const button = telegram()?.BackButton
  if (!button) return
  if (visible) button.show()
  else button.hide()
}
