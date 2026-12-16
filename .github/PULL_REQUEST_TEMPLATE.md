<!-- One or two sentences: what does this change and why? -->

## Checklist

- [ ] `cargo fmt --all --check` is clean (`cargo fmt --all` ran last)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean
- [ ] `cargo test -- --test-threads=1` passes on Windows
- [ ] Docs updated if behavior changed (`README.md`, rustdoc)
- [ ] `CHANGELOG.md` gets an entry if the change is user-facing
- [ ] No new dependency (only the system bindings, each under its target `cfg`)
- [ ] A new public function also exists in `src/unsupported.rs`
