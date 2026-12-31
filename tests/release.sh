#!/bin/sh
# A release's files, installed as examples/keep.toml says and run by a keeper:
#
#   nix build .#release && nix develop .#test -c tests/release.sh result
#
# The commands are taken from its comment and run as they are, in a home of the test's, but for where they
# download from: the folder given. What they put there is what the keepers of tests/commands.rs then run.
set -eu
files=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
fail() { echo "FAILED: $*" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
url=https://github.com/colinrozzi/store-ntwk/releases/download/v$version
# the comment's indented lines
sed -n '/^\[/q; s/^#   //p' examples/keep.toml > "$home/said"
grep -qxF "from=$url" "$home/said" || fail "examples/keep.toml doesn't download from $url"
sed "s|^from=.*|from=file://$files|" "$home/said" > "$home/install"
cat "$home/install"

HOME=$home sh -eu "$home/install"
package=$(sed -n 's/^package = "~\(.*\)"$/\1/p' examples/keep.toml)
got=$home${package%/*}
[ "$home$package" = "$got/store-app.wasm" ] && [ -f "$home$package" ] || fail "nothing at ~$package, where the list says"
[ "$(ls "$got")" = "$(ls "$files")" ] || fail "not all of the release's files: $(ls "$got")"

echo "== a file that isn't the release's is noticed"
mkdir "$home/wrong"
cp "$files"/* "$home/wrong"
chmod -R u+w "$home/wrong"
echo >> "$home/wrong/store-core.wasm"
sed "s|^from=.*|from=file://$home/wrong|" "$home/said" > "$home/install"
if HOME=$home/other sh -eu "$home/install"; then fail "it took a wrong store-core.wasm"; fi

echo "== keepers run it"
STORE_APP=$got cargo test --release --test commands under_a_keeper | tee "$home/tested"
grep -q '^test result: ok. [1-9]' "$home/tested" || fail "no test ran, or it failed"
echo "ok: v$version"
