---
name: as-wallpaper-release
description: Prepare an as-wallpaper release. Use when the owner asks to publish, release, ship or cut a version, bump the version, write the changelog entry for a version, or asks how a release reaches crates.io. It covers the version bump and changelog commit, the release workflow, and the owner's first publish. It never publishes by itself.
---

# Releasing as-wallpaper

A release is one commit on `main` that changes `version` in `Cargo.toml`, carries the matching `Cargo.lock`, and adds the matching section to `CHANGELOG.md`. The release workflow does the rest after the owner's approval click. Never publish, tag, push or run `gh workflow run` unless the owner asks for exactly that.

## Decide

- A user-visible change (behaviour, API, a fix) needs a new version. Docs, CI, tests, `tools/` and refactors do not: merge them without a bump and the workflow skips with no approval request.
- SemVer from 1.0.0: a breaking change bumps the major, a feature the minor, a fix the patch.
- `tauri-plugin-wallpaper` and `electron-as-wallpaper` take the crate by path with `version` beside it; a release here is followed by a bump of that `version` there. Both release workflows check out this repository at the tag `v<version>` their `Cargo.toml` names, so the tag must exist before either releases on it.

## Prepare the commit

1. Run the Verify checks from `CLAUDE.md` until every one is green.
2. Run `cargo package --locked`, then `scripts/check-package.sh`. The list holds `src/**`, `Cargo.toml`, `Cargo.toml.orig`, `Cargo.lock`, `README.md`, `LICENSE` and `.cargo_vcs_info.json` only, and the packaged `Cargo.toml` is `as-wallpaper` at the new version. `cargo package --list` shows the same list without packing. The workflow runs the same script.
3. In one commit:
   - Set `version` in `Cargo.toml`; `cargo build` updates `Cargo.lock` to match, and both go in. Why: CI and the release build with `--locked`, which fails on a stale lock.
   - Add the section to `CHANGELOG.md` directly under the intro: `## <version> - <YYYY-MM-DD>` and one bullet per user-visible change, written for users. Why: the workflow cuts this section out by its exact heading and uses it as the GitHub Release notes. Never write `## v<version>` or a link in the heading.
   - Update `README.md` and the rustdoc if behaviour changed.
4. `target/` stays out of the commit (ignored).

## What the workflow does

`.github/workflows/release.yml` runs on a push to `main` that changes `Cargo.toml` or the workflow, and on manual dispatch.

- `version`: reads the manifest with `cargo metadata`, checks the name and that the version is a plain `x.y.z`, then asks crates.io. A version already on crates.io stops here, and so does every run while the crate is not on crates.io at all (the first publish is the owner's hand), so no doomed approval is ever asked. It fails when the version is not newer than crates.io's latest stable one.
- `build`: Windows, the pinned toolchain (the declared `rust-version`), with rustfmt on stable as in CI; the changelog gate, fmt, clippy, unit and doc tests, docs, the other targets, `cargo package --locked` and `scripts/check-package.sh`. It records its package file list and the commit as job outputs and the `.crate`'s sha256 and listing in the summary. No publish identity exists in this job.
- `check`: CI's Linux and macOS checks on the same pinned toolchain. Linux (`ubuntu-24.04`): the lab's packages, clippy, unit and doc tests, docs, and the x11 tests through `tools/lab/run.sh` in the four Verify variants. macOS (`macos-15`, arm64): clippy, clippy of the lib for `x86_64-apple-darwin`, unit and doc tests, docs. It packages nothing: the crate is the same files on every runner.
- `publish`: Windows, environment `crates-io`, which waits for the owner's approval, after `build` and `check`. Checks the pinned toolchain, that it is at the commit `build` inspected and that its package file list hashes the same, then exchanges the job's OIDC identity for a short-lived token (`rust-lang/crates-io-auth-action`) and runs `cargo publish --locked --no-verify`, so no build script runs while the token exists.
- `release`: tags `v<version>` and creates the GitHub Release from the changelog section. For a version published earlier it tags the commit crates.io recorded for that trusted publish; a version without that record (the hand-published first one) is never tagged by the workflow, only warned about.

## First publish (owner's hand)

The first version (1.0.0) has no trusted publisher yet: crates.io accepts one only for a crate that exists. Prepare it; the owner publishes. Pushing `main` before the publish is safe: while the crate is not on crates.io the workflow warns and stops without asking anything, and CI shows the commit green on all three systems.

1. From the release commit, with a clean tree: run the Verify checks, `cargo package --locked` and `scripts/check-package.sh`. Report the file list and the commit (`git rev-parse HEAD`).
2. When the owner asks, push `main`. Watch CI (`gh run watch`); the commit published is the last one with a green `ci` check. Record it: it is what gets tagged in step 6.
3. The owner creates a token at crates.io, Account Settings, API Tokens: expiry 1 day, scopes `publish-new` and `publish-update`, crate scope `as-wallpaper`. He runs one of these in his own terminal in this repo, at the recorded commit with a clean tree; the token never enters chat, files or shell history:
   - PowerShell 7: `$env:CARGO_REGISTRY_TOKEN = Read-Host -MaskInput 'crates.io token'; cargo publish --locked; Remove-Item Env:CARGO_REGISTRY_TOKEN`
   - Git Bash: `read -rs CARGO_REGISTRY_TOKEN && export CARGO_REGISTRY_TOKEN && cargo publish --locked; unset CARGO_REGISTRY_TOKEN`
4. If crates.io refuses the name, stop and ask the owner; never pick another name yourself.
5. The owner revokes the token, then adds the trusted publisher under `as-wallpaper`, Settings, Trusted Publishing: GitHub, owner `thembalawi`, repository `as-wallpaper`, workflow `release.yml`, environment `crates-io`, and ticks "Require trusted publishing for all new versions". crates.io documents no expiry for it, so it waits for the next release.
6. The owner tags the recorded commit in GitHub: Releases, Draft a new release, tag `v<version>`, target the recorded commit, title `v<version>`, notes from the `## <version>` section of `CHANGELOG.md`, which Claude writes to a file for him (`gh release` stays denied here). Never tag `main`'s head instead: it may have moved past the published commit. The dependents' releases need this tag.
7. No patch release is made just to prove the trusted publisher: the next real release goes through the workflow and uses it.

## Check afterwards

- `gh run list --workflow release.yml` and `gh run view <id>` show the run; the owner approves the `crates-io` environment in GitHub.
- `cargo info as-wallpaper` or `https://crates.io/api/v1/crates/as-wallpaper` reads the registry.
- An authentication error in `publish` points at the trusted publisher settings on crates.io. Only the owner can change them.
