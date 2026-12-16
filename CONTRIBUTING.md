# Contributing to as-wallpaper

Thanks for helping. as-wallpaper is small on purpose: a Rust crate that turns any window into a desktop wallpaper, with one small set of system bindings per OS.

## Setup

- Rust 1.93 or newer, through [rustup](https://rustup.rs).
- The other targets: `rustup target add x86_64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin aarch64-pc-windows-msvc`.

## Checks

These pass before a pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --lib --locked
cargo test --doc --locked
cargo test --locked --test comments --test public_files   # the comment and public file checks
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
cargo check -p as-wallpaper --lib --locked --target <target>        # each of the targets above
cargo package --locked
bash scripts/check-package.sh                 # the packaged file list, name and version
```

`cargo package` and `scripts/check-package.sh` take `--allow-dirty` before a commit. CI runs the same checks on each system it builds for. Run `cargo fmt --all` last, after every edit.

## Running

```sh
cargo test -- --test-threads=1                # also the integration tests: they open windows on your desktop
cargo run --example raw -- 30                 # a plain window as wallpaper for 30 s, printing every event
cargo run -p probe -- tree                    # the desktop's window tree and mode
```

## Rules

1. **Platform-neutral API.** Public types and functions, and the pure modules (`geometry.rs`, `input.rs`, `visibility.rs`), know no OS. OS code lives in its own module behind `cfg`. A new public function goes into every OS module's `api.rs` and into `src/unsupported.rs` (returning `Error::Unsupported`), so dependents build on every system.
2. **Few dependencies.** Only the system bindings, each under its target `cfg`: `windows` on Windows, `x11rb` (pure-Rust connection) on Linux, the `objc2` family on macOS. Add no other crate.
3. **The owner thread never blocks (Windows).** It never sends a message to a host window or explorer, and never calls `SetParent`, `SetWindowLongPtr` or a synchronous `SetWindowPos` on them; it posts. A send there can deadlock the host.
4. **No raw input (Windows).** Mouse and keyboard come from low-level hooks that observe and never swallow. Raw input is one registration per process and would break the host's own.
5. **One support sentence.** The sentence near the top of `README.md` on which systems the crate runs on is the maintainer's; a pull request leaves it as it is.

## Tests

- Pure logic gets unit tests over plain structs, in the module it tests.
- `tests/` holds integration tests on the live desktop: they create small real windows and destroy them before they return. Keep them short.
- A test that moves the cursor, clicks, toggles the desktop icons, changes the wallpaper or restarts explorer is `#[ignore]` with its reason, and runs only by hand: `cargo test -- --ignored --test-threads=1`.

## Docs

A behaviour change updates the rustdoc, `README.md` when the README mentions it, and `CHANGELOG.md` when users see it. The API reference is the rustdoc: `cargo doc --no-deps --open`; there is no docs.rs page yet.

## Commits and pull requests

One imperative line saying what and why. Keep a pull request to one change.
