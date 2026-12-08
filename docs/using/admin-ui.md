# Admin UI

`nujijushi run` (or `nujijushi serve`) serves it on `127.0.0.1:8788`. Auth is a single token (`[web] token`) exchanged for an HttpOnly cookie; forms carry a CSRF token. Binding to a non-loopback address is possible but logs a warning. The UI follows the browser's light or dark preference; there is no separate theme setting.

Before upgrading an existing archive, stop older nujijushi workers and take a full backup with `nujijushi export --with-media --out <backup-directory>`. The new binary applies pending SQLite migrations when it opens the archive.

The phone-first app at `/app` is covered under [Mobile app](mobile-app.md). On screens narrower than 640px the desktop admin shows a banner with an **Open the mobile app** link. Any table too wide for its column scrolls sideways and says so. Scripted access is documented under [Admin API](admin-api.md).

## Pages

Dashboard (queue depth, next slot per channel, unconfirmed sends, recent sends, recent jobs; refreshes while visible) · posts grid with filters + bulk approve, reject, mark NSFW/SFW, add to queue and delete (sent and rejected posts are hidden by default; `?sent=all` and `?state=all` bring them back; state-coloured badges, a guest submitter is named) · post detail with caption previews per channel and the total size of the media · channel list + create/remove · channel editor with live caption preview, send activity and next-slot preview · ordered queue with projected order, pin/skip/requeue/remove · next-slots preview with artwork thumbnails · import box with post-import queueing · **jobs** with kind/state filters and a new-jobs probe · **watched sources** as a dense table with a colour-coded provider label, last and next check, latest result and check/pause/remove actions · **users** with today's guest quotas and search · **settings** grouped into defaults, browser preferences, storage usage, maintenance and system status.

## Settings

**Settings** has five anchored sections: **Defaults** (the default queue channel), **This browser** (the thumbnail preference), **Storage usage**, **Maintenance** (mirrored-media reclamation and undo-history cleanup), and **System**. The jump links work in the URL (`/settings#system`), so a bookmark can open the relevant section directly.

Archive defaults need **Save defaults**. Browser preferences apply immediately and are stored in this browser only. Maintenance actions run as background jobs; follow them on **Jobs**. System groups build, scheduler, Telegram, access, storage and instance details into cards and never prints tokens or proxy credentials.

**Storage usage** separates total, used and available space on the server volume that holds the archive home from the archive's own local footprint. The latter counts media, thumbnails, the database and staging files, not exports or remote mirrors. Use **Refresh** to request a new reading after importing, reclaiming or cleaning up files. Readings are cached briefly to avoid repeatedly scanning the archive.

Small circled **i** icons next to some headings open a short explanation after a 0.3-second hover. Click one to pin it open for touch or keyboard use; Escape or an outside click closes it.

When you add a channel or change its Telegram channel in the UI, it verifies that the channel is a broadcast channel and the bot has permission to post there. The dashboard's first-run setup can hold the first queued post for caption preview before you start scheduling.

Opening the channel editor does not contact Telegram. If there is no eligible queued post for its caption preview, it uses a sample post instead. A caption template error appears in the preview panel; you can still edit and save a corrected template.

## Posts grid

On **Posts**, filters apply as you change them and more cards load as you scroll. **Not queued** shows new and approved artwork that has no queue assignment or recorded delivery. Type in **Search tags** to find matching archive tags, with the most-used matches first. Open **Tags** to browse popular tags and see the active filter. Use **Settings → Default queue channel** to preselect a channel for web queue actions.

Click a post card to select it, or click its post number to open it. **Select all loaded posts** selects the cards currently on screen and in the loaded feed.

The post gallery loads full-resolution images as you scroll. Click an image to open the file on its own in a new tab. To keep full-resolution media unloaded during browsing, enable **Settings → Use thumbnails for media previews**; previews then use the archive thumbnails for images and videos, while clicking still opens the original. This preference is stored in the browser, not in the archive. The phone app's post detail has the same **thumbnails only** chip and shares the preference.

When local media retention ([`prune_sent_after_days`](../operating/storage.md)) has reclaimed a file, its tile shows a **Remote only** badge over the thumbnail, the caption names the command that brings it back (`nujijushi storage restore --post ID`), and the click-to-open link is omitted instead of failing. The thumbnail still comes from the local thumbnail store, so browsing old posts keeps working.

## Importing

The import box accepts one URL or server folder per line. Choose a channel under **After import** to have the new posts queued in that channel when the import finishes; **Queue priority** controls their order in that channel. **Reuse an active import target** returns the existing job instead of starting the same target twice. Without a channel, imports stay archive-only. **Queue priority** is disabled until a channel is selected. This is the same job path used by the mobile app and the bot.

## Watching sources and jobs

**Watched sources** show their last run, the next automatic check, and **checking now** while a check is active. A paused watch has no next run. **Jobs** can be filtered by kind and state; a lightweight probe shows jobs started elsewhere, with a **Show new jobs** action. The dashboard polls its own resource every 30 seconds while visible.

## Channel removal

Open a channel's editor and choose **Remove channel…**. The confirmation lists the queue entries and send records that will be removed; archived posts and media stay. Removal is refused while a send is in flight. Use **Disable** on the editor to keep the channel but stop scheduling instead.

## Users and quotas

**Users** shows the effective role and today's guest quota usage against `[access] import_quota_per_day` and `queue_quota_per_day`. Config admins and DB admins are exempt; a config-managed admin row shows **Managed in config** instead of role buttons. The **today (UTC)** counters reset at UTC midnight, matching the bot's quota check. Type in the search box to filter by display name, handle, numeric Telegram id or role.

## Channel activity

The bottom of a channel's editor summarizes successful and failed sends over the last 7 and 30 days and lists the last ten attempts. Each attempt links to the post and, when Telegram returned a message id, to the delivered message (private channels use the `t.me/c/…` form). The channel recorded with the attempt is used, so the links stay correct after the channel's id or username changes.

## Queue projection and previews

The queue's **Order** column is the scheduler's projected pick order; **Est.** is the time at that pick if nobody interferes. The actual draw is fresh at send time. Queue, preview, caption and channel-activity times use the channel's timezone; the queue's **Added** column is your local time. Times use a 24-hour clock. Long queues scroll with the page rather than inside a fixed-height box. The next-slots preview includes the first four outgoing artwork thumbnails per slot, with the NSFW reveal treatment.

## System status

**Settings → System** shows the build version and a shortened revision (the full hash is in its title), scheduler heartbeat, bot mode/token state, guest-reputation and queue-alert state, configured storage sinks, proxy mode, web base path and data directory, grouped into cards. It never prints tokens or proxy credentials. A **Not secure** cookie badge explains how to enable `[web] secure_cookies` behind TLS.

## Editing a post

Sources that expose an artist and post URL show them under the post heading; a Telegram forward shows **forwarded from** the original channel or person, with a link to the original channel post when Telegram provides one. The **Post details** panel autosaves edits. Clear the title or description to remove its text. Edits survive re-imports, and future captions use the saved text wherever the channel template includes it. In the header next to **Delete post**, use **State** to approve, reject, or archive a post. **New** is reserved for incoming posts. Guest approvals and rejections use explicit actions in the same menu.

Use **Add a tag** to pick a matching archive tag or enter a new one. Remove tags with the × on each chip or use **Remove all tags** to clear the list. Hover over a chip to see whether it came from the source, a manual edit, or both. Removing a source tag keeps it hidden after re-import. Restore it under **Removed source tags** if the most recent import still supplied it. **Discard all suggestions** clears the remaining suggestions from the current review.

**Caption previews** refresh after post details or tag changes are saved. Each preview uses the channel's template and tag settings.

Compressing an image and fitting it to Telegram is covered under [Telegram limits](telegram-limits.md#compressing-after-import).

## Artwork order and merges

Use the crossed-out eye below an artwork tile to exclude it from outgoing copies. Hidden artwork appears dimmed and grayscale. Use the eye in the same spot to restore it.

Drag artwork tiles to reorder them, or use the left and right arrows in a tile's corner menu to move it earlier or later. The saved order applies to future Telegram sends, mirrors, and share exports. **Posted on Telegram** links to the latest confirmed delivery in each channel.

Use **Include in merge** in the corner menu to select still images of the same height, then choose **Merge side by side** above the gallery. **Undo merge** restores the source panels. Re-imports preserve the order and visibility of matching images and retain a merge when every source panel is still present.

A local video's corner menu offers **Fit video to Telegram**; a video larger than the upload limit is also marked **Exceeds the upload limit**. It creates an H.264/AAC MP4 within the 50 MB upload limit (or a lower `[limits] max_upload_bytes`), keeps the original in the archive, and can lower the quality of long videos. The image JPEG controls are not offered for videos. **Undo compression** restores the original video as well as a compressed image or merged PNG.

## Caption presets

Channel caption presets include **Default**, **Compact**, and **Detailed**. Compact shows title, credit, tags, and source attribution in fewer lines. Detailed includes an available description and artist handle. Both use the channel's tag and attribution settings. Templates and variables are covered under [Captions](captions.md).

While you edit the inline template, the **Caption preview** beside the form refreshes after a short pause. It renders against the channel's next queued post, or a sample post when the queue is empty, so broken variables appear inline before you save. **Copy caption** copies the readable text without Telegram markup from the preview or from any post-detail caption box.

## Sharing

Use `nujijushi export --share --out <new-directory>` to copy outgoing images and their `post.json` files. The regular backup retains all original images and the visibility settings.

## Publishing on demand

**Publishing on demand** is available from the dashboard and the queue.

* dashboard → **Publish next** per channel — sends the next queued post,
* a channel's queue page → **Publish now** per item — sends exactly that post.

Both ask for confirmation and bypass the schedule, active hours, and daily cap. The channel's NSFW rules, media grouping, and lease protections still apply. A successful manual send advances the channel's next slot. The CLI equivalent is `nujijushi push --channel <alias> --force`.

The request queues a background job. Open **jobs** to see progress or retry a failed import. Imports default to two concurrent jobs, configurable with `[import] max_concurrent`. See the [web UI flow](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md#flow-3--the-web-ui) for job lifecycle and API details.

## Flush a channel queue

Open a channel's **queue**, choose **Flush queue**, and confirm the Telegram channel. The queue page shows the background job and its progress. From the CLI, run `nujijushi flush --channel <alias>` and wait for the result.

The flush takes the items already queued when it starts and publishes them one after another. Pinned items go first, then higher priority, then oldest first. The flush bypasses the interval, active hours, daily cap, and the channel's paused or disabled schedule. Channel content policy still applies. Held previews and unconfirmed deliveries require their usual review.

The flush stops on a send failure after the usual Telegram retries. The queue retains the remaining posts. A partial delivery stays unconfirmed. Successful sends advance the next scheduled slot as usual, and posts queued after the flush starts wait for a regular slot or another manual action. If a publish is already in progress when the flush tries to start, let it finish and try again.

## Reclaiming mirrored media

Local media retention ([`prune_sent_after_days`](../operating/storage.md#local-media-retention)) is off by default. Uploading a file to S3, WebDAV, or a local folder mirrors it; it does not delete the local copy by itself. **Settings → Maintenance → Reclaim mirrored media** shows the automatic status and runs one manual pass. This page never enables automatic deletion: set `[storage] prune_sent_after_days` in `config.toml` to opt in, and the background worker then sweeps every 6 hours.

**Preview reclamation** uses the configured age, or 1 day when the setting is off, and lists the eligible posts, files, and estimated bytes. A local file qualifies only when every enabled restorable sink's ledger records exactly that file (same role, hash, and key), so a post with an unmirrored edit keeps the files its sinks do not have yet. The preview also counts files still mirroring and files shared with posts that still need them locally.

An older completed mirror may predate the per-file ledger. The preview counts those posts separately instead of assuming the files are safely remote; run `nujijushi storage sync --refresh` to rebuild the ledger, then preview again.

**Reclaim local media** asks for confirmation against the exact preview and queues a background job. It removes only those verified local copies. Archive metadata, tags, captions, thumbnails, undo records, and send history stay. No S3, WebDAV, or local-sink objects are deleted: the remote copy remains the backup. Bring files back with `nujijushi storage restore --post ID`; a restored post stays local for 14 days so the next sweep does not reclaim it immediately.

When nothing is eligible, check that the post's latest confirmed send is old enough, that no delivery or job for the post is in flight, that every enabled restorable sink has completed the upload, and that a restore is not inside its keep window. Without a restorable sink the action stays disabled: enable local, WebDAV, or S3 and run `nujijushi storage sync --refresh` first.

The CLI equivalents are `nujijushi storage prune --older-than-days 1` to preview and `nujijushi storage prune --older-than-days 1 --yes` to apply.

## Undo-history cleanup

In **Settings → Maintenance → Undo-history cleanup**, use **Preview cleanup** to see the number of eligible posts, unsaved tag suggestions, and estimated disk space. The default is 30 days since the latest confirmed send. Cleanup skips posts with outstanding deliveries, mirrors, gallery edits, or tag suggestion jobs.

**Apply cleanup** keeps the gallery you see, including hidden images, and removes the original files and intermediate versions kept only for undo. Saved tags, send history, and files shared with other posts are retained. Re-import from the source to download the originals and replace the compacted gallery. Plain `gc` can retry failed file removals.

Undo-history cleanup is not an offload to S3: it uploads nothing and deletes no remote objects, and it can remove local undo originals before any sink has archived them. Use **Reclaim mirrored media** above when the remote copy is the one that must survive.

This also removes the full-size originals retained by video fitting, not just temporary image versions. Cleanup does not create a backup: keep a full archive export or a restorable filesystem/WebDAV/S3 mirror if those originals must survive. A Telegram backup contains only the outgoing publishing copy.

The CLI equivalents are `nujijushi gc --sent --older-than-days 30` to preview and `nujijushi gc --sent --older-than-days 30 --yes` to apply. Set the age to `0` to include recently confirmed sends.

## Duplicate review

Open **Review duplicates** from **Posts** to see exact files shared by distinct posts, including posts from the same source. Exact matches appear as soon as the files are archived. The worker also checks still JPEG, PNG, and WebP images for likely resize or recompression matches across sources. It processes the oldest pending images first. The inbox shows pending and failed visual checks. Failed checks retry automatically, and **Retry failed checks** makes them eligible immediately. **Dismiss pair** hides a suggestion even after a re-import.
