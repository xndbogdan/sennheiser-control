//! OS helpers: autostart, single instance, theme, work area, window chrome.
//! Windows implementation is `platform_win.rs`, Linux in `platform_linux.rs`, macOS in `platform_mac.rs`.

#[cfg(target_os = "linux")]
#[path = "platform_linux.rs"]
mod linux;
#[cfg(target_os = "macos")]
#[path = "platform_mac.rs"]
mod mac;
#[cfg(windows)]
#[path = "platform_win.rs"]
mod win;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
pub use win::*;

/// Channel-based wake-up for the tray loop (Windows uses a Win32 event handle instead).
#[cfg(not(windows))]
#[derive(Clone)]
pub struct WakeEvent {
    tx: crossbeam_channel::Sender<()>,
    rx: crossbeam_channel::Receiver<()>,
}

#[cfg(not(windows))]
impl WakeEvent {
    pub fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        WakeEvent { tx, rx }
    }
    pub fn signal(&self) {
        let _ = self.tx.send(());
    }
    /// Drain pending wakes, then block up to `timeout` for the next one.
    pub fn wait_timeout(&self, timeout: std::time::Duration) {
        while self.rx.try_recv().is_ok() {}
        let _ = self.rx.recv_timeout(timeout);
    }
}
