# Admin API

The WebUI token from `[web] token` or `NUJIJUSHI_UI_TOKEN` can also authenticate the admin API. Send it with the `Authorization: Bearer` header over HTTPS or a local connection. For writes, first read `csrf` from `GET /api/v1/session` with the same authorization, then include it in the form body.

To import a post, submit `POST /api/v1/import` with the URL in `targets` and optionally set `reuse_active=true` to receive the existing job ID if an operator import of that URL is already pending or running. To add a watch, submit `POST /api/v1/watches` with `url`, `name`, and optionally `initial_batch` (default 10). `GET /api/v1/watches` lists them with a `source` key (`pixiv`, `fanbox`, `pawchive`, `twitter`, `bluesky`, `danbooru` or `gelbooru`) and the latest job. Include the configured base path before `/api/v1`.

The [browser extension](https://github.com/ZZU1U/nujijushi/blob/main/extension/README.md) uses this API to clip artwork URLs for batch import.
