//! Headless self-hostable Rust server for Pi remote sessions.
//!
//! Zero GUI dependencies: drives `pi --mode rpc` children via `pi-supervisor`, enforces workspace
//! confinement, token auth (never in URL query), per-IP login rate limiting with trusted-proxy XFF
//! handling, RPC command allowlist, guard extension approvals and strict HTTP framing. Serves the
//! same mobile Web page as pi-rune desktop so all pagination/model/session features stay in sync.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod auth;
pub mod config;
pub mod control;
pub mod jsonl;
pub mod metrics;
pub mod server;
pub mod session;
pub mod tokens;
