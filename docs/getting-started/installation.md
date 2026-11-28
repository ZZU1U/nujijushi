# Installation

nujijushi is a single binary for Linux and macOS. It embeds the admin UI; external tools are only needed for gallery imports.

## Binary

Download and extract the archive for your platform from [GitHub Releases](https://github.com/ZZU1U/nujijushi/releases), then put `nujijushi` on your `PATH`.

## Docker

For a Linux server, use Docker Compose with an image from GitHub Container Registry. [Docker deployment](../operating/docker.md) covers the initial setup, image tags, and backups.

## From source

Rust 1.95 and Node.js 24 LTS are required.

```bash
npm ci --prefix webui
npm run build --prefix webui
NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked
```

A Rust-only build works with `cargo install --path . --locked`. If the Vite bundle is absent, the admin pages return build instructions and the CLI, bot, webhook, metrics, and job worker remain available.

## External tools

Install `gallery-dl` for gallery-site imports and `ffmpeg` if you want video thumbnails. Importing a folder of images only needs nujijushi. The native FANBOX backend needs `curl` on `PATH`; the container image includes it.

## Native backends

Pixiv, X, FANBOX, and RedNote have importers that run inside nujijushi. They are opt-in per source, except RedNote, which is always native.

| source | enable under `[import]` | cookie file |
|---|---|---|
| Pixiv | `pixiv_backend = "native"` | `cookies/pixiv.txt` with `PHPSESSID` |
| X | `twitter_backend = "native"` | `cookies/twitter.txt` with `auth_token` and `ct0` |
| FANBOX | `fanbox_backend = "native"` | `cookies/fanbox.txt` with `FANBOXSESSID` |
| RedNote | already native | `cookies/rednote.txt` when the site asks you to sign in |

Native backends take individual post URLs, and Pixiv's also runs creator watches. Everything else keeps using gallery-dl, including the other watches and unsupported URL types. The pages under [Importing](../importing/cookies.md) cover each source.

## Next

Run `nujijushi init`, then follow the [quick start](quickstart.md). `nujijushi doctor --offline` checks the local setup without contacting Telegram.
