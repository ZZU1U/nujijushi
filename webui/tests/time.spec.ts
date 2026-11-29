import { expect, test } from '@playwright/test'
import {
  formatChannelSlot,
  formatCountdown,
  formatDateTime,
  formatDateTimeInZone,
  formatShortDateTime,
  formatShortDateTimeInZone,
} from '../src/time'

const MOSCOW = 'Europe/Moscow'
const now = new Date('2026-11-29T18:00:00Z')

test('absolute timestamps are 24-hour and zone explicit', () => {
  expect(formatDateTimeInZone('2026-11-29T18:03:00Z', MOSCOW)).toBe('29 Nov 2026, 21:03')
  expect(formatDateTimeInZone('2026-11-29T18:03:00Z', 'UTC')).toBe('29 Nov 2026, 18:03')
  expect(formatDateTime('2026-11-29T18:03:00Z')).toMatch(/^\d{1,2} [A-Z][a-z]{2} \d{4}, \d{2}:\d{2}$/)
  expect(formatDateTime('2026-11-29T18:03:00Z')).not.toMatch(/AM|PM/)
  expect(formatDateTime(null)).toBe('—')
})

test('compact timestamps drop the year only when it is current', () => {
  expect(formatShortDateTimeInZone('2026-11-29T18:03:00Z', MOSCOW, new Date('2026-12-01T00:00:00Z')))
    .toBe('29 Nov, 21:03')
  expect(formatShortDateTimeInZone('2026-11-29T18:03:00Z', MOSCOW, new Date('2027-01-01T00:00:00Z')))
    .toBe('29 Nov 2026, 21:03')
  expect(formatShortDateTime('2026-11-29T18:03:00Z', new Date('2026-11-29T20:00:00Z')))
    .toMatch(/^\d{1,2} [A-Z][a-z]{2}, \d{2}:\d{2}$/)
})

test('channel slots show a bare time only for later today', () => {
  expect(formatChannelSlot('2026-11-29T19:30:00Z', MOSCOW, now)).toBe('22:30')
  expect(formatChannelSlot('2026-11-29T15:00:00Z', MOSCOW, now)).toBe('29 Nov, 18:00')
  expect(formatChannelSlot('2026-11-30T18:00:00Z', MOSCOW, now)).toBe('Mon 21:00')
  expect(formatChannelSlot('2026-12-02T18:00:00Z', MOSCOW, now)).toBe('Wed 21:00')
  expect(formatChannelSlot('2026-11-20T18:00:00Z', MOSCOW, now)).toBe('20 Nov, 21:00')
  expect(formatChannelSlot('2027-01-05T18:00:00Z', MOSCOW, now)).toBe('5 Jan 2027, 21:00')
  expect(formatChannelSlot(null, MOSCOW, now)).toBe('—')
})

test('countdowns stay short and readable', () => {
  expect(formatCountdown('2026-11-29T18:00:24Z', now)).toBe('in 24s')
  expect(formatCountdown('2026-11-29T18:01:00Z', now)).toBe('in 1m')
  expect(formatCountdown('2026-11-29T19:05:00Z', now)).toBe('in 1h 05m')
  expect(formatCountdown('2026-11-30T19:00:00Z', now)).toBe('in 1d 1h')
  expect(formatCountdown('2026-11-29T17:59:59Z', now)).toBe('due now')
  expect(formatCountdown(null, now)).toBe('')
})
