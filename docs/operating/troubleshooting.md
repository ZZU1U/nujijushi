# Troubleshooting

## First sign-in and import

| Problem | Try this |
| --- | --- |
| `command not found: nujijushi` | Open the [folder with the extracted program](../getting-started/installation.md#binary) and use `./nujijushi` instead of `nujijushi`. |
| The browser can't connect | Keep `serve` running. On a server, check the [port and SSH tunnel](docker.md#start-and-check-the-ui) first. Don't expose port 8788 to the internet. |
| My token doesn't work | Use the `ui token`, not the Telegram bot token. Check `[web] token` privately in the correct archive's `config.toml` or check whether `NUJIJUSHI_UI_TOKEN` overrides it. Don't post these values or rerun `init --force`. |
| The dashboard says nothing is publishing | This is expected with `serve`. You can still [import and organize artwork](../getting-started/quickstart.md#import-a-folder). |
| My folder isn't found | Use the full path **on the machine running nujijushi**. In Docker, use the path inside the container. Check that the app can read the folder and that it contains images or videos. |

## Tools, sites and publishing

| symptom | cause / fix |
|---|---|
| `nujijushi doctor` reports a missing tool | install `gallery-dl`, `ffmpeg` (including `ffprobe` for video fitting), or `curl` on the `PATH` the service uses; `--offline` skips the Telegram checks |
| `gallery-dl produced no media` | wrong URL form, `Cloudflare challenge`, or login required → add `cookies/<site>.txt` and retry |
| a watch or import stops with `Not enough local storage` | the archive volume is nearly full. Free space (or configure a mirror sink and retention), then use **Check now** on the watch or re-run the import: finished posts are kept and the rest stay pending. `nujijushi doctor` warns below 1 GiB free and fails below 128 MiB. |
| a Pixiv animation imports no media or fails conversion | Pixiv Ugoira needs a frame-to-video conversion. Upgrade nujijushi and ensure the configured FFmpeg supports `libx264`, then retry. [Pixiv animations](../importing/pixiv.md#animated-artwork-ugoira) |
| `This Pawchive post has no downloadable image or video` | only an archive with no image/video entries, an audio attachment, or an expired preview-only link was available. Re-import from post detail while the temporary link is fresh. [Pawchive](../importing/pawchive.md) |
| `Pawchive refused the request` or Pawchive timeouts | check `[proxy]` and retry; if the native client keeps failing, set `pawchive_backend = "gallery-dl"` and upgrade gallery-dl to 1.32.16 or newer |
| Pawchive import or watch says the URL is unsupported with `pawchive_backend = "gallery-dl"` | the installed gallery-dl is older than 1.32.16 and has no Pawchive extractor; upgrade it, or switch back to native |
| `Skipping post … 403 Forbidden` (`api.fanbox.cc`) | FANBOX blocks gallery-dl's HTTP client when a session is attached (use `fanbox_backend = "native"`), and its API pins a session to the IP that created it: create the session through the import host's exit (an SSH SOCKS tunnel or a sticky proxy). [FANBOX](../importing/fanbox.md) |
| `This Patreon post is not available to this session; check cookies/patreon.txt` | the post is supporter-only, the file is missing or expired, or it was exported for another account. Export an unexpired `session_id` for `.patreon.com`. [Patreon](../importing/patreon.md) |
| `Patreon rate limit exceeded; try again later` | Patreon throttled the requests; wait and retry. The watch keeps its checkpoint, so nothing is lost. |
| `The configured Patreon session cannot access this post` | the gallery-dl fallback found metadata for a post the session may not view. Refresh `cookies/patreon.txt` and retry. |
| `[danbooru][error] ChallengeError` | Cloudflare challenged the request. Try a fresh cookie export for the site |
| `not enough rights to send photos` | bot is not an admin with "post messages" in that channel |
| `chat not found` | wrong id; use the numeric `-100…` id for private channels |
| a video exceeds the upload limit | choose **Fit video to Telegram** to create a smaller publishing copy, or configure a [local Bot API server](local-bot-api.md) to send the original. Raising `max_upload_bytes` alone does not bypass the cloud limit. [Telegram limits](../using/telegram-limits.md) |
| `curl: tlsv1 unrecognized name` when testing your own domain | a local proxy (Clash/sing-box TUN, fake-IP) is intercepting it: the handshake never reaches your server. Test from the VPS, or add `DOMAIN-SUFFIX,<your-domain>,DIRECT` + a `fake-ip-filter` entry and reload the profile |
| an older X import shows the wrong artist name or handle | re-import the URL with `nujijushi import <url>` to refresh the stored author fields. The importer handles both gallery-dl user metadata formats and can recover the handle from the post URL |
| bot refuses `/publish` | publishing from Telegram is admin-only *and* opt-in: your effective role must be admin and `[access] allow_publish` must be `true`. `/whoami` shows the id and the role the bot actually uses; `nujijushi doctor` prints the effective switches and the config file it read |
| a user listing shows `admin` and `db: guest` | `[access] admins` sets the effective role to admin even when the database row says guest. Config edits take effect on restart. `/grant <id> admin` takes effect immediately. [Telegram bot](bot.md) |
| a post the platform flagged sensitive is stored as `sfw` | re-import to refresh the source rating, including nested and per-media sensitivity flags. To set a manual override, run `nujijushi nsfw <id> yes` or use the NSFW action in the web grid |
| `webhook registered` but the bot never answers | registration only stores the URL — Telegram only fails *later*, when it POSTs. `nujijushi doctor` prints a `webhook delivery` line with Telegram's last error (e.g. `Wrong response from the webhook: 502 Bad Gateway`); no error but still silence means nothing reaches nginx. Also: commands only work in a **private chat** with the bot, channel posts are ignored by design. [Webhooks](webhook.md) |
| webhook cannot work at all | the host must accept inbound HTTPS from Telegram. If you are behind CGNAT, cannot port-forward, or your ISP blocks 80/88/443/8443, use `[bot] mode = "polling"` (the default): outbound only, works anywhere, and the next `nujijushi run` deletes the stale webhook |
| a full queue never drains | the dashboard banner says whether the scheduler is alive. `serve` does not schedule — run `nujijushi run`. If it *is* running, the channel's own state (paused, outside active hours, daily cap, `next_due_at`) is on the dashboard and in `nujijushi channel ls` |
| channel paused itself | 3 consecutive send failures — fix the cause, then `nujijushi channel resume` |
| unconfirmed send after a crash | check the channel, then resolve it in the dashboard. [Scheduling](../using/scheduling.md) |
| import jobs never start | the worker runs inside `nujijushi run`/`serve`; check **jobs** in the UI and the process log |
