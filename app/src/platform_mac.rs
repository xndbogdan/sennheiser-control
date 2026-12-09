//! macOS helpers: login item via a LaunchAgent, socket single instance, theme from the user defaults.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use objc2_foundation::{NSUserDefaults, ns_string};

use crate::shared::{Shared, UiCmd};

// ----------------------------------------------------------------------------------------------- autostart

/// LaunchAgent label, and the bundle id in `assets/macos/Info.plist`.
const AGENT: &str = "io.github.xndbogdan.sennheiser-control";

fn agent_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/LaunchAgents")
        .join(format!("{AGENT}.plist"))
}

fn agent_plist(exe: &str) -> String {
    let exe = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

pub fn autostart_enabled() -> bool {
    agent_path().is_file()
}

/// launchd reads the agent at the next login; nothing is loaded now, the app is already running.
pub fn set_autostart(enable: bool) -> std::io::Result<()> {
    let p = agent_path();
    if enable {
        let exe = std::env::current_exe()?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, agent_plist(&exe.to_string_lossy()))
    } else {
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Whether a login item written for `exe` is worth keeping: not when the app runs straight from a
/// disk image or from the random folder macOS runs a quarantined download in.
fn lasting_path(exe: &str) -> bool {
    !exe.starts_with("/Volumes/") && !exe.contains("/AppTranslocation/")
}

/// No earlier macOS build to migrate from. What does move is the app itself (into Applications,
/// typically), and the login item holds its path, so point an existing one at where it runs from now.
pub fn migrate_legacy_install() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let wanted = agent_plist(&exe.to_string_lossy());
    let p = agent_path();
    if lasting_path(&exe.to_string_lossy())
        && std::fs::read_to_string(&p).is_ok_and(|now| now != wanted)
    {
        let _ = std::fs::write(&p, wanted);
    }
}

// ----------------------------------------------------------------------------------------------- theme

/// App theme when the user picked "System". The key only exists while the Dark appearance is active.
pub fn apps_are_light() -> bool {
    let style =
        NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleInterfaceStyle"));
    style.is_none_or(|s| s.to_string() != "Dark")
}

/// Fallback only: the tray asks its own status item, since the menu bar follows the wallpaper.
pub fn taskbar_is_light() -> bool {
    apps_are_light()
}

// ----------------------------------------------------------------------------------------------- single instance

pub enum Instance {
    /// First instance. The events are a Windows mechanism and always 0 here; see `serve_instance`.
    Primary {
        show_event: usize,
        quit_event: usize,
    },
    /// Another instance is running and has been told to show itself or quit.
    Secondary,
}

static LISTENER: OnceLock<UnixListener> = OnceLock::new();

/// The socket is both the lock and the way a second launch reaches the first.
pub fn claim_single_instance(quit: bool, sim: bool) -> Instance {
    let dir = crate::settings::dir();
    let path = dir.join(if sim {
        "instance-sim.sock"
    } else {
        "instance.sock"
    });
    if let Ok(mut running) = UnixStream::connect(&path) {
        let _ = running.write_all(if quit { b"q" } else { b"s" });
        return Instance::Secondary;
    }
    if quit {
        return Instance::Secondary;
    }
    // nobody answered, so a socket file still there belongs to an instance that died
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(l) => {
            let _ = LISTENER.set(l);
        }
        Err(e) => log::warn!("single-instance socket failed: {e}"),
    }
    Instance::Primary {
        show_event: 0,
        quit_event: 0,
    }
}

/// Act on what later launches ask for: show the window, or quit (`--quit`).
pub fn serve_instance(shared: Arc<Shared>) {
    let Some(listener) = LISTENER.get() else {
        return;
    };
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for mut peer in listener.incoming().flatten() {
                let mut cmd = [0u8; 1];
                if peer.read(&mut cmd).is_ok_and(|n| n == 1) {
                    shared.send_ui(if cmd[0] == b'q' {
                        UiCmd::Quit
                    } else {
                        UiCmd::Show
                    });
                }
            }
        })
        .ok();
}

// ----------------------------------------------------------------------------------------------- shell & window

pub fn open_bluetooth_settings() {
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.BluetoothSettings")
        .spawn();
}

/// Notification Center banner.
/// shortcut: goes through `osascript`, so it is listed under Script Editor; use UserNotifications once the app is signed.
pub fn notify(title: &str, body: &str) {
    // the texts travel as arguments, never inside the script, so a device name can't inject AppleScript
    let shown = std::process::Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
            title,
            body,
        ])
        .spawn();
    if let Err(e) = shown {
        log::warn!("notification '{title}' could not be shown: {e}");
    }
}

/// Tray-flyout positioning is Windows-only; the window opens at the default spot.
pub fn work_area() -> Option<(i32, i32, i32, i32)> {
    None
}

/// DWM rounded corners are Windows-only.
pub fn round_corners(_hwnd: usize) {}

/// User-visible OS name for labels.
pub fn os_name() -> &'static str {
    "macOS"
}

/// Autostart toggle label.
pub fn autostart_label() -> &'static str {
    "Open at login"
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_plist_escapes_the_path() {
        let plist = super::agent_plist("/Users/a&b/<x>/sennheiser-control");
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;x&gt;/sennheiser-control</string>"));
        assert!(plist.contains(&format!("<string>{}</string>", super::AGENT)));
    }

    #[test]
    fn login_item_is_not_moved_to_a_disk_image() {
        assert!(super::lasting_path(
            "/Applications/Sennheiser Control.app/Contents/MacOS/sennheiser-control"
        ));
        assert!(!super::lasting_path(
            "/Volumes/Sennheiser Control/Sennheiser Control.app/Contents/MacOS/sennheiser-control"
        ));
        assert!(!super::lasting_path(
            "/private/var/folders/ab/T/AppTranslocation/1F2E/d/Sennheiser Control.app/Contents/MacOS/sennheiser-control"
        ));
    }

    /// Touches the real ~/Library/LaunchAgents entry (restores the previous state). Run explicitly: `cargo test -p app -- --ignored`.
    #[test]
    #[ignore]
    fn autostart_roundtrip() {
        let before = super::autostart_enabled();
        super::set_autostart(true).unwrap();
        assert!(super::autostart_enabled());
        super::set_autostart(false).unwrap();
        assert!(!super::autostart_enabled());
        if before {
            super::set_autostart(true).unwrap();
        }
    }
}
