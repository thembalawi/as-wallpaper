#!/usr/bin/env bash
# Checks what crates.io gets: the file list `cargo package` would upload and
# the .crate it wrote. Fails on any file outside the allowed set, on a missing
# required file, and on a packaged Cargo.toml that is not this crate at this
# version. Run it after `cargo package --locked`, from anywhere in the repo.
#
#   scripts/check-package.sh [--allow-dirty]
#
# Extra arguments go to `cargo package --list`; pass --allow-dirty to check a
# tree with uncommitted changes (cargo package then needs it too).
set -euo pipefail

cd "$(dirname "$0")/.."

name=as-wallpaper
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
if [ -z "$version" ]; then
	echo "error: no version in Cargo.toml" >&2
	exit 1
fi

allowed() {
	case "$1" in
	src/* | Cargo.toml | Cargo.toml.orig | Cargo.lock | README.md | LICENSE | .cargo_vcs_info.json) return 0 ;;
	*) return 1 ;;
	esac
}

# Forward slashes on every system: cargo prints backslashes on Windows.
list=$(cargo package --list --locked "$@" | tr -d '\r' | tr '\\' / | LC_ALL=C sort)
status=0
while IFS= read -r file; do
	if ! allowed "$file"; then
		echo "error: $file would be published; only src/**, Cargo.toml, Cargo.lock, README.md and LICENSE belong in the crate" >&2
		status=1
	fi
done <<<"$list"
for required in Cargo.toml Cargo.lock README.md LICENSE src/lib.rs; do
	if ! grep -qxF "$required" <<<"$list"; then
		echo "error: $required is missing from the package" >&2
		status=1
	fi
done

# The .crate cargo package wrote. Relative path: GNU tar reads a drive letter
# as a remote host.
crate="${CARGO_TARGET_DIR:-target}/package/$name-$version.crate"
if [ ! -f "$crate" ]; then
	echo "error: $crate not found; run cargo package --locked first" >&2
	exit 1
fi
prefix="$name-$version/"
contents=$(tar -tzf "$crate" | tr -d '\r' | LC_ALL=C sort)
if [ "$contents" != "$(sed "s|^|$prefix|" <<<"$list")" ]; then
	echo "error: $crate does not hold exactly the files cargo package --list names" >&2
	diff <(sed "s|^|$prefix|" <<<"$list") <(echo "$contents") >&2 || true
	status=1
fi

# The normalized Cargo.toml crates.io reads: [package] name and version.
manifest=$(tar -xzOf "$crate" "${prefix}Cargo.toml" | tr -d '\r')
field() {
	awk -v key="$1" '
		/^\[/ { section = $0 }
		section == "[package]" && $1 == key && $2 == "=" { gsub(/"/, "", $3); print $3; exit }
	' <<<"$manifest"
}
if [ "$(field name)" != "$name" ] || [ "$(field version)" != "$version" ]; then
	echo "error: the packaged Cargo.toml is $(field name)@$(field version), expected $name@$version" >&2
	status=1
fi

if [ "$status" = 0 ]; then
	echo "$crate: $name@$version, $(wc -l <<<"$list" | tr -d ' ') files"
	echo "$list"
fi
exit "$status"
