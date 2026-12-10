# Merging archives

Bundles are SQLite files: `merge` and `export --progress` need a SQLite
archive. A [PostgreSQL or MySQL backend](database.md) keeps the archive in a
server instead and these commands report an error.

Two machines can run nujijushi against the same Telegram channels: a VPS while the home server is down, then the home server again. A merge moves what one machine *did* — posts, send history, watches, user stats — into the other without replacing anything it already has.

```bash
# on the machine that has the progress (the VPS)
nujijushi export --progress --out bundle/            # add --with-media to include files

# carry the directory over (scp, rsync, a synced folder, …), then:
nujijushi merge bundle/ --dry-run                    # preview
nujijushi merge bundle/
```

`export --progress` writes `progress.sqlite` — a full metadata snapshot with this machine's secrets stripped and a random bundle id stamped in — plus, with `--with-media`, the blob and thumbnail files the archive's media reference. The default output is `export/progress-<timestamp>/` under the data directory.

## What merges and what wins

| area | matched by | when both machines have it |
|---|---|---|
| posts, media, tags, gallery edits | source and source id | the target's copy wins (local edits survive) |
| artist tags | artist source account + tag | assignments from either archive apply; a merge doesn't remove an existing assignment |
| source snapshots and their raw media | source and source id | the target's copy wins; an independent snapshot supplements a legacy saved-post copy (see below) |
| saved post ↔ source links | both ids | new links arrive; existing links stay |
| channels | Telegram chat id | the target's settings win; schedule state follows whoever sent more recently |
| queue and send history | post + channel (+ send time) | new rows arrive; a stale in-flight send becomes `unknown`, never auto-resent |
| watches | URL | run state (checkpoint, last run, enabled) follows whoever ran the watch more recently |
| users | Telegram user id | new users arrive; roles keep the target's grants |
| usage counters | user + day + action | the higher count wins |
| reputation | event ledger | the bundle's events are appended, balances recomputed, no re-notifications |
| tag rules, aliases, tagger catalog | tag / character id | new rows arrive; existing ones keep the local copy |

Jobs, image fingerprints, and tag-suggestion scratch are machine-local and never merged; the duplicate worker re-derives its own. The bundle never contains `config.toml`, cookies, or webhook secrets — copy `[access] admins` by hand if the revived machine needs them.

Manual [artist account groups](../using/admin-ui.md#link-artist-accounts) also stay local to each archive during a progress merge. A full database backup retains them.

## Rules

* **Both machines must run the same release**: a bundle whose schema version differs from the archive is refused with the versions named.
* **A bundle merges once**: re-merging the same bundle is refused by its id, so carrying it around cannot duplicate sends or reputation points. Export a fresh bundle to pick up new progress.
* **Media is optional**: without `--with-media`, merged posts keep their metadata but their files arrive only when the bundle has them or a later re-import re-downloads. With it, missing files are filled in — content addressing makes the copy idempotent.
* **Source snapshots can stand alone**: a source captured without being saved owns its media, and those files are never reclaimed locally while the snapshot exists. Merging such a snapshot into an archive that only had the saved post's compatibility copy keeps the local title, tags and other non-empty values, fills the blanks from the snapshot, adds its raw media rows, and marks it independent (`owns_media = 1`) so it survives removal of its saved post. Local saved-post media is untouched.
