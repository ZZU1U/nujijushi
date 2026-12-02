# Webhooks

By default, nujijushi uses long polling (`getUpdates`) over an outbound connection. Use webhook mode if your host can receive HTTPS from Telegram on port 443, 80, 88, or 8443. Behind CGNAT or a router that cannot forward those ports, keep `mode = "polling"`. Polling supports `[proxy]`.

The public HTTPS/port requirements below apply to Telegram's cloud Bot API. A [self-hosted Bot API server](local-bot-api.md#webhook) running in `--local` mode can instead deliver updates to an HTTP URL and port that it can reach, including a private network address; nujijushi still checks the webhook secret.

```toml
[bot]
mode = "webhook"
webhook_url = "https://bot.example.com"   # public HTTPS base URL
# webhook_secret = "optional; generated and stored in the database when empty"

[web]
bind = "127.0.0.1:8788"                   # stays loopback: the proxy talks to it
secure_cookies = true                     # TLS ends at the proxy
```

`nujijushi run` then registers `https://bot.example.com/tg/webhook` with Telegram and stops
polling; the endpoint lives on the admin web server and authenticates each delivery with
the `X-Telegram-Bot-Api-Secret-Token` header. Use a TLS-terminating reverse proxy in front of the bind address. The Caddy example forwards the webhook path and returns 404 elsewhere.

```
bot.example.com {
    handle /tg/webhook {
        reverse_proxy 127.0.0.1:8788
    }
    handle {
        respond 404
    }
}
```

The nginx example uses the same routing on port 8443.

```nginx
server {
    listen 8443 ssl;
    server_name bot.example.com;
    ssl_certificate     /etc/nginx/ssl/bot.example.com.crt;
    ssl_certificate_key /etc/nginx/ssl/bot.example.com.key;
    ssl_protocols TLSv1.2 TLSv1.3;

    location = /tg/webhook {                 # exact match: do not rewrite the path
        proxy_pass http://127.0.0.1:8788;    # 127.0.0.1, not localhost
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_buffering off;
    }
    location / { return 404; }
}
```

Include a non-default port in `webhook_url` (for example, `https://bot.example.com:8443`). A `curl -X POST` to `/tg/webhook` without the secret header should receive **403** from nujijushi.

Switching back to `polling` deletes the webhook on the next start (a leftover webhook would
otherwise swallow every update), and `nujijushi doctor` reports a mismatch between the
registered URL and your config. Webhook mode requires the web server — `nujijushi run --no-web`
refuses to start that way.

Serving under a URL prefix moves the endpoint; see [Configuration](../getting-started/configuration.md#serve-under-a-url-prefix).
