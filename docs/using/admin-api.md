# Admin API

The WebUI token from `[web] token` or `NUJIJUSHI_UI_TOKEN` can also authenticate the admin API. Send it with the `Authorization: Bearer` header over HTTPS or a local connection. For writes, first read `csrf` from `GET /api/v1/session` with the same authorization, then include it in the form body.

To import a post, submit `POST /api/v1/import` with the URL in `targets` and optionally set `reuse_active=true` to receive the existing job ID if an operator import of that URL is already pending or running. To add a watch, submit `POST /api/v1/watches` with `url`, `name`, and optionally `initial_batch` (default 10). `GET /api/v1/watches` lists them with a `source` key (`pixiv`, `fanbox`, `pawchive`, `twitter`, `bluesky`, `danbooru` or `gelbooru`) and the latest job. Include the configured base path before `/api/v1`.

To fit an existing video for publishing, submit `POST /api/v1/posts/{post_id}/media` with `action=compress_video`, `media_id`, `gallery_version`, and `csrf` from the current post/session responses. A new request returns `202` with a `compress_video` job ID rather than encoding inside the request; a duplicate while another gallery edit is active returns `200` without creating another job. The job preserves the archived original and saves an MP4 publishing derivative only if the gallery revision still matches. Use `action=undo_compression` with the current `media_id` and `gallery_version` to restore the original. [Video fitting](telegram-limits.md#fitting-a-video)

The [browser extension](https://github.com/ZZU1U/nujijushi/blob/main/extension/README.md) uses this API to clip artwork URLs for batch import.
