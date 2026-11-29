import { useEffect, useState } from 'react'

const localDateTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
const compactParts = new Intl.DateTimeFormat('en-CA', {
  year: 'numeric', month: '2-digit', day: '2-digit',
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
})

function date(value: string | null | undefined): Date | null {
  if (!value) return null
  const parsed = new Date(value)
  return Number.isNaN(parsed.getTime()) ? null : parsed
}

function parts(value: Date, timeZone?: string) {
  try {
    const format = timeZone ? new Intl.DateTimeFormat('en-CA', {
      timeZone, year: 'numeric', month: '2-digit', day: '2-digit',
      hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
    }) : compactParts
    return Object.fromEntries(format.formatToParts(value)
      .filter((part) => part.type !== 'literal')
      .map((part) => [part.type, part.value]))
  } catch {
    return Object.fromEntries(compactParts.formatToParts(value)
      .filter((part) => part.type !== 'literal')
      .map((part) => [part.type, part.value]))
  }
}

function dayNumber(part: Record<string, string>) {
  return Date.UTC(Number(part.year), Number(part.month) - 1, Number(part.day))
}

/** `Nov 29, 2026, 3:15 PM` in the viewer's timezone. */
export function formatDateTime(value: string | null | undefined) {
  const parsed = date(value)
  return parsed ? localDateTime.format(parsed) : '—'
}

/** `11-29 15:15` in the viewer's timezone, for dense tables and cards. */
export function formatShortDateTime(value: string | null | undefined) {
  const parsed = date(value)
  if (!parsed) return '—'
  const p = parts(parsed)
  return `${p.month}-${p.day} ${p.hour}:${p.minute}`
}

/** `16:15` today, `Tue 16:15` within a week, `12-02 16:15` beyond, in the channel's zone. */
export function formatChannelSlot(value: string | null | undefined, timeZone: string | undefined, now: Date) {
  const parsed = date(value)
  if (!parsed) return '—'
  const slot = parts(parsed, timeZone)
  const current = parts(now, timeZone)
  const days = Math.round((dayNumber(slot) - dayNumber(current)) / 86_400_000)
  const time = `${slot.hour}:${slot.minute}`
  if (days <= 0) return time
  if (days <= 6) {
    const weekday = new Intl.DateTimeFormat('en-US', { timeZone, weekday: 'short' }).format(parsed)
    return `${weekday} ${time}`
  }
  return `${slot.month}-${slot.day} ${time}`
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

/** `in 2h 35m`, or `due now` once the instant passes. */
export function formatCountdown(value: string | null | undefined, now: Date) {
  const parsed = date(value)
  if (!parsed) return ''
  const delta = parsed.getTime() - now.getTime()
  return delta <= 0 ? 'due now' : `in ${duration(delta)}`
}

/** Re-render relative labels while a page stays open. */
export function useNow(intervalMs = 10_000) {
  const [now, setNow] = useState(() => new Date())
  useEffect(() => {
    const tick = () => setNow(new Date())
    const timer = window.setInterval(tick, intervalMs)
    const onVisible = () => { if (!document.hidden) tick() }
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [intervalMs])
  return now
}
