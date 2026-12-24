# Mobile app and Telegram Mini App

The bundled frontend has a second, phone-first admin entry at `/app`. With a base path it lives at `/archive/app`. The desktop admin stays at `/`; below 640px it shows an **Open the mobile app** banner because its tables are designed for a wide screen. Admins get the same archive tools as the desktop UI, so imports, review, queues and publishing keep working the same way. Five destinations fill the bottom bar — **Home**, **Posts**, **Artists**, **Queue** and **More**; **Import** and **Jobs** live under **More**. On **Posts**, filters open in one panel with the active count on the control. The default view hides sent and rejected posts, the count shows both the matching and archive totals when they differ, and **Clear filters** shows the full archive. The import form can also pick a channel and priority: the imported posts are queued there when the import finishes. When `[import] create_saved_post = false`, those controls are hidden and imports archive sources without creating saved posts. The **Artists** tab mirrors the desktop [Artists](admin-ui.md#artists) page, and an artist's page carries their tags and watched feeds with the same **Check now**, **Pause**/**Resume** and **Pause all** actions. Guests land on **Browse**, the catalogue of what the channels already published, with their own submissions and rating on a second tab. The post-detail artwork section has a **thumbnails only** chip that switches images (and video posters) to archive thumbnails; it shares the preference with the desktop gallery.

The Mini App carries the same visual language as the desktop admin and landing page: warm paper surfaces, serif page and card titles, fine rules and the brown accent, in both light and dark paper themes. Phone controls keep their rounded, thumb-sized shapes, and Telegram's own theme colours stay on the client chrome instead of repainting the app.

In a channel queue, queued posts come first. Below them, **Publishing activity** shows the latest delivery attempt and recent publish jobs in separate rows. Running flushes show progress, and you can tap an error to open its full message without leaving the queue.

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

The Mini App and **Telegram bot** roles are unchanged by [named admin accounts](../operating/access.md#named-admins). Telegram admins still get the full admin app and guests keep Browse; disabling a named desktop admin does not affect a Telegram admin's stateless 12-hour app session. The phone-first app keeps its current full navigation and controls rather than filtering them by named-admin permissions. If you sign in to `/app` with a named admin browser session, the server still enforces that admin's permissions on every API call, but the mobile UI does not hide forbidden controls; use the [desktop admin](admin-ui.md#admin-access-and-permissions) for scoped administration.

## Browse channels

**Browse** is the first tab a guest sees. It is a catalogue of what the bot already delivered to the channels it manages, so no configuration and no `[access]` change is needed: every channel from the **Channels** page appears in the picker, and guests who are not members of a private channel simply cannot open its posts in Telegram. Full-size links for a private channel are only minted for guests Telegram reports as current members: the check runs when the catalogue is built, the same way a read session is authorized, and it fails closed when Telegram cannot be reached. Admins get full-size links without that check; a link already issued stays valid until it expires, even if the guest later leaves the channel. A channel with **Protect content** enabled offers no full-size files through Browse for any role; admins open them from the archive instead, and turning protection on rejects already-issued Browse links on their next request.

Pick a channel, then search by artist, title or tag, select tags to match **all** of them, and filter by the date the post appeared in the channel (UTC). Each album appears once, with its thumbnail, the archive's title and artist, and **Open in Telegram** linking to the original message. The artist name links to the stored author page when the archive has a plain `http(s)` URL for it. Tap the artwork, or **View artwork**, to open the post's full-size files in the app: images and videos, with previous/next controls when a post has several items, and a link that opens the current file on its own. Tag suggestions come from the tags of the channel's published posts.

When [artist gallery links](../getting-started/configuration.md#artist-gallery-links) are enabled, tap a linked artist name in a Telegram caption to open **Browse** with the channel and artist selected. Guests and admins both sign in as usual and see only published posts here, never the artist's private archive. The filter follows the account's current links, not its name, so it includes the artist's other linked accounts but not unrelated artists with the same name. The usual access rules and **Hide AI-generated** still apply.

Tap the **Artist** chip to remove just that filter, **Clear filters** to reset the search as well, or **Back** to return to your usual home screen. A missing or anonymous artist returns no matching posts. If the channel is gone, choose another channel or go back.

Posts whose effective tags include the reserved `ai_generated` tag — attached to the post or inherited from its artist — carry a distinct **AI-generated** badge on the catalogue card and in the full-size viewer. The badge sits beside the title, so it stays visible however many tags a card shows. The filter panel's **Hide AI-generated** switch leaves those posts out of the catalogue on the server, so later pages and the tag suggestions and counts all describe the same visible set. The switch is remembered in this browser or Telegram WebView on this device; it is not stored in the archive or shared with other devices, and **Clear filters** leaves it as it is.

The catalogue lists confirmed bot deliveries: successful sends with a recorded destination and message ID, up to 2,000 of the newest per query. It does not backfill Telegram history posted by hand, and it cannot detect a message deleted in Telegram — if a post should no longer appear, reject or remove its archive entry. The full-size viewer lists the post's current visible archive gallery (hidden sources are omitted), not a historical snapshot of the exact bytes Telegram received: when an item was merged or compressed for publishing, the viewer still shows the original archived files. Thumbnails and full-size files come from the archive, or from a configured mirror when the local copy was reclaimed. A full-size link names exactly one file, one channel and the viewer's sensitive-content scope, and every request is checked again against the catalogue, so a post that is rejected, no longer confirmed as delivered, or hidden from guests stops serving immediately. The private-channel membership check is the admission gate when a link is minted; the per-file check above remains the second gate on every request. Media responses are marked `private, no-store` so a browser cache cannot outlive that check. Files outside the catalogue are never reachable this way, and `/media` itself stays admin-only.

Sensitive posts are hidden from guests unless `[access] allow_nsfw_browse = true` — the same rule as `/ls` in the bot. The tab says so while it applies. Admins see every delivered post.

When sensitive posts are visible, their artwork stays behind a consent cover: the catalogue card shows a blurred thumbnail with a **Show** button until the viewer asks for it, and the full-size viewer loads nothing until **Show artwork** is pressed there too — the **Open full size** link appears only afterwards. **Hide** on a card covers the thumbnail again. The classification follows the same rules as the archive's sensitive flag: an adult rating or override, a sensitive media file, or a tag rule that vetoes or marks the post.

## Editing a post

Use **Save changes** in **Details** to update the post and its manual tags. **Captions** refreshes on the same page using the saved details and tags.

In **Queue**, tap the channel name to open its queue. **Shuffling by artist** indicates that [**Shuffle queue by artist**](scheduling.md) is enabled in the desktop channel settings. **Open message** is a separate link to the Telegram delivery when available.

The artwork strip shows all archived items, including those marked **Hidden from outgoing copies**. Tap an image or video thumbnail to open it at full size. On a sensitive post every tile starts behind a consent cover: a blurred thumbnail with a **Show** button, and the full-size file or video loads only after you press it. **Remote only** items use local thumbnails; their full-size files open from a configured mirror when a copy is on record, without restoring it to local storage. To change visibility, fit a video to Telegram, or undo compression, use the desktop post gallery.

When matching artwork exists, **Possible duplicates** lists the other posts with their state, artist and match type. Dismissed pairs are omitted; manage pairs in the desktop **Duplicate artwork** screen.

## Managing artists

Admins can open an artist from **Artists** or tap **Artist archive** on a post to search **Saved posts** and open the **Source archive**. Use **Create artist** to start with just a name. In **Artist accounts**, use [**Link artist account**](admin-ui.md#link-artist-accounts) to combine accounts for the same artist. You can unlink them later. Each post keeps its original source account.

* **Filters** on the Artists tab opens platform chips (only artists with an account on that platform) and watched-source chips (**Has watched source**, **Watching**, **Paused**, **Mixed**, **No watched source**). They combine with the search box; **Clear filters** resets everything. Search also accepts romanized Japanese kana and Cyrillic names and prefixes (for example `yuki` for `ゆき`, `yur` for `Юрий`), with kanji names matching their own characters or a kana/Latin profile or handle.
* **Edit profile** sets the shared **Artist name** shown in Browse and captions. Leave it blank to use the original name. **Private description** is for admins only. Under **Caption link**, choose a main source from the artist's accounts or watched feeds, then tap **Save profile**. With no main source, captions use the [configured gallery link](captions.md#artist-links) or plain text.
* **Found in description** on the artist page lists supported profile links from imported bios and the private description as **Not active** sources. Tap **Activate** to turn one into a watched feed, or **Dismiss** to hide it; dismissed links can be restored.
* **Artist tags** works for manual and imported artists alike. Enter comma-separated tags and tap **Save artist tags**. Existing and future posts across all linked accounts inherit them. Save an empty list to clear them.
* For supported accounts, **From imported artwork** offers **Watch** or **Attach watch** without retyping the feed URL. You can also add a feed in **Watched sources**. Feeds check independently. Watching a feed doesn't link its imported account automatically.
* In **Artist accounts**, a linked account whose profile maps to a supported feed has **Watch source** (or **Attach watch** for an existing unattached feed) on its row. Once started, the row shows **Watching** or **Paused**.
* **Merge artist** suggests other artists by matching names or previously found matching drawings, or find one by search, then merge all of its accounts into this artist in one tap. The opened artist keeps its profile and tags, and accounts can be unlinked later. On the **Artists** tab, **Check similar artists** reviews archive-wide groups, lets you uncheck candidates or mark a pair **Not similar**, and merges the selected ones. Tap **Open →** beside a keeper or candidate to inspect that artist's archive.

## Jobs

Tracked work, such as imports, watch checks, on-demand web publishes, and manual storage actions started in desktop Settings, appears as job cards on **Jobs** and the dashboard. Each card shows the job's kind and state, links to its channel queue or post when available, and updates in place while the job runs. Tap a one-line error to read the full message. As in the [desktop admin](admin-ui.md#jobs), scheduled publishes and automatic storage passes don't create job cards.

A started job also shows a labeled **Elapsed**: the time since the worker claimed it, not counting time spent waiting in the queue. It keeps its final value when the job succeeds or fails. A job that has not started, an older record without timing, or a job interrupted by a restart before its finish was recorded shows a dash. The card also shows how long ago the job last updated. Expand **Job types** for a collapsed reference to each kind, with its label, a one-line description and the target it works on.

## Notes

Reopening the app generates fresh `initData`; changing the owner UI token invalidates outstanding app sessions and tickets. Sessions and tickets are stateless and last up to 12 hours, so removing a Telegram admin takes effect for new sign-ins immediately but an already-issued session can remain valid until it expires. Full-size catalogue links expire after their own 12 hours; reload the catalogue to get fresh ones. Named desktop admin sessions use a separate 30-day cookie and are revoked immediately by disabling that admin or revoking its sessions; see [Admin access](../operating/access.md).

The app document allows `https://telegram.org` for the SDK and Telegram iframes in `frame-ancestors`; the admin document keeps `frame-ancestors 'none'` and `X-Frame-Options: DENY`. If a reverse proxy adds its own CSP, preserve the Telegram allowances for `/app`.
