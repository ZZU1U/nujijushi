# nujijushi

nujijushi is a local artwork archive that publishes curated posts to Telegram channels on a schedule. It runs as a single Rust binary with a CLI, a web admin UI, and a Telegram bot.

- **Import** artwork from sites like Pixiv, X, and Danbooru via `gallery-dl`, from local folders, or from Telegram posts.
- **Curate** a searchable archive with tags, ratings, thumbnails, and deduplicated media files.
- **Publish** albums with captions built from artist and source metadata, per-channel schedules, and NSFW rules.
- **Mirror** the archive to a local folder, WebDAV server, S3-compatible bucket, or private Telegram channel.

## Start here

| I want to | Read |
|---|---|
| install it, then import a first post | [Installation](getting-started/installation.md) · [Quick start](getting-started/quickstart.md) |
| change a setting | [Configuration](getting-started/configuration.md) |
| import from Pixiv, FANBOX, Patreon, X, RedNote, or Pawchive | [Sources and cookies](importing/cookies.md) |
| run it on a server | [Docker](operating/docker.md) · [Webhooks](operating/webhook.md) |
| script against a running instance | [Admin API](using/admin-api.md) |
| work on the code | [Development](development/index.md) |

## How it works

An import copies media into `$NUJIJUSHI_HOME` and records the post in the [metadata database](operating/database.md) (SQLite by default). You review the post, queue it for a channel, and the scheduler publishes it when that channel's next slot comes up. The CLI, the admin UI, and the bot are three front ends over the same services: a post queued from Telegram shows up in the web UI and is sent by the same worker, under the same rules.

The [architecture guide](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md) follows each request flow in detail.

## Get the code

The source is on [GitHub](https://github.com/ZZU1U/nujijushi). Release binaries are on [Releases](https://github.com/ZZU1U/nujijushi/releases); container images are on GitHub Container Registry.

Archive and republish artwork you have the right to share.
