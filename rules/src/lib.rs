//! A store ntwk's rules, as a packr package: see rules.pact for the events, which of them count, and what a copy is.
//!
//! It keeps what's said in every store ntwk this node holds. ntwk-causal hands it each event once its parents have
//! been, so it judges each once, by who was a member in what the event follows (`Store::deliver`). It learns of events
//! from the node's watch only (the store core passes each notification to `noted`), so an event this node writes
//! counts when the node has stored it, like any other. What it accepts it has ntwk-accepting write, as a ntwk of this
//! node's own.
//!
//! Ids, keys and hashes are bare hex in here, as in all this exports. They're named with their algorithm
//! in bodies, and by the node.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use packr_guest::{export, import, pack_types, Value, ValueType};
use store_bytes::pieces_of;
use theater_guest::StateCell;

packr_guest::setup_guest!();

pack_types!(file = "rules.pact");

#[import(module = "theater:simple/self", name = "log")]
fn log(msg: String);
#[import(module = "theater:simple/keys", name = "sign")]
fn key_sign(name: String, data: Vec<u8>) -> Result<String, String>;
#[import(module = "theater:simple/random", name = "random-u64")]
fn random_u64() -> u64;
#[import(module = "theater:simple/timer", name = "now")]
fn clock() -> u64;

#[import(module = "ntwk:client/node", name = "use")]
fn node_use(node: String) -> Result<(), String>;
#[import(module = "ntwk:client/node", name = "key")]
fn node_key(name: String) -> Result<String, String>;
#[import(module = "ntwk:client/node", name = "publish")]
fn node_publish(key: String, sm: Value, parents: Vec<String>, body: Vec<u8>) -> Result<String, String>;
#[import(module = "ntwk:client/node", name = "admit")]
fn node_admit(file: Vec<u8>) -> Result<String, String>;
#[import(module = "ntwk:client/node", name = "files")]
fn node_files(ids: Vec<String>) -> Value;
#[import(module = "ntwk:client/node", name = "events")]
fn node_events(ids: Vec<String>) -> Value;
#[import(module = "ntwk:client/node", name = "watch")]
fn node_watch(watcher: String, sms: Value, since: Value) -> Result<String, String>;
#[import(module = "ntwk:client/identity", name = "vouch")]
fn node_vouch(person: String) -> Result<Vec<u8>, String>;
#[import(module = "ntwk:client/identity", name = "node-key")]
fn identity_key() -> Value;
#[import(module = "ntwk:accepting/output", name = "accept")]
fn write_accepts(input: String, rules: String, events: Value) -> Result<String, String>;
#[import(module = "ntwk:accepting/output", name = "id")]
fn output(input: String, rules: String) -> Result<String, String>;
#[import(module = "ntwk:client/events", name = "read")]
fn read_event(text: Vec<u8>) -> Value;
#[import(module = "ntwk:client/events", name = "notification")]
fn notification(message: Vec<u8>) -> Value;
#[import(module = "ntwk:causal/delivery", name = "take")]
fn causal_take(ntwk: String, events: Value) -> Value;

/// The key I write with unless told another of mine, and my nodes prove themselves with
const KEY: &str = "ntwk-me";
/// These rules, as their output names them. **What counts changed? Then so must this number:** the output of
/// the old rules stays what it was, and the new ones write another
const RULES: &str = "store 1";
/// The longest name, in bytes
const MAX_NAME: usize = 64;
/// How many copies are kept, if a store ntwk isn't started with another number
const COPIES: u32 = 2;
/// The most that's looked at in one go: copies to see, or bytes to take
const AT_ONCE: usize = 256;
/// A copy is looked at again once it was last seen this part of the time a check counts ago, so a look or two can
/// fail before it stops counting
const AGAIN: u64 = 3;
/// And after a look, whatever came of it, this node looks again in this part of that time at the soonest
const RETRY: u64 = 20;
/// The most pieces something put can have: 800 MB of them. An event is at most 1 MB, and names each
const MAX_PIECES: usize = 12_800;
/// How long a node that was asked to show a copy has, before another is taken instead: in ms, at the most
const ANSWER: u64 = 10_000;
/// How far another node's clock may be ahead of this one's, in ms. A check from later than that isn't of now
const AHEAD: u64 = 3_600_000;
/// What ids and hashes, and keys, are named with, outside of here
const ID: &str = "sha256:";
const ED25519: &str = "ed25519:";

// ── state ───────────────────────────────────────────────────────────────────

/// A set of the words on who's a member, by the order this node accepted them in: a bit each. That order is this
/// node's own, so nothing but these sets may depend on it
#[derive(Clone, Default)]
struct Past(Vec<u64>);

impl Past {
    fn insert(&mut self, n: usize) {
        if self.0.len() <= n / 64 {
            self.0.resize(n / 64 + 1, 0);
        }
        self.0[n / 64] |= 1 << (n % 64);
    }

    fn has(&self, n: usize) -> bool {
        self.0.get(n / 64).is_some_and(|w| w >> (n % 64) & 1 == 1)
    }

    fn add(&mut self, other: &Past) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }
}

/// What an event says, if it's one of these
enum Says {
    Store { name: String, copies: u32, members: Vec<String> },
    /// this node is a member, or no longer
    Member { key: String, is: bool },
    Put { hash: String, size: u64, pieces: Vec<String> },
    Hold(Vec<String>),
    Check { of: String, hashes: Vec<String> },
    Nothing,
}

/// An event as it came, until its parents have been
struct Ev {
    id: String,
    /// the ntwk it's in
    ntwk: String,
    author: String,
    /// when its author says it was written, in ms since 1970, or 0
    time: u64,
    says: Says,
    parents: Vec<String>,
}

/// What stays of an event once it's judged
struct Judged {
    accepted: bool,
    /// the words on members it follows, its own among them
    seen: Past,
    /// the accepted events it follows: its parents or, for one that doesn't count, what that follows
    follows: BTreeSet<String>,
}

struct Put {
    id: String,
    author: String,
    time: u64,
    size: u64,
    pieces: Vec<String>,
}

/// A store ntwk, and what these rules accept of it
struct Store {
    id: String,
    /// every event of it this node holds, judged or not: what syncs
    ids: BTreeSet<String>,
    waiting: BTreeMap<String, Ev>,
    judged: BTreeMap<String, Judged>,
    accepted: u32,
    /// the accepted events nothing accepted follows
    heads: BTreeSet<String>,
    /// from its genesis, once here: its author, its name, and how many copies it keeps
    is: Option<(String, String, u32)>,
    /// every word on who's a member: whether it is, and the ones it follows
    said: Vec<(bool, Past)>,
    /// by key, which of those are on it
    about: BTreeMap<String, Vec<usize>>,
    /// by hash: what's put. More than one only if several put it at once
    puts: BTreeMap<String, Vec<Put>>,
    /// by piece: the bytes that have it
    pieces: BTreeMap<String, BTreeSet<String>>,
    /// by hash: the nodes that said they hold it, as members
    holds: BTreeMap<String, BTreeSet<String>>,
    /// by hash and node: when another member last saw that it does
    seen: BTreeMap<(String, String), u64>,
    /// and when this node last asked it to show it: not in the ntwk
    asked: BTreeMap<(String, String), u64>,
    /// followed, or another node of mine has it: wanted before it's here
    wanted: bool,
}

impl Store {
    fn new(id: &str) -> Self {
        Store {
            id: id.to_string(),
            ids: BTreeSet::new(),
            waiting: BTreeMap::new(),
            judged: BTreeMap::new(),
            accepted: 0,
            heads: BTreeSet::new(),
            is: None,
            said: Vec::new(),
            about: BTreeMap::new(),
            puts: BTreeMap::new(),
            pieces: BTreeMap::new(),
            holds: BTreeMap::new(),
            seen: BTreeMap::new(),
            asked: BTreeMap::new(),
            wanted: false,
        }
    }

    fn here(&self) -> bool {
        self.is.is_some()
    }

    /// Whether a node is a member, by the words on that which `seen` has (none: by all there are)
    fn member(&self, key: &str, seen: Option<&Past>) -> bool {
        let on: Vec<usize> = self.about.get(key).into_iter().flatten().copied().filter(|n| seen.is_none_or(|s| s.has(*n))).collect();
        // the ones none of the others follows
        let mut last = on.iter().filter(|n| !on.iter().any(|m| m != *n && self.said[*m].1.has(**n))).peekable();
        last.peek().is_some() && last.all(|n| self.said[*n].0)
    }

    fn members(&self) -> Vec<String> {
        self.about.keys().filter(|k| self.member(k, None)).cloned().collect()
    }

    /// Whether an event counts, by who was a member in what it follows
    fn judge(&self, e: &Ev, seen: &Past) -> bool {
        // the node has checked its signature, so it has an author: but nothing below is to rest on that
        if !is_hex(&e.author) {
            return false;
        }
        let Some((creator, ..)) = &self.is else { return matches!(e.says, Says::Store { .. }) && e.id == self.id };
        match &e.says {
            Says::Member { .. } => *creator == e.author,
            Says::Put { .. } => true,
            Says::Hold(_) => self.member(&e.author, Some(seen)),
            // a node's word on itself is no check
            Says::Check { of, .. } => *of != e.author && self.member(&e.author, Some(seen)),
            Says::Store { .. } | Says::Nothing => false,
        }
    }

    /// Judge an event whose parents have all been: ntwk-causal's order. Answers what it follows, if it counts
    fn deliver(&mut self, id: &str, put: &mut Vec<String>) -> Option<Vec<String>> {
        let e = self.waiting.remove(id)?;
        let (mut seen, mut follows) = (Past::default(), BTreeSet::new());
        for p in &e.parents {
            let Some(j) = self.judged.get(p) else { continue };
            seen.add(&j.seen);
            if j.accepted {
                follows.insert(p.clone());
            } else {
                follows.extend(j.follows.iter().cloned());
            }
        }
        let accepted = self.judge(&e, &seen);
        if accepted {
            self.accepted += 1;
            follows.iter().for_each(|f| {
                self.heads.remove(f);
            });
            self.heads.insert(e.id.clone());
            let mut say = |key: String, is: bool, past: &Past| {
                let n = self.said.len();
                self.said.push((is, past.clone()));
                self.about.entry(key).or_default().push(n);
                n
            };
            match e.says {
                Says::Store { name, copies, members } => {
                    for n in members.into_iter().map(|key| say(key, true, &Past::default())).collect::<Vec<_>>() {
                        seen.insert(n);
                    }
                    self.is = Some((e.author, name, copies));
                }
                Says::Member { key, is } => {
                    let n = say(key, is, &seen);
                    seen.insert(n);
                }
                Says::Put { hash, size, pieces } => {
                    for p in &pieces {
                        self.pieces.entry(p.clone()).or_default().insert(hash.clone());
                    }
                    put.push(hash.clone());
                    let puts = self.puts.entry(hash).or_default();
                    puts.push(Put { id: e.id, author: e.author, time: e.time, size, pieces });
                    puts.sort_by(|a, b| (a.time, &a.id).cmp(&(b.time, &b.id)));
                }
                Says::Hold(hashes) => hashes.into_iter().for_each(|h| {
                    self.holds.entry(h).or_default().insert(e.author.clone());
                }),
                // a clock that's far ahead would have this copy seen for as long as it is
                Says::Check { of, hashes } if e.time <= clock() + AHEAD => hashes.into_iter().for_each(|h| {
                    let at = self.seen.entry((h, of.clone())).or_default();
                    *at = e.time.max(*at);
                }),
                Says::Check { .. } | Says::Nothing => {}
            }
        }
        let after = accepted.then(|| follows.iter().cloned().collect());
        // what follows an accepted event follows that, and nothing before it
        self.judged.insert(id.to_string(), Judged { accepted, seen, follows: if accepted { BTreeSet::new() } else { follows } });
        after
    }

    /// The nodes that say they hold these bytes: each with when it was last seen to, and whether it counts
    fn holders<'a>(&'a self, hash: &str, now: u64, lately: u64) -> impl Iterator<Item = (&'a String, u64, bool)> {
        let hash = hash.to_string();
        self.holds.get(&hash).into_iter().flatten().map(move |node| {
            let seen = self.seen.get(&(hash.clone(), node.clone())).copied().unwrap_or(0);
            (node, seen, seen > 0 && now.saturating_sub(seen) < lately && self.member(node, None))
        })
    }

    fn blob(&self, hash: &str, now: u64, lately: u64) -> Option<Value> {
        let put = self.puts.get(hash)?.first()?;
        let all: Vec<_> = self.holders(hash, now, lately).collect();
        let holders = all.iter().map(|(node, seen, counts)| rec("holder", vec![("node", s(node)), ("seen", Value::U64(*seen)), ("counts", Value::Bool(*counts))])).collect();
        Some(rec(
            "blob",
            vec![
                ("ntwk", s(&self.id)),
                ("hash", s(hash)),
                ("size", Value::U64(put.size)),
                ("pieces", strings(&put.pieces)),
                ("author", s(&put.author)),
                ("time", Value::U64(put.time)),
                ("holders", list("holder", holders)),
                ("copies", Value::U32(all.iter().filter(|(.., counts)| *counts).count() as u32)),
            ],
        ))
    }

    /// Whether a node says it holds these bytes
    fn holds(&self, hash: &str, node: &str) -> bool {
        self.holds.get(hash).is_some_and(|nodes| nodes.contains(node))
    }
}

struct State {
    /// my key: my nodes know each other by it, whoever signs
    me: String,
    /// this node's own, by which it's a member, and its name, to sign with. "" if it's lost
    node: String,
    node_name: String,
    /// how long a check counts, in ms
    lately: u64,
    /// by id. One whose genesis isn't here yet too: its events may be stored before it, and wait
    ntwks: BTreeMap<String, Store>,
    /// this node has its key, to sign what counts with
    produces: bool,
    /// each ntwk the node told of, and the one these rules write of it: what they'd accept, if it's a store ntwk
    outputs: BTreeMap<String, String>,
    /// events of mine asked about, and whether a peer has shown it holds them
    asked: BTreeMap<String, bool>,
}

static STATE: StateCell<State> = StateCell::new();

// ── values ──────────────────────────────────────────────────────────────────

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

fn strings(v: &[String]) -> Value {
    Value::List { elem_type: ValueType::String, items: v.iter().map(|x| s(x)).collect() }
}

fn rec(name: &str, fields: Vec<(&str, Value)>) -> Value {
    Value::Record { type_name: name.to_string(), fields: fields.into_iter().map(|(n, v)| (n.to_string(), v)).collect() }
}

fn list(t: &str, items: Vec<Value>) -> Value {
    Value::List { elem_type: ValueType::Record(t.to_string()), items }
}

fn field<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    match v {
        Value::Record { fields, .. } => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
        _ => None,
    }
}

fn items(v: &Value) -> &[Value] {
    match v {
        Value::List { items, .. } => items,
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
    v.map(|l| items(l).iter().map(|x| text(Some(x))).collect()).unwrap_or_default()
}

fn as_bytes(v: Option<&Value>) -> Vec<u8> {
    v.map(|l| items(l).iter().filter_map(|x| if let Value::U8(b) = x { Some(*b) } else { None }).collect()).unwrap_or_default()
}

/// The ok of a result value
fn ok(v: Value) -> Result<Value, String> {
    match v {
        Value::Result { value: Ok(v), .. } => Ok(*v),
        Value::Result { value: Err(e), .. } => Err(text(Some(&e))),
        other => Err(format!("{:?}", other)),
    }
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

fn is_hex(x: &str) -> bool {
    store_bytes::is_hash(x)
}

/// An id or a key without its algorithm's name, or "" if it isn't one of that
fn bare<'a>(algorithm: &str, x: &'a str) -> &'a str {
    x.strip_prefix(algorithm).filter(|h| is_hex(h)).unwrap_or("")
}

/// Ids as the node has them
fn named(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    ids.into_iter().map(|id| format!("{}{}", ID, id)).collect()
}

fn unhex(h: &str) -> Option<Vec<u8>> {
    if h.len() % 2 != 0 {
        return None;
    }
    let n = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    h.as_bytes().chunks(2).map(|p| Some(n(p[0])? << 4 | n(p[1])?)).collect()
}

fn set_up() -> Result<(), String> {
    if STATE.is_set() {
        Ok(())
    } else {
        Err("store rules: not set up".to_string())
    }
}

/// These, in an order of chance
fn shuffled<T>(mut all: Vec<T>) -> Vec<T> {
    for i in (1..all.len()).rev() {
        all.swap(i, (random_u64() % (i as u64 + 1)) as usize);
    }
    all
}

// ── events ──────────────────────────────────────────────────────────────────

/// Whether this can be a store ntwk's name: one line
fn is_title(x: &str) -> bool {
    !x.trim().is_empty() && x.len() <= MAX_NAME && !x.contains(char::is_control)
}

/// What the lines of an event's body say that have this name
fn all_said<'a>(body: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    body.lines().filter_map(move |l| l.strip_prefix(name)?.strip_prefix(' '))
}

fn said<'a>(body: &'a str, name: &'a str) -> &'a str {
    all_said(body, name).next().unwrap_or("")
}

/// An event as ntwk-client read it, as these rules see it
fn read(e: &Value) -> Ev {
    let body = as_bytes(field(e, "body"));
    let body = core::str::from_utf8(&body).unwrap_or("");
    Ev {
        id: bare(ID, &text(field(e, "id"))).to_string(),
        ntwk: bare(ID, &text(field(e, "sm"))).to_string(),
        author: bare(ED25519, &text(field(e, "author"))).to_string(),
        time: said(body, "time").parse().unwrap_or(0),
        says: says(body).unwrap_or(Says::Nothing),
        parents: texts(field(e, "parents")).iter().map(|p| bare(ID, p).to_string()).collect(),
    }
}

fn says(body: &str) -> Option<Says> {
    let one = |algorithm: &str, x: &str| Some(bare(algorithm, x).to_string()).filter(|h| !h.is_empty());
    // all of them, or it isn't one of these
    let all = |algorithm: &str, name: &str| all_said(body, name).map(|x| one(algorithm, x)).collect::<Option<Vec<_>>>();
    let some = |hashes: Vec<String>| Some(hashes).filter(|h| !h.is_empty());
    Some(match said(body, "kind") {
        "store" => Says::Store {
            name: Some(said(body, "name")).filter(|n| is_title(n))?.to_string(),
            copies: said(body, "copies").parse().ok().filter(|n| *n > 0)?,
            members: all(ED25519, "member")?,
        },
        kind @ ("member" | "remove") => Says::Member { key: one(ED25519, said(body, "key"))?, is: kind == "member" },
        "put" => {
            let (size, pieces) = (said(body, "size").parse().ok()?, all(ID, "piece")?);
            Says::Put { hash: one(ID, said(body, "hash"))?, size, pieces }.right()?
        }
        "hold" => Says::Hold(some(all(ID, "bytes")?)?),
        "check" => Says::Check { of: one(ED25519, said(body, "of"))?, hashes: some(all(ID, "bytes")?)? },
        _ => return None,
    })
}

impl Says {
    /// What's put has as many pieces as its size comes to
    fn right(self) -> Option<Says> {
        match &self {
            Says::Put { size, pieces, .. } if *size == 0 || pieces.len() as u64 != pieces_of(*size) => None,
            _ => Some(self),
        }
    }
}

/// The name of the key to sign with
fn signer(name: &str) -> &str {
    if name.is_empty() {
        KEY
    } else {
        name
    }
}

/// Who writes with one of my keys, by its name
fn public(key: &str) -> Result<String, String> {
    node_key(signer(key).to_string()).map(|k| bare(ED25519, &k).to_string())
}

/// Write an event of a store ntwk, or, with none, the genesis of a new one: its body, with the time after its
/// first line. Answers its id
fn publish(key: &str, ntwk: Option<&str>, parents: Vec<String>, body: String) -> Result<String, String> {
    let (kind, rest) = body.split_once('\n').unwrap_or((&body, ""));
    let body = format!("{}\ntime {}\n{}", kind, clock(), rest);
    let sm = Value::Option { inner_type: ValueType::String, value: ntwk.map(|c| Box::new(Value::String(format!("{}{}", ID, c)))) };
    node_publish(signer(key).to_string(), sm, named(parents), body.into_bytes()).map(|id| bare(ID, &id).to_string())
}

/// Of a store ntwk that's here. "" is the one there is
fn of<R>(ntwk: &str, f: impl FnOnce(&State, &Store) -> Result<R, String>) -> Result<R, String> {
    set_up()?;
    STATE.with(|st| {
        let all: Vec<&Store> = st.ntwks.values().filter(|c| c.here() && (ntwk.is_empty() || c.id == ntwk)).collect();
        match all.as_slice() {
            [c] => f(st, c),
            [] if ntwk.is_empty() => Err("no store ntwk is here".to_string()),
            [] => Err("no such store ntwk, or it hasn't arrived yet".to_string()),
            _ => Err(format!("there's more than one store ntwk: say which, of {}", all.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", "))),
        }
    })
}

/// A store ntwk's heads, to be a new event's parents: it follows all that counts, so it's judged by the ntwk as it is
fn heads(c: &Store) -> Vec<String> {
    c.heads.iter().cloned().collect()
}

/// Say whether a node is a member, as the store ntwk's creator
fn say_member(ntwk: &str, key: &str, is: bool, key_name: &str) -> Result<String, String> {
    if !is_hex(key) {
        return Err(format!("a node's key is 64 hex, not {}", key));
    }
    let who = public(key_name)?;
    let (ntwk, parents) = of(ntwk, |_, c| match &c.is {
        Some((creator, name, _)) if *creator != who => Err(format!("only {}'s creator says who its members are: that's {}, and this is {}", name, creator, who)),
        _ => Ok((c.id.clone(), heads(c))),
    })?;
    publish(key_name, Some(&ntwk), parents, format!("kind {}\nkey {}{}\n", if is { "member" } else { "remove" }, ED25519, key))
}

/// Say something as this node, which has to be a member for it to count
fn say_as_member(ntwk: &str, body: String) -> Result<String, String> {
    let (name, parents) = of(ntwk, |st, c| match c.member(&st.node, None) {
        true => Ok((st.node_name.clone(), heads(c))),
        false => Err("this node isn't a member".to_string()),
    })?;
    publish(&name, Some(ntwk), parents, body)
}

fn lines(name: &str, hashes: &[String]) -> String {
    hashes.iter().map(|h| format!("{} {}{}\n", name, ID, h)).collect()
}

// ── ntwk:store/rules ────────────────────────────────────────────────────────

#[export(name = "ntwk:store/rules.setup")]
fn setup(node: String, watcher: String, lately: u64) -> Value {
    string((|| {
        if lately == 0 {
            return Err("a check has to count for some time".to_string());
        }
        node_use(node)?;
        let me = bare(ED25519, &node_key(KEY.to_string())?).to_string();
        // This node is mine: so what it writes of its own is my node's word. One whose key isn't here is still a
        // store of events, for me to read and write; what counts is written once the key is back
        let produces = match node_vouch(KEY.to_string()) {
            Ok(_) => true,
            Err(e) => {
                log(format!("store-rules: not writing what counts: {}", e));
                false
            }
        };
        let (node, node_name) = ok(identity_key()).map(|k| (bare(ED25519, &text(field(&k, "key"))).to_string(), text(field(&k, "name")))).unwrap_or_default();
        STATE.set(State { me: me.clone(), node, node_name, lately, ntwks: BTreeMap::new(), produces, outputs: BTreeMap::new(), asked: BTreeMap::new() });
        // every event from the first, and the ones still to come
        let every = Value::Option { inner_type: ValueType::List(Box::new(ValueType::String)), value: None };
        let since = Value::Option { inner_type: ValueType::U64, value: Some(Box::new(Value::U64(0))) };
        node_watch(watcher, every, since)?;
        Ok(me)
    })())
}

fn my_key() -> String {
    if STATE.is_set() {
        STATE.with(|st| st.me.clone())
    } else {
        String::new()
    }
}

#[export(name = "ntwk:store/rules.me")]
fn me() -> String {
    my_key()
}

#[export(name = "ntwk:store/rules.node")]
fn node() -> String {
    if STATE.is_set() {
        STATE.with(|st| st.node.clone())
    } else {
        String::new()
    }
}

#[export(name = "ntwk:store/rules.key")]
fn key(name: String) -> Value {
    string(set_up().and_then(|_| public(&name)))
}

#[export(name = "ntwk:store/rules.ntwks")]
fn ntwks() -> Value {
    let one = |c: &Store| {
        let (author, name, copies) = c.is.clone().unwrap_or_default();
        rec(
            "store",
            vec![
                ("id", s(&c.id)),
                ("name", s(&name)),
                ("author", s(&author)),
                ("copies", Value::U32(copies)),
                ("members", strings(&c.members())),
                ("events", Value::U32(c.accepted)),
                ("here", Value::Bool(c.here())),
            ],
        )
    };
    list("store", if STATE.is_set() { STATE.with(|st| st.ntwks.values().filter(|c| c.here() || c.wanted).map(one).collect()) } else { Vec::new() })
}

#[export(name = "ntwk:store/rules.blobs")]
fn blobs(ntwk: String) -> Value {
    let now = clock();
    let r = of(&ntwk, |st, c| {
        let mut all: Vec<(u64, &String)> = c.puts.iter().map(|(h, puts)| (puts[0].time, h)).collect();
        all.sort();
        Ok(list("blob", all.into_iter().filter_map(|(_, h)| c.blob(h, now, st.lately)).collect()))
    });
    answer(r, ValueType::List(Box::new(ValueType::Record("blob".to_string()))))
}

#[export(name = "ntwk:store/rules.find")]
fn find(ntwk: String, hash: String) -> Value {
    let now = clock();
    let r = set_up().and_then(|_| {
        STATE.with(|st| {
            let mut all = st.ntwks.values().filter(|c| ntwk.is_empty() || c.id == ntwk);
            all.find_map(|c| c.blob(&hash, now, st.lately)).ok_or_else(|| format!("nothing put in a store ntwk here is sha256:{}", hash))
        })
    });
    answer(r, ValueType::Record("blob".to_string()))
}

/// What each store ntwk says of the bytes that have this piece
fn with_piece(piece: &str, f: impl Fn(&State, &Store, &BTreeSet<String>) -> Vec<String>) -> Vec<String> {
    if !STATE.is_set() {
        return Vec::new();
    }
    let all: BTreeSet<String> = STATE.with(|st| st.ntwks.values().filter_map(|c| Some(f(st, c, c.pieces.get(piece)?))).flatten().collect());
    all.into_iter().collect()
}

#[export(name = "ntwk:store/rules.naming")]
fn naming(piece: String) -> Vec<String> {
    with_piece(&piece, |_, c, _| vec![c.id.clone()])
}

#[export(name = "ntwk:store/rules.holders")]
fn holders(piece: String) -> Vec<String> {
    with_piece(&piece, |_, c, hashes| hashes.iter().filter_map(|h| c.holds.get(h)).flatten().cloned().collect())
}

#[export(name = "ntwk:store/rules.mine")]
fn mine(piece: String) -> Vec<String> {
    with_piece(&piece, |st, c, hashes| hashes.iter().filter(|h| c.holds(h, &st.node)).cloned().collect())
}

#[export(name = "ntwk:store/rules.short")]
fn short(connected: Vec<String>) -> Value {
    let now = clock();
    let short = |st: &State| {
        let wait = ANSWER.min(st.lately / RETRY);
        let mut all = Vec::new();
        for c in st.ntwks.values().filter(|c| c.member(&st.node, None)) {
            let n = c.is.as_ref().map_or(0, |(.., copies)| *copies);
            for hash in c.puts.keys().filter(|h| !c.holds(h, &st.node)) {
                let holders: Vec<_> = c.holders(hash, now, st.lately).collect();
                // one that's there may still show its copy: it hasn't been asked for long, or has only just been
                let may_show = |node: &String| connected.contains(node) && c.member(node, None) && c.asked.get(&(hash.clone(), node.clone())).is_none_or(|at| now.saturating_sub(*at) < wait || now.saturating_sub(*at) >= st.lately);
                if (holders.iter().filter(|(.., counts)| *counts).count() as u32) < n && !holders.iter().any(|(node, _, counts)| !counts && may_show(node)) {
                    all.push((c.id.clone(), hash.clone()));
                }
            }
        }
        all
    };
    let some = if STATE.is_set() { shuffled(STATE.with(short)) } else { Vec::new() };
    let blobs = STATE.is_set().then(|| STATE.with(|st| some.iter().take(AT_ONCE).filter_map(|(ntwk, hash)| st.ntwks[ntwk].blob(hash, now, st.lately)).collect()));
    list("blob", blobs.unwrap_or_default())
}

#[export(name = "ntwk:store/rules.held-size")]
fn held_size() -> u64 {
    if !STATE.is_set() {
        return 0;
    }
    // the same bytes in two store ntwks are kept once
    let sizes: BTreeMap<String, u64> = STATE.with(|st| {
        let of = |c: &Store| c.puts.iter().filter(|(h, _)| c.holds(h, &st.node)).map(|(h, puts)| (h.clone(), puts[0].size)).collect::<Vec<_>>();
        st.ntwks.values().flat_map(of).collect()
    });
    sizes.values().sum()
}

#[export(name = "ntwk:store/rules.due")]
fn due(node: String) -> Value {
    if !STATE.is_set() {
        return list("due", Vec::new());
    }
    let now = clock();
    // whether one has to be looked at now; and with it, all that would have to be soon
    let (any, all): (bool, Vec<(String, String)>) = STATE.with(|st| {
        let (mut any, mut all) = (false, Vec::new());
        for c in st.ntwks.values().filter(|c| node != st.node && c.member(&st.node, None) && c.member(&node, None)) {
            let for_long = |at: Option<&u64>, part: u64| at.is_none_or(|at| now.saturating_sub(*at) >= st.lately / part);
            for hash in c.puts.keys().filter(|h| c.holds(h, &node)) {
                let copy = (hash.clone(), node.clone());
                if for_long(c.seen.get(&copy), 2 * AGAIN) && for_long(c.asked.get(&copy), RETRY) {
                    any |= for_long(c.seen.get(&copy), AGAIN);
                    all.push((c.id.clone(), copy.0));
                }
            }
        }
        (any, all)
    });
    let mut all = if any { shuffled(all) } else { Vec::new() };
    // of one store ntwk at a time, as a check is
    if let Some((one, _)) = all.first().cloned() {
        all.retain(|(ntwk, _)| *ntwk == one);
    }
    let due = all.into_iter().take(AT_ONCE).map(|(ntwk, hash)| {
        let n = random_u64();
        let piece = STATE.with_mut(|st| {
            let c = st.ntwks.get_mut(&ntwk).expect("a store ntwk that's here");
            c.asked.insert((hash.clone(), node.clone()), now);
            let pieces = &c.puts[&hash][0].pieces;
            pieces[(n % pieces.len() as u64) as usize].clone()
        });
        rec("due", vec![("ntwk", s(&ntwk)), ("hash", s(&hash)), ("piece", s(&piece))])
    });
    list("due", due.collect())
}

#[export(name = "ntwk:store/rules.start")]
fn start(name: String, members: Vec<String>, copies: u32, key: String) -> Value {
    string((|| {
        set_up()?;
        let name = name.trim();
        if !is_title(name) {
            return Err(format!("a store ntwk's name is one line, at most {} bytes", MAX_NAME));
        }
        if let Some(bad) = members.iter().find(|m| !is_hex(m)) {
            return Err(format!("a node's key is 64 hex, not {}", bad));
        }
        let members: String = members.iter().map(|m| format!("member {}{}\n", ED25519, m)).collect();
        publish(&key, None, Vec::new(), format!("kind store\nname {}\nnonce {:016x}\ncopies {}\n{}", name, random_u64(), if copies == 0 { COPIES } else { copies }, members))
    })())
}

#[export(name = "ntwk:store/rules.member")]
fn member(ntwk: String, key: String, key_name: String) -> Value {
    string(say_member(&ntwk, &key, true, &key_name))
}

#[export(name = "ntwk:store/rules.remove")]
fn remove(ntwk: String, key: String, key_name: String) -> Value {
    string(say_member(&ntwk, &key, false, &key_name))
}

#[export(name = "ntwk:store/rules.put")]
fn put(ntwk: String, hash: String, size: u64, pieces: Vec<String>, key: String) -> Value {
    string((|| {
        let body = format!("kind put\nhash {}{}\nsize {}\n{}", ID, hash, size, lines("piece", &pieces));
        if !matches!(says(&body), Some(Says::Put { .. })) {
            return Err("what's put goes by its hash, and has a piece for each 64 KiB of it, at least one".to_string());
        }
        if pieces.len() > MAX_PIECES {
            return Err("what's put is at most 800 MB, for now".to_string());
        }
        let (ntwk, parents) = of(&ntwk, |_, c| Ok((c.id.clone(), (!c.puts.contains_key(&hash)).then(|| heads(c)))))?;
        match parents {
            Some(parents) => publish(&key, Some(&ntwk), parents, body),
            None => Ok(String::new()),
        }
    })())
}

#[export(name = "ntwk:store/rules.hold")]
fn hold(ntwk: String, hash: String) -> Value {
    string(say_as_member(&ntwk, format!("kind hold\n{}", lines("bytes", &[hash]))))
}

#[export(name = "ntwk:store/rules.check")]
fn check(ntwk: String, node: String, hashes: Vec<String>) -> Value {
    string(say_as_member(&ntwk, format!("kind check\nof {}{}\n{}", ED25519, node, lines("bytes", &hashes))))
}

#[export(name = "ntwk:store/rules.follow")]
fn follow(ntwk: String) -> Value {
    let r = set_up().and_then(|_| {
        if !is_hex(&ntwk) {
            return Err(format!("a store ntwk's id is 64 hex, not {}", ntwk));
        }
        want(&ntwk);
        Ok(Value::Tuple(vec![]))
    });
    answer(r, ValueType::Tuple(vec![]))
}

fn want(ntwk: &str) {
    STATE.with_mut(|st| st.ntwks.entry(ntwk.to_string()).or_insert_with(|| Store::new(ntwk)).wanted = true);
}

#[export(name = "ntwk:store/rules.held")]
fn held(id: String) -> bool {
    STATE.is_set() && STATE.with_mut(|st| *st.asked.entry(id).or_insert(false))
}

/// An event as ntwk-causal takes it: it waits for every parent, as all of a store ntwk's are in it
fn given(e: &Ev) -> Value {
    let all = Value::Option { inner_type: ValueType::List(Box::new(ValueType::String)), value: None };
    rec("given", vec![("id", s(&e.id)), ("ntwk", s(&e.ntwk)), ("parents", strings(&e.parents)), ("waits-for", all)])
}

/// Of the events the node told of, the ids of the ones to read: not the accepts these rules wrote, of which there may be
/// as many. The node tells of what an output is of first, as it was there first
fn to_read(stored: &[Value]) -> Vec<String> {
    let id = |e: &Value| text(field(e, "id"));
    if !STATE.with(|st| st.produces) {
        return stored.iter().map(id).collect();
    }
    let mut ids = Vec::new();
    for e in stored {
        let ntwk = text(field(e, "sm"));
        let (known, own) = STATE.with(|st| (st.outputs.contains_key(&ntwk), st.outputs.values().any(|o| *o == ntwk)));
        if own {
            continue;
        }
        if !known {
            match output(ntwk.clone(), RULES.to_string()) {
                Ok(o) => {
                    STATE.with_mut(|st| st.outputs.insert(ntwk, o));
                }
                Err(e) => log(format!("store-rules: {}", e)),
            }
        }
        ids.push(id(e));
    }
    ids
}

#[export(name = "ntwk:store/rules.noted")]
fn noted(msg: Vec<u8>) -> Value {
    let answer = |events: Vec<Value>, policy: bool, put: &[String]| rec("noted", vec![("events", list("stored-event", events)), ("policy", Value::Bool(policy)), ("put", strings(put))]);
    let none = || answer(Vec::new(), false, &[]);
    if !STATE.is_set() {
        return none();
    }
    let Value::Option { value: Some(n), .. } = notification(msg) else { return none() };
    let ids = to_read(items(field(&n, "stored").unwrap_or(&Value::Bool(false))));
    if ids.is_empty() {
        return none();
    }
    let got = match ok(node_events(ids)) {
        Ok(got) => got,
        Err(e) => {
            log(format!("store-rules: reading what the node stored: {}", e));
            return none();
        }
    };
    let (mut stored, mut policy, mut put) = (Vec::new(), false, Vec::new());
    let mut of: BTreeMap<String, Vec<Ev>> = BTreeMap::new();
    for ev in items(&got).iter().map(read) {
        stored.push(rec("stored-event", vec![("id", s(&ev.id)), ("scopes", strings(&[ev.ntwk.clone()]))]));
        of.entry(ev.ntwk.clone()).or_default().push(ev);
    }
    for (ntwk, evs) in of {
        let new = causal_take(ntwk.clone(), list("given", evs.iter().map(given).collect()));
        let accepts = STATE.with_mut(|st| {
            let c = st.ntwks.entry(ntwk.clone()).or_insert_with(|| Store::new(&ntwk));
            let before = c.here();
            for ev in evs {
                if c.ids.insert(ev.id.clone()) {
                    c.waiting.insert(ev.id.clone(), ev);
                }
            }
            let mut accepts = Vec::new();
            for place in items(&new) {
                let id = text(field(place, "id"));
                if let Some(follows) = c.deliver(&id, &mut put) {
                    accepts.push(rec("accepted", vec![("event", s(&format!("{}{}", ID, id))), ("follows", strings(&named(follows)))]));
                }
            }
            policy |= before != c.here();
            accepts
        });
        if !accepts.is_empty() && STATE.with(|st| st.produces) {
            // what the node couldn't take goes with the next ones, or at the next start
            if let Err(e) = write_accepts(format!("{}{}", ID, ntwk), RULES.to_string(), list("accepted", accepts)) {
                log(format!("store-rules: writing what counts of {}: {}", &ntwk[..12], e));
            }
        }
    }
    answer(stored, policy, &put)
}

// ── ntwk:sync/app: a store ntwk syncs with whoever has it ───────────────────

#[export(name = "ntwk:sync/app.key")]
fn app_key() -> String {
    my_key()
}

#[export(name = "ntwk:sync/app.sign")]
fn app_sign(data: Vec<u8>) -> Result<Vec<u8>, String> {
    let sig = key_sign(KEY.to_string(), data)?;
    unhex(&sig).filter(|b| b.len() == 64).ok_or_else(|| "sign: not 64 bytes".to_string())
}

#[export(name = "ntwk:sync/app.nonce")]
fn app_nonce() -> String {
    format!("{:016x}{:016x}", random_u64(), random_u64())
}

#[export(name = "ntwk:sync/app.knows")]
fn app_knows(_key: String) -> bool {
    STATE.is_set()
}

#[export(name = "ntwk:sync/app.offer")]
fn app_offer(_key: String) -> Vec<String> {
    if !STATE.is_set() {
        return Vec::new();
    }
    STATE.with(|st| st.ntwks.values().filter(|c| c.here() || c.wanted).map(|c| c.id.clone()).collect())
}

#[export(name = "ntwk:sync/app.take-up")]
fn app_take_up(key: String, scope: String) -> bool {
    // another node of mine has a store ntwk: so do I
    let mine = is_hex(&scope) && !key.is_empty() && key == my_key();
    if mine {
        want(&scope);
    }
    mine
}

fn under<'a>(ids: &'a BTreeSet<String>, prefix: &str) -> Vec<&'a String> {
    ids.range(prefix.to_string()..).take_while(|i| i.starts_with(prefix)).collect()
}

#[export(name = "ntwk:sync/app.ids")]
fn app_ids(scope: String, prefix: String) -> Vec<String> {
    if !STATE.is_set() {
        return Vec::new();
    }
    STATE.with_mut(|st| {
        // listing one event by its whole id: what a peer that holds it said so for (see held)
        if let Some(held) = st.asked.get_mut(&prefix) {
            *held = true;
        }
    });
    STATE.with(|st| st.ntwks.get(&scope).map(|c| under(&c.ids, &prefix).into_iter().cloned().collect()).unwrap_or_default())
}

/// The sum mod 2^256 of ids, as 64 hex
fn sum(ids: &[&String]) -> String {
    let mut acc = [0u64; 4];
    for id in ids {
        let mut carry = 0u128;
        for limb in (0..4).rev() {
            let part = id.get(limb * 16..limb * 16 + 16).and_then(|p| u64::from_str_radix(p, 16).ok()).unwrap_or(0);
            let t = acc[limb] as u128 + part as u128 + carry;
            acc[limb] = t as u64;
            carry = t >> 64;
        }
    }
    acc.iter().map(|l| format!("{:016x}", l)).collect()
}

#[export(name = "ntwk:sync/app.fingerprints")]
fn app_fingerprints(scope: String, prefixes: Vec<String>) -> Value {
    let empty = BTreeSet::new();
    let items = if !STATE.is_set() {
        Vec::new()
    } else {
        STATE.with(|st| {
            let ids = st.ntwks.get(&scope).map(|c| &c.ids).unwrap_or(&empty);
            prefixes
                .iter()
                .map(|p| {
                    let these = under(ids, p);
                    rec("fingerprint", vec![("sum", s(&sum(&these))), ("count", Value::U64(these.len() as u64))])
                })
                .collect()
        })
    };
    list("fingerprint", items)
}

#[export(name = "ntwk:sync/app.in-scopes")]
fn app_in_scopes(scopes: Vec<String>, ids: Vec<String>) -> Vec<String> {
    if !STATE.is_set() {
        return Vec::new();
    }
    STATE.with(|st| ids.into_iter().filter(|i| scopes.iter().any(|sc| st.ntwks.get(sc).is_some_and(|c| c.ids.contains(i)))).collect())
}

#[export(name = "ntwk:sync/app.scopes-of")]
fn app_scopes_of(t: Vec<u8>) -> Vec<String> {
    match ok(read_event(t)) {
        Ok(e) => vec![read(&e).ntwk],
        Err(_) => Vec::new(),
    }
}

#[export(name = "ntwk:sync/app.get")]
fn app_get(ids: Vec<String>) -> Value {
    let mut files = ok(node_files(named(ids))).unwrap_or_else(|_| list("event-file", Vec::new()));
    // named as the protocol asked for them
    if let Value::List { items, .. } = &mut files {
        for (n, v) in items.iter_mut().filter_map(|f| if let Value::Record { fields, .. } = f { Some(fields) } else { None }).flatten() {
            if n == "id" {
                *v = s(bare(ID, &text(Some(v))));
            }
        }
    }
    files
}

#[export(name = "ntwk:sync/app.admit")]
fn app_admit(file: Vec<u8>) -> Result<String, String> {
    node_admit(file).map(|id| bare(ID, &id).to_string())
}
