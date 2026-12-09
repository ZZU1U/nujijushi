/**
 * One clock for the admin and the phone app: 24-hour times, no locale drift.
 *
 * Channel-scoped pages pass the channel's zone so a scheduled slot reads the
 * same for everyone; `formatDateTime`/`formatShortDateTime` are the viewer's
 * own zone and are labelled as local where both appear on one page.
 */

const FIELDS = {
  year: 'numeric', month: '2-digit', day: '2-digit',
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
} as const

const localParts = new Intl.DateTimeFormat('en-CA', FIELDS)
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']
const WEEKDAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']

type Parts = Record<'year' | 'month' | 'day' | 'hour' | 'minute', string>

function date(value: string | null | undefined): Date | null {
  if (!value) return null
  const parsed = new Date(value)
  return Number.isNaN(parsed.getTime()) ? null : parsed
}

function parts(value: Date, timeZone?: string): Parts {
  try {
    const format = timeZone ? new Intl.DateTimeFormat('en-CA', { ...FIELDS, timeZone }) : localParts
    return Object.fromEntries(format.formatToParts(value)
      .filter((part) => part.type !== 'literal')
      .map((part) => [part.type, part.value])) as Parts
  } catch {
    return Object.fromEntries(localParts.formatToParts(value)
      .filter((part) => part.type !== 'literal')
      .map((part) => [part.type, part.value])) as Parts
  }
}

function dayNumber(part: Parts) {
  return Date.UTC(Number(part.year), Number(part.month) - 1, Number(part.day))
}

function clock(part: Parts) {
  return `${part.hour}:${part.minute}`
}

function stamp(part: Parts, currentYear: string, withYear: boolean) {
  const year = withYear || part.year !== currentYear ? ' ' + part.year : ''
  return `${Number(part.day)} ${MONTHS[Number(part.month) - 1]}${year}, ${clock(part)}`
}

/** `29 Nov 2026, 21:03` in the viewer's timezone. */
export function formatDateTime(value: string | null | undefined): string {
  const parsed = date(value)
  return parsed ? stamp(parts(parsed), '', true) : '—'
}

/** `29 Nov 2026, 21:03` in a given IANA zone. */
export function formatDateTimeInZone(value: string | null | undefined, timeZone: string): string {
  const parsed = date(value)
  return parsed ? stamp(parts(parsed, timeZone), '', true) : '—'
}

/** `29 Nov, 21:03` for dense tables and cards; the year only when it is not this year. */
export function formatShortDateTime(value: string | null | undefined, now: Date = new Date()): string {
  const parsed = date(value)
  return parsed ? stamp(parts(parsed), parts(now).year, false) : '—'
}

/** Compact form in a given IANA zone. */
export function formatShortDateTimeInZone(value: string | null | undefined, timeZone: string, now: Date = new Date()): string {
  const parsed = date(value)
  return parsed ? stamp(parts(parsed, timeZone), parts(now, timeZone).year, false) : '—'
}

/**
 * `21:12` later today, `Mon 21:12` within a week, `20 Nov, 21:12` for past
 * slots and dates further out — all in the channel's zone.
 */
export function formatChannelSlot(value: string | null | undefined, timeZone: string | undefined, now: Date) {
  const parsed = date(value)
  if (!parsed) return '—'
  const slot = parts(parsed, timeZone)
  const current = parts(now, timeZone)
  const days = Math.round((dayNumber(slot) - dayNumber(current)) / 86_400_000)
  const time = clock(slot)
  if (days === 0) return parsed.getTime() >= now.getTime() ? time : `${Number(slot.day)} ${MONTHS[Number(slot.month) - 1]}, ${time}`
  if (days > 0 && days <= 6) {
    const weekday = WEEKDAYS[new Date(dayNumber(slot)).getUTCDay()]
    return `${weekday} ${time}`
  }
  return stamp(slot, current.year, false)
}

function duration(milliseconds: number) {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000))
  if (seconds < 60) return `${seconds}s`
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) return `${minutes}m`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return `${hours}h ${String(minutes % 60).padStart(2, '0')}m`
  const days = Math.floor(hours / 24)
  return `${days}d ${hours % 24}h`
}

export function formatElapsed(seconds: number | null | undefined) {
  if (seconds == null) return '—'
  if (seconds >= 60 && seconds < 3600) {
    return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, '0')}s`
  }
  return duration(seconds * 1000)
}

/** `in 2h 35m`, or `due now` once the instant passes. */
export function formatCountdown(value: string | null | undefined, now: Date) {
  const parsed = date(value)
  if (!parsed) return ''
  const delta = parsed.getTime() - now.getTime()
  return delta <= 0 ? 'due now' : `in ${duration(delta)}`
}
