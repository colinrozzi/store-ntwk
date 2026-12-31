//! The Theater runtime store-ntwk runs in, and the root actor in it.
//!
//! One runtime per process. In it, one actor of the host's, the root (`app/`), which is the app: the
//! host grants it everything the app may reach, and it spawns the node and the store core as its
//! children, each with a share of that (each from the manifest beside its actor). So the tree is
//!
//! ```text
//! store-app             granted here
//!   ├── ntwk-node         ntwk's node/manifest.toml
//!   └── store-core        core/manifest.toml
//! ```
//!
//! and nothing in it reaches further than the root's grant below: the files under `home`, your key
//! `ntwk-me` (and to sign as another of your identities, its key), its node's own key (`ntwk-node-*`, as
//! the node names it), listening where it syncs
//! (and connecting anywhere: peers), and spawning children of the packages built in here, and only those.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ntwk_host::theater;
use serde::Serialize;
use theater::actor::ActorHandle;
use theater::config::actor_manifest::{FileSystemHandlerConfig, HandlerConfig, ManifestConfig};
use theater::config::inheritance::{HandlerInheritance, HandlerPermissionPolicy};
use theater::config::permissions::RuntimePermissions;
use theater::handler::HandlerRegistry;
use theater::id::TheaterId;
use theater::messages::{default_init_state, TheaterCommand};
use theater::pack_bridge::Value;
use theater::utils::ResourceCache;
use theater_handler_filesystem::FileSystemHandler;
use theater_handler_keys::{KeysHandler, KeysHandlerConfig};
use theater_handler_lifecycle::LifecycleHandler;
use theater_handler_message_server::{MessageRouter, MessageServerHandler};
use theater_handler_random::{RandomHandler, RandomHandlerConfig};
use theater_handler_rpc::RpcHandler;
use theater_handler_runtime::{RuntimeHandler, RuntimeHostConfig};
use theater_handler_self::{SelfHandler, SelfHostConfig};
use theater_handler_tcp::{TcpHandler, TcpHandlerConfig};
use theater_handler_timer::{TimerHandler, TimerHandlerConfig};
use tokio::sync::{mpsc, oneshot};

/// The root actor, built from app/
const APP_WASM: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/app/target/wasm32-unknown-unknown/release/store_app.wasm"));
/// The store core, composed by build.sh
pub const CORE_WASM: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/build/store-core.wasm"));

/// May spawn its own children, only of the packages built in here, and do nothing else to other
/// actors. The children may not drop `built_in_only`: nothing in the tree runs wasm that isn't
/// this binary's
const CHILDREN: RuntimePermissions = RuntimePermissions { inspect: false, mutate: false, children: true, built_in_only: true };

/// A runtime, running
pub struct Runtime {
    pub commands: mpsc::UnboundedSender<TheaterCommand>,
    pub router: MessageRouter,
}

/// Start a runtime: its handlers, and the packages its actors may spawn by name. With `logs`,
/// what its actors log goes to stdout
///
/// - self, rpc, message-server (`router`), random, timer (the time), lifecycle (watching children)
/// - filesystem, rooted at `home`; keys, from the folder `keys`
/// - tcp: listening on `listen` only, connecting anywhere
/// - runtime: spawning children, of the built-in packages ntwk-node and store-core
pub fn start(home: &Path, keys: &Path, listen: Vec<String>, logs: bool) -> Result<Runtime, String> {
    for p in [home.to_path_buf(), keys.to_path_buf()] {
        std::fs::create_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let router = MessageRouter::new();
    let mut registry = HandlerRegistry::new();
    registry.register(SelfHandler::new(SelfHostConfig {}, tx.clone(), None).with_show_logs(logs));
    registry.register(RpcHandler::new(tx.clone()));
    registry.register(MessageServerHandler::new(None, router.clone()));
    registry.register(RandomHandler::new(RandomHandlerConfig::default()));
    registry.register(TimerHandler::new(TimerHandlerConfig::default()));
    registry.register(LifecycleHandler::new(tx.clone()));
    registry.register(FileSystemHandler::new(FileSystemHandlerConfig { path: Some(home.to_path_buf()), new_dir: None, allowed_commands: None }, None));
    registry.register(KeysHandler::new(KeysHandlerConfig { dir: Some(keys.to_path_buf()) }));
    registry.register(TcpHandler::new(TcpHandlerConfig { allowed_listen: Some(listen), allowed_connect: None, ..Default::default() }));
    registry.register(
        RuntimeHandler::new(RuntimeHostConfig {}, Some(CHILDREN))
            .with_built_in("ntwk-node", Arc::new(ntwk_host::NODE_WASM.to_vec()))
            .with_built_in("store-core", Arc::new(CORE_WASM.to_vec())),
    );
    let tx_rt = tx.clone();
    tokio::spawn(async move {
        match theater::theater_runtime::TheaterRuntime::new(tx_rt, rx, registry, Arc::new(ResourceCache::new()), theater_native::TokioSpawn).await {
            Ok(mut rt) => {
                let _ = rt.run().await;
            }
            Err(e) => eprintln!("store-ntwk: the runtime didn't start: {e}"),
        }
    });
    Ok(Runtime { commands: tx, router })
}

#[derive(Serialize)]
struct Keys {
    keys: Vec<String>,
}

#[derive(Serialize)]
struct Tcp {
    allowed_listen: Vec<String>,
}

impl Runtime {
    /// Spawn the root actor with the app's grant: `home`'s files, your key and its node's, listening on
    /// `listen`, and spawning children; and the key `also`, to sign as another identity of yours
    pub async fn spawn_root(&self, home: &Path, listen: Vec<String>, also: Option<&str>) -> Result<ActorHandle, String> {
        let keys = ["ntwk-me", "ntwk-node-*"].into_iter().chain(also).map(str::to_string).collect();
        let handlers = vec![
            HandlerConfig::unit("self"),
            HandlerConfig::unit("rpc"),
            HandlerConfig::unit("message-server"),
            HandlerConfig::unit("random"),
            HandlerConfig::unit("timer"),
            HandlerConfig::unit("lifecycle"),
            HandlerConfig::unit("runtime"),
            HandlerConfig::new("filesystem", FileSystemHandlerConfig { path: Some(PathBuf::from(home)), new_dir: None, allowed_commands: None }),
            HandlerConfig::new("keys", Keys { keys }),
            HandlerConfig::new("tcp", Tcp { allowed_listen: listen }),
        ];
        let manifest = ManifestConfig {
            name: "store-app".to_string(),
            version: "0.1.0".to_string(),
            package: "store-app.wasm".to_string(),
            description: None,
            long_description: None,
            initial_state: None,
            static_package: false,
            permission_policy: HandlerPermissionPolicy { runtime: HandlerInheritance::Restrict(CHILDREN), ..Default::default() },
            handlers,
        };
        let (s_tx, s_rx) = oneshot::channel();
        self.commands
            .send(TheaterCommand::SetupActor {
                wasm_bytes: APP_WASM.to_vec(),
                name: Some("store-app".to_string()),
                manifest: Some(manifest),
                init_state: default_init_state(),
                response_tx: s_tx,
                subscription_tx: None,
                parent_id: None,
            })
            .map_err(|e| e.to_string())?;
        let id = s_rx.await.map_err(|e| e.to_string())?.map_err(|e| format!("store-app: {e:?}"))?;
        let handle = self.handle(id).await?;
        ntwk_host::call(&handle, "theater:simple/actor.init", vec![]).await.map_err(|e| format!("store-app didn't start: {e}"))?;
        Ok(handle)
    }

    /// An actor's handle, by id
    pub async fn handle(&self, id: TheaterId) -> Result<ActorHandle, String> {
        let (h_tx, h_rx) = oneshot::channel();
        self.commands.send(TheaterCommand::GetActorHandle { actor_id: id, response_tx: h_tx }).map_err(|e| e.to_string())?;
        h_rx.await.map_err(|e| e.to_string())?.ok_or_else(|| format!("{id}: no such actor"))
    }

    /// Stop an actor (a test's way to see the root start it again)
    pub async fn stop(&self, id: TheaterId) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.commands.send(TheaterCommand::StopActor { actor_id: id, response_tx: tx }).map_err(|e| e.to_string())?;
        rx.await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
    }
}

/// Call the root
pub async fn call(root: &ActorHandle, f: &str, args: Vec<Value>) -> Result<Value, String> {
    ntwk_host::call(root, f, args).await
}
