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
                                           originals/<hash>.png   # imported files that are not published
                                           edits/<hash>.png       # merge/compression outputs not published
```

The file sinks (local, WebDAV, S3) archive the whole post, not just the published
gallery: undo sources and hidden images go to `originals/<hash>.<ext>`, merge and
compression derivatives that are not published go to `edits/<hash>.<ext>`. Poster
images and thumbnails are derived locally and never leave the machine. The
Telegram sink mirrors the published gallery only, since messages cannot be
re-assembled into files.

`post.json` uses schema 2 and lists every archived file with its role and hash
under `archive`, so an export is self-describing:

```json
"archive": [
  {"role": "published", "path": "pixiv/nightjar/123456/00.png", "hash": "…", "bytes": 12345},
  {"role": "originals", "path": "pixiv/nightjar/123456/originals/….png", "hash": "…", "bytes": 999}
]
```

Every restorable sink also records what it holds in the `mirror_files` ledger
(one row per file, per sink). Gallery edits re-queue a completed mirror
automatically, so the remote copy and the ledger stay current; a re-upload
overwrites the same keys and keeps ledger rows whose role, hash and key still
match. If you disable a sink, change `[storage] root`, or upgraded from a
version without the ledger, rebuild it with:

```
nujijushi storage sync --refresh [--sink NAME] [--limit N]
```

* `[storage] on_import = true` queues a mirror as soon as a post is imported; the
  background worker uploads it (failures are recorded per post/sink and retried).
* `[storage] prune_sent_after_days` reclaims the local copy of mirrored media
  that many days after the post's latest confirmed send (see below).
* `nujijushi storage ls` — sinks, target, and done/pending/failed counts.
* `nujijushi storage test` — reachability + credentials (writable folder, WebDAV
  `PROPFIND`/`MKCOL`, S3 write probe, Telegram `getChat`).
* `nujijushi storage sync [--sink NAME] [--post ID] [--limit N] [--dry-run]` backfills
  posts that still need a mirror. The default limit is 500 posts per invocation.
  `--refresh` also re-uploads completed mirrors within the limit.
* `nujijushi storage prune [--older-than-days N] [--limit N] [--yes]` previews or
  applies local media reclamation (see below).
* `nujijushi storage restore --post ID [--role NAME] [--sink NAME]` brings a
  post's archived files back from a sink.
* The dashboard shows mirror counts per sink and has an **upload pending** button.

Mirrors run independently of the publishing queue. New mirror uploads use the
current outgoing gallery. Completed mirrors keep the media from the original upload.

The layout is a storage contract: `<root>/<source>/<artist>/<source_id>/NN.ext` plus
`post.json` for the published gallery, and the `originals/` and `edits/` role folders
for the rest of the archive. Changing it silently orphans existing uploads, so it only
changes with a migration path.

## Local media retention

With a restorable sink (local, WebDAV, S3) configured, the archive can live remotely
and the blob store becomes a working set:

```toml
[storage]
prune_sent_after_days = 1
```

The worker sweeps every 6 hours. A file's local copy is removed only when all of
the following hold:

* the post's latest confirmed send is at least that many days old;
* nothing is in flight: no queued, sending, failed or unknown delivery, and no
  pending or running job for the post;
* every enabled restorable sink's ledger holds exactly this file — same role,
  same hash, same key — so a post with a fresh edit keeps the files its sinks
  do not have yet;
* no other post still needs the blob locally, and it is not a video poster
  (posters and thumbnails are derived locally and are never reclaimed or
  archived).

The database rows, thumbnails, tags, captions and send history always stay. A
pruned post still lists and previews in the UI; opening the full-resolution
file needs a restore first, and publishing it again fails with a restore hint
instead of sending half an album.

Manual use, preview first:

```
nujijushi storage prune --older-than-days 1            # preview
nujijushi storage prune --older-than-days 1 --yes     # apply
nujijushi storage restore --post 123                  # bring the files back
```

`restore` fetches the post's archived files from one sink (default order: s3,
then webdav, then local; `--sink` overrides, `--role` limits to one role),
verifies every file's BLAKE3 hash, regenerates missing thumbnails, and keeps
the post local for 14 days (`--keep-days N`) so the sweep does not reclaim it
right back.

Operational notes for a small server:

* The remote copy becomes the only copy of old originals. Keep bucket versioning
  (or an equivalent) on, or run a second sink.
* Enable every sink you intend to keep **before** pruning: a post pruned while
  a sink was not enabled cannot be mirrored to that sink without a restore.
* The sweep refuses to run while imports or uploads are active and retries on
  its next pass.

## Remote role cleanup

The `originals/` and `edits/` folders are extra copies; the published gallery
at the post root is what the layout contract guarantees. When the extras are
no longer wanted on a particular sink:

```
nujijushi storage remote rm --sink s3 --role originals
nujijushi storage remote rm --sink s3 --role edits
nujijushi storage remote rm --sink s3 --role edits --include-published
```

The command previews first: it lists how many objects the sink's ledger
records for that role, and warns when an object is the **last copy** of a file
(its local copy is gone and no other sink holds it) - deleting that one loses
the content for good. Pass `--yes` to apply; `--post ID` narrows the cleanup
to one post.

`--role edits --include-published` additionally removes published files whose
current version is a merge or compression derivative, so the remote keeps the
originals and drops the edited renditions. The plain `--role edits` never
touches the post root.

The deletion is permanent and touches only the named sink; local files, other
sinks and the database stay. A later `storage sync --refresh` (or a gallery
edit) re-uploads the files that still exist locally, so prune locally first if
you want a role gone for good. Deleted objects are removed from the mirror
ledger, which is what keeps the retention sweep honest.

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
