//! Notification-area (tray) icon with a right-click menu, plus the
//! "Start with Windows" registry entry.

#[cfg(windows)]
use std::{collections::HashMap, sync::mpsc};
#[cfg(windows)]
use tray_icon::{
    MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu},
};

/// What a tray click asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum TrayCmd {
    /// Left click on the icon: bring the window up.
    Show,
    ToggleWindow,
    Login(String),
    PlayLast,
    Refresh,
    Sync,
    Lock,
    CheckUpdates,
    ToggleAutostart,
    Quit,
}

/// Everything the menu shows; it is rebuilt only when this changes.
#[derive(Clone, Default, PartialEq)]
pub struct MenuState {
    pub window_visible: bool,
    pub unlocked: bool,
    /// (account id, label)
    pub quick: Vec<(String, String)>,
    /// Label of the most recently used account.
    pub last: Option<String>,
    pub can_refresh: bool,
    pub can_sync: bool,
    pub autostart: bool,
}

#[cfg(windows)]
enum Ev {
    Menu(MenuId),
    LeftClick,
}

#[cfg(windows)]
pub struct Tray {
    icon: TrayIcon,
    rx: mpsc::Receiver<Ev>,
    ids: HashMap<MenuId, TrayCmd>,
    shown: Option<MenuState>,
}

#[cfg(windows)]
impl Tray {
    /// Must run on the UI thread (it owns the window message loop).
    pub fn new(ctx: &eframe::egui::Context, rgba: Vec<u8>, w: u32, h: u32) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let (tx2, ctx2) = (tx.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            let _ = tx2.send(Ev::Menu(e.id));
            ctx2.request_repaint();
        })));
        let ctx3 = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = tx.send(Ev::LeftClick);
                ctx3.request_repaint();
            }
        }));
        dark_menus();
        let icon = tray_icon::Icon::from_rgba(rgba, w, h).ok()?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Warded")
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
            .ok()?;
        Some(Self { icon, rx, ids: HashMap::new(), shown: None })
    }

    /// Rebuild the menu if `st` differs from what it shows.
    pub fn set_state(&mut self, st: MenuState) {
        if self.shown.as_ref() == Some(&st) {
            return;
        }
        let mut ids = HashMap::new();
        let mut item = |text: &str, enabled: bool, cmd: TrayCmd| {
            let i = MenuItem::new(text, enabled, None);
            ids.insert(i.id().clone(), cmd);
            i
        };
        let menu = Menu::new();
        let toggle = item(
            if st.window_visible { "Hide Warded" } else { "Show Warded" },
            true,
            TrayCmd::ToggleWindow,
        );
        let quick = Submenu::new("Quick login", true);
        if !st.unlocked {
            let _ = quick.append(&item("Unlock to log in…", true, TrayCmd::Show));
        } else if st.quick.is_empty() {
            let _ = quick.append(&item("No accounts yet", false, TrayCmd::Show));
        } else {
            for (id, label) in &st.quick {
                let _ = quick.append(&item(label, true, TrayCmd::Login(id.clone())));
            }
        }
        let last = match (&st.last, st.unlocked) {
            (Some(l), true) => item(&format!("Play last: {l}"), true, TrayCmd::PlayLast),
            (_, false) => item("Play last account", true, TrayCmd::Show),
            (None, true) => item("Play last account", false, TrayCmd::PlayLast),
        };
        let _ = menu.append_items(&[&toggle, &PredefinedMenuItem::separator(), &quick, &last]);
        let _ = menu.append(&PredefinedMenuItem::separator());
        if st.can_refresh {
            let _ = menu.append(&item("Refresh ranks", st.unlocked, TrayCmd::Refresh));
        }
        if st.can_sync {
            let _ = menu.append(&item("Sync now", st.unlocked, TrayCmd::Sync));
        }
        let _ = menu.append(&item("Lock vault", st.unlocked, TrayCmd::Lock));
        let _ = menu.append(&item("Check for updates", true, TrayCmd::CheckUpdates));
        let quit = item("Quit", true, TrayCmd::Quit);
        let autostart = CheckMenuItem::new("Start with Windows", true, st.autostart, None);
        ids.insert(autostart.id().clone(), TrayCmd::ToggleAutostart);
        let _ = menu.append(&autostart);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit);

        self.icon.set_menu(Some(Box::new(menu)));
        self.ids = ids;
        self.shown = Some(st);
    }

    pub fn poll(&self) -> Vec<TrayCmd> {
        self.rx
            .try_iter()
            .filter_map(|ev| match ev {
                Ev::LeftClick => Some(TrayCmd::Show),
                Ev::Menu(id) => self.ids.get(&id).cloned(),
            })
            .collect()
    }
}

/// Draw this process's popup menus (the tray menu) dark, to match the app.
/// Windows only exposes this through uxtheme's unnamed exports
/// SetPreferredAppMode (#135) and FlushMenuThemes (#136), which exist since
/// Windows 10 1903 (build 18362); before that the ordinals are other functions.
#[cfg(windows)]
fn dark_menus() {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    if windows_build() < 18362 {
        return;
    }
    const FORCE_DARK: i32 = 2;
    unsafe {
        let ux = LoadLibraryA(c"uxtheme.dll".as_ptr().cast());
        if ux.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(ux, 135usize as *const u8) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_mode(FORCE_DARK);
        }
        if let Some(f) = GetProcAddress(ux, 136usize as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

/// Windows build number (0 if unknown).
#[cfg(windows)]
fn windows_build() -> u32 {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let (key, value) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide("CurrentBuildNumber"));
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != 0 {
        return 0;
    }
    let n = (len as usize / 2).saturating_sub(1);
    String::from_utf16_lossy(&buf[..n]).trim().parse().unwrap_or(0)
}

// ---------- Start with Windows ----------

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
// Kept from the old name ("Account Launcher") so existing entries stay recognized.
const RUN_VALUE: &str = "Account Launcher";
/// Argument the autostart entry passes, so the app starts in the tray.
pub const AUTOSTART_ARG: &str = "--tray";

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The command line registered under HKCU\…\Run, if any.
#[cfg(windows)]
fn autostart_command() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != 0 {
        return None;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n]))
}

#[cfg(windows)]
fn wanted_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" {AUTOSTART_ARG}", exe.display()))
}

/// On, and pointing at this exe.
#[cfg(windows)]
pub fn autostart_enabled() -> bool {
    autostart_command().is_some_and(|c| Some(c) == wanted_command())
}

#[cfg(windows)]
pub fn set_autostart(on: bool) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let rc = if on {
        let cmd = wide(&wanted_command().ok_or_else(|| anyhow::anyhow!("could not find the running exe"))?);
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, cmd.as_ptr().cast(), (cmd.len() * 2) as u32)
        }
    } else {
        let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        if rc == 2 { 0 } else { rc } // already gone
    };
    if rc != 0 {
        anyhow::bail!("could not change the Windows startup entry (error {rc})");
    }
    Ok(())
}

// ---------- other platforms: no tray, no autostart ----------

#[cfg(not(windows))]
pub struct Tray;

#[cfg(not(windows))]
impl Tray {
    pub fn new(_: &eframe::egui::Context, _: Vec<u8>, _: u32, _: u32) -> Option<Self> {
        None
    }
    pub fn set_state(&mut self, _: MenuState) {}
    pub fn poll(&self) -> Vec<TrayCmd> {
        Vec::new()
    }
}

#[cfg(not(windows))]
pub fn autostart_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_autostart(_: bool) -> anyhow::Result<()> {
    anyhow::bail!("only on Windows")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Touches HKCU\…\Run (and removes the entry again).
    #[test]
    #[ignore]
    fn autostart_round_trip() {
        set_autostart(true).unwrap();
        assert!(autostart_enabled());
        assert!(autostart_command().unwrap().ends_with("\" --tray"));
        set_autostart(false).unwrap();
        assert!(!autostart_enabled());
        set_autostart(false).unwrap(); // already gone is fine
    }
}
