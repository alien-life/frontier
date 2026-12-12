//! Replay of recorded server.jsonl sessions against a server, the Python-vs-Rust differential report and the load benchmark
//! (ARCHITECTURE.md section 9.3). Owner V3. Findings and the gate recipe: notes/NOTES_V3.md.
//!
//! - [`extract`] / [`corpus`]: pulled logs -> per-connection records (what the client sent, with timing) and a session index.
//! - [`client`]: the replay driver (SRX1, HTTP sign-on, lobby, BAP sign-in as the client, the recorded messages re-sealed and
//!   rewritten by [`rewrite`]), recording every server message.
//! - [`server`]: the Python server / a frontier-server binary as a capped process with a per-run state copy.
//! - [`metrics`], [`diff`], [`run`]: numbers, the differential, the bench / self-check / gate procedures.

pub mod client;
pub mod corpus;
pub mod diff;
pub mod extract;
pub mod metrics;
pub mod model;
pub mod rewrite;
pub mod run;
pub mod server;
