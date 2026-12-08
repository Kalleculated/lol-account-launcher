//! What auto-lock needs from Windows: how long the PC has gone without
//! keyboard or mouse input, and whether the Windows session is locked.

/// Seconds since the last keyboard or mouse input anywhere on the PC.
/// Playing League counts as input, so a game in progress keeps the vault open.
#[cfg(windows)]
pub fn idle_secs() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a valid LASTINPUTINFO with cbSize set.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    // Both are 32-bit tick counts, which wrap after 49.7 days.
    let now = unsafe { GetTickCount() };
    Some(u64::from(now.wrapping_sub(info.dwTime)) / 1000)
}

#[cfg(not(windows))]
pub fn idle_secs() -> Option<u64> {
    None
}

/// The Windows session is locked (Win+L, or the lock screen after sleep).
#[cfg(windows)]
pub fn session_locked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx, WTS_CURRENT_SERVER_HANDLE,
        WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    };
    let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: on success Windows hands back a WTSINFOEXW we free with WTSFreeMemory.
    unsafe {
        if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut len) == 0
            || buf.is_null()
        {
            return false;
        }
        let locked = (len as usize) >= size_of::<WTSINFOEXW>() && {
            let info = &*(buf as *const WTSINFOEXW);
            info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
        };
        WTSFreeMemory(buf.cast());
        locked
    }
}

#[cfg(not(windows))]
pub fn session_locked() -> bool {
    false
}

/// Why the vault should lock now, if it should.
pub fn reason(idle: Option<u64>, locked: bool, mins: u32, on_windows_lock: bool, after_idle: bool) -> Option<String> {
    if on_windows_lock && locked {
        return Some("Vault locked because Windows was locked".into());
    }
    if after_idle && idle.is_some_and(|s| s >= u64::from(mins.max(1)) * 60) {
        let unit = if mins == 1 { "minute" } else { "minutes" };
        return Some(format!("Vault locked after {mins} {unit} without input"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::reason;

    #[test]
    fn locks_after_the_idle_time() {
        assert!(reason(Some(14 * 60 + 59), false, 15, true, true).is_none());
        assert_eq!(reason(Some(15 * 60), false, 15, true, true).unwrap(), "Vault locked after 15 minutes without input");
        assert_eq!(reason(Some(60), false, 1, false, true).unwrap(), "Vault locked after 1 minute without input");
        assert!(reason(None, false, 15, true, true).is_none());
    }

    #[test]
    fn each_trigger_can_be_off() {
        assert!(reason(Some(99_999), false, 15, true, false).is_none());
        assert!(reason(Some(0), true, 15, false, true).is_none());
        assert_eq!(reason(Some(0), true, 15, true, false).unwrap(), "Vault locked because Windows was locked");
    }

    #[test]
    fn zero_minutes_means_one() {
        assert!(reason(Some(30), false, 0, false, true).is_none());
        assert!(reason(Some(60), false, 0, false, true).is_some());
    }
}
