# nujijushi

[![ci](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml/badge.svg)](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml)

nujijushi is a local artwork archive that publishes curated posts to Telegram channels on a schedule. It runs as a single Rust binary with a CLI, a web admin UI, and a Telegram bot.

- **Import** artwork from sites like Pixiv, X, and Danbooru via `gallery-dl`, from local folders, or from Telegram posts.
- **Curate** a searchable SQLite archive with tags, ratings, thumbnails, and deduplicated media files.
- **Publish** albums with captions built from artist and source metadata, per-channel schedules, and NSFW rules.
- **Mirror** the archive to a local folder, WebDAV server, or private Telegram channel.

## Install

Download and extract the binary for your Linux or macOS architecture from [GitHub Releases](https://github.com/ZZU1U/nujijushi/releases), then put it on your `PATH`.

For a Linux server, use Docker Compose with an image from GitHub Container Registry. [Docker deployment and backups](docs/docker.md)

To install from a checkout with Rust 1.95 and Node.js 24 LTS:

```bash
npm ci --prefix webui
npm run build --prefix webui
NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked
```

Install `gallery-dl` for gallery-site imports and `ffmpeg` if you want video thumbnails. Importing a folder of images only needs nujijushi.

Set `auto_fit_telegram = true` under `[import]` to create a Telegram-safe JPEG
derivative automatically when an imported still image exceeds the photo upload
limits. The original stays in the archive for undo and full backups.

To try native Pixiv artwork imports and creator watches, set this in `config.toml`:

```toml
[import]
pixiv_backend = "native"
```

For signed-in Pixiv access, export a Netscape-format `cookies/pixiv.txt` containing `PHPSESSID`. Ugoira and other Pixiv URL types use gallery-dl. Set `pixiv_backend = "gallery-dl"` to switch back.

To try native imports for individual X posts, set this under your existing `[import]` section:

```toml
twitter_backend = "native"
```

Export your signed-in x.com cookies in Netscape format to `cookies/twitter.txt`, including `auth_token` and `ct0`. Guest imports and profile watches use gallery-dl. [X import setup](docs/operations.md#native-x)

To import individual FANBOX posts without gallery-dl, set this under the same section:

```toml
fanbox_backend = "native"
```

Native FANBOX needs `curl` on `PATH` and reads `cookies/fanbox.txt` (`FANBOXSESSID`) for supporter posts. FANBOX blocks gallery-dl's HTTP client when a session cookie is attached, and it binds a session to the IP and browser that created it — if the host is blocked, log in through the proxy exit and set `fanbox_user_agent` to that browser's user agent. Creator watches keep using gallery-dl. [FANBOX import setup](docs/operations.md#native-fanbox)

Individual RedNote and Xiaohongshu note links, including app share links, import natively. Use `cookies/rednote.txt` for notes that require a signed-in account. [RedNote import setup](docs/operations.md#rednote)

A Rust-only source build works with `cargo install --path . --locked`.
If the Vite bundle is absent, the admin pages return build instructions and
the CLI, bot, webhook, metrics, and job worker remain available.

## Development commands

The checkout includes a [`justfile`](justfile) for the common local tasks. Run
`just` to list everything.

```bash
just check          # build the UI, then fmt, clippy, and cargo tests
just e2e            # build the binary and run the Playwright suite
just serve          # serve the UI and background jobs
just run            # schedules, web UI, and bot
just zigbuild       # Linux x86_64 release via cargo-zigbuild
```

`just zigbuild` defaults to `x86_64-unknown-linux-gnu` and writes
`target/x86_64-unknown-linux-gnu/release/nujijushi`. Install the cross
toolchain once with `just zigbuild-setup` (or `rustup target add
x86_64-unknown-linux-gnu` and `cargo install cargo-zigbuild`).

Release binaries embed the frontend and run with the usual `nujijushi run` or `nujijushi serve` command. Stop older processes and back up your archive before upgrading a database used by an older binary.

To serve nujijushi at a URL like `https://example.com/archive/`, set this in `config.toml` and forward the full path through your reverse proxy. [Reverse proxy setup](docs/operations.md#serve-under-a-url-prefix)

```toml
[web]
base_path = "/archive"
secure_cookies = true   # the proxy terminates TLS
```

## Mobile web app and Telegram Mini App

The bundled frontend also has a phone-first app at `/app`. Admins get the same
archive tools as the desktop UI, so imports, review, queues and publishing keep
working the same way. Guests who submit through the bot get their own
submissions, rating and rank instead.

* Open `https://your-host/app` (or `https://your-host/archive/app` with
  `[web] base_path`) in a browser and sign in with the UI token.
* To use it inside Telegram, serve it over HTTPS and set the app URL as the
  bot's menu button in @BotFather (Bot Settings → Menu Button). No extra
  configuration is needed.
* In Telegram the app validates `initData` with `[telegram] bot_token`. Admins
  from `[access] admins` or the database get the admin app. Listed guests and
  public-access users get a private page with their own submissions, rating and
  anonymous rank; other users see their Telegram ID so you can add it.
* The guest rating page needs `[bot] guest_reputation = true` to show points.
  Without it, guests still see their submissions and review states. Rank is an
  aggregate only: the API never returns another user's name or balance.
* The mobile app uses a short-lived bearer session and media ticket instead of
  cookies, so it also works in Telegram Web iframes. Publishing still goes
  through the same queue, lease and job worker.

## Quick start

For guided web setup, run `nujijushi init`, then `nujijushi run` and open the [admin UI](http://127.0.0.1:8788/). The dashboard walks you through configuring Telegram, importing artwork, and holding the first post for preview. Confirm the preview when you are ready to let the scheduler publish it.

1. **Initialize your archive.**

   ```bash
   nujijushi init
   ```

   Save the admin UI token printed by `init`. The default data directory is `~/.nujijushi`. Set `NUJIJUSHI_HOME` before starting if you want to use another directory.

2. **Connect a Telegram channel.** Create a bot with @BotFather and set `[telegram] bot_token` in the generated `config.toml`, or set the `TG_BOT_TOKEN` environment variable. Give the bot permission to post as an administrator of the target channel.

   ```bash
   nujijushi channel add art @yourchannel --interval 180 --nsfw spoil
   ```

   Use its numeric `-100…` ID for a private channel. If you plan to manage the archive from Telegram, add your user ID to `[access] admins`. You can find it with `/whoami` in a private chat with the bot once it’s running.

3. **Import, review, and queue artwork.**

   ```bash
   nujijushi import ./artwork
   nujijushi ls --state approved
   nujijushi show 1 --channel art
   nujijushi queue add 1 --channel art
   ```

   Replace `./artwork` with your folder or a supported artwork URL, and `1` with the post ID from `ls`.

4. **Preview the queue and inspect a dry run.**

   ```bash
   nujijushi preview art
   nujijushi push --channel art --dry-run
   ```

5. **Start scheduled publishing.**

   ```bash
   nujijushi run
   ```

   Open the [admin UI](http://127.0.0.1:8788/) with the token from step 1. Use `nujijushi serve` when you want the UI and its background jobs without scheduled sends.

   To publish a whole queue on demand, use **Flush queue** on the channel’s queue page or `nujijushi flush --channel <alias>`. See the [flush workflow](docs/usage.md#flush-a-channel-queue).

   Set `[bot] queue_alerts = true` to DM the Telegram users in `[access] admins` about empty queues and unconfirmed sends. Each recipient must start a private chat with the bot first.
   Set `[bot] guest_reputation = true` to score guest suggestions and show their balance in `/whoami`.

## Optional artwork tag suggestions

Set up [FoidFinder](contrib/foidfinder/README.md) on the machine running `nujijushi`. Haruka can run on CPU through ONNX Runtime. Add this section to `config.toml` and restart `nujijushi`.

```toml
[tag_suggestions]
enabled = true
tagger_port = 8790
online_fallback = false
```

Open a post and choose **Suggest tags**. Review the character and franchise suggestions, then save or discard each one. FoidFinder runs locally and supplies both character and series tags. The review fills to three characters when enough eligible guesses are available and labels guesses below the model's threshold **Low confidence**.

The optional online fallback checks local mappings and the cache, then queries Danbooru using the names or known IDs of up to three unresolved strong character matches. It verifies a single franchise from the character wiki's introduction. Images stay on the machine. Successful matches can be reused offline, and definitive misses are cached for seven days.

## Documentation

Use `nujijushi gc --sent` to preview reclaimable storage from sent posts. Add `--yes` to apply the cleanup. See the [storage cleanup guide](docs/usage.md#storage-cleanup).

| Guide | Covers |
|---|---|
| [Usage reference](docs/usage.md) | CLI commands, channel discovery, scheduling, NSFW policy, captions, and the admin UI |
| [Operations guide](docs/operations.md) | Configuration, cookies, bot commands and roles, webhooks, proxies, mirrors, and troubleshooting |
| [Example config](config.example.toml) · [Environment overrides](.env.example) | Settings, defaults, and environment variable names |
| [Browser extension](extension/README.md) | Clip artwork URLs for batch import |
| [Architecture](codebase.md) · [Contributing](AGENTS.md) | Request flows, invariants, and development checks |

For setup problems, start with `nujijushi doctor`. Use `nujijushi doctor --offline` to check local configuration and dependencies.

Archive and republish artwork you have the right to share.

## Acknowledgments

- Thanks to mikf and the gallery-dl contributors. Their work powers nujijushi’s imports from online galleries and artwork feeds. [gallery-dl](https://codeberg.org/mikf/gallery-dl) · [Supported sites](https://gdl-org.github.io/docs/supportedsites.html)
- Thanks to AlpinDale for creating FoidFinder, which powers the optional artwork tag suggestions. [FoidFinder](https://github.com/AlpinDale/foidfinder) · [AlpinDale](https://github.com/AlpinDale)
- Thanks to the Nazurin project for inspiring nujijushi. [Nazurin](https://github.com/y-young/nazurin)
