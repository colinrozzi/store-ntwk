// The store core: one actor, this entry composed with store-rules (what counts, and how many copies there are),
// ntwk-sync (the protocol), ntwk-peers (its connections), ntwk-causal (events after their parents), ntwk-client (the
// node) and ntwk-accepting (what this node accepts), and with store-bytes built in (finding bytes, and seeing that
// others have them). The entry owns the actor's surface: the interface commands and other actors call
// (ntwk:store/core), the one its host calls (ntwk:store/peers), and Theater's callbacks for its connections and its
// node's watch.
//
// Every few seconds (ntwk:store/peers.tick), a node that's a member of a store ntwk does its part, each time with some
// chance, so that not all of them do the same at once:
//
// - it asks another member it's connected to for a piece of each of the bytes that one says it holds and no one has seen
//   for a while, and writes a check of the ones it gave;
// - and takes something there are too few copies of, if it has room: it gets the pieces, checks the hash of all of them,
//   and writes that it holds them.
//
// Bytes come and go a piece at a time, 64 KiB (bytes/src/lib.rs says how nodes ask for them). Its folder has a file for
// each piece it keeps, named by its hash. What's read back is checked again, so a damaged file is as good as none.
//
// Another app on the machine needn't call this actor: it can connect to where this one syncs, and ask for a piece, or
// put bytes, in the same words nodes use (bytes/src/lib.rs). No handshake is needed for that.

record channel-accept {
    accepted: bool,
    message: option<list<u8>>,
}

// store-rules' (rules/rules.pact)
record store {
    id: string,
    name: string,
    author: string,
    copies: u32,
    members: list<string>,
    events: u32,
    here: bool,
}

record holder {
    node: string,
    seen: u64,
    counts: bool,
}

record blob {
    ntwk: string,
    hash: string,
    size: u64,
    pieces: list<string>,
    author: string,
    time: u64,
    holders: list<holder>,
    copies: u32,
}

record due {
    ntwk: string,
    hash: string,
    piece: string,
}

record stored-event {
    id: string,
    scopes: list<string>,
}

record noted {
    events: list<stored-event>,
    policy: bool,
    put: list<string>,
}

// how far a fetch is
record fetched {
    // of how many pieces, how many are here
    have: u32,
    pieces: u32,
    // once all are, and they make the hash: what they are, and its pieces can be read in turn
    blob: option<blob>,
}

// ntwk-peers' (../ntwk/peers/peers.pact)
record peer {
    conn: string,
    key: option<string>,
    initiator: bool,
    scopes: list<string>,
}

record done {
    sent: u32,
    dropped: list<string>,
}

record address {
    address: string,
    conn: option<string>,
}

// a peer, for its host: whose it is ("" until it has proved it), its node's key ("" until it has said it), and the store
// ntwks syncing with it
record connected {
    key: string,
    node: string,
    ntwks: list<string>,
}

variant filesystem-error {
    not-found(string),
    permission-denied(string),
    already-exists(string),
    not-a-directory(string),
    is-a-directory(string),
    invalid-path(string),
    io-error(string),
}

imports {
    theater:simple/self {
        log: func(msg: string),
        self: func() -> string,
    }
    theater:simple/random {
        random-u64: func() -> u64,
    }
    theater:simple/message-server-host {
        register: func() -> result<_, string>,
    }
    theater:simple/filesystem {
        read-file: func(path: string) -> result<list<u8>, filesystem-error>,
        write-file-durable: func(path: string, content: list<u8>) -> result<_, filesystem-error>,
    }
    ntwk:store/rules {
        setup: func(node: string, watcher: string, lately: u64) -> result<string, string>,
        me: func() -> string,
        node: func() -> string,
        key: func(name: string) -> result<string, string>,
        ntwks: func() -> list<store>,
        blobs: func(ntwk: string) -> result<list<blob>, string>,
        find: func(ntwk: string, hash: string) -> result<blob, string>,
        naming: func(piece: string) -> list<string>,
        holders: func(piece: string) -> list<string>,
        mine: func(piece: string) -> list<string>,
        short: func(connected: list<string>) -> list<blob>,
        held-size: func() -> u64,
        due: func(node: string) -> list<due>,
        start: func(name: string, members: list<string>, copies: u32, key-name: string) -> result<string, string>,
        member: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
        remove: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
        put: func(ntwk: string, hash: string, size: u64, pieces: list<string>, key-name: string) -> result<string, string>,
        hold: func(ntwk: string, hash: string) -> result<string, string>,
        check: func(ntwk: string, node: string, hashes: list<string>) -> result<string, string>,
        follow: func(ntwk: string) -> result<_, string>,
        held: func(id: string) -> bool,
        noted: func(message: list<u8>) -> noted,
    }
    ntwk:peers/connections {
        setup: func(listen: string) -> result<_, string>,
        add-peer: func(address: string) -> bool,
        tick: func() -> bool,
        addresses: func() -> list<address>,
        peers: func() -> list<peer>,
        accepted: func(conn: string) -> result<done, string>,
        connected: func(conn: string, outcome: result<_, string>) -> result<done, string>,
        received: func(conn: string, data: list<u8>) -> done,
        closed: func(conn: string) -> bool,
        stored: func(events: list<stored-event>) -> done,
        refresh: func() -> done,
        send: func(conn: string, data: list<u8>) -> done,
        drop: func(conn: string, why: string) -> done,
    }
}

exports {
    theater:simple/actor.init: func(config: value) -> result<_, string>,

    // for commands, and other actors
    ntwk:store/core.me: func() -> result<string, string>,
    // the public key of one of my keys, by its name ("": ntwk-me). Which it has is its manifest's to say
    ntwk:store/core.key: func(name: string) -> result<string, string>,
    // this node's own, by which it's a member
    ntwk:store/core.node: func() -> result<string, string>,
    ntwk:store/core.ntwks: func() -> result<list<store>, string>,
    // what's put in a store ntwk ("": the one there is), and how many copies of it count now
    ntwk:store/core.blobs: func(ntwk: string) -> result<list<blob>, string>,

    // Get what was put, by its sha256, in a store ntwk ("": any). It asks for the pieces that are missing and answers at
    // once: call it until it answers the blob. It's an error if nothing by that hash was put, or no node that's
    // connected has the bytes: then calling again asks them all again
    ntwk:store/core.fetch: func(ntwk: string, hash: string) -> result<fetched, string>,
    // a piece that's here, by its hash
    ntwk:store/core.piece: func(hash: string) -> result<list<u8>, string>,

    // Put bytes. First keep them here, in pieces of 64 KiB, the last one what's left: each answers its hash. Then put
    // them, in turn: this works out the hash of it all, and writes the event, unless they're put already. Answers the
    // hash, and the event's id ("": they were)
    ntwk:store/core.keep: func(piece: list<u8>) -> result<string, string>,
    ntwk:store/core.put: func(ntwk: string, pieces: list<string>, key-name: string) -> result<tuple<string, string>, string>,

    // These write an event too, signed with one of my keys, by its name, and answer its id. Start a store ntwk, that keeps
    // so many copies of each (0: two), with these member nodes (by their keys, 64 hex): that's its id
    ntwk:store/core.start: func(name: string, members: list<string>, copies: u32, key-name: string) -> result<string, string>,
    // as its creator: this node is a member, or no longer
    ntwk:store/core.member: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
    ntwk:store/core.remove: func(ntwk: string, key: string, key-name: string) -> result<string, string>,
    // sync a store ntwk from whoever has it
    ntwk:store/core.follow: func(ntwk: string) -> result<_, string>,
    // whether a peer (with this key, or any if it's "") holds this event of a store ntwk: ask until so
    ntwk:store/core.reached: func(ntwk: string, id: string, key: string) -> result<bool, string>,

    // for its host: once, the node, where to listen for peers, how much this node may take ("50G", "": as much as there
    // is), and how long a check counts ("12h", "": a day). Answers my key; then peers
    ntwk:store/peers.setup: func(node: string, listen: string, room: string, lately: string) -> result<string, string>,
    ntwk:store/peers.add-peer: func(address: string) -> result<_, string>,
    ntwk:store/peers.tick: func() -> result<_, string>,
    ntwk:store/peers.connected: func() -> result<list<connected>, string>,
    ntwk:store/peers.status: func() -> result<string, string>,

    theater:simple/tcp-client.handle-connection: func(connection-id: string) -> result<_, string>,
    theater:simple/tcp-client.handle-connection-transfer: func(connection-id: string) -> result<_, string>,
    theater:simple/tcp-client.on-connect: func(connection-id: string, outcome: result<_, string>) -> result<_, string>,
    theater:simple/tcp-client.on-data: func(connection-id: string, data: list<u8>) -> result<_, string>,
    theater:simple/tcp-client.on-close: func(connection-id: string, reason: string) -> result<_, string>,

    theater:simple/message-server-client.handle-send: func(message: list<u8>) -> result<_, string>,
    theater:simple/message-server-client.handle-request: func(request-id: string, message: list<u8>) -> result<option<list<u8>>, string>,
    theater:simple/message-server-client.handle-channel-open: func(channel-id: string, message: list<u8>) -> result<channel-accept, string>,
    theater:simple/message-server-client.handle-channel-message: func(channel-id: string, message: list<u8>) -> result<_, string>,
    theater:simple/message-server-client.handle-channel-close: func(channel-id: string) -> result<_, string>,
}
