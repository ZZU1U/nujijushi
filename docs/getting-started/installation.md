# Installation

Choose where the artwork should live. For a first try, download the app to your own computer. It includes the web interface and a local database. A folder of images is enough to get started.

For an always-on Linux server, go to [Docker](../operating/docker.md) or [install with an AI assistant](agent-setup.md) instead.

> Already have an archive? Stop the old app and [back up your data](../using/admin-ui.md) before opening it with a new version. Opening the database can upgrade it automatically.

## Binary

Open [GitHub Releases](https://github.com/ZZU1U/nujijushi/releases). Under **Assets**, choose the file ending in the text below, not the **Source code** downloads. The version number comes before this ending.

| Your computer | Filename ending |
| --- | --- |
| Mac with Apple silicon (M-series) | `aarch64-apple-darwin.tar.gz` |
| Mac with an Intel processor | `x86_64-apple-darwin.tar.gz` |
| Linux, Intel or AMD 64-bit | `x86_64-unknown-linux-gnu.tar.gz` |
| Linux, 64-bit ARM | `aarch64-unknown-linux-gnu.tar.gz` |

On a Mac, check **Apple menu → About This Mac**. On Linux, run `uname -m` in a terminal and match `x86_64` or `aarch64` to the table. The Linux downloads use glibc. There's no native Windows download.

1. Extract the `.tar.gz` file using your file manager. Keep the extracted folder somewhere convenient.
2. Open a terminal in the folder containing the **nujijushi** program. On macOS, type `cd ` (including the space) in Terminal, drag the folder into the window and press Return. On many Linux desktops, right-click inside the folder and choose **Open in Terminal**.
3. Run `./nujijushi --help`. If you see the list of commands, continue to [your first import](quickstart.md). If you see “No such file or directory”, check that `ls` lists `nujijushi` and not just the downloaded archive.

The `./` means “in this folder”. Elsewhere in these guides, use `./nujijushi` wherever you see `nujijushi` unless you put the program on your `PATH`.

## Docker

The [Docker guide](../operating/docker.md) walks through installing on a Linux server, signing in from your own computer and making backups. The container includes the gallery and video tools listed below.

## From source

Only build from source if you want to compile the app yourself. Run these commands from the repository root with Rust 1.95 and Node.js 24 LTS:

```bash
npm ci --prefix webui
npm run build --prefix webui
NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked
```

A Rust-only build works with `cargo install --path . --locked`. If the Vite bundle is absent, the admin pages return build instructions and the CLI, bot, webhook, metrics, and job worker remain available.

## External tools

Add these only when you need the corresponding feature:

- **Gallery links:** install [gallery-dl](https://github.com/mikf/gallery-dl#installation) for the default Pixiv and X importers and many other sites. Some sites need [cookies](../importing/cookies.md). The native FANBOX importer needs `curl` on `PATH`.
- **Video thumbnails and [Pixiv animations](../importing/pixiv.md#animated-artwork-ugoira):** install [FFmpeg](https://ffmpeg.org/download.html). Pixiv animation conversion needs its H.264 encoder (`libx264`). **Fit video to Telegram** also needs `ffprobe` beside the configured `ffmpeg` executable and AAC encoding support; normal FFmpeg packages include these.

## Native backends

Pixiv, X, FANBOX, Patreon, Pawchive, and RedNote have importers that run inside nujijushi. They are opt-in per source, except Patreon and Pawchive, which try native first automatically, and RedNote, which is always native.

| source | enable under `[import]` | cookie file |
|---|---|---|
| Pixiv | `pixiv_backend = "native"` | `cookies/pixiv.txt` with `PHPSESSID` |
| X | `twitter_backend = "native"` | `cookies/twitter.txt` with `auth_token` and `ct0` |
| FANBOX | `fanbox_backend = "native"` | `cookies/fanbox.txt` with `FANBOXSESSID` |
| Patreon | already native first (automatic gallery-dl fallback) | `cookies/patreon.txt` for supporter-only posts |
| Pawchive | `pawchive_backend = "native"` (default) | none; public API |
| RedNote | already native | `cookies/rednote.txt` when the site asks you to sign in |

Native backends take individual post URLs, and Pixiv's, Patreon's, and Pawchive's also run creator watches. Patreon falls back to gallery-dl automatically when the native client cannot serve a post or feed, so keep gallery-dl installed for Patreon too. A Pawchive creator page imported directly still uses gallery-dl for the bulk download. Set `pawchive_backend = "gallery-dl"` to use the extractor for Pawchive imports and watches instead (gallery-dl 1.32.16 or newer; the container image includes it). Everything else keeps using gallery-dl, including the other watches and unsupported URL types. The pages under [Importing](../importing/cookies.md) cover each source.

## Next

Follow the [quick start](quickstart.md) to create the archive, sign in and import a folder. `nujijushi doctor --offline` checks an initialized installation without contacting Telegram.
