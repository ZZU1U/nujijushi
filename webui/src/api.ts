import type { Permission, Principal } from './permissions'
export type { Permission, Principal } from './permissions'

export interface AccessPrincipal {
  id: number
  label: string
  permissions: Permission[]
  created_at: string
  last_used_at: string | null
  disabled: boolean
  active_sessions: number
}
export interface AccessPage { principals: AccessPrincipal[] }
export interface Session { csrf: string; principal: Principal }
export interface ActionResult {
  location?: string
  message: string
  job_ids: number[]
  token?: string
  principal?: AccessPrincipal
}
export type ActionFields = Record<string, string | number | boolean | null | undefined>
export { action, api, expired, friendly, RequestError, setBearer } from './api/client'

export interface Job {
  id: number
  kind: string
  kind_label: string
  state: string
  message: string | null
  payload: string | null
  progress: number
  total: number
  percent: number
  age: string
  created: string
  created_at: string
  started_at: string | null
  finished_at: string | null
  elapsed_secs: number | null
  post_id: number | null
  source_post_id?: number | null
  watch_id: number | null
  related?: { channel: ChannelChoice | null; post_id: number | null; watch: ChannelChoice | null }
  active: boolean
  retryable: boolean
  track: boolean
}

export interface ChannelChoice { id: number; title: string }
export interface CardTag { name: string; url: string }
export type ApprovalSource = 'heuristic' | 'learned'
/** Advisory estimate from recorded manual review decisions or the learned model (0–100). */
export interface ApprovalLikelihood {
  score: number
  sample_size: number
  source: ApprovalSource
  model_version: string | null
}
export interface ApprovalMetrics { log_loss: number; auc: number; brier: number }
export interface ApprovalModel {
  version: string
  trained_at: string
  training_approved: number
  training_rejected: number
  validation_approved: number
  validation_rejected: number
  model_metrics: ApprovalMetrics
  heuristic_metrics: ApprovalMetrics
}
export interface ApprovalAttempt {
  id: number
  attempted_at: string
  status: string
  decision: string
  fallback_reason: string | null
  labeled_approved: number
  labeled_rejected: number
  version?: string | null
  training_approved?: number
  training_rejected?: number
  validation_approved?: number
  validation_rejected?: number
  model_metrics?: ApprovalMetrics | null
  heuristic_metrics?: ApprovalMetrics | null
}
export interface ModelStatus {
  active_source: ApprovalSource
  active_model: ApprovalModel | null
  latest_attempt: ApprovalAttempt | null
  current_labeled_approved: number
  current_labeled_rejected: number
  minimum_labeled_posts: number
  minimum_class_posts: number
  validation_fraction_percent: number
  training_ready: boolean
  ready_reason: string | null
}
export interface ApprovalRetrainResult extends ActionResult {
  changed: boolean
  status?: string
  model: ModelStatus
}
export interface Card {
  id: number; source: string; title: string | null; rating: string; state: string; artist: string | null; artist_id?: number | null
  submitter: string | null; submitter_guest: boolean; media_count: number
  thumb: string | null; nsfw: boolean; snippet: string | null; pushed: number
  delivered: number; ai_generated: boolean
  queue_badges: { class: string; label: string; channel: string; channel_id: number }[]
  tags: CardTag[]; approval: ApprovalLikelihood | null; imported: string; imported_at: string
}
export interface CardsPage { cards: Card[]; next_cursor: string | null }
export interface EmbeddingSearchResults { cards: Card[]; model: string; dimensions: number }
export interface SimilarPosts { cards: Card[]; indexed: boolean }
export type ArtistArchiveView = 'saved' | 'sources'
export interface ArtistAccount {
  id: number; name: string; source: string; source_id: string; url: string | null
}
export interface ArtistAccountMatches { accounts: ArtistAccount[] }
export interface ArtistMergeCandidate {
  id: number; name: string; sources: string[]
  accounts: number; saved: number; matching_artwork: number; same_name: boolean
}
export interface ArtistMergeCandidates {
  candidates: ArtistMergeCandidate[]; remaining_accounts: number
}
export interface ArtistMergeGroup {
  keeper: ArtistMergeCandidate; candidates: ArtistMergeCandidate[]
  accounts: number; hidden_by_limit: boolean
}
export interface ArtistMergeDismissal {
  artist_id: number; other_id: number; artist_name: string; other_name: string
}
export interface ArtistMergeReview {
  groups: ArtistMergeGroup[]; dismissed: ArtistMergeDismissal[]
}
export interface ArtistSourceSuggestion {
  id: number; account_id: number; source: string; url: string; origin: 'source' | 'profile'
}
export interface ArtistSourceRecord {
  id: number; source: string; source_id: string; title: string | null; url: string | null; rating: string
  imported_at: string; archive_only: boolean; saved_post_id: number | null
}
export interface Watch {
  id: number; name: string; url: string; source: string; initial_batch: number; enabled: boolean
  author_id: number | null
  last_run_at: string | null; next_run_at: string | null; job: Job | null
}
export interface ArtistIndexEntry {
  id: number; name: string; source: string; source_id: string; url: string | null; sources: string[]
  saved: number; source_records: number; watches: number
  watch_state: 'none' | 'active' | 'paused' | 'mixed'
}
export interface ArtistsPage {
  artists: ArtistIndexEntry[]; unassigned: Watch[]; next_cursor: number | null; platforms: string[]
}
export interface ArtistWatchSuggestion {
  account_id: number; name: string; url: string; source: string; watch_id: number | null
}
export interface ArtistArchivePage {
  artist: ArtistAccount; accounts: ArtistAccount[]
  profile: { name: string | null; description: string; main_source: string; gallery_enabled: boolean }
  source_description: string | null
  source_suggestions: ArtistSourceSuggestion[]; dismissed_source_suggestions: ArtistSourceSuggestion[]
  watch_suggestions: ArtistWatchSuggestion[]
  watches: Watch[]; artist_tags: string[] | null; can_edit_tags: boolean
  view: ArtistArchiveView; saved: Card[]; sources: ArtistSourceRecord[]; next_cursor: string | null
}
export interface PostFilters {
  state: string | null; source: string | null; tag: string | null; nsfw: string | null
  sent: string | null; search: string | null; ai: string | null
}
export interface PostsPage extends CardsPage {
  total: number; archive_total: number; page_number: number; page_count: number; per_page: number; page_sizes: number[]
  default_channel: number | null; grid_url: string; previous_page: string | null; next_page: string | null
  filters: PostFilters; sources: string[]; top_tags: { tag: string; count: number; url: string; active: boolean }[]
  clear_tag_url: string; channels: ChannelChoice[]; states: string[]; setup: boolean; embeddings_enabled: boolean
}
export interface Tag { id: number; name: string }
export interface TagMatch { name: string; count: number }
export interface Post {
  id: number; source: string; source_id: string; url: string | null; title: string | null
  description: string | null; artist: string | null; artist_url: string | null; artist_id?: number | null
  rating: string; state: string; nsfw_override: string; nsfw: boolean
  ai_generated: boolean; artist_tags: string[] | null
  tags: (Tag & { source: boolean; manual: boolean; artist: boolean })[]
  manual_tags: string; tag_removals: Tag[]
  notes: string | null; imported: string; imported_at: string
}
export interface Media {
  id: number; hash: string; thumb: string; ext: string; is_video: boolean; width: number | null
  height: number | null; kib: number; hidden: boolean; can_select: boolean
  can_compress: boolean; can_compress_video: boolean
  compressed: boolean; over_photo_limit: boolean; over_upload_limit: boolean; undo_id: number | null
  remote_only: boolean; can_open_full_size: boolean
  /** Gallery snapshots (imported ZIPs) this item came from. */
  archive_ids: number[]
}
/** One source archive whose entries are in this post's saved gallery. */
export interface GalleryArchive { id: number; name: string; count: number; hidden_count: number }
export interface TagSuggestion {
  id: number; kind: string; tag: string; wiki_url: string | null; evidence: string
  character_tag_id: number | null; images: number[]
}
export interface TagSuggestions { job: Job; stale: boolean; suggestions: TagSuggestion[] }
export interface RatingScores { sfw: number; questionable: number; explicit: number }
export interface RatingSuggestion {
  label: 'sfw' | 'questionable' | 'explicit'; score: number; scores: RatingScores
  model: string; images: number[]; stale: boolean; created_at: string | null
}
export interface PostCaption {
  channel: string; tg_id: string; allowed: boolean; spoiler: boolean; eta?: string; eta_at?: string | null; eta_in?: string; tz: string
  caption: string; length: number; truncated: boolean; messages: number; verdict: string
}
export interface PostDelivery {
  queue_id: number | null; channel_id: number; channel: string; alias: string
  state: string; state_label: string; eta: string | null; eta_at: string | null; eta_in: string | null; tz: string
  url: string | null
}
export interface PostDetailPage {
  open_section: string | null; guest_review: boolean; approval: ApprovalLikelihood | null
  duplicates: PostDuplicate[]; post: Post
  source_post_ids?: number[]
  submitter: { tg_id: number; label: string; admin: boolean } | null
  media_total: string; media: Media[]; can_merge: boolean; has_media_tools: boolean
  gallery_archives: GalleryArchive[]
  merge_job: Job | null; gallery_version: string; outgoing_count: number
  deliveries: { channel_id: number; channel: string; url: string }[]
  queues: PostDelivery[]
  tag_review: TagSuggestions | null; can_suggest_tags: boolean
  rating_suggestion: RatingSuggestion | null; rating_job: Job | null; can_suggest_rating: boolean
  embeddings_enabled: boolean
  captions: PostCaption[]
  default_channel: number | null; ratings: string[]; states: string[]; channels: ChannelChoice[]
}
export interface PostDeletePage { id: number; title: string | null; imported_at: string; sending: boolean }
export interface ChannelDeletePage {
  id: number; title: string; alias: string; tg_id: string; queued: number; sends: number; sending: boolean
}
export interface SettingsPage {
  channels: ChannelChoice[]; default_channel: number | null; cleanup_job: Job | null
  prune_job: Job | null; rejected_media_job: Job | null
  system: SystemInfo
}
export type ConfigFieldKind = 'bool' | 'integer' | 'text' | 'secret' | 'select' | 'list'
export interface ConfigOption { value: string; label: string }
export interface ConfigField {
  key: string; label: string; help: string; kind: ConfigFieldKind
  value: boolean | number | string | number[] | null
  configured: boolean; is_set: boolean
  env_var: string | null; env_override: boolean
  options: ConfigOption[]; min: number | null; max: number | null
  placeholder: string | null; clearable: boolean
}
export interface ConfigSection {
  id: string; title: string; description: string; fields: ConfigField[]
}
export interface ConfigEditor {
  path: string; revision: string; exists: boolean
  restart_required: boolean; restart_note: string; sections: ConfigSection[]
}
export interface StorageUsage {
  filesystem: { scope: 'archive_home' } & ({ state: 'unavailable' } | {
    state: 'available'; total_bytes: number; used_bytes: number; available_bytes: number; used_percent: number
  })
  app: { scope: 'app_managed' } & ({ state: 'unavailable' } | {
    state: 'available'; total_bytes: number; blobs_bytes: number; thumbs_bytes: number; database_bytes: number; staging_bytes: number
  })
}
export interface SystemInfo {
  version: string; revision: string | null; dirty: boolean | null; scheduler: Scheduler
  bot_enabled: boolean; bot_mode: string; bot_token: boolean
  guest_reputation: boolean; queue_alerts: boolean; storage_sinks: string[]
  storage_retention_days: number; storage_restorable_sinks: string[]
  proxy: boolean; base_path: string; secure_cookies: boolean; home: string
}
export interface CleanupPreview {
  confirmation: { cutoff: string; revision: string }
  posts: number; suggestions: number; files: number; estimated_bytes: number
}
export interface RejectedMediaPreview { posts: number; revision: string }
export interface PruneReport {
  posts: number; files: number; bytes: number; retries: number
  kept_mirroring: number; kept_shared: number; failed: number
  /** Files blocked by a completed mirror with no exact ledger entry (older mirrors). */
  kept_legacy?: number
}
export interface PrunePreview {
  confirmation: { cutoff: string; limit: number; revision: string }
  report: PruneReport
  restorable_sinks: string[]
}
export interface UnknownDelivery {
  id: number; channel_id: number; post_id: number; error: string | null; channel: string
  messages: string[]; public_channel: string | null
}
export interface ChannelSummary extends ChannelChoice {
  tg_id: string; queued: number; interval: number; nsfw_policy: string; paused: boolean; enabled: boolean
  next: string; next_at: string | null; tz: string
}
export interface DashboardChannel extends ChannelSummary {
  balance_queue: boolean; auto_cover: boolean; publishing: boolean; failures: number; reason: string | null
}
export interface Scheduler { last_tick: string | null; age_secs: number | null; age: string; stale: boolean }
export interface SetupStep { title: string; detail: string; done: boolean; href: string | null; action: string }
export interface DashboardPage {
  stats: { posts: number; approved: number; queued: number; sent: number; unknown: number }
  channels: DashboardChannel[]; sends: { channel_id: number; channel: string; post_id: number; ok: boolean; at: string; at_iso: string; ids: string | null; error: string | null }[]
  jobs: Job[]; recent_unknown: UnknownDelivery[]
  storage: { name: string; where: string; done: number; pending: number; failed: number; blocked: number }[]
  scheduler: Scheduler; setup: { connected: boolean; next: SetupStep | null; steps: SetupStep[] } | null
}
export interface ChannelSummaryRow extends ChannelSummary {
  alias: string; discovered: boolean; tag_style: string; attribution: string; active: string
}
export interface ChannelsPage { channels: ChannelSummaryRow[]; timezones: string[]; templates: string[] }
export interface ChannelTarget extends ChannelChoice { tg_id: string; tz: string; balance_queue: boolean; auto_cover: boolean }
export interface ChannelConfig extends ChannelTarget {
  alias: string; discovered: boolean; enabled: boolean; interval_minutes: number; active_from: string
  active_to: string; tz: string; daily_cap: number; jitter_secs: number | null; artist_cooldown: number | null
  shuffle_queue: boolean; adaptive_pacing: boolean; balance_queue: boolean; auto_cover: boolean
  nsfw_policy: string; min_media: number; blocked_tags: string; required_tags: string; tag_style: string
  max_tags: number; attribution: string; parse_mode: string; template_name: string; template: string | null
  silent: boolean; protect: boolean; include_source_tag: boolean; paused: boolean; failures: number
}
export interface CaptionSample { caption: string; reason: string; media: number; messages: number; spoiler: boolean }
export interface ChannelSend {
  at_iso: string; post_id: number | null; ok: boolean; error: string | null; url: string | null
}
export interface ChannelAnalytics {
  sent_7d: number; failed_7d: number; sent_30d: number; failed_30d: number; sends: ChannelSend[]
}
export interface TemplatePreview {
  caption: string; length: number; truncated: boolean; messages: number; queued: boolean
  reason: string | null; spoiler: boolean; error: string | null
}
export interface ChannelEditPage {
  channel: ChannelConfig; timezones: string[]; policies: string[]; tag_styles: string[]
  attributions: string[]; parse_modes: string[]; templates: string[]; default_template: string; sample: CaptionSample | null
  sample_error: string | null; analytics: ChannelAnalytics
}
export interface QueueStatus {
  revision: string
  queued: number
  jobs: {
    id: number; kind: 'publish_channel' | 'publish_item' | 'flush_channel'; queue_id: number | null
    label: string; state: string; message: string | null; progress: number; total: number
  }[]
  latest_attempt: { id: number; post_id: number | null; state: string; error: string | null } | null
}
export interface QueueRow {
  id: number; post_id: number; state: string; state_label: string; delivery: UnknownDelivery | null
  stale_sending: boolean
  priority: number; projected: number | null; pinned: boolean; attempts: number; error: string | null; artist: string | null
  snippet: string | null; thumb: string | null; media_count: number; nsfw: boolean; added: string; added_at: string
  eta: string | null; eta_at: string | null; eta_in: string | null
}
export interface QueuePage {
  channel: ChannelTarget & { enabled: boolean; paused: boolean; shuffle_queue: boolean; adaptive_pacing: boolean }
  activity: QueueStatus; items: QueueRow[]; eta_hint: string | null
}
export interface PreviewItem {
  slot: number; queue_id: number; post_id: number; title: string | null; caption: string
  media: number; thumbs: string[]; messages: number; spoiler: boolean; nsfw: boolean; eta: string; eta_at: string; eta_in: string; reason?: string
}
export interface PreviewPage {
  channel: ChannelTarget
  held: (Pick<PreviewItem, 'queue_id' | 'post_id' | 'caption' | 'media' | 'messages'> & { allowed: boolean; reason: string }) | null
  stopped: boolean; enable_item: { queue_id: number; post_id: number } | null; items: PreviewItem[]
}
export interface JobKind { kind: string; label: string; description: string; target: string }
export interface JobsPage {
  jobs: Job[]; parallel: number; waiting: number; next_cursor: number | null
  kinds?: JobKind[]; states?: string[]
}
export interface ImportPage extends JobsPage {
  cookies: string
  channels?: ChannelChoice[]
  /** [import] create_saved_post; absent means on (older payloads and test fixtures). */
  create_saved_post?: boolean
}
export interface DuplicatePost {
  id: number; title: string | null; artist: string; source: string; url: string | null; state: string
  queues: { alias: string | null; state: string; channel_id: number }[]
}
export interface PostDuplicate extends DuplicatePost { exact: boolean; matches: number }
export interface DuplicateImage { hash: string; position: number; thumb: boolean }
export interface RecurringRule {
  blob_hash: string; author_id: number; author_name: string | null; created_at: string; thumb: boolean
}
export interface RecurringPage { rules: RecurringRule[] }
export interface DuplicatesPage {
  pairs: { left: DuplicatePost; right: DuplicatePost; matches: { left: DuplicateImage; right: DuplicateImage; exact: boolean }[] }[]
  previous: number | null; next: number | null; indexing: boolean; pending: number; failed: number
  recurring: RecurringRule[]
}
export interface UsersPage {
  users: { tg_id: number; label: string; role: string; db_role: string; archived: number; pushed: number; sent: number; config_admin: boolean; last_seen: string; last_seen_at: string | null; import_used: number; queue_used: number; import_limit: number; queue_limit: number; quota_exempt: boolean }[]
}
