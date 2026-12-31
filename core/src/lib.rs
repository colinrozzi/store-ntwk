//! The store core's entry: see core.pact. It holds none of a store ntwk's state (store-rules does); it owns the files,
//! what's being got, whom it's asking to show their copies, and the order things happen in:
//!
//! - a watch notification goes to the rules; if the sync policy changed (a store ntwk arrived) the protocol refreshes;
//!   the new events are pushed.
//! - bytes from a peer are taken apart into frames. The ones about bytes are answered here; the rest go to
//!   ntwk-peers, which has the connections and has the protocol answer.
//! - bytes are got for a reason: to take a copy, for a caller of `fetch`, as another app puts them, or because this
//!   node said it holds them and doesn't. Once all the pieces are here, `finish` does what each reason asks for.
//!
//! The protocol calls into the rules (ntwk:sync/app) while it runs: nothing here holds state
//! across a call into another package.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use packr_guest::{export, import, pack_types, Value, ValueType};
use store_bytes::{ask, bytes, is_hash, kept, node, room, sha256, time, Checks, Do, Frame, Frames, Hash, Seeking, PIECE};
use theater_guest::StateCell;

packr_guest::setup_guest!();

pack_types!(file = "core.pact");

/// How far a peer may ask on for a piece this node wants: to its own peers
const HOPS: u32 = 1;
/// How many pieces of one thing are looked for at once
const SOUGHT: usize = 16;
/// A tick in how many, by chance, this node takes something there are too few copies of. That's for each such thing: where
/// there are many, it's always at one of them
const TAKES: u64 = 8;
/// And in how many it asks a member to show its copies
const LOOKS: u64 = 2;
/// How long a check counts, if the list doesn't say
const LATELY: u64 = 24 * 3_600_000;

#[import(module = "theater:simple/self", name = "log")]
fn log(msg: String);
#[import(module = "theater:simple/self", name = "self")]
fn self_id() -> String;
#[import(module = "theater:simple/random", name = "random-u64")]
fn random_u64() -> u64;

#[import(module = "theater:simple/message-server-host", name = "register")]
fn register() -> Result<(), String>;

#[import(module = "theater:simple/filesystem", name = "read-file")]
fn fs_read(path: String) -> Value;
#[import(module = "theater:simple/filesystem", name = "write-file-durable")]
fn fs_write(path: String, content: Vec<u8>) -> Value;

#[import(module = "ntwk:store/rules", name = "setup")]
fn rules_setup(node: String, watcher: String, lately: u64) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "me")]
fn rules_me() -> String;
#[import(module = "ntwk:store/rules", name = "node")]
fn rules_node() -> String;
#[import(module = "ntwk:store/rules", name = "key")]
fn rules_key(name: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "ntwks")]
fn rules_ntwks() -> Value;
#[import(module = "ntwk:store/rules", name = "blobs")]
fn rules_blobs(ntwk: String) -> Value;
#[import(module = "ntwk:store/rules", name = "find")]
fn rules_find(ntwk: String, hash: String) -> Value;
#[import(module = "ntwk:store/rules", name = "naming")]
fn rules_naming(piece: String) -> Vec<String>;
#[import(module = "ntwk:store/rules", name = "holders")]
fn rules_holders(piece: String) -> Vec<String>;
#[import(module = "ntwk:store/rules", name = "mine")]
fn rules_mine(piece: String) -> Vec<String>;
#[import(module = "ntwk:store/rules", name = "short")]
fn rules_short(connected: Vec<String>) -> Value;
#[import(module = "ntwk:store/rules", name = "held-size")]
fn rules_held_size() -> u64;
#[import(module = "ntwk:store/rules", name = "due")]
fn rules_due(node: String) -> Value;
#[import(module = "ntwk:store/rules", name = "start")]
fn rules_start(name: String, members: Vec<String>, copies: u32, key_name: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "member")]
fn rules_member(ntwk: String, key: String, key_name: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "remove")]
fn rules_remove(ntwk: String, key: String, key_name: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "put")]
fn rules_put(ntwk: String, hash: String, size: u64, pieces: Vec<String>, key_name: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "hold")]
fn rules_hold(ntwk: String, hash: String) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "check")]
fn rules_check(ntwk: String, node: String, hashes: Vec<String>) -> Result<String, String>;
#[import(module = "ntwk:store/rules", name = "follow")]
fn rules_follow(ntwk: String) -> Result<(), String>;
#[import(module = "ntwk:store/rules", name = "held")]
fn rules_held(id: String) -> bool;
#[import(module = "ntwk:store/rules", name = "noted")]
fn rules_noted(message: Vec<u8>) -> Value;

#[import(module = "ntwk:peers/connections", name = "setup")]
fn peers_setup(listen: String) -> Result<(), String>;
#[import(module = "ntwk:peers/connections", name = "add-peer")]
fn peers_add(address: String) -> bool;
#[import(module = "ntwk:peers/connections", name = "tick")]
fn peers_tick() -> bool;
#[import(module = "ntwk:peers/connections", name = "peers")]
fn peers_all() -> Value;
#[import(module = "ntwk:peers/connections", name = "accepted")]
fn peers_accepted(conn: String) -> Value;
#[import(module = "ntwk:peers/connections", name = "connected")]
fn peers_connected(conn: String, outcome: Value) -> Value;
#[import(module = "ntwk:peers/connections", name = "received")]
fn peers_received(conn: String, data: Vec<u8>) -> Value;
#[import(module = "ntwk:peers/connections", name = "closed")]
fn peers_closed(conn: String) -> bool;
#[import(module = "ntwk:peers/connections", name = "stored")]
fn peers_stored(events: Value) -> Value;
#[import(module = "ntwk:peers/connections", name = "refresh")]
fn peers_refresh() -> Value;
#[import(module = "ntwk:peers/connections", name = "send")]
fn peers_send(conn: String, data: Vec<u8>) -> Value;
#[import(module = "ntwk:peers/connections", name = "drop")]
fn peers_drop(conn: String, why: String) -> Value;

/// Bytes that are being got, and why
#[derive(Default)]
struct Get {
    /// the store ntwk they're put in, or "" if they aren't yet
    ntwk: String,
    size: u64,
    pieces: Vec<String>,
    /// the pieces that weren't here, in turn: the first of these is lacking still
    lacks: VecDeque<String>,
    /// to hold them, as a member
    take: bool,
    /// a caller asked for them, and will again
    fetch: bool,
    /// the connections of apps that put them, and have them
    putters: BTreeSet<String>,
}

struct State {
    /// what's come on each connection, and isn't a frame yet
    frames: BTreeMap<String, Frames>,
    seeking: Seeking,
    checks: Checks,
    /// by connection: which node it is, as it says; and the ones that were told which this is
    nodes: BTreeMap<String, String>,
    greeted: BTreeSet<String>,
    /// by hash: what's being got
    gets: BTreeMap<String, Get>,
    /// the pieces read or written since this started, so known to be here and right
    kept: BTreeSet<String>,
    /// by hash: what's known to be here, whole; what can't be, as its pieces make something else; and what a caller
    /// wanted that no one connected has all of, until the caller is told
    whole: BTreeSet<String>,
    wrong: BTreeSet<String>,
    lost: BTreeSet<String>,
    /// put since the last tick: it may be here already
    put: BTreeSet<String>,
    /// how much this node may say it holds, in bytes
    room: u64,
    /// a piece came and couldn't be kept: the next fetch says so
    trouble: Option<String>,
}

static STATE: StateCell<State> = StateCell::new();

// ── values ──────────────────────────────────────────────────────────────────

fn field<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    match v {
        Value::Record { fields, .. } => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
        _ => None,
    }
}

fn items(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::List { items, .. }) => items,
        _ => &[],
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        _ => String::new(),
    }
}

fn texts(v: Option<&Value>) -> Vec<String> {
    items(v).iter().map(|x| text(Some(x))).collect()
}

fn number(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::U64(n)) => *n,
        Some(Value::U32(n)) => *n as u64,
        _ => 0,
    }
}

fn strings(all: Vec<String>) -> Value {
    Value::List { elem_type: ValueType::String, items: all.into_iter().map(Value::String).collect() }
}

fn answer(r: Result<Value, String>, ok_type: ValueType) -> Value {
    match r {
        Ok(v) => Value::Result { ok_type, err_type: ValueType::String, value: Ok(Box::new(v)) },
        Err(e) => Value::Result { ok_type, err_type: ValueType::String, value: Err(Box::new(Value::String(e))) },
    }
}

fn string(r: Result<String, String>) -> Value {
    answer(r.map(Value::String), ValueType::String)
}

fn unit(r: Result<(), String>) -> Value {
    if let Err(ref e) = r {
        log(format!("store-core: {}", e));
    }
    answer(r.map(|_| Value::Tuple(vec![])), ValueType::Tuple(vec![]))
}

fn listed(r: Result<Value, String>, t: &str) -> Value {
    answer(r, ValueType::List(Box::new(ValueType::Record(t.to_string()))))
}

fn u8s(v: Option<&Value>) -> Vec<u8> {
    items(v).iter().filter_map(|x| if let Value::U8(b) = x { Some(*b) } else { None }).collect()
}

fn ready() -> Result<(), String> {
    if STATE.is_set() {
        Ok(())
    } else {
        Err("store core: not set up".to_string())
    }
}

/// Said for a person to read: the start of a hash or a key
fn short(x: &str) -> &str {
    &x[..12.min(x.len())]
}

/// Whose a peer is, once it has proved it
fn whose(peer: &Value) -> Option<String> {
    match field(peer, "key") {
        Some(Value::Option { value: Some(k), .. }) => Some(text(Some(k))),
        _ => None,
    }
}

/// The nodes this one syncs with, that have proved whose they are: their connections, and the store ntwks syncing on each
fn proved() -> BTreeMap<String, Vec<String>> {
    items(Some(&peers_all())).iter().filter(|p| whose(p).is_some()).map(|p| (text(field(p, "conn")), texts(field(p, "scopes")))).collect()
}

/// By chance, once in so many
fn once_in(n: u64) -> bool {
    random_u64() % n == 0
}

// ── connections, which are ntwk-peers' ─────────────────────────────────────

fn send(conn: &str, data: Vec<u8>) {
    did(&peers_send(conn.to_string(), data));
}

/// What ntwk-peers did: nothing more is sought from, or sent to, a connection it dropped
fn did(done: &Value) {
    for conn in items(field(done, "dropped")) {
        forget(&text(Some(conn)));
    }
}

fn forget(conn: &str) {
    STATE.with_mut(|st| {
        st.frames.remove(conn);
        st.seeking.closed(conn);
        st.checks.closed(conn);
        st.nodes.remove(conn);
        st.greeted.remove(conn);
        st.gets.values_mut().for_each(|g| {
            g.putters.remove(conn);
        });
    });
}

/// Tell the nodes this one syncs with which it is: the protocol says only whose
fn greet() {
    let me = rules_node();
    if me.is_empty() {
        return;
    }
    let new: Vec<String> = proved().into_keys().filter(|c| STATE.with_mut(|st| st.greeted.insert(c.clone()))).collect();
    new.iter().for_each(|conn| send(conn, node(&me)));
}

/// The nodes connected now, and a connection of each
fn nodes() -> BTreeMap<String, String> {
    let proved = proved();
    STATE.with(|st| st.nodes.iter().filter(|(conn, _)| proved.contains_key(*conn)).map(|(conn, node)| (node.clone(), conn.clone())).collect())
}

// ── pieces ──────────────────────────────────────────────────────────────────

fn write_piece(hash: &str, data: Vec<u8>) -> Result<(), String> {
    if let Value::Result { value: Err(e), .. } = fs_write(hash.to_string(), data) {
        return Err(format!("keeping {}: {:?}", hash, e));
    }
    STATE.with_mut(|st| st.kept.insert(hash.to_string()));
    Ok(())
}

/// A piece from this node's folder. One that isn't what its name says isn't here
fn read_piece(hash: &str) -> Option<Vec<u8>> {
    let data = match fs_read(hash.to_string()) {
        Value::Result { value: Ok(v), .. } => Some(u8s(Some(&v))),
        _ => None,
    };
    let right = data.filter(|d| sha256(d) == hash);
    STATE.with_mut(|st| if right.is_some() { st.kept.insert(hash.to_string()) } else { st.kept.remove(hash) });
    right
}

fn has_piece(hash: &str) -> bool {
    STATE.with(|st| st.kept.contains(hash)) || read_piece(hash).is_some()
}

/// The hash and the size of what these pieces make, which are all here
fn made_of(pieces: &[String]) -> Result<(String, u64), String> {
    let (mut h, mut size) = (Hash::default(), 0);
    for (n, p) in pieces.iter().enumerate() {
        let data = read_piece(p).ok_or_else(|| format!("piece {} isn't kept here", p))?;
        if data.len() < PIECE && n + 1 < pieces.len() {
            return Err(format!("every piece but the last is {} bytes, and {} is {}", PIECE, p, data.len()));
        }
        size += data.len() as u64;
        h.add(&data);
    }
    Ok((h.hex(), size))
}

/// Ask for what's wanted, and answer those whose question has come to nothing. Who has a piece is asked first: an app
/// that's putting it, then the nodes that say they hold it, then any other that syncs where it's put
fn seek() {
    let (proved, nodes) = (proved(), nodes());
    // looked up before: the rules aren't to be called while this holds its state
    let wanted: BTreeMap<String, Vec<String>> = STATE
        .with(|st| st.seeking.wanted())
        .into_iter()
        .map(|piece| {
            let mut peers: Vec<String> = STATE.with(|st| st.gets.values().filter(|g| !g.putters.is_empty() && g.pieces.contains(&piece)).flat_map(|g| g.putters.iter().cloned()).collect());
            peers.extend(rules_holders(piece.clone()).iter().filter_map(|n| nodes.get(n).cloned()));
            let of = rules_naming(piece.clone());
            peers.extend(proved.iter().filter(|(_, ntwks)| ntwks.iter().any(|n| of.contains(n))).map(|(conn, _)| conn.clone()));
            (piece, peers)
        })
        .collect();
    let todo = STATE.with_mut(|st| st.seeking.next(|piece| wanted.get(piece).cloned().unwrap_or_default()));
    do_all(todo);
}

fn do_all(todo: Vec<Do>) {
    for x in todo {
        match x {
            Do::Ask { conn, hash, hops } => send(&conn, ask(&hash, hops)),
            Do::Keep { hash, data } => {
                if let Err(e) = write_piece(&hash, data) {
                    log(format!("store-core: {}", e));
                    STATE.with_mut(|st| st.trouble = Some(e));
                }
            }
            Do::Answer { conn, hash, found } => {
                let data = if found { read_piece(&hash) } else { None };
                send(&conn, bytes(&hash, &data.unwrap_or_default()));
            }
            Do::Wrong { conn, hash } => log(format!("store-core: {} sent something that isn't {}", conn, hash)),
        }
    }
}

/// Someone asked for a piece: another node, or an app that connected. An app's question is as this node's own
fn asked(conn: &str, hash: &str, hops: u32) {
    if let Some(data) = read_piece(hash) {
        return send(conn, bytes(hash, &data));
    }
    if hops > 0 && !rules_naming(hash.to_string()).is_empty() {
        let left = if proved().contains_key(conn) { hops.min(HOPS) - 1 } else { HOPS };
        STATE.with_mut(|st| st.seeking.want_for(conn, hash, left));
        return seek();
    }
    send(conn, bytes(hash, &[]));
    // what this node said it holds, it gets again
    for lost in rules_mine(hash.to_string()) {
        if let Ok(blob) = found("", &lost) {
            log(format!("store-core: getting {} again: piece {} of it is gone", short(&lost), short(hash)));
            get(&lost, &blob, |_| {});
        }
    }
    go_on();
}

// ── getting ─────────────────────────────────────────────────────────────────

/// What's put, by its hash
fn found(ntwk: &str, hash: &str) -> Result<Value, String> {
    match rules_find(ntwk.to_string(), hash.to_string()) {
        Value::Result { value: Ok(v), .. } => Ok(*v),
        Value::Result { value: Err(e), .. } => Err(text(Some(&e))),
        other => Err(format!("{:?}", other)),
    }
}

/// Get what's put, if that isn't under way, and note why
fn get(hash: &str, blob: &Value, why: impl FnOnce(&mut Get)) {
    begin(hash, text(field(blob, "ntwk")), number(field(blob, "size")), texts(field(blob, "pieces")), why)
}

fn begin(hash: &str, ntwk: String, size: u64, pieces: Vec<String>, why: impl FnOnce(&mut Get)) {
    if !STATE.with(|st| st.gets.contains_key(hash)) {
        let lacks: VecDeque<String> = pieces.iter().filter(|p| !has_piece(p)).cloned().collect();
        STATE.with_mut(|st| {
            // no one having one before says nothing of now
            for p in &lacks {
                st.seeking.nowhere(p);
            }
            st.gets.insert(hash.to_string(), Get { ntwk, size, pieces, lacks, ..Get::default() });
        });
    }
    STATE.with_mut(|st| why(st.gets.get_mut(hash).unwrap()));
}

/// Go on with everything that's being got
fn go_on() {
    // the second time for what comes to nothing at once
    for _ in 0..2 {
        let ended: Vec<(String, Get, bool)> = STATE.with_mut(|st| {
            let mut ended = Vec::new();
            for (hash, g) in &mut st.gets {
                while g.lacks.front().is_some_and(|p| st.kept.contains(p)) {
                    g.lacks.pop_front();
                }
                if g.lacks.is_empty() || g.lacks.iter().take(SOUGHT).any(|p| st.seeking.nowhere(p)) {
                    ended.push((hash.clone(), g.lacks.is_empty()));
                }
            }
            ended.into_iter().map(|(hash, whole)| (hash.clone(), st.gets.remove(&hash).unwrap(), whole)).collect()
        });
        for (hash, g, whole) in ended {
            finish(&hash, g, whole);
        }
        STATE.with_mut(|st| {
            for g in st.gets.values() {
                g.lacks.iter().take(SOUGHT).filter(|p| !st.kept.contains(*p)).for_each(|p| st.seeking.want(p, HOPS));
            }
        });
        seek();
    }
}

/// All the pieces are here, or no one that's connected has one of them: do what they were got for
fn finish(hash: &str, g: Get, all: bool) {
    if !all {
        if g.fetch {
            STATE.with_mut(|st| st.lost.insert(hash.to_string()));
        }
        return log(format!("store-core: no one that's connected has all of {}", short(hash)));
    }
    match made_of(&g.pieces) {
        Ok((made, size)) if made == hash && size == g.size => STATE.with_mut(|st| st.whole.insert(hash.to_string())),
        Ok(_) => {
            log(format!("store-core: the pieces of {} don't make its hash and size: whoever put it got them wrong", short(hash)));
            return STATE.with_mut(|st| {
                st.wrong.insert(hash.to_string());
            });
        }
        // it went, just now: what wants it will ask again
        Err(e) => return log(format!("store-core: {}", e)),
    };
    if !g.putters.is_empty() {
        match rules_put(String::new(), hash.to_string(), g.size, g.pieces, String::new()) {
            Ok(event) => {
                if event.is_empty() {
                    // it was put before, and is here now: a member says so, at the next tick
                    STATE.with_mut(|st| st.put.insert(hash.to_string()));
                }
                g.putters.iter().for_each(|conn| send(conn, kept(hash)));
            }
            Err(e) => log(format!("store-core: putting {}: {}", short(hash), e)),
        }
    }
    if g.take {
        hold(&g.ntwk, hash);
    }
}

fn hold(ntwk: &str, hash: &str) {
    match rules_hold(ntwk.to_string(), hash.to_string()) {
        Ok(_) => log(format!("store-core: holding {}", short(hash))),
        Err(e) => log(format!("store-core: holding {}: {}", short(hash), e)),
    }
}

/// An app has bytes, and says to put them
fn putting(conn: &str, hash: String, size: u64, pieces: Vec<String>) {
    // put already, and there's a copy. With none, these may be the only bytes there are
    if found("", &hash).is_ok_and(|blob| number(field(&blob, "copies")) > 0) {
        return send(conn, kept(&hash));
    }
    let here = items(Some(&rules_ntwks())).iter().filter(|n| matches!(field(n, "here"), Some(Value::Bool(true)))).count();
    if here != 1 {
        return log(format!("store-core: not putting {}: there are {} store ntwks here, and it wants one", short(&hash), here));
    }
    begin(&hash, String::new(), size, pieces, |g| {
        g.putters.insert(conn.to_string());
    });
    go_on();
}

fn fetch_blob(ntwk: String, hash: String) -> Result<Value, String> {
    ready()?;
    let blob = found(&ntwk, &hash)?;
    let pieces = texts(field(&blob, "pieces"));
    let progress = |have: usize, whole: bool| {
        let blob = Value::Option { inner_type: ValueType::Record("blob".to_string()), value: whole.then(|| Box::new(blob.clone())) };
        Value::Record { type_name: "fetched".to_string(), fields: vec![("have".to_string(), Value::U32(have as u32)), ("pieces".to_string(), Value::U32(pieces.len() as u32)), ("blob".to_string(), blob)] }
    };
    if let Some(e) = STATE.with_mut(|st| st.trouble.take()) {
        return Err(e);
    }
    for again in [true, false] {
        if STATE.with(|st| st.wrong.contains(&hash)) {
            return Err(format!("the pieces of {} don't make its hash: whoever put it got them wrong", hash));
        }
        let have = STATE.with(|st| pieces.iter().filter(|p| st.kept.contains(*p)).count());
        if STATE.with_mut(|st| st.lost.remove(&hash)) {
            return Err(format!("no node that's connected has all of {}: {} of its {} pieces are here", hash, have, pieces.len()));
        }
        if have == pieces.len() && STATE.with(|st| st.whole.contains(&hash)) {
            return Ok(progress(have, true));
        }
        if !again {
            return Ok(progress(have, false));
        }
        get(&hash, &blob, |g| g.fetch = true);
        go_on();
    }
    unreachable!()
}

// ── a member's part ─────────────────────────────────────────────────────────

/// Of what's been put since the last tick, say that this node holds what it has already: it's a member's that put it, or
/// a command's that shares its folder
fn hold_what_is_here() {
    let put = STATE.with_mut(|st| core::mem::take(&mut st.put));
    if put.is_empty() {
        return;
    }
    let me = rules_node();
    let member_of: Vec<String> = items(Some(&rules_ntwks())).iter().filter(|n| texts(field(n, "members")).contains(&me)).map(|n| text(field(n, "id"))).collect();
    for hash in put {
        let Ok(blob) = found("", &hash) else { continue };
        let (ntwk, pieces) = (text(field(&blob, "ntwk")), texts(field(&blob, "pieces")));
        let held = items(field(&blob, "holders")).iter().any(|h| text(field(h, "node")) == me);
        if member_of.contains(&ntwk) && !held && pieces.iter().all(|p| has_piece(p)) {
            get(&hash, &blob, |g| g.take = true);
        }
    }
}

/// Take something there are too few copies of, if this node has room, and isn't at that already
fn take() {
    if STATE.with(|st| st.gets.values().any(|g| g.take)) {
        return;
    }
    let connected = nodes();
    // no one to have it from, or to see that this has it
    if connected.is_empty() {
        return;
    }
    let short_of = rules_short(connected.into_keys().collect());
    let left = STATE.with(|st| st.room).saturating_sub(rules_held_size());
    let can = |b: &&Value| number(field(b, "size")) <= left && !STATE.with(|st| st.wrong.contains(&text(field(b, "hash"))));
    if let Some(blob) = items(Some(&short_of)).iter().filter(can).find(|_| once_in(TAKES)) {
        let hash = text(field(blob, "hash"));
        log(format!("store-core: taking {}, as {} copies of it count", short(&hash), number(field(blob, "copies"))));
        get(&hash, blob, |g| g.take = true);
    }
}

/// Ask the other members to show the copies that no one has seen for a while
fn look() {
    for (node, conn) in nodes() {
        if STATE.with(|st| st.checks.is_on(&node)) || !once_in(LOOKS) {
            continue;
        }
        let due = rules_due(node.clone());
        let due = items(Some(&due));
        let Some(first) = due.first() else { continue };
        let what = due.iter().map(|d| (text(field(d, "hash")), text(field(d, "piece")))).collect();
        STATE.with_mut(|st| st.checks.begin(&conn, &text(field(first, "ntwk")), &node, what));
    }
}

/// Go on asking, and write what was seen
fn go_on_looking() {
    for seen in STATE.with_mut(|st| st.checks.over()) {
        for hash in &seen.wrong {
            log(format!("store-core: {} says it holds {}, and didn't show it", short(&seen.node), short(hash)));
        }
        if !seen.right.is_empty() {
            if let Err(e) = rules_check(seen.ntwk, seen.node.clone(), seen.right) {
                log(format!("store-core: writing what {} showed: {}", short(&seen.node), e));
            }
        }
    }
    for (conn, piece) in STATE.with_mut(|st| st.checks.next()) {
        send(&conn, ask(&piece, 0));
    }
}

// ── ntwk:store/core ─────────────────────────────────────────────────────────

#[export(name = "theater:simple/actor.init")]
fn init(_config: Value) -> Value {
    unit(Ok(()))
}

#[export(name = "ntwk:store/core.me")]
fn me() -> Value {
    string(ready().map(|_| rules_me()))
}

#[export(name = "ntwk:store/core.key")]
fn key(name: String) -> Value {
    string(ready().and_then(|_| rules_key(name)))
}

#[export(name = "ntwk:store/core.node")]
fn my_node() -> Value {
    string(ready().map(|_| rules_node()).and_then(|k| if k.is_empty() { Err("this node's own key is gone".to_string()) } else { Ok(k) }))
}

#[export(name = "ntwk:store/core.ntwks")]
fn ntwks() -> Value {
    listed(ready().map(|_| rules_ntwks()), "store")
}

#[export(name = "ntwk:store/core.blobs")]
fn blobs(ntwk: String) -> Value {
    match ready() {
        Ok(()) => rules_blobs(ntwk),
        Err(e) => listed(Err(e), "blob"),
    }
}

#[export(name = "ntwk:store/core.fetch")]
fn fetch(ntwk: String, hash: String) -> Value {
    answer(fetch_blob(ntwk, hash), ValueType::Record("fetched".to_string()))
}

#[export(name = "ntwk:store/core.piece")]
fn piece(hash: String) -> Value {
    let r = ready().and_then(|_| {
        let data = Some(&hash).filter(|h| is_hash(h)).and_then(|h| read_piece(h)).ok_or_else(|| format!("no piece {} is kept here", hash))?;
        Ok(Value::List { elem_type: ValueType::U8, items: data.into_iter().map(Value::U8).collect() })
    });
    answer(r, ValueType::List(Box::new(ValueType::U8)))
}

#[export(name = "ntwk:store/core.keep")]
fn keep(data: Vec<u8>) -> Value {
    string(ready().and_then(|_| {
        if data.is_empty() || data.len() > PIECE {
            return Err(format!("a piece is 1 to {} bytes, not {}", PIECE, data.len()));
        }
        let hash = sha256(&data);
        if !has_piece(&hash) {
            write_piece(&hash, data)?;
        }
        Ok(hash)
    }))
}

#[export(name = "ntwk:store/core.put")]
fn put(ntwk: String, pieces: Vec<String>, key_name: String) -> Value {
    let r = ready().and_then(|_| {
        if let Some(bad) = pieces.iter().find(|p| !is_hash(p)) {
            return Err(format!("a piece goes by its hash, 64 hex, not {}", bad));
        }
        let (hash, size) = made_of(&pieces)?;
        let id = rules_put(ntwk, hash.clone(), size, pieces, key_name)?;
        Ok(Value::Tuple(vec![Value::String(hash), Value::String(id)]))
    });
    answer(r, ValueType::Tuple(vec![ValueType::String, ValueType::String]))
}

#[export(name = "ntwk:store/core.start")]
fn start(name: String, members: Vec<String>, copies: u32, key_name: String) -> Value {
    string(ready().and_then(|_| rules_start(name, members, copies, key_name)))
}

#[export(name = "ntwk:store/core.member")]
fn member(ntwk: String, key: String, key_name: String) -> Value {
    string(ready().and_then(|_| rules_member(ntwk, key, key_name)))
}

#[export(name = "ntwk:store/core.remove")]
fn remove(ntwk: String, key: String, key_name: String) -> Value {
    string(ready().and_then(|_| rules_remove(ntwk, key, key_name)))
}

#[export(name = "ntwk:store/core.follow")]
fn follow(ntwk: String) -> Value {
    let r = ready().and_then(|_| rules_follow(ntwk));
    if r.is_ok() {
        // offer it to whoever's connected, and reach any peer that isn't yet
        did(&peers_refresh());
        peers_tick();
    }
    unit(r)
}

/// Whether a peer holds an event of a store ntwk (one with this key, or any if it's ""). The protocol
/// has no word for it, but it can be asked: a peer told of a range that differs from its own answers
/// with the ids it has there. So each is told that under the event's whole id there's nothing. One
/// that hasn't got it agrees, and says nothing; one that has it says so, for the rules to note. Ask
/// again until it's true
#[export(name = "ntwk:store/core.reached")]
fn reached(ntwk: String, id: String, key: String) -> Value {
    let r = ready().map(|_| {
        if rules_held(id.clone()) {
            return true;
        }
        let ask = format!("range {} {} {} 0", ntwk, id, "0".repeat(64));
        for p in items(Some(&peers_all())) {
            let Some(theirs) = whose(p) else { continue };
            if texts(field(p, "scopes")).contains(&ntwk) && (key.is_empty() || key == theirs) {
                send(&text(field(p, "conn")), format!("{}\n{}", ask.len(), ask).into_bytes());
            }
        }
        false
    });
    answer(r.map(Value::Bool), ValueType::Bool)
}

// ── ntwk:store/peers ─────────────────────────────────────────────────────────

#[export(name = "ntwk:store/peers.setup")]
fn setup(node: String, listen: String, may: String, lately: String) -> Value {
    string((|| {
        let may = if may.is_empty() { u64::MAX } else { room(&may).ok_or_else(|| format!("room is a number of M, G or T, as in 50G, not {}", may))? };
        let lately = if lately.is_empty() { LATELY } else { time(&lately).ok_or_else(|| format!("how long a check counts is a number of s, m, h or d, as in 12h, not {}", lately))? };
        STATE.set(State {
            frames: BTreeMap::new(),
            seeking: Seeking::default(),
            checks: Checks::default(),
            nodes: BTreeMap::new(),
            greeted: BTreeSet::new(),
            gets: BTreeMap::new(),
            kept: BTreeSet::new(),
            whole: BTreeSet::new(),
            wrong: BTreeSet::new(),
            lost: BTreeSet::new(),
            put: BTreeSet::new(),
            room: may,
            trouble: None,
        });
        register()?;
        let me = rules_setup(node, self_id(), lately)?;
        peers_setup(listen.clone())?;
        // its node's key whole: that's what makes it a member
        log(format!("store-core: node {}, of {}, syncing on {}", rules_node(), &me[..8], listen));
        Ok(me)
    })())
}

#[export(name = "ntwk:store/peers.add-peer")]
fn add_peer(address: String) -> Value {
    if ready().is_ok() {
        peers_add(address);
    }
    unit(Ok(()))
}

#[export(name = "ntwk:store/peers.tick")]
fn tick() -> Value {
    if ready().is_ok() {
        peers_tick();
        STATE.with_mut(|st| {
            st.seeking.tick();
            st.checks.tick();
        });
        greet();
        hold_what_is_here();
        take();
        go_on();
        look();
        go_on_looking();
    }
    unit(Ok(()))
}

#[export(name = "ntwk:store/peers.connected")]
fn connected() -> Value {
    let r = ready().map(|_| {
        let one = |p: &Value| {
            let conn = text(field(p, "conn"));
            let node = STATE.with(|st| st.nodes.get(&conn).cloned()).unwrap_or_default();
            let fields = vec![("key", Value::String(whose(p).unwrap_or_default())), ("node", Value::String(node)), ("ntwks", strings(texts(field(p, "scopes"))))];
            Value::Record { type_name: "connected".to_string(), fields: fields.into_iter().map(|(n, v)| (n.to_string(), v)).collect() }
        };
        Value::List { elem_type: ValueType::Record("connected".to_string()), items: items(Some(&peers_all())).iter().map(one).collect() }
    });
    listed(r, "connected")
}

#[export(name = "ntwk:store/peers.status")]
fn status() -> Value {
    string(ready().map(|_| {
        let me = rules_node();
        let mut out = format!("key {}\nnode {} holding {} bytes\n", rules_me(), me, rules_held_size());
        for c in items(Some(&rules_ntwks())) {
            let here = matches!(field(c, "here"), Some(Value::Bool(true)));
            let member = texts(field(c, "members")).contains(&me);
            out.push_str(&format!("store {} {} ({} events{}{})\n", short(&text(field(c, "id"))), text(field(c, "name")), number(field(c, "events")), if member { ", a member" } else { "" }, if here { "" } else { ", not here yet" }));
        }
        for p in items(Some(&peers_all())) {
            let node = STATE.with(|st| st.nodes.get(&text(field(p, "conn"))).cloned()).unwrap_or_default();
            let dir = if matches!(field(p, "initiator"), Some(Value::Bool(true))) { "to" } else { "from" };
            let who = whose(p).map_or("connecting".to_string(), |k| short(&k).to_string());
            out.push_str(&format!("peer {} {} node {} syncing {} store ntwks\n", dir, who, short(&node), items(field(p, "scopes")).len()));
        }
        out
    }))
}

// ── Theater's callbacks ─────────────────────────────────────────────────────

/// A connection from here on, if `open` says so: its frames are taken apart as they come
fn opened(conn: String, open: impl FnOnce(String) -> Value) -> Value {
    STATE.with_mut(|st| st.frames.insert(conn.clone(), Frames::default()));
    unit(match open(conn.clone()) {
        Value::Result { value: Ok(done), .. } => {
            did(&done);
            Ok(())
        }
        Value::Result { value: Err(e), .. } => {
            forget(&conn);
            Err(text(Some(&e)))
        }
        _ => Ok(()),
    })
}

#[export(name = "theater:simple/tcp-client.handle-connection")]
fn handle_connection(conn: String) -> Value {
    opened(conn, peers_accepted)
}

#[export(name = "theater:simple/tcp-client.handle-connection-transfer")]
fn handle_connection_transfer(conn: String) -> Value {
    peers_drop(conn, "handed over, and this actor takes none".to_string());
    unit(Ok(()))
}

#[export(name = "theater:simple/tcp-client.on-connect")]
fn on_connect(conn: String, outcome: Value) -> Value {
    if matches!(outcome, Value::Result { value: Ok(_), .. }) {
        return opened(conn, |conn| peers_connected(conn, outcome));
    }
    // there's no connection, and nothing to keep for one
    peers_connected(conn, outcome);
    unit(Ok(()))
}

#[export(name = "theater:simple/tcp-client.on-data")]
fn on_data(conn: String, data: Vec<u8>) -> Value {
    let frames = STATE.with_mut(|st| st.frames.get_mut(&conn).map(|f| f.take(&data)).unwrap_or_default());
    for f in frames {
        // one before it may have had the connection dropped
        if !STATE.with(|st| st.frames.contains_key(&conn)) {
            break;
        }
        match f {
            Frame::Ask { hash, hops } => asked(&conn, &hash, hops),
            Frame::Bytes { hash, data } => {
                let todo = STATE.with_mut(|st| {
                    st.checks.answered(&conn, &hash, &data);
                    st.seeking.answered(&conn, &hash, data)
                });
                do_all(todo);
                go_on();
                go_on_looking();
            }
            Frame::Node { key } => STATE.with_mut(|st| {
                st.nodes.insert(conn.clone(), key);
            }),
            Frame::Put { hash, size, pieces } => putting(&conn, hash, size, pieces),
            // this node puts nothing in another's
            Frame::Kept { .. } => {}
            Frame::Other(raw) => {
                did(&peers_received(conn.clone(), raw));
                greet();
            }
        }
    }
    unit(Ok(()))
}

#[export(name = "theater:simple/tcp-client.on-close")]
fn on_close(conn: String, _reason: String) -> Value {
    peers_closed(conn.clone());
    forget(&conn);
    go_on();
    go_on_looking();
    unit(Ok(()))
}

/// The node's watch: the rules place what arrived, then it's synced
#[export(name = "theater:simple/message-server-client.handle-send")]
fn handle_send(message: Vec<u8>) -> Value {
    if ready().is_err() {
        return unit(Ok(()));
    }
    let noted = rules_noted(message);
    if matches!(field(&noted, "policy"), Some(Value::Bool(true))) {
        did(&peers_refresh());
    }
    if let Some(events) = field(&noted, "events") {
        if !items(Some(events)).is_empty() {
            did(&peers_stored(events.clone()));
        }
    }
    let put = texts(field(&noted, "put"));
    STATE.with_mut(|st| st.put.extend(put));
    unit(Ok(()))
}

#[export(name = "theater:simple/message-server-client.handle-request")]
fn handle_request(_id: String, _message: Vec<u8>) -> Value {
    answer(Ok(Value::Option { inner_type: ValueType::List(Box::new(ValueType::U8)), value: None }), ValueType::Option(Box::new(ValueType::List(Box::new(ValueType::U8)))))
}

#[export(name = "theater:simple/message-server-client.handle-channel-open")]
fn handle_channel_open(_id: String, _message: Vec<u8>) -> Value {
    let refuse = Value::Record {
        type_name: "channel-accept".to_string(),
        fields: vec![
            ("accepted".to_string(), Value::Bool(false)),
            ("message".to_string(), Value::Option { inner_type: ValueType::List(Box::new(ValueType::U8)), value: None }),
        ],
    };
    answer(Ok(refuse), ValueType::Record("channel-accept".to_string()))
}

#[export(name = "theater:simple/message-server-client.handle-channel-message")]
fn handle_channel_message(_id: String, _message: Vec<u8>) -> Value {
    unit(Ok(()))
}

#[export(name = "theater:simple/message-server-client.handle-channel-close")]
fn handle_channel_close(_id: String) -> Value {
    unit(Ok(()))
}
