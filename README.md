# nujijushi

**A private artwork archive and Telegram publishing queue that you run on your own computer or server.** Save images and videos from the web or a folder, organize them by artist and tag, and schedule selected posts to your Telegram channels. Your files stay on your disk even if the original link stops working.

[**See the app**](https://zx.ugo.si/nuji/#screenshots) · [Telegram publishing](https://zx.ugo.si/nuji/#publishing) · [Download](https://github.com/ZZU1U/nujijushi/releases) · [User guide](https://zzu1u.github.io/nujijushi/) · [Install with an agent](docs/getting-started/agent-setup.md) · [WTFPL v2](LICENSE)

[![A saved illustration in nujijushi, with its source, artist, notes and Telegram queue controls](site/screenshots/post.png)](https://zx.ugo.si/nuji/#screenshots)

[Posts grid](site/screenshots/posts.png) · [Artist archive](site/screenshots/artist.png) · [Channel settings](site/screenshots/channel.png) · [Dashboard](site/screenshots/dashboard.png)

## Install

| Where do you want to keep your collection? | Start here |
| --- | --- |
| My Linux computer or Mac | [Pick the right download](docs/getting-started/installation.md#binary), then follow the quick start below. |
| A Linux server | [Docker Compose and private access over SSH](docs/operating/docker.md) · [Container images](https://github.com/ZZU1U/nujijushi/pkgs/container/nujijushi) |
| A server, with help from an AI assistant | [Copy the setup prompt](docs/getting-started/agent-setup.md) · [Plain-text guide index](site/llms.txt) |
| I already have an archive | [Back up before upgrading](docs/using/admin-ui.md) or [move a Docker installation](docs/operating/docker.md#back-up-and-move-the-archive). |

## Quick start

For a **new local archive**, open a private terminal in the folder containing the extracted program. Run these commands one at a time:

```sh
./nujijushi init
./nujijushi serve
```

1. Save the `ui token` from `init` like a password. Don't paste it into chat.
2. Leave `serve` running and sign in at **[127.0.0.1:8788](http://127.0.0.1:8788/)** to open the dashboard.
3. Open **Import** and paste the full path to a small folder of images. Leave **After import → Do not queue** selected and click **Start import**. Check **Jobs**, then open **Posts** to see your artwork.

That's a working private archive. No bot, extra tools or database setup needed. Press `Ctrl+C` to stop the app; next time, run only `./nujijushi serve`. Your [archive folder](docs/getting-started/configuration.md#data-layout) defaults to `~/.nujijushi`.

**Ready to publish?** Follow the [first Telegram preview](docs/getting-started/quickstart.md#publish-to-telegram). `serve` runs the web interface and background jobs. `run` also starts the scheduler and normally the bot. Don't start both for the same archive.

## What you can do

- **Collect.** Import from Pixiv, FANBOX, Patreon, X, RedNote, Pawchive, Telegram and [other sources](docs/importing/cookies.md). [Clip links in your browser](extension/README.md) or [watch an artist](docs/importing/watches.md) for new work.
- **Organize.** [Link artist accounts](docs/using/admin-ui.md#link-artist-accounts), search by tags or [local semantic search](docs/using/semantic-search.md), review duplicates, and optionally use [tag suggestions](docs/using/tag-suggestions.md), [rating suggestions](docs/using/rating-suggestions.md) or the [approval-likelihood meter](docs/using/admin-ui.md#editing-a-post). Identical files share one copy.
- **Publish.** Choose posts, preview [captions](docs/using/captions.md) with credit and source links, and set each channel's [schedule](docs/using/scheduling.md), [balanced queue and auto cover](docs/using/scheduling.md), and [content rules](docs/using/nsfw.md).
- **Delegate.** Keep the owner token private or create [named admins with scoped permissions](docs/operating/access.md) for the desktop UI and JSON API.
- **Keep a second copy.** [Mirror files](docs/operating/storage.md) to a directory, WebDAV, S3-compatible storage or a private Telegram channel. Back up your settings and database separately.

## Documentation

The [web interface](docs/using/admin-ui.md), [mobile app](docs/using/mobile-app.md), [Telegram bot](docs/operating/bot.md), [command line](docs/using/commands.md) and [JSON API](docs/using/admin-api.md) all work with the same archive. The default [database](docs/operating/database.md) is SQLite; PostgreSQL and MySQL are also supported.

- [Guide index](docs/SUMMARY.md) · [Example settings](config.example.toml) · [Environment variables](.env.example)
- [Rating suggestions](docs/using/rating-suggestions.md) · [Semantic search](docs/using/semantic-search.md) · [Admin access](docs/operating/access.md)
- [Troubleshooting](docs/operating/troubleshooting.md) — run `nujijushi doctor --offline` to check a configured installation without contacting Telegram.
- [Server setup for agents](docs/getting-started/agent-setup.md) — confirm the plan first, leave credentials and sign-in to the owner, and verify private access without publishing.

## Development commands

[![CI](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml/badge.svg)](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml)

One Rust binary embeds the web UI. To [build from source](docs/getting-started/installation.md#from-source) with Rust 1.95 and Node.js 24 LTS:

```sh
npm ci --prefix webui
npm run build --prefix webui
NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked
```

The [justfile](justfile) includes `just check` (UI build, formatting check, Clippy and tests), `just e2e` (Playwright), `just serve`, `just run` and `just zigbuild` (Linux x86-64; run `just zigbuild-setup` once). `just docs` builds the [mdBook guides](docs/) and `just docs-serve` previews them. The [landing page](site/index.html) is a separate static site.

[Development guide](docs/development/index.md) · [Architecture](codebase.md) · [Contributor and coding-agent instructions](AGENTS.md)

## Acknowledgments

Thanks to mikf and the [gallery-dl](https://codeberg.org/mikf/gallery-dl) contributors for [gallery imports](https://gdl-org.github.io/docs/supportedsites.html), [AlpinDale](https://github.com/AlpinDale) for [FoidFinder](https://github.com/AlpinDale/foidfinder), and [Nazurin](https://github.com/y-young/nazurin) for the inspiration.

## License

nujijushi's own code is licensed under the [WTFPL, version 2](LICENSE). Third-party materials retain their own terms, including the [signing code](crates/nujijushi-sources/src/twitter/LICENSE-signing), [React Bits](webui/public/assets/react-bits-LICENSE.txt), [Geist](webui/src/fonts/geist-LICENSE.txt) and [Geist Mono](webui/src/fonts/geist-mono-LICENSE.txt).

The license doesn't cover the artwork shown or imported. Only archive and share work you have permission to use.
