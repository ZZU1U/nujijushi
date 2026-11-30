# nujijushi

[![ci](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml/badge.svg)](https://github.com/ZZU1U/nujijushi/actions/workflows/ci.yml)

nujijushi is a local artwork archive that publishes curated posts to Telegram channels on a schedule. It runs as a single Rust binary with a CLI, a web admin UI, and a Telegram bot.

- **Import** artwork from sites like Pixiv, X, Danbooru, and Pawchive via `gallery-dl`, from local folders, or from Telegram posts.
- **Curate** a searchable SQLite archive with tags, ratings, thumbnails, and deduplicated media files.
- **Publish** albums with captions built from artist and source metadata, per-channel schedules, and NSFW rules.
- **Mirror** the archive to a local folder, WebDAV server, S3-compatible bucket, or private Telegram channel.

**[Documentation](https://zzu1u.github.io/nujijushi/)** · [Releases](https://github.com/ZZU1U/nujijushi/releases) · [Container images](https://github.com/ZZU1U/nujijushi/pkgs/container/nujijushi)

## Install

Download and extract the binary for your platform from [GitHub Releases](https://github.com/ZZU1U/nujijushi/releases), then put it on your `PATH`.

For a Linux server, use the [Docker image](https://zzu1u.github.io/nujijushi/operating/docker.html). To build from a checkout with Rust 1.95 and Node.js 24 LTS:

```bash
npm ci --prefix webui
npm run build --prefix webui
NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked
```

Install `gallery-dl` for gallery-site imports and `ffmpeg` if you want video thumbnails. Importing a folder of images only needs nujijushi. Pixiv, X, FANBOX, Pawchive, and RedNote have native importers; Pawchive is native by default and uses gallery-dl as its fallback. Cookie files and fallbacks are covered under [Importing](https://zzu1u.github.io/nujijushi/importing/cookies.html).

## Quick start

```bash
nujijushi init   # creates ~/.nujijushi and prints the admin UI token
nujijushi run    # scheduler, admin UI on http://127.0.0.1:8788/, Telegram bot
```

Sign in with the token from `init`. The dashboard walks you through connecting Telegram, importing artwork, and holding the first post for preview. Confirm the preview to let the scheduler publish it.

From the CLI, the same path is:

```bash
nujijushi channel add art @yourchannel --interval 180 --nsfw spoil
nujijushi import ./artwork
nujijushi ls --state approved
nujijushi queue add 1 --channel art
nujijushi preview art
nujijushi push --channel art --dry-run
```

Use the channel's numeric `-100…` ID for a private channel, and add your Telegram user ID to `[access] admins` if you want to manage the archive from the bot. The [quick start](https://zzu1u.github.io/nujijushi/getting-started/quickstart.html) has the full walkthrough, including the guided web setup. The same instance also serves a phone-first app at `/app` that works as a [Telegram Mini App](https://zzu1u.github.io/nujijushi/using/mobile-app.html).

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

## Documentation

The guides live at **<https://zzu1u.github.io/nujijushi/>** and are built from [`docs/`](docs/) with mdBook. `just docs` builds the site locally and `just docs-serve` serves it with live reload.

| Guide | Covers |
|---|---|
| [Documentation site](https://zzu1u.github.io/nujijushi/) | Installation, configuration, imports, publishing, operations, and troubleshooting |
| [Example config](config.example.toml) · [Environment overrides](.env.example) | Settings, defaults, and environment variable names |
| [Browser extension](extension/README.md) | Clip artwork URLs for batch import |
| [Architecture](codebase.md) · [Contributing](AGENTS.md) | Request flows, invariants, and development checks |

For setup problems, start with `nujijushi doctor`. Use `nujijushi doctor --offline` to check local configuration and dependencies.

Archive and republish artwork you have the right to share.

## Acknowledgments

- Thanks to mikf and the gallery-dl contributors. Their work powers nujijushi's imports from online galleries and artwork feeds. [gallery-dl](https://codeberg.org/mikf/gallery-dl) · [Supported sites](https://gdl-org.github.io/docs/supportedsites.html)
- Thanks to AlpinDale for creating FoidFinder, which powers the optional artwork tag suggestions. [FoidFinder](https://github.com/AlpinDale/foidfinder) · [AlpinDale](https://github.com/AlpinDale)
- Thanks to the Nazurin project for inspiring nujijushi. [Nazurin](https://github.com/y-young/nazurin)
