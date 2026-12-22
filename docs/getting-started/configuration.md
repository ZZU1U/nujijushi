# Configuration

`nujijushi init` creates `config.toml` in `~/.nujijushi`. Set `NUJIJUSHI_HOME` to use a different directory. `init` writes the file with mode `0600`. The [example config](https://github.com/ZZU1U/nujijushi/blob/main/config.example.toml) lists the core settings with their defaults.

You can override the data directory, database URL, Telegram and web settings, gallery-dl path, and proxy settings with environment variables. See [`.env.example`](https://github.com/ZZU1U/nujijushi/blob/main/.env.example) for the full list of overrides.

## Edit settings in the admin UI

The owner session can open **Settings → Configuration** in the [desktop admin](../using/admin-ui.md#settings) to edit `config.toml` without a text editor. Every supported option is shown under its section with a label, help text and default, including options added in newer releases that your existing file does not contain yet. Saving validates the changed values first, preserves comments and unknown keys in the file, and writes it with mode `0600`; a stale page is rejected if the file changed on disk in the meantime.

Saved changes apply after restarting nujijushi. Environment variables take precedence over file values, and the editor marks the fields they override. Secret fields (tokens, passwords and credential-bearing URLs) are write-only: saved values are never returned to the browser; leave a field blank to keep the stored value or use **Clear the saved value**. Named admins do not see the configuration editor, even with the `settings` permission; that permission only saves the default queue channel. The editor is not available in the phone-first app.

## Data layout

```
$NUJIJUSHI_HOME/
├── config.toml           # 0600
├── nujijushi.sqlite3     # archive metadata and operational state (SQLite WAL)
├── blobs/aa/<hash>.ext   # content-addressed originals and derivatives
├── thumbs/aa/<hash>.webp
├── cookies/             # site cookies in Netscape format
├── staging/             # transient imports and worker lock files
└── export/              # backups
```

By default the archive database lives here. `nujijushi export` takes a consistent SQLite snapshot without stopping the service. If you configure a custom SQLite path or a [PostgreSQL or MySQL backend](../operating/database.md), back up the database separately when copying this directory.

## Serve under a URL prefix

Set `base_path = "/archive"` under your existing `[web]` section, or set `NUJIJUSHI_WEB_BASE_PATH=/archive`, then restart nujijushi. Use an empty value in the file or `/` to serve at the root. Nested prefixes such as `/tools/archive` work too. Configure the reverse proxy to forward paths and query strings with the prefix intact. For nginx, use `proxy_pass` with a bare upstream address.

```nginx
location = /archive {
    proxy_pass http://127.0.0.1:8788;
}
location /archive/ {
    proxy_pass http://127.0.0.1:8788;
}
```

Open `https://example.com/archive/`. API requests use `/archive/api/v1/…`, metrics are at `/archive/metrics`, and the local Telegram webhook is at `/archive/tg/webhook`. With `[bot] webhook_url = "https://example.com"`, nujijushi registers `https://example.com/archive/tg/webhook`. You can also provide a public base URL with a path or the full public webhook URL. Paths carried inside admin JSON and form data, such as an action's `location` and a login form's `next`, are relative to the application root.

If the proxy terminates TLS, set `secure_cookies = true` under `[web]`. The [webhook guide](../operating/webhook.md) has complete Caddy and nginx examples.

## Artist gallery links

To link artist names in [captions](../using/captions.md#artist-links) to their published
work in the same channel, first register the [mobile app](../using/mobile-app.md)
with @BotFather as your bot's Main Mini App or a named Mini App. A menu button
alone doesn't create a Mini App link. Add the Telegram link under `[telegram]`
in `config.toml` and restart nujijushi:

```toml
artist_gallery_url = "https://t.me/{bot_username}"
```

Keep `{bot_username}` as written: nujijushi asks the Bot API (`getMe`) which bot
the configured token belongs to and fills in its real username, so there is no
second copy of the bot's identity to maintain. For a named Mini App append its
short name, for example `https://t.me/{bot_username}/art`; replace only the short
name. A concrete link such as `https://t.me/my_archive_bot` is also accepted: it
needs no Bot API lookup and works in offline previews. Omit the `@`, and don't
include credentials, a port, a query or a fragment. nujijushi adds
`?startapp=artist_{channel_id}_{author_id}` using the
archive's channel ID and the original source account ID. Signed-in admins and
guests open [Browse](../using/mobile-app.md#browse-channels) with the channel and
artist selected. The link grants no extra access.

This setting is off by default. The username is cached for the life of the
process; if the lookup fails, captions stay plain text and the next render
retries. An artist's selected main source takes precedence. `nujijushi doctor`
reports the resolved link, then preview a queued post with an identified artist
before publishing.

## Saved posts

An import creates a saved post from the source by default. Set `create_saved_post = false` under `[import]` to archive source metadata and media without creating or updating a saved post. This applies to the CLI, WebUI, bot, and watches. Import-and-queue is unavailable while it is off, but saved posts already in the queue still publish normally. New guest imports in this mode do not enter saved-post review or earn suggestion points.

Archived source records are available through the [Admin API](../using/admin-api.md) and, for identified artists, from **Source archive** in the [admin UI](../using/admin-ui.md#posts-grid). An artist found only in archive-only imports can still be [linked to another archived account](../using/admin-ui.md#link-artist-accounts). Source records are not listed in the main Posts grid. Independently archived media stays local: mirrors and share exports still work on saved posts only, and deleting a saved post does not remove an independent snapshot. There is no source-delete command or automatic retention policy for these snapshots, so allow for local disk growth. For SQLite, `nujijushi export --with-media` backs up the sources and their files. With PostgreSQL or MySQL, follow the [server database backup instructions](../operating/database.md#what-changes-with-a-server-backend). Turning saved-post creation back on does not convert old sources in bulk; import a target again to create its saved post.

## Settings that are not in one place

Most keys are documented in the example config. A few appear where they belong:

- cookies and native backends: [Importing](../importing/cookies.md)
- `[telegram] api_url` (a self-hosted Bot API server): [Local Bot API](../operating/local-bot-api.md)
- `[web] token` (owner token) and scoped [named admins](../operating/access.md): [Admin access](../operating/access.md)
- `[proxy]`: [Outbound proxy](../operating/proxy.md)
- `[storage]`: [Storage mirrors](../operating/storage.md)
- `[rating_suggestions]`: optional local [rating suggestions](../using/rating-suggestions.md) detector (off by default, loopback port 8791)
- `[embeddings]`: optional local [semantic search](../using/semantic-search.md) embedder (off by default, loopback port 8792)
- `[bot]`, `[access]`, and roles: [Telegram bot](../operating/bot.md)
- `[import] max_concurrent`, `auto_fit_telegram`, and public Telegram fallback: [Admin UI](../using/admin-ui.md) and [Telegram limits](../using/telegram-limits.md)
