//! One-shot commands, for people, scripts and agents: `store-ntwk put`, `ls`, `get`, ...
//!
//! As ntwk-tickets' are. Each starts an app of its own, with a node no other process is using, unlisted and
//! without its actors' logs; catches up with the cores on this machine; does the one thing; and, if it
//! wrote something, waits until another node has it. stdout is the answer (a table, or JSON), stderr is
//! everything else.

use std::cell::RefCell;
use std::process::ExitCode;
use std::time::Duration;

use store_ntwk::names::find_ntwk;
use store_ntwk::{when, App, Blob, Identity, Options, Store, UNLISTED};
use tokio::time::sleep;

use crate::{home, USAGE};

pub const COMMANDS: [&str; 8] = ["me", "new", "follow", "member", "remove", "ls", "put", "get"];

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Asked wrongly; no other node is up; timed out (as timeout(1) says it)
pub const MISUSED: u8 = 2;
const ALONE: u8 = 3;
const TIMED_OUT: u8 = 124;

/// How often the app is asked again while waiting
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
struct Args {
    json: bool,
    timeout: Duration,
    identity: Option<Identity>,
    /// the store ntwk: its name, or the start of its id
    ntwk: Option<String>,
    /// me's: the node's that stays up here
    node: bool,
    // new's
    members: Vec<String>,
    copies: u32,
    /// get's: where to write it
    out: Option<String>,
    /// the command's arguments
    words: Vec<String>,
}

fn parse(command: &str, args: &[&str]) -> Result<Args, String> {
    let mut a = Args { json: false, timeout: DEFAULT_TIMEOUT, identity: None, ntwk: None, node: false, members: Vec::new(), copies: 0, out: None, words: Vec::new() };
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        if !arg.starts_with('-') {
            a.words.push(arg.to_string());
            continue;
        }
        let mut value = || it.next().map(|v| v.to_string()).ok_or(format!("{arg} wants a value"));
        match arg {
            "--json" => a.json = true,
            "--as" => {
                let who = value()?;
                a.identity = Some(Identity::named(&who).ok_or(format!("--as is runner or coordinator, not {who}"))?);
            }
            "--in" if !matches!(command, "me" | "new" | "follow") => a.ntwk = Some(value()?),
            "--node" if command == "me" => a.node = true,
            "--member" if command == "new" => {
                let k = value()?.to_ascii_lowercase();
                a.members.push(Some(k).filter(|k| is_key(k)).ok_or("--member is a node's key, 64 hex: `store-ntwk me --node` says it")?);
            }
            "--copies" if command == "new" => {
                let v = value()?;
                a.copies = v.parse().ok().filter(|n| *n > 0).ok_or(format!("--copies is a number of them, not {v}"))?;
            }
            "-o" if command == "get" => a.out = Some(value()?),
            "--timeout" => {
                let v = value()?;
                a.timeout = v.parse().ok().filter(|n| *n > 0).map(Duration::from_secs).ok_or(format!("--timeout is a number of seconds, not {v}"))?;
            }
            _ => return Err(format!("{command} has no option {arg}")),
        }
    }
    let right = match (command, a.words.len()) {
        ("me" | "ls", n) => n == 0,
        (_, n) => n == 1,
    };
    if !right {
        return Err(format!("{command}: wrong arguments"));
    }
    Ok(a)
}

/// Why a command didn't do it
enum Failed {
    /// no other node is up that would take it
    Alone(String),
    Because(String),
}

impl From<String> for Failed {
    fn from(e: String) -> Self {
        Failed::Because(e)
    }
}

pub async fn main(command: &str, args: &[&str]) -> ExitCode {
    let args = match parse(command, args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("store-ntwk: {e}\n{USAGE}");
            return ExitCode::from(MISUSED);
        }
    };
    let waiting = RefCell::new("starting up".to_string());
    match tokio::time::timeout(args.timeout, run(command, &args, &waiting)).await {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(Failed::Because(e))) => {
            eprintln!("store-ntwk: {e}");
            ExitCode::FAILURE
        }
        Ok(Err(Failed::Alone(what))) => {
            eprintln!("store-ntwk: {what} (a keeper or `store-ntwk keep` runs one), so nothing was written");
            ExitCode::from(ALONE)
        }
        Err(_) => {
            eprintln!("store-ntwk: timed out after {}s: {}", args.timeout.as_secs(), waiting.borrow());
            ExitCode::from(TIMED_OUT)
        }
    }
}

async fn run(command: &str, args: &Args, waiting: &RefCell<String>) -> Result<(), Failed> {
    let now = |what: String| *waiting.borrow_mut() = what;
    // read first: a file that isn't there needs no node to say so
    let data = match command {
        "put" => Some(std::fs::read(&args.words[0]).map_err(|e| format!("{}: {e}", args.words[0]))?),
        _ => None,
    };
    let mut opts = Options::new(home(), UNLISTED.to_string());
    opts.identity = args.identity;
    let app = App::run_spare(opts).await?;
    let words: Vec<&str> = args.words.iter().map(|w| w.as_str()).collect();
    if command == "me" {
        let key = if args.node { app.node_key(&home()).await? } else { app.author().await? };
        return print(args.json, &key, || println!("{key}")).map_err(Failed::from);
    }

    now("catching up with the other nodes".to_string());
    let alone = app.caught_up().await?.is_none();
    match command {
        "ls" => {
            if alone {
                eprintln!("store-ntwk: no other node is up here: this is what was known last");
            }
            return ls(&app, args).await;
        }
        "get" => return get(&app, args, now).await,
        _ => {}
    }

    // nothing is written until someone is there to take it: else it would wait in this node, and
    // happen whenever a later command took that up
    if alone {
        return Err(Failed::Alone("no other node is up here".to_string()));
    }
    let me = app.key().to_string();
    if matches!(command, "new" | "follow") {
        // one that's new here is taken up only by nodes of mine
        if !app.connected().await?.iter().any(|p| p.key == me) {
            return Err(Failed::Alone("no other node of yours is up here".to_string()));
        }
        let id = if command == "new" {
            app.start(words[0], &args.members, args.copies).await?
        } else {
            let id = words[0].to_ascii_lowercase();
            app.follow(&id).await?;
            id
        };
        now(format!("no node that's up has {id}"));
        let store = loop {
            if let Some(p) = app.ntwks().await?.into_iter().find(|p| p.id == id && p.here) {
                break p;
            }
            sleep(POLL).await;
        };
        reached(&app, &id, &id, Some(&me), now).await?;
        return print(args.json, &store, || print_store(&store)).map_err(Failed::from);
    }

    let ntwks = app.ntwks().await?;
    let store = find_ntwk(&ntwks, args.ntwk.as_deref())?;
    if !app.connected().await?.iter().any(|p| p.ntwks.contains(&store.id)) {
        return Err(Failed::Alone(format!("no other node with {} is up here", line(&store.name))));
    }
    if let Some(data) = data {
        let blob = put(&app, store, &data, now).await?;
        return print(args.json, &blob, || print_blob(&blob, store.copies)).map_err(Failed::from);
    }
    let (node, is) = (key(words[0])?, command == "member");
    // so already: nothing to write
    if store.members.contains(&node) != is {
        let id = app.member(&store.id, &node, is).await?;
        reached(&app, &store.id, &id, None, now).await?;
    }
    let store = app.ntwks().await?.into_iter().find(|c| c.id == store.id).ok_or("the store ntwk is gone".to_string())?;
    print(args.json, &store, || print_store(&store)).map_err(Failed::from)
}

/// Put bytes, and wait until a member holds them: this node is gone after, and isn't one
async fn put(app: &App, store: &Store, data: &[u8], now: impl Fn(String)) -> Result<Blob, String> {
    now("keeping its bytes here".to_string());
    let (hash, event) = app.put(&store.id, data).await?;
    if !event.is_empty() {
        reached(app, &store.id, &event, None, &now).await?;
    }
    now(format!("sha256:{hash} is put, but no member that's up holds it yet, as far as this node knows. Its bytes are kept here: a node that stays up in this home hands them out"));
    loop {
        if let Some(blob) = app.blobs(&store.id).await?.into_iter().find(|b| b.hash == hash && !b.holders.is_empty()) {
            return Ok(blob);
        }
        sleep(POLL).await;
    }
}

/// Wait until this node's core has placed an event it wrote, and another node has it
async fn reached(app: &App, ntwk: &str, event: &str, whose: Option<&str>, now: impl Fn(String)) -> Result<(), String> {
    now("it's written, but no other node has said it has it. It's kept here, and goes out with a later command".to_string());
    while !app.reached(ntwk, event, whose).await? {
        sleep(POLL).await;
    }
    Ok(())
}

/// A node's key said whole
fn key(k: &str) -> Result<String, String> {
    Some(k.to_ascii_lowercase()).filter(|k| is_key(k)).ok_or(format!("{k} isn't a node's key, 64 hex: `store-ntwk me --node` says it"))
}

fn is_key(k: &str) -> bool {
    k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn ls(app: &App, args: &Args) -> Result<(), Failed> {
    #[derive(serde::Serialize)]
    struct Listed {
        #[serde(flatten)]
        store: Store,
        blobs: Vec<Blob>,
    }
    let mut ntwks = app.ntwks().await?;
    ntwks.retain(|c| c.here);
    ntwks.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    if args.ntwk.is_some() {
        let one = find_ntwk(&ntwks, args.ntwk.as_deref())?.id.clone();
        ntwks.retain(|c| c.id == one);
    }
    let mut all = Vec::new();
    for store in ntwks {
        all.push(Listed { blobs: app.blobs(&store.id).await?, store });
    }
    print(args.json, &all, || {
        for l in &all {
            print_store(&l.store);
            l.blobs.iter().for_each(|b| print_blob(b, l.store.copies));
        }
    })
    .map_err(Failed::from)
}

async fn get(app: &App, args: &Args, now: impl Fn(String)) -> Result<(), Failed> {
    let hash = args.words[0].to_ascii_lowercase();
    let hash = Some(hash.strip_prefix("sha256:").unwrap_or(&hash)).filter(|h| is_key(h)).ok_or(format!("{} isn't a sha256: 64 hex", args.words[0]))?;
    let ntwk = match &args.ntwk {
        Some(_) => find_ntwk(&app.ntwks().await?, args.ntwk.as_deref())?.id.clone(),
        None => String::new(),
    };
    let blob = loop {
        let f = app.fetch(&ntwk, hash).await?;
        if let Some(b) = f.blob {
            break b;
        }
        now(format!("{} of its {} pieces are here: the next get goes on from there", f.have, f.pieces));
        sleep(POLL).await;
    };
    if let Some(out) = &args.out {
        std::fs::write(out, app.bytes(&blob).await?).map_err(|e| format!("{out}: {e}"))?;
    }
    let n = app.ntwks().await?.into_iter().find(|c| c.id == blob.ntwk).map_or(0, |c| c.copies);
    print(args.json, &blob, || print_blob(&blob, n)).map_err(Failed::from)
}

// ── answers ─────────────────────────────────────────────────────────────────

fn print(json: bool, v: &(impl serde::Serialize + ?Sized), table: impl FnOnce()) -> Result<(), String> {
    if json {
        println!("{}", serde_json::to_string_pretty(v).map_err(|e| e.to_string())?);
    } else {
        table();
    }
    Ok(())
}

/// Others' words on one line, as this terminal should have them: nothing that moves its cursor
fn line(x: &str) -> String {
    x.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

fn print_store(c: &Store) {
    println!("{}  {}  by {}  keeps {} of each", line(&c.name), c.id, c.author, c.copies);
    for m in &c.members {
        println!("  member {m}");
    }
}

fn print_blob(b: &Blob, n: u32) {
    let on = when(b.time).map(|t| format!("  {}", t.split('T').next().unwrap_or(""))).unwrap_or_default();
    println!("  sha256:{}  {} bytes  {} of {n} copies  by {}{on}", b.hash, b.size, b.copies, &b.author[..8]);
    for h in &b.holders {
        println!("    {}  {}{}", &h.node[..8], when(h.seen).map_or("not seen yet".to_string(), |t| format!("seen {t}")), if h.counts { "" } else { "  (doesn't count)" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_command_means_and_what_it_cannot() {
        let k = "ab".repeat(32);
        let a = parse("new", &["ours", "--member", &k, "--member", &k.to_uppercase(), "--copies", "3"]).unwrap();
        assert_eq!((a.members, a.copies), (vec![k.clone(), k.clone()], 3));
        let a = parse("get", &[&k, "-o", "f", "--timeout", "5", "--in", "ours", "--as", "runner"]).unwrap();
        assert_eq!((a.out.as_deref(), a.timeout, a.ntwk.as_deref(), a.identity), (Some("f"), Duration::from_secs(5), Some("ours"), Some(Identity::Runner)));
        assert!(parse("me", &["--node"]).unwrap().node && parse("put", &["f"]).is_ok() && parse("member", &[&k]).is_ok());
        for (command, args) in [
            ("new", vec![]),
            ("new", vec!["ours", "--member", "me"]),
            ("new", vec!["ours", "--copies", "0"]),
            ("new", vec!["ours", "--in", "x"]),
            ("ls", vec!["x"]),
            ("ls", vec!["--node"]),
            ("put", vec![]),
            ("put", vec!["a", "b"]),
            ("put", vec!["a", "-o", "b"]),
            ("get", vec!["a", "-o"]),
            ("member", vec![]),
            ("ls", vec!["--timeout", "0"]),
            ("me", vec!["--as", "me"]),
        ] {
            assert!(parse(command, &args).is_err(), "{command} {args:?}");
        }
    }
}
