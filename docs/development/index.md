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

## Documentation

The guides you are reading are an mdBook site built from `docs/`. The page order lives in [`docs/SUMMARY.md`](https://github.com/ZZU1U/nujijushi/blob/main/docs/SUMMARY.md).

```bash
mdbook build        # writes book/
mdbook serve        # live preview on http://127.0.0.1:3000
```

Install mdBook with `cargo install mdbook --locked`. `cargo test --test docs` fails when a page is missing from the summary, when a relative link points at a file that does not exist, or when a `#heading` anchor has no matching heading.

## Guides in the repository

- [Architecture](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md) — data model, request flows, concurrency, and the traps already paid for.
- [Working rules](https://github.com/ZZU1U/nujijushi/blob/main/AGENTS.md) — invariants, commit style, and the checklists for changing the code.

Both are plain markdown at the repository root so that agents and contributors read them without building this site.
