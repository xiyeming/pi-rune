//! Desktop notifications and notification sound effects.
//!
//! No GUI toolkit dependency: the client shells out to the platform's notification/sound tools
//! (notify-send / osascript / PowerShell; canberra-gtk-play / paplay / pw-play / ffplay / aplay).
//! Failures are silent because notifications are best-effort — a headless test machine has no
//! notification daemon or audio server.

use std::process::{Command, Stdio};

use crate::settings::Prefs;

fn spawn_detached(program: &str, args: &[String]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    std::thread::Builder::new()
        .name("notify-wait".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = child.wait();
        })
        .ok();
    true
}

/// Sends a best-effort OS desktop notification.
pub fn desktop_notify(title: &str, body: &str) {
    #[cfg(target_os = "linux")]
    {
        let _ = spawn_detached(
            "notify-send",
            &["-a".into(), "pi-rune".into(), title.to_owned(), body.to_owned()],
        );
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            body.replace('\\', "\\\\").replace('"', "\\\""),
            title.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let _ = spawn_detached("osascript", &["-e".into(), script]);
    }
    #[cfg(windows)]
    {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $n=New-Object System.Windows.Forms.NotifyIcon; $n.Icon=[System.Drawing.SystemIcons]::Information; $n.Visible=$true; $n.ShowBalloonTip(5000,'{}','{}',[System.Windows.Forms.ToolTipIcon]::Info); Start-Sleep -Seconds 6; $n.Dispose()",
            title.replace('\'', "''"),
            body.replace('\'', "''")
        );
        let _ = spawn_detached(
            "powershell",
            &["-NoProfile".into(), "-WindowStyle".into(), "Hidden".into(), "-Command".into(), script],
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let _ = (title, body);
}

fn sound_file_for_preset(preset: &str) -> Option<&'static str> {
    match preset {
        "bell" => Some("/usr/share/sounds/freedesktop/stereo/bell.oga"),
        "complete" => Some("/usr/share/sounds/freedesktop/stereo/complete.oga"),
        "message" => Some("/usr/share/sounds/freedesktop/stereo/message-new-instant.oga"),
        _ => None,
    }
}

fn play_file(path: &str) -> bool {
    if !std::path::Path::new(path).is_file() {
        return false;
    }
    spawn_detached("paplay", &[path.to_owned()])
        || spawn_detached("pw-play", &[path.to_owned()])
        || spawn_detached("ffplay", &["-nodisp".into(), "-autoexit".into(), "-loglevel".into(), "quiet".into(), path.to_owned()])
        || spawn_detached("aplay", &["-q".into(), path.to_owned()])
}

/// Plays the configured notification sound, if enabled.
pub fn play_sound(prefs: &Prefs) {
    if !prefs.notification_sound {
        return;
    }
    match prefs.notification_sound_preset.as_str() {
        "none" => {}
        "custom" => {
            let path = prefs.notification_sound_file.trim();
            if !path.is_empty() {
                let _ = play_file(path);
            }
        }
        "bell" => {
            if !spawn_detached("canberra-gtk-play", &["-i".into(), "bell".into()])
                && let Some(file) = sound_file_for_preset("bell")
            {
                let _ = play_file(file);
            }
        }
        "message" => {
            if !spawn_detached("canberra-gtk-play", &["-i".into(), "message-new-instant".into()])
                && let Some(file) = sound_file_for_preset("message")
            {
                let _ = play_file(file);
            }
        }
        // Default: complete
        _ => {
            if !spawn_detached("canberra-gtk-play", &["-i".into(), "complete".into()])
                && let Some(file) = sound_file_for_preset("complete")
            {
                let _ = play_file(file);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_map_to_expected_sound_files_and_none_is_silent() {
        assert!(sound_file_for_preset("bell").is_some());
        assert!(sound_file_for_preset("complete").is_some());
        assert!(sound_file_for_preset("message").is_some());
        assert!(sound_file_for_preset("none").is_none());
        assert!(sound_file_for_preset("custom").is_none());
    }
}
