// A store ntwk's rules: what its events say, which of them count, how many copies there are of what's put in it,
// and who it syncs with. A package: the store core links it with ntwk-sync (to which it gives ntwk:sync/app),
// ntwk-causal (which hands it events after their parents), ntwk-client (its node) and ntwk-accepting (which writes
// what this node accepts).
//
// The bytes aren't in the ntwk: they go by their sha256, and bytes/ says how they travel. The events' bodies (a <key>
// is `ed25519:` and 64 hex, a <hash> `sha256:` and 64 hex):
//
//   kind store\nname <name>\nnonce <n>\ncopies <n>\n[member <key>\n...]
//                                          the genesis: how many copies are kept of each, and its first members
//   kind member\nkey <key>\n               its creator: this node is a member
//   kind remove\nkey <key>\n               its creator: it no longer is
//   kind put\nhash <hash>\nsize <n>\npiece <hash>\n...
//                                          anyone: keep these bytes. A piece is each next 64 KiB of them
//   kind hold\nbytes <hash>\n...           a member: I have these, and have checked their hash
//   kind check\nof <key>\nbytes <hash>\n...
//                                          a member: I asked this other node for a piece of each of these, and it
//                                          gave me the right ones
//
// Each says, too, when its author wrote it: `time <ms>\n`, in ms since 1970, after its kind.
//
// What counts is judged by what its author had seen, the events it descends from, and nothing else, so every node
// judges it alike, whenever it arrives, and once. An author is a member if, of what it had seen, the last word on
// that is that it is. One of each at the same moment is a remove. A member goes by its node's key, which signs its
// holds and checks; the rest is signed by a person, or by another of their keys.
//
// How many copies there are isn't one of those things: it depends on the time. It's worked out by whoever asks, from
// what counts. A copy is a node's, one that's a member and says it holds the bytes, and it counts only while another
// member's check has lately seen it: by the time that check says, and this node's clock. "Lately" is this node's
// setting.
//
// What's accepted is written as a ntwk of this node's own (ntwk's accepting/README.md), which isn't synced: whoever has
// the store ntwk works it out.
//
// It syncs, whole and under its id, with whoever asks: two nodes that both have it, or follow it, sync it. A node takes
// up all that my other nodes have, and of anyone else's what it was told to follow.
//
// Ids, keys and hashes are named with their algorithm in events and by the node. The protocol wants bare hex, and
// callers are given it: they're 64 hex in all of these exports.

record store {
    id: string,
    name: string,
    author: string,
    // how many copies are kept of each
    copies: u32,
    // the member nodes now, by their keys
    members: list<string>,
    // the events that count so far
    events: u32,
    // false while it's being followed and its genesis hasn't arrived
    here: bool,
}

// a node that says it holds some bytes
record holder {
    node: string,
    // when another member last saw that it does, in ms since 1970: 0 if none has
    seen: u64,
    // it's a member, and that's lately
    counts: bool,
}

// bytes that are put in a store ntwk
record blob {
    ntwk: string,
    hash: string,
    size: u64,
    pieces: list<string>,
    // who put them first (or one of them, if several did at once), and when, by its word
    author: string,
    time: u64,
    holders: list<holder>,
    // how many of those count now
    copies: u32,
}

// a copy to be seen: the bytes, and one piece of them, at random
record due {
    ntwk: string,
    hash: string,
    piece: string,
}

// ntwk-sync's (../ntwk/sync/package/sync.pact)
record stored-event {
    id: string,
    scopes: list<string>,
}

record fingerprint {
    sum: string,
    count: u64,
}

record event-file {
    id: string,
    file: list<u8>,
}

// ntwk-client's (../ntwk/client/client.pact)
record event {
    id: string,
    author: string,
    sm: string,
    genesis: bool,
    parents: list<string>,
    body: list<u8>,
}

record stored {
    pos: u64,
    id: string,
    sm: string,
    author: string,
    parents: list<string>,
}

record notification {
    watch: string,
    stored: list<stored>,
}

record node-key {
    name: string,
    key: string,
}

record accepted {
    event: string,
    follows: list<string>,
}

// ntwk-causal's (../ntwk/causal/package/causal.pact), whose `event` this is
record given {
    id: string,
    ntwk: string,
    parents: list<string>,
    waits-for: option<list<string>>,
}

record place {
    depth: u32,
    id: string,
}

record waiting {
    id: string,
    parents: list<string>,
}

// what a watch notification changed
record noted {
    // the new events, for ntwk-sync to push
    events: list<stored-event>,
    // the sync policy changed (a store ntwk arrived): ntwk-sync should refresh
    policy: bool,
    // the bytes that were put, by their hashes: this node may have them already
    put: list<string>,
}

imports {
    theater:simple/self {
        log: func(msg: string),
    }
    theater:simple/keys {
        key-new: func(name: string) -> result<string, string>,
        public: func(name: string) -> result<string, string>,
        sign: func(name: string, data: list<u8>) -> result<string, string>,
    }
    theater:simple/random {
        random-u64: func() -> u64,
    }
    theater:simple/timer {
        now: func() -> u64,
    }
    ntwk:client/node {
        use: func(node: string) -> result<_, string>,
        key: func(name: string) -> result<string, string>,
        publish: func(key: string, sm: option<string>, parents: list<string>, body: list<u8>) -> result<string, string>,
        admit: func(file: list<u8>) -> result<string, string>,
        files: func(ids: list<string>) -> result<list<event-file>, string>,
        events: func(ids: list<string>) -> result<list<event>, string>,
        watch: func(watcher: string, sms: option<list<string>>, since: option<u64>) -> result<string, string>,
        unwatch: func(watch: string) -> result<_, string>,
    }
    ntwk:client/identity {
        node-key: func() -> result<node-key, string>,
        vouch: func(person: string) -> result<list<u8>, string>,
    }
    // ntwk-accepting's (../ntwk/accepting/package/accepting.pact)
    ntwk:accepting/output {
        accept: func(input: string, rules: string, events: list<accepted>) -> result<string, string>,
        id: func(input: string, rules: string) -> result<string, string>,
        accepted: func(input: string, rules: string) -> result<list<string>, string>,
    }
    // ntwk-causal's (../ntwk/causal/package/causal.pact)
    ntwk:causal/delivery {
        take: func(ntwk: string, events: list<given>) -> list<place>,
        delivered: func(ntwk: string, start: option<place>) -> list<place>,
        heads: func(ntwk: string) -> list<string>,
        waiting: func(ntwk: string) -> list<waiting>,
        missing: func(ntwk: string) -> list<string>,
    }
    ntwk:client/events {
        read: func(text: list<u8>) -> result<event, string>,
        notification: func(message: list<u8>) -> option<notification>,
    }
}

exports {
    // once: the node, the actor its watch tells (by message: pass those to noted), and how long a check counts, in ms.
    // Answers my key
    ntwk:store/rules.setup: func(node: string, watcher: string, lately: u64) -> result<string, string>,
    ntwk:store/rules.me: func() -> string,
    // this node's own key, which a member goes by. "" if it's lost: then it's no one's member
    ntwk:store/rules.node: func() -> string,
    // the public key of one of my keys, by its name ("": ntwk-me)
    ntwk:store/rules.key: func(name: string) -> result<string, string>,
    ntwk:store/rules.ntwks: func() -> list<store>,
    // what's put in a store ntwk, by when, and how many copies there are now
    ntwk:store/rules.blobs: func(ntwk: string) -> result<list<blob>, string>,
    // one of them, by its hash, in a store ntwk ("": whichever has it)
    ntwk:store/rules.find: func(ntwk: string, hash: string) -> result<blob, string>,

    // of a piece: the store ntwks where something that's put has it; and of those bytes, the nodes that say they hold
    // them, and the bytes that this node says it holds, by their hashes
    ntwk:store/rules.naming: func(piece: string) -> list<string>,
    ntwk:store/rules.holders: func(piece: string) -> list<string>,
    ntwk:store/rules.mine: func(piece: string) -> list<string>,

    // For a member: what there are too few copies of, that it doesn't say it holds itself. It's told which nodes it's
    // connected to, and leaves out what one of those says it holds and may yet show: that's to be asked first
    ntwk:store/rules.short: func(connected: list<string>) -> list<blob>,
    // how much this node says it holds, in all
    ntwk:store/rules.held-size: func() -> u64,
    // For a member: the copies another member says it holds, that no one has seen for a while, if there are any, and those
    // that would be next, so that things put one by one are looked at together. It's taken that they're asked for now, so they aren't answered again for a time. At most 256, at random, all of one store ntwk
    ntwk:store/rules.due: func(node: string) -> list<due>,

    // Each of these writes an event, signed with one of my keys, by its name ("": ntwk-me), and answers its id. Start a
    // store ntwk, that keeps this many copies of each (0: two): that's its id
    ntwk:store/rules.start: func(name: string, members: list<string>, copies: u32, key-name: string) -> result<string, string>,
    ntwk:store/rules.member: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
    ntwk:store/rules.remove: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
    // bytes, by their hash, their size and that of each piece ("" for the one store ntwk there is). Put already: nothing
    // is written, and it answers ""
    ntwk:store/rules.put: func(ntwk: string, hash: string, size: u64, pieces: list<string>, key-name: string) -> result<string, string>,
    // and these, signed with this node's key, as a member's word: that it holds these, or has seen that another does
    ntwk:store/rules.hold: func(ntwk: string, hash: string) -> result<string, string>,
    ntwk:store/rules.check: func(ntwk: string, node: string, hashes: list<string>) -> result<string, string>,

    // sync a store ntwk from whoever has it
    ntwk:store/rules.follow: func(ntwk: string) -> result<_, string>,
    // whether a peer has shown it holds this event: asks for it to be noted when one does
    ntwk:store/rules.held: func(id: string) -> bool,
    // a watch notification arrived
    ntwk:store/rules.noted: func(message: list<u8>) -> noted,

    ntwk:sync/app.key: func() -> string,
    ntwk:sync/app.sign: func(data: list<u8>) -> result<list<u8>, string>,
    ntwk:sync/app.nonce: func() -> string,
    ntwk:sync/app.knows: func(key: string) -> bool,
    ntwk:sync/app.offer: func(key: string) -> list<string>,
    ntwk:sync/app.take-up: func(key: string, scope: string) -> bool,
    ntwk:sync/app.ids: func(scope: string, prefix: string) -> list<string>,
    ntwk:sync/app.fingerprints: func(scope: string, prefixes: list<string>) -> list<fingerprint>,
    ntwk:sync/app.in-scopes: func(scopes: list<string>, ids: list<string>) -> list<string>,
    ntwk:sync/app.scopes-of: func(text: list<u8>) -> list<string>,
    ntwk:sync/app.get: func(ids: list<string>) -> list<event-file>,
    ntwk:sync/app.admit: func(file: list<u8>) -> result<string, string>,
}
