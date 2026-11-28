# Common development and deployment commands.
#
# Run `just` to list recipes. A Linux build with Zig needs:
#   rustup target add x86_64-unknown-linux-gnu
#   cargo install cargo-zigbuild
#
# The binary always embeds the built web UI; every cargo recipe below depends
# on `web`, so the admin and mobile entries exist before build.rs runs.

webui := "webui"
linux_target := "x86_64-unknown-linux-gnu"

# Install frontend dependencies and build both entries.
web:
    npm ci --prefix {{ webui }}
    npm run build --prefix {{ webui }}

# Rebuild the frontend without reinstalling node_modules.
web-refresh:
    npm run build --prefix {{ webui }}

# Native debug build with the embedded UI.
build: web
    cargo build --locked
    @echo "binary: target/debug/nujijushi"

# Native optimized build with the embedded UI.
release: web
    cargo build --release --locked
    @echo "binary: target/release/nujijushi"

# Cross-compile a release for a VPS (defaults to x86_64-unknown-linux-gnu).
zigbuild target=linux_target: web
    NUJIJUSHI_REQUIRE_WEBUI=1 cargo zigbuild --release --locked --target {{ target }}
    @echo "binary: target/{{ target }}/release/nujijushi"

# Install the cross toolchain pieces used by `just zigbuild`.
zigbuild-setup:
    rustup target add {{ linux_target }}
    cargo install cargo-zigbuild --locked

# Format the Rust workspace.
fmt:
    cargo fmt --all

# Check formatting and run Clippy with warnings denied.
lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Run the Rust test suite.
test: web
    cargo test --workspace --locked

# Full local gate: build the UI, then format, lint, and test.
check: web
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

# Build the documentation site into book/ (needs `cargo install mdbook`).
docs:
    mdbook build

# Serve the documentation with live reload on http://127.0.0.1:3000.
docs-serve:
    mdbook serve

# Install the Chromium Playwright uses.
playwright-install:
    npx --prefix {{ webui }} playwright install chromium

# Run the browser suite against target/debug/nujijushi.
e2e: build
    npm test --prefix {{ webui }}

# Build the release install used outside a checkout.
install: web
    NUJIJUSHI_REQUIRE_WEBUI=1 cargo install --path . --locked

# Start the web UI and background jobs without scheduled publishing.
serve:
    cargo run --locked -- serve

# Start scheduling, the web UI, and the bot.
run:
    cargo run --locked -- run

# Create a new archive in the current NUJIJUSHI_HOME.
init:
    cargo run --locked -- init

# Check config, schema, access, storage, and external tools without network.
doctor:
    cargo run --locked -- doctor --offline

# Import a folder or URL.
import *targets:
    cargo run --locked -- import {{ targets }}

# Preview the next slots for a channel.
preview channel:
    cargo run --locked -- preview {{ channel }}

# Print the exact publish payload without sending.
push-dry channel:
    cargo run --locked -- push --channel {{ channel }} --dry-run

# Validate the configured storage sinks.
storage-test:
    cargo run --locked -- storage test

# Show what a mirror sync would upload.
storage-dry:
    cargo run --locked -- storage sync --dry-run

# Remove Cargo artifacts and the generated frontend bundle.
clean:
    cargo clean
    rm -rf {{ webui }}/dist
