# Telegram bot

`nujijushi run` starts the Telegram command interface in polling mode by default. Admins and authorized guests can use it from a private chat. Use `--no-bot` or `[bot] enabled = false` to skip starting the bot interface from `run`.

Delivery is polling by default; [Webhooks](webhook.md) covers receiving updates on a public HTTPS host instead.

Both delivery modes normally talk to the official Bot API. Set `[telegram] api_url` to use
a self-hosted server instead; commands, publishing and imports work the same way. See
[Local Bot API](local-bot-api.md) for setup, the 2 GB limits and the migration steps.

## Queue alerts

Set `queue_alerts = true` under `[bot]` to get DMs about empty queues and unconfirmed sends. The feature defaults to `false` and uses the configured Telegram bot token. Each recipient in `[access] admins` must start a private chat with the bot first. `nujijushi doctor` checks the local prerequisites.

An enabled, unpaused channel gets an empty-queue alert when it has no queued posts or sends in flight. Refilling the queue allows a new alert when it drains again. On first use, the bot can alert about queues that are already empty and sends still awaiting review. Review unconfirmed sends in the admin dashboard. The process logs DM failures and attempts each alert once to avoid duplicates after a restart.

## Commands

Telegram's command picker and `/help` show the commands enabled for your role. Start a private chat with the bot to get your menu. The bot refreshes private menus when a chat messages it or its role changes; polling mode also refreshes stored chats once at startup, while webhook mode does that in the web server. A stored chat that the current bot token can no longer reach (Telegram answers `chat not found` or `forbidden`) is skipped without a warning; other menu-update failures log Telegram's reply so you can see what went wrong.

The guest welcome explains how to suggest art, how to check your submissions, and to open the app from Telegram's menu button to [browse the channels](../using/mobile-app.md#browse-channels). Edit the guest-facing Telegram wording in the source module `src/bot/copy.rs` and rebuild; these messages are not config values or artwork caption templates.

| command | guests | admins | notes |
|---|---|---|---|
| *send a link* / *forward a post* | `allow_import` | ✓ | the normal path, no command needed; several links in one message all import (up to 20). A forwarded post keeps its original channel or user as the artist and, for channel posts, links the original message. |
| `/import <link>…` | `allow_import` | ✓ | same pipeline as the CLI; one quota unit per link |
| `/mine` | ✓ | — | shows the latest five artwork submissions attributed to you and their status; does not grant archive browsing |
| `/ls [n]` · `/show <id>` | `allow_browse` | ✓ | NSFW is hidden from guests unless `allow_nsfw_browse` |
| `/push <alias> [id]` | `allow_queue` | ✓ | **queues only, never publishes** |
| `/queue <alias>` · `/channels` | `allow_browse` | ✓ | depth, next slot, reason |
| `/publish <alias>` | — | `allow_publish` | publishes one now, consumes a slot (off by default) |
| `/approve` `/reject` `/nsfw` `/rate` `/tag` | `allow_curate` | ✓ | curation |
| `/pause` `/resume` `/enable` `/disable` | — | ✓ | schedule control |
| `/discover` | — | ✓ | channels found via `my_chat_member` |
| `/users` · `/grant <id> admin\|guest\|banned` · `/ban <id>` | — | ✓ | runtime roles (config admins stay admins) |
| `/start` `/help` `/whoami` `/status` | ✓ | ✓ | `/help` only lists what you may use |

Roles: config `[access] admins` → database role → config `guests` → `public` (auto-register)
→ refuse. For everyone but a config admin, `banned` always wins. Guests are quota-limited
(`usage` table, per day); admins are exempt.

**A config admin is always an admin**, whatever the `users` row says — messaging the bot
auto-registers a row as `guest`, so `users ls`, `/users` and the web page print the
*effective* role (`admin … (config admin; db: guest)`) via one helper
(`bot::access::display_role`). Editing `[access] admins` needs a restart (`/grant` is live).
The interface only answers in **private chats**; group chatter is ignored.
Every guest submission is also **DM'd to the admins** (who submitted, how many links, which),
and the post carries an amber `via @handle` badge in the grid — a guest can add to the
archive, but never invisibly.

When `[import] create_saved_post = false`, new links and forwards are archived as
sources instead of saved posts. They do not appear under `/mine` or enter guest
review, and no suggestion points are awarded for them.

For Telegram links (`t.me/<name>/<id>` or `t.me/c/<id>/<n>`), the bot forwards the
post into the submitter's private chat, or the first configured admin's chat for
CLI and web imports. It downloads files up to 20 MiB, deletes the temporary
messages, and reconstructs albums from neighbouring message IDs. CLI and web
imports therefore need a bot token and a configured admin who has started a private
chat. If a public post cannot be forwarded, `[import] public_telegram_fallback`
allows the importer to try its `?embed=1` page. This produces one reduced-size image
marked `public embed (degraded)`. Private posts require Bot API access to the source.

## Guest reputation

Set `guest_reputation = true` under `[bot]` to start counting new guest suggestions. The default is off. Telegram's `/whoami` shows a signed balance for guests and **∞** for admins. The bot DMs guests about changes, including the reason and resulting balance.

- **Approved suggestion** earns 10 points total by default. An admin can choose a total of 5–20 in the post detail form, with `/approve --points N ID`, or with `nujijushi approve --points N ID`. An admin queueing a new post approves it at the default reward.
- **Rejected suggestion** costs 3 points total. Both decisions split the total among the distinct guests who suggested the post before the first review. A changed verdict adjusts the same shares. Later suggestions leave that split intact.
- **Rediscovery** earns 2 points for the first guest to suggest an unpublished, admin-added post, even if it has already entered the queue.
- **Published duplicate** costs 1 point once per guest. The reputation DM may include a link to the Telegram message; the import receipt does not. Private post links still require access to the destination. Unconfirmed sends and confirmations without message IDs carry no penalty.

With scoring enabled, guests need admin approval before they can queue a post and admins finalize scored reviews. Disabling the setting pauses scores and DMs and retains balances. Enabling it does not award points for old reviews.
