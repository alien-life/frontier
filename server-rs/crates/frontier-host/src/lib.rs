//! The activity host (ARCHITECTURE.md section 9; owner V2): the adapter between frontier-ah's wire forms and frontier-instance's
//! domain forms, the InstanceActor (one per activity instance, off the I/O runtime), the ActivityHostService for BAP 0x06 / 0x08
//! (launch, instance selection, the join's account check, cross-instance supersede, routing), and the scenario / sensor-dump
//! content. Notes: server-rs/notes/NOTES_V2.md.
//!
//! ```text
//! link actor --0x06--> HostService: scenario choice, instance key, host id -> 0x07          (microseconds, no game logic)
//! link actor --0x08 kind 3--> HostService: B2 check, supersede, instance -> InstMsg::Join
//! link actor --0x08--> InstanceActor mailbox -> LinkAdapter::decode -> Instance::handle -> Encoder -> member links (0x09)
//! ```

pub mod activity_settings;
pub mod actor;
pub mod adapter;
pub mod area;
pub mod beacon;
pub mod content;
pub mod diag;
pub mod drop_rejoin;
pub mod features;
pub mod ghost;
pub mod incident;
pub mod join_watchdog;
pub mod launch_gate;
pub mod link;
pub mod peer;
pub mod raid;
pub mod service;
pub mod settings;
pub mod share;
pub mod sink;
pub mod values;

pub use actor::{InstMsg, InstanceActor};
pub use link::{Gone, HostLink, ShellLink};
pub use service::{
    AccountLookup, AccountOwner, FeatureFactory, FeatureLaunch, HostDeps, HostService, InstKey,
    InstanceFeatures, InstanceSummary, Launch, Left, MemberSummary, SharePolicy, ShellService,
    BAP_TYPES,
};
pub use sink::{Collect, LineSink};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use frontier_actor::{EventBus, Placement};
use frontier_instance::WorldEvent;
use frontier_shell::{Mounted, ServiceCtx};

/// Where relative content paths resolve (items.resolve_path: destiny_re/), the same rule as frontier-world's: `ws_content_root`
/// (a Rust-only key), else $FRONTIER_CONTENT_ROOT, else ./destiny_re when it exists, else the working directory.
pub fn content_root(settings: &serde_json::Map<String, serde_json::Value>) -> PathBuf {
    if let Some(p) = settings
        .get("ws_content_root")
        .and_then(serde_json::Value::as_str)
    {
        return PathBuf::from(p);
    }
    if let Ok(p) = std::env::var("FRONTIER_CONTENT_ROOT") {
        return PathBuf::from(p);
    }
    let d = Path::new("destiny_re");
    if d.is_dir() {
        return d.to_path_buf();
    }
    PathBuf::from(".")
}

/// The activity host as frontier-server mounts it (V1's contract, board 02:14Z): BAP 0x06 / 0x08. InstanceActors run on the
/// logic runtime when main made one, else each on its own thread (never on the I/O runtime). Features:
/// V5's content features (frontier_features::for_instance) on every instance; the join check reads the WorldServer's accounts (`ctx.accounts`).
pub fn service(ctx: &ServiceCtx, bus: EventBus<WorldEvent>) -> Mounted {
    service_with_handle(ctx, bus).0
}

/// As [`service`], plus the [`HostService`] itself (main hands its `command(host_id, Command)` to the WorldServer: the way back
/// into an instance, e.g. a chain's end). None when the host could not start (the schema); the mount is then the stand-in.
pub fn service_with_handle(
    ctx: &ServiceCtx,
    bus: EventBus<WorldEvent>,
) -> (Mounted, Option<Arc<HostService>>) {
    service_with_avoid(ctx, bus, frontier_shell::avoid::AvoidTable::default())
}

/// As [`service_with_handle`], with the process's matchmaking avoid table (join watchdog -> the lobby's finds).
pub fn service_with_avoid(
    ctx: &ServiceCtx,
    bus: EventBus<WorldEvent>,
    avoid: frontier_shell::avoid::AvoidTable,
) -> (Mounted, Option<Arc<HostService>>) {
    let settings = ctx.settings.bap().map().cloned().unwrap_or_default();
    let deps = HostDeps {
        base: content_root(&settings),
        log_hex: settings
            .get("log_hex")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || ctx.log.blob_policy.hex,
        settings,
        sink: Arc::new(ctx.log.clone()),
        bus: Some(bus),
        accounts: Some(ctx.accounts.clone()),
        share: None,
        features: Some(features::content_features()),
        placement: match &ctx.logic {
            Some(h) => Placement::Runtime(h.clone()),
            None => Placement::OwnThread,
        },
        instance_mailbox: 8192,
    };
    let (service, handle): (Arc<dyn frontier_shell::Service>, _) = match HostService::new(deps) {
        Ok(h) => {
            let h = Arc::new(h.with_fireteams(ctx.fireteams.clone()).with_avoid(avoid));
            if let Some(b) = &h.beacons {
                b.set_hub(ctx.notices.clone());
            }
            (Arc::new(ShellService(h.clone())), Some(h))
        }
        Err(e) => {
            ctx.log.write(
                "host_unavailable",
                vec![("error".into(), serde_json::Value::from(e.to_string()))],
            );
            (
                Arc::new(frontier_shell::services::StubService::new(ctx.log.clone())),
                None,
            )
        }
    };
    (
        Mounted {
            types: BAP_TYPES.to_vec(),
            service,
        },
        handle,
    )
}
pub mod pvp;
pub mod pvp_ratings;
