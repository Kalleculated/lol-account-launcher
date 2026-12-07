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

#[cfg(not(windows))]
pub fn login(_req: LoginRequest, _status: impl Fn(&str)) -> Result<()> {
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

#[cfg(windows)]
pub use win::{game_running, league_dir, login};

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
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW,
            SetCursorPos, SetForegroundWindow, ShowWindow,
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

    pub fn login(req: LoginRequest, status: impl Fn(&str)) -> Result<()> {
        let mut log = Log::new();
        let step = |log: &mut Log, msg: &str| {
            status(msg);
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
        let mut cmd = Command::new(&exe);
        if req.launch_league {
            cmd.args(["--launch-product=league_of_legends", "--launch-patchline=live"]);
        }
        cmd.spawn().with_context(|| format!("could not start {}", exe.display()))?;

        step(&mut log, "Waiting for login window…");
        let hwnd = wait_for_window(Duration::from_secs(60), &mut log);
        log.windows("after wait");
        let Some(hwnd) = hwnd else {
            log.line("timed out".into());
            bail!("Riot Client window did not appear (debug log: {})", Log::path().display());
        };
        log.line(format!("found: {}", describe(hwnd)));

        // First try without focus or keystrokes; typing below is the fallback.
        step(&mut log, "Signing in…");
        let outcome = crate::uia::sign_in(&|| find_riot_window().map(|h| h as _), &req.username, &req.password, Duration::from_secs(25), &mut |s| log.line(s));
        match outcome {
            crate::uia::Outcome::Submitted => return Ok(()),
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
        Ok(())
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

    fn wait_for_window(timeout: Duration, log: &mut Log) -> Option<HWND> {
        let start = Instant::now();
        let mut last_dump = Instant::now() - Duration::from_secs(10);
        while start.elapsed() < timeout {
            if let Some(h) = find_riot_window() {
                return Some(h);
            }
            // Keep the log current while waiting so it can be inspected mid-run.
            if last_dump.elapsed() >= Duration::from_secs(2) {
                log.windows(&format!("waiting {:.0}s", start.elapsed().as_secs_f32()));
                last_dump = Instant::now();
            }
            sleep(Duration::from_millis(250));
        }
        None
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
