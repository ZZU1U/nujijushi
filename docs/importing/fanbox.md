# FANBOX

Set `fanbox_backend = "native"` under `[import]` and restart nujijushi to import individual FANBOX posts without gallery-dl.

FANBOX's Cloudflare edge rejects the HTTP clients that gallery-dl and the shared Rust client use as soon as a `FANBOXSESSID` cookie is attached: `api.fanbox.cc/post.info` answers `403 Forbidden` even with a fresh, valid session. The native backend parses that endpoint and downloads the media through the system `curl`, whose fingerprint is accepted. `curl` must be on `PATH` (`apt install curl`); the container image includes it.

Export your signed-in session in Netscape format to `cookies/fanbox.txt`, including an unexpired `FANBOXSESSID` for `fanbox.cc`. Public posts import without the file.

> [!WARNING]
> FANBOX's API pins a `FANBOXSESSID` to the address that created it. The same cookie a browser keeps working with after a VPN switch returns `403 Forbidden` from `api.fanbox.cc` on another IP, as [fanbox-bot reports](https://github.com/cromachina/fanbox-bot#fanbox-api-restriction). Create the session through the address the import will use (a browser tunnelled over SSH to the VPS, or a sticky residential proxy), export it from there, and keep that exit stable.

The native backend handles individual post URLs such as `https://www.fanbox.cc/@{creator}/posts/{post_id}` and `https://{creator}.fanbox.cc/posts/{post_id}` (the braces stand for the real account and post), including supporter-only media. Embedded videos and links (YouTube, SoundCloud, ...) are skipped, matching the watch importer. Creator watch scans and other FANBOX URLs still use gallery-dl. Set `fanbox_backend = "gallery-dl"` to restore the old route.

Native imports also make a best-effort request to the public creator profile endpoint to read the creator's description for [text tag extraction](../using/tags.md#text-tags-from-posts-and-artists). If that lookup is unavailable, the post still imports normally and only its title and description feed the extractor.
