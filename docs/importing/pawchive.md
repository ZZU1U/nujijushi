# Pawchive

[Pawchive](https://pawchive.pw/) is a public archive of Patreon, FANBOX and Discord posts. nujijushi imports individual posts and follows creator pages through Pawchive's public API. Native post imports and creator watches need no cookie or gallery-dl.

Set `pawchive_backend = "gallery-dl"` under `[import]` to use the gallery-dl Pawchive extractor instead. The fallback needs gallery-dl 1.32.16 or newer; the container image includes it. A native error is reported as a normal import or watch failure; switch the backend and retry to use the extractor.

## Import

Paste an individual post URL (the braces stand for the numbers in the real link, so no example here can lead anywhere):

```text
https://pawchive.pw/patreon/user/{user_id}/post/{post_id}
https://pawchive.pw/fanbox/user/{user_id}/post/{post_id}
```

`www.pawchive.pw` and `pawchive.st` links are normalized to `pawchive.pw`.

A creator page URL imports every post from that creator. Even in native mode this bulk path uses gallery-dl, so keep gallery-dl available for it, or use a watch instead:

```text
https://pawchive.pw/patreon/user/{user_id}
```

Public posts and their files need no account. The native client uses `[proxy]` and the shared HTTP client. It stores images and videos. A ZIP attachment is downloaded and its image/video entries are extracted into the post; the ZIP itself is not archived, and any standalone images or videos in the same post are kept as well. Other attachments such as PSD, PDF and audio files are skipped. Metadata comes from the API: creator name and public id, title and description, tags, publication time, and the canonical post URL.

ZIP archives are unpacked in archive order; nested ZIPs are not unpacked again. Encrypted or corrupt archives are skipped with a post note, and oversized or unsupported entries inside an archive are ignored. The gallery-dl fallback does not unpack ZIP attachments; use native for archive posts. Some paid media is served through temporary links (`preview_only` files). The native import fetches fresh links from post detail and downloads them immediately. If the site has not imported a full file yet (the API reports `has_full: false`), image media falls back to Pawchive's preview thumbnail and the post note says **thumbnail only (full media missing)**. Re-import the post later to replace the preview if the full file appears; a watch may have already archived the preview version. If no image, video, thumbnail, or extractable archive entry remains, the import reports that the post has no downloadable media.

The saved post's gallery labels extracted media by ZIP and lets you [hide or restore each archive's entries](../using/admin-ui.md#zip-attachments-in-the-gallery) without keeping a second copy as a ZIP.

Large originals are retained even when they are too big for Telegram. For a 300–500 MiB video, use **Fit video to Telegram** in the post gallery to create a smaller publishing MP4 without replacing the original, or configure a local Bot API server to send the original. See [Telegram limits](../using/telegram-limits.md#fitting-a-video).

## Server etiquette

Pawchive's owner asks downloader tools to identify themselves rather than pretend to be a browser, start no more than one file request per second, and keep at most five downloads active. Native requests and gallery-dl's API and HTTP file requests identify nujijushi with its version and the [project contact URL](https://github.com/ZZU1U/nujijushi).

Native file downloads are deliberately more conservative: one active download, followed by at least a one-second pause. This covers originals, temporary links, preview thumbnails, ZIP files, and each redirect. Concurrent imports share the same limit; gallery-dl download processes also take that shared slot rather than each getting their own allowance.

For Pawchive only, gallery-dl is passed one-second file, request, and retry delays plus explicit session and HTTP downloader User-Agent overrides. These settings do not affect other sources. Gallery-dl follows redirects internally without pausing between hops, and videos it delegates to yt-dlp use that tool's own download/header behavior. Use native imports for the built-in per-file and redirect guarantees.

The shared limit applies within one running nujijushi process, not across separate CLI commands, containers, or other download tools. Avoid running parallel Pawchive downloaders against the same server. Pacing and time spent waiting for other downloads count toward a native import's timeout.

## Watch

Use a creator page, or paste a post link; a post link watches its creator:

```text
https://pawchive.pw/patreon/user/{user_id}
```

Watches run on the same daily schedule as other sources. The first check uses the configured first-check limit; later checks start at the saved publication-time checkpoint. Only posts with an image or video become pending items. A native watch needs no cookie; `pawchive_backend = "gallery-dl"` moves both imports and watch scans to the extractor.

## Ratings

Pawchive does not publish a rating. Imports default to **Questionable**, and tags with explicit signals are raised to **Explicit**. Review the rating before sending a post to a channel that rejects NSFW content; an operator can override it on the post page.

## Troubleshooting

- `Pawchive refused the request` or repeated timeouts: check `[proxy]` and try again later.
- `This Pawchive post has no downloadable image or video`: only an archive with no image/video entries, an audio attachment, or an expired preview-only link was available.
- `gallery-dl produced no media` with `pawchive_backend = "gallery-dl"`: upgrade gallery-dl to 1.32.16 or newer, or switch back to native.
