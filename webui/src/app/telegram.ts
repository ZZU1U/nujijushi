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

const themeMap: [keyof TelegramThemeParams, string][] = [
  ['bg_color', '--bg'],
  ['secondary_bg_color', '--panel'],
  ['section_bg_color', '--panel-2'],
  ['text_color', '--text'],
  ['hint_color', '--muted'],
  ['link_color', '--accent'],
  ['accent_text_color', '--accent'],
  ['button_color', '--accent'],
  ['header_bg_color', '--app-header'],
  ['section_separator_color', '--line'],
  ['destructive_text_color', '--err'],
]

function applyTheme(app: TelegramWebApp) {
  const root = document.documentElement
  root.dataset.theme = app.colorScheme === 'light' ? 'light' : 'dark'
  const theme = app.themeParams ?? {}
  for (const [key, variable] of themeMap) {
    const value = theme[key]
    if (value) root.style.setProperty(variable, value)
  }
  const background = theme.bg_color ?? (app.colorScheme === 'light' ? '#ffffff' : '#0b0d10')
  try {
    app.setHeaderColor?.(theme.header_bg_color ?? background)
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
