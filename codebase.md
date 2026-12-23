# codebase.md — how nujijushi works

How the code flows, from a URL arriving to a post appearing in a Telegram channel.
For "how to change it safely" see [AGENTS.md](AGENTS.md).

```
                    ┌──────────── interfaces ────────────┐
  terminal ──────►  cli.rs  ──┐                       │
  browser  ──────►  web/     ──┼──►  services  ◄──────┘
  telegram ──────►  bot/     ──┘        │
                                        ├─ source/   (gallery-dl, folder, t.me)  → NormalizedPost
                                        ├─ jobs/     (import → blob → db, worker)
                                        ├─ render/   (caption from a template)
                                        ├─ nsfw      (policy decision)
                                        ├─ media/    (album planning, video poster)
                                        ├─ queue/    (schedule, selection, lease)
                                        ├─ tg/       (transport + publish pipeline)
                                        └─ storage/  (mirror to local/webdav/s3/telegram)
                                                │
             db/ (SQLite/Postgres/MySQL) ──┴──────── blob.rs (content-addressed files)
```

Everything hangs off one shared `AppState` (`src/state.rs`):

```rust
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: Db,
    pub blobs: Arc<BlobStore>,
    pub renderer: Arc<Renderer>,
    pub transport: Option<Arc<dyn Transport>>,
    pub(crate) media_jobs: Arc<tokio::sync::Notify>,
}
```

`Config` (`src/config.rs`) provides defaults for `[telegram]`, `[web]`, `[bot]`,
`[access]`, `[import]`, `[tag_suggestions]`, `[rating_suggestions]`, `[embeddings]`,
`[limits]`, `[proxy]`, `[storage]`, and `[database]`. See [.env.example](.env.example)
for environment overrides. `AppState::open`
creates the home layout, opens and migrates the DB, and builds the blob store and renderer.

### Database backends

The metadata store is selectable with `[database] url` / `NUJIJUSHI_DATABASE_URL`:
SQLite (default), PostgreSQL, or MySQL. Two pieces make that work:

* `src/db/sql/` is the portable data layer. `Connection` is the same type the data
  modules have always used (`execute`, `prepare`, `query_row`, `row.get("column")`,
  `params!`, `optional`, transactions), but it dispatches to `rusqlite`, the `postgres`
  crate (on a dedicated thread, see below) or the `mysql` crate. Rows are materialised
  into `sql::Row`, whose column readers run on every backend.
* `src/db/sql/dialect.rs` compiles the SQLite-flavoured SQL written in `src/db/*` for the
  live dialect: numbered `?N` → `$N` (PostgreSQL) or positional `?` (MySQL),
  `INSERT OR IGNORE`, `ON CONFLICT … DO UPDATE SET excluded.x`, `julianday()`,
  `unixepoch()`, two-argument `MIN`/`MAX`, and `CAST(… AS TEXT|INTEGER)`. Every rewrite is
  unit-tested. Queries that cannot be translated (partial indexes, `json_each` lists,
  `RETURNING`, `IS ?` comparisons) are written portably at the call site instead.

`Db::with`/`Db::call` hold the single connection mutex exactly as before, so the
concurrency model below is unchanged. `Db::with_sqlite` is the escape hatch for the two
SQLite-only features: the `000N` migration files and `merge` (which `ATTACH`es another
database file). PostgreSQL's client drives its own tokio runtime, so it lives on a
thread of its own and receives query closures over a channel; that keeps blocking calls
safe from inside async tasks. Server schemas live in `migrations/postgres` and
`migrations/mysql`, each with a baseline and numbered upgrades tracked in `schema_migrations`.
See [docs/operating/database.md](docs/operating/database.md) for the user-facing guide.

## Data model (SQLite, schema v49 via `PRAGMA user_version`)

| migration | tables and views | purpose |
|---|---|---|
| `0001_init.sql` | `authors`, `posts`, `blobs`, `media`, `tags`, `post_tags`, `tag_aliases`, `tag_rules` | archive posts unique on `(source, source_id)`, media linked by blob hash, and shared normalised tags |
| `0002_queue.sql` | `channels`, `queue`, `jobs`, `sends`, `settings` | per-channel schedule and publish queue (`UNIQUE(post_id, channel_id)`), background jobs, send audit log, and key/value state |
| `0003_bot.sql` | `users`, `usage` (+ `channels.alias/discovered`, `posts.submitted_by`, `jobs.submitted_by`) | bot roles, daily quotas, channel handles, who submitted a post |
| `0004_storage.sql` | `mirrors` | per-`(post, sink)` upload state (`pending/done/failed`, external id, bytes, error) |
| `0005_media_hygiene.sql`, `0006_media_meta.sql` | `media` | per-item sensitivity and raw source metadata |
| `0007_tag_provenance.sql`, `0014_post_grid_reads.sql` | `post_tags`, `post_tag_removals`, `visible_post_tag_links`, `active_post_tags` | source and manual tag provenance, persistent source-tag removals, and archive grid indexes |
| `0008_queue_alerts.sql` | `channels`, `queue` | whether empty-queue and unconfirmed-send alerts have been handled |
| `0009_watched_sources.sql`, `0011_watch_enabled.sql` | `watched_sources`, `watched_items` | feed checkpoints, pending downloads, and pause/resume state |
| `0010_duplicate_artwork.sql` | `image_fingerprints`, `duplicate_matches`, `duplicate_dismissals` | still-image indexing and duplicate review |
| `0012_guest_reputation.sql` | `reputation_*`, `posts`, `queue` | guest suggestions, score events, publication identities, and delivery destinations |
| `0013_tag_suggestions.sql`, `0017_tagger_character_names.sql` | `post_tag_suggestion*`, `tag_franchise_associations`, `tag_character_names` | tag recommendations, review state, image evidence, and local catalog mappings |
| `0015_media_merges.sql`, `0016_media_compressions.sql`, `0019_gallery_visibility.sql` | `media_merges`, `media_merge_sources`, `media_merge_members`, `media_compressions`, `media_hidden_sources` | original panels, explicit merge membership, JPEG derivatives, and outgoing visibility |
| `0018_post_text_edits.sql` | `posts` | flags that preserve title and description edits across re-imports |
| `0020_gallery_order.sql` | `media_gallery_order` | preferred artwork order keyed by source blob hash and occurrence |
| `0021_duplicate_index_recovery.sql` | `duplicate_fingerprint_failures` | backoff for unreadable artwork and an index for exact duplicate lookup |
| `0022_delivery_links.sql` | `sends` | snapshot Telegram destinations for links to confirmed deliveries |
| `0023_daily_watches.sql` | `watched_sources` | record the start of the last check and backfill older watch activity |
| `0024_pixiv_watch_state.sql` | `watched_pixiv_seen`, `watched_sources`, `watched_items` | native Pixiv watch baseline, seen artwork IDs, and pending artwork absence counts |
| `0025_post_caption_url.sql` | `posts` | optional attribution URL for outgoing captions |
| `0026_mirror_files.sql` | `mirror_files` | exact per-sink file ledger and local reclamation state |
| `0027_post_keep_local.sql` | `posts` | local retention window after restoring an archived post |
| `0028_media_compression_poster.sql` | `media_compressions` | optional poster hash for reversible MP4 publishing derivatives |
| `0029_job_timing.sql` | `jobs` | worker start and finish timestamps, separate from submission and the latest progress update |
| `0030_watch_batch_cap.sql` | `watched_sources` | widen the first-check limit to 1–3000 while preserving checkpoints and children |
| `0031_recurring_media.sql` | `recurring_media` | author-scoped exact blobs that are auto-hidden from outgoing copies and excluded from duplicate review |
| `0032_artist_tags.sql` | `artist_tags`, `visible_post_tag_links`, `active_post_tags` | live artist tag inheritance, canonical AI-generated tag and Pixiv metadata backfill |
| `0033_source_posts.sql` | `source_posts`, `source_media`, `saved_post_sources`, `jobs` | separate source identities, independent archive snapshots, and a link from saved posts and import jobs |
| `0034_artist_groups.sql` | `artist_groups`, `artist_group_members`, `artist_group_lock`, `authors` | manually group distinct source accounts for browsing and register identifiable artists from source-only imports |
| `0035_artist_watches.sql` | `watched_sources` | attach each watched feed to the archived artist account it follows, backfilled from deterministic creator URLs |
| `0036_jobs_post_state.sql` | `jobs` | index active-job lookups by post during storage reclamation |
| `0037_shuffle_queue.sql` | `channels` | optional artist-interleaved queue ordering |
| `0038_artist_profiles.sql` | `artist_group_owners`, `artist_profiles`, `artist_identities`, `artist_tag_links`, `visible_post_tag_links` | one shared artist profile per group, a stable owner, and artist tags resolved across every linked account |
| `0039_adaptive_pacing.sql` | `channels` | optional queue-depth pacing: speed up a long queue and slow down a short one |
| `0040_description_tags.sql` | — | data-only backfill of tags extracted from stored post and artist descriptions; the Rust runner applies the same extractor used by imports |
| `0041_artist_source_suggestions.sql` | `authors.description`, `artist_source_suggestions` | store source bios, backfill supported profile links from existing descriptions, and hold them as inactive suggestions until activated |
| `0042_artist_merge_dismissals.sql` | `artist_merge_dismissals` | persistent not-similar account pairs for the archive-wide similar-artist review |
| `0043_phash_duplicate_reindex.sql` | — | data-only reset of the dHash-based visual index; the worker rebuilds still-image fingerprints with pHash while exact matches and dismissals stay |
| `0044_channel_automation.sql` | `channels` | optional per-channel balanced-queue selection and automatic cover ordering (both default off) |
| `0045_review_decisions.sql` | `post_review_decisions` | audit trail of approve/reject verdicts with actor and origin, backfilled once from existing approved/rejected posts |
| `0046_rating_suggestions.sql` | `post_rating_suggestions` | cached advisory rating prediction per post with fingerprint, label, scores, model and supporting images |
| `0047_embeddings.sql` | `media_embeddings`, `embedding_failures` | model-tagged float vectors per image blob for local semantic search, and retry backoff for failed embedding requests |
| `0048_admin_access.sql` | `admin_principals`, `admin_sessions` | named admin accounts with hashed tokens and permission CSV, plus hashed browser sessions with per-session CSRF |
| `0049_approval_models.sql` | `approval_models` | training attempts of the learned approval-likelihood model, keeping weights, counts, holdout metrics, decision/fallback reason and data fingerprint, with the promoted model marked active |

An `authors` row still represents one `(source, source_id)` account. Grouping
lets you browse the accounts together, share one editable profile (display name,
private description, caption link) and one artist tag list, and treats them as
one artist for the optional queue shuffle and the published-gallery filter. A new
group records the account that initiated the link as its owner; later links into
the group leave that owner unchanged, and older groups were backfilled starting
with a manual account, then the lowest id. `artist_identities` resolves any
member to that owner, so old links and imports keep working and the owner can be
reassigned without touching posts. Saved posts, source snapshots, storage
paths and recurring rules keep their original accounts; `posts::get` attaches a
display-only `ArtistCredit` (owner id, curated name, selected main-source URL)
without rewriting the author. Tag reads union the group through `artist_tag_links`;
an explicit tag save rewrites every member's list under the membership lock, so a
later unlink keeps the tags. Group membership changes are serialized and committed
together.

Artist descriptions never turn into feeds on their own. Imported public bios live
in `authors.description`; `source::links` parses supported profile URLs from
those bios and from the curated `artist_profiles.description`, and
`artist_source_suggestions` stores them as suggested or dismissed. Activating a
suggestion creates an enabled `watched_sources` row owned by the artist's
representative account; until then no watch or job exists. The archive-wide
merge review combines the same name/handle tokens and live exact or fingerprint
artwork pairs used by one artist's merge panel. Its groups are proposals only:
`POST /artist-merges/merge` links the selected candidates into the keeper in one
locked transaction, while `artist_merge_dismissals` keeps "not similar" account
pairs out of both review surfaces, including across later group changes.

Channel automation has two independent per-channel switches. `balance_queue`
replaces the shuffle selector: pinned posts still go first, then the queue avoids
the last successfully sent artist while another eligible artist is waiting and
weights the remaining candidates by priority, queue age and rarity-weighted tag
novelty against recent sent tags, with a fallback so no eligible post starves.
The selector is deterministic for a fixed RNG seed in previews and projections,
while live sends draw freshly; balanced flushes update artist and tag history
only after a successful send. `auto_cover` orders the outgoing gallery after
hidden items and gallery edits are applied and before captions or messages are
planned (`media::cover::sort_media`): still images before videos, landscape or
square before portrait, larger pixel dimensions first, original order as the
tie-break. A saved manual `media_gallery_order` wins over auto cover, and auto
cover only reorders the in-memory outgoing snapshot; it never writes gallery
order, bumps the gallery revision, touches mirrors or changes archive/export
order.

`post_review_decisions` records actual manual approve/reject transitions with a
nullable actor and an origin (`manual`; the initial upgrade backfill uses
`backfill`, and the server backfill is guarded by a settings marker so a MySQL
DDL replay cannot duplicate it). Web curation records the signed-in principal
label, the bot records `telegram:<user id>`, and the CLI records `cli`. No-ops,
archive transitions, implicit queue approvals and automatic import hard-block
rejections do not write a decision. Backfilled rows remain distinguishable by
their origin.

Approval likelihood is advisory and never changes post state. Two deterministic
local scorers feed the `approval` field on post cards and detail responses. The
original smoothed-counting heuristic in `approval::score` stays the cold-start
and fallback path: it blends archive-wide, author, source and effective-tag
decision-log rates and never returns an estimate below 10 logged decisions.
`approval_model` is the pure metadata-only learned model:
`db::approval_models::score_posts` uses a promoted validated model only when one
is active and otherwise returns the heuristic estimate. Training reads the
latest explicit verdict per post from the `manual` and `backfill` origins,
ordered chronologically by `(decided_at, decision_id, post_id)`; older
reversals are superseded so a post contributes at most one label. Labeled posts
are split 80/20 chronologically: the newest `max(10, ceil(20%))` examples form
the holdout and the earlier prefix fits the model. Minimums are 60 labeled
posts, at least 10 approved and 10 rejected overall, and both classes in each
split.

The model is an L2-regularized logistic regression (penalty 1.0 on non-bias
weights, unregularized intercept, deterministic batch Newton–Raphson steps
capped at 100 iterations). Its 16 weights include an intercept plus
metadata-only features: smoothed archive, author, source and effective-tag
approval evidence centered on 0.5, the heuristic probability, questionable and
explicit rating flags, the `ai_generated` tag, media count, video presence,
total bytes, still-image dimensions and aspect ratio, and title/description
presence. Training rows use walk-forward features from verdicts strictly earlier
in the training prefix. Every validation row's features and the heuristic
baseline are computed from the feature history frozen at the end of the training
prefix, so no validation or holdout labels (nor own or later verdicts) enter
validation features, fitted weights or the heuristic baseline. When a promoted
model scores posts, its smoothed evidence comes from the deduplicated latest
explicit (`manual`/`backfill`) verdicts with the scored post's own verdict
excluded (`FeatureHistory::from_labeled_posts`), matching training semantics.
The heuristic fallback path is unchanged and still uses raw decision-log
statistics (`db::review_decisions::load_stats`, including reversals and the
post's own record) with its 10-decision cold-start minimum. No image pixels,
embeddings or external services are used. On the validation rows the trained
candidate and the frozen-history heuristic baseline are compared with log
loss, AUC and Brier score.
A candidate is promoted only when its holdout log loss is strictly lower than
the heuristic's and its AUC is no worse. A candidate that fails the comparison
or whose fit fails is rejected; unmet overall minimums, or a split or holdout
without a class, produce an insufficient-history decision. Each attempt's
stored status is `promoted`, `fallback` (rejected candidates and split-invalid
attempts) or `insufficient_history` (unmet overall minimums). In every
non-promoted case the previous promoted model stays active, and a cold start
keeps the heuristic. Brier is stored as a calibration-sensitive metric and does
not decide promotion by itself.

`approval_models` persists each evaluated training attempt with its feature version,
version string (`lr-v1-<first 12 hex of blake3 data fingerprint>`), weights,
labeled/training/validation class counts, model and heuristic metrics, decision
and fallback reason, full data fingerprint and timestamp, and marks the latest
promoted row active. `db::approval_models::model_status` and `retrain` back the
owner-only `GET /api/v1/approval/model` and `POST /api/v1/approval/retrain`
(Settings → Approval model). Retraining is synchronous and explicit; it reports
promoted, rejected, insufficient_history or unchanged. Every non-unchanged call
appends an attempt row; only a promoted candidate deactivates the previously
active row. A retrain whose current full dataset fingerprint and feature version
match the latest attempt reports unchanged without writing a new row or
changing the active model or heuristic fallback. This shortcut applies to any
latest attempt, including `insufficient_history`; a promoted latest attempt
also needs a usable active model. A first insufficient-history attempt is
recorded, while repeating it unchanged writes no row. Candidate attempts whose
dataset fingerprint differs, or a promoted attempt with a missing or invalid
active model, run and append a row. A learned score uses the active model's persisted
training-plus-validation labeled-post count as `sample_size`; the heuristic
keeps the decision-log event count. Both paths send `score`, `sample_size`,
`source` (`heuristic`/`learned`) and `model_version` (`null` or the promoted
version), and neither approves, rejects, queues or publishes a post.

`post_rating_suggestions` caches at most one advisory result per post, keyed by
the post's content/source fingerprint and model. The optional
`[rating_suggestions]` sidecar on loopback port 8791 classifies up to 12 still
images (skipping videos and animations) and aggregates the strongest label; the
worker runs `suggest_rating` jobs under a staging lock. A changed fingerprint
makes the cached result stale. Applying is an explicit CSRF-protected action
that calls the normal `posts::set_rating` path and clears the suggestion; it
never writes `nsfw_override`, state, queue or publication, and `nsfw::evaluate`
remains the only NSFW policy decision. Dismissing only removes the cached row.

`media_embeddings` stores little-endian `f32` vectors as blobs keyed by
`(blob_hash, model)` with their dimensions, while `embedding_failures` records
attempts and exponential backoff. The optional `[embeddings]` sidecar on
loopback port 8792 serves both image and text vectors in one normalized space.
The worker's embeddings lane calls `embeddings::index_batch` under a staging
lock: it embeds missing saved-post still blobs (preferring archived thumbnails,
skipping videos and animated images), records permanent skips and backoff
failures, and re-embeds when the model or dimensions change. Nearest-neighbour
search is a portable cosine scan filtered by model and dimensions, collapsing
matches to distinct posts with stable tie ordering.

Admin access keeps the configured `[web] token` as a stateless **owner** with
every permission and adds optional **named admins** in `admin_principals`.
Named tokens are random 32-byte values shown once, stored only as a blake3
hash, and carry a CSV permission set (`view`, `import`, `curate`, `queue`,
`publish`, `channels`, `storage`, `settings`); disabling a principal blocks
both sessions and bearer use immediately. Browser sessions live in
`admin_sessions` as hashed cookie tokens with their own CSRF value and a
30-day sliding expiry, so `check_csrf` verifies the authenticated principal's
token rather than one global value. A named bearer token has no stored session
and uses a deterministic CSRF derived from its token hash. `web/access.rs`
holds an explicit route-permission map enforced after authentication for every
admin API, action and page; owner-only management routes are
`GET`/`POST /api/v1/access`, `GET`/`POST /api/v1/users`,
`GET`/`POST /api/v1/settings/config`, `GET /api/v1/approval/model` and
`POST /api/v1/approval/retrain`. Telegram bot roles and Mini
App sessions keep their existing access rules and are unaffected by named
desktop admins.

Blob bytes live at `blobs/<aa>/<blake3>.<ext>` and thumbnails at
`thumbs/<aa>/<blake3>.webp`. Identical files across posts are stored once. The metadata database
tracks the blobs and their media references. The upsert path ensures each referenced
blob has a catalogue row.

## Concurrency model

* **One connection, one mutex.** `Db::call(|conn| …)` runs the closure on `spawn_blocking`
  (async callers), `Db::with` runs it inline (CLI/tests). Closures are `'static`: clone what
  they capture. SQLite uses WAL and waits up to `busy_timeout` on lock contention; a
  server backend serialises on the same mutex (one query at a time), which is the
  trade-off for keeping every existing sync call site unchanged.
* **Long-running loops.** `run` (`src/cli.rs`) starts the web server and bot by default.
  The web server owns the job worker. With `--no-web`, `run` starts the worker directly.
  `scheduler_pass` runs every 15 s by default. `serve` runs the web server and worker.
* **Background work.** The worker polls publish and storage jobs, imports and watched
  checks, gallery edits, tag suggestions, rating suggestions, embedding indexing, and
  duplicate indexing independently. The polling interval is 2 s. New gallery jobs also
  wake the gallery worker immediately. Imports and watched checks share
  `[import] max_concurrent`. Watches, tag suggestions, rating suggestions and
  embeddings use file locks in `staging/` to coordinate across processes; the rating
  and embedding lanes park without work when their respective config section is
  disabled.
* **Single-flight publishing.** The queue lease admits only one sender per item.
  `queue::lease::acquire_for_gallery` checks the outgoing gallery revision in the same
  transaction that acquires the lease.

## Flow 1 — import

The CLI, bot and web use `jobs::import_target` or its progress-reporting variant
`import_target_tracked`. Telegram forwards go directly to `jobs::import_posts`.

1. `source::fetch_target` routes the target. A `t.me/…` link → `source::telegram::fetch`
   (Bot API: forward the post into a chat, read file IDs, download, delete the copy, rebuild
   album siblings from neighbouring message IDs). If forwarding fails for a public
   link, `[import] public_telegram_fallback` permits a single-image embed fallback.
   With `[import] pixiv_backend = "native"`, Pixiv artwork imports and creator watches
   use the Pixiv client in `crates/nujijushi-sources`. The app stages originals and
   maps typed artwork data into `NormalizedPost`. For Ugoira it downloads the frame
   ZIP, stages only the ordered frames from Pixiv's animation metadata, and encodes
   one MP4 with FFmpeg. The gallery-dl backend uses its Ugoira MP4 postprocessor.
   With `[import] twitter_backend = "native"` and an X session file, individual
    X status URLs use the same crate's signed-in post client. Manual X profile
    imports include reposts through gallery-dl. With `[import] fanbox_backend = "native"`,
    individual FANBOX post URLs are parsed in the crate and fetched through the system `curl`:
   FANBOX's Cloudflare edge rejects the rustls and gallery-dl fingerprints once
   a `FANBOXSESSID` cookie is attached, and its API pins the session to the IP
   that minted it, so the backend honours `[proxy]`. FANBOX watch scans stay on
   gallery-dl.
   Individual RedNote note links use the native RedNote client. It resolves app
   share links and reads the note page, then stages the complete gallery or
   direct video and archives it under the RedNote note ID.
   Pawchive post URLs use the native client in `crates/nujijushi-sources` by default.
   It pages the public API, fetches fresh temporary links for preview-only media,
   and stages only image/video files. ZIP attachments are downloaded, their
   image/video entries are extracted with bounded sizes/counts, and the archive
   itself is discarded; nested archives and unsupported entries are skipped.
   Posts whose full file has not been imported yet (`has_full: false`) use
   Pawchive's preview thumbnail and are marked `thumbnail only (full media missing)`.
   Because a Pawchive post id is scoped by
   the upstream service, posts use `{service}_{post_id}` and authors
   `{service}_{creator_id}`; the canonical URL keeps the raw id. Creator-page
   imports still go through gallery-dl, while creator watches use native discovery
   unless `pawchive_backend = "gallery-dl"` selects the extractor fallback.
   Patreon post URLs and creator feeds try the native Patreon client in
   `crates/nujijushi-sources` first and fall back to gallery-dl for the same
   target when the client hits a transport failure, an unexpected page shape, or
   media it does not download. A restricted payload or rate limit is reported
   instead of retried through gallery-dl. Both routes share `cookies/patreon.txt`
   for entitled posts. The archive identity is the bare numeric post id and the
   canonical post URL is `/posts/{id}`.
   Other targets go through the `Source` registry. `gallerydl` stages URLs with
   `--write-metadata` and passes site cookies and the configured proxy. `localdir`
   reads folders.

   What counts as an importable target lives here as well: `source::looks_importable`
   and `source::normalize_target` are the only vocabulary, and the bot/CLI ask them
   instead of re-deriving "looks like a link".
2. Each importer returns `NormalizedPost`s: source, source id, author, title/description,
   tags, rating, `files` staged on disk. `source/normalize.rs` maps the messy per-site JSON
   (pixiv `x_restrict`, twitter `possibly_sensitive`, booru `rating`, …) into `Rating`.
   `db::tags::text_tags` adds explicit `#hashtags` and a small plain-text cue vocabulary
   (`aiart`/AI labels → `ai_generated`, `wip`, `rkgk`, `sketch`, `doodle`) from the title,
   description and available source artist bio (X author descriptions, Patreon campaign
   summaries/about text, FANBOX `creator.get` descriptions); X reposts use the original
   author's bio.
   The author fields are the trap: they are **source-specific and two of them disagree**.
   gallery-dl's `extractor/twitter.py` writes `user.name` = *screen name* and `user.nick` =
   display name (`"name": core["screen_name"], "nick": core["name"]`), while pixiv's
   `user.account` is the handle and `user.name` the display name. And with the *default*
   `metadata-user = false` gallery-dl passes the raw GraphQL user through instead:
   `user.core.screen_name`, `user.core.name`, `user.rest_id`. So `normalize.rs` keeps two
   source-aware candidate lists, accepts a twitter handle only when it passes
   `looks_like_screen_name` (`[A-Za-z0-9_]{1,50}`, optional `@` — a display name like
   `tamanegi@FANBOX` can therefore never become the handle), and falls back to the
   `@handle` in the post URL. A display name that is just the handle is dropped
   (`same_handle`). All of it happens **at import time**: a stored row keeps the author it
   was written with, so a fix needs a re-import.
3. `jobs::store_post` ingests the files, generates WebP thumbnails or ffmpeg video
   posters when available, and calls `db::posts::store_import`. With
   `[import] create_saved_post = false`, the transaction only upserts the independent
   source and its media. Otherwise it links the source identity to an existing or new
   saved post, refreshes its source tags and media, and preserves manual
   edits and matching gallery settings. New operator imports start `approved` and
   guest and watched imports start `new`. A hard-blocked tag sets the state to
   `rejected`. With guest reputation enabled, a recognized suggestion can attach to
   an existing post without replacing its archive data.
4. For saved posts, if `[storage] on_import` and a sink is enabled, `storage::enqueue` inserts `pending`
   mirror rows. Uploading happens later in the worker (flow 5).
5. `ImportOutcome` carries saved-post and source IDs, created and updated counts, skips, and any guest
   suggestion or gallery reset details. Import jobs submitted through the bot DM their
   result to the submitter.

Existing rows in `posts` remain the saved posts; queue leases, delivery history, and mirror keys keep
their original IDs. Migrated sources and new default imports still read media from their saved post's
archive unless captured independently. GC and local reclamation protect independent source media,
and it is not mirrored. SQLite backups and progress bundles include the new tables; on server
backends the metadata needs its own database dump. The next step toward split/merge is
durable item-level provenance and a separate saved gallery; a link between two post IDs is not yet enough
to compose an outgoing post from multiple sources.

## Flow 2 — publishing (the important one)

```
scheduler (15 s tick)
  └─ channels: enabled && !paused && is_due && within active hours && under daily cap
       └─ publish_channel(state, channel, dry_run=false, force=false)
            1. read queued rows by priority (balanced selection when balance_queue is on;
                  otherwise interleave eligible artists if shuffle is on)
            2. load the outgoing gallery and its revision for each candidate;
                  auto_cover reorders the in-memory gallery unless a manual order exists
                 rejected post or policy veto → queue_db::skip_with_reason
             3. pinned first; with balance_queue use the balanced selector, otherwise with
                  shuffle the first eligible item from the mixed order, otherwise consider
                  recent authors and tags with weighted selection
            4. build_plan: render caption (minijinja + 1024 clipping) and plan messages
                 (media::plan_messages: ≤10 per album, videos separate, caption on the first item)
            5. execute_plan:
                 dry_run → return the plan (that is `push --dry-run`)
                 lease::acquire_for_gallery → send_plan (retry-after honoured,
                                               transient backoff, permanent fails fast)
                 success → queue::mark_sent + channels::record_success(next_due) + audit
                 failure → retryable with no message IDs: lease released (stays queued)
                           permanent with no message IDs: state=failed
                           partial delivery: state=unknown, manual resolution required
                           all failed attempts increment the channel failure counter
```

`publish_item(state, queue_id, dry_run)` applies the same policy and lease to a
specific queued item and bypasses the schedule. Three consecutive failed attempts
pause the channel. On `run` startup, stale `sending` leases older than 600 s become
`unknown`. An operator can confirm delivery or explicitly requeue the whole post.

`flush_channel` uses the same per-item publishing path for a snapshot of current
queued rows. It skips policy vetoes and stops on a delivery error. A staging file
lock excludes other sends for that channel during the flush. When `balance_queue`
is on, the flush repeatedly runs the balanced selector over the remaining snapshot
and feeds successful sends back into its recent-artist/tag history; skipped items
never count as sent. Each item still takes its own gallery lease, and each
successful send updates the next scheduled slot.

### The projection (estimated times)

`plan_ahead` (`src/tg/publish.rs`) reads up to 200 queued items, checks `nsfw::evaluate`
and upload readiness, and simulates selection using a stable channel seed. This
read-only projection leaves blocked posts queued. Preview captions share the
publish renderer and message grouping but never build or execute an upload plan.
`scheduler::upcoming_slots` estimates times using the interval, half the configured
jitter, active hours, and the daily cap. `project_queue` returns `{queue_id, post_id, slot}`
and `preview_channel` uses the same projection to render captions. Actual sends select
from the live queue with a fresh random draw, so preview order is an estimate.

Four surfaces read it, all formatting through `publish::slot_label` (local `HH:MM` today,
`Tue HH:MM` within a week, `MM-DD HH:MM` beyond): the queue page's `est.` column, the post
page's per-channel badge (via `db::queue::for_post`), the preview page, and the CLI
(`queue ls`, `preview`). Paused and disabled channels have no scheduled ETA. While
scheduling is off, the web preview shows estimated slots for an enabled schedule
and renders the held first post when present.

`scheduler_pass` (src/cli.rs) also writes `settings['scheduler.tick']` on every pass.
The dashboard and `GET /api/status` expose the heartbeat as
`{last_tick, age_secs, age, stale}`. The dashboard shows a banner when the heartbeat
is missing or older than 120 s. `serve` leaves scheduling off.
The scheduler, CLI `push`, Telegram `/publish`, and the web worker all use `publish_channel`.

`POST /api/v1/publish` queues `publish_channel` or `publish_item` and returns JSON.
The worker executes the send (see Flow 3).

Caption rendering lives in `render/`: `build_context` prepares safe HTML values (author,
description, hashtags, source link, nsfw/spoiler flags), `Renderer::render` applies the
channel's template, `truncate::fit_caption` clips to 1024 characters and closes any tag it
cut through. The bundled Default, Compact, and Detailed presets live in
`templates/captions/`. A channel can also supply its own inline template.
The canonical `ai_generated` tag is an independent caption disclosure, included before
the template body so regular tag limits and tail clipping cannot remove it.

## Flow 3 — the web UI

Axum serves the React admin shell at the browser URLs and JSON at `/api/v1/*`.
The Vite bundle is embedded when built before Cargo. Set `NUJIJUSHI_REQUIRE_WEBUI=1`
to require that bundle at build time. A Rust-only build still starts the HTTP server
and job worker. Known admin pages return 503 with build instructions. Assets,
metrics, and the Telegram webhook have their own routes.

The same bundle also builds `webui/app.html`, a phone-first entry served at
`/app` and `/app/*` (under `[web] base_path` too). It uses path routing rather
than a hash so Telegram's launch fragment is left alone, and it calls the same
`/api/v1/*` JSON endpoints as the desktop admin. Inside Telegram it validates
`Telegram.WebApp.initData` with `[telegram] bot_token` and resolves the user
through `bot::access`. The exchange returns a stateless HMAC bearer token; the
signed payload carries the user id and one of two roles. Admin sessions can use
the whole `/api/v1/*` surface and receive a media ticket (`?t=`) because
`<img>`/`<video>` cannot set headers. Guest sessions only reach
`GET /api/v1/app/me`, which returns that user's own submissions, review states,
`reputation::balance`, and `reputation::standing` (rank plus the participant
count, never another user's identity or balance). Guests never receive a media
ticket. The app document's CSP allows the Telegram SDK and Telegram iframes; the
admin document keeps its strict frame policy.

Job lists use an exclusive id cursor (`?limit=…&before=…`) so the admin and
mobile Jobs/Import screens can append older pages while new jobs keep appearing
at the top. The mobile post grid also supports long-press selection and the
existing `POST /api/v1/posts` bulk actions (`sel_<id>` plus approve/reject/queue).

`[web] base_path` mounts the whole router under one prefix. Axum strips the
mount before dispatch, and the shell passes the prefix to React for browser
URLs. Admin JSON and form paths stay relative to the app root.

The React app loads its CSRF token from `GET /api/v1/session` using the HttpOnly
session cookie. Sign-in uses a short-lived cookie-bound challenge and accepts the
owner token or a named admin token; a named sign-in creates a server-side session
cookie. The session response returns the CSRF token and
`principal { label, owner, permissions }`. Protected API requests with an expired
or revoked session return 401. Every admin write validates the authenticated
principal's CSRF with `check_csrf`, and the central route-permission map in
`web/access.rs` authorizes reads, mutations and owner-only management after
authentication. Admin writes are URL-encoded, validate CSRF and return an action
message, optional location and any new job IDs.
Media and thumbnails are served from the authenticated blob routes. The post grid
uses `/thumb/{hash}`. Browsers can reuse thumbnails for a day in their private
cache, keyed by URL and session cookie. On revalidation, the ETag identifies the
actual WebP bytes. The post gallery loads full-resolution still images from
`/media/{hash}` and uses thumbnails for video posters. Reclaimed files use
local thumbnails in the gallery; opening a full-size file fetches the exact
recorded object from an enabled restorable sink and verifies its hash without
restoring the blob on disk.

```
POST /api/v1/publish                     → publish a channel or queue item
POST /api/v1/channels/{id}/flush         → publish the channel's queued posts in succession
POST /api/v1/storage/drain               → upload pending mirrors
POST /api/v1/storage/cleanup             → apply a confirmed cleanup preview
POST /api/v1/storage/prune               → reclaim verified remote-backed files from a confirmed preview
POST /api/v1/import                      → import one job per target
POST /api/v1/jobs/retry                  → retry a failed import in a new job
POST /api/v1/watches/{id}/check          → check a watched source
POST /api/v1/posts/{id}/tag-suggestions  → suggest tags
POST /api/v1/posts/{id}/rating-suggestion → run, apply or dismiss a local rating suggestion
POST /api/v1/posts/{id}/media            → reorder artwork, merge or compress images
GET /api/v1/embeddings/search?q=…        → local semantic search over saved posts
GET /api/v1/posts/{id}/similar           → locally similar saved posts
GET/POST /api/v1/access                  → owner-only named admin management
GET /api/v1/approval/model               → owner-only approval-model status and thresholds
POST /api/v1/approval/retrain            → owner-only synchronous retrain (CSRF, no job)
```

Job submissions return 202 with job IDs. Publish, storage drain, and import retry
requests deduplicate matching active jobs. A fresh import submission creates one
job per target. The worker dispatches each job and records its progress. The JSON read handlers
and `GET /api/v1/jobs/{id}/status` share `JobView`. React polls active jobs and
refreshes the current data on completion. While a channel queue is visible,
React polls `GET /api/v1/channels/{id}/queue/status` for a revision so sends from
the scheduler or another tab appear. `GET /api/status` remains admin-only.
Public `GET /healthz` reports liveness and the version, Git revision, and dirty
state captured at build time.

Settings loads `GET /api/v1/settings/storage` separately from the settings page
data. The authenticated endpoint briefly caches a blocking filesystem scan. It
reports available capacity on the archive-home volume separately from the space
used by the blob store, thumbnails, database and staging files.
The owner-only **Settings → Configuration** panel reads
`GET /api/v1/settings/config` and saves changed fields with
`POST /api/v1/settings/config`. `config::edit` owns the field schema (labels,
help, defaults, env names and ranges), redacts secret values, validates the
whole candidate file with the same config rules, checks the file revision and
writes `config.toml` atomically with mode 0600 through `toml_edit`, preserving
comments and unknown keys. The running `AppState` keeps its startup `Config`;
the UI and API response tell the operator to restart before changes apply.

The owner-only **Settings → Approval model** panel reads
`GET /api/v1/approval/model` and submits `POST /api/v1/approval/retrain` with
CSRF. The action runs synchronously (`job_ids: []`, `location: "/settings"`)
and returns `changed`, `status` (`promoted`, `rejected`, `unchanged` or
`insufficient_history`) and the updated status object. Neither endpoint is
available to named admins even with the `settings` permission, and retraining
never changes post state.

The grid (`db::posts::card_select`) is one projection with three shared rules: nsfw
(`Rating::nsfw_sql`), delivered (`db::queue::DELIVERED_STATES`) and how a submitter is named
(`submitter_sql` → `@handle`, first name, else the ID). `/posts` hides sent and rejected
posts by default. Use `?sent=all` to include sent posts, `?sent=yes` for sent posts
only, and `?state=all` to include rejected posts. The CLI lists all states unless
filtered. React appends batches from `/api/v1/posts/cards` with an import-time and
ID cursor. The card badge identifies Telegram submissions from guests.

`GET /api/v1/posts` and `/api/v1/posts/cards` accept `sort=recommended`, which
forces state `new`, preserves the other active filters, and ranks the full
candidate set server-side (`db::posts::cards_all`) by raw unrounded predicted
approval probability descending, then `imported_at DESC, id DESC`. With no
estimate yet (cold start below 10 decisions) candidates fall back to
newest-first order; without a probability, unestimated candidates follow the
scored ones newest-first. The ranked cards response returns a deterministic opaque
cursor; page links preserve `sort=recommended`. An omitted or empty `sort`
keeps the default SQL newest-first order and unchanged responses, and any other
value is a `400`.

Post cards and the post detail response include an optional `approval`
likelihood: `{ score, sample_size, source, model_version }` or `null` when no
estimate exists (below 10 logged decisions with no active model). The backend
uses `db::approval_models::score_posts` (and its `score_post` wrapper for one
post), which returns the active promoted model's learned estimate and otherwise the heuristic from
`db::review_decisions::load_stats` and `approval::score`. Learned estimates
carry the model's training-plus-validation labeled-post count and version;
their feature history uses the deduplicated latest explicit verdicts with the
scored post's own verdict excluded. Heuristic fallback estimates keep the raw
decision-log count and `model_version: null`.
The React `ApprovalMeter` hides on cards when null, shows "Not enough history
yet" on detail, and names the learned model and version when active. Scoring is
informational only and never approves, rejects, queues or publishes a post.

### Curation and gallery edits

* `web/setup.rs` places the first post in `held` for preview. Confirming the preview
  releases it and enables scheduling. `web/routes.rs` verifies the bot's
  posting rights when creating a channel or changing its Telegram destination.
* `jobs/watch.rs` handles manual and automatic feed checks. The worker queues enabled
  watches on startup and as they become due, 24 hours after the last attempt started.
  Checks record discoveries and the checkpoint before downloading so later checks can
  retry pending items. After its first complete scan, a native Pixiv watch compares the
  creator index with stored artwork IDs and requests summaries only for newly visible
  IDs. Two complete scans that omit a pending ID defer its retries until it reappears.
  A native Pawchive watch pages the public creator listing, keeps only posts with
  image/video media, and saves the newest publication time as its checkpoint;
  `pawchive_backend = "gallery-dl"` moves the scan to the extractor instead.
  A Patreon watch discovers through the native client first and lets the same
  `Feed` run the gallery-dl scan when the client returns `None`; the fallback
  keeps only image/video items and skips a post the session explicitly cannot view.
  X watches scan `/media` and `/reposts` separately with gallery-dl and combine
  both before advancing their checkpoint. Reposts use the repost activity time
  for discovery but the original post ID and URL for downloads and deduplication.
  `duplicates.rs` indexes still images in batches with a 64-bit DCT pHash for the
  duplicate inbox. Settings can clear that derived index and queue every still
  again; exact blob-hash pairs stay live and dismissals are kept.
* `jobs/tag_suggestions/` sends still images to FoidFinder on loopback. The optional
  Danbooru fallback resolves character names and franchise metadata. Reviews,
  supporting image positions, and catalog mappings are stored in SQLite.
* `jobs/rating_suggestions/` runs the optional `suggest_rating` job through the
  local rating-detector sidecar. Up to 12 still images are classified, the
  strongest label is aggregated and cached in `post_rating_suggestions` with a
  content/source fingerprint and model, and stale results are refused on apply.
  `POST /api/v1/posts/{id}/rating-suggestion` handles run/apply/dismiss with CSRF
  and the `curate` permission; applying calls only `posts::set_rating`, so
  `nsfw_override`, state and `nsfw::evaluate` policy stay unchanged. The desktop
  and mobile post pages show the advisory result and evidence links. `doctor`
  reports the **Rating detector** line.
* `src/embeddings/` is the loopback client and bounded indexer for the optional
  embedder; `db::embeddings` stores vectors and failure backoff. When enabled,
  the worker's embeddings lane backfills saved-post still images automatically,
  skipping videos/animated files and re-embedding on model or dimension changes.
  `GET /api/v1/embeddings/search` embeds the query text locally and returns
  nearest distinct-post cards; `GET /api/v1/posts/{id}/similar` returns similar
  posts excluding the post itself. Both require `view` and are exposed in the
  desktop and mobile UI only when embeddings are enabled. `doctor` reports the
  **Embedder** line.
* `web/access.rs` implements owner-only named-admin management: list principals
  with active session counts, create with a one-time plaintext token, validate
  labels and permission names, and disable, enable or revoke sessions with CSRF.
  `webui/src/screens/access.tsx` is the owner-only Access screen;
  `webui/src/permissions.ts` plus `context.tsx` hide or disable unavailable
  navigation and actions for named admins while the server remains authoritative.
* `jobs/media_merge.rs` creates a merged image or compressed image derivative;
  `jobs/video_compress.rs` prepares a verified, size-bounded H.264/AAC MP4 with
  `ffmpeg` and `ffprobe`. Video fitting is an explicit background gallery edit,
  not part of import or a publishing request. It retains the original video in
  the same undo-source model as still-image compression. The gallery
  edit and job success commit together. `db::media_merges::outgoing_post` applies
  hidden items and active derivatives for publishing, mirrors, and share exports.
  The archive retains source blobs for undo and full backups. Re-imports preserve
  matching edits and report gallery resets when source files change.
* Batch compression uses the existing gallery-edit job kind and stages each JPEG
  before committing the gallery in one transaction. Undo-history cleanup keeps the
  active gallery, drops undo and unsaved tag-suggestion records for eligible sent
  posts, and rechecks blob references before unlinking files; it never offloads
  published media to a sink.

The webhook endpoint is separate from the UI: `POST /tg/webhook` checks
`X-Telegram-Bot-Api-Secret-Token` in constant time, builds a `bot::Bot` and hands the body to
`handle_webhook_body`. It returns 200 on success, 400 for a bad update, 500 for an
internal handler error, and 503 when the bot is unavailable. Bad secrets get 403.

## Flow 4 — the Telegram bot

In polling mode `Bot::run` refreshes private command menus; in webhook mode the web server
performs that one startup refresh (a one-shot run does it directly). `Bot::run` then either
polls `getUpdates` (offset persisted in `settings['bot.offset']`, a leftover webhook is deleted
first) or registers the webhook and lets the HTTP endpoint feed it. Both paths converge on
`Bot::handle`:

```
update → Message?
  ignore bots and non-private chats
  access::resolve(user)      config admins → DB role → config guests → public → refuse
  refresh this chat's command menu from the same rules as /help and dispatch
  forwarded post with media → source::telegram::from_forwarded → jobs::import_posts
  else commands::parse → dispatch checks permission → handler checks any quota → reply
update → my_chat_member (became admin of a channel)
  channels::upsert_discovered (alias slugged, enabled = false) + DM every config admin
```

Replies are HTML, escaped, chunked to Telegram's 4096 limit (`bot/reply.rs`).
Import links become `jobs` rows (`submitted_by` set); the worker DMs the outcome back.
A **guest** batch also DMs the admins (`bot::admin_recipients`: config admins plus users the
bot promoted, deduped, minus the submitter) with the handle, the count and the links — and
the card grid identifies the submitter. With `[bot] guest_reputation` enabled,
review verdicts, rediscoveries, and known publications can create score events.
The notification monitor claims events before sending guest DMs.

## Flow 5 — storage mirrors

`storage::sinks(state)` builds the enabled sinks from config. `enqueue` writes `pending`
rows; `storage::drain` (worker, `storage sync`, dashboard button) takes pending rows first
and retries failures older than a minute, so a broken row cannot starve newer uploads.
It builds the shared payload with `storage::plan` — `<source>/<artist>/<source_id>/NN.ext` plus
a `post.json` sidecar — and calls `Sink::put`, recording `done` with an external ID or
`failed` with the reason. Rows for a sink that is no longer enabled become `blocked`
instead of being retried. Local, WebDAV and S3 sinks write the layout, and the
full archive goes with it: `db::archive` classifies each post's blobs into the
`published` outgoing gallery, `originals/` (imported files that are not
published - undo sources, hidden images) and `edits/` (merge and compression
outputs that are not published), stored at content-addressed keys. The S3 sink
signs every request with AWS Signature Version 4 (the same shared client and
proxy, but redirects are refused because a SigV4 signature is host-bound).
`storage sync` walks least-recently-attempted posts that still lack a completed
sink or whose completed restorable mirror has no file ledger, so bounded runs
reach old archive content; `--refresh` rotates completed rows the same way. A
successful restorable upload commits its `done` mark and exact ledger in one
`db::mirrors::complete_upload` transaction, and `upload_conflict` refuses a plan
that would overwrite an archived remote-only object or claim a missing file the
ledger does not prove. Garbage collection keeps a blob catalogue row while a
mirror ledger still points at it, and remote deletion takes the same exclusive
storage lock as reclamation.
Each restorable sink records what it actually holds in the `mirror_files`
ledger; rows whose role, hash and key still match survive a re-upload, so a
pruned local copy (marked `archived_at`) never loses its claim. Gallery edits
re-queue completed mirrors in the same transaction, keeping the remote copy
current. The Telegram sink
sends the published gallery only (messages cannot be re-assembled into files)
and records per-group
message ids after each chunk, so a crash or retry resumes at the next group instead
of duplicating the ones already delivered. `post.json` carries `"schema": 2` so
future layout changes stay detectable.

With `[storage] prune_sent_after_days` (0 by default), the worker also runs a
retention sweep every 6 hours (`storage::prune`), retrying a busy archive after
30 seconds. The same pass is available as Settings → Reclaim mirrored media and
`storage prune`. Explicit manual age 0 uses the current time as the cutoff;
automatic retention is still disabled when configured to 0.
Planning reads every eligible sent post in bounded batches
without building upload manifests. The reclaim limit counts only posts with
reclaimable work, so old already-remote or still-mirroring rows cannot starve
newer ones. A file loses its local copy only when every
configured restorable sink's `mirror_files` ledger holds exactly that role, hash
and key; a completed mirror predating that ledger is reported as needing
`storage sync --refresh`, never trusted as proof. Shared blobs are deleted only
after every eligible owner has that exact coverage, and all owners' rows are
marked `archived_at` in one transaction before the unlink (a failed unlink clears
them all again). Manual reclamation confirms a frozen cutoff/limit/revision and
the worker rejects a changed plan before touching files; a covered file that is
already missing locally has any unmarked ledger rows reconciled without
counting toward the post limit or rewriting existing marks. `storage restore` fetches
the archived files back from one sink, hash-verified, and the publish plan
refuses to send a post whose media is remote-only, so an un-restored post fails
before the lease instead of half sending an album.
New mirror uploads use the current outgoing gallery, as does `export --share`.
Completed mirrors keep the media from their original upload. `export --with-media`
backs up the database and full blob store, including source images used for undo.

## Flow 6 — configuration and health

`nujijushi init` writes `config.toml` (0600) + opens the DB. `doctor` is the health report:
directory, schema, channels, discovered channels, bot users, external tools, cookies, tokens,
access switches, storage sinks, optional **Rating detector** (`[rating_suggestions]`) and
**Embedder** (`[embeddings]`) loopback sidecars, proxy, then online checks (getMe,
per-channel admin rights, webhook vs polling) and the `--strict` exit code. Both
optional sidecars are loopback-only services on ports 8791 and 8792 by default; their
shipped `contrib/` implementations bind `127.0.0.1` and make no outbound requests at
runtime.

Configuration is layered over `config.toml` and environment variables at startup
(`Config::load`); the file editor reads and writes the file only, marks env-overridden
fields, and never echoes secret values. Saving requires a matching content revision,
validates with the same parsing rules, and leaves the live process unchanged until a
restart. The owner token is required for `GET`/`POST /api/v1/settings/config`; named
admins do not receive this editor even with the `settings` permission.

## Roadmap — composing saved posts from sources

The first migration adds separate source IDs while keeping the old `posts` IDs as saved
posts. Imports create or refresh the default saved post unless `[import] create_saved_post`
is false. Merge and split of saved posts are not implemented yet.

1. Add a source browser and create-saved-post action for already archived material.
2. Give each selected gallery item durable provenance and let an outgoing gallery draw
   from several sources, or let one source feed several saved posts. Do not use `media.id`
   for provenance: a re-import can replace it. Use a stable source item identity or a
   versioned reference with blob hash and occurrence. Reuse blobs rather than copying them.
3. Make source refresh independent of curated or queued galleries. Keep the revision
   check under the send lease and never recreate in-flight or unconfirmed jobs as fresh
   deliveries. Sent revisions and existing mirror keys should stay intact; check shared
   blob GC, restore ledgers and export/merge round trips before release.

Decide how to credit contributors when a saved post combines material submitted by
several people.

## Error model

`crate::error::Error` (`Io`, `Db`, `Json`, `Config`, `NotFound`, `Invalid`, `Template`,
`Image`, `Telegram`, `Process`, `Timeout`, `Join`, `Other`) with a `Result<T>` alias used
everywhere. The Telegram transport uses `TgResult<T>` = `Result<_, TgError>`, where
`TgError` is `RateLimited { retry_after }` / `Transient` / `Permanent`; `TgError::classify`
decides from the Bot API message, `is_retryable` drives the retry policy.

## Traps already paid for

* `Bot::copy_message` returns `MessageId`, not `Message` — use `forward_message` when you
  need the media file ids (we delete the copy right after).
* `InputMedia` is an enum of structs: set `caption`, `parse_mode`, `has_spoiler` on the
  variant, and put the caption on **one** item only or clients break the album layout.
* `Message::photo()` returns every size; the last one is the largest.
* A `webhook` on the token makes `getUpdates` fail (409); two pollers do the same. Polling
  deletes a stale webhook at startup.
* `rand::rng()` is not `Send`: never hold it across `.await` (it broke a spawned publish once).
* `Db::call` closures must be `'static` — clone ids/strings before the `move`.
* SQLite foreign keys are on: media rows require their blob row (upsert inserts it defensively).
* Captions are clipped after rendering, so the clipping code must close open HTML tags.
* Insta snapshots: `INSTA_UPDATE=always cargo test --test captions` to regenerate, then read
  the diff before committing.

## Test map

| file | covers |
|---|---|
| unit tests in each module | parsing, layout, scheduling math, truncation, access matrix, sinks |
| `tests/flow.rs` | import → queue → publish, incl. idempotency, partial delivery, `publish_item`, balanced selection and auto cover ordering |
| `src/db/live_tests.rs` + `tests/live_flows.rs` | live PostgreSQL/MySQL schema upgrades, migration replay and locking, and import → queue → publish when the test database URLs are set (CI matrix) |
| `tests/bot.rs` | roles, commands, discovery, t.me ingest, quotas, forwarding |
| `tests/web.rs` | session/CSRF, named admin tokens/sessions/permission map, channel automation switches, approval model status/retrain and payloads, Recommended ordering, rating suggestions, semantic search/similar posts, `/api/status`, `/api/v1/*` admin actions and jobs, gallery edits, artist profiles/shared tags/watch suggestions, watches, duplicate review, Mini App admin/guest sign-in, guest-scoped dashboard, media tickets and job pagination |
| `tests/webhook.rs` | Telegram webhook authentication and update delivery |
| `tests/storage.rs` | sinks vs. a real WebDAV server, proxy routing, backfill, failures |
| `tests/captions.rs` + `tests/snapshots/` | the exact caption text per channel configuration |
| `webui/tests/admin.spec.ts` | React workflows, channel switches, heuristic and learned approval meter, Recommended sort, owner approval-model Settings panel, rating suggestions, semantic search and similar posts, owner access management and limited-admin UI, queue updates, gallery edits, full-resolution images and cached grid thumbnails, and responsive layout |
| `webui/tests/app.spec.ts` | mobile app admin/guest sign-in, long-press bulk review, queues, import, jobs pagination, guest rating/rank privacy and mobile layout |
| `contrib/embedder/test_embedder.py`, `contrib/rating-detector/test_rating_detector.py` | sidecar HTTP contracts, input limits, error handling and label/vector validation (model-less unit tests) |
