#!/bin/sh
# Build store-ntwk: the rules and the core's entry, composed with ntwk's packages into the store core;
# the root actor; then the store-ntwk binary that embeds them and a node.
#
# Needs nix. Runs in the flake's dev shell, which has ntwk's packages. With tools/local-deps.sh on,
# ntwk's and Theater's crates and ntwk's packages come from the checkouts beside this one.
# Output: build/store-core.wasm, target/release/store-ntwk
set -eu
cd "$(dirname "$0")"
local=$(tools/local-deps.sh args)
# always a fresh shell: one you're in may have another ntwk's packages
# shellcheck disable=SC2086
[ "${1:-}" = --in-shell ] || exec nix develop "$PWD" $local -c ./build.sh --in-shell
if [ -z "$local${NTWK_LOCAL_WASMS:-}" ] && [ -n "$NTWK_MISMATCH" ]; then
    echo "build.sh: $NTWK_MISMATCH" >&2; exit 1
fi
out=wasm32-unknown-unknown/release

# pack_types!(file = ...) doesn't tell cargo about its .pact file: touch so an edited one is read
touch rules/src/lib.rs core/src/lib.rs app/src/lib.rs
pids=
for d in rules core app; do
    (cd $d && cargo build -q --release --target wasm32-unknown-unknown) & pids="$pids $!"
done
for p in $pids; do wait "$p"; done
mkdir -p build
ntwk-compose -o build/store-core.wasm core/target/$out/store_core.wasm rules/target/$out/store_rules.wasm "$NTWK_WASMS/ntwk-sync.wasm" "$NTWK_WASMS/ntwk-peers.wasm" "$NTWK_WASMS/ntwk-causal.wasm" "$NTWK_WASMS/ntwk-client.wasm" "$NTWK_WASMS/ntwk-accepting.wasm"
cargo build -q --release
echo "built target/release/store-ntwk"
