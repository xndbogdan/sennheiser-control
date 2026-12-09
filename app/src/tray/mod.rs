//! Tray thread: owns the notification-area icon and its menu.
//! Windows runs its own Win32 message loop; Linux blocks on the shared wake channel
//! (the tray-icon KSNI backend pumps D-Bus on its own worker thread). On macOS the
//! thread only paces the icon, which has to live on the main thread.

pub mod icon;
pub mod menu;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

use engine::{AppState, LinkState};
use tray_icon::menu::MenuEvent;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
#[cfg(windows)]
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
#[cfg(windows)]
use windows::Win32::UI::Shell::{
    NIF_INFO, NIIF_USER, NIIF_WARNING, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    SM_CXSMICON, TranslateMessage, WM_QUIT,
};

use crate::shared::{Shared, UiCmd};
use icon::{IconRenderer, TrayVisual};

pub fn spawn(shared: Arc<Shared>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || run(shared))
        .expect("spawn tray thread")
}

fn visual(state: &AppState) -> TrayVisual {
    if let Some(h) = state.live() {
        return TrayVisual::Battery {
            percent: h.battery,
            charging: h.charging_now(),
        };
    }
    let connected = state.active_device().is_some_and(|d| d.connected);
    match &state.link {
        LinkState::Connecting | LinkState::Retrying(_) if connected => TrayVisual::Connecting,
        _ => TrayVisual::Disconnected,
    }
}

#[cfg(windows)]
fn tray_icon_size() -> u32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()).max(16) as u32 }
}

/// SNI pixmaps take any size; 32 keeps the battery number legible.
#[cfg(target_os = "linux")]
fn tray_icon_size() -> u32 {
    32
}

/// The menu bar scales the image to its own height; 44 px is that height on a Retina display.
#[cfg(target_os = "macos")]
fn tray_icon_size() -> u32 {
    44
}

struct Rendered {
    visual: TrayVisual,
    size: u32,
    light: bool,
}

struct LowBattery {
    /// Level for which we already warned (re-arms when charging or above threshold).
    warned: bool,
}

/// The icon, its menu and what they currently show.
struct Tray {
    shared: Arc<Shared>,
    renderer: IconRenderer,
    tray: TrayIcon,
    rendered: Rendered,
    seen: (u64, u64, bool),
    low: LowBattery,
}

fn make_icon(renderer: &IconRenderer, r: &Rendered) -> Option<Icon> {
    Icon::from_rgba(renderer.tray(r.visual, r.size, r.light), r.size, r.size).ok()
}

impl Tray {
    fn new(shared: Arc<Shared>) -> Option<Self> {
        let renderer = IconRenderer::new();
        let state = shared.engine.snapshot();
        let settings = shared.settings();
        let rendered = Rendered {
            visual: visual(&state),
            size: tray_icon_size(),
            light: crate::platform::taskbar_is_light(),
        };
        let tray = match TrayIconBuilder::new()
            .with_tooltip(menu::tooltip(&state))
            .with_icon(make_icon(&renderer, &rendered).expect("tray icon"))
            .with_menu(Box::new(menu::build(
                &state,
                &settings,
                crate::platform::autostart_enabled(),
            )))
            .with_menu_on_left_click(false)
            .build()
        {
            Ok(t) => t,
            Err(e) => {
                log::error!("tray icon failed: {e}");
                return None;
            }
        };
        {
            let shared = shared.clone();
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    shared.send_ui(UiCmd::Toggle);
                }
            }));
        }
        {
            let shared = shared.clone();
            MenuEvent::set_event_handler(Some(move |e: MenuEvent| menu::handle(&e.id.0, &shared)));
        }
        let seen = (
            shared.engine.version(),
            shared.settings_version(),
            crate::platform::autostart_enabled(),
        );
        Some(Self {
            shared,
            renderer,
            tray,
            rendered,
            seen,
            low: LowBattery { warned: false },
        })
    }

    /// Whether the icon sits on a light bar and needs dark glyphs.
    fn bar_is_light(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(light) = menu_bar_is_light(&self.tray) {
            return light;
        }
        crate::platform::taskbar_is_light()
    }

    /// Bring the icon, tooltip and menu up to date with the engine and the settings.
    fn tick(&mut self) {
        let now = (
            self.shared.engine.version(),
            self.shared.settings_version(),
            crate::platform::autostart_enabled(),
        );
        let state = self.shared.engine.snapshot();
        let next = Rendered {
            visual: visual(&state),
            size: tray_icon_size(),
            light: self.bar_is_light(),
        };
        if next.visual != self.rendered.visual
            || next.size != self.rendered.size
            || next.light != self.rendered.light
        {
            self.rendered = next;
            let _ = self
                .tray
                .set_icon(make_icon(&self.renderer, &self.rendered));
        }
        if now != self.seen {
            self.seen = now;
            let settings = self.shared.settings();
            let _ = self.tray.set_tooltip(Some(menu::tooltip(&state)));
            self.tray
                .set_menu(Some(Box::new(menu::build(&state, &settings, now.2))));
            check_low_battery(
                &self.tray,
                &state,
                settings.low_battery_threshold,
                &mut self.low,
            );
        }
    }
}

/// AppKit only allows a status item on the main thread, so on macOS the tray lives there and the
/// tray thread just paces it. `f` gets the slot holding it.
#[cfg(target_os = "macos")]
fn on_main(f: impl FnOnce(&mut Option<Tray>) + Send + 'static) {
    thread_local! {
        static TRAY: std::cell::RefCell<Option<Tray>> = const { std::cell::RefCell::new(None) };
    }
    dispatch2::DispatchQueue::main().exec_async(move || {
        TRAY.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                f(&mut slot);
            }
        });
    });
}

/// The menu bar takes its colour from the wallpaper, not from the app theme, so ask the status item itself.
#[cfg(target_os = "macos")]
fn menu_bar_is_light(tray: &TrayIcon) -> Option<bool> {
    use objc2_app_kit::{
        NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    };
    let mtm = objc2::MainThreadMarker::new()?;
    let button = tray.ns_status_item()?.button(mtm)?;
    let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let best = button
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&objc2_foundation::NSArray::from_slice(&[aqua, dark]))?;
    Some(&*best == aqua)
}

fn run(shared: Arc<Shared>) {
    #[cfg(not(target_os = "macos"))]
    let Some(mut tray) = Tray::new(shared.clone()) else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        let shared = shared.clone();
        on_main(move |slot| {
            *slot = Tray::new(shared);
            // the first look at the real menu bar, before the first wake-up
            if let Some(tray) = slot {
                tray.tick();
            }
        });
    }
    loop {
        #[cfg(windows)]
        unsafe {
            let handles = [shared.tray_wake.handle()];
            MsgWaitForMultipleObjects(Some(&handles), false, 2000, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        #[cfg(not(windows))]
        shared
            .tray_wake
            .wait_timeout(std::time::Duration::from_millis(2000));
        if shared.quitting.load(Ordering::SeqCst) {
            break;
        }
        #[cfg(not(target_os = "macos"))]
        tray.tick();
        #[cfg(target_os = "macos")]
        on_main(|slot| {
            if let Some(tray) = slot {
                tray.tick();
            }
        });
    }
    #[cfg(target_os = "macos")]
    on_main(|slot| *slot = None);
}

fn check_low_battery(tray: &TrayIcon, state: &AppState, threshold: u8, low: &mut LowBattery) {
    let Some(h) = state.live() else { return };
    let Some(p) = h.battery else { return };
    if threshold == 0 || h.charging_now() || p > threshold {
        low.warned = false;
        return;
    }
    if low.warned {
        return;
    }
    low.warned = true;
    let name = state
        .active_device()
        .map(|d| d.name.as_str())
        .unwrap_or("Headset");
    notify(
        tray,
        &format!("{name} battery low"),
        &format!("{p}% remaining — time to charge."),
        true,
    );
}

/// Show a Windows notification attached to our tray icon (shown as a toast on Windows 10/11).
/// tray-icon does not expose the icon's `uID`; its window hosts only our icon, so probe the few small ids.
#[cfg(windows)]
pub fn notify(tray: &TrayIcon, title: &str, body: &str, warning: bool) {
    static UID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: windows::Win32::Foundation::HWND(tray.window_handle() as *mut _),
        uFlags: NIF_INFO,
        dwInfoFlags: if warning { NIIF_WARNING } else { NIIF_USER },
        ..Default::default()
    };
    copy_wide(&mut nid.szInfoTitle, title);
    copy_wide(&mut nid.szInfo, body);
    let known = UID.load(Ordering::Relaxed);
    let candidates: Vec<u32> = if known != 0 {
        vec![known]
    } else {
        (1..=16).collect()
    };
    for uid in candidates {
        nid.uID = uid;
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
            UID.store(uid, Ordering::Relaxed);
            log::info!("notification '{title}' shown (uID {uid})");
            return;
        }
    }
    log::warn!("notification '{title}' could not be shown");
}

#[cfg(windows)]
fn copy_wide(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n)) {
        *d = c;
    }
}

/// Notification Center banner (no tray icon attachment on macOS).
#[cfg(target_os = "macos")]
pub fn notify(_tray: &TrayIcon, title: &str, body: &str, _warning: bool) {
    crate::platform::notify(title, body);
}

/// Desktop notification via D-Bus (no tray icon attachment on Linux).
#[cfg(target_os = "linux")]
pub fn notify(_tray: &TrayIcon, title: &str, body: &str, warning: bool) {
    let mut n = notify_rust::Notification::new();
    n.summary(title)
        .body(body)
        .appname(crate::APP_NAME)
        .icon("battery-low");
    if warning {
        n.urgency(notify_rust::Urgency::Critical);
    }
    if let Err(e) = n.show() {
        log::warn!("notification '{title}' could not be shown: {e}");
    }
}
