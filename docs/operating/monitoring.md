# Health and metrics

Both endpoints are public and stay outside the token auth, so keep the port on loopback or restrict the paths at your reverse proxy.

## Liveness

`GET /healthz` is a public liveness endpoint. With a URL prefix, place that prefix before `/healthz`. The JSON includes the package version, the full Git commit ID in `revision`, and a `dirty` flag for local edits at build time. Git fields are `null` when the checkout metadata is unavailable. Build systems without a Git checkout can set `NUJIJUSHI_BUILD_REVISION` and `NUJIJUSHI_BUILD_DIRTY` at compile time. The response is marked `no-store` so each check identifies the currently running binary.

## Prometheus metrics

`GET /metrics` provides Prometheus text metrics for build information, posts, channels, queue depth, recent jobs, and storage mirrors. It is accessible without a session. Bind the UI to loopback or restrict this path at the proxy if the port is reachable from outside.

With `[web] base_path`, both live under the prefix: `/archive/healthz` and `/archive/metrics`.
