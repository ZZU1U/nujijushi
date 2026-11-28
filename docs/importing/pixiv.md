# Pixiv

Set `pixiv_backend = "native"` under `[import]` and restart nujijushi to use the Rust backend for individual illustrations, manga, and creator watches. It downloads all original pages and uses `[import] timeout_secs` and the shared proxy settings.

The backend uses guest access when `cookies/pixiv.txt` is absent. For restricted works, export your signed-in Pixiv session in Netscape format to that path and include an unexpired `PHPSESSID` cookie. Run `nujijushi doctor --offline` to check that the file can be read. To verify access, compare both backends on a public artwork, a signed-in restricted artwork, and a creator watch. Check page order, ratings, and post IDs.

The first native watch check fetches publication times for the creator's visible works. A new watch queues its configured initial batch, and an existing watch starts at its saved checkpoint. Later checks fetch the creator's artwork IDs and look up publication times only for IDs the watch has never seen. This includes older works that become visible after a session change. After two successful checks omit a pending work, the job reports it as deferred until the ID reappears. Archived copies are kept when works disappear from the profile.

Ugoira and other Pixiv URL types use gallery-dl. Set `pixiv_backend = "gallery-dl"` to switch existing imports and watches back to gallery-dl.
