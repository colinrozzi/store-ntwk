# store-ntwk

Bytes by hash, kept in at least n copies across a ntwk's members, so they can be had from whoever is up. The design is
[docs/design.md](docs/design.md), and what was decided is in [PRINCIPLES.md](PRINCIPLES.md).

```sh
./build.sh                                  # needs nix, nothing else (see Building)
store-ntwk keep                             # on each machine, a node that stays up (or a keeper runs it: below)
store-ntwk me --node                        # its key

store-ntwk new ours --member <key> --member <key> --member <key>       # keeps 2 copies of each thing
store-ntwk put counter.wasm                 # done once a member holds it. It says the sha256
store-ntwk ls                               # what's put, how many copies count, and who holds them
store-ntwk get <sha256> -o counter.wasm     # here, or on any machine that syncs with this one
```

## How it keeps n copies

- **Whoever has bytes puts them**: an event with their hash, their size and the hash of each 64 KiB of them. Anyone may;
  it needn't be a member.
- **A member that has them says it holds them**, once it has checked their hash.
- **That's a copy once another member has seen it.** Every few seconds a member asks another it's connected to for one piece,
  at random, of each thing that one says it holds and that no one has seen for a while. For the ones it's given right, it
  writes a check. A copy counts while its last check is less than a day old (a setting).
- **When there are too few, any member with room takes one**, at random: it gets the pieces from whoever has them, checks the
  hash, and says it holds them. Nobody is told to, and two may at once: more than n is fine.

So a machine that goes away stops counting a day later at the most, and another takes its place. When it's back it's seen
again, and counts again. A member that finds a piece it said it holds gone, or damaged, gets it again.

It's against failure, not an attacker, and nothing is ever deleted.

## Commands

| command | |
|---|---|
| `me` | your key (`--as`: that identity's). `--node`: the key of the node that stays up here, to be a member by |
| `new <name> [--member <node's key>]... [--copies <n>]` | start a store ntwk. A machine mostly has one. It keeps 2 copies of each thing, if not said |
| `follow <id>` | have someone else's, by its id |
| `member <node's key>` | as its creator, make a node a member |
| `remove <node's key>` | and no longer: its copies don't count from then on |
| `ls` | what's put, how many copies of it count now, and who holds it |
| `put <file>` | have a file's bytes kept. It's done once a member holds them; `ls` says when there are enough |
| `get <sha256> [-o <file>]` | fetch bytes, and write them to a file. Without `-o` they're only kept here |
| `keep [--follow <id>] [--room <50G>] [--lately <12h>]` | stay up, and do a member's part if it's one |

- `--in <name|id>` says which store ntwk, if you have more than one; `--json` prints the answer as JSON;
  `--timeout <seconds>` is how long to wait, 60 if not said.
- `--as runner` and `--as coordinator` sign as this machine's agent runner, or the session that hands out work to
  agents, with their keys, as in ntwk-tickets.
- Exit codes: 0 done; 1 it failed, and stderr says why; 2 asked wrongly; 3 no other node is up that would have what's
  written, and nothing was; 124 timed out, and stderr says at what.
- One thing is 800 MB at the most.

Each command is a node of its own for a moment, as in pack-registry. Its bytes are in the same folder as those of
the node that stays up in this home.

`ls` counts by this machine's clock, and as if a check counted for a day, whatever a keeper's list says.

## Under a keeper

A keeper runs the app without its host, from four files: `store-app.wasm`, the root; `ntwk-node.wasm` and
`store-core.wasm`, the packages it spawns; and `ntwk-node.toml`. Each
[release](https://github.com/colinrozzi/store-ntwk/releases) has them, with a `.sha256` each: no Nix.
[examples/keep.toml](examples/keep.toml) starts with the commands that get them, and the rest of it is for the
keeper's list, `~/.config/keeper/keep.toml`. Add it, and start the keeper again, as it reads its list once.

It has three settings, the last three of `args`: a store ntwk to follow, how much room it may take, and how long a check
counts. That last should be the same on every member: one that has it shorter takes copies the others think there are
enough of.

One keeper has one `ntwk-node`, so its apps have to be built with the same ntwk (their flake.locks): it refuses a list
with two.

**One store node a machine.** Two on one disk are two members, and would be two copies that go at once.

### Another machine

Nodes find each other in a folder, `$NTWK_PEERS/store` (`~/.local/share/ntwk/peers/store`): each file in it is an
address to sync with. For a node on another machine, forward a port to where it syncs, and list your end of that:

```sh
ssh -N -L 7905:127.0.0.1:7805 box                                # or one more -L on a tunnel you have
echo 127.0.0.1:7905 > ~/.local/share/ntwk/peers/store/box        # on this machine only
```

One direction is enough for two. **A member sees another's copies, and takes them from it, only if the two are connected**: a
piece is asked for through one node in between, but a check isn't. So connect every two members. A tunnel isn't
encrypted by the nodes, nor is what's kept: whoever can reach a node can read what's in it.

Your own nodes have each other's store ntwks. Someone else's node has yours once it's told to `follow` its id.

## Another app's bytes

An app on the same machine needn't call this one, or know anything of ntwks: it connects to where the store syncs (the list's
`sync`), and says these. Each is `<length>\n<payload>`; a hash is 64 hex:

```
put <hash> <size> <piece's hash> ...     I have these bytes: ask me for the pieces, and put them in the store ntwk
kept <hash>                              the store's answer: they're put, and here, or a member has a copy
ask <hash> <hops>                        either way: have you this piece? With hops 1, the store asks its peers too
bytes <hash> <data>                      the answer. No data: it's nowhere it could find
```

It gets other frames too, which are for nodes, and leaves them. The store node has to have one store ntwk, no more, for a
`put`. `kept` doesn't say that there are n copies yet. [bytes/](bytes/src/lib.rs) is a crate with all
of it and no I/O; pack-registry uses the same words.

An actor that may call the core has `ntwk:store/core` ([core/core.pact](core/core.pact)): `keep` and `put`, `fetch` and `piece`.

## How it's put together

As [pack-registry](https://github.com/colinrozzi/pack-registry) is: a process with one Theater runtime in it
(`src/runtime.rs`), or a keeper, runs one actor, the root, which spawns the rest with a share of its grant:

```text
store-app                   app/              granted in src/runtime.rs, or a keeper's list
  ├── ntwk-node             ntwk's node/manifest.toml: its store of events, and a key of its own
  └── store-core            core/manifest.toml: your key and its node's, the bytes folder, listening where it syncs
```

```
app/     the root actor: the tree above, and restarts
rules/   store-rules, a package: the events, which count, how many copies there are, the sync policy
bytes/   store-bytes, a crate with no I/O: pieces, the words about them, whom to ask next, and seeing others' copies
core/    the store core's entry: composed with store-rules, ntwk-sync, ntwk-peers, ntwk-causal, ntwk-client and
         ntwk-accepting into one actor, with store-bytes built in. A member's part is here
src/     the host: runtime.rs (the runtime and the root), lib.rs (App: running it, calling the core),
         main.rs (keep), oneshot.rs (the commands), names.rs
tests/   rules.rs, what counts and what's a copy, in several orders; core.rs, real nodes: one goes away and another takes its
         copy; commands.rs, the binary's commands, and three keepers; app.rs, the app from its wasms;
         release.sh, a release's files, got as examples/keep.toml says, under a keeper
```

A home has `bytes/`; `node/` and `lock`, `keep`'s or the keeper's; and `spare/1`, `spare/2`, ..., a node for each command
that runs at once. It's `$STORE_NTWK_HOME`, or `~/.local/share/store-ntwk`.

## Building

```sh
./build.sh                                             # target/release/store-ntwk: needs nix, nothing else
nix build                                              # the same, in result/bin/
nix develop .#test -c cargo test --release             # the tests, after ./build.sh
(cd bytes && nix develop .. -c cargo test)             # and those of finding bytes
```

The `test` shell has a keeper, and the app as nix builds it from what git tracks here: `git add` a new file first.
`tools/update-deps.sh` takes the newest ntwk and Theater; `tools/local-deps.sh on` builds with the ones checked out beside
this repo. Both work as in pack-registry, and so does CI (`.#ci`, `tools/ci-target.sh`).

To release, push a tag, `v` and Cargo.toml's version, which is also the one examples/keep.toml downloads (checked).
[release.yml](.github/workflows/release.yml) builds the files, tests them, and makes the release. The last of the tests, here:

```sh
nix build .#release && nix develop .#test -c tests/release.sh result
```

## Not yet

- What [docs/design.md](docs/design.md) puts off: who's reliable, hiding who holds what, encryption, deleting.
- Asking a member to show a copy through a node in between.
- More than one store ntwk for the bytes other apps put.
- Keeping the ntwk itself small. Each check is an event: some three to six a day for each member and each 256 things
  it holds.
