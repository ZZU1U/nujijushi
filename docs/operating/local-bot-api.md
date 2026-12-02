# Local Bot API

By default nujijushi talks to the official Bot API at `https://api.telegram.org`. Set
`[telegram] api_url` to use a self-hosted
[telegram-bot-api](https://github.com/tdlib/telegram-bot-api) server instead. Publishing,
the bot interface, Telegram imports and the webhook all keep the same code path; only the
endpoint changes.

## What a local server changes

Run the server with `--local` to enable:

* uploads up to 2000 MB (the cloud API allows 50 MB for videos and documents);
* downloads without a size limit (the cloud API allows 20 MiB per file);
* absolute local paths in `getFile` responses;
* HTTP webhook URLs and any webhook port, so no public HTTPS endpoint is needed.

Without `--local`, the server keeps the cloud limits.

## Run the server

```bash
telegram-bot-api \
  --api-id "$TELEGRAM_API_ID" \
  --api-hash "$TELEGRAM_API_HASH" \
  --local \
  --http-ip-address 127.0.0.1 \
  --http-port 8081 \
  --dir /var/lib/telegram-bot-api
```

The example binds HTTP to loopback. For another host or container, use a trusted private
network or a TLS reverse proxy; do not expose the raw HTTP service publicly. Telegram
imports in `--local` mode also need the server's data directory visible at the same
absolute path in nujijushi (see [Shared filesystem](#shared-filesystem)); uploads over
the API do not require a shared filesystem.

## Configure nujijushi

```toml
[telegram]
bot_token = "123456789:ABCdefGhIJKLMNoPQRsTUVwxyZ"
api_url = "http://127.0.0.1:8081"

[limits]
# Opt into large original uploads only when the server uses --local.
max_upload_bytes = 2000000000
```

Or set `NUJIJUSHI_TG_API_URL`. The value is only the base endpoint:
`http(s)://host[:port][/base-path]`. A query string, a fragment and credentials in the URL
are rejected, and trailing slashes are removed. `https://api.telegram.org` is recognized as
the official cloud endpoint, so loading it explicitly does not change any limit. Do not
paste a request URL that already contains `/bot<token>/…` or `/file/bot<token>/…`; those
are rejected so the token cannot end up in `doctor` output or a log.

`nujijushi doctor` prints a `telegram endpoint` line (`official cloud API` or `custom …`)
and still authenticates the token against the configured server.

## Move a bot off the cloud

A bot token has one update queue, so log the bot out of the cloud before pointing it at a
local server. Otherwise the cloud keeps updates the local server never sees.

1. Stop nujijushi.
2. Deregister the bot: `curl "https://api.telegram.org/bot$TG_BOT_TOKEN/logOut"`.
3. Start the local server, set `api_url`, then start nujijushi.

Use a shell where the token is already an environment variable and avoid pasting the real
token into shell history. Moving between two local servers works the same way: log out of
the first server, or delete the webhook and move its bot subdirectory to the new server's
data directory as described in the telegram-bot-api README.

## Reverse proxy and base paths

teloxide appends `/bot<token>/<method>` for API calls and `/file/bot<token>/<path>` for
downloads. A base path therefore has to preserve both suffixes. For nginx:

```nginx
location /tba/ {
    proxy_pass http://127.0.0.1:8081/;
}
```

```toml
[telegram]
api_url = "https://example.com/tba"
```

The bot token travels in the request path (`/tba/bot<token>/getMe`), so a reverse proxy
that logs full request URIs will record it. Redact the `/bot…` segment in that access log.
nujijushi itself never logs the endpoint's token.

## Shared filesystem

In `--local` mode `getFile` returns an absolute path instead of a relative one, and
nujijushi copies that file directly. The Bot API server and nujijushi must therefore see
the same path: run them on the same host, or mount the server's data directory at the same
absolute path in the nujijushi container. If the file is not readable, the import fails
with a message that names the file but redacts the directory (the server's path can
contain the bot token). Either share the directory or run the server without `--local`
(and lose the local limits).

Bot API transfers are streamed and capped at the endpoint's limit: downloads go to
`staging/` and uploads are read from disk. Archiving an imported file is a separate step;
the content-addressed ingest currently reads it into memory to hash and probe it, so peak
memory can be comparable to the file size. Disk use is two copies: the server's and the
archive's.

## Limits

`[limits] max_upload_bytes` remains the operator's ceiling (52,428,800 bytes, 50 MiB, by
default). The endpoint caps it further:

| endpoint | video/document upload | Telegram-import download |
|---|---|---|
| official cloud | 50,000,000 bytes | 20 MiB per file |
| custom `api_url` | `max_upload_bytes`, at most 2,000,000,000 | 2,000,000,000 bytes per file |

Photos keep the 10,000,000-byte Telegram limit and the
[Fit to Telegram](../using/telegram-limits.md) behavior, whatever the endpoint. Raise
`max_upload_bytes` when a local server should accept larger videos; the publisher checks
the effective limit before it takes a queue lease.

## Webhook

With `[bot] mode = "webhook"`, a local server in `--local` mode accepts an HTTP URL and any
port. When nujijushi and the server share a host, point `webhook_url` at the web bind:

```toml
[bot]
mode = "webhook"
webhook_url = "http://127.0.0.1:8788"
```

Otherwise use a URL the server can reach. The local server forwards updates to that URL;
Telegram itself no longer needs to reach it.

## Troubleshooting

* `nujijushi doctor` fails `telegram api`: check `api_url`, and remember the bot has to be
  logged out of the cloud first.
* Downloads fail with `cannot read local Bot API file`: the two processes do not share
  the path; see [Shared filesystem](#shared-filesystem).
* Uploads still fail at 50 MB with a custom endpoint: confirm the server was started with
  `--local`, then raise `[limits] max_upload_bytes`.
