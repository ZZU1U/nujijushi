//! Data returned to the React admin. Telegram captions remain Rust-rendered.

use serde::Serialize;

use super::routes::SchedulerView;
use crate::{
    blob::BlobStore,
    db::{queue as queue_db, recurring::RecurringRule},
    model::Channel,
};

#[derive(Serialize)]
pub(super) struct ChannelChoice {
    id: i64,
    title: String,
}

impl From<&Channel> for ChannelChoice {
    fn from(channel: &Channel) -> Self {
        Self {
            id: channel.id,
            title: channel.title.clone(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct DashboardPage {
    pub stats: DashboardStats,
    pub channels: Vec<DashboardChannel>,
    pub sends: Vec<SendView>,
    pub jobs: Vec<JobView>,
    pub recent_unknown: Vec<queue_db::UnconfirmedDelivery>,
    pub storage: Vec<SinkView>,
    pub scheduler: SchedulerView,
    pub setup: Option<SetupView>,
}

#[derive(Serialize)]
pub(super) struct PostsPage {
    pub cards: Vec<PostCardView>,
    pub total: i64,
    pub archive_total: i64,
    pub page_number: i64,
    pub page_count: i64,
    pub per_page: i64,
    pub next_cursor: Option<String>,
    pub default_channel: Option<i64>,
    pub page_sizes: [i64; 3],
    pub grid_url: String,
    pub previous_page: Option<String>,
    pub next_page: Option<String>,
    pub filters: FiltersView,
    pub sources: Vec<String>,
    pub top_tags: Vec<TagCount>,
    pub clear_tag_url: String,
    pub channels: Vec<ChannelChoice>,
    pub states: Vec<&'static str>,
    pub setup: bool,
    pub embeddings_enabled: bool,
}

#[derive(Serialize)]
pub(super) struct PostDetailPage {
    pub open_section: Option<String>,
    pub guest_review: bool,
    pub approval: Option<ApprovalView>,
    pub duplicates: Vec<PostDuplicateView>,
    pub post: PostView,
    pub source_post_ids: Vec<i64>,
    pub submitter: Option<SubmitterView>,
    pub media_total: String,
    pub media: Vec<MediaView>,
    pub gallery_archives: Vec<crate::db::media_merges::GalleryArchive>,
    pub can_merge: bool,
    pub has_media_tools: bool,
    pub merge_job: Option<JobView>,
    pub gallery_version: String,
    pub outgoing_count: usize,
    pub deliveries: Vec<crate::db::queue::DeliveryLink>,
    pub queues: Vec<PostDeliveryView>,
    pub tag_review: Option<super::tag_suggestions::ReviewView>,
    pub can_suggest_tags: bool,
    pub rating_suggestion: Option<super::rating_suggestions::RatingSuggestionView>,
    pub rating_job: Option<JobView>,
    pub can_suggest_rating: bool,
    pub embeddings_enabled: bool,
    pub captions: Vec<CaptionView>,
    pub default_channel: Option<i64>,
    pub ratings: Vec<&'static str>,
    pub states: Vec<&'static str>,
    pub channels: Vec<ChannelChoice>,
}

/// One channel's relationship to a post, for the post page's delivery panel.
#[derive(Serialize)]
pub(super) struct PostDeliveryView {
    pub queue_id: Option<i64>,
    pub channel_id: i64,
    pub channel: String,
    pub alias: String,
    pub state: &'static str,
    pub state_label: &'static str,
    pub eta: Option<String>,
    pub eta_at: Option<String>,
    pub eta_in: Option<String>,
    pub tz: String,
    /// Confirmed Telegram message link, when one exists.
    pub url: Option<String>,
}

#[derive(Serialize)]
pub(super) struct PostDeletePage {
    pub id: i64,
    pub title: Option<String>,
    pub imported_at: String,
    pub sending: bool,
}

#[derive(Serialize)]
pub(super) struct ChannelDeletePage {
    pub id: i64,
    pub title: String,
    pub alias: String,
    pub tg_id: String,
    pub queued: i64,
    pub sends: i64,
    pub sending: bool,
}

#[derive(Serialize)]
pub(super) struct SettingsPage {
    pub channels: Vec<ChannelChoice>,
    pub default_channel: Option<i64>,
    pub cleanup_job: Option<JobView>,
    pub prune_job: Option<JobView>,
    pub rejected_media_job: Option<JobView>,
    pub system: SystemView,
}

#[derive(Serialize)]
pub(super) struct SystemView {
    pub version: &'static str,
    pub revision: Option<&'static str>,
    pub dirty: Option<bool>,
    pub scheduler: SchedulerView,
    pub bot_enabled: bool,
    pub bot_mode: &'static str,
    pub bot_token: bool,
    pub guest_reputation: bool,
    pub queue_alerts: bool,
    pub storage_sinks: Vec<&'static str>,
    pub storage_retention_days: u32,
    pub storage_restorable_sinks: Vec<String>,
    pub proxy: bool,
    pub base_path: String,
    pub secure_cookies: bool,
    pub home: String,
}

#[derive(Serialize)]
pub(super) struct ChannelsPage {
    pub channels: Vec<ChannelSummary>,
    pub timezones: &'static [&'static str],
    pub templates: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct ChannelEditPage {
    pub channel: ChannelSettings,
    pub timezones: &'static [&'static str],
    pub policies: Vec<&'static str>,
    pub tag_styles: Vec<&'static str>,
    pub attributions: Vec<&'static str>,
    pub parse_modes: Vec<&'static str>,
    pub templates: Vec<String>,
    pub default_template: String,
    pub sample: Option<CaptionSample>,
    pub sample_error: Option<String>,
    pub analytics: ChannelAnalytics,
}

#[derive(Serialize)]
pub(super) struct ChannelAnalytics {
    pub sent_7d: i64,
    pub failed_7d: i64,
    pub sent_30d: i64,
    pub failed_30d: i64,
    pub sends: Vec<ChannelSendView>,
}

#[derive(Serialize)]
pub(super) struct TemplatePreviewView {
    pub caption: String,
    pub length: usize,
    pub truncated: bool,
    pub messages: usize,
    pub queued: bool,
    pub reason: Option<String>,
    pub spoiler: bool,
    /// Concise template error, shown in place of the preview.
    pub error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ChannelSendView {
    pub at_iso: String,
    pub post_id: Option<i64>,
    pub ok: bool,
    pub error: Option<String>,
    pub url: Option<String>,
}

#[derive(Serialize)]
pub(super) struct QueuePage {
    pub channel: QueueChannel,
    pub activity: super::queue_status::QueueActivity,
    pub items: Vec<QueueRow>,
    pub eta_hint: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct PreviewPage {
    pub channel: ChannelTarget,
    pub held: Option<HeldPreview>,
    pub stopped: bool,
    pub enable_item: Option<PreviewSelection>,
    pub items: Vec<PreviewRow>,
}

#[derive(Serialize)]
pub(super) struct JobsPage {
    pub jobs: Vec<JobView>,
    pub parallel: usize,
    pub waiting: i64,
    /// Id to pass as `?before=` for the next older page.
    pub next_cursor: Option<i64>,
    pub kinds: &'static [JobKindView],
    pub states: Vec<&'static str>,
}

#[derive(Serialize)]
pub(super) struct JobKindView {
    pub kind: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub target: &'static str,
}

#[derive(Serialize)]
pub(super) struct ImportPage {
    pub jobs: Vec<JobView>,
    pub parallel: usize,
    pub waiting: i64,
    pub cookies: String,
    pub channels: Vec<ChannelChoice>,
    pub create_saved_post: bool,
    /// Id to pass as `?before=` for the next older page.
    pub next_cursor: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct UsersPage {
    pub users: Vec<UserView>,
}

#[derive(Serialize)]
pub(super) struct WatchesPage {
    pub watches: Vec<WatchView>,
}

/// One page of the Artists hub: profiles with their combined post, source and
/// watch counts, plus the watched feeds still waiting for an artist.
#[derive(Serialize)]
pub(super) struct ArtistIndexPage {
    pub artists: Vec<ArtistIndexView>,
    pub unassigned: Vec<WatchView>,
    pub next_cursor: Option<i64>,
    /// Account platforms available to the "has platform" filter.
    pub platforms: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct ArtistIndexView {
    pub id: i64,
    pub name: String,
    pub source: String,
    pub sources: Vec<String>,
    pub source_id: String,
    pub url: Option<String>,
    pub saved: i64,
    pub source_records: i64,
    pub watches: i64,
    /// "none", "active", "paused" or "mixed" for grouped accounts.
    pub watch_state: &'static str,
}

#[derive(Serialize)]
pub(super) struct DuplicatesPage {
    pub pairs: Vec<DuplicatePair>,
    pub previous: Option<i64>,
    pub next: Option<i64>,
    pub indexing: bool,
    pub pending: i64,
    pub failed: i64,
    pub recurring: Vec<RecurringRuleView>,
}

#[derive(Serialize)]
pub(super) struct RecurringPage {
    pub rules: Vec<RecurringRuleView>,
}

/// A recurring-media rule plus whether its thumbnail is still on disk, so the
/// management list can render a preview instead of a broken image.
#[derive(Serialize)]
pub(super) struct RecurringRuleView {
    pub blob_hash: String,
    pub author_id: i64,
    pub author_name: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub thumb: bool,
}

impl RecurringRuleView {
    pub(super) fn new(rule: RecurringRule, blobs: &BlobStore) -> Self {
        Self {
            thumb: blobs.thumb_exists(&rule.blob_hash),
            blob_hash: rule.blob_hash,
            author_id: rule.author_id,
            author_name: rule.author_name,
            created_at: rule.created_at,
        }
    }
}

#[derive(Serialize)]
pub(super) struct CardsPage {
    pub cards: Vec<PostCardView>,
    pub next_cursor: Option<String>,
}
#[derive(Serialize)]
pub(super) struct CardBadge {
    pub class: &'static str,
    pub label: &'static str,
    pub channel: String,
    pub channel_id: i64,
}
#[derive(Serialize)]
pub(super) struct CardTag {
    pub name: String,
    pub url: String,
}
#[derive(Serialize)]
pub(super) struct WatchView {
    pub id: i64,
    pub name: String,
    pub url: String,
    /// Feed provider key (`pixiv`, `fanbox`, ...); `other` when a stored URL no
    /// longer parses, so an old row still renders instead of failing the page.
    pub source: &'static str,
    pub initial_batch: u16,
    pub enabled: bool,
    /// The artist account this feed is attached to, if any.
    pub author_id: Option<i64>,
    pub last_run_at: Option<chrono::DateTime<chrono::Utc>>,
    pub next_run_at: Option<chrono::DateTime<chrono::Utc>>,
    pub job: Option<JobView>,
}

#[derive(Serialize)]
pub(super) struct ApprovalView {
    pub score: u8,
    pub sample_size: u64,
    pub source: &'static str,
    pub model_version: Option<String>,
}

impl From<crate::approval::ApprovalEstimate> for ApprovalView {
    fn from(value: crate::approval::ApprovalEstimate) -> Self {
        Self {
            score: value.score,
            sample_size: value.sample_size,
            source: value.source.as_str(),
            model_version: value.model_version,
        }
    }
}

impl From<&crate::approval::ApprovalEstimate> for ApprovalView {
    fn from(value: &crate::approval::ApprovalEstimate) -> Self {
        Self {
            score: value.score,
            sample_size: value.sample_size,
            source: value.source.as_str(),
            model_version: value.model_version.clone(),
        }
    }
}

/// Synchronous retrain result. The model is returned in full so Settings can
/// refresh without a second request; `status` mirrors the outcome decision.
#[derive(Serialize)]
pub(super) struct ApprovalRetrainView {
    pub message: String,
    pub location: &'static str,
    pub job_ids: Vec<i64>,
    pub changed: bool,
    pub status: &'static str,
    pub model: crate::db::approval_models::ModelStatus,
}

#[derive(Serialize)]
pub(super) struct PostCardView {
    pub id: i64,
    pub source: String,
    pub title: Option<String>,
    pub rating: &'static str,
    pub state: &'static str,
    pub artist: Option<String>,
    pub artist_id: Option<i64>,
    pub submitted_by: Option<i64>,
    pub submitter: Option<String>,
    pub submitter_guest: bool,
    pub media_count: i64,
    pub thumb: Option<String>,
    pub nsfw: bool,
    pub ai_generated: bool,
    pub snippet: Option<String>,
    pub pushed: i64,
    pub delivered: i64,
    pub queue_badges: Vec<CardBadge>,
    pub tags: Vec<CardTag>,
    pub approval: Option<ApprovalView>,
    pub imported: String,
    pub imported_at: String,
}

#[derive(Serialize)]
pub(super) struct ArtistView {
    pub id: i64,
    pub name: String,
    pub source: String,
    pub source_id: String,
    pub url: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ArtistSourceView {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub rating: String,
    pub imported_at: String,
    pub archive_only: bool,
    pub saved_post_id: Option<i64>,
}

#[derive(Serialize)]
pub struct JobView {
    pub id: i64,
    pub kind: String,
    pub kind_label: String,
    pub watch_id: Option<i64>,
    pub payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) related: Option<crate::db::jobs::JobRelated>,
    pub state: String,
    pub progress: i64,
    pub total: i64,
    pub percent: i64,
    pub track: bool,
    pub message: Option<String>,
    pub post_id: Option<i64>,
    pub source_post_id: Option<i64>,
    pub active: bool,
    pub retryable: bool,
    pub age_secs: i64,
    pub age: String,
    pub created: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub elapsed_secs: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct DashboardStats {
    pub posts: i64,
    pub approved: i64,
    pub queued: i64,
    pub sent: i64,
    pub unknown: i64,
}

#[derive(Serialize)]
pub(super) struct DashboardChannel {
    pub publishing: bool,
    pub id: i64,
    pub title: String,
    pub tg_id: String,
    pub queued: i64,
    pub interval: i64,
    pub nsfw_policy: &'static str,
    pub paused: bool,
    pub enabled: bool,
    pub balance_queue: bool,
    pub auto_cover: bool,
    pub failures: i64,
    pub next: String,
    pub next_at: Option<String>,
    pub tz: String,
    pub reason: String,
}

#[derive(Serialize)]
pub(super) struct SendView {
    pub channel_id: i64,
    pub channel: String,
    pub post_id: Option<i64>,
    pub ok: bool,
    pub at: String,
    pub at_iso: String,
    pub ids: Option<String>,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SinkView {
    pub name: String,
    #[serde(rename = "where")]
    pub location: String,
    pub done: i64,
    pub pending: i64,
    pub failed: i64,
    pub blocked: i64,
}

#[derive(Serialize)]
pub(super) struct FiltersView {
    pub state: Option<String>,
    pub source: Option<String>,
    pub tag: Option<String>,
    pub nsfw: Option<String>,
    pub ai: Option<String>,
    pub sent: Option<String>,
    pub search: Option<String>,
}

#[derive(Serialize)]
pub(super) struct TagCount {
    pub tag: String,
    pub count: i64,
    pub url: String,
    pub active: bool,
}

#[derive(Serialize)]
pub(super) struct CaptionView {
    pub channel: String,
    pub tg_id: String,
    pub caption: String,
    pub length: usize,
    pub truncated: bool,
    pub messages: usize,
    pub verdict: String,
    pub allowed: bool,
    pub spoiler: bool,
    pub eta: Option<String>,
    pub eta_at: Option<String>,
    pub eta_in: Option<String>,
    pub tz: String,
}

#[derive(Serialize)]
pub(super) struct MediaView {
    pub id: i64,
    pub hash: String,
    pub thumb: String,
    pub ext: String,
    pub is_video: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub kib: f64,
    pub hidden: bool,
    pub archive_ids: Vec<usize>,
    pub can_select: bool,
    pub can_compress: bool,
    pub can_compress_video: bool,
    pub compressed: bool,
    pub over_photo_limit: bool,
    pub over_upload_limit: bool,
    pub undo_id: Option<i64>,
    /// The local blob store has no full-size file for this item.
    pub remote_only: bool,
    /// The blob is local, or an enabled restorable sink records this hash.
    /// This does not probe the remote object.
    pub can_open_full_size: bool,
}

#[derive(Serialize)]
pub(super) struct PostView {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub artist: Option<String>,
    pub artist_id: Option<i64>,
    pub artist_url: Option<String>,
    pub rating: &'static str,
    pub state: &'static str,
    pub nsfw_override: &'static str,
    pub nsfw: bool,
    pub ai_generated: bool,
    pub artist_tags: Option<Vec<String>>,
    pub tags: Vec<crate::db::tags::TagProvenance>,
    pub manual_tags: String,
    pub tag_removals: Vec<crate::db::tags::TagRemoval>,
    pub notes: Option<String>,
    pub imported: String,
    pub imported_at: String,
}

#[derive(Serialize)]
pub(super) struct SubmitterView {
    pub tg_id: i64,
    pub label: String,
    pub admin: bool,
}

#[derive(Serialize)]
pub(super) struct ChannelSummary {
    pub id: i64,
    pub alias: String,
    pub discovered: bool,
    pub title: String,
    pub tg_id: String,
    pub queued: i64,
    pub interval: i64,
    pub nsfw_policy: &'static str,
    pub tag_style: &'static str,
    pub attribution: &'static str,
    pub active: String,
    pub paused: bool,
    pub enabled: bool,
    pub next: String,
    pub next_at: Option<String>,
    pub tz: String,
}

#[derive(Serialize)]
pub(super) struct ChannelSettings {
    pub id: i64,
    pub alias: String,
    pub discovered: bool,
    pub title: String,
    pub tg_id: String,
    pub enabled: bool,
    pub interval_minutes: i64,
    pub active_from: String,
    pub active_to: String,
    pub tz: String,
    pub daily_cap: i64,
    pub jitter_secs: i64,
    pub artist_cooldown: i64,
    pub shuffle_queue: bool,
    pub adaptive_pacing: bool,
    pub balance_queue: bool,
    pub auto_cover: bool,
    pub nsfw_policy: &'static str,
    pub min_media: i64,
    pub blocked_tags: String,
    pub required_tags: String,
    pub tag_style: &'static str,
    pub max_tags: i64,
    pub attribution: &'static str,
    pub parse_mode: &'static str,
    pub template_name: String,
    pub template: Option<String>,
    pub silent: bool,
    pub protect: bool,
    pub include_source_tag: bool,
    pub paused: bool,
    pub failures: i64,
}

#[derive(Serialize)]
pub(super) struct CaptionSample {
    pub caption: String,
    pub reason: String,
    pub media: usize,
    pub messages: usize,
    pub spoiler: bool,
}

#[derive(Serialize)]
pub(super) struct QueueRow {
    pub id: i64,
    pub post_id: i64,
    pub state: &'static str,
    pub state_label: &'static str,
    /// A `sending` row whose lease is older than the crash cutoff: its delivery
    /// is unknown, so the queue page may offer the normal resolve actions.
    pub stale_sending: bool,
    pub delivery: Option<queue_db::UnconfirmedDelivery>,
    pub priority: i64,
    pub projected: Option<usize>,
    pub pinned: bool,
    pub attempts: i64,
    pub error: Option<String>,
    pub artist: Option<String>,
    pub snippet: Option<String>,
    pub thumb: Option<String>,
    pub media_count: i64,
    pub nsfw: bool,
    pub added: String,
    pub added_at: String,
    pub eta: Option<String>,
    pub eta_at: Option<String>,
    pub eta_in: Option<String>,
}

#[derive(Serialize)]
pub(super) struct QueueChannel {
    pub id: i64,
    pub title: String,
    pub tg_id: String,
    pub tz: String,
    pub enabled: bool,
    pub paused: bool,
    pub shuffle_queue: bool,
    pub adaptive_pacing: bool,
    pub balance_queue: bool,
    pub auto_cover: bool,
}

#[derive(Serialize)]
pub(super) struct ChannelTarget {
    pub id: i64,
    pub title: String,
    pub tg_id: String,
    pub tz: String,
    pub balance_queue: bool,
    pub auto_cover: bool,
}

#[derive(Serialize)]
pub(super) struct PreviewSelection {
    pub queue_id: i64,
    pub post_id: i64,
}

#[derive(Serialize)]
pub(super) struct PreviewRow {
    pub slot: usize,
    pub queue_id: i64,
    pub post_id: i64,
    pub title: String,
    pub caption: String,
    pub media: usize,
    pub thumbs: Vec<String>,
    pub messages: usize,
    pub spoiler: bool,
    pub nsfw: bool,
    pub eta: String,
    pub eta_at: String,
    pub eta_in: String,
    pub reason: String,
}

#[derive(Serialize)]
pub(super) struct HeldPreview {
    pub queue_id: i64,
    pub post_id: i64,
    pub allowed: bool,
    pub caption: String,
    pub media: usize,
    pub messages: usize,
    pub reason: String,
}

#[derive(Serialize, Clone)]
pub(super) struct SetupStep {
    pub title: &'static str,
    pub detail: &'static str,
    pub done: bool,
    pub href: Option<String>,
    pub action: &'static str,
}

#[derive(Serialize)]
pub(super) struct SetupView {
    pub steps: Vec<SetupStep>,
    pub next: Option<SetupStep>,
    pub connected: bool,
}

#[derive(Serialize)]
pub(super) struct UserView {
    pub tg_id: i64,
    pub label: String,
    pub role: String,
    pub db_role: String,
    pub archived: i64,
    pub pushed: i64,
    pub sent: i64,
    pub config_admin: bool,
    pub last_seen: String,
    pub last_seen_at: Option<String>,
    pub import_used: u32,
    pub queue_used: u32,
    pub import_limit: u32,
    pub queue_limit: u32,
    pub quota_exempt: bool,
}

#[derive(Serialize)]
pub(super) struct DuplicatePost {
    pub id: i64,
    pub title: Option<String>,
    pub artist: String,
    pub source: String,
    pub url: Option<String>,
    pub state: &'static str,
    pub queues: Vec<DuplicateQueue>,
}

#[derive(Serialize)]
pub(super) struct DuplicateQueue {
    pub alias: Option<String>,
    pub state: &'static str,
    pub channel_id: i64,
}

#[derive(Serialize)]
pub(super) struct DuplicateImage {
    pub hash: String,
    pub position: i64,
    pub thumb: bool,
}

#[derive(Serialize)]
pub(super) struct DuplicateMatch {
    pub left: DuplicateImage,
    pub right: DuplicateImage,
    pub exact: bool,
}

#[derive(Serialize)]
pub(super) struct DuplicatePair {
    pub left: DuplicatePost,
    pub right: DuplicatePost,
    pub matches: Vec<DuplicateMatch>,
}

#[derive(Serialize)]
pub(super) struct PostDuplicateView {
    #[serde(flatten)]
    pub post: DuplicatePost,
    pub exact: bool,
    pub matches: i64,
}
