# Mobile app and Telegram Mini App

The bundled frontend has a second, phone-first admin entry at `/app`. With a base path it lives at `/archive/app`. The desktop admin stays at `/`; below 640px it shows an **Open the mobile app** banner because its tables are designed for a wide screen. Admins get the same archive tools as the desktop UI, so imports, review, queues and publishing keep working the same way. The import form can also pick a channel and priority: the imported posts are queued there when the import finishes. Guests land on **Browse**, the catalogue of what the channels already published, with their own submissions and rating on a second tab. The post-detail artwork section has a **thumbnails only** chip that switches images (and video posters) to archive thumbnails; it shares the preference with the desktop gallery.

## Open it

* In a browser, open `https://your-host/app` (or `https://your-host/archive/app` with `[web] base_path`) and sign in with the UI token.
* In Telegram, serve the web UI over HTTPS (Telegram requires it) and set the app URL as the bot's menu button in @BotFather: Bot Settings → Menu Button → Configure menu button, for example `https://example.com/archive/app`. No extra configuration is needed.

## How it authenticates

Telegram opens the app in its own WebView or an iframe on Telegram Web, where third-party cookies are not reliable. The app therefore authenticates without cookies:

1. The Telegram SDK exposes `initData` for the current launch.
2. The app posts it to `/api/v1/app/session`.
3. nujijushi verifies the HMAC with `[telegram] bot_token`, rejects data older than 24 hours, and resolves the user through the normal access rules.
4. Admins receive a 12-hour admin token, the CSRF value, and a 12-hour media ticket. Guests receive a token scoped to the guest dashboard and the channel catalogue, with no media ticket. Banned/unknown users receive the Telegram ID they should ask the owner to add.
5. The admin app sends the bearer on `/api/v1/*` calls and appends `?t=…` to `/thumb` and `/media` URLs.
6. A guest token opens **Browse** and a private dashboard: the channel catalogue, then the user's own submissions, review states, reputation balance, and aggregate rank. The endpoints never return another user's name or balance; the rank query only counts how many ranked contributors are ahead. Guests see catalogue thumbnails, never full media.
7. Rating values require `[bot] guest_reputation = true`. With scoring off, guests can still see their submissions and states but not points or rank.

The mobile app uses a short-lived bearer session and media ticket instead of cookies, so it also works in Telegram Web iframes. Publishing still goes through the same queue, lease and job worker.

## Access

Admins from `[access] admins` or the database get the admin app. Listed guests and public-access users land on **Browse** and can switch to their own submissions, rating and anonymous rank; other users see their Telegram ID so you can add it.

## Browse channels

**Browse** is the first tab a guest sees. It is a catalogue of what the bot already delivered to the channels it manages, so no configuration and no `[access]` change is needed: every channel from the **Channels** page appears in the picker, and guests who are not members of a private channel simply cannot open its posts in Telegram.

Pick a channel, then search by artist, title or tag, select tags to match **all** of them, and filter by the date the post appeared in the channel (UTC). Each album appears once, with its thumbnail, the archive's title and artist, and **Open in Telegram** linking to the original message. Tag suggestions come from the tags of the channel's published posts.

The catalogue lists confirmed bot deliveries: successful sends with a recorded destination and message ID, up to 2,000 of the newest per query. It does not backfill Telegram history posted by hand, and it cannot detect a message deleted in Telegram — if a post should no longer appear, reject or remove its archive entry. Thumbnails come from the archive; full-size files stay admin-only.

Sensitive posts are hidden from guests unless `[access] allow_nsfw_browse = true` — the same rule as `/ls` in the bot. The tab says so while it applies. Admins see every delivered post.

## Editing a post

Use **Save changes** in **Details** to update the post and its manual tags. **Captions** refreshes on the same page using the saved details and tags.

The artwork strip is a viewer. Gallery fixes such as **Fit video to Telegram** and **Undo compression** stay in the desktop post gallery, where the corner menu also shows when a video exceeds the upload limit.

## Notes

Reopening the app generates fresh `initData`; rotating the UI token invalidates outstanding app sessions and tickets. Sessions and tickets are stateless and last up to 12 hours, so removing an admin takes effect for new sign-ins immediately but an already-issued session can remain valid until it expires.

The app document allows `https://telegram.org` for the SDK and Telegram iframes in `frame-ancestors`; the admin document keeps `frame-ancestors 'none'` and `X-Frame-Options: DENY`. If a reverse proxy adds its own CSP, preserve the Telegram allowances for `/app`.
