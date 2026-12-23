# Admin access

Nujijushi has one **owner** token and any number of optional **named admin** accounts with scoped permissions. The Telegram bot's roles and the Mini App's sign-in are separate systems; see [Limits](#limits) below.

## Owner token

The owner token is the `[web] token` value from `config.toml`, or `NUJIJUSHI_UI_TOKEN` when that environment variable is set. `nujijushi init` generates it; keep it private. It has every permission, can manage named admins and bot users, and is not stored in the database, so it never appears in the named-admin list and cannot be disabled or revoked there.

Signing in with the owner token sets a stateless cookie derived from the token. Changing the token invalidates existing owner cookies. The owner can also call the admin API with `Authorization: Bearer <owner token>`; see the [Admin API](../using/admin-api.md#authentication-csrf-and-permissions).

Changing the owner token in `[web] token` / `NUJIJUSHI_UI_TOKEN` and restarting invalidates existing owner cookies and owner bearer access, but does not remove named admins.

## Named admins

Open **Access** in the desktop admin (owner only) to manage named admins:

1. Choose **Create admin**, enter a label, and select permissions. The new token is shown once with a copy button and a warning; it cannot be shown again and only its hash is stored. If you lose it, disable that admin and create another.
2. The **Named admins** table lists each account's label, permissions, status, active session count, creation time and last use.
3. **Disable** blocks sign-in and bearer use immediately and revokes active browser sessions. **Enable** allows the token to be used again, but sessions revoked by disabling stay revoked.
4. **Revoke sessions** signs the admin out of every browser session without disabling its token. The account can sign in again with the same token.

Labels are trimmed and limited to 100 characters. Permission names are validated; unknown names are rejected. Named admin tokens are random 32-byte values shown once, stored only as a blake3 hash, and never logged or included in the admin list. The owner token is not listed or manageable here.

Named admins can sign in through the desktop login form or call the API with `Authorization: Bearer <named token>`. Browser sessions use an HttpOnly cookie, have a per-session CSRF value, and expire after 30 days of inactivity. A named bearer token has no server-side session; its CSRF value is returned by `GET /api/v1/session` and invalidated only by disabling the admin. See the [Admin API](../using/admin-api.md#authentication-csrf-and-permissions) for the exact request and response contracts.

## Permissions

Permissions are independent; the owner has all of them. Every read screen and read API requires `view`, and the desktop admin shows a clear access-denied message when a screen is not permitted.

| permission | what it allows in the UI and API |
|---|---|
| `view` | Open admin screens and read posts, artists, channels, queues, jobs, imports, sources, duplicates, watches, recurring rules and settings. Semantic search and similar posts are reads. |
| `import` | Submit imports and retry failed import jobs. The **Import** screen is available only with this permission. |
| `curate` | Review and edit posts, tags, artwork, artist profiles/accounts/groups/merges, watches, duplicate rules and recurring-media rules; run tag or rating suggestions; reindex visual checks. |
| `queue` | Add a post to a queue, hold the first post for preview, and pin, skip, requeue or remove queue entries. |
| `publish` | Publish now (channel or queue item) and flush a channel queue. |
| `channels` | Create, edit, preview-confirm, schedule, pause/resume or delete channels. |
| `storage` | Upload pending mirrors and reclaim, clean up or clear rejected media. |
| `settings` | Save archive defaults. Editing `config.toml` in Settings → Configuration and reviewing or retraining the approval model in Settings → Approval model are owner-only, not granted by this permission. |

The desktop admin mirrors these rules: navigation hides screens the account cannot use, owner-only **Access** and **Users** links are hidden from named admins, a route guard shows a clear message for a blocked screen, and action forms show a read-only note with disabled controls when the account lacks the required permission. The server enforces the same permissions and remains authoritative; a script or a hand-crafted request cannot bypass the UI.

Owner-only actions are managing named admins (**Access**), Telegram bot users (**Users**), editing `config.toml` (**Settings → Configuration**), and viewing or retraining the approval model (**Settings → Approval model**). All other named-admin accounts are limited to their selected permissions even if they have every listed permission.

## Limits

Named admins are for the desktop admin and admin API only. They do not grant any extra Telegram bot commands or Mini App access:

* **Telegram bot roles** still come from `[access] admins`, the `users` table role, `[access] guests`, and `public`, in that order. Managing named admins does not change those roles. See [Telegram bot](bot.md).
* **Telegram Mini App sign-in** still resolves the Telegram user through those same role rules. Mini App admins keep the full admin app and guests keep Browse; disabling a named admin does not affect a Telegram admin's 12-hour stateless app session.
* The **mobile app UI** keeps its existing full navigation and does not hide controls by named-admin permissions. If a named admin signs in there with a browser cookie, server permission checks still apply to its API calls; use the desktop admin for a permission-aware experience.
* **Users** (bot users and guest quotas) is owner-only in the desktop UI and API. Named admins never see or manage Telegram bot roles.

See [Admin UI](../using/admin-ui.md#admin-access-and-permissions) for the screen workflow and [Admin API](../using/admin-api.md) for scripted management.
