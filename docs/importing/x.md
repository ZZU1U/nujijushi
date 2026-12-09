# X

Set `twitter_backend = "native"` under `[import]` and restart nujijushi to try native signed-in imports of individual X posts. The backend downloads original photos and the highest-bitrate direct MP4 variants, including GIFs, in post order.

Export cookies from a signed-in session on `x.com` in Netscape format. Save the file as `cookies/twitter.txt` or `cookies/x.com.txt`, with unexpired `auth_token` and `ct0`. The importer checks `twitter.txt` first. Run `nujijushi doctor --offline` to check the selected backend and local cookie readiness.

With no cookie file, individual imports use gallery-dl. Profile watches continue to use gallery-dl. Streaming-only, quote-only, and repost-only media fall back to gallery-dl with the same cookie file. If a native import reports a session error, verify the post is visible to that account on X and refresh the export. Set `twitter_backend = "gallery-dl"` to restore the default route.

Import an artist's `https://x.com/{artist}` profile to include their own artwork and reposts, or `https://x.com/{artist}/reposts` for reposts only. Use a gallery-dl release that recognizes X's reposts timeline, such as 1.32.21 (bundled in the Docker image). Reposted artwork is saved under the original post ID and credited to the original author, not the account that shared it.

[Watched sources](watches.md) also check both timelines. An older work shared in a new repost is picked up as new activity. If the original post is already archived, the watch skips it.
