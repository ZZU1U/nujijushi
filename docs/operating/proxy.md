# Outbound proxy

```toml
[proxy]
url = "socks5h://127.0.0.1:1080"   # or http://10.0.0.5:8080
no_proxy = "localhost,127.0.0.1"   # LAN storage stays direct
```

The proxy applies to outbound Telegram Bot API calls, WebDAV, S3-compatible sinks, the
`t.me` embed fallback, and optional Danbooru catalog lookups. `gallery-dl` receives the
proxy URL via `--proxy`. The local FoidFinder and rating detector connections use loopback directly.

* Schemes: `http://`, `https://`, `socks5://`, `socks5h://` (`socks5h` resolves DNS
  through the proxy — usually what you want when the resolver is poisoned).
* `NUJIJUSHI_PROXY` / `NUJIJUSHI_NO_PROXY` override the file, and with no `[proxy]` at all
  the HTTP client still honours the usual `HTTPS_PROXY`/`ALL_PROXY` variables.
* For **socks** proxies `gallery-dl` additionally needs PySocks:
  `pipx inject gallery-dl PySocks` (`nujijushi doctor` reminds you).
* `nujijushi doctor` builds the client and reports the proxy, so a typo fails there and
  not at the first publish.
