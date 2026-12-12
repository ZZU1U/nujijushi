# Commands

| command | what it does |
|---|---|
| `nujijushi init` | create home dir, `config.toml`, database |
| `nujijushi doctor [--offline] [--strict]` | check tooling, cookies, token, channel admin rights, disk |
| `nujijushi import <url\|dir>… [--channel C] [--priority N]` | import; queue options require saved-post creation to be on |
| `nujijushi ls [--state/--source/--tag/--nsfw/--search] [--limit N]` | browse saved posts |
| `nujijushi show <id> [--channel C] [--raw]` | details + rendered caption; `--raw` dumps the stored source metadata, post-level and per item |
| `nujijushi tag <id> <tag>… [--remove]` · `rate <id> <sfw\|questionable\|explicit>` · `nsfw <id> <auto\|yes\|no>` | curation |
| `nujijushi approve/reject <id>…` · `rm <id>` | post state |
| `nujijushi approve --points N ID` | approve one guest suggestion with a 5–20 point reward |
| `nujijushi channel add [alias] <@name\|id> [--no-verify]` | register a channel, checking `getChat` when a bot token is available |
| `nujijushi channel ls\|edit\|rm\|pause\|resume` | channel + schedule management |
| `nujijushi channel discover\|enable\|disable` | channels the bot was added to, waiting for a name |
| `nujijushi queue add\|ls\|skip\|pin\|reset\|rm` | queue management |
| `nujijushi preview <channel> [--count N]` | what the next N slots would publish |
| `nujijushi push --channel C [--dry-run] [--force]` | publish one post now |
| `nujijushi flush --channel C` | publish the channel's queued posts in succession, bypassing its schedule |
| `nujijushi run [--once] [--tick 15] [--no-web] [--no-bot] [--bind ADDR]` | scheduler + UI + bot |
| `nujijushi serve [--bind ADDR]` | admin UI and its background jobs |
| `nujijushi bot [--once]` | Telegram command interface only |
| `nujijushi users ls\|grant\|ban` | who may talk to the bot, and their roles |
| `nujijushi rule add <tag> block\|nsfw` · `rule ls` · `rule rm` | content rules |
| `nujijushi alias set <from> <to>` | tag aliasing for future imports and new manual tags |
| `nujijushi tagger map <character-id> <franchise> [--name LABEL]` | set a local override and optionally bind the FoidFinder label for offline lookups |
| `nujijushi tagger unmap <character-id>` | remove your override and use the catalog or cache again |
| `nujijushi tagger mappings` | list effective mappings, IDs, and their origins |
| `nujijushi log [--limit N]` | send audit log |
| `nujijushi storage ls\|test\|sync` | list, check, or backfill [storage mirrors](../operating/storage.md) |
| `nujijushi storage sync --refresh` | re-upload completed mirrors to rebuild their file ledger; bounded runs rotate through the archive |
| `nujijushi storage prune\|restore` | preview or apply local media reclamation (`--older-than-days 0` means no wait), or bring archived files back |
| `nujijushi storage remote rm` | delete the archived extra copies one sink holds (preview first) |
| `nujijushi gc [--dry-run]` | delete unreferenced blobs and thumbnails |
| `nujijushi gc --sent [--older-than-days N] [--yes]` | preview or apply storage cleanup for confirmed sent posts |
| `nujijushi export [--out DIR] [--with-media]` | SQLite snapshot, post JSONL, and `channels.json` (optionally media); [server databases need a separate dump](../operating/database.md#what-changes-with-a-server-backend) |
| `nujijushi export --progress [--out DIR] [--with-media]` | write a [mergeable bundle](../operating/merge.md) of posts, send history, watches, and user stats |
| `nujijushi merge <DIR> [--dry-run]` | absorb a progress bundle from another machine |
| `nujijushi export --share --out DIR` | export outgoing artwork and its `post.json` sidecars |

Global: `--home DIR` (or `$NUJIJUSHI_HOME`), `-v/-vv` for more logging.

When pasting a batch of import links, `%0A` and `%0D%0A` between URLs work as line separators in the admin UI, Telegram bot, and CLI.

New posts imported directly through the CLI, the admin UI, or by a Telegram admin start **Approved**. Guest submissions and watched-source discoveries start **New**. A hard-blocked tag takes priority and sets the post to **Rejected**.

With `[import] create_saved_post = false`, `import` prints source record IDs instead of producing saved posts. Read source records in the [Admin API](admin-api.md). SQLite `export --with-media` includes them in its database snapshot and media files; with a server database, take a separate database dump to keep the source metadata. `posts.jsonl` and `export --share` still cover saved posts only.

## Channel discovery

When the running bot becomes a channel admin, nujijushi registers the channel as disabled and assigns it an alias. List discovered channels with `nujijushi channel discover`, then enable one with `nujijushi channel enable <alias>`.

For a channel the bot already administers, you can also register it directly with `nujijushi channel add art -1001234567890` or `nujijushi channel add art @yourchannel`.
