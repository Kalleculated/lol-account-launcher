//! Signs in through UI Automation: sets the Riot Client's username and password fields and
//! presses Sign in without focusing the window or sending keystrokes, so the user can keep
//! working in another window meanwhile.

use anyhow::{Context, Result, anyhow, bail};
use std::{
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
                IUIAutomationValuePattern, TreeScope_Descendants, UIA_ButtonControlTypeId,
                UIA_AutomationIdPropertyId, UIA_InvokePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
                UIA_ValuePatternId,
            },
            WindowsAndMessaging::{IsIconic, SW_SHOWNOACTIVATE, ShowWindow},
        },
    },
};

/// What happened, for the debug log and for deciding whether typing may still run.
pub enum Outcome {
    /// Sign in was pressed.
    Submitted,
    /// Nothing was submitted (fields or button not found); falling back to typing is safe.
    NotSubmitted(anyhow::Error),
}

struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Waits up to `timeout` for the login form, fills it and presses Sign in. `window` is asked
/// again on every check: the client first shows a splash window and opens the login window later.
pub fn sign_in(
    window: &dyn Fn() -> Option<*mut core::ffi::c_void>,
    user: &str,
    pass: &str,
    timeout: Duration,
    log: &mut dyn FnMut(String),
) -> Outcome {
    match try_sign_in(window, user, pass, timeout, log) {
        Ok(()) => Outcome::Submitted,
        Err(e) => Outcome::NotSubmitted(e),
    }
}

fn try_sign_in(
    window: &dyn Fn() -> Option<*mut core::ffi::c_void>,
    user: &str,
    pass: &str,
    timeout: Duration,
    log: &mut dyn FnMut(String),
) -> Result<()> {
    let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map(|_| Com)
        .context("COM init")?;
    let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.context("UI Automation")?;

    // Chromium builds its accessibility tree lazily on the first queries; poll until the form is there.
    let start = Instant::now();
    let mut current: Option<(HWND, IUIAutomationElement)> = None;
    let (root, user_field, pass_field) = loop {
        if let Some(hwnd) = window().map(HWND)
            && current.as_ref().is_none_or(|(h, _)| *h != hwnd)
        {
            // Chromium only exposes the page while the window isn't minimized; restore without activating.
            if unsafe { IsIconic(hwnd) }.as_bool() {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            }
            log(format!("uia: watching window {:?}", hwnd.0));
            current = unsafe { uia.ElementFromHandle(hwnd) }.ok().map(|e| (hwnd, e));
        }
        if let Some((_, root)) = &current {
            let u = find(&uia, root, UIA_AutomationIdPropertyId, "username");
            let p = find(&uia, root, UIA_AutomationIdPropertyId, "password");
            if let (Some(u), Some(p)) = (u, p) {
                break (root.clone(), u, p);
            }
        }
        if start.elapsed() > timeout {
            bail!("login fields not found after {:.0}s", timeout.as_secs_f32());
        }
        sleep(Duration::from_millis(300));
    };
    log(format!("uia: fields found after {:.1}s", start.elapsed().as_secs_f32()));
    // Let the form finish mounting before writing into it.
    sleep(Duration::from_millis(400));

    let invoke = match fill(&uia, &root, &user_field, &pass_field, user, pass) {
        Ok(i) => i,
        Err(e) => {
            // Typing takes over next: leave no half-filled form behind.
            clear(&user_field, &pass_field);
            return Err(e);
        }
    };
    unsafe { invoke.Invoke() }.context("press sign in")?;
    log("uia: sign in pressed".into());
    Ok(())
}

/// True while the login form shows Riot's error marker (its text isn't exposed, only the
/// "Login error" label). Backup for when the local API's error was missed.
pub fn login_error_shown(window: *mut core::ffi::c_void) -> bool {
    let check = || -> Option<bool> {
        let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().ok().map(|_| Com)?;
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let root = unsafe { uia.ElementFromHandle(HWND(window)) }.ok()?;
        Some(find(&uia, &root, UIA_NamePropertyId, "Login error").is_some())
    };
    check().unwrap_or(false)
}

/// Fills both fields and returns the Sign in button once it has turned on.
fn fill(
    uia: &IUIAutomation,
    root: &IUIAutomationElement,
    user_field: &IUIAutomationElement,
    pass_field: &IUIAutomationElement,
    user: &str,
    pass: &str,
) -> Result<IUIAutomationInvokePattern> {
    set_value(user_field, user).context("set username")?;
    set_value(pass_field, pass).context("set password")?;
    // The page applies the value asynchronously; give it a moment to show up.
    let value = user_field_value(user_field);
    let start = Instant::now();
    while value().as_deref() != Some(user) {
        if start.elapsed() > Duration::from_secs(2) {
            bail!("username field did not take the value");
        }
        sleep(Duration::from_millis(100));
    }

    // Sign in: the sidebar button that is not one of the social logins (Google, Apple, …).
    // It is disabled until both fields hold text, so wait for it to turn on.
    let start = Instant::now();
    let button = loop {
        if let Some(b) = sign_in_button(uia, root)
            && unsafe { b.CurrentIsEnabled() }.map(|e| e.as_bool()).unwrap_or(false)
        {
            break b;
        }
        if start.elapsed() > Duration::from_secs(5) {
            bail!("sign-in button not found or still disabled");
        }
        sleep(Duration::from_millis(200));
    };
    unsafe { button.GetCurrentPatternAs(UIA_InvokePatternId) }.context("invoke pattern")
}

fn find(uia: &IUIAutomation, root: &IUIAutomationElement, prop: UIA_PROPERTY_ID, value: &str) -> Option<IUIAutomationElement> {
    unsafe {
        let cond = uia.CreatePropertyCondition(prop, &VARIANT::from(value)).ok()?;
        root.FindFirst(TreeScope_Descendants, &cond).ok()
    }
}

/// Sign in has no name or id: it is the first button after the password field in page order
/// that isn't a social login (Facebook, Google, …).
fn sign_in_button(uia: &IUIAutomation, root: &IUIAutomationElement) -> Option<IUIAutomationElement> {
    unsafe {
        let all = root.FindAll(TreeScope_Descendants, &uia.CreateTrueCondition().ok()?).ok()?;
        let mut after_password = false;
        for i in 0..all.Length().ok()? {
            let el = all.GetElement(i).ok()?;
            if !after_password {
                after_password = el.CurrentAutomationId().is_ok_and(|id| id == "password");
                continue;
            }
            if el.CurrentControlType().ok() != Some(UIA_ButtonControlTypeId) {
                continue;
            }
            let class = el.CurrentClassName().map(|c| c.to_string()).unwrap_or_default();
            if class.split(' ').any(|c| c == "button") && !class.contains("social-auth-button") {
                return Some(el);
            }
        }
    }
    None
}

fn user_field_value(el: &IUIAutomationElement) -> impl Fn() -> Option<String> + '_ {
    move || unsafe {
        let p: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        p.CurrentValue().ok().map(|v| v.to_string())
    }
}

fn set_value(el: &IUIAutomationElement, text: &str) -> Result<()> {
    let p: IUIAutomationValuePattern = unsafe { el.GetCurrentPatternAs(UIA_ValuePatternId) }?;
    unsafe { p.SetValue(&windows::core::BSTR::from(text)) }.map_err(|e| anyhow!(e))
}

/// Leaves no password in the form when giving up before pressing Sign in.
fn clear(user: &IUIAutomationElement, pass: &IUIAutomationElement) {
    let _ = set_value(user, "");
    let _ = set_value(pass, "");
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Accessibility::{TreeScope_Children, UIA_ClassNamePropertyId};

    /// Needs the Riot Client open on its login screen. Fills placeholder text, checks that
    /// Sign in turns on, never presses it, and clears the form again.
    #[test]
    #[ignore]
    fn fill_dummy() {
        let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map(|_| Com).unwrap();
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let desktop = unsafe { uia.GetRootElement() }.unwrap();
        let cond = unsafe { uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from("Chrome_WidgetWin_1")) }.unwrap();
        let wins = unsafe { desktop.FindAll(TreeScope_Children, &cond) }.unwrap();
        let root = (0..unsafe { wins.Length() }.unwrap())
            .map(|i| unsafe { wins.GetElement(i) }.unwrap())
            .find(|w| unsafe { w.CurrentName() }.unwrap().to_string() == "Riot Client")
            .expect("Riot Client window");
        let user = find(&uia, &root, UIA_AutomationIdPropertyId, "username").expect("username field");
        let pass = find(&uia, &root, UIA_AutomationIdPropertyId, "password").expect("password field");
        let r = fill(&uia, &root, &user, &pass, "dummyuser123", "dummypass123");
        clear(&user, &pass);
        r.expect("fill");
        println!("filled, Sign in enabled, cleared");
    }
}
