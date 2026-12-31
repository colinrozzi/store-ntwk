//! The app from bytes: in a runtime that has none of its packages built in, its root is given its children's
//! wasms (`ntwk:store/app.setup-from`), as by whoever resolved their names.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ntwk_host::{call, theater, NODE_MANIFEST, NODE_WASM};
use theater::actor::ActorHandle;
use theater::config::actor_manifest::{FileSystemHandlerConfig, ManifestConfig};
use theater::config::permissions::RuntimePermissions;
use theater::handler::HandlerRegistry;
use theater::id::TheaterId;
use theater::messages::{default_init_state, TheaterCommand};
use theater::pack_bridge::Value;
use theater::utils::ResourceCache;
use theater_handler_keys::{KeysHandler, KeysHandlerConfig};
use theater_handler_message_server::{MessageRouter, MessageServerHandler};
use theater_handler_random::{RandomHandler, RandomHandlerConfig};
use theater_handler_tcp::{TcpHandler, TcpHandlerConfig};
use theater_handler_timer::{TimerHandler, TimerHandlerConfig};
use tokio::sync::{mpsc, oneshot};

const APP_WASM: &[u8] = include_bytes!("../app/target/wasm32-unknown-unknown/release/store_app.wasm");
const CORE_WASM: &[u8] = include_bytes!("../build/store-core.wasm");

/// What a spawner grants the app. Not `built_in_only`: its children's wasms are the spawner's
const GRANT: &str = r#"
name = "store-app"
version = "0.1.0"
package = "store-app"
handler = [
    { type = "self" },
    { type = "rpc" },
    { type = "message-server" },
    { type = "random" },
    { type = "timer" },
    { type = "lifecycle" },
    { type = "runtime" },
    { type = "filesystem", path = "{home}" },
    { type = "keys", keys = ["ntwk-me", "ntwk-node-*", "ntwk-coordinator"] },
    { type = "tcp", allowed_listen = ["{sync}"] },
]
[permission_policy.runtime]
type = "restrict"
config = { children = true }
"#;

/// A runtime with no packages of its own, and the app's root in it, not set up
struct Host {
    commands: mpsc::UnboundedSender<TheaterCommand>,
    root: ActorHandle,
    home: tempfile::TempDir,
    _keys: tempfile::TempDir,
    sync: String,
}

impl Host {
    async fn new() -> Host {
        let (home, keys) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let sync = ntwk_syncer::free_address().unwrap();
        let (commands, rx) = mpsc::unbounded_channel();
        let children = RuntimePermissions { inspect: false, mutate: false, children: true, built_in_only: false };
        let files = FileSystemHandlerConfig { path: Some(home.path().into()), new_dir: None, allowed_commands: None };
        let mut registry = HandlerRegistry::new();
        registry.register(theater_handler_self::SelfHandler::new(theater_handler_self::SelfHostConfig {}, commands.clone(), None).with_show_logs(true));
        registry.register(theater_handler_rpc::RpcHandler::new(commands.clone()));
        registry.register(MessageServerHandler::new(None, MessageRouter::new()));
        registry.register(RandomHandler::new(RandomHandlerConfig::default()));
        registry.register(TimerHandler::new(TimerHandlerConfig::default()));
        registry.register(theater_handler_lifecycle::LifecycleHandler::new(commands.clone()));
        registry.register(theater_handler_filesystem::FileSystemHandler::new(files, None));
        registry.register(KeysHandler::new(KeysHandlerConfig { dir: Some(keys.path().into()) }));
        registry.register(TcpHandler::new(TcpHandlerConfig { allowed_listen: Some(vec![sync.clone()]), allowed_connect: None, ..Default::default() }));
        registry.register(theater_handler_runtime::RuntimeHandler::new(theater_handler_runtime::RuntimeHostConfig {}, Some(children)));
        let tx = commands.clone();
        tokio::spawn(async move {
            let mut rt = theater::theater_runtime::TheaterRuntime::new(tx, rx, registry, Arc::new(ResourceCache::new()), theater_native::TokioSpawn).await.unwrap();
            let _ = rt.run().await;
        });

        let grant = GRANT.replace("{home}", &path(home.path())).replace("{sync}", &sync);
        let (response_tx, id) = oneshot::channel();
        commands
            .send(TheaterCommand::SetupActor {
                wasm_bytes: APP_WASM.to_vec(),
                name: Some("store-app".into()),
                manifest: Some(ManifestConfig::from_toml_str(&grant).unwrap()),
                init_state: default_init_state(),
                response_tx,
                subscription_tx: None,
                parent_id: None,
            })
            .unwrap();
        let root = handle(&commands, id.await.unwrap().unwrap()).await.unwrap();
        call(&root, "theater:simple/actor.init", vec![]).await.unwrap();
        Host { commands, root, home, _keys: keys, sync }
    }

    /// What setup takes
    fn args(&self) -> Vec<Value> {
        let home = path(self.home.path());
        vec![s(&format!("{home}/node")), s(&format!("{home}/bytes")), s(&self.sync), s("ntwk-coordinator"), s(NODE_MANIFEST), s(""), s("1G"), s("")]
    }

    /// Set the app up from its children's wasms: answers its core's id
    async fn setup_from(&self, node: &[u8], core: &[u8]) -> Result<String, String> {
        let args = self.args().into_iter().chain([Value::Bytes(node.to_vec()), Value::Bytes(core.to_vec())]).collect();
        call(&self.root, "ntwk:store/app.setup-from", args).await.map(text)
    }

    /// Call the core the root is running now
    async fn core(&self, f: &str, args: Vec<Value>) -> Result<Value, String> {
        let id = text(call(&self.root, "ntwk:store/app.core", vec![]).await?);
        let core = handle(&self.commands, TheaterId::parse(&id).unwrap()).await.ok_or("the core's gone")?;
        call(&core, &format!("ntwk:store/core.{f}"), args).await
    }

    async fn until<T, F: std::future::Future<Output = Result<T, String>>>(&self, f: impl Fn() -> F) -> T {
        let mut last = String::new();
        for _ in 0..300 {
            match f().await {
                Ok(x) => return x,
                Err(e) => last = e,
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never: {last}");
    }
}

async fn handle(commands: &mpsc::UnboundedSender<TheaterCommand>, id: TheaterId) -> Option<ActorHandle> {
    let (response_tx, rx) = oneshot::channel();
    commands.send(TheaterCommand::GetActorHandle { actor_id: id, response_tx }).unwrap();
    rx.await.unwrap()
}

fn path(p: &Path) -> String {
    std::fs::canonicalize(p).unwrap().to_string_lossy().into_owned()
}

fn s(x: &str) -> Value {
    Value::String(x.into())
}

fn text(v: Value) -> String {
    match v {
        Value::String(x) => x,
        other => panic!("not text: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_app_runs_its_children_from_bytes_and_starts_them_again() {
    let host = Host::new().await;
    call(&host.root, "ntwk:store/app.setup", host.args()).await.expect_err("this runtime has no ntwk-node of its own");

    let old = host.setup_from(NODE_WASM, CORE_WASM).await.unwrap();
    let me = text(host.core("me", vec![]).await.unwrap());
    assert_eq!(me.len(), 64, "{me}");
    // its core has the other key it was set up with
    assert_ne!(text(host.core("key", vec![s("ntwk-coordinator")]).await.unwrap()), me);

    // a core started again is of the same bytes
    let (response_tx, stopped) = oneshot::channel();
    host.commands.send(TheaterCommand::StopActor { actor_id: TheaterId::parse(&old).unwrap(), response_tx }).unwrap();
    stopped.await.unwrap().unwrap();
    assert_eq!(text(host.until(|| host.core("me", vec![])).await), me);
    assert_ne!(text(call(&host.root, "ntwk:store/app.core", vec![]).await.unwrap()), old);

    // what a list says wrongly, it's told
    for (at, bad, why) in [(6, "50", "50G"), (7, "soon", "12h"), (5, "ours", "64 hex")] {
        let host = Host::new().await;
        let mut args = host.args();
        args[at] = s(bad);
        args.extend([Value::Bytes(NODE_WASM.to_vec()), Value::Bytes(CORE_WASM.to_vec())]);
        let said = call(&host.root, "ntwk:store/app.setup-from", args).await.unwrap_err();
        assert!(said.contains(why), "{said}");
    }
}
