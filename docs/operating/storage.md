# Storage mirrors

Every imported post can be copied to one or more sinks, independently of publishing:

| sink | good for |
|---|---|
| `local` | any mounted/synced folder — Dropbox, iCloud Drive, Google Drive, an external disk |
| `webdav` | Nextcloud, ownCloud, Synology, HiDrive, Box, pCloud, … (plain PUT, basic auth) |
| `s3` | AWS S3 and S3-compatible buckets — Cloudflare R2, Backblaze B2, MinIO, … (SigV4 signed PUT) |
| `telegram` | a private backup channel using albums of up to 10 photos and individual videos |

Configure one or more sinks in `config.toml`. Local, WebDAV and S3 sinks write the
folder layout below with a metadata sidecar. The Telegram sink stores media as messages
with an attribution caption and records the message IDs.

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

[storage.s3]
enabled = false
bucket = "nujijushi"
region = "us-east-1"
access_key = "AKIA…"
secret_key = "…"
# Custom endpoint for S3-compatible providers. Omit for AWS S3 itself.
# endpoint = "https://<account-id>.r2.cloudflarestorage.com"
# path_style = true   # default with a custom endpoint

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
  `PROPFIND`/`MKCOL`, S3 write probe, Telegram `getChat`).
* `nujijushi storage sync [--sink NAME] [--post ID] [--limit N] [--dry-run]` backfills
  posts that still need a mirror. The default limit is 500 posts per invocation.
* The dashboard shows mirror counts per sink and has an **upload pending** button.

Mirrors run independently of the publishing queue. New mirror uploads use the
current outgoing gallery. Completed mirrors keep the media from the original upload.

The layout is a storage contract: `<root>/<source>/<artist>/<source_id>/NN.ext` plus
`post.json`. Changing it silently orphans existing uploads, so it only changes with a
migration path.

## S3-compatible providers

`[storage.s3]` speaks plain AWS Signature Version 4 over PUT/GET/DELETE, which every
S3-compatible service accepts:

* **AWS S3** — leave `endpoint` out; requests use virtual-hosted addressing
  (`<bucket>.s3.<region>.amazonaws.com`) and `region` defaults to `us-east-1`.
* **Cloudflare R2** — set `endpoint = "https://<account-id>.r2.cloudflarestorage.com"`
  and `region = "auto"`; restores from R2 have no egress charge.
* **Backblaze B2** — set `endpoint` to your bucket's S3 endpoint
  (`https://s3.<region>.backblazeb2.com`).
* **MinIO / self-hosted** — set `endpoint = "http://host:9000"`; path-style addressing
  is the default with any custom endpoint.

A bucket with dots in its name can break TLS on virtual-hosted addressing — set
`path_style = true` in that case. Uploads need `s3:PutObject` on the mirror prefix;
the write probe also tries `s3:DeleteObject` to remove its empty test object, and
leaves it behind (with a warning) when that permission is missing. The proxy, if
configured, applies to S3 requests like every other outbound connection.
