//! frontier-shell: the server shell as a library (split out of frontier-server 2026-10-28 so service crates can depend on
//! it; the binary is crates/frontier-server).  The game server shell: listeners, connection tasks, BAP link plumbing, routing seams, persistence, JSONL log, config
//! (ARCHITECTURE.md sections 3 and 6). Owner W4. The binary is `src/main.rs`; integration tests drive [`server::Server`].

pub mod accounts;
pub mod avoid;
pub mod config;
pub mod conn;
pub mod connect;
pub mod directory;
pub mod fireteams;
pub mod link;
pub mod log;
pub mod mount;
pub mod notice;
pub mod notice_hub;
pub mod rules;
pub mod server;
pub mod services;
pub mod store;
pub mod wire;

pub use config::{RuleSettings, Settings};
pub use link::LinkHandle;
pub use mount::{Mounted, ServiceCtx};
pub use notice_hub::NoticeHub;
pub use server::{Core, Server};
pub use services::{Router, Service, Services, TypeRouter};
pub use wire::{BapMessage, OutMessage, ReplySource};

/// For [`fields!`]: callers need no serde_json dependency of their own.
#[doc(hidden)]
pub use serde_json as __serde_json;
