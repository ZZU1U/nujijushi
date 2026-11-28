# Storage mirrors

Every imported post can be copied to one or more sinks, independently of publishing:

| sink | good for |
|---|---|
| `local` | any mounted/synced folder — Dropbox, iCloud Drive, Google Drive, an external disk |
| `webdav` | Nextcloud, ownCloud, Synology, HiDrive, Box, pCloud, … (plain PUT, basic auth) |
| `telegram` | a private backup channel using albums of up to 10 photos and individual videos |

Configure one or more sinks in `config.toml`. Local and WebDAV sinks write the folder
layout below with a metadata sidecar. The Telegram sink stores media as messages with
an attribution caption and records the message IDs.

```toml
[storage]
on_import = true
root = "nujijushi"

[storage.local]
enabled = true
path = "/path/to/archive"

[storage.webdav]
enabled = false
url = "https://cloud.example.com/remote.php/dav/files/you/art"
username = "you"
password = "app-password"

[storage.telegram]
enabled = false
chat_id = "-1001234567890"
```

```
<payload>/nujijushi/pixiv/nightjar/123456/00.png
                                           01.mp4
                                           post.json   # id, source, url, tags, rating, artist
```

* `[storage] on_import = true` queues a mirror as soon as a post is imported; the
  background worker uploads it (failures are recorded per post/sink and retried).
* `nujijushi storage ls` — sinks, target, and done/pending/failed counts.
* `nujijushi storage test` — reachability + credentials (writable folder, WebDAV
  `PROPFIND`/`MKCOL`, Telegram `getChat`).
* `nujijushi storage sync [--sink NAME] [--post ID] [--limit N] [--dry-run]` backfills
  posts that still need a mirror. The default limit is 500 posts per invocation.
* The dashboard shows mirror counts per sink and has an **upload pending** button.

Mirrors run independently of the publishing queue. New mirror uploads use the
current outgoing gallery. Completed mirrors keep the media from the original upload.

The layout is a storage contract: `<root>/<source>/<artist>/<source_id>/NN.ext` plus
`post.json`. Changing it silently orphans existing uploads, so it only changes with a
migration path.
