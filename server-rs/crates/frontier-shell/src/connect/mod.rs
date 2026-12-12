//! The connect services (wave 2, V1) behind frontier-shell's seams, built on W1's frontier-connect:
//!
//! | module | seam | Python |
//! |---|---|---|
//! | [`http`] | [`crate::services::HttpService`] | rules.py over handlers/signon, auth, manifest (+ `_x360`) |
//! | [`lobby`] | [`crate::services::RawService`] | handlers/lobby_x360.py + server.py `_raw_loop` |
//! | [`bapctl`] | [`crate::services::Service`] (BAP link-level messages) | handlers/bap.py `_builtin` / `_answer` |
//! | [`paths`] | - | rules.py `base_dir`, content_manifest.py DEFAULT_FILE |

pub mod bapctl;
pub mod http;
pub mod lobby;
pub mod paths;

pub use bapctl::BapControl;
pub use http::ConnectHttp;
pub use lobby::{LobbyHooks, LobbyService, NoLobbyHooks};
pub use paths::Paths;
