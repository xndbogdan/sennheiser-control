//! Paired Bluetooth Classic discovery and RFCOMM transport (WinRT on Windows, BlueZ on Linux, IOBluetooth on macOS).

pub mod discovery;
#[cfg(target_os = "macos")]
mod macos;
pub mod rfcomm;

#[cfg(target_os = "macos")]
pub use macos::with_main_loop;

pub use discovery::{DiscoveryEvent, PairedDevice, Watcher, paired_devices};
pub use rfcomm::{LinkError, LinkEvent, RfcommLink};
