#!/bin/sh
# Put what nix has built where cargo looks, so the tests compile only this repo's own host and tests:
#
#   nix develop .#ci -c tools/ci-target.sh && nix develop .#ci -c cargo test --release
#
# The actors go where build.sh would put them: they're the release's files. The dependencies go in target/release,
# in place of what's there, so this is for CI's fresh checkout: ./build.sh is for working here.
set -eu
cd "$(dirname "$0")/.."
[ -n "${HOST_DEPS:-}" ] || { echo "ci-target: run it in nix develop .#ci" >&2; exit 1; }
[ -z "$NTWK_MISMATCH" ] || { echo "ci-target: $NTWK_MISMATCH" >&2; exit 1; }
[ ! -e target/release ] || { echo "ci-target: there's a target/release already" >&2; exit 1; }

install -Dm644 "$STORE_APP/store-app.wasm" app/target/wasm32-unknown-unknown/release/store_app.wasm
install -Dm644 -t build "$STORE_APP/store-core.wasm"
mkdir -p "$CARGO_HOME"
cp "$HOST_DEPS/config.toml" "$CARGO_HOME/"
zstd -dc "$HOST_DEPS/target.tar.zst" | tar -C target -x

# The tests' host, and nothing that host-deps has
cargo test --release --no-run --offline --locked 2>&1 | tee target/ci-compiled
again=$(sed -n 's/^ *Compiling \([^ ]*\) .*/\1/p' target/ci-compiled | grep -vxE 'store-ntwk|store-bytes' || true)
[ -z "$again" ] || { echo "ci-target: compiled again, though host-deps has them:" $again >&2; exit 1; }
grep -q '^ *Finished' target/ci-compiled || exit 1 # cargo's own failure: tee has hidden it
