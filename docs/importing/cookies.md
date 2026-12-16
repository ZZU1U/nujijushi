# Sources and cookies

nujijushi imports artwork URLs, local folders, and Telegram posts. Gallery sites go through `gallery-dl` by default. Pixiv, X, FANBOX, Patreon, Pawchive, and RedNote also have native importers that run inside nujijushi. Most public posts import without any cookie file.

## Cookie files

Try a public post first. If a site needs a login, export only that site's cookies in Netscape format into `$NUJIJUSHI_HOME/cookies/` (normally `~/.nujijushi/cookies/` or `data/cookies/` on the Docker host). **Treat the file like a password.** Keep it private and out of chat, issue reports and version control.

```
cookies/pixiv.txt      cookies/fanbox.txt      cookies/twitter.txt
cookies/patreon.txt
cookies/danbooru.txt   cookies/gelbooru.txt    cookies/artstation.txt
cookies/deviantart.txt cookies/bluesky.txt     cookies/tumblr.txt
cookies/rednote.txt
```

For these supported sites, the importer looks up the site filename first and then falls back to a file named after the exact host, such as `cookies/x.com.txt`. For `fanbox.cc` and creator subdomains, export the cookies from your signed-in FANBOX session to `cookies/fanbox.txt`. The export must include `FANBOXSESSID`. For Patreon, export the session to `cookies/patreon.txt` with an unexpired `session_id` for `.patreon.com`; the native client and the gallery-dl fallback share it.

`nujijushi doctor` reports each cookie file's age — refresh anything older than ~30 days. Public content (many sites) imports fine without cookies.

## Per source

| source | route | setup |
|---|---|---|
| Pixiv | gallery-dl, optional native backend | [Pixiv](pixiv.md) |
| FANBOX | gallery-dl for watches, optional native backend for single posts | [FANBOX](fanbox.md) |
| Patreon | native first, automatic gallery-dl fallback | no cookie for public posts; `cookies/patreon.txt` for supporter-only posts; [Patreon](patreon.md) |
| X | gallery-dl for profiles and guest access, optional native backend for single posts | [X](x.md) |
| RedNote | native | [RedNote](rednote.md) |
| Pawchive | native by default, gallery-dl fallback | no cookie needed; [Pawchive](pawchive.md) |
| Danbooru, Gelbooru, ArtStation, DeviantArt, Bluesky, Tumblr | gallery-dl | the cookie files above |
| local folders and Telegram posts | built in | [Your first import](../getting-started/quickstart.md) · [Telegram bot](../operating/bot.md) |

## Watching a creator

A watched feed re-checks an artist page or a newest-first tag search on a schedule and imports new posts. Most feeds use gallery-dl and the same cookie files as regular imports; native Pixiv and Pawchive feeds do not, and Patreon discovers natively first and falls back to gallery-dl when needed. See [Artist sources](watches.md).
