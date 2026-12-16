# as-wallpaper

Rust crate that turns a window into the desktop wallpaper: behind the icons, input and visibility events, recovery. The shared core of `tauri-plugin-wallpaper` and `electron-as-wallpaper`, which use it by path (`../as-wallpaper`). Windows, Linux (X11) and macOS; Rust 1.93 or newer.

## Structure

- `src/lib.rs`: the public API and its docs, including which thread each call needs.
- `src/geometry.rs`, `input.rs`, `visibility.rs`: pure logic shared by every system.
- `src/sys/` Windows, `src/linux/` X11, `src/macos/`; other targets return `Error::Unsupported` (`src/unsupported.rs`).
- `src/parity.rs`: every public function exists on every system; a new one goes into each `api.rs` and `unsupported.rs`.
- `tests/`: integration tests that open real windows. `tools/probe`: a desktop inspector, not published.

## Rules

- Dependencies only under a target `cfg`: `windows`, `x11rb`, the `objc2` family. No other crate.
- Comments only where the code cannot explain itself.
- Commit messages: one imperative line saying what and why.

## Test

- `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo test --lib` and `cargo test --doc`: no windows.
- `cargo test -- --test-threads=1`: adds the window tests; they open windows on the desktop.
- `cargo clippy -p as-wallpaper --lib --locked --target <t> -- -D warnings` for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `aarch64-pc-windows-msvc`.
- `cargo package --locked`, then `scripts/check-package.sh`.

## CI/CD

- `ci.yml`: Windows, Linux and macOS, each on Rust 1.93.0 and stable; the `ci` job is the required check on `main`.
- `release.yml`: a push to `main` that changes the version in `Cargo.toml` (with its `CHANGELOG.md` section) builds, checks, waits for approval on the `crates-io` environment, publishes through trusted publishing, then tags `v<version>` and creates the GitHub Release.
