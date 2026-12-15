//! GitHub release check: compares the latest published release with this build and surfaces an
//! in-app notice plus a row in Settings › About.

use std::time::Duration;

use crate::state::State;

/// Public repository whose Releases carry the packaged builds.
pub const REPO: &str = "xiyeming/pi-rune";
/// The running client's version (`apps/desktop` inherits the workspace version).
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub latest: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Found),
    Failed,
}

/// True when `latest` is a newer `major.minor.patch` than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    fn parts(v: &str) -> (u64, u64, u64) {
        let v = v.trim().trim_start_matches('v');
        let mut it = v
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<u64>().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
    }
    parts(latest) > parts(current)
}

/// Starts a background check when one is not already in flight.
pub fn request(state: &mut State, now: f64) {
    if state.update_rx.is_some() || crate::TOOLING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    state.update_rx = Some(rx);
    state.update_status = UpdateStatus::Checking;
    state.update_checked_at = Some(now);
    let waker = state.pi_waker.clone();
    let _ = std::thread::Builder::new()
        .name("pi-update-check".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let status = fetch();
            let _ = tx.send(status);
            if let Some(wake) = waker {
                wake();
            }
        });
    state.touch_chrome();
}

/// A manual check from Settings › About.
pub fn request_now(state: &mut State) {
    if state.update_rx.is_some() {
        return;
    }
    let now = state.clock;
    request(state, now);
}

fn fetch() -> UpdateStatus {
    let agent = net_trust::build_agent(
        net_trust::agent_config()
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .build(),
    );
    let mut resp = match agent
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("User-Agent", format!("pi-rune/{CURRENT}"))
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => resp,
        Err(_) => return UpdateStatus::Failed,
    };
    if resp.status().as_u16() >= 400 {
        return UpdateStatus::Failed;
    }
    let Ok(body) = resp.body_mut().read_to_string() else {
        return UpdateStatus::Failed;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
        return UpdateStatus::Failed;
    };
    let Some(tag) = value.get("tag_name").and_then(|v| v.as_str()) else {
        return UpdateStatus::Failed;
    };
    let latest = tag.trim_start_matches('v').to_owned();
    let url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/xiyeming/pi-rune/releases")
        .to_owned();
    if is_newer(&latest, CURRENT) {
        UpdateStatus::Available(Found { latest, url })
    } else {
        UpdateStatus::UpToDate
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn compares_versions() {
        assert!(super::is_newer("0.0.3", "0.0.2"));
        assert!(super::is_newer("v1.0.0", "0.9.9"));
        assert!(super::is_newer("0.10.0", "0.9.0"));
        assert!(!super::is_newer("0.0.2", "0.0.2"));
        assert!(!super::is_newer("0.0.1", "0.0.2"));
    }
}
