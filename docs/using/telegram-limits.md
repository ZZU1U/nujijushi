# Telegram limits

Telegram imposes hard limits on what a bot can send. nujijushi works within them, and can prepare still images that would otherwise be rejected.

## Media limits

* ≤ 10 items per media group; larger posts are split into several albums.
* The publisher sends videos individually and uses an ffmpeg-generated poster when available. The first item carries the post caption.
* Captions are capped at 1024 characters. Imports warn when a file exceeds `[limits] max_upload_bytes` (50 MiB by default). Telegram imports cap downloads at 20 MiB per file.
* **Fit to Telegram** targets the 10,000,000-byte photo limit, a maximum combined width and height of 10,000 pixels, and a maximum aspect ratio of 20:1.
* `429 retry_after` is honoured; retries use exponential backoff with jitter.

## Photo fitting on import

Telegram rejects a photo above 10 MB, with width plus height over 10,000 px, or with an aspect ratio beyond 20:1. Set `auto_fit_telegram = true` under `[import]` to create a JPEG derivative during import when a still image exceeds those limits. The original blob stays in the archive, so the post gallery can undo the compression and `export --with-media` still contains the full original. Videos and animated images are not transcoded.

## Compressing after import

Open **Compress image** in a tile's corner menu, or **Merge output options** when stitching panels. **Use exact JPEG quality** keeps the pixel dimensions and uses the quality you enter. **Fit to Telegram** starts with a quality ceiling of 85 and can lower it or reduce the dimensions to fit the photo limits. It may add white borders to very wide or tall images. JPEG fills transparency with white. **Undo compression** restores the original image or merged PNG.

Use **Compress all images** in the **Artwork** header to apply the same settings to the gallery in one job. It includes hidden still images and merged panels, and skips video and animated images. Each compressed image has its own **Undo compression** action.
