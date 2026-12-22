# Telegram limits

Telegram imposes hard limits on what a bot can send. nujijushi can prepare publishing copies of images and videos while retaining the full originals in the archive.

## Media limits

* ≤ 10 items per media group; larger posts are split into several albums.
* The publisher sends videos individually and uses an ffmpeg-generated poster when available. The first item carries the post caption.
* Captions are capped at 1024 characters. `[limits] max_upload_bytes` defaults to 50 MiB, but cloud Bot API video uploads are conservatively capped at 50,000,000 bytes. Raising the setting alone does not raise Telegram's cloud limit.
* All outgoing files are checked before publishing or sending the first Telegram backup group. An oversized video cannot leave a partially published post simply because earlier images were small enough. Imports still retain oversized originals.
* Cloud Telegram imports cap downloads at 20 MiB per file. A configured [local Bot API server](../operating/local-bot-api.md) supports larger original uploads and downloads; photo limits remain unchanged.
* **Fit to Telegram** targets the 10,000,000-byte photo limit, a maximum combined width and height of 10,000 pixels, and a maximum aspect ratio of 20:1.
* `429 retry_after` is honoured; retries use exponential backoff with jitter.

Scheduled publishing leaves oversized or unavailable media queued with an actionable error note and continues to other ready posts, even beyond the first queue page. Once the media is fitted or restored, the post becomes eligible again. In a post gallery, a tile outside the limits has a red warning accent; hover or focus its warning badge for the reason. **Flush queue** skips posts with a pending gallery edit rather than stopping the whole flush; an explicit publish of oversized media reports the limit without sending any part of that post.

## Photo fitting on import

Set `auto_fit_telegram = true` under `[import]` to create a JPEG publishing copy for still JPEG, PNG, or WebP images that exceed Telegram's photo limits (or a lower `[limits] max_upload_bytes`). This applies to saved posts from manual imports, watched sources, and new guest submissions. Archiving a source without saving a post does not create publishing copies, and matching an existing guest suggestion does not change its gallery.

The original stays in the archive, so you can undo the compression in the post gallery, and `export --with-media` still contains the full original. If an image cannot be fitted, the import keeps it as-is, logs a warning, and continues fitting the other images. This setting skips animated images and videos; fit videos explicitly after import.

## Compressing after import

Open the amber top-right compression corner on a tile, or **Merge output options** when stitching panels. **Use exact JPEG quality** keeps the pixel dimensions and uses the quality you enter. **Fit to Telegram** starts with a quality ceiling of 85 and can lower it or reduce the dimensions to fit the photo limits. It may add white borders to very wide or tall images. JPEG fills transparency with white. **Undo compression** restores the original image or merged PNG.

Use **Compress all images** in the **Artwork** header to apply the same settings to the gallery in one job. It includes hidden still images and merged panels, and skips video and animated images. Each compressed image has its own **Undo compression** action in the same compression corner.

## Fitting a video

Open the amber compression corner on a local video tile and choose **Fit video to Telegram**. The request creates a background job; follow its progress in the gallery or **jobs**. It requires `ffmpeg` with the H.264 encoder and its sibling `ffprobe` executable. The job creates an H.264/AAC MP4 no larger than 50,000,000 bytes, or your lower configured upload cap. It preserves the full duration and aspect ratio, caps the long edge at 1920 pixels without upscaling, and may reduce quality considerably for a long video. It does not silently truncate the video to meet the limit.

The original stays in the archive. Publishing, share exports, and outgoing mirror copies use the fitted video. **Undo compression** restores the original, and re-fitting starts from the retained original rather than an already compressed copy. Unchanged source re-imports preserve the derivative. Restore remote-only originals before fitting them. A failed or stale job leaves the gallery unchanged; normal errors and cancellation clean up temporary encoding files. After a hard kill or power loss, abandoned `staging/fit-video-*` directories may need removal after all workers have stopped.

Explicit **Apply cleanup** can permanently remove retained originals, including full-size videos; keep a full backup first. [Undo-history cleanup](admin-ui.md#undo-history-cleanup)

If you need to send a 300–500 MiB original without quality loss, use a [local Bot API server](../operating/local-bot-api.md) and raise the configured upload cap. A manually fitted copy stays cloud-compatible even when a local server is configured. Before retrying an older failed send, check the channel and resolve any **unknown** partial delivery; fitting a video does not make it safe to resend messages that already went out.
