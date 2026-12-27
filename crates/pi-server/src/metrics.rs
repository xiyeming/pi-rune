//! Prometheus text exposition for `/metrics` (never includes tokens, hashes, prompts or paths).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::server::AppState;

#[derive(Default)]
pub struct Metrics {
    pub http_requests_total: AtomicU64,
    pub login_failures_total: AtomicU64,
    pub rate_limit_rejections_total: AtomicU64,
    pub sessions_created_total: AtomicU64,
    pub sse_connections_current: AtomicUsize,
}

pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

pub fn render_metrics(state: &AppState) -> String {
    let mut out = String::with_capacity(1400);
    let sessions_active = state.registry.live_child_count();
    let created = state.metrics.sessions_created_total.load(Ordering::Relaxed);
    let http_reqs = state.metrics.http_requests_total.load(Ordering::Relaxed);
    let login_fails = state.metrics.login_failures_total.load(Ordering::Relaxed);
    let rl_rejects = state.metrics.rate_limit_rejections_total.load(Ordering::Relaxed);
    let http_conns = state.active_http.load(Ordering::Relaxed);
    let sse_conns = state.metrics.sse_connections_current.load(Ordering::Relaxed);
    let child_rss = child_rss_bytes(state);
    let tokens = state.tokens.count();

    push_metric(&mut out, "pi_rune_sessions_active", "gauge", "Live pi child sessions.", sessions_active as u64);
    push_metric(&mut out, "pi_rune_sessions_created_total", "counter", "Total newly spawned pi child sessions.", created);
    push_metric(&mut out, "pi_rune_http_requests_total", "counter", "Total HTTP requests handled.", http_reqs);
    push_metric(&mut out, "pi_rune_login_failures_total", "counter", "Total failed login attempts.", login_fails);
    push_metric(&mut out, "pi_rune_rate_limit_rejections_total", "counter", "Total login requests rejected by the rate limiter.", rl_rejects);
    push_metric(&mut out, "pi_rune_http_connections_current", "gauge", "Current occupied HTTP connection slots.", http_conns as u64);
    push_metric(&mut out, "pi_rune_sse_connections_current", "gauge", "Current active SSE event streams.", sse_conns as u64);
    push_metric(&mut out, "pi_rune_child_rss_bytes", "gauge", "Sum of live pi child resident RSS in bytes (Linux /proc only; 0 elsewhere).", child_rss);
    push_metric(&mut out, "pi_rune_tokens_configured", "gauge", "Configured secondary tokens.", tokens as u64);
    out
}

fn push_metric(out: &mut String, name: &str, kind: &str, help: &str, value: u64) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {value}");
}

/// Sum VmRSS of live `pi` children belonging to active sessions. Pure `std::fs` `/proc` reads on
/// Linux; other platforms return 0. Direct children of this process whose working directory matches
/// a live session cwd are summed so unrelated children are excluded.
#[cfg(target_os = "linux")]
fn child_rss_bytes(state: &AppState) -> u64 {
    use std::fs;

    let cwds = state.registry.live_session_cwds();
    if cwds.is_empty() {
        return 0;
    }
    let self_pid = std::process::id();
    let Ok(entries) = fs::read_dir("/proc") else { return 0 };
    let mut total = 0u64;
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else { continue };
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let p = entry.path();
        let Ok(stat) = fs::read_to_string(p.join("stat")) else { continue };
        let Some(close_paren) = stat.rfind(')') else { continue };
        let mut fields = stat[close_paren + 1..].split_whitespace();
        let proc_state = fields.next().unwrap_or("");
        if proc_state == "Z" {
            continue;
        }
        let ppid = fields.next().and_then(|s| s.parse::<u32>().ok());
        if ppid != Some(self_pid) {
            continue;
        }
        let Ok(child_cwd) = fs::read_link(p.join("cwd")) else { continue };
        let canon_cwd = fs::canonicalize(&child_cwd).unwrap_or(child_cwd);
        if !cwds.iter().any(|c| c == &canon_cwd) {
            continue;
        }
        let Ok(status) = fs::read_to_string(p.join("status")) else { continue };
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:")
                && let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                    total = total.saturating_add(kb.saturating_mul(1024));
                    break;
                }
        }
    }
    total
}

#[cfg(not(target_os = "linux"))]
fn child_rss_bytes(_state: &AppState) -> u64 {
    0
}
