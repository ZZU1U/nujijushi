const paths = {
  dot: 'M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6',
  check: 'M20 6 9 17l-5-5',
  cross: 'M18 6 6 18M6 6l12 12',
  plane: 'M22 2 11 13M22 2l-7 20-4-9-9-4Z',
  eyeOff: 'm3 3 18 18M10.6 10.6a2 2 0 0 0 2.8 2.8M9.4 5.3A10.9 10.9 0 0 1 12 5c7 0 10 7 10 7a17 17 0 0 1-2.1 3.2M6.2 6.2A17 17 0 0 0 2 12s3 7 10 7a10.9 10.9 0 0 0 5.8-1.8',
  sparkle: 'M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8zM19 17l.8 2.2L22 20l-2.2.8L19 23l-.8-2.2L16 20l2.2-.8z',
  archive: 'M4 7h16v13H4zM3 4h18v3H3zM9 11h6',
} as const

export type IconName = keyof typeof paths

/** Inline 24-unit icon; stroke-only so it inherits the current text colour. */
export function InlineIcon({ name, size = 12 }: { name: IconName; size?: number }) {
  return <svg aria-hidden="true" focusable="false" width={size} height={size} viewBox="0 0 24 24"
    fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d={paths[name]} />
  </svg>
}
