# NSFW rules

The policy checks these conditions in order.

1. **Hard blocks** (never publish, never even queued): `nujijushi rule add <tag> block`,
   or a blocked author (`authors.blocked`).
2. **Channel gates** check blocked and required tags and the number of outgoing media items.
3. **Rating** — taken from site metadata (`pixiv x_restrict`, booru `rating`, Twitter
   `possibly_sensitive`), refined by `rule … nsfw` tags and tag heuristics, and
   overridable per post (`nujijushi nsfw <id> yes|no`, `rate <id>`).
4. **Channel policy** — `--nsfw allow` (post normally), `spoil` (the channel UI labels
   this **Spoiler**; Bot API `has_spoiler` blur + `#nsfw` tag), `reject` (skipped with a
   reason).

The same policy runs at enqueue and send time. Posts vetoed at send time become `skipped` with the reason in `last_error`.

The optional local [rating suggestions](rating-suggestions.md) can advise a rating for
review, but they never change this decision path automatically. Only an explicit
**Apply as rating** (or a manual rating edit) updates a post's rating; the channel
policy above still decides the outcome, and the sensitivity override is not changed.
