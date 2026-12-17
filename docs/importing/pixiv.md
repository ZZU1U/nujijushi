# Pixiv

Set `pixiv_backend = "native"` under `[import]` and restart nujijushi to use the Rust backend for individual illustrations, manga, animations, and creator watches. It downloads the original artwork and uses `[import] timeout_secs` and the shared proxy settings.

The backend uses guest access when `cookies/pixiv.txt` is absent. For restricted works, export your signed-in Pixiv session in Netscape format to that path and include an unexpired `PHPSESSID` cookie. Run `nujijushi doctor --offline` to check that the file can be read. To verify access, compare both backends on a public artwork, a signed-in restricted artwork, and a creator watch. Check page order, ratings, and post IDs.

The first native watch check fetches publication times for the creator's visible works. A new watch queues its configured initial batch, and an existing watch starts at its saved checkpoint. Later checks fetch the creator's artwork IDs and look up publication times only for IDs the watch has never seen. This includes older works that become visible after a session change. After two successful checks omit a pending work, the job reports it as deferred until the ID reappears. Archived copies are kept when works disappear from the profile.

Other Pixiv URL types use gallery-dl. Set `pixiv_backend = "gallery-dl"` to switch existing imports and watches back to gallery-dl.

## AI-generated artwork

Pixiv reports some works as AI-generated in its own artwork metadata. The native backend reads `aiType` and gallery-dl metadata carries `illust_ai_type`; the explicit value `2` marks the post. Titles, descriptions and source tags are also read by [text tag extraction](../using/tags.md#text-tags-from-posts-and-artists), so an explicit label such as `AI-generated`, `aiart`, `AI生成`, `AIイラスト` or `made with Midjourney` also adds the `ai_generated` tag; a bare `AI` in ordinary text or an artist name does not. Explicit source tags still import as usual. Existing imports are backfilled from stored explicit Pixiv flags and stored text/metadata, and a post whose tag you removed is left without it.

Telegram captions disclose it at the front, outside the channel template: **AI-generated** #ai_generated. The disclosure is not counted against the channel's `max_tags`, it still appears when tags are turned off or a custom template omits them, and it survives caption truncation. Posts without the tag render as before.

## Animated artwork (Ugoira)

Pixiv serves Ugoira as a ZIP of frames and frame timings, not as a GIF or video. Both backends convert it into one playable H.264 MP4 for the archive. This also applies to posts imported by a creator watch. Original still artwork is unchanged.

Conversion needs FFmpeg with `libx264`. The importer uses `[import] ffmpeg`; check the executable with `nujijushi doctor --offline`. If gallery-dl asks for a Pixiv refresh token, run `gallery-dl oauth:pixiv` as the account that runs nujijushi. A browser cookie is not a substitute for that token. The native backend can fetch public animations without either credential.

If an earlier import reported **no media**, retry the post after upgrading; for a watched post, use **Check now** to retry the pending item.
