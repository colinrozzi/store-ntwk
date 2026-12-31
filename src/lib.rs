//! store-ntwk, from a host: run the app, and talk to its store core.
//!
//! [`App::run`] starts a Theater runtime (runtime.rs) and the root actor in it, which spawns the app's node
//! and store core as its children. The commands and the tests are this host: they call the core through
//! [`App`].
//!
//! ```ignore
//! let app = store_ntwk::App::run(Options::new(home, ntwk_syncer::free_address()?)).await?;
//! let ntwk = app.start("ours", &[app.node().await?], 2).await?;
//! ```

pub mod names;
pub mod runtime;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ntwk_host::theater::actor::ActorHandle;
use ntwk_host::theater::id::TheaterId;
use ntwk_host::theater::pack_bridge::{Value, ValueType};
use store_bytes::{sha256, PIECE};

/// Where store cores on this machine list themselves, to find each other: `$NTWK_PEERS/store`
pub fn default_peers_dir() -> PathBuf {
    ntwk_syncer::default_peers_dir().join("store")
}

/// A store ntwk
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Store {
    pub id: String,
    pub name: String,
    /// its creator, who says which nodes are its members
    pub author: String,
    /// how many copies it keeps of each thing that's put in it
    pub copies: u32,
    /// its member nodes, by their keys
    pub members: Vec<String>,
    /// how many events count so far
    pub events: u32,
    /// false while it's being followed and hasn't arrived
    pub here: bool,
}

/// A node that says it holds some bytes
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Holder {
    pub node: String,
    /// when another member last saw that it does, in ms since 1970, or 0. In JSON it's text, or null
    #[serde(serialize_with = "as_text")]
    pub seen: u64,
    /// it's a member, and that was lately: it's a copy
    pub counts: bool,
}

/// Bytes that were put in a store ntwk
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Blob {
    pub ntwk: String,
    /// the sha256 of all of it, and of each piece in turn
    pub hash: String,
    pub size: u64,
    pub pieces: Vec<String>,
    pub author: String,
    /// when its author says it was put, as `seen`
    #[serde(serialize_with = "as_text")]
    pub time: u64,
    pub holders: Vec<Holder>,
    /// how many of them count now, by this node's clock
    pub copies: u32,
}

/// A time in ms since 1970 as text, if it is one
pub fn when(ms: u64) -> Option<String> {
    let at = i64::try_from(ms).ok().filter(|ms| *ms > 0)?;
    Some(chrono::DateTime::from_timestamp_millis(at)?.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn as_text<S: serde::Serializer>(ms: &u64, to: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&when(*ms), to)
}

/// How far a fetch is
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub have: u32,
    pub pieces: u32,
    /// once all of it is here
    pub blob: Option<Blob>,
}

/// A core this one is connected to
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// whose it is: empty until it has proved it
    pub key: String,
    /// which node it is: empty until it has said it
    pub node: String,
    /// the ids of the store ntwks synced with it
    pub ntwks: Vec<String>,
}

/// Who an event can be signed as, besides you: `--as <name>`. Only what's written is signed with
/// their key; the node is yours whoever writes, and proves itself with `ntwk-me`
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Identity {
    /// this machine's agent runner, for one of its agents. A runner makes its key: with none here
    /// there's no runner, and a new key would be nobody's
    Runner,
    /// the session that hands out your agents' work. Its key is made the first time it's asked for
    Coordinator,
}

impl Identity {
    pub fn named(name: &str) -> Option<Identity> {
        match name {
            "runner" => Some(Identity::Runner),
            "coordinator" => Some(Identity::Coordinator),
            _ => None,
        }
    }

    /// Its key's name, among yours
    pub fn key_name(self) -> &'static str {
        match self {
            Identity::Runner => "ntwk-runner",
            Identity::Coordinator => "ntwk-coordinator",
        }
    }
}

/// What to run
pub struct Options {
    /// the app's files: the bytes in `home/bytes`, which every app with this home shares, and its node's
    /// store in `home/node`
    pub home: PathBuf,
    /// your keys ([`ntwk_host::default_keys`])
    pub keys: PathBuf,
    /// where the core syncs. On port 0 (any free one) no other core can be told where it is, so it
    /// isn't listed: it connects to the ones that are ([`UNLISTED`])
    pub sync: String,
    /// where the cores on this machine list themselves (none: not listed, and finding no one)
    pub peers_dir: Option<PathBuf>,
    /// who it writes as, if not as you
    pub identity: Option<Identity>,
    /// the id of a store ntwk to follow, or ""
    pub follow: String,
    /// how much this node may take, as in "50G" ("": as much as there is), and how long a check counts, as in "12h"
    /// ("": a day)
    pub room: String,
    pub lately: String,
}

impl Options {
    /// Your keys, listed in [`default_peers_dir`]
    pub fn new(home: impl Into<PathBuf>, sync: String) -> Self {
        Options { home: home.into(), keys: ntwk_host::default_keys(), sync, peers_dir: Some(default_peers_dir()), identity: None, follow: String::new(), room: String::new(), lately: String::new() }
    }
}

/// Where a core syncs that others needn't find: any free port, unlisted. For an app that's gone
/// again soon, as every core keeps trying the addresses it has found
pub const UNLISTED: &str = "127.0.0.1:0";

/// How often an unlisted core looks for others
const LOOK: Duration = Duration::from_secs(1);

/// How long nothing new must arrive for [`App::caught_up`], and the longest it waits for that
const QUIET: Duration = Duration::from_millis(500);
const PATIENCE: Duration = Duration::from_secs(5);

/// How many homes [`App::run_spare`] tries
const SPARES: u32 = 1000;

/// A node's folder is one app's at a time: its node reads its store once, at start, and then only adds to
/// it. None: another app has it. The lock goes with the file, however the process ends
fn lock(home: &Path) -> Result<Option<File>, String> {
    std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let path = home.join("lock");
    let file = File::options().create(true).truncate(false).write(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

/// The addresses listed in a peers folder
fn listed(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok()).map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect()
}

/// Tell the root of every core listed in `dir`: it connects to the ones new to it
async fn meet(root: &ActorHandle, dir: &Path) {
    for address in listed(dir) {
        let _ = runtime::call(root, "ntwk:store/peers.add-peer", vec![s(&address)]).await;
    }
}

/// A task that ends with its owner
struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The app, running. Dropping it takes it out of the peers folder
pub struct App {
    runtime: runtime::Runtime,
    root: ActorHandle,
    key: String,
    identity: Option<Identity>,
    sync: String,
    _discovery: ntwk_syncer::Discovery,
    _looking: Option<Task>,
    _lock: File,
}

impl App {
    pub async fn run(opts: Options) -> Result<App, String> {
        match lock(&opts.home)? {
            Some(l) => App::run_locked(&opts, &opts.home, l, true).await,
            None => Err(format!("{} is in use by another store-ntwk", opts.home.display())),
        }
    }

    /// Run beside the app that has this home, if one does: with a node of its own, the first that no other
    /// app is using of `spare/1`, `spare/2`, ... in it. Its store is kept for whoever is next. What its
    /// actors log isn't shown
    pub async fn run_spare(opts: Options) -> Result<App, String> {
        for n in 1..=SPARES {
            let spare = opts.home.join("spare").join(n.to_string());
            if let Some(l) = lock(&spare)? {
                return App::run_locked(&opts, &spare, l, false).await;
            }
        }
        Err(format!("every node in {} is in use", opts.home.join("spare").display()))
    }

    /// `own` is in the home, or is it: what this app shares with no other
    async fn run_locked(opts: &Options, own: &Path, lock: File, logs: bool) -> Result<App, String> {
        if opts.identity == Some(Identity::Runner) {
            // asking for a key makes it, and a new one would be no runner's
            let key = opts.keys.join("ntwk-runner.key");
            if !key.exists() {
                return Err(format!("no runner's key here: a runner makes one, {}", key.display()));
            }
        }
        let also = opts.identity.map(Identity::key_name);
        let full = |p: &Path| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
        let (home, own) = (full(&opts.home)?, full(own)?);
        let listen = vec![opts.sync.clone()];
        let runtime = runtime::start(&home, &opts.keys, listen.clone(), logs)?;
        let root = runtime.spawn_root(&home, listen, also).await?;
        let folder = |p: PathBuf| s(&p.to_string_lossy());
        let setup = vec![folder(own.join("node")), folder(home.join("bytes")), s(&opts.sync), s(also.unwrap_or("")), s(ntwk_host::NODE_MANIFEST), s(&opts.follow), s(&opts.room), s(&opts.lately)];
        runtime::call(&root, "ntwk:store/app.setup", setup).await?;
        let unlisted = opts.sync.ends_with(":0");
        let list_in = if unlisted { None } else { opts.peers_dir.clone() };
        let discovery = ntwk_syncer::discover(root.clone(), "ntwk:store/peers", opts.sync.clone(), list_in)?;
        let looking = match opts.peers_dir.clone().filter(|_| unlisted) {
            Some(dir) => {
                // once now, so whoever is up is connected to by the time this answers
                meet(&root, &dir).await;
                let root = root.clone();
                Some(Task(tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(LOOK).await;
                        meet(&root, &dir).await;
                    }
                })))
            }
            None => None,
        };
        let mut app = App { runtime, root, key: String::new(), identity: opts.identity, sync: opts.sync.clone(), _discovery: discovery, _looking: looking, _lock: lock };
        app.key = text(app.call("me", vec![]).await?);
        Ok(app)
    }

    /// The core the root is running now
    pub async fn core(&self) -> Result<(TheaterId, ActorHandle), String> {
        let id = text(runtime::call(&self.root, "ntwk:store/app.core", vec![]).await?);
        let id = TheaterId::parse(&id).map_err(|e| e.to_string())?;
        Ok((id, self.runtime.handle(id).await?))
    }

    async fn call(&self, f: &str, args: Vec<Value>) -> Result<Value, String> {
        let (_, core) = self.core().await?;
        ntwk_host::call(&core, &format!("ntwk:store/core.{f}"), args).await
    }

    /// The runtime, for a test that reaches into it
    pub fn runtime(&self) -> &runtime::Runtime {
        &self.runtime
    }

    /// My key: who I write as (unless as another [`Identity`]), and how my nodes know each other
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Where it syncs
    pub fn listen(&self) -> &str {
        &self.sync
    }

    pub async fn ntwks(&self) -> Result<Vec<Store>, String> {
        let v = self.call("ntwks", vec![]).await?;
        Ok(items(Some(&v))
            .iter()
            .map(|c| Store {
                id: string(field(c, "id")),
                name: string(field(c, "name")),
                author: string(field(c, "author")),
                copies: u32_of(field(c, "copies")),
                members: strings(field(c, "members")),
                events: u32_of(field(c, "events")),
                here: is(field(c, "here")),
            })
            .collect())
    }

    /// What's put in a store ntwk ("": the one there is), by when
    pub async fn blobs(&self, ntwk: &str) -> Result<Vec<Blob>, String> {
        let v = self.call("blobs", vec![s(ntwk)]).await?;
        Ok(items(Some(&v)).iter().map(blob).collect())
    }

    /// Start a store ntwk that keeps this many copies of each thing (0: two) on these member nodes, by their keys:
    /// answers its id
    pub async fn start(&self, name: &str, members: &[String], copies: u32) -> Result<String, String> {
        let members = members.iter().map(|m| s(m)).collect();
        self.call("start", vec![s(name), list(ValueType::String, members), Value::U32(copies), self.writes_with()]).await.map(text)
    }

    /// As a store ntwk's creator, make a node a member, or no longer (`is`)
    pub async fn member(&self, ntwk: &str, node: &str, is: bool) -> Result<String, String> {
        self.call(if is { "member" } else { "remove" }, vec![s(ntwk), s(node), self.writes_with()]).await.map(text)
    }

    /// Put bytes: keep them here, and write the event. Answers their sha256, and the event's id ("": they were put
    /// already)
    pub async fn put(&self, ntwk: &str, data: &[u8]) -> Result<(String, String), String> {
        let mut pieces = Vec::new();
        for piece in data.chunks(PIECE) {
            pieces.push(s(&text(self.call("keep", vec![Value::Bytes(piece.to_vec())]).await?)));
        }
        match self.call("put", vec![s(ntwk), list(ValueType::String, pieces), self.writes_with()]).await? {
            Value::Tuple(t) if t.len() == 2 => Ok((string(t.first()), string(t.get(1)))),
            other => Err(format!("{other:?}")),
        }
    }

    /// Sync a store ntwk from whoever has it
    pub async fn follow(&self, ntwk: &str) -> Result<(), String> {
        self.call("follow", vec![s(ntwk)]).await.map(|_| ())
    }

    /// Ask for what's missing of what was put, by its sha256, and answer how far it is: ask again until it has the
    /// blob. `ntwk` is "" for any
    pub async fn fetch(&self, ntwk: &str, hash: &str) -> Result<Fetched, String> {
        let v = self.call("fetch", vec![s(ntwk), s(hash)]).await?;
        let got = match field(&v, "blob") {
            Some(Value::Option { value: Some(b), .. }) => Some(blob(b)),
            _ => None,
        };
        Ok(Fetched { have: u32_of(field(&v, "have")), pieces: u32_of(field(&v, "pieces")), blob: got })
    }

    /// The bytes, once they're fetched
    pub async fn bytes(&self, b: &Blob) -> Result<Vec<u8>, String> {
        let mut data = Vec::new();
        for p in &b.pieces {
            data.extend_from_slice(&self.call("piece", vec![s(p)]).await?.as_bytes().ok_or("a piece that isn't bytes")?);
        }
        if sha256(&data) != b.hash {
            return Err(format!("the bytes kept here aren't sha256:{}", b.hash));
        }
        Ok(data)
    }

    /// This node's own key, by which it's a member
    pub async fn node(&self) -> Result<String, String> {
        self.call("node", vec![]).await.map(text)
    }

    /// The name of the key it writes with: "" for yours
    fn writes_with(&self) -> Value {
        s(self.identity.map_or("", Identity::key_name))
    }

    /// The key it writes with: mine, or its identity's
    pub async fn author(&self) -> Result<String, String> {
        self.call("key", vec![self.writes_with()]).await.map(text)
    }

    /// The key of the node that stays up in this home, which it's named by as a member. Its folder has the key's
    /// name; it has none until it has run
    pub async fn node_key(&self, home: &Path) -> Result<String, String> {
        let path = home.join("node/key");
        let name = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}: no node has stayed up in this home yet, as `store-ntwk keep` or a keeper has it", path.display()))?;
        self.call("key", vec![s(name.trim())]).await.map(text)
    }

    /// Whether another node holds this event of a store ntwk: one with this key, or any if none. It's
    /// asked each time, and answers in its own: ask again until it's true
    pub async fn reached(&self, ntwk: &str, event: &str, key: Option<&str>) -> Result<bool, String> {
        Ok(is(Some(&self.call("reached", vec![s(ntwk), s(event), s(key.unwrap_or(""))]).await?)))
    }

    /// The cores this one is connected to
    pub async fn connected(&self) -> Result<Vec<Peer>, String> {
        let v = runtime::call(&self.root, "ntwk:store/peers.connected", vec![]).await?;
        Ok(items(Some(&v)).iter().map(|p| Peer { key: string(field(p, "key")), node: string(field(p, "node")), ntwks: strings(field(p, "ntwks")) }).collect())
    }

    /// Whether this app has caught up with the others it's connected to (none, if it's connected to
    /// none): each has shown its key, every store ntwk synced with it has arrived, and then nothing more
    /// has for a while ([`QUIET`]). The protocol doesn't say when one is in step, so quiet is the
    /// best sign there is. Gives up on that after [`PATIENCE`], but not on a core that has yet to
    /// show its key when there's no other: that may be the only one there is
    pub async fn caught_up(&self) -> Result<Option<bool>, String> {
        let start = tokio::time::Instant::now();
        let (mut last, mut since) = (None, start);
        loop {
            let peers = self.connected().await?;
            if peers.is_empty() {
                return Ok(None);
            }
            let met: Vec<Peer> = peers.iter().filter(|p| !p.key.is_empty()).cloned().collect();
            let ntwks = self.ntwks().await?;
            let here = |id: &String| ntwks.iter().any(|p| p.here && p.id == *id);
            let whole = met.len() == peers.len() && met.iter().all(|p| p.ntwks.iter().all(here));
            let any = !met.is_empty();
            let now = Some((met, ntwks));
            if now != last {
                (last, since) = (now, tokio::time::Instant::now());
            }
            if whole && since.elapsed() >= QUIET {
                return Ok(Some(true));
            }
            if any && start.elapsed() >= PATIENCE {
                return Ok(Some(false));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn add_peer(&self, address: &str) -> Result<(), String> {
        runtime::call(&self.root, "ntwk:store/peers.add-peer", vec![s(address)]).await.map(|_| ())
    }

    /// One more tick than its host's, for a test that has no minutes to wait
    pub async fn tick(&self) -> Result<(), String> {
        runtime::call(&self.root, "ntwk:store/peers.tick", vec![]).await.map(|_| ())
    }

    pub async fn status(&self) -> Result<String, String> {
        runtime::call(&self.root, "ntwk:store/peers.status", vec![]).await.map(text)
    }
}

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

fn list(elem_type: ValueType, items: Vec<Value>) -> Value {
    Value::List { elem_type, items }
}

fn text(v: Value) -> String {
    match v {
        Value::String(x) => x,
        other => format!("{other:?}"),
    }
}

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

fn string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        _ => String::new(),
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    items(v).iter().map(|x| string(Some(x))).collect()
}

fn is(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

fn u32_of(v: Option<&Value>) -> u32 {
    match v {
        Some(Value::U32(n)) => *n,
        _ => 0,
    }
}

fn u64_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::U64(n)) => *n,
        _ => 0,
    }
}

fn blob(b: &Value) -> Blob {
    let holder = |h: &Value| Holder { node: string(field(h, "node")), seen: u64_of(field(h, "seen")), counts: is(field(h, "counts")) };
    Blob {
        ntwk: string(field(b, "ntwk")),
        hash: string(field(b, "hash")),
        size: u64_of(field(b, "size")),
        pieces: strings(field(b, "pieces")),
        author: string(field(b, "author")),
        time: u64_of(field(b, "time")),
        holders: items(field(b, "holders")).iter().map(holder).collect(),
        copies: u32_of(field(b, "copies")),
    }
}
