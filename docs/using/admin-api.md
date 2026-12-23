# Admin API

## Authentication, CSRF and permissions

The owner token from `[web] token` or `NUJIJUSHI_UI_TOKEN` authenticates the admin API and browser UI. It is stateless: the `Authorization: Bearer` header works over HTTPS or a local connection, and signing in with the owner token sets the derived owner session cookie. The owner has every permission and is the only identity that can manage admin users (`GET`/`POST /api/v1/access`) or Telegram bot users (`GET`/`POST /api/v1/users`); the owner is not stored in the database and cannot be listed, disabled or revoked through the admin-user API. Telegram Mini App admins keep their existing full admin access, and guest app sign-in, media tickets and thumbnail tickets are unchanged.

Named admin users are managed by the owner through `/api/v1/access` and sign in with their own token instead of the owner token. A named token is shown once when created, stored only as a blake3 hash, and never logged. Signing in with a named token creates a server-side session cookie: the cookie contains a random token whose hash is stored in `admin_sessions`, the session has its own CSRF value, and it expires after 30 days of inactivity. `POST /api/v1/logout` deletes the current named session. Revoking sessions or disabling the admin account invalidates existing cookie sessions immediately; a disabled account also stops accepting its named bearer token and cannot sign in until re-enabled. Enabling a disabled account does not restore sessions that were already revoked. Sessions can also be used directly with `Authorization: Bearer <named token>`; a bearer token has no server-side session, so its deterministic CSRF value can be read from `GET /api/v1/session` with the same bearer header, and disabling the admin is what invalidates it.

Owner-only admin-user management uses these endpoints (the desktop **Access** screen calls the same ones):

* `GET /api/v1/access` returns `{"principals": [...]}` where each row has `id`, `label`, `permissions` (an array of permission names), `created_at`, `last_used_at`, `disabled`, and `active_sessions`. The owner token is not listed, and tokens or token hashes are never returned.
* `POST /api/v1/access` requires `csrf` and `action`:
  * `action=create` with `label` and `permissions` (a comma-separated list such as `view,curate`; empty means no permissions, and `perm_<name>=on` checkbox keys are also accepted). It returns `message`, `job_ids`, `location` and the new `principal`, plus `token` containing the plaintext token **once**. The caller must save it; it cannot be retrieved again. Labels are trimmed, must be 1–100 characters and contain no control characters; unknown permission names return `400`.
  * `action=disable` and `action=enable` with `id` disable or re-enable the named admin. Disabling also revokes every browser session and immediately stops its bearer token from authenticating.
  * `action=revoke` with `id` revokes every browser session for the admin without disabling its token. Enabling a disabled admin does not restore sessions revoked earlier.

  Missing or unknown ids return `400`/`404` like other admin actions, and a wrong `csrf` returns `400`. Named admins, even with every permission, receive `403` on `/api/v1/access`. See [Admin access](../operating/access.md) for the permission matrix, UI behavior and limits.

`GET /api/v1/session` returns:

```json
{
  "csrf": "…",
  "principal": {
    "label": "Owner",
    "owner": true,
    "permissions": ["view", "import", "curate", "queue", "publish", "channels", "storage", "settings"]
  }
}
```

The owner label is `Owner`; a named admin reports its label, `"owner": false`, and its granted permissions in canonical order (`view`, `import`, `curate`, `queue`, `publish`, `channels`, `storage`, `settings`). `GET /api/v1/session` and `POST /api/v1/logout` require authentication but no particular permission.

Every authenticated admin POST/DELETE with a form body (including `/api/v1/logout`) must include `csrf` from the authenticated identity's session response; the unauthenticated login and app-session endpoints use their own challenge or Telegram init-data verification instead. CSRF values are bound to the identity and, for a named browser session, to that session: an owner CSRF value does not work with a named session, a named CSRF value does not work with the owner cookie or another named session, and a bearer token's CSRF value is derived from that token. A missing or wrong `csrf` returns `400`. Unauthenticated API requests return `401` with a JSON `{"error": …}` body and `Cache-Control: no-store`; an authenticated admin without the required permission gets `403` with a JSON `{"error": …}` body from API paths, or an HTML 403 page when opening a forbidden browser page.

Permissions are checked centrally after authentication for every admin page and API route. All reads and browser pages require `view` (the owner-only pages are the exception); mutations are mapped by area:

| permission | allows |
|---|---|
| `view` | admin pages and read endpoints, post cards/details, artists, queue pages, jobs, imports list, sources, duplicates, watches, recurring rules, settings reads, storage previews, media/thumbnail reads for signed-in sessions, semantic search and similar-post reads |
| `import` | `POST /api/v1/import`, `POST /api/v1/jobs/retry` |
| `curate` | post review/edit/delete/tag/media/tag-suggestion/rating-suggestion actions, duplicate review actions, recurring-media rules, watch and artist profile/group/merge/account changes |
| `queue` | `POST /api/v1/posts/{id}/queue`, `POST /api/v1/setup/queue`, `POST /api/v1/queue/action` |
| `publish` | `POST /api/v1/publish`, `POST /api/v1/channels/{id}/flush` |
| `channels` | channel create/edit/delete, template preview, schedule pause/resume and preview confirmation |
| `storage` | `POST /api/v1/storage/drain`, `POST /api/v1/storage/cleanup`, `POST /api/v1/storage/prune`, `POST /api/v1/storage/rejected-media` |
| `settings` | `POST /api/v1/settings` (default queue channel; the configuration editor below is owner-only) |

Owner-only routes are `GET`/`POST /api/v1/access`, `GET`/`POST /api/v1/users`, `GET`/`POST /api/v1/settings/config`, `GET /api/v1/approval/model`, `POST /api/v1/approval/retrain`, and the `/users` and `/access` pages. The `/settings` page itself requires `view`, but its Configuration and Approval model sections are owner-only. The semantic search read routes, `GET /api/v1/embeddings/search` and `GET /api/v1/posts/{id}/similar`, require `view`. Post reads with an `approval` estimate and the Recommended ordering below also require only `view`; model status and retraining are never available to named admins, even with every permission. Unknown admin API routes are denied for named admins. Login, health, metrics, static assets and the Telegram webhook remain public, and `/healthz` reports only build/liveness metadata.

The desktop admin mirrors this permission map: it hides unavailable navigation entries, guards restricted screens with an **Access denied** explanation, and renders action controls read-only with disabled buttons when the signed-in named admin lacks the required permission. The server still enforces every rule. The Telegram bot and Mini App roles are separate and unchanged, and the phone-first app keeps its existing navigation and controls; see [Admin UI](admin-ui.md#admin-access-and-permissions) and [Admin access](../operating/access.md).

For bearer clients, first read `csrf` from `GET /api/v1/session` with the same authorization, then include it in the form body of each write.

To import a post, submit `POST /api/v1/import` with the URL in `targets` and optionally set `reuse_active=true` to receive the existing job ID if an operator import of that URL is already pending or running. To add a watched feed, submit `POST /api/v1/watches` with `url`, `name`, optionally `initial_batch` (the first-check limit: default 10, maximum 3000) and optionally `author_id` to attach it to an archived artist account. The attachment groups feeds on that artist's page; posts the feed discovers keep the author from their own source metadata and are not reattributed. `GET /api/v1/watches` lists them with a `source` key (`pixiv`, `fanbox`, `pawchive`, `twitter`, `bluesky`, `danbooru` or `gelbooru`), the owning `author_id` and the latest job. Include the configured base path before `/api/v1`.

`GET /api/v1/jobs` returns the job page: `jobs`, `kinds`, `states`, `waiting`, `parallel`, and `next_cursor`, which you pass back as `before` for the next older page; filter with `kind` and `state`, and set `limit` from 1 to 100 (default 50). Poll `GET /api/v1/jobs/{id}/status` for one job. Both use the same `JobView` shape as the Jobs screen and other readers: `started_at` and `finished_at` are nullable RFC3339 timestamps, and `elapsed_secs` is a nullable integer measured from when the worker claimed the job, excluding queue wait. `elapsed_secs` is null for a job that has not started, for records from before timing was kept, and when a restart interrupted the job before its finish was stored. Each `kinds` entry carries `kind`, `label`, `description` and `target`; the last two are display strings describing the kind and what its target identifies and scopes.

On this endpoint, `waiting` counts pending `import` jobs regardless of the list filters, and `parallel` is the configured slot limit for the shared import and watch-check worker. These are not totals for all job types. Scheduled publishes and automatic storage passes don't create records on this endpoint.

`GET /api/v1/channels/{id}/edit` returns `channel.shuffle_queue`. Include `shuffle_queue=true` or `shuffle_queue=false` in the channel edit form to set [artist-based queue ordering](scheduling.md). Omitting the field leaves the current setting unchanged.

`GET /api/v1/channels/{id}/edit` also returns `channel.adaptive_pacing`. Include `adaptive_pacing=true` or `adaptive_pacing=false` in the same form to set [queue-depth pacing](scheduling.md); omitting it leaves the setting unchanged.

`GET /api/v1/channels/{id}/edit` also returns `channel.balance_queue` and `channel.auto_cover`, both `false` by default. Include `balance_queue=true` or `balance_queue=false` in the channel edit form to set [balanced queue selection](scheduling.md); include `auto_cover=true` or `auto_cover=false` to set [automatic cover ordering](scheduling.md). Omitting either field leaves the current setting unchanged. When both `balance_queue` and `shuffle_queue` are true, **Balance queue** wins in every selection path. The same flags are exposed on the queue page's `channel`, preview page's `channel`, and dashboard `channels` entries. Auto cover only reorders the outgoing gallery for planning and sending when the post has no saved `media_gallery_order`; the channel edit response does not change gallery order or revisions.

Jobs, Import, the dashboard, and live job status include `related` navigation data: `channel` and `watch` are `{id, title}` or null, and `post_id` is the related saved-post ID or null. For a publish-item job, these can identify the channel and saved post before the job has a result. `payload` and the top-level `post_id` keep their existing meaning.

`GET /api/v1/import` exposes `create_saved_post`. When false, `POST /api/v1/import` archives sources and rejects `channel`. `GET /api/v1/jobs/{id}/status` reports the first imported source as `source_post_id`; `post_id` is still a saved-post ID and is `null` for an archive-only import.

`GET /api/v1/sources` lists imported sources newest first; pass `limit` and the returned `next_cursor` as `before` for older rows. `GET /api/v1/sources/{id}` returns source metadata, ordered media hashes, and `saved_post_ids`. `archive_only` means there are no linked saved posts. If `independent_media` is false, the media comes from the linked saved post's retained gallery. `metadata_legacy` indicates that source metadata was backfilled from an older saved post and may be incomplete. `GET /api/v1/posts/{id}` returns the reverse link in `source_post_ids`. These source reads are admin-only; source IDs cannot be used to queue posts.

`GET /api/v1/posts/{id}` includes `post.artist_id` when the post has an identified artist. `GET /api/v1/artists/{id}` returns the opened account as `artist`, all accounts in its group as `accounts` (or just the opened account), and their saved post cards, including sent and rejected posts. The saved view also accepts `search` (title, description, artist or internal Post # with an optional leading `#`), `tag` (comma-separated, at most 8, all must match), `state`, `source`, `nsfw=yes|no`, `ai=yes|no` and `sent=yes|all|not_queued`; leaving them out keeps every saved state and sent post. With `view=sources` it returns the group's source records instead, including each record's `source`, whether it is archive-only, and a `saved_post_id` where a link exists. Each response also includes `view`, `saved`, `sources`, and `next_cursor`; only the requested list is populated. Pass the returned token back as `cursor` with the same `view` for older entries. `limit` defaults to 24 and is capped at 60. Posts list responses include `archive_total` (all posts regardless of filters) alongside the filtered `total`; the Posts grid shows both when they differ.

`GET /api/v1/artists/{id}` also returns the shared `artist_tags` and `can_edit_tags`, every watched feed owned by the group's accounts as `watches`, the editable `profile` object (`name`, `description`, `main_source`, `gallery_enabled`), and `watch_suggestions` for supported accounts that have no feed yet. `source_description` is the latest imported public bio as plain text, or null. `source_suggestions` and `dismissed_source_suggestions` list inactive profile links found in imported bios and the private profile description: each has `id`, `account_id`, `source`, canonical feed `url` and `origin` (`source` or `profile`). Suggestions are not watched feeds and create no jobs. `POST /api/v1/artists/{id}/source-suggestions` with `csrf`, `suggestion_id` and `action=activate|dismiss|restore` activates one into an enabled watch for the artist's representative account (same default first check limit as adding a feed), hides it as dismissed, or restores it. `artist` is the group's representative account with the profile name applied, so opening any linked account returns the same page. Save the profile with `POST /api/v1/artists/{id}/profile` and `csrf`, `name` (blank restores the original), `description` (admins only, at most 2000 characters) and `main_source` (`''` for the configured gallery or no link, `account:<id>`, or `watch:<id>`); `view` returns to the opened view. The response's `location` names the representative page. `GET /api/v1/artists?q=…` lists one row per artist with aggregated `saved`, `source_records` and `watches`, the distinct `sources`, and `watch_state` (`none`, `active`, `paused` or `mixed`), plus the `unassigned` feeds that no account owns and the `platforms` available to the filter; pass `cursor` for older rows. `q` matches profile names, linked account names, handles, platforms, IDs, profile URLs and watched-feed names/URLs as substrings, including romanized spellings of Japanese kana and Cyrillic names (also folded accents and long-vowel variants), so prefixes work from either script. `platform=pixiv` keeps only artists with a linked account on that platform, and `watched=yes|none|active|paused|mixed` filters by watched sources (`yes` means at least one watch of any state). The filters combine with each other, with `q`, and with `cursor` paging. `POST /api/v1/artists/{id}/tags` with `csrf`, `action=replace_artist_tags` and a comma-separated `tags` field replaces the shared list for every linked account (empty clears it). `POST /api/v1/artists/{id}/watches` with `csrf` manages feeds: `action=add` takes `url`, `name` and `initial_batch` and attaches the feed to the opened account; `attach`/`detach` take a `watch_id`; `pause_all`/`resume_all` switch every feed on the page. An optional local `back` page path returns there after the action, which the linked-account rows use to start watching that account without leaving the opened artist. All of these are admin-only.

`POST /api/v1/artists` with `csrf` and `name` creates a name-only manual artist and returns a `location` pointing at its page. The new row has `source` `manual` and a generated `source_id`, so it can carry watched feeds and shared artist tags before any import; imported accounts can be linked to it through the same account endpoints. The name is trimmed and must be 1–100 characters.

`GET /api/v1/artists/{id}/accounts?q=…` searches for eligible archived accounts and returns `accounts`. To link or unlink, `POST /api/v1/artists/{id}/accounts` with `csrf`, `action=link` or `action=unlink`, `account_id`, and optionally `view=sources` to return to that view. IDs identify local artist accounts, not upstream IDs or post IDs. These endpoints are admin-only. Groups are used for browsing, shared artist tags and [artist-based queue ordering](scheduling.md); they don't affect post attribution, recurring-media rules or storage paths. When a link forms a group, the artist account named in the request supplies the profile; a link into an existing group keeps that group's owner. Unlinking clears a main source or feed selection that pointed at the removed account.

`GET /api/v1/artists/{id}/merge` proposes other artists to merge into the opened one. Without `q` it returns `candidates` suggested by matching names or handles (`same_name`) or by matching artwork (`matching_artwork`, the count of distinct matching post pairs from exact hashes and duplicate review). Dismissing a pair from the duplicate inbox does not reduce this count; artist-pair **Not similar** decisions still apply. With `q` it searches artists by name, handle, platform, account ID, profile URL or watched-feed name instead. Each candidate has `id`, `name`, `sources`, `accounts`, `saved`, `matching_artwork` and `same_name`; the response also includes `remaining_accounts` before the 16-account group limit. `POST /api/v1/artists/{id}/merge` with `csrf` and `artist_id` links every account of that artist into this one; `view=sources` returns to the source view. The opened artist keeps its profile and tags, old URLs keep resolving, and the response's `location` names the representative page. Merging into itself, merging the same group twice, and merges over the account limit are rejected. Both endpoints are admin-only.

`GET /api/v1/artist-merges` scans the archive for review groups of similar artists without merging anything. Each `groups` entry has `keeper` and `candidates` in the same shape as merge candidates, the combined `accounts` count and `hidden_by_limit` when the whole group exceeds 16 accounts. `dismissed` lists current `artist_id`, `other_id`, `artist_name` and `other_name` pairs marked **Not similar**. Submit `POST /api/v1/artist-merges/merge` with `csrf`, `artist_id` (keeper) and a comma-separated `artist_ids` list to merge only those selected candidates atomically into the keeper; any invalid or oversized selection rolls the whole batch back. `POST /api/v1/artist-merges/dismiss` and `/restore` with `csrf`, `artist_id` and `other_artist_id` hide or restore a pair in both the archive-wide review and single-artist suggestions. The keeper keeps its profile and tags, moved accounts keep dormant profiles, and all these endpoints are admin-only.

To fit an existing video for publishing, submit `POST /api/v1/posts/{post_id}/media` with `action=compress_video`, `media_id`, `gallery_version`, and `csrf` from the current post/session responses. A new request returns `202` with a `compress_video` job ID rather than encoding inside the request; a duplicate while another gallery edit is active returns `200` without creating another job. The job preserves the archived original and saves an MP4 publishing derivative only if the gallery revision still matches. Use `action=undo_compression` with the current `media_id` and `gallery_version` to restore the original. [Video fitting](telegram-limits.md#fitting-a-video)

`GET /api/v1/posts/{post_id}` includes `duplicates`: matches not dismissed from duplicate review, each with the other post's `id`, `title`, `artist`, `source`, `url`, `state`, `queues`, and `exact` plus `matches` counts. The duplicate inbox (`GET /api/v1/duplicates`) omits pairs where either post is rejected; the post detail list keeps rejected matches so their state is visible. Dismissing a duplicate hides it from both lists without removing its artwork evidence from artist-merge suggestions. The response also includes `remote_only` on media with no local full-size copy. The `can_open_full_size` flag is true when the file is local or an enabled restorable sink has a copy on record. The authenticated `GET /media/{hash}` route serves the local file first, or reads and verifies the recorded mirror copy without restoring it locally. The `hidden` flag controls inclusion in outgoing copies, not whether an admin can view the file.

The saved post response lists ZIP attachments in `gallery_archives` (`id`, `name`, `count`, and `hidden_count` for retained source entries). Each media item has `archive_ids`; a merged tile can reference more than one ZIP. To change visibility for a whole ZIP, send `action=hide_archive` or `action=restore_archive` to `POST /api/v1/posts/{post_id}/media` with `csrf`, `gallery_version`, and the opaque `archive_id` from that gallery response. This changes visibility for those entries, not the source archive or the files on disk.

`GET /api/v1/posts?ai=yes` lists AI-generated posts; `ai=no` excludes them. Cards and post details expose `ai_generated`. For an identified artist, a post's `artist_tags` lists the shared tags, and tag provenance includes an `artist` flag. `POST /api/v1/posts/{post_id}/tags` with `csrf`, `action=replace_artist_tags`, and a comma-separated `tags` field replaces the artist's list. Submit an empty `tags` field to clear it.

### Approval likelihood

Post cards (`GET /api/v1/posts` and `GET /api/v1/posts/cards`, including an artist's saved cards) and the post detail response (`GET /api/v1/posts/{id}`) include `approval`: `null` when no estimate exists yet (a cold start with fewer than 10 logged review decisions), otherwise:

```json
{ "score": 74, "sample_size": 32, "source": "learned", "model_version": "lr-v1-a1b2c3d4e5f6" }
```

* `score` is the rounded, clamped estimate in `0–100`: the predicted approval probability for a learned model, or the smoothed approval rate for the heuristic.
* `source` is `heuristic` or `learned`. `learned` appears only while a promoted, validated model is active; a cold start or a rejected candidate with no previously promoted model leaves `heuristic`.
* `model_version` is `null` for the heuristic and the promoted model version (for example `lr-v1-a1b2c3d4e5f6`, derived from the data fingerprint) for `learned`.
* `sample_size` is the number of recorded decision-log events behind a heuristic estimate. For a learned estimate it is the number of deduplicated labeled posts in the active model's training and validation dataset (training plus validation counts), not the raw log row count.

Estimates are advisory only and never approve, reject, queue or publish a post. Training labels are the latest explicit approve/reject verdict per post from `manual` and `backfill` origins; web (including bulk actions), bot and CLI verdicts carry the acting principal and `manual`, while the one-time seed of older verdicts uses `backfill`. Superseded verdicts, unchanged verdicts and automatic hard-block rejections add no label. The learned model is a local, metadata-only L2-regularized logistic regression (smoothed archive/author/source/effective-tag evidence, rating, the `ai_generated` tag, media count, video presence, total bytes, image dimensions and aspect ratio, and title/description presence), trained without images, embeddings or external services. It uses a chronological 80/20 holdout: training rows use only verdicts strictly earlier in the training prefix, and every validation row's features and the heuristic baseline come from the feature history frozen at the end of the training prefix, so no validation or holdout labels enter validation features, fitted weights or the baseline. A candidate is promoted only when its holdout log loss is strictly lower than the heuristic's and its AUC is no worse; otherwise the previous validated model or the heuristic remains active. Learned serving features use the deduplicated latest explicit verdicts with the scored post's own verdict excluded, matching training semantics; the heuristic fallback keeps using raw decision-log statistics (including reversals and the post's own record) and its unchanged 10-decision cold start. See the [Admin UI approval-likelihood section](admin-ui.md#approval-likelihood) for the heuristic weights and full holdout rules. All scoring is deterministic, and tag or metadata edits change later estimates without rewriting any post state.

### Recommended order

`GET /api/v1/posts` and `GET /api/v1/posts/cards` accept an optional `sort` query parameter:

* Omitted or empty keeps the default newest-imported order; default responses and pagination are unchanged.
* `recommended` requests the server-ranked Recommended view. It forces the post state to `new` (any `state` parameter is ignored or replaced), returning only unreviewed posts while preserving the `source`, `tag`, `nsfw`, `ai`, `sent` and `search` filters. The response's `filters.state` reports `new`, and page/tag links keep `sort=recommended`.

Candidates with an estimate are ordered by their raw, unrounded predicted approval probability descending; ties sort by newest `imported_at`, then higher post `id`. Candidates without an estimate follow the scored ones, newest first; at a cold start with no estimates at all (fewer than 10 decisions), the whole list falls back to newest-first ordering. `/api/v1/posts/cards` returns a deterministic opaque cursor in `next_cursor`; pass it back as `cursor` with the same filters and `sort=recommended` for the next batch. `/api/v1/posts` keeps its `page`/`per_page` parameters and preserves `sort=recommended` in its page links. Ranking is deterministic and changes no post state.

Any other non-empty `sort` value returns `400` with `{"error":"Unknown posts sort. Use sort=recommended or leave it empty."}`. Both routes still require only `view`.

### Approval model

Approval-model status and retraining are owner-only. Named admins receive `403` with `{"error":"Only the owner can use this action"}` even when they hold every permission, and unauthenticated calls return `401`. Retraining is synchronous — it creates no background job — and `POST` requires the owner's `csrf` token from `GET /api/v1/session`.

`GET /api/v1/approval/model` takes no CSRF token and returns the current source and attempt history:

```json
{
  "active_source": "heuristic",
  "active_model": null,
  "latest_attempt": null,
  "current_labeled_approved": 0,
  "current_labeled_rejected": 0,
  "minimum_labeled_posts": 60,
  "minimum_class_posts": 10,
  "validation_fraction_percent": 20,
  "training_ready": false,
  "ready_reason": "not_enough_labeled_posts"
}
```

* `active_source` is `heuristic` or `learned`; it is `learned` only while a promoted, validated model is active. A later rejected candidate leaves the previously promoted model active, or the heuristic when no model was ever promoted.
* `active_model` is `null` until a model is promoted. Otherwise it carries `version`, `trained_at`, `training_approved`, `training_rejected`, `validation_approved`, `validation_rejected`, `model_metrics` and `heuristic_metrics`, where each metrics object has `log_loss`, `auc` and `brier` measured on the chronological holdout.
* `latest_attempt` is `null` before the first training attempt. Otherwise it has `id`, `version`, `attempted_at`, `status` (`promoted`, `fallback` or `insufficient_history`), `decision` (`promoted`, `rejected` or `insufficient_history`), `fallback_reason`, `labeled_approved`, `labeled_rejected`, `training_approved`, `training_rejected`, `validation_approved`, `validation_rejected`, `model_metrics` and `heuristic_metrics`; the metrics objects are `null` when the attempt produced no evaluation.
* `fallback_reason` is `null` only for a promoted attempt. Non-null codes are `not_enough_labeled_posts`, `not_enough_approved_examples`, `not_enough_rejected_examples`, `holdout_too_small`, `training_missing_approved`, `training_missing_rejected`, `holdout_missing_approved`, `holdout_missing_rejected`, `worse_log_loss`, `worse_auc`, `worse_log_loss_and_auc` and `training_failed`.
* Stored attempt pairs are: `promoted`/`promoted` for a promoted model; `fallback`/`rejected` for a candidate that failed the holdout comparison or training; `insufficient_history`/`insufficient_history` when the overall labeled or per-class minimums are unmet; and `fallback`/`insufficient_history` when a split lacks a class or the holdout is invalid.
* `current_labeled_approved` and `current_labeled_rejected` count the latest explicit verdict per post among `manual` and `backfill` origins. `minimum_labeled_posts` is 60, `minimum_class_posts` is 10 and `validation_fraction_percent` is 20. `training_ready` is false when a minimum is unmet, with `ready_reason` set to `not_enough_labeled_posts`, `not_enough_approved_examples` or `not_enough_rejected_examples`; it is `null` when ready.

`POST /api/v1/approval/retrain` requires `csrf` and returns `200` for every normal outcome with:

```json
{
  "message": "…",
  "location": "/settings",
  "job_ids": [],
  "changed": false,
  "status": "unchanged",
  "model": { "…": "same ModelStatus shape as GET /api/v1/approval/model" }
}
```

* `promoted`: the candidate's holdout log loss was strictly lower than the heuristic baseline and its AUC was no worse. `changed` is true, `status` is `promoted`, and `model.active_source` becomes or stays `learned` with the new model active.
* `rejected`: a candidate was trained but failed the holdout comparison (`worse_log_loss`, `worse_auc` or `worse_log_loss_and_auc`), or training/evaluation failed (`training_failed`). `changed` is false, `status` is `rejected`, and the latest attempt records `fallback`/`rejected` with its reason. The previously promoted model remains active, or the heuristic stays active when none was promoted.
* `insufficient_history`: fewer than 60 labeled posts, fewer than 10 approved or 10 rejected (including an all-approved or all-rejected history), a split that lacks either class, or a holdout that cannot be formed. No model is promoted, `changed` is false, and any previously promoted model or the heuristic remains active. The first attempt with these labels records `fallback_reason` and `decision: "insufficient_history"`; its `status` is `insufficient_history` when the overall minimums are unmet and `fallback` when only a split or holdout is missing a class. Repeating the same dataset without changes reports `unchanged` instead.
* `unchanged`: the current full dataset fingerprint and feature version match the latest attempt — promoted, rejected or `insufficient_history` — so no new attempt row is written and the active source and model, or the heuristic fallback, stay as they were. A latest promoted attempt also needs a usable active model for this shortcut. `changed` is false and `status` is `unchanged`; a first retrain that misses the minimums reports `insufficient_history`, and repeating it unchanged reports `unchanged`. A candidate whose dataset or feature version differs still runs and appends an attempt row.

Missing or wrong `csrf` returns `400` with `{"error":"invalid form token (stale page?)"}`. Messages are plain sentences explaining the outcome; clients should use `status`, `changed`, `model` and the latest attempt's `fallback_reason` rather than parsing the message. Retraining reads stored metadata and review verdicts only; it never changes post state, queues or deliveries, and it uses no embeddings or external services. The owner workflow is described under [Settings → Approval model](admin-ui.md#settings).

### Rating suggestions

`GET /api/v1/posts/{id}` includes `can_suggest_rating` and, when `[rating_suggestions] enabled = true`, `rating_suggestion` and `rating_job`. `rating_suggestion` is `null` when no check has completed, otherwise `{ "label": "sfw"|"questionable"|"explicit", "score", "scores": { "sfw", "questionable", "explicit" }, "model", "images": [1-based image positions], "stale", "created_at" }`. `rating_job` is the latest `suggest_rating` job view for the post, or `null`. The scores come from the strongest image result; `label` prefers the highest severity across analyzed still images, breaking ties by confidence and then earlier position; `images` are the analyzed positions with that label. Changing the artwork or source metadata makes `stale` true.

`POST /api/v1/posts/{post_id}/rating-suggestion` requires `curate` and a form body with `csrf` and `action`:

- `run` queues a `suggest_rating` job (`202` with `job_ids`; a duplicate active check returns `200` without creating another job). The worker analyzes up to 12 still images, skips videos and animated images, caches the result keyed by post fingerprint and model, and fails with a message if the detector is unreachable or rejects every image.
- `apply` sets the post rating to the fresh suggestion via the regular rating update and clears it (`200`). A stale suggestion returns `400` and changes nothing. It never changes `nsfw_override`, post state, queue, or publication policy.
- `dismiss` clears the stored suggestion without changing the post (`200`); it returns `400` when nothing is stored.

Responses use the standard action result `{ "message", "job_ids", "location": "/posts/{id}" }`. Checking a post or dismissing its suggestion leaves the rating unchanged; only `apply` or a manual rating edit updates it. See [Rating suggestions](rating-suggestions.md).

### Semantic search

`GET /api/v1/posts` (and the post detail response `GET /api/v1/posts/{id}`) includes `embeddings_enabled`, which is true only when `[embeddings] enabled = true`. Both semantic read routes below require the `view` permission and use only the local loopback embedder and the archive's vector store; there are no external calls.

`GET /api/v1/embeddings/search?q=...&limit=...` embeds the query text with the sidecar text tower and returns the nearest distinct saved posts ordered by cosine similarity (best first):

```json
{
  "cards": [ /* same PostCard shape as GET /api/v1/posts cards */ ],
  "model": "clip-vit-base-patch32",
  "dimensions": 512
}
```

`q` is required and non-empty after trimming. `limit` is optional, defaults to 24 and is capped at 50; zero or non-numeric values return `400`. Results use only vectors matching the model and dimensions in the sidecar's response, and multiple matching images of one post collapse to its best card. An empty `cards` list is a normal result when nothing matches yet.

`GET /api/v1/posts/{id}/similar?limit=...` reads the sidecar health for the current model and dimensions, takes the post's first still image embedding in gallery order for that space, and returns the closest other saved posts, excluding the post itself:

```json
{ "cards": [ /* PostCard entries */ ], "indexed": true }
```

`limit` defaults to 12 and is capped at 50. If the post exists but has no embedding for the current model and dimension yet, the response is `200` with `{ "cards": [], "indexed": false }`; the post detail UI shows **Not indexed yet**. An unknown post returns `404`. After the sidecar's model or dimension changes, images re-embed in the background and old-space embeddings are never mixed into results.

Both routes return `400` with `{ "error": "..." }` when embeddings are disabled (or the query is empty on search). If the sidecar is unreachable, times out or returns an invalid response, they return `503` with a clear `{ "error": "..." }` message. See [Semantic search](semantic-search.md).

Recurring-media rules hide one exact file for one artist automatically. `POST /api/v1/recurring` takes `csrf`, `post_id`, and `blob_hash` (a 64-hex content hash present in that post) and records the rule for the post's author, hides the file in that author's existing and future posts, and suppresses its duplicate pairs. `DELETE /api/v1/recurring` takes `csrf`, `blob_hash`, and `author_id` to stop the rule (existing hides stay). `GET /api/v1/recurring` returns `{ "rules": [ { "blob_hash", "author_id", "author_name", "created_at", "thumb" } ] }`, where `thumb` says whether a thumbnail is on disk. The authenticated `GET /api/v1/duplicates` payload carries the same `recurring` list.

`POST /api/v1/duplicates/reindex` with `csrf` clears stored visual fingerprints, near-match suggestions and retry history, then queues all supported still images for the background duplicate worker. Exact blob-hash matches stay visible, and dismissals, recurring-media rules, posts and media stay untouched. The response uses the standard action result with `location` `/settings`; this is the endpoint behind **Reindex visual checks** in Settings.


To reclaim local copies of mirrored media, read `GET /api/v1/storage/prune?older_than_days=0&limit=500`. An explicit age of `0` means no minimum wait for this preview; omitting the age uses the configured automatic age, or 1 day if automatic reclamation is off. The response contains `report`, `restorable_sinks`, and `confirmation` (`cutoff`, `limit`, `revision`). Submit those exact confirmation fields with `csrf` to `POST /api/v1/storage/prune`; it creates a `storage_prune` background job, not a synchronous deletion. Limits are 1–5000 posts. The worker rechecks the frozen preview under the exclusive storage lock and refuses a stale plan. Only confirmed sent files with exact coverage in every configured restorable sink are reclaimed; database records, undo history and remote objects remain. Settings exposes the same action as **Reclaim mirrored media**. This is separate from `/storage/cleanup`, which permanently compacts undo history and never offloads the active gallery. [Local media retention](../operating/storage.md#local-media-retention)

`GET /api/v1/settings/storage` reports storage usage for an authenticated admin. `filesystem` has scope `archive_home` and, when available, reports `total_bytes`, `used_bytes`, `available_bytes`, and `used_percent` for the filesystem that holds the archive home. Space available to the server process can be less than total minus used. `app` has scope `app_managed`; its `total_bytes` is broken down into `blobs_bytes`, `thumbs_bytes`, `database_bytes` (including SQLite sidecars), and `staging_bytes`. These count allocated file bytes on Unix; exports and mirrors outside those paths are not measured. Each section has `state` of `available` or `unavailable`; an unavailable section omits its numeric fields.

`GET /api/v1/settings/config` (owner only) returns the structured editor view of `config.toml`: `path`, `revision`, `exists`, `restart_required`, `restart_note`, and `sections` containing fields with `key`, `label`, `help`, `kind` (`bool`, `integer`, `text`, `secret`, `select` or `list`), `value`, `configured`, `is_set`, `env_var`, `env_override`, `options`, `min`, `max`, `placeholder` and `clearable`. Secret fields have a null `value`; their saved contents are never returned. Values are read from the file (or its documented default), not from environment overrides; `env_override` marks a field whose environment variable is currently set.

`POST /api/v1/settings/config` (owner only) takes `csrf`, the `revision` from the GET response, and only the changed fields keyed by dotted name, such as `tag_suggestions.enabled=true`, `storage.local.path=/mnt/art` or `access.admins=1, 2`. Add `<key>__clear=true` to remove an optional stored value. An empty secret field keeps the stored secret. The server rejects unknown keys, invalid values, an unchanged-vs-stale revision or an unsupported combination without writing anything. A successful save preserves comments and unknown keys, writes `config.toml` atomically with mode `0600`, and returns the standard action result reminding you to restart nujijushi; the running process keeps its current configuration until then.

`GET /api/v1/storage/rejected-media` returns the number of rejected saved posts that still have media (`posts`) and a `revision` for the preview. `POST` to the same endpoint with `csrf` and that `revision` to queue a `storage_clear_rejected` job. If the preview no longer matches or a selected post is actively sending, the job clears nothing. Rejected post records and independent source media stay; only local files that become unreferenced are eligible for removal. No mirrors or Telegram messages are deleted.

The [browser extension](https://github.com/ZZU1U/nujijushi/blob/main/extension/README.md) uses this API to clip artwork URLs for batch import.
