//! The one-shot commands, as a script runs them: the built binary, a process each, against a `keep` that's
//! one too, or keepers with the app as nix builds it for them (`nix develop .#test` says where both are).
//! Everything they'd share with yours (homes, keys, the peers folder) is in a folder of the test's.

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

struct World {
    dir: tempfile::TempDir,
}

/// Someone at a machine: their keys, and the machine's homes and peers folder
#[derive(Clone, Copy)]
struct Someone<'a> {
    world: &'a World,
    keys: &'static str,
    machine: &'static str,
    /// the folder of a home there, besides which there can be others
    home: &'static str,
}

/// A process that's stopped however the test ends
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl World {
    fn new() -> World {
        World { dir: tempfile::tempdir().unwrap() }
    }

    fn at(&self, p: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(p)
    }

    /// Write a file: its path
    fn file(&self, name: &str, data: &[u8]) -> String {
        std::fs::write(self.at(name), data).unwrap();
        self.at(name).to_string_lossy().into_owned()
    }

    fn on(&self, machine: &'static str) -> Someone<'_> {
        Someone { world: self, keys: "me", machine, home: "store" }
    }
}

impl Someone<'_> {
    fn at(&self, p: &str) -> PathBuf {
        self.world.at(self.machine).join(p)
    }

    fn env(&self, mut c: Command) -> Command {
        c.env("STORE_NTWK_HOME", self.at(self.home)).env("NTWK_KEYS", self.world.at("keys").join(self.keys)).env("NTWK_PEERS", self.at("peers")).env("KEEPER_HOME", self.at("keeper"));
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_store-ntwk"));
        c.args(args);
        self.env(c)
    }

    /// Run what stays up, until it's listed among the store nodes
    async fn up(&self, mut c: Command) -> Kill {
        // a tunnel is a file there too, but isn't named by an address
        let listed = || std::fs::read_dir(self.at("peers/store")).map_or(0, |d| d.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("127.")).count());
        let before = listed();
        let k = Kill(c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        for _ in 0..600 {
            if listed() > before {
                return k;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it didn't start");
    }

    async fn keep(&self) -> Kill {
        self.up(self.command(&["keep"])).await
    }

    /// A keeper with examples/keep.toml, but for where things are, that syncs here, and has a check count this long
    async fn keeper(&self, sync: &str, lately: &str) -> Kill {
        let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("no ${name}: run the tests in nix develop .#test"));
        let mut list = include_str!("../examples/keep.toml").to_string();
        for (from, to) in [
            ("~/.local/share/keeper/packages/store/store-app.wasm\"", format!("{}/store-app.wasm\"", env("STORE_APP"))),
            ("~/.local/share/store-ntwk\"", format!("{}\"", self.at("store").display())),
            ("127.0.0.1:7805", sync.to_string()),
            (r#""50G", ""]"#, format!(r#""50G", "{lately}"]"#)),
        ] {
            assert_eq!(list.matches(from).count(), 1, "{from}");
            list = list.replace(from, &to);
        }
        assert!(!list.lines().any(|l| !l.starts_with('#') && l.contains('~')), "nothing of yours: {list}");
        std::fs::create_dir_all(self.at("")).unwrap();
        std::fs::write(self.at("keep.toml"), list).unwrap();
        let mut c = Command::new(env("KEEPER"));
        c.arg("run").arg("--list").arg(self.at("keep.toml"));
        self.up(self.env(c)).await
    }

    /// Run a command to its end, with longer than its own minute: every test runs at once
    fn cmd(&self, args: &[&str]) -> impl std::future::Future<Output = Output> + 'static {
        let mut all = vec![args[0], "--timeout", "120"];
        all.extend(&args[1..]);
        let c = self.command(&all).spawn().unwrap();
        async move { tokio::task::spawn_blocking(move || c.wait_with_output().unwrap()).await.unwrap() }
    }

    /// Run a command that should succeed: its stdout
    async fn ok(&self, args: &[&str]) -> String {
        let o = self.cmd(args).await;
        assert!(o.status.success(), "{args:?}: {o:?}");
        out(&o)
    }

    async fn json(&self, args: &[&str]) -> Value {
        let mut all = vec![args[0], "--json"];
        all.extend(&args[1..]);
        serde_json::from_str(&self.ok(&all).await).unwrap()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).trim().to_string()
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("{v} isn't text"))
}

/// This many bytes, no two pieces alike
fn data(len: usize) -> Vec<u8> {
    (0u32..).flat_map(|n| n.wrapping_mul(2654435761).to_le_bytes()).take(len).collect()
}

/// Commands on a machine whose node stays up and is a member: what's put there it holds
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_put_is_held_by_the_node_that_stays_up() {
    let w = World::new();
    let me = w.on("here");
    let bytes = data(200_000);
    let file = w.file("some", &bytes);
    // with no other node up nothing is written
    let (alone, not, none) = tokio::join!(me.cmd(&["new", "ours"]), me.cmd(&["put", "no such file"]), me.cmd(&["me", "--node"]));
    assert_eq!((alone.status.code(), not.status.code(), none.status.code()), (Some(3), Some(1), Some(1)), "{alone:?} {not:?} {none:?}");
    assert!(err(&alone).contains("nothing was written") && err(&none).contains("no node has stayed up in this home yet"));

    let _k = me.keep().await;
    let why = me.cmd(&["put", &file]).await;
    assert!(err(&why).contains("no store ntwk is here"), "{why:?}");
    let node = me.ok(&["me", "--node"]).await;
    me.ok(&["new", "ours"]).await;
    let store = me.json(&["member", &node]).await;
    assert_eq!((&store["members"], &store["copies"]), (&serde_json::json!([node]), &serde_json::json!(2)));
    let blob = me.json(&["put", &file]).await;
    assert_eq!((text(&blob["hash"]), blob["size"].as_u64(), text(&blob["holders"][0]["node"])), (store_bytes::sha256(&bytes).as_str(), Some(200_000), node.as_str()));
    assert_eq!((&blob["copies"], &blob["holders"][0]["seen"]), (&serde_json::json!(0), &Value::Null), "no other member has seen it");
    // put again, there's nothing to write
    assert_eq!(me.json(&["put", &file]).await["time"], blob["time"]);
    let ls = me.ok(&["ls"]).await;
    assert!(ls.contains("0 of 2 copies") && ls.contains("not seen yet") && ls.contains("keeps 2 of each"), "{ls}");
    let to = w.at("got");
    me.ok(&["get", &format!("sha256:{}", text(&blob["hash"])), "-o", to.to_str().unwrap()]).await;
    assert!(std::fs::read(&to).unwrap() == bytes);
    let why = me.cmd(&["get", &"0".repeat(64)]).await;
    assert!(why.status.code() == Some(1) && err(&why).contains("nothing put in a store ntwk here is"), "{why:?}");
    me.ok(&["remove", &node]).await;
    assert_eq!(me.json(&["ls"]).await[0]["members"], serde_json::json!([]));
}

/// Three machines of mine, each with a keeper that runs the app and nothing more. The mac reaches the others, as
/// through ssh tunnels. It isn't a member, and goes away: what was put there is on the two others, and each has seen
/// that the other has it
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_put_on_a_machine_that_goes_is_kept_by_the_others_under_a_keeper() {
    let w = World::new();
    let (mac, one, two) = (w.on("mac"), w.on("one"), w.on("two"));
    let [near, a, b] = [(); 3].map(|_| ntwk_syncer::free_address().unwrap());
    for (machine, others) in [(&mac, vec![("one", &a), ("two", &b)]), (&one, vec![("two", &b)])] {
        std::fs::create_dir_all(machine.at("peers/store")).unwrap();
        for (name, at) in others {
            std::fs::write(machine.at("peers/store").join(name), format!("{at}\n")).unwrap();
        }
    }
    let (up, _one, _two) = tokio::join!(mac.keeper(&near, "1h"), one.keeper(&a, "1h"), two.keeper(&b, "1h"));
    let (first, second) = tokio::join!(one.ok(&["me", "--node"]), two.ok(&["me", "--node"]));
    mac.ok(&["new", "ours", "--member", &first, "--member", &second]).await;
    let bytes = data(300_000);
    let blob = mac.json(&["put", &w.file("some", &bytes)]).await;
    let hash = text(&blob["hash"]).to_string();
    let begun = std::time::Instant::now();
    let mut ls = Value::Null;
    while begun.elapsed() < Duration::from_secs(240) {
        ls = one.json(&["ls"]).await;
        if ls[0]["blobs"][0]["copies"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(ls[0]["blobs"][0]["copies"], 2, "{ls:#}");
    println!("two copies, at a host's own pace: {:?}", begun.elapsed());
    drop(up);
    for machine in [&one, &two] {
        let to = w.at(machine.machine).join("got");
        machine.ok(&["get", &hash, "-o", to.to_str().unwrap()]).await;
        assert!(std::fs::read(&to).unwrap() == bytes);
        assert!(machine.at("store/bytes").read_dir().unwrap().count() == 5);
    }
}
