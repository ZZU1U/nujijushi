# Development

nujijushi is a Rust workspace: the binary at the root and the source parsers in `crates/nujijushi-sources`. The admin UI is a Vite/React app embedded at build time, so build it before compiling the binary.

## Build and test

```bash
npm ci --prefix webui
npm run build --prefix webui
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The checkout includes a [`justfile`](https://github.com/ZZU1U/nujijushi/blob/main/justfile): `just check` runs the frontend build and all three Rust checks, and `just e2e` runs the Playwright suite. Cross-compiling a Linux release is `just zigbuild`.

### Live database tests

The default suite is hermetic and skips server database tests. To check the PostgreSQL and MySQL backends against disposable local servers:

```bash
NUJIJUSHI_TEST_POSTGRES_URL='postgres://nujijushi:secret@127.0.0.1:5432/nujijushi_test?sslmode=disable' \
NUJIJUSHI_TEST_MYSQL_URL='mysql://root@127.0.0.1:3306/nujijushi_test?sslmode=disable' \
    cargo test --workspace --locked
```

CI runs these suites against PostgreSQL 14 and 17 and MySQL 8.0 and 8.4. For a focused local run, use `cargo test --lib live_tests -- --nocapture` and `cargo test --test live_flows -- --nocapture` with the matching URL set. Set `NUJIJUSHI_REQUIRE_LIVE_DB=postgres,mysql` in automation so a missing URL fails instead of skipping its tests. The databases are treated as disposable: the tests create schema objects and leave rows behind.

## Documentation

The guides you are reading are an mdBook site built from `docs/`. The page order lives in [`docs/SUMMARY.md`](https://github.com/ZZU1U/nujijushi/blob/main/docs/SUMMARY.md).

```bash
mdbook build        # writes book/
mdbook serve        # live preview on http://127.0.0.1:3000
```

Install mdBook with `cargo install mdbook --locked`. `cargo test --test docs` fails when a page is missing from the summary, when a relative link points at a file that does not exist, or when a `#heading` anchor has no matching heading.

The [landing page](https://zx.ugo.si/nuji/) is a separate static site. Open `site/index.html` or serve just `site/` locally. Keep its asset links relative so it works under `/nuji/`. The [plain-text index](https://zx.ugo.si/nuji/llms.txt) links directly to the Markdown guides. When changing the [agent setup prompt](../getting-started/agent-setup.md), update the copyable version on the landing page too.

## Guides in the repository

- [Architecture](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md) — data model, request flows, concurrency, and the traps already paid for.
- [Working rules](https://github.com/ZZU1U/nujijushi/blob/main/AGENTS.md) — invariants, commit style, and the checklists for changing the code.

Both are plain markdown at the repository root so that agents and contributors read them without building this site.
