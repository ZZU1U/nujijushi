# Mobile app and Telegram Mini App

The bundled frontend has a second, phone-first admin entry at `/app`. With a base path it lives at `/archive/app`. The desktop admin stays at `/`; below 640px it shows an **Open the mobile app** banner because its tables are designed for a wide screen. Admins get the same archive tools as the desktop UI, so imports, review, queues and publishing keep working the same way. Five destinations fill the bottom bar — **Home**, **Posts**, **Artists**, **Queue** and **More**; **Import** and **Jobs** live under **More**. On **Posts**, filters open in one panel with the active count on the control. The import form can also pick a channel and priority: the imported posts are queued there when the import finishes. When `[import] create_saved_post = false`, those controls are hidden and imports archive sources without creating saved posts. The **Artists** tab mirrors the desktop [Artists](admin-ui.md#artists) page, and an artist's page carries their tags and watched feeds with the same **Check now**, **Pause**/**Resume** and **Pause all** actions. Guests land on **Browse**, the catalogue of what the channels already published, with their own submissions and rating on a second tab. The post-detail artwork section has a **thumbnails only** chip that switches images (and video posters) to archive thumbnails; it shares the preference with the desktop gallery.

In a channel queue, **Publishing activity** shows the latest delivery attempt and recent publish jobs in separate rows. Running flushes show progress, and you can tap an error to open its full message without leaving the queue.

## Open it

* In a browser, open `https://your-host/app` (or `https://your-host/archive/app` with `[web] base_path`) and sign in with the UI token.
* In Telegram, serve the web UI over HTTPS (Telegram requires it) and set the app URL as the bot's menu button in @BotFather: Bot Settings → Menu Button → Configure menu button, for example `https://example.com/archive/app`. No extra configuration is needed.

## How it authenticates

Telegram opens the app in its own WebView or an iframe on Telegram Web, where third-party cookies are not reliable. The app therefore authenticates without cookies:

1. The Telegram SDK exposes `initData` for the current launch.
2. The app posts it to `/api/v1/app/session`.
3. nujijushi verifies the HMAC with `[telegram] bot_token`, rejects data older than 24 hours, and resolves the user through the normal access rules.
4. Admins receive a 12-hour admin token, the CSRF value, and a 12-hour media ticket for the whole archive. Guests receive a token scoped to the guest dashboard and the channel catalogue, with no archive-wide media ticket: each full-size catalogue file instead carries its own short-lived signed link. Banned/unknown users receive the Telegram ID they should ask the owner to add.
5. The admin app sends the bearer on `/api/v1/*` calls and appends `?t=…` to `/thumb` and `/media` URLs.
6. A guest token opens **Browse** and a private dashboard: the channel catalogue, then the user's own submissions, review states, reputation balance, and aggregate rank. The endpoints never return another user's name or balance; the rank query only counts how many ranked contributors are ahead. Guests see catalogue thumbnails and the full-size files of the catalogue posts they are allowed to see; the archive browser itself stays admin-only.
7. Rating values require `[bot] guest_reputation = true`. With scoring off, guests can still see their submissions and states but not points or rank.

The mobile app uses a short-lived bearer session and media ticket instead of cookies, so it also works in Telegram Web iframes. Publishing still goes through the same queue, lease and job worker.

## Access

Admins from `[access] admins` or the database get the admin app. Listed guests and public-access users land on **Browse** and can switch to their own submissions, rating and anonymous rank; other users see their Telegram ID so you can add it.

## Browse channels

**Browse** is the first tab a guest sees. It is a catalogue of what the bot already delivered to the channels it manages, so no configuration and no `[access]` change is needed: every channel from the **Channels** page appears in the picker, and guests who are not members of a private channel simply cannot open its posts in Telegram. Full-size links for a private channel are only minted for guests Telegram reports as current members: the check runs when the catalogue is built, the same way a read session is authorized, and it fails closed when Telegram cannot be reached. Admins get full-size links without that check; a link already issued stays valid until it expires, even if the guest later leaves the channel. A channel with **Protect content** enabled offers no full-size files through Browse for any role; admins open them from the archive instead, and turning protection on rejects already-issued Browse links on their next request.

Pick a channel, then search by artist, title or tag, select tags to match **all** of them, and filter by the date the post appeared in the channel (UTC). Each album appears once, with its thumbnail, the archive's title and artist, and **Open in Telegram** linking to the original message. The artist name links to the stored author page when the archive has a plain `http(s)` URL for it. Tap the artwork, or **View artwork**, to open the post's full-size files in the app: images and videos, with previous/next controls when a post has several items, and a link that opens the current file on its own. Tag suggestions come from the tags of the channel's published posts.

Posts whose effective tags include the reserved `ai_generated` tag — attached to the post or inherited from its artist — carry a distinct **AI-generated** badge on the catalogue card and in the full-size viewer. The badge sits beside the title, so it stays visible however many tags a card shows. The filter panel's **Hide AI-generated** switch leaves those posts out of the catalogue on the server, so later pages and the tag suggestions and counts all describe the same visible set. The switch is remembered in this browser or Telegram WebView on this device; it is not stored in the archive or shared with other devices, and **Clear filters** leaves it as it is.

The catalogue lists confirmed bot deliveries: successful sends with a recorded destination and message ID, up to 2,000 of the newest per query. It does not backfill Telegram history posted by hand, and it cannot detect a message deleted in Telegram — if a post should no longer appear, reject or remove its archive entry. The full-size viewer lists the post's current visible archive gallery (hidden sources are omitted), not a historical snapshot of the exact bytes Telegram received: when an item was merged or compressed for publishing, the viewer still shows the original archived files. Thumbnails and full-size files come from the archive, or from a configured mirror when the local copy was reclaimed. A full-size link names exactly one file, one channel and the viewer's sensitive-content scope, and every request is checked again against the catalogue, so a post that is rejected, no longer confirmed as delivered, or hidden from guests stops serving immediately. The private-channel membership check is the admission gate when a link is minted; the per-file check above remains the second gate on every request. Media responses are marked `private, no-store` so a browser cache cannot outlive that check. Files outside the catalogue are never reachable this way, and `/media` itself stays admin-only.

Sensitive posts are hidden from guests unless `[access] allow_nsfw_browse = true` — the same rule as `/ls` in the bot. The tab says so while it applies. Admins see every delivered post.

## Editing a post

Use **Save changes** in **Details** to update the post and its manual tags. **Captions** refreshes on the same page using the saved details and tags.

Tap **Artist archive** on a post with an identified artist to see their **Saved posts**, search and filter them, or open **Source archive** from the feed heading. In **Artist accounts**, use **Link artist account** to browse several accounts for the same artist together (for example Pixiv and FANBOX). Linking is manual and reversible; see [Link artist accounts](admin-ui.md#link-artist-accounts). This is admin-only and does not change the guest catalogue.

The **Artists** tab also has **Create artist** for a name-only manual artist. Its page then adds watched sources; imported accounts can be linked later without moving posts, queues, or tags. All watched sources on the page check independently. A source only imports posts: each post keeps its own source account, so link that account to browse it under the manual artist. Artist tags stay on imported accounts; a manual artist has no tag editor.

In **Queue**, tap the channel name to open its queue. **Shuffling by artist** indicates that [**Shuffle queue by artist**](scheduling.md) is enabled in the desktop channel settings. **Open message** is a separate link to the Telegram delivery when available.

The artwork strip shows all archived items, including those marked **Hidden from outgoing copies**. Tap an image or video thumbnail to open it at full size. **Remote only** items use local thumbnails; their full-size files open from a configured mirror when a copy is on record, without restoring it to local storage. To change visibility, fit a video to Telegram, or undo compression, use the desktop post gallery.

## Jobs

Tracked work, such as imports, watch checks, on-demand web publishes, and manual storage actions started in desktop Settings, appears as job cards on **Jobs** and the dashboard. Each card shows the job's kind and state, links to its channel queue or post when available, and updates in place while the job runs. Tap a one-line error to read the full message. As in the [desktop admin](admin-ui.md#jobs), scheduled publishes and automatic storage passes don't create job cards.

A started job also shows a labeled **Elapsed**: the time since the worker claimed it, not counting time spent waiting in the queue. It keeps its final value when the job succeeds or fails. A job that has not started, an older record without timing, or a job interrupted by a restart before its finish was recorded shows a dash. The card also shows how long ago the job last updated. Expand **Job types** for a collapsed reference to each kind, with its label, a one-line description and the target it works on.

## Notes

Reopening the app generates fresh `initData`; rotating the UI token invalidates outstanding app sessions and tickets. Sessions and tickets are stateless and last up to 12 hours, so removing an admin takes effect for new sign-ins immediately but an already-issued session can remain valid until it expires. Full-size catalogue links expire after their own 12 hours; reload the catalogue to get fresh ones.

The app document allows `https://telegram.org` for the SDK and Telegram iframes in `frame-ancestors`; the admin document keeps `frame-ancestors 'none'` and `X-Frame-Options: DENY`. If a reverse proxy adds its own CSP, preserve the Telegram allowances for `/app`.
