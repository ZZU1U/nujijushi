# Admin UI

Open [http://127.0.0.1:8788/](http://127.0.0.1:8788/) on the computer running nujijushi, or use your [SSH tunnel](../operating/docker.md#start-and-check-the-ui). Sign in with the UI token from `init`. New here? [Import a folder](../getting-started/quickstart.md#import-a-folder) or [see the screenshots](https://zx.ugo.si/nuji/#screenshots).

Both `nujijushi serve` and `nujijushi run` start the UI. Only `run` starts the posting scheduler. The browser exchanges a token for an HttpOnly cookie; forms carry a CSRF token. The [`[web] token` is the owner token](../operating/access.md); the owner can also create [named admins with scoped permissions](../operating/access.md#named-admins). Binding to a non-loopback address logs a warning. The UI follows your browser's light or dark preference.

Before upgrading an existing archive, stop older nujijushi workers and take a full backup. For SQLite, use `nujijushi export --with-media --out <backup-directory>`. For a [server database](../operating/database.md#what-changes-with-a-server-backend), save the archive directory and dump the database separately. The new binary applies pending migrations when it opens the archive.

The phone-first app at `/app` is covered under [Mobile app](mobile-app.md). On screens narrower than 640px the desktop admin shows a banner with an **Open the mobile app** link. Any table too wide for its column scrolls sideways and says so. Scripted access is documented under [Admin API](admin-api.md).

## Pages

| Open | What you can do |
| --- | --- |
| **Dashboard** | Check queue sizes, next slots, unconfirmed deliveries, recent sends and jobs. Refreshes while visible. |
| [Posts](#posts-grid) | Search and filter, select a group to approve, reject, mark NSFW/SFW, queue or delete, or [open one post](#editing-a-post) for its total media size and caption previews. |
| **Queue** | The publish backlog at a glance: one channel opens its [queue](#queue-projection-and-previews) directly, several channels list each backlog with paused and scheduling-off badges. Stays lit inside a channel queue. |
| [Channels](#channel-activity) | Add or remove channels, edit their schedules, preview captions and check send activity. Open the [queue](#queue-projection-and-previews) to pin, skip, requeue or remove posts and preview upcoming slots with thumbnails. |
| [Import](#importing) | Save links or folders. Optionally add the new posts to a channel queue. |
| [Artists](#artists) | Browse linked accounts, saved posts, source records and watched feeds, including sources without an artist. |
| [Access](#admin-access-and-permissions) | Owner only: create named admins with selected permissions, show each token once, and disable, enable or revoke sessions. |
| [Users](#users-and-quotas) | Owner only: find a Telegram user and check today's guest quotas or change the bot role. |
| [Settings](#settings) | Change defaults and browser preferences, edit `config.toml`, manage storage, check system status and, for the owner, review and retrain the approval model. |
| [Jobs](#jobs) | Filter background work by type or state, look up job types and check for new jobs. |

## Settings

**Settings** has seven anchored sections for the owner: **Defaults** (the default queue channel), **This browser** (the thumbnail preference and post grid density), **Configuration** (owner-only editing of `config.toml`), **Approval model** (owner-only status and retraining of the learned approval-likelihood model), **Storage usage**, **Maintenance** (pending mirror uploads, mirrored-media reclamation, undo-history cleanup, rejected post media, and the duplicate review index), and **System**. Named admins see the five sections their permissions allow, without Configuration or Approval model. The jump links work in the URL (`/settings#system`), so a bookmark can open the relevant section directly.

In **Settings → Configuration**, the owner can review every supported `config.toml` option grouped by section, with its label, help text and default — including options added in newer releases that an older config file does not mention yet. Change values and choose **Save configuration**. The server validates first, preserves comments and keys the editor does not manage, and writes the file with mode `0600`. Secret fields (bot/UI tokens, passwords, webhook secrets and credential-bearing URLs) are write-only: a saved secret is never sent back to the browser, a blank field keeps it, and **Clear the saved value** removes it explicitly. Fields overridden by environment variables are marked, because the environment wins over the file. **Saved values apply after restarting nujijushi**; the running process keeps its current settings until then. The editor is shown only to the owner session, not to named admins even when they have the Settings permission. The phone-first app does not include this editor.

Archive defaults need **Save defaults**. Browser preferences apply immediately and are stored in this browser only. When a storage sink is configured, use **Maintenance → Pending uploads** rather than the dashboard to queue mirror uploads; follow the result via **View storage jobs**. Mirroring, cleanup and rejected-media actions run as background jobs; reindexing visual checks queues them directly for the duplicate worker and creates no job record. System groups build, scheduler, Telegram, access, storage and instance details into cards and never prints tokens or proxy credentials.

**Reclaim mirrored media**, **Undo-history cleanup**, and **Rejected post media** show a **Latest run** panel after a job is queued. It separates the status, progress and result, and updates while the job runs. Hover, focus or tap a failed result to read the full details.

**Storage usage** separates total, used and available space on the server volume that holds the archive home from the archive's own local footprint. The latter counts media, thumbnails, the database and staging files, not exports or remote mirrors. Use **Refresh** to request a new reading after importing, reclaiming or cleaning up files. Readings are cached briefly to avoid repeatedly scanning the archive.

**Settings → Approval model** is visible only to the owner, not to named admins even when they have the `settings` permission. It shows the **Active source** — **Learned model** with its version, or **Heuristic fallback** — whether there are enough review labels to train, the current labeled approved and rejected counts against the minimum thresholds, the active model's training and validation split counts and its holdout table (**Log loss**, **AUC** and **Brier score** for the learned model and the heuristic), and the **Latest training attempt** with its status, decision, labeled counts and fallback reason. **Retrain approval model** runs one explicit training attempt and reports what happened. The panel explains insufficient history (fewer than 60 labeled posts, or fewer than 10 approved or 10 rejected), a missing verdict class in the whole history or in either split, an unchanged dataset where the current data and feature version match the latest attempt (including an insufficient-history attempt), and a rejected candidate that failed the holdout comparison. A first insufficient-history retrain records that attempt; repeating it without any label or metadata change reports unchanged and adds no attempt. In every unsuccessful case the previously promoted model stays active when one exists; otherwise the heuristic remains the source. Retraining only records the attempt and possible promotion — it never changes post states or queues.

Small circled **i** icons next to Settings headings hold explanations for the controls, like the help on **Users**. Hover to open one, or click or press Enter to pin it open; Escape or an outside click closes it. Blocking conditions and confirmation prompts stay visible when they matter.

When you add a channel or change its Telegram channel in the UI, it verifies that the channel is a broadcast channel and the bot has permission to post there. The dashboard's first-run setup can hold the first queued post for caption preview before you start scheduling.

Opening the channel editor does not contact Telegram. If there is no eligible queued post for its caption preview, it uses a sample post instead. A caption template error appears in the preview panel; you can still edit and save a corrected template.

Channel settings include **Balance queue** and **Auto cover** switches, both off by default. Turning on **Balance queue** clears and disables **Shuffle queue by artist** and shows a hint that balance replaces shuffle; the queue page shows a **Balance queue** badge. Balanced sends avoid the last artist while another is waiting and favor priority, wait time, and fresh tags. **Auto cover** puts the best-looking outgoing image first (stills before videos, landscape or square before portrait, larger images before smaller) unless the post has a saved manual artwork order. See [Scheduling](scheduling.md) for both selectors and the preview behavior.

## Posts grid

On **Posts**, filters apply as you change them and more cards load as you scroll. The default view hides sent and rejected posts: the toolbar shows **Filters · 2** and the count reads as a filtered total, such as **185 of 3,691 posts**. **Show all posts** in the filter panel or an empty state clears every search and filter and turns off Recommended, showing the full archive. **Not queued** shows new and approved artwork that has no queue assignment or recorded delivery. The search box matches title, description, artist and the internal Post # with or without a leading `#`. Type in **Search tags** to find matching archive tags, with the most-used matches first; picking one adds a removable chip. Up to eight tags combine with AND, so every result matches all of them. Open **Tags** to browse popular tags and the active filter; tag counts are archive-wide totals, so the current search and filters still apply after you choose one. Use **Settings → Default queue channel** to preselect a channel for web queue actions.

Choose **Recommended** in the Posts toolbar to rank unreviewed (**New**) posts by predicted approval likelihood, highest first. The server restricts Recommended to `new` posts regardless of the state filter; other active filters still apply. Ties put the newest imported post first, then the higher post id. The toggle is advisory only: it never approves, rejects or queues a post, and switching it off restores the default newest-imported order. See [Recommended order](admin-api.md#recommended-order) for the API parameters, and [Approval likelihood](#approval-likelihood) for how the score is produced.

When `[embeddings]` is enabled, a **Semantic search** control appears below the Posts toolbar. Describe the artwork or mood and choose **Search by meaning** to list the closest saved posts as normal cards, best match first. **Clear semantic search** restores the regular grid, tag filters and pagination; changing a normal filter also returns to the filtered grid. See [Semantic search](semantic-search.md).

The card's **AI** capsule slot identifies posts with the `ai_generated` tag; the capsule also carries state, Sent and NSFW. Use the AI artwork filter to see only those posts or hide them. The filter doesn't change the archive or anyone else's view.

Click a post card to select it, click its post number to open it, or click a channel badge to go straight to that channel's queue. **Select all loaded** selects the cards currently on screen and in the loaded feed. Changing a filter or opening another page clears the selection, so the next bulk action only uses what you picked in the current view.

Sent and rejected posts are hidden by default. Use `?sent=all` and `?state=all` to include them. Cards show the post state and identify guest submitters.

### Approval likelihood

Where there is enough review history, the post page shows a compact **Review signal: 74% likely approved** disclosure; expanding it shows the colored **approval likelihood** meter with its sample count, such as "Approval likelihood 74% · based on 32 decisions". Post cards stay focused on artwork and can be sorted with **Recommended** instead. The estimate is advisory information only: it never approves, rejects, queues or publishes a post. Local scoring has two paths — a **learned model** trained from recorded review verdicts and the original **heuristic fallback**. The archive uses the learned model only after the owner trains and promotes one that passes validation; until then it keeps the heuristic, and once a model is active, a later candidate that fails leaves that previous model in place. Neither path uses images, embeddings or external services; enabling `[embeddings]` does not change the estimate.

#### Learned model

When a learned model is active, the meter names it, for example "Approval likelihood 74% · learned model lr-v1-… · based on 32 decisions", and the API reports `source: "learned"` with the `model_version`. The score is the model's predicted probability that the post is approved, rounded and clamped to 0–100. For a learned estimate, the sample count is the number of deduplicated labeled posts in the model's training and validation dataset, not the raw number of decision-log rows.

Training labels are the **latest** explicit approve/reject verdict for each post. Verdicts from the web (including bulk actions), Telegram bot and CLI carry the `manual` origin; the one-time seed of verdicts that predate the decision log carries `backfill`. Older verdicts for the same post are superseded, so each post contributes at most one label. Repeated verdicts, transitions to or from archived/new, and automatic hard-block rejections add no row. Queue, delivery and other curation state is never a label, and retraining never changes post state.

The model is an L2-regularized logistic regression using local metadata only. Its inputs are smoothed archive-wide, author, source and effective-tag approval evidence; the heuristic probability; questionable and explicit rating flags; the `ai_generated` tag; media count; whether the post has a video; total media bytes; still-image dimensions and aspect ratio; and whether the post has a title or a description. Training rows use only verdicts recorded strictly earlier in the training prefix. Every validation row's features and the heuristic baseline are computed from the feature history frozen at the end of the training prefix only, so no validation or holdout labels — nor a post's own or later verdict — enter validation features, fitted weights or the heuristic baseline. When a promoted model scores posts, its smoothed approval evidence is built from the deduplicated latest explicit verdicts, excluding the scored post's own verdict, matching the training feature semantics; superseded reversals are not counted.

Labeled posts are ordered chronologically and split 80/20: the earlier posts fit the model, and the newest 20% — rounded up with at least 10 validation posts — is held out. Training requires at least 60 labeled posts, at least 10 approved and at least 10 rejected, and both classes present in each split. The candidate and the frozen-history heuristic baseline are scored on the same holdout rows with log loss, AUC and Brier score. A candidate is promoted only when its holdout log loss is strictly lower than the heuristic's and its AUC is no worse; Brier score is recorded as a calibration-sensitive metric and does not decide promotion by itself. If the candidate fails, or the history misses a minimum, the archive keeps its previously promoted model when there is one and otherwise keeps the heuristic. On a cold start the heuristic behaves exactly as before.

The validated model's weights, version, training and validation counts, metrics, decision, fallback reason and data fingerprint are stored in the archive database, and each evaluated retrain attempt is stored. Repeating a retrain with the same full dataset fingerprint and feature version reports unchanged — including when the latest attempt was insufficient history — adds no attempt, and preserves the active model or heuristic fallback; a dataset or feature-version change records a new attempt. Retraining is explicit and owner-only; see [Settings → Approval model](#settings) above. The learned score is advisory and never approves, rejects, queues or publishes a post.

#### Heuristic fallback

The heuristic is deterministic counting with smoothing. It blends four historical approve/reject rates: archive-wide **25%**, the post's author **35%**, its source **20%**, and its effective tags **20%**. Each rate is pulled toward the smoothed archive-wide base until it has data (5 pseudo-decisions for an author, 4 for a source, 8 per tag). A tag's influence is averaged with a neutral pseudo-tag and weighted down when that tag is common, so a ubiquitous tag cannot drown out a rarer one. Missing author, source or tag history falls back to the base rate. The learned model does not change this fallback path: it still reads the raw decision-log statistics (including reversed or repeated events and the post's own recorded verdict) and keeps the 10-decision cold-start minimum.

After blending, the rating applies small fixed adjustments: questionable **−1.5** percentage points and explicit **−4**; SFW changes nothing. An AI-generated flag adds **−3** only when `ai_generated` is not already among the effective tags; the current UI records AI-generated artwork through that tag, so it is counted once through tag history. Decisions have no time decay, and editing tags applies that change to the existing decision history as well as future decisions. At least 10 recorded decisions in total are required; below that the post page says "Not enough history yet" and cards omit the meter. The result is rounded and clamped to 0–100. It is informational only: it never approves, rejects or queues a post.

#### Reading the meter

The meter uses color as well as the number: red near 0%, amber/gold around 50%, and green toward 100%. The score pill, left accent, and filled track share one continuous hue, with light and dark theme variants for contrast. Manual approve/reject decisions from the web (including bulk actions), Telegram bot and CLI are recorded with the acting principal; repeated verdicts, transitions to or from archived/new, and automatic hard-block rejections are not logged. Existing verdicts were seeded into the log once at migration.

Open **Artist archive** on a post with an identified artist. **Saved posts** includes sent and rejected entries, which the main grid hides by default, and has its own search, tag and **Filters** row. **Source archive** lists captured source records separately, including ones without a saved post.

The platform and account ID under the artist's name, and the **Open profile** links in **Artist accounts**, are attribution: they show where the artwork came from and link to the original page. They are not watched sources, which are listed separately.

### Link artist accounts

If an artist posts on several sites, open **Artist accounts** on their archive page and use **Link artist account**. Search by name, handle, source, account ID, profile URL, watched-feed name or the shared artist name, then check the source and identity before linking. The account needs to be known to the archive, but it doesn't need to have saved posts: an archive-only import with an identified artist is enough.

Opening any linked account shows the same **Saved posts** with each entry's original source; **Source archive** is one link away in the feed heading. Matching names never link accounts automatically. Use **Unlink** to take an account out of the group. If an account is already in a different group, unlink it there before adding it here. Linking does not change post attribution, queues or storage paths, and unlinking keeps the shared tags already saved. Unlinking the account that supplied the profile, a caption link or a watched feed clears a selection that pointed at it.

**Artist tags** are shared by the whole group. Saving a list from any linked account applies it to every existing and future post from all of them. Unlinking an account keeps its copy, so no artwork unexpectedly loses tags.

### Merge artists

Use **Merge artist** at the top of an artist page to combine another artist into this one without linking one account at a time. The panel suggests artists whose profile or account names or handles match (**Same name**) and artists with matching drawings (**Matching artwork**) — the same exact hashes and duplicate-review matches shown under [Duplicate review](#duplicate-review), including exact shared images before duplicate indexing has run. Dismissing a pair from the duplicate inbox does not remove this evidence; use **Not similar** in the artist merge review to rule out a merge. Search by name, handle, platform, account ID or watched-feed name when the artist you want is not in the suggestions.

**Merge** links every account of the suggested artist into this artist, so accounts and watched feeds from several platforms are gathered at once. The opened artist keeps its profile, caption link and artist tags; the moved accounts' own profiles stay dormant and return if the accounts are unlinked later. Posts, queues, storage paths and watched feeds stay in place. The suggested artist disappears from the **Artists** index and its old page URLs open the merged artist. A merge that would take a group past the limit of 16 accounts is refused. Use **Unlink** in **Artist accounts** to separate an account again.

For a quicker archive-wide pass, open **Artists** and choose **Check similar artists**. This scans every artist group for the same name/handle and matching-artwork evidence and proposes review groups; it does not change anything until you confirm. Each group recommends keeping the artist with the most saved posts as the merge target, whose profile and tags stay when the others join it. Use the **Open ↗** link next to any keeper or suggested artist's name to inspect their archive in a new tab without losing the review. Suggestions that fit within the 16-account limit are checked by default. Uncheck any you want to leave alone for this pass, or choose **Not similar** to hide a pair from future suggestions. **Merge all** merges every checked suggestion in the group; **Merge selected** appears when only some are checked. A batch applies only the checked suggestions and is refused as a whole if the selection would pass the account limit. Expand **Not similar** below the groups to **Restore** a hidden pair.

### Sources found in descriptions

The artist page also shows an imported public description and links found in it, and extracts supported profile links from **Private description** when you save the profile. In **Watched sources**, the **Found in description** section lists links to Pixiv, FANBOX, Patreon, X, Bluesky and other supported creator pages as **Not active** suggestions. Artwork links, unrelated sites, the accounts already linked to the artist and feeds already watched are not suggested.

Suggestions do not start checks or import anything. Choose **Activate** to create an enabled watched source for the artist with the default first check limit of 10 posts; it then appears under **Watched sources** and can be paused or removed like any other feed. **Dismiss** hides a suggestion without activating it; dismissed links persist across re-imports and can be brought back from **Dismissed sources**.

The post gallery loads full-resolution images as you scroll. Click an image to open it in an in-page preview; arrows move through the gallery, Escape or the backdrop closes it, and **Open original in new tab** is there when you need the file itself. To keep full-resolution media unloaded during browsing, enable **Settings → Use thumbnails for media previews**; previews then use the archive thumbnails for images and videos, while clicking still opens the preview. This preference is stored in the browser, not in the archive. The phone app's post detail has the same **thumbnails only** chip and shares the preference.

When a post is sensitive (an adult rating or override, a sensitive media file, or a block/nsfw tag rule), every gallery tile starts behind a consent cover: a blurred thumbnail with a **Show** button. The full-resolution file loads only after you press Show, and the in-page preview keeps its own cover — **Show artwork** there before the image or video mounts, with **Open original in new tab** appearing afterwards. Revealing lasts for the visit; returning to the post covers the tiles again.

**Settings → Post grid density** controls how many cards fit per row in Posts and artist archives: **Compact** fits the most, **Standard** is the default, and **Large** gives each card the most space. The setting is stored in this browser only and applies immediately.

When [local media retention](../operating/storage.md#local-media-retention) reclaims a file, its tile shows **Remote only** and still uses the local thumbnail. Click the thumbnail to preview it in the page; the preview's **Open original in new tab** reads the full-size file from S3 or another configured restorable sink. This does not restore the post to local storage. If no enabled sink has a copy on record, the tile has no preview and shows a restore hint instead.

### ZIP attachments in the gallery

Media extracted from a [Pawchive ZIP](../importing/pawchive.md) is labeled with the ZIP name in the saved post's **Artwork** gallery. Use **Hide archive** to exclude all entries from that ZIP from outgoing copies, or **Restore archive** to include them again. Other attachments are left alone. If a merged tile contains an entry from a hidden ZIP, the whole tile stays out of outgoing copies until all of its hidden entries are restored or you undo the merge.

This is the same visibility setting as hiding individual tiles: restoring a ZIP clears the hidden flags on its current entries, including ones you hid individually. Hiding neither deletes the extracted files nor changes the **Source archive** or anything already posted to Telegram. Restoring does not download or unpack the ZIP again. The ZIP itself is not stored, and hiding it does not reclaim disk space.

On older imports, ZIPs with the same filename may appear as one group. Re-import from Pawchive if you need to distinguish them.

## Importing

The import box accepts one URL or server folder per line. By default it creates saved posts, without queueing them unless you choose a channel under **After import**. **Queue priority** controls their order in that channel and is disabled until you select one. **Reuse an active import target** returns the existing job instead of starting the same target twice.

When `[import] create_saved_post = false`, the queue options disappear. An import then archives the source and its media without changing the Posts list. The job result confirms the archive; find captured sources under **Source archive** for an existing artist account, or use the [Admin API](admin-api.md) for all source records.

## Artists

**Artists** lists one row per artist, whether created by hand or built from imported accounts, with all linked accounts combined, in a compact toolbar and list like Posts and Jobs. Search by artist name, account name or handle, platform, account id, profile URL or watched-feed name; a linked group matches once, however you find it. Search is transliteration-aware: Russian Cyrillic and Japanese kana names also match their romanized spelling, including prefixes, so `yuki` finds `ゆき` and `yur` finds `Юрий` (long-vowel spellings such as `yuuki`/`yuki` and `toukyou`/`tokyo` both work, and accented Latin letters match their base letter). Kanji cannot be romanized without a reading; a kanji-only name matches its own characters, its handle and any kana or Latin profile name. **Platform** shows only artists with at least one linked account on that platform, and **Watched sources** filters by **Has watched source**, **Watching**, **Paused**, **Mixed** or **No watched source**. The filters combine with each other and with search, and **Clear** resets them. Each row shows the combined saved posts and source records, the distinct platforms, how many feeds watch the artist, and whether those feeds are watching, paused or mixed. Open a row for the artist's archive page with saved posts, source records, linked accounts, shared tags and watched feeds.

### Artist profile

Use **Edit profile** at the top of an artist page to set the shared identity:

* **Artist name** replaces the name shown in the archive, search and Browse. Leave it blank to use the original account name. Imports never overwrite it.
* **Private description** is for admins only and never appears in captions or the guest catalogue. Supported profile links in it become inactive source suggestions; see [Sources found in descriptions](#sources-found-in-descriptions).
* **Caption link** chooses where the artist's name links in outgoing captions: a linked account's profile, a watched feed's URL, or the default. With no choice, captions use the [configured gallery link](captions.md#artist-links) when it is set, otherwise plain text. The artwork's own source link stays independent.

The profile belongs to the artist group, not to one account. Opening another linked account shows the same name, description and caption link.

An imported public bio appears as **Source description** under the artist name. It is read-only and never replaces the curated private description; links in either description feed the same inactive suggestion list.

Use **Create artist** to make a name-only artist before any artwork is imported. It receives its own stable archive identity; add watched sources on the page that opens. This is useful for setting up feeds first, or for grouping accounts that are imported later. Imported accounts can be linked to it afterwards.

A watched source only checks for and imports new posts; it does not reattribute them. The posts keep their own source account, which appears as its own artist account in **Artists**. Link that account from **Artist accounts** when you want its artwork browsed together under the manual artist. Adding a source is not the same as linking an account.

### Start watching an imported artist

Supported accounts can be watched without retyping a feed URL. **From imported artwork** on the artist page lists each account whose profile maps to a feed (Pixiv, FANBOX, Patreon and Pawchive creators, and X, Bluesky or Patreon handles the archive can build safely). Adjust **First check limit**, then choose **Watch**. A matching feed that already exists but is attached to no artist appears as **Attach watch** instead, keeping its checkpoint and settings. The quick action only applies to the account shown; link the imported account separately from **Artist accounts** when you want its existing artwork gathered under the artist.

Each linked account in **Artist accounts** has the same shortcut directly on its row: **Watch source** starts watching that account as a source, attached to that account, with the default first-check limit of 10 posts. If a matching unattached feed exists, the row offers **Attach watch** instead. Once a feed is attached, the row shows **Watching** or **Paused**; use **From imported artwork** when you want to set a different first check limit before starting.

Feeds that cannot be tied to an account automatically (X and Bluesky timelines, Danbooru or Gelbooru tag searches) appear under **Sources without an artist**. Use **Attach** to place one on any archived artist, or **Check now**, **Pause**/**Resume** and **Remove** directly from the panel. On an artist's page, each feed shows its last run, the next automatic check, and **checking now** while a check is active; **Pause all** and **Resume all** switch every feed on that page at once. A paused feed has no next run. See [Artist sources](../importing/watches.md) for per-platform URLs and cookies.

## Jobs

**Jobs** can be filtered by kind and state; a lightweight probe shows jobs started elsewhere, with a **Show new jobs** action. The dashboard polls its own resource every 30 seconds while visible.

**Jobs** has a collapsed **Job types** reference. Expand it for each kind's label, a one-line description, and what its target identifies and scopes, such as an import URL or server folder, a channel, a post, a watched source, or a storage plan. It is reference only and does not filter the list.

The **Target** column links to the relevant channel queue, archive post, or watched source when that record still exists. Job tables keep rows the same height and shorten long results instead of widening the column. Hover a shortened result to read it. On job lists and publish activity in a channel queue, hover, focus, or tap an error to read the full message; press Escape to dismiss it.

**Jobs** shows tracked jobs, including automatic watch checks, not every background task. Scheduled publishes appear in channel activity and send history instead. Automatic mirror uploads, local-media retention passes, and duplicate indexing do not create job rows.

Job rows on **Jobs**, **Import**, and the dashboard's recent jobs show **Elapsed**: the time from when the worker claimed the job to its finish. It excludes time spent waiting in the queue, updates with the live status poll, and freezes when the job succeeds or fails. A job that has not started, a record from before timing was kept, or a job interrupted by a restart before its finish could be recorded shows a dash instead. The **Age** column remains the time since the job's latest update. On **Import**, **Created** is when you submitted the target, not when the worker started it.

## Channel removal

Open a channel's editor and choose **Remove channel…**. The confirmation lists the queue entries and send records that will be removed; archived posts and media stay. Removal is refused while a send is in flight. Use **Disable** on the editor to keep the channel but stop scheduling instead.

## Admin access and permissions

**Access** is visible only to the owner token. Use **Create admin** to enter a label and tick independent permissions (**View**, **Import**, **Curate**, **Queue**, **Publish**, **Channels**, **Storage**, **Settings**). The new token appears once in a **Shown once** panel with a **Copy token** button and a warning; it is not stored in plaintext and cannot be shown again. Save it before dismissing the panel.

The **Named admins** table shows permissions, status, active sessions, creation time and last use. **Disable** stops existing sign-ins and bearer use immediately; **Enable** lets the token sign in again without restoring old sessions; **Revoke sessions** signs the admin out of its browser sessions. The owner token itself is never listed or manageable there. See [Admin access](../operating/access.md) for the full permission matrix and limits.

The desktop admin adapts to the signed-in principal. Named admins see only navigation entries and screens their permissions allow; owner-only **Access**, **Users**, **Settings → Configuration** and **Settings → Approval model** are hidden, and opening a blocked screen shows a clear **Access denied** message. Action controls that need a missing permission render read-only with disabled buttons and a note explaining which permission is required. The server enforces the same rules, so scripts and direct API calls cannot bypass the UI. Telegram bot roles and the [mobile app](mobile-app.md) keep their existing behavior.

## Users and quotas

**Users** is owner-only and shows the effective Telegram role and today's guest quota usage against `[access] import_quota_per_day` and `queue_quota_per_day`. Config admins and DB admins are exempt; a config-managed admin row shows **Managed in config** instead of role buttons. The **today (UTC)** counters reset at UTC midnight, matching the bot's quota check. Type in the search box to filter by display name, handle, numeric Telegram id or role. Named admins are managed under **Access**, not here.

## Channel activity

The bottom of a channel's editor summarizes successful and failed sends over the last 7 and 30 days and lists the last ten attempts. Each attempt links to the post and, when Telegram returned a message id, to the delivered message (private channels use the `t.me/c/…` form). The channel recorded with the attempt is used, so the links stay correct after the channel's id or username changes.

## Queue projection and previews

**Publishing activity** appears below the active queue and separates the latest Telegram send attempt from the recent publish and flush jobs. Look at the send attempt to see whether delivery was **Sent**, **Failed**, or **Delivery unconfirmed**; a **Finished** job does not necessarily mean a post was sent. A running flush shows how many posts it has processed. Hover, focus or tap an error to see its full message.

The queue's **Order** column is the scheduler's projected pick order; **Est.** is the time at that pick if nobody interferes. The actual draw is fresh at send time. When **Balance queue** is on, the projected order uses the balanced selector and the queue page marks it with a **Balance queue** badge; **Auto cover** changes the outgoing order and the first artwork thumbnails shown for a slot. Queue, preview, caption and channel-activity times use the channel's timezone; the queue's **Added** column is your local time. Times use a 24-hour clock. Long queues scroll with the page rather than inside a fixed-height box. The next-slots preview includes the first four outgoing artwork thumbnails per slot, with the NSFW reveal treatment.

## System status

**Settings → System** shows the build version and a shortened revision (the full hash is in its title), scheduler heartbeat, bot mode/token state, guest-reputation and queue-alert state, configured storage sinks, proxy mode, web base path and data directory, grouped into cards. It never prints tokens or proxy credentials. A **Not secure** cookie badge explains how to enable `[web] secure_cookies` behind TLS.

## Editing a post

Click a channel badge beside the post heading, or the channel name in **Delivery**, to open its queue. Use **Open message** for the Telegram message itself when a delivery link is available. A channel queue also links back to **All channels**.

Sources that expose an artist and post URL show them under the post heading; a Telegram forward shows **forwarded from** the original channel or person, with a link to the original channel post when Telegram provides one. The **Post details** panel autosaves edits. Clear the title or description to remove its text. Edits survive re-imports, and future captions use the saved text wherever the channel template includes it. In the header, **Approve** and **Reject** sit beside the state control whenever they apply, so the curation decision is one visible click; the **State** menu keeps the rarer states — archive a post, or return it to **New** — and the guest-review points field. **New** is reserved for incoming posts.

Use **Add a tag** to pick a matching archive tag or enter a new one. Remove source and manual tags with the × on a chip or clear them together. Hover over a chip to see whether it came from the source, a manual edit, an artist rule, or a combination. Removing a source tag keeps it hidden after re-import. Restore it under **Removed source tags** if the most recent import still supplied it. Tags read from a post or source artist description are ordinary source tags; see [Tags](tags.md#text-tags-from-posts-and-artists). **Discard all suggestions** clears the remaining suggestions from the current review.

Use **Mark as AI-generated** on a single post, or add `ai_generated` under **Artist tags** if the artist consistently publishes AI-generated work. Artist tags can include any archive tag. They apply immediately to existing and future posts from every linked account in the artist's group, not to accounts with the same name elsewhere. To stop inheriting a tag, remove it from **Artist tags** and save; source and manual copies of the tag are unaffected. A post-level removal doesn't remove a tag it still inherits from the artist.

When `[rating_suggestions]` is enabled, a **Rating suggestion** area appears under **Post details** next to **Rating** and **Sensitivity**. Choose **Run check** to queue a local detector job. The result shows the suggested label, confidence, band scores, model, and evidence image links. It is advisory only: **Apply as rating** updates the Rating field and clears the suggestion, while **Dismiss** clears it without changing the post. A notice marks suggestions stale after artwork or source changes. See [Rating suggestions](rating-suggestions.md).

When `[embeddings]` is enabled, the post page also shows **More like this** below the gallery and details on desktop and in the mobile app. It lists up to six similar saved posts as normal cards based on the post's first still image embedding, excluding the post itself. Before that image has been embedded it shows **Not indexed yet**. See [Semantic search](semantic-search.md#more-like-this).

**Caption previews** refresh after post details or tag changes are saved. Each preview uses the channel's template and tag settings.

Compressing an image and fitting it to Telegram is covered under [Telegram limits](telegram-limits.md#compressing-after-import).

## Artwork order and merges

On a wide desktop window, a long gallery starts beside the editor and expands into the available page width below it. Artist, source, rating, and import details still appear under the artwork when available. Smaller windows keep the stacked layout.

Artwork tiles keep their controls in four coloured corner tabs on the cover. Hover a tile, or focus it with the keyboard, to reveal the corner icons and a centered strip with the image's format, pixel dimensions, and file size. Hover or focus a corner icon to read its tooltip. On touch screens the corner icons stay visible.

* **Top-left — Include in merge:** select still images of the same height, then choose **Merge side by side** above the gallery. The tab shows a check when selected.
* **Top-right — Compress image or Fit video to Telegram:** open the compression options. **Undo compression** is in the same panel for a compressed item.
* **Bottom-left — Hide or restore:** exclude the image from outgoing copies. Hidden artwork stays in the archive gallery, dimmed and marked **Hidden from outgoing copies**, even when it is stored remotely.
* **Bottom-right — More actions:** move a tile earlier or later, undo a merge, or choose **Always hide for this author**.

Tiles that exceed a Telegram limit get a red gradient edge and glow with a warning badge; hover or focus the badge for the specific reason. This covers oversized files, combined width and height over 10,000 pixels, aspect ratios over 20:1, videos above the upload limit, and an unavailable full-size file.

Drag artwork tiles to reorder them on desktop. **Move earlier** and **Move later** remain under **More actions** for keyboard and touch use. The saved order applies to future Telegram sends, mirrors, and share exports, and it wins over a channel's **Auto cover** setting. Auto cover only reorders that channel's outgoing gallery when no manual order is saved. **Posted on Telegram** links to the latest confirmed delivery in each channel.

**Undo merge** restores the source panels. Re-imports preserve the order and visibility of matching images and retain a merge when every source panel is still present.

A local video's top-right compression tab offers **Fit video to Telegram**. It creates an H.264/AAC MP4 within the 50 MB upload limit (or a lower `[limits] max_upload_bytes`), keeps the original in the archive, and can lower the quality of long videos. The image JPEG controls are not offered for videos. **Undo compression** restores the original video as well as a compressed image or merged PNG.

## Caption presets

Channel caption presets include **Default**, **Compact**, and **Detailed**. Compact shows title, credit, tags, and source attribution in fewer lines. Detailed includes an available description and artist handle. Both use the channel's tag and attribution settings. Templates and variables are covered under [Captions](captions.md).

While you edit the inline template, the **Caption preview** beside the form refreshes after a short pause. It renders against the channel's next queued post, or a sample post when the queue is empty, so broken variables appear inline before you save. **Copy caption** copies the readable text without Telegram markup from the preview or from any post-detail caption box.

## Sharing

Use `nujijushi export --share --out <new-directory>` to copy outgoing images and their `post.json` files. The regular backup retains all original images and the visibility settings.

## Publishing on demand

**Publishing on demand** is available from a channel's queue: **Publish now** on an item sends exactly that post.

It asks for confirmation and bypasses the schedule, active hours, and daily cap. The channel's NSFW rules, media grouping, and lease protections still apply. A successful manual send advances the channel's next slot. The CLI equivalent is `nujijushi push --channel <alias> --force`.

The request queues a background job. Open **jobs** to see progress or retry a failed import. Imports default to two concurrent jobs, configurable with `[import] max_concurrent`. See the [web UI flow](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md#flow-3--the-web-ui) for job lifecycle and API details.

## Flush a channel queue

Open a channel's **queue**, choose **Flush queue**, and confirm the Telegram channel. The queue page shows the background job and its progress. From the CLI, run `nujijushi flush --channel <alias>` and wait for the result.

The flush takes the items already queued when it starts and publishes them one after another. Pinned items go first, then higher priority, then oldest first. If the channel has [**Balance queue**](scheduling.md) on, the flush picks each next post with the balanced selector and updates its recent-artist and tag history as posts succeed; skipped items do not count as sent. Otherwise, if **Shuffle queue by artist** is on, the flush prefers switching artists between unpinned posts. **Auto cover** applies to each flushed post's outgoing gallery unless it has a saved manual order. The flush bypasses the interval, active hours, daily cap, and the channel's paused or disabled schedule. Channel content policy still applies. Held previews and unconfirmed deliveries require their usual review.

The flush stops on a send failure after the usual Telegram retries. The queue retains the remaining posts. A partial delivery stays unconfirmed. Successful sends advance the next scheduled slot as usual, and posts queued after the flush starts wait for a regular slot or another manual action. If a publish is already in progress when the flush tries to start, let it finish and try again.

## Reclaiming mirrored media

Local media retention ([`prune_sent_after_days`](../operating/storage.md#local-media-retention)) is off by default. Uploading a file to S3, WebDAV, or a local folder mirrors it; it does not delete the local copy by itself. **Settings → Maintenance → Reclaim mirrored media** shows the automatic status and runs one manual pass. This page never enables automatic deletion: set `[storage] prune_sent_after_days` in `config.toml` to opt in, and the background worker then sweeps every 6 hours.

Set **Days since latest confirmed send to reclaim** to `0` to include recently sent posts, then select **Preview reclamation**. The field starts at the configured automatic age, or 1 day when automatic reclamation is off. Entering `0` here does not turn it on. The preview lists the eligible posts, files, and estimated bytes. A local file qualifies only when every enabled restorable sink's ledger records exactly that file (same role, hash, and key), so a post with an unmirrored edit keeps the files its sinks do not have yet. The preview also counts files still mirroring and files shared with posts that still need them locally.

An older completed mirror may predate the per-file ledger. The preview counts those posts separately instead of assuming the files are safely remote; run `nujijushi storage sync --refresh` to rebuild the ledger, then preview again.

**Reclaim local media** asks for confirmation against the exact preview and queues a background job. It removes only those verified local copies. Archive metadata, tags, captions, thumbnails, undo records, and send history stay. No S3, WebDAV, or local-sink objects are deleted: the remote copy remains the backup. Bring files back with `nujijushi storage restore --post ID`; a restored post stays local for 14 days so the next sweep does not reclaim it immediately.

When nothing is eligible, check that the post's latest confirmed send is old enough, that no delivery or job for the post is in flight, that every enabled restorable sink has completed the upload, and that a restore is not inside its keep window. Without a restorable sink the action stays disabled: enable local, WebDAV, or S3 and run `nujijushi storage sync --refresh` first.

The CLI equivalents are `nujijushi storage prune --older-than-days 0` to preview without waiting and `nujijushi storage prune --older-than-days 0 --yes` to apply.

## Undo-history cleanup

In **Settings → Maintenance → Undo-history cleanup**, use **Preview cleanup** to see the number of eligible posts, unsaved tag suggestions, and estimated disk space. The default is 30 days since the latest confirmed send. Cleanup skips posts with outstanding deliveries, mirrors, gallery edits, or tag suggestion jobs.

**Apply cleanup** keeps the gallery you see, including hidden images, and removes the original files and intermediate versions kept only for undo. Saved tags, send history, and files shared with other posts are retained. Re-import from the source to download the originals and replace the compacted gallery. Plain `gc` can retry failed file removals.

Undo-history cleanup is not an offload to S3: it uploads nothing and deletes no remote objects, and it can remove local undo originals before any sink has archived them. Use **Reclaim mirrored media** above when the remote copy is the one that must survive.

This also removes the full-size originals retained by video fitting, not just temporary image versions. Cleanup does not create a backup: keep a full archive export or a restorable filesystem/WebDAV/S3 mirror if those originals must survive. A Telegram backup contains only the outgoing publishing copy.

The CLI equivalents are `nujijushi gc --sent --older-than-days 30` to preview and `nujijushi gc --sent --older-than-days 30 --yes` to apply. Set the age to `0` to include recently confirmed sends.

## Rejected post media

In **Settings → Maintenance → Rejected post media**, select **Preview rejected media** to count rejected posts that still have artwork. Select **Clear rejected media** and confirm to remove their artwork in a background job. This includes hidden items, retained originals, and media kept for undo. If the rejected galleries change after the preview, preview again.

The saved posts stay **Rejected** with their tags, source links, and review and delivery history intact. Their thumbnails and empty galleries show a small “Artwork cleared” placeholder illustration instead of looking like a missing image; the post detail explains that re-importing from the source can restore the artwork. Watches still recognize those sources rather than treating them as new posts. An explicit re-import can bring the media back without clearing the rejection. Files used by other posts or independently archived sources stay, and existing mirror files, exports, and Telegram messages are not removed.

## Duplicate review

Open **Review duplicates** from **Posts** to see exact files shared by distinct posts, including posts from the same source. The inbox shows pairs only while neither post is rejected, so rejecting one post resolves the pair without a dismissal. Exact matches appear as soon as the files are archived. The worker also checks still JPEG, PNG, and WebP images for likely resize or recompression matches across sources using a 64-bit DCT perceptual hash (pHash). It processes the oldest pending images first. Failed checks retry automatically, and **Retry failed checks** makes them eligible immediately; while any checks have failed, the inbox warns that similar-artwork results may be incomplete. **Dismiss pair** hides a suggestion even after a re-import, but does not erase matching artwork as evidence for artist merge suggestions. Each post page also lists its possible duplicate posts with their state and match type.

To rebuild the visual index, use **Settings → Maintenance → Duplicate review index → Reindex visual checks**. This clears stored fingerprints, visual match suggestions and retry history, then queues every supported still image for the background worker. Exact file matches stay visible, and posts, dismissals, recurring-media rules and stored files are kept. Visual matches may disappear until indexing reaches them again. A check still needs local image bytes or a usable local thumbnail; an image available only on S3 needs `nujijushi storage restore --post ID` before the worker can fingerprint it.

When one artist ships the same image in every post — a QR code, a sign-off banner — use **Always ignore this exact image** on the matched file (or **Always hide this image for this author** in the post gallery). It records a recurring-media rule for that artist and that exact file. From then on the file is hidden from outgoing copies in every post by that artist, including posts imported later, and it no longer produces duplicate pairs. Existing hidden rows stay if the rule is removed. The **Recurring media** list on the duplicate review screen shows the rules so you can stop one.
