# Patreon

nujijushi imports individual Patreon posts and checks creator watches through its native Patreon client first. When the native client cannot read a post or a feed — a transport failure, an unexpected page shape, or media it does not download — the same import automatically continues with gallery-dl. There is no backend switch to set. A creator page imported directly is a bulk download through gallery-dl; use a watch to follow a creator. Existing gallery-dl installs keep working; the container image includes gallery-dl and the native client.

A post the session is explicitly denied and a Patreon rate limit are reported as errors instead of being retried through gallery-dl. The fallback is for a client that cannot serve the target, not for one that was told "no".

Public posts work without an account. For posts your signed-in account can view, export the browser session in Netscape format to `cookies/patreon.txt` with an unexpired `session_id` for `.patreon.com`. The native client and the gallery-dl fallback read the same file. Treat it as a secret: it grants your account's access.

## Import

Paste an individual post URL (the braces stand for the numbers in the real link, so no example here can lead anywhere):

```text
https://www.patreon.com/posts/{numeric_post_id}
https://www.patreon.com/posts/{slug}-{numeric_post_id}
https://www.patreon.com/cw/{creator}/posts/{slug}-{numeric_post_id}
```

The bare numeric id is the archive identity, and the stored post URL is always the canonical `https://www.patreon.com/posts/{numeric_post_id}`. A standard `/posts/` link can redirect to the creator-scoped `/cw/{creator}/posts/{slug}-{numeric_post_id}` form (and older creator nesting still appears); all of these forms import the same post. Only still images and videos are archived. Other attachments (PDF, PSD, audio and similar) are skipped, matching the publishing surface.

The creator's campaign summary (or about text) in the post bootstrap feeds [text tag extraction](../using/tags.md#text-tags-from-posts-and-artists), along with the post title and description.

A creator page URL imports the creator's posts through gallery-dl. A watch is the better tool for following a creator:

```text
https://www.patreon.com/c/{creator}
```

The native client keeps the shared `[proxy]` and `[import] timeout_secs` settings. `nujijushi doctor --offline` reports whether `cookies/patreon.txt` is readable and how old it is.

## Watch

Use a creator page, or a page URL the native client can resolve to the same campaign:

```text
https://www.patreon.com/c/{creator}
https://www.patreon.com/{creator}
https://www.patreon.com/user?u={numeric_user_id}
https://www.patreon.com/id:{numeric_campaign_id}
```

The first check uses the configured first-check limit; later checks start at the saved publication-time checkpoint. Discovery is native-first. If the native client cannot serve the feed, the check falls back to gallery-dl. Only posts with an image or video become pending items. Posts the watched session may not view are not imported.

## Ratings

Patreon does not publish a per-post rating. The importer uses the campaign's adult flag: an explicit NSFW campaign is **Explicit**, and an explicit non-NSFW campaign keeps the tag heuristics (tags with explicit signals still raise the post). When there is no usable campaign safety information at all, the post defaults to **Questionable** rather than **SFW**. Review the rating before sending a post to a channel that rejects NSFW content; an operator can override it on the post page.

The rating is source metadata. Whether a post may be published is still decided by the channel's [NSFW policy](../using/nsfw.md) and your review — native Patreon imports do not add a second publication path.

## Access

Import only posts you are entitled to view, and keep the session file private. The importer reads what your session can already open; it does not bypass Patreon paywalls, entitlements, or account restrictions. A post the session may not view is reported instead of being archived. Review supporter-only media before queueing or publishing it, and before making it visible to guests in the app; importing it does not change who is allowed to see it.

## Troubleshooting

- `This Patreon post is not available to this session; check cookies/patreon.txt`: the post is supporter-only, the file is missing or expired, or the session was exported for the wrong account.
- `Patreon rate limit exceeded; try again later`: Patreon throttled the requests. Wait and retry; the watch keeps its checkpoint.
- `The configured Patreon session cannot access this post`: the fallback found metadata for a post the session cannot view. Refresh `cookies/patreon.txt` and retry.
- `gallery-dl produced no media`: the fallback found no downloadable image or video. Confirm gallery-dl is installed and the post is still public to the session.
