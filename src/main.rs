//! `store-ntwk`: bytes by hash, kept in at least n copies across a ntwk's members. The runtime and what runs in it:
//! src/runtime.rs.
//!
//!   store-ntwk keep              a node that stays up: a member, once a store ntwk says so
//!   store-ntwk <command> ...     do one thing, and exit once it's done (oneshot.rs)
//!
//! All of it is in `$STORE_NTWK_HOME`, or `~/.local/share/store-ntwk`: `keep`'s node, the bytes, which
//! every node here shares, and a node for each command that runs at once in `spare`. Each signs with your
//! key (`$NTWK_KEYS`, or `~/.local/share/ntwk/keys`). The nodes that stay up list themselves in
//! `$NTWK_PEERS/store`, where the others find them.

mod oneshot;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use store_ntwk::{App, Options};
use tokio::signal::unix::{signal, SignalKind};

const USAGE: &str = "usage: store-ntwk keep [--follow <id>] [--room <50G>] [--lately <12h>]
                                            a node that stays up. As a member it takes what there are too few
                                            copies of, up to this much (else: as much as there is), and a
                                            check counts for this long (a day). It has the store ntwks of
                                            your other nodes; someone else's, by its id
       store-ntwk <command> [options]       one command:
         me [--node]                        your key (or with --as, that identity's);
                                            with --node, that of the node that stays up here, to be a member by
         new <name> [--member <node's key>]... [--copies <n>]
                                            start a store ntwk, that keeps n copies of each thing (2)
         follow <id>                        have someone else's, by its id
         member <node's key>                make a node a member of one you started
         remove <node's key>                and no longer
         ls                                 what's put, how many copies of it count, and who holds it
         put <file>                         have a file's bytes kept: done once a member holds them
         get <sha256> [-o <file>]           fetch bytes by their hash, and write them to a file
       each with [--json], [--timeout <seconds>] (60), and [--as runner|coordinator]: signed by this
       machine's agent runner, or by the session that coordinates your agents. --in <name|id> says which
       store ntwk, if you have more than one. Exits 0 when done, 1 if it failed, 2 if it was asked
       wrongly, 3 if no other node is up to have what's written (nothing is, then), 124 if it timed out";

fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("STORE_NTWK_HOME") {
        return PathBuf::from(h);
    }
    let base = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join(".local/share/store-ntwk")
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
    match args.as_slice() {
        ["keep", rest @ ..] => match options(rest) {
            None => {
                eprintln!("{USAGE}");
                ExitCode::from(oneshot::MISUSED)
            }
            Some(set) => match keep(set).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("store-ntwk: {e}");
                ExitCode::FAILURE
            }
            },
        },
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [command, rest @ ..] if oneshot::COMMANDS.contains(command) => oneshot::main(command, rest).await,
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(oneshot::MISUSED)
        }
    }
}

/// What `keep` is told: --follow, --room and --lately. None if it's something else
fn options(args: &[&str]) -> Option<[String; 3]> {
    let mut set = <[String; 3]>::default();
    for pair in args.chunks(2) {
        let [name, value] = pair else { return None };
        set[["--follow", "--room", "--lately"].iter().position(|n| n == name)?] = value.to_string();
    }
    Some(set)
}

/// A node and core, up until this is stopped
async fn keep([follow, room, lately]: [String; 3]) -> Result<(), String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let app = App::run(Options { follow, room, lately, ..Options::new(home(), ntwk_syncer::free_address()?) }).await?;
    println!("store-ntwk keep: syncing on {} (you are {}; data in {})", app.listen(), &app.key()[..16], home().display());
    let gone = async {
        // the root starts its core again if that ends: it's over only if it can't
        let mut misses = 0;
        while misses < 5 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            misses = if app.core().await.is_ok() { 0 } else { misses + 1 };
        }
    };
    tokio::select! {
        r = tokio::signal::ctrl_c() => r.map_err(|e| e.to_string()),
        _ = term.recv() => Ok(()),
        _ = gone => Err("the app has stopped".to_string()),
    }
}
