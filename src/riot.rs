//! Logs into the Riot Client by restarting it on a clean login screen, then filling the
//! login form through UI Automation (no focus needed; see uia.rs). Typing the credentials
//! into the focused window is the fallback. Riot's local login API is captcha-protected.

#[cfg(not(windows))]
use anyhow::Result;

#[allow(dead_code)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    pub client_path: String,
    pub launch_league: bool,
    /// Also close a running game (League of Legends.exe).
    pub close_game: bool,
}

/// Progress shown while logging in.
pub enum Progress<'a> {
    /// The launcher is busy with this step.
    Step(&'a str),
    /// Waiting for the user (2FA code): other accounts can be started meanwhile.
    User(&'a str),
}

/// What the Riot Client's login state (`/rso-authenticator/v1/authentication`) says after
/// Sign in was pressed.
#[derive(Debug, PartialEq)]
pub enum AuthState {
    /// Still checking, or back on an empty form.
    Pending,
    Success,
    /// Riot asks for a 2FA code (`method`, e.g. "email", and the masked address if any).
    Multifactor { method: String, email: String },
    /// Riot rejected the login: its error code and, for rate limits, seconds to wait.
    Failed { code: String, retry_after: Option<u64> },
}

pub fn auth_state(v: &serde_json::Value) -> AuthState {
    let error = v["error"].as_str().unwrap_or_default();
    match v["type"].as_str().unwrap_or_default() {
        "success" => AuthState::Success,
        // A wrong code shows as an error while still asking for the code: keep waiting.
        "multifactor" => AuthState::Multifactor {
            method: v["multifactor"]["method"].as_str().unwrap_or_default().to_string(),
            email: v["multifactor"]["email"].as_str().unwrap_or_default().to_string(),
        },
        _ if !error.is_empty() => AuthState::Failed { code: error.to_string(), retry_after: v["retryAfter"].as_u64() },
        _ => AuthState::Pending,
    }
}

/// The message shown in the launcher for a rejected login.
pub fn failure_message(code: &str, retry_after: Option<u64>) -> String {
    let c = code.to_lowercase();
    if c == "auth_failure" {
        "Wrong username or password: Riot rejected the login. Check the account with ✏".into()
    } else if c.contains("rate_limit") {
        let wait = match retry_after {
            Some(s) if s >= 60 => format!(" for about {} min", s.div_ceil(60)),
            Some(s) if s > 0 => format!(" for {s} s"),
            _ => " for a few minutes".into(),
        };
        format!("Too many login attempts: Riot blocks logins{wait}. Try again later")
    } else if c.contains("ban") || c.contains("suspend") || c.contains("restrict") {
        format!("Riot reports this account as banned or restricted ({code})")
    } else {
        format!("Riot Client rejected the login ({code})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auth_states() {
        assert_eq!(auth_state(&json!({"type": "auth", "error": ""})), AuthState::Pending);
        assert_eq!(auth_state(&json!({"type": "success", "error": ""})), AuthState::Success);
        assert_eq!(
            auth_state(&json!({"type": "auth", "error": "auth_failure", "retryAfter": null})),
            AuthState::Failed { code: "auth_failure".into(), retry_after: None }
        );
        assert_eq!(
            auth_state(&json!({"type": "auth", "error": "rate_limited", "retryAfter": 120})),
            AuthState::Failed { code: "rate_limited".into(), retry_after: Some(120) }
        );
        assert_eq!(
            auth_state(&json!({"type": "multifactor", "error": "multifactor_attempt_failed",
                "multifactor": {"method": "email", "email": "a***@gmail.com"}})),
            AuthState::Multifactor { method: "email".into(), email: "a***@gmail.com".into() }
        );
    }

    /// Restarts the Riot Client and signs in with made-up credentials: expects Riot to reject them.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn dummy_login_is_rejected() {
        let req = LoginRequest {
            username: "dummyuser131".into(),
            password: "dummypass131".into(),
            client_path: String::new(),
            launch_league: false,
            close_game: false,
        };
        let err = login(req, |p| { let (Progress::Step(s) | Progress::User(s)) = p; println!("status: {s}") }).expect_err("dummy login must fail");
        println!("error: {err:#}");
        assert!(format!("{err:#}").starts_with("Wrong username or password"));
    }

    #[test]
    fn failure_messages() {
        assert!(failure_message("auth_failure", None).starts_with("Wrong username or password"));
        assert!(failure_message("rate_limited", Some(150)).contains("about 3 min"));
        assert!(failure_message("rate_limited", None).contains("a few minutes"));
        assert!(failure_message("account_banned", None).contains("banned"));
        assert!(failure_message("something_new", None).contains("(something_new)"));
    }
}

#[cfg(not(windows))]
pub fn login(_req: LoginRequest, _status: impl Fn(Progress)) -> Result<()> {
    anyhow::bail!("Login automation is only supported on Windows")
}

#[cfg(not(windows))]
pub fn game_running() -> bool {
    false
}

#[cfg(not(windows))]
pub fn league_dir() -> Option<std::path::PathBuf> {
    None
}

/// Which Riot programs are running, for the status bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Running {
    /// The Riot Client (RiotClientServices.exe), with or without its window.
    pub riot_client: bool,
    /// The League client.
    pub league: bool,
    /// A League game.
    pub game: bool,
}

#[cfg(not(windows))]
pub fn running_now() -> Running {
    Running::default()
}

#[cfg(not(windows))]
pub fn close_riot_window() -> bool {
    false
}

#[cfg(not(windows))]
pub fn shut_down_riot_client() {}

#[cfg(windows)]
pub use win::{close_riot_window, game_running, league_dir, login, running_now, shut_down_riot_client};

#[cfg(windows)]
mod win {
    use super::LoginRequest;
    use anyhow::{Context, Result, bail};
    use enigo::{Button, Direction, Enigo, Key, Keyboard, Mouse};
    use std::{
        os::windows::process::CommandExt,
        path::PathBuf,
        process::Command,
        thread::sleep,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        },
        System::Threading::{
            AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect,
            GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SW_RESTORE, SW_SHOW,
            SetCursorPos, SetForegroundWindow, ShowWindow, WM_CLOSE,
        },
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const RIOT_PROCESSES: &[&str] = &[
        "LeagueClient.exe",
        "LeagueClientUx.exe",
        "LeagueClientUxRender.exe",
        "Riot Client.exe",
        "RiotClientUx.exe",
        "RiotClientUxRender.exe",
        "RiotClientServices.exe",
        "RiotClientCrashHandler.exe",
    ];
    const GAME_PROCESS: &str = "League of Legends.exe";

    pub fn login(req: LoginRequest, status: impl Fn(super::Progress)) -> Result<()> {
        let mut log = Log::new();
        let step = |log: &mut Log, msg: &str| {
            status(super::Progress::Step(msg));
            log.line(msg.to_string());
        };

        let mut targets: Vec<&str> = RIOT_PROCESSES.to_vec();
        if req.close_game {
            targets.push(GAME_PROCESS);
        }
        if running(&targets) {
            step(&mut log, "Closing Riot Client and League…");
            kill(&targets);
            // Wait until they are really gone, otherwise the new client can pick
            // up the dying one's session.
            let start = Instant::now();
            while running(&targets) && start.elapsed() < Duration::from_secs(20) {
                sleep(Duration::from_millis(250));
            }
            log.line(format!(
                "closed after {:.1}s, still running: {}",
                start.elapsed().as_secs_f32(),
                running(&targets)
            ));
            sleep(Duration::from_millis(800));
        }

        // Drop any "stay signed in" session so the client opens on the login screen.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(local)
                .join(r"Riot Games\Riot Client\Data\RiotGamesPrivateSettings.yaml");
            let r = std::fs::remove_file(&p);
            log.line(format!("remove {}: {:?}", p.display(), r.err().map(|e| e.kind())));
        }

        step(&mut log, "Starting Riot Client…");
        let exe = match find_client(&req.client_path) {
            Ok(e) => e,
            Err(e) => {
                log.line(format!("error: {e:#}"));
                return Err(e);
            }
        };
        log.line(format!("client: {}", exe.display()));
        // A client that crashes or hangs on start gets one more try.
        let mut attempt = 1;
        let hwnd = loop {
            let mut cmd = Command::new(&exe);
            if req.launch_league {
                cmd.args(["--launch-product=league_of_legends", "--launch-patchline=live"]);
            }
            cmd.spawn().with_context(|| format!("could not start {}", exe.display()))?;

            step(&mut log, "Waiting for login window…");
            let result = wait_for_window(Duration::from_secs(45), &mut log);
            log.windows("after wait");
            let reason = match result {
                Window::Found(h) => break h,
                Window::Crashed => "closed on start",
                Window::TimedOut => "did not open its window",
            };
            log.line(format!("attempt {attempt}: client {reason}"));
            if attempt == 2 {
                bail!("Riot Client {reason}, also after a restart (debug log: {})", Log::path().display());
            }
            attempt += 1;
            step(&mut log, &format!("Riot Client {reason}, restarting it…"));
            kill(RIOT_PROCESSES);
            let start = Instant::now();
            while running(RIOT_PROCESSES) && start.elapsed() < Duration::from_secs(15) {
                sleep(Duration::from_millis(250));
            }
            sleep(Duration::from_millis(800));
        };
        log.line(format!("found: {}", describe(hwnd)));

        // First try without focus or keystrokes; typing below is the fallback.
        step(&mut log, "Signing in…");
        let outcome = crate::uia::sign_in(&|| find_riot_window().map(|h| h as _), &req.username, &req.password, Duration::from_secs(25), &mut |s| log.line(s));
        match outcome {
            crate::uia::Outcome::Submitted => {
                step(&mut log, "Waiting for Riot to accept the login…");
                return finish(&mut log, &status, req.launch_league);
            }
            crate::uia::Outcome::NotSubmitted(e) => log.line(format!("uia failed, typing instead: {e:#}")),
        }

        step(&mut log, "Signing in (typing)…");
        let mut enigo = Enigo::new(&enigo::Settings::default())?;
        // Re-find in case the client swapped its splash window for the main one.
        let hwnd = find_riot_window().unwrap_or(hwnd);
        log.line(format!("target: {}", describe(hwnd)));
        let focused = focus(hwnd, &mut enigo, &mut log);
        log.windows("after focus");
        if let Err(e) = &focused {
            log.line(format!("error: {e:#}"));
        }
        focused.with_context(|| format!("debug log: {}", Log::path().display()))?;
        type_credentials(&mut enigo, &req.username, &req.password)?;
        log.line("typed credentials".into());
        step(&mut log, "Waiting for Riot to accept the login…");
        finish(&mut log, &status, req.launch_league)
    }

    /// Base URL and auth header of the Riot Client's local API (port and password from its
    /// lockfile, rewritten on each start).
    fn client_api() -> Result<(String, String)> {
        let local = std::env::var_os("LOCALAPPDATA").context("no LOCALAPPDATA")?;
        let lock = std::fs::read_to_string(PathBuf::from(local).join(r"Riot Games\Riot Client\Config\lockfile"))
            .context("no Riot Client lockfile")?;
        let (port, password) = crate::rank::parse_lockfile(&lock).context("unreadable Riot Client lockfile")?;
        let auth = format!("Basic {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("riot:{password}")));
        Ok((format!("https://127.0.0.1:{port}"), auth))
    }

    fn client_get(agent: &ureq::Agent, path: &str) -> Result<(u16, serde_json::Value)> {
        let (base, auth) = client_api()?;
        crate::rank::get_json(agent.get(format!("{base}{path}")).header("Authorization", &auth))
    }

    fn client_post(agent: &ureq::Agent, path: &str) -> Result<u16> {
        let (base, auth) = client_api()?;
        let resp = agent
            .post(format!("{base}{path}"))
            .header("Authorization", &auth)
            .send_empty()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(resp.status().as_u16())
    }

    /// Waits for Riot's answer and, once logged in, makes sure League starts: the
    /// `--launch-product` flag alone leaves the client on the League page without pressing Play.
    fn finish(log: &mut Log, status: &dyn Fn(super::Progress), launch_league: bool) -> Result<()> {
        wait_for_result(log, status)?;
        if !launch_league {
            return Ok(());
        }
        status(super::Progress::Step("Starting League…"));
        let league = ["LeagueClient.exe", "LeagueClientUx.exe"];
        let agent = crate::rank::agent(true);
        // The launch flag only opens the League page, so ask for the start right away.
        // The client may still be setting up after the login; retry for a while.
        let mut start = Instant::now();
        let mut update_since: Option<Instant> = None;
        let mut requested = false;
        loop {
            if running(&league) {
                log.line("league running".into());
                return Ok(());
            }
            // While League updates, the client shows "Updating" instead of Play and ignores
            // the start request: wait for the update, then ask again.
            if let Some(state) = league_patch_state(&agent).filter(|s| s != "up_to_date") {
                let since = *update_since.get_or_insert_with(|| {
                    log.line(format!("league patch state {state:?}: waiting for the update"));
                    status(super::Progress::Step("Waiting for the League update to finish…"));
                    Instant::now()
                });
                if !running(&["RiotClientServices.exe"]) {
                    log.line("riot client closed during the update".into());
                    return Ok(());
                }
                if since.elapsed() > Duration::from_secs(90 * 60) {
                    bail!("The League update did not finish within 90 minutes");
                }
                sleep(Duration::from_secs(2));
                continue;
            }
            if update_since.take().is_some() {
                log.line("league update done".into());
                status(super::Progress::Step("Starting League…"));
                start = Instant::now();
                requested = false;
            }
            if !requested {
                match client_post(&agent, "/product-launcher/v1/products/league_of_legends/patchlines/live") {
                    Ok(code) if (200..300).contains(&code) => {
                        log.line(format!("launch league: HTTP {code}"));
                        // Keep watching for a moment: an update can still begin instead.
                        requested = true;
                    }
                    r => log.line(format!("launch league: {:?}", r.map_err(|e| format!("{e:#}")))),
                }
            }
            if start.elapsed() > Duration::from_secs(20) {
                // League often starts a bit later on its own, so this is no error: the status
                // bar shows it once it runs.
                log.line("league not running after 20s; done waiting".into());
                return Ok(());
            }
            sleep(Duration::from_millis(700));
        }
    }

    /// The League install's patch state from the Riot Client: "up_to_date" when Play is
    /// available; something else while it updates. None if the client doesn't say.
    fn league_patch_state(agent: &ureq::Agent) -> Option<String> {
        let (code, v) = client_get(agent, "/patch/v1/installs/league_of_legends.live/status").ok()?;
        (code == 200).then(|| v["patch"]["state"].as_str().map(str::to_string)).flatten()
    }

    /// After Sign in: waits for Riot's answer. A rejected login (wrong password, rate limit,
    /// ban) becomes an error; a 2FA prompt waits for the user to enter the code. If the client
    /// never says either way, the login counts as sent, as before.
    fn wait_for_result(log: &mut Log, status: &dyn Fn(super::Progress)) -> Result<()> {
        use super::AuthState;
        // The error shows for under a second before the form resets: poll often.
        let agent = crate::rank::agent(true);
        let start = Instant::now();
        let mut last_check = start;
        let mut mfa_since: Option<Instant> = None;
        // Since when the 2FA prompt is gone without a login (Back pressed, or client closed).
        let mut mfa_gone: Option<Instant> = None;
        let mut last = String::new();
        loop {
            if !running(&["RiotClientServices.exe"]) || !running(&["Riot Client.exe"]) {
                log.line("auth state: Riot Client closed".into());
                bail!("Riot Client was closed before the login finished");
            }
            let state = match client_get(&agent, "/rso-authenticator/v1/authentication") {
                Ok((200, v)) => super::auth_state(&v),
                Ok((code, _)) => {
                    if last != code.to_string() {
                        log.line(format!("auth state: HTTP {code}"));
                        last = code.to_string();
                    }
                    AuthState::Pending
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    if last != e {
                        log.line(format!("auth state: {e}"));
                        last = e;
                    }
                    AuthState::Pending
                }
            };
            let shown = format!("{state:?}");
            if shown != last && state != AuthState::Pending {
                log.line(format!("auth state: {shown}"));
                last = shown;
            }
            let in_mfa = matches!(state, AuthState::Multifactor { .. });
            match state {
                AuthState::Success => return Ok(()),
                // After the 2FA prompt was left, the form's errors belong to the user's own tries.
                AuthState::Failed { code, retry_after } if mfa_since.is_none() => {
                    bail!(super::failure_message(&code, retry_after))
                }
                AuthState::Multifactor { method, email } if mfa_since.is_none() => {
                    mfa_since = Some(Instant::now());
                    let via = match (method.as_str(), email.is_empty()) {
                        (_, false) => format!(" (sent to {email})"),
                        ("", true) => String::new(),
                        (m, true) => format!(" ({m})"),
                    };
                    status(super::Progress::User(&format!("Riot wants your 2FA code{via}: enter it in the Riot Client")));
                }
                _ => {}
            }
            // Back on the login form after the 2FA prompt: the user cancelled. A short grace
            // period covers the moment between a correct code and the login going through.
            if mfa_since.is_some() {
                if in_mfa {
                    mfa_gone = None;
                } else if mfa_gone.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(3) {
                    log.line("auth state: left the 2FA prompt".into());
                    bail!("2FA cancelled: the Riot Client went back to the login screen");
                }
            }
            // Backup for a success the state endpoint has already moved past.
            if last_check.elapsed() >= Duration::from_secs(1) {
                last_check = Instant::now();
                if let Ok((200, _)) = client_get(&agent, "/rso-auth/v1/authorization") {
                    log.line("auth state: authorized".into());
                    return Ok(());
                }
                // Missed the API's error: the form still carries the error marker.
                if mfa_since.is_none() && find_riot_window().is_some_and(|h| crate::uia::login_error_shown(h as _)) {
                    log.line("auth state: form shows a login error".into());
                    bail!("Riot Client shows a login error: wrong username or password, or too many attempts");
                }
            }
            match mfa_since {
                Some(t) if t.elapsed() > Duration::from_secs(300) => {
                    bail!("No 2FA code was entered within 5 minutes")
                }
                None if start.elapsed() > Duration::from_secs(20) => {
                    log.line("auth state: no answer from the Riot Client, assuming the login went through".into());
                    return Ok(());
                }
                _ => {}
            }
            sleep(Duration::from_millis(150));
        }
    }

    fn kill(names: &[&str]) {
        for p in names {
            let _ = Command::new("taskkill")
                .args(["/F", "/IM", p])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
    }

    /// (pid, exe name) of every running process.
    fn processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return out;
            }
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e);
            while ok != 0 {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                ok = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }

    fn running(names: &[&str]) -> bool {
        processes().iter().any(|(_, n)| names.iter().any(|x| n.eq_ignore_ascii_case(x)))
    }

    /// A League game (not just the client) is open.
    pub fn game_running() -> bool {
        running(&[GAME_PROCESS])
    }

    pub fn running_now() -> super::Running {
        let procs = processes();
        let any = |names: &[&str]| procs.iter().any(|(_, n)| names.iter().any(|x| n.eq_ignore_ascii_case(x)));
        super::Running {
            riot_client: any(&["RiotClientServices.exe"]),
            league: any(&["LeagueClientUx.exe", "LeagueClient.exe"]),
            game: any(&[GAME_PROCESS]),
        }
    }

    /// Closes the Riot Client's window; the client goes on running in the tray.
    /// False if no window was open.
    pub fn close_riot_window() -> bool {
        let wins: Vec<Win> = all_windows()
            .into_iter()
            .map(info)
            // The client minimizes itself when League starts: take its minimized window too.
            .filter(|w| w.visible && !w.cloaked && is_riot(w) && (unsafe { IsIconic(w.hwnd) } != 0 || (w.w > 300 && w.h > 300)))
            .collect();
        for w in &wins {
            unsafe { PostMessageW(w.hwnd, WM_CLOSE, 0, 0) };
        }
        !wins.is_empty()
    }

    /// Ends the Riot Client completely: RiotClientServices.exe and its window processes.
    pub fn shut_down_riot_client() {
        kill(&["RiotClientServices.exe", "Riot Client.exe", "RiotClientUx.exe", "RiotClientUxRender.exe"]);
    }

    /// Install folder of the running League client (it holds the `lockfile`).
    pub fn league_dir() -> Option<PathBuf> {
        processes()
            .into_iter()
            .filter(|(_, n)| n.eq_ignore_ascii_case("LeagueClientUx.exe") || n.eq_ignore_ascii_case("LeagueClient.exe"))
            .find_map(|(pid, _)| full_path(pid))
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    fn full_path(pid: u32) -> Option<PathBuf> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 520];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
        }
    }

    fn find_client(custom: &str) -> Result<PathBuf> {
        if !custom.trim().is_empty() {
            let p = PathBuf::from(custom.trim());
            if p.exists() {
                return Ok(p);
            }
            bail!("Riot Client path not found: {}", p.display());
        }
        // Riot writes its install location here.
        let installs = r"C:\ProgramData\Riot Games\RiotClientInstalls.json";
        if let Ok(s) = std::fs::read_to_string(installs) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                for key in ["rc_default", "rc_live"] {
                    if let Some(p) = v.get(key).and_then(|x| x.as_str()) {
                        let p = PathBuf::from(p);
                        if p.exists() {
                            return Ok(p);
                        }
                    }
                }
            }
        }
        let fallback = PathBuf::from(r"C:\Riot Games\Riot Client\RiotClientServices.exe");
        if fallback.exists() {
            return Ok(fallback);
        }
        bail!("Riot Client not found — set its path in Settings")
    }

    enum Window {
        Found(HWND),
        Crashed,
        TimedOut,
    }

    fn wait_for_window(timeout: Duration, log: &mut Log) -> Window {
        let start = Instant::now();
        let mut last_dump = Instant::now() - Duration::from_secs(10);
        let mut gone_since: Option<Instant> = None;
        while start.elapsed() < timeout {
            if let Some(h) = find_riot_window() {
                return Window::Found(h);
            }
            // The launcher process hands over to others while starting, so only count it as
            // crashed once no Riot process has been running for a few seconds.
            if running(RIOT_PROCESSES) {
                gone_since = None;
            } else if start.elapsed() > Duration::from_secs(3)
                && gone_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(3)
            {
                return Window::Crashed;
            }
            // Keep the log current while waiting so it can be inspected mid-run.
            if last_dump.elapsed() >= Duration::from_secs(2) {
                log.windows(&format!("waiting {:.0}s", start.elapsed().as_secs_f32()));
                last_dump = Instant::now();
            }
            sleep(Duration::from_millis(250));
        }
        Window::TimedOut
    }

    // ---------- window helpers ----------

    struct Win {
        hwnd: HWND,
        title: String,
        class: String,
        exe: String,
        visible: bool,
        cloaked: bool,
        w: i32,
        h: i32,
        rect: RECT,
    }

    fn exe_of(pid: u32) -> String {
        full_path(pid)
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default()
    }

    fn pid_of(hwnd: HWND) -> u32 {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid
    }

    fn info(hwnd: HWND) -> Win {
        unsafe {
            let mut t = [0u16; 256];
            let n = GetWindowTextW(hwnd, t.as_mut_ptr(), t.len() as i32).max(0) as usize;
            let mut c = [0u16; 256];
            let m = GetClassNameW(hwnd, c.as_mut_ptr(), c.len() as i32).max(0) as usize;
            let mut rect: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut rect);
            let mut cloaked: u32 = 0;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut _, 4);
            Win {
                hwnd,
                title: String::from_utf16_lossy(&t[..n]),
                class: String::from_utf16_lossy(&c[..m]),
                exe: exe_of(pid_of(hwnd)),
                visible: IsWindowVisible(hwnd) != 0,
                cloaked: cloaked != 0,
                w: rect.right - rect.left,
                h: rect.bottom - rect.top,
                rect,
            }
        }
    }

    fn all_windows() -> Vec<HWND> {
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
            unsafe { (*(lparam as *mut Vec<HWND>)).push(hwnd) };
            1
        }
        let mut v: Vec<HWND> = Vec::new();
        unsafe { EnumWindows(Some(cb), &mut v as *mut Vec<HWND> as LPARAM) };
        let me = std::process::id();
        v.retain(|&h| pid_of(h) != me);
        v
    }

    fn is_riot(w: &Win) -> bool {
        let exe = w.exe.to_lowercase();
        exe.starts_with("riot") || w.title.to_lowercase().contains("riot client")
    }

    fn describe(hwnd: HWND) -> String {
        let w = info(hwnd);
        format!(
            "{:?} title={:?} class={:?} exe={:?} visible={} cloaked={} size={}x{} at ({},{})",
            hwnd, w.title, w.class, w.exe, w.visible, w.cloaked, w.w, w.h, w.rect.left, w.rect.top
        )
    }

    /// The Riot Client's main window: prefer the largest visible, non-cloaked window of a
    /// Riot process; fall back to any visible window titled "Riot Client" (as v1 did).
    fn find_riot_window() -> Option<HWND> {
        let wins: Vec<Win> = all_windows().into_iter().map(info).collect();
        let area = |w: &&Win| w.w as i64 * w.h as i64;
        wins.iter()
            .filter(|w| w.visible && !w.cloaked && w.w > 300 && w.h > 300 && is_riot(w))
            .max_by_key(area)
            .or_else(|| {
                wins.iter()
                    .filter(|w| w.visible && w.title == "Riot Client")
                    .max_by_key(area)
            })
            .map(|w| w.hwnd)
    }

    /// True if any Riot window is in front (the client may hand focus to another of its windows).
    fn is_focused(hwnd: HWND) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return false;
        }
        fg == hwnd || pid_of(fg) == pid_of(hwnd) || is_riot(&info(fg))
    }

    /// Windows blocks SetForegroundWindow from background processes, so combine the
    /// usual workarounds: attach to the foreground thread's input, tap Alt, and as a
    /// last resort click the window's top bar.
    fn focus(hwnd: HWND, e: &mut Enigo, log: &mut Log) -> Result<()> {
        for attempt in 0..12 {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                } else {
                    ShowWindow(hwnd, SW_SHOW);
                }
                let fg = GetForegroundWindow();
                let fg_thread = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, std::ptr::null_mut()) };
                let me = GetCurrentThreadId();
                let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
                let _ = e.key(Key::Alt, Direction::Click);
                BringWindowToTop(hwnd);
                let ok = SetForegroundWindow(hwnd);
                if attached {
                    AttachThreadInput(me, fg_thread, 0);
                }
                log.line(format!("attempt {attempt}: SetForegroundWindow={ok} attached={attached}"));
            }
            sleep(Duration::from_millis(250));
            let fg = unsafe { GetForegroundWindow() };
            log.line(format!("  foreground: {}", describe(fg)));
            if is_focused(hwnd) {
                sleep(Duration::from_millis(300));
                return Ok(());
            }
            if attempt >= 2 {
                // Click the draggable top bar: focuses the window without hitting a control.
                let (x, y) = unsafe {
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(hwnd, &mut r);
                    ((r.left + r.right) / 2, r.top + 10)
                };
                unsafe { SetCursorPos(x, y) };
                sleep(Duration::from_millis(80));
                let _ = e.button(Button::Left, Direction::Click);
                sleep(Duration::from_millis(250));
                let fg = unsafe { GetForegroundWindow() };
                log.line(format!("  clicked ({x},{y}) -> foreground: {}", describe(fg)));
                if is_focused(hwnd) {
                    sleep(Duration::from_millis(300));
                    return Ok(());
                }
            }
        }
        bail!("could not focus the Riot Client window")
    }

    // ---------- debug log (written next to the exe) ----------

    struct Log(String, Instant);

    impl Log {
        fn new() -> Self {
            let l = Log(String::new(), Instant::now());
            l.save();
            l
        }
        fn path() -> PathBuf {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("login-debug.txt")))
                .unwrap_or_else(|| std::env::temp_dir().join("login-debug.txt"))
        }
        /// Appends a line and writes the file immediately, so a hang or crash still leaves a log.
        fn line(&mut self, s: String) {
            self.0.push_str(&format!("[{:6.2}s] {s}\n", self.1.elapsed().as_secs_f32()));
            self.save();
        }
        fn windows(&mut self, label: &str) {
            let mut out = vec![format!("--- riot/league windows ({label}) ---")];
            for h in all_windows() {
                let w = info(h);
                let hay = format!("{} {} {}", w.title, w.class, w.exe).to_lowercase();
                if hay.contains("riot") || hay.contains("league") {
                    out.push(format!("    {}", describe(h)));
                }
            }
            self.line(out.join("\n"));
        }
        fn save(&self) {
            let _ = std::fs::write(Self::path(), &self.0);
        }
    }

    fn type_credentials(e: &mut Enigo, user: &str, pass: &str) -> Result<()> {
        let pause = || sleep(Duration::from_millis(120));

        // Username field is focused on a fresh login screen; clear it first.
        e.key(Key::Control, Direction::Press)?;
        e.key(Key::Unicode('a'), Direction::Click)?;
        e.key(Key::Control, Direction::Release)?;
        e.text(user)?;
        pause();
        e.key(Key::Tab, Direction::Click)?;
        pause();
        e.text(pass)?;
        pause();
        e.key(Key::Return, Direction::Click)?;
        Ok(())
    }
}
