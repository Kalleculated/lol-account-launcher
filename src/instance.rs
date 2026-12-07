//! One launcher per data folder: two would overwrite each other's vault and settings.
//! Starting it again brings the running launcher's window up instead.

use std::sync::atomic::{AtomicBool, Ordering};

/// Passed to the new exe after a self-update: the old instance is still closing, so wait for it.
pub const AFTER_UPDATE_ARG: &str = "--after-update";

static SHOW: AtomicBool = AtomicBool::new(false);

/// True once after another start asked this launcher to show its window.
pub fn show_requested() -> bool {
    SHOW.swap(false, Ordering::SeqCst)
}

#[cfg(windows)]
pub use win::{acquire, listen};

#[cfg(not(windows))]
pub fn acquire() -> bool {
    true
}

#[cfg(not(windows))]
pub fn listen(_ctx: eframe::egui::Context) {}

#[cfg(windows)]
mod win {
    use super::{AFTER_UPDATE_ARG, SHOW};
    use std::{
        hash::{Hash, Hasher},
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject},
        UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
    };

    fn name(suffix: &str) -> Vec<u16> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        crate::store::data_dir().hash(&mut h);
        format!("Local\\LolAccountLauncher-{:016x}{suffix}", h.finish()).encode_utf16().chain([0]).collect()
    }

    /// Auto-reset event the running launcher waits on; another start sets it.
    fn show_event() -> *mut core::ffi::c_void {
        unsafe { CreateEventW(std::ptr::null(), 0, 0, name("-show").as_ptr()) }
    }

    /// True if this is the only launcher. Otherwise asks the running one to show its window
    /// and returns false.
    pub fn acquire() -> bool {
        let mutex = name("");
        let args: Vec<String> = std::env::args().collect();
        let wait = if args.iter().any(|a| a == AFTER_UPDATE_ARG) { Duration::from_secs(20) } else { Duration::ZERO };
        let start = Instant::now();
        loop {
            // The handle stays open for the life of the process; Windows frees it on exit.
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex.as_ptr()) };
            if handle.is_null() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                return true;
            }
            unsafe { CloseHandle(handle) };
            if start.elapsed() >= wait {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // Started with Windows while already open: leave the running one as it is.
        if !args.iter().any(|a| a == crate::tray::AUTOSTART_ARG) {
            let event = show_event();
            if !event.is_null() {
                // This process was just started by the user, so it may hand the foreground on.
                unsafe {
                    AllowSetForegroundWindow(ASFW_ANY);
                    SetEvent(event);
                    CloseHandle(event);
                }
            }
        }
        false
    }

    /// Waits for other starts in the background and shows the window when one comes.
    pub fn listen(ctx: eframe::egui::Context) {
        let event = show_event() as usize;
        if event == 0 {
            return;
        }
        std::thread::spawn(move || {
            while unsafe { WaitForSingleObject(event as _, INFINITE) } == WAIT_OBJECT_0 {
                SHOW.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            }
        });
    }
}
