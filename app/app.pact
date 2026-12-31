// store-ntwk's root actor: the app itself. Its host grants it everything the app may reach, and it
// spawns its children with a share of that (each from the manifest beside its actor):
//
//   store-app
//     ├── ntwk-node       (ntwk's node/manifest.toml)
//     └── store-core      (core/manifest.toml): given the node
//
// It monitors each child. When one ends, it starts it again, and what depends on it after it: a new
// node means a new core. If it can't, or has too often, it panics: without one of them it isn't the
// app, and whoever keeps it up can start it afresh. It passes its host's peer calls to whichever core is running.
//
// Any Theater host can run it (store-ntwk, src/runtime.rs, or a keeper): it needs the handlers
// self, rpc, message-server, random, timer, lifecycle, runtime (its children: the built-in packages
// ntwk-node and store-core, or wasms it's given, which a built_in_only grant refuses), filesystem
// (its files), keys (ntwk-me, ntwk-node-*) and tcp (listening where it syncs); one call of setup,
// whose arguments are text, or of setup-from, which takes the children's wasms too; and then
// ntwk:store/peers' add-peer, for each other core it hears of, and tick, every few seconds.

variant spawn-failure {
    bad-manifest(string),
    wasm-fetch(string),
    handler-registry(string),
    wasm-invalid(string),
    interface-mismatch(string),
    missing-interface(string),
    missing-metadata(string),
    init-failed(string),
    child-panicked(string),
    child-stopped(string),
    timeout(string),
    internal(string),
}

variant runtime-error {
    permission-denied(string),
    runtime-unavailable,
    actor-not-found(string),
    invalid-argument(string),
    spawn-failed(spawn-failure),
    internal(string),
}

// a peer: whose it is ("" until it has proved it), its node's key ("" until it has said it), and the store ntwks syncing
// with it
record connected {
    key: string,
    node: string,
    ntwks: list<string>,
}

imports {
    theater:simple/self {
        log: func(msg: string),
        self: func() -> string,
        panic: func(reason: string) -> result<_, string>,
    }
    theater:simple/rpc {
        call: func(actor-id: string, function: string, params: value, options: value) -> value,
    }
    theater:simple/runtime {
        spawn: func(manifest: string, init-state: option<value>, wasm-bytes: option<list<u8>>) -> result<string, runtime-error>,
        stop-actor: func(id: string) -> result<_, runtime-error>,
    }
    theater:simple/lifecycle {
        monitor: func(subject: string) -> result<_, string>,
    }
}

exports {
    theater:simple/actor.init: func(config: value) -> result<_, string>,

    // once, from its host: two folders, by full paths, for its node's store and for the bytes; where the core syncs (an
    // address); the name of another of your keys it may also write with, which its host has to have granted
    // (ntwk-runner, ...; "": none); the manifest its node runs with (ntwk-host's NODE_MANIFEST); and what may be "": the
    // id of a store ntwk to follow (none), how much this node may take, as in "50G" (as much as there is), and how long
    // a check counts, as in "12h" (a day). Answers the core's id
    ntwk:store/app.setup: func(node: string, bytes: string, sync: string, key-name: string, node-manifest: string, follow: string, room: string, lately: string) -> result<string, string>,
    // setup for a host that has no ntwk-node or store-core built in: with the wasm of each, which it's
    // started again from too. Whoever calls has found them (by their pack: names, say)
    ntwk:store/app.setup-from: func(node: string, bytes: string, sync: string, key-name: string, node-manifest: string, follow: string, room: string, lately: string, node-wasm: list<u8>, core-wasm: list<u8>) -> result<string, string>,
    // the core running now (a restart makes a new one)
    ntwk:store/app.core: func() -> result<string, string>,

    // passed to the core
    ntwk:store/peers.add-peer: func(address: string) -> result<_, string>,
    ntwk:store/peers.tick: func() -> result<_, string>,
    ntwk:store/peers.connected: func() -> result<list<connected>, string>,
    ntwk:store/peers.status: func() -> result<string, string>,

    // a child ended
    theater:simple/lifecycle-handlers.handle-actor-event: func(subject: string, event-type: string, data: list<u8>) -> result<_, string>,
}
