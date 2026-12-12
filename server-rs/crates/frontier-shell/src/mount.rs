//! How a service crate hands itself to the binary (ARCHITECTURE.md 9.2; board 2026-10-28 02:14Z V1 API): frontier-server's
//! main builds one [`ServiceCtx`] and calls each crate's constructor
//! `fn service(ctx: &ServiceCtx, bus: EventBus<WorldEvent>) -> Mounted`, then registers `Mounted::service` in the
//! TypeRouter for `Mounted::types`. Only main assembles services.

use std::sync::Arc;

use tokio::sync::watch;

use crate::accounts::{AccountLookup, NoAccounts};
use crate::config::Settings;
use crate::directory::Directory;
use crate::fireteams::{FireteamSource, NoFireteams};
use crate::log::Logger;
use crate::notice_hub::NoticeHub;
use crate::server::Core;
use crate::services::Service;
use crate::store::Store;

/// What every service may use. Cheap to clone.
#[derive(Clone)]
pub struct ServiceCtx {
    /// the settings at start; read the newest per request from `settings_rx` (rules reloads)
    pub settings: Arc<Settings>,
    pub settings_rx: watch::Receiver<Arc<Settings>>,
    pub log: Logger,
    pub directory: Directory,
    pub store: Store,
    /// push / show / cancel / request to a player's Xenia
    pub notices: NoticeHub,
    /// the WorldServer's accounts (V4's AccountBook once wired; [`NoAccounts`] before)
    pub accounts: Arc<dyn AccountLookup>,
    /// the WorldServer's fireteams (family 7, published 702 sessions; [`NoFireteams`] before it is wired)
    pub fireteams: Arc<dyn FireteamSource>,
    /// the runtime game logic should be placed on (`Placement::Runtime`), when main made one apart from the I/O runtime
    pub logic: Option<tokio::runtime::Handle>,
}

impl ServiceCtx {
    /// From the core (on a tokio runtime: the notice hub's timers live there).
    pub fn new(core: &Core) -> ServiceCtx {
        ServiceCtx {
            settings: core.settings.clone(),
            settings_rx: core.settings_rx.clone(),
            log: core.log.clone(),
            directory: core.directory.clone(),
            store: core.store.clone(),
            notices: NoticeHub::new(
                core.notice.clone(),
                core.settings_rx.clone(),
                core.log.clone(),
            ),
            accounts: Arc::new(NoAccounts),
            fireteams: Arc::new(NoFireteams),
            logic: None,
        }
    }
    pub fn with_accounts(mut self, accounts: Arc<dyn AccountLookup>) -> ServiceCtx {
        self.accounts = accounts;
        self
    }
    pub fn with_fireteams(mut self, fireteams: Arc<dyn FireteamSource>) -> ServiceCtx {
        self.fireteams = fireteams;
        self
    }
}

/// A service and the BAP message types it takes.
#[derive(Clone)]
pub struct Mounted {
    pub types: Vec<u16>,
    pub service: Arc<dyn Service>,
}
