/**
 * One vocabulary for the admin and the phone app.
 *
 * Actions read as verbs in sentence case; metadata chips read as nouns in
 * sentence case with acronyms kept uppercase. Server payloads that already
 * carry a display label (queue states) are rendered as-is.
 */

export const ACTION = {
  publishNow: 'Publish now',
  publishNext: 'Publish next',
  addToQueue: 'Add to queue',
  viewQueue: 'View queue',
  preview: 'Preview',
  signIn: 'Sign in',
  signOut: 'Sign out',
  pin: 'Pin',
  unpin: 'Unpin',
  retry: 'Retry',
  copyCaption: 'Copy caption',
} as const

export function sentence(value: string): string {
  return value ? value[0].toUpperCase() + value.slice(1) : value
}

const POST_STATES: Record<string, string> = {
  new: 'New', approved: 'Approved', rejected: 'Rejected', archived: 'Archived',
}

export function postStateLabel(state: string): string {
  return POST_STATES[state] ?? sentence(state)
}

const RATINGS: Record<string, string> = {
  sfw: 'SFW', nsfw: 'NSFW', questionable: 'Questionable', explicit: 'Explicit',
}

export function ratingLabel(rating: string): string {
  return RATINGS[rating] ?? sentence(rating)
}

const JOB_STATES: Record<string, string> = {
  pending: 'Pending', running: 'Running', done: 'Done', failed: 'Failed',
}

export function jobStateLabel(state: string): string {
  return JOB_STATES[state] ?? sentence(state)
}

const ROLES: Record<string, string> = { admin: 'Admin', guest: 'Guest', banned: 'Banned' }

export function roleLabel(role: string): string {
  return ROLES[role] ?? sentence(role)
}

const POLICIES: Record<string, string> = { allow: 'Allow', spoil: 'Spoiler', reject: 'Reject' }

export function nsfwPolicyLabel(policy: string): string {
  return POLICIES[policy] ?? sentence(policy)
}

/** The same policy with the blur explanation, for the channel form. */
export const NSFW_POLICY_OPTIONS = [
  { value: 'allow', label: 'Allow' },
  { value: 'spoil', label: 'Spoiler (blur + #nsfw)' },
  { value: 'reject', label: 'Reject' },
] as const

export function nsfwPolicyOptionLabel(policy: string): string {
  return NSFW_POLICY_OPTIONS.find((option) => option.value === policy)?.label ?? nsfwPolicyLabel(policy)
}

const ATTRIBUTIONS: Record<string, string> = { footer: 'Footer', inline: 'Inline', none: 'None' }

export function attributionLabel(value: string): string {
  return ATTRIBUTIONS[value] ?? sentence(value)
}

const PARSE_MODES: Record<string, string> = { html: 'HTML', markdownv2: 'MarkdownV2', plain: 'Plain' }

export function parseModeLabel(value: string): string {
  return PARSE_MODES[value] ?? sentence(value)
}

const NSFW_OVERRIDES: Record<string, string> = {
  auto: 'Automatic', yes: 'Force NSFW', no: 'Force SFW',
}

export function nsfwOverrideLabel(value: string): string {
  return NSFW_OVERRIDES[value] ?? sentence(value)
}

/** Watched-feed providers. `twitter` is shown under its current name, X. */
const SOURCES: Record<string, string> = {
  pixiv: 'Pixiv',
  fanbox: 'FANBOX',
  patreon: 'Patreon',
  pawchive: 'Pawchive',
  twitter: 'X',
  bluesky: 'Bluesky',
  danbooru: 'Danbooru',
  gelbooru: 'Gelbooru',
}

export function sourceLabel(value: string): string {
  return SOURCES[value] ?? sentence(value)
}

/** Keeps an unfamiliar provider on the neutral source colour instead of an unstyled class. */
export function sourceClass(value: string): string {
  return 'source-' + (value in SOURCES ? value : 'other')
}
