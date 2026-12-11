#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod icons;
mod idle;
mod mastery;
use mastery::MasteryUi;
mod import;
mod instance;
mod links;
mod rank;
mod riot;
mod store;
mod update;
mod tray;
#[cfg(windows)]
mod uia;
mod sync;
mod vault;

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, RichText, Stroke, Vec2};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use store::Settings;
use sync::{GitHubRemote, Remote, SyncError, SyncOutcome};
use vault::{RankStats, VaultAccount, VaultContents, VaultKey};

// Palette (dark navy-black, lavender accent)
const BG: Color32 = Color32::from_rgb(11, 12, 18);
const PANEL: Color32 = Color32::from_rgb(14, 15, 23);
const CARD: Color32 = Color32::from_rgb(18, 20, 30);
const CARD_HOVER: Color32 = Color32::from_rgb(28, 30, 45);
const BORDER: Color32 = Color32::from_rgb(33, 36, 52);
/// Buttons and pills on a card, a step lighter so they stand out from it.
const CHIP: Color32 = Color32::from_rgb(32, 35, 52);
const CHIP_HOVER: Color32 = Color32::from_rgb(42, 45, 68);
const ACCENT: Color32 = Color32::from_rgb(139, 140, 248);
const ACCENT_HOVER: Color32 = Color32::from_rgb(160, 161, 252);
const ON_ACCENT: Color32 = Color32::from_rgb(14, 14, 26);
const GOLD: Color32 = Color32::from_rgb(214, 178, 106);
const TEAL: Color32 = Color32::from_rgb(74, 200, 150);
const TEXT: Color32 = Color32::from_rgb(234, 236, 244);
const MUTED: Color32 = Color32::from_rgb(124, 130, 156);
const DANGER: Color32 = Color32::from_rgb(232, 96, 106);
/// Section headings.
const HEADING: Color32 = MUTED;
/// Win and loss row tints in the recent games.
const WIN_BG: Color32 = Color32::from_rgb(24, 30, 60);
const LOSS_BG: Color32 = Color32::from_rgb(48, 22, 32);

const REGIONS: &[&str] = &["EUW", "EUNE", "NA", "KR", "BR", "LAN", "LAS", "OCE", "TR", "RU", "JP", "SEA", "TW", "VN", "ME"];
const MIN_MASTER_LEN: usize = 8;
const SYNC_DEBOUNCE: Duration = Duration::from_secs(2);
const TOKEN_HELP: &str = "1. Create a private repo on GitHub (e.g. lol-vault).\n\
2. github.com/settings/personal-access-tokens → Generate new token.\n\
3. Repository access: Only select repositories → that repo.\n\
4. Permissions → Contents: Read and write. Copy the token here.";

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Busy(String),
    /// Waiting for the user (e.g. a 2FA code); other logins can start meanwhile.
    Waiting(String),
    Ok(String),
    Err(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    /// Old accounts.json found: set a master password to move it into a vault.
    Migrate,
    /// Nothing yet: create a vault or connect to GitHub.
    Welcome,
    Create,
    Connect,
    Unlock,
}

#[derive(Default)]
struct Gate {
    password: String,
    confirm: String,
    remember: bool,
    repo: String,
    token: String,
    error: String,
}

#[derive(Default)]
struct Form {
    id: Option<String>, // Some = editing
    username: String,
    password: String,
    show_password: bool,
    region: String,
    riot_id: String,
    note: String,
    error: String,
}

/// Inputs of the settings window that are not settings themselves.
#[derive(Default)]
struct SettingsUi {
    repo: String,
    token: String,
    old_pw: String,
    new_pw: String,
    new_pw2: String,
    riot_key: String,
    /// A backup that uses another master password, waiting for it.
    import_bytes: Option<Vec<u8>>,
    import_pw: String,
    msg: String,
    msg_ok: bool,
    /// Section to scroll to, set by the section list.
    jump: Option<usize>,
    /// Section in view, marked in the section list.
    active: usize,
    /// Set once the page has been shown, so it opens scrolled to the top.
    shown: bool,
}

/// The bulk import page: the pasted text, then the accounts found in it.
#[derive(Default)]
struct ImportUi {
    text: String,
    rows: Vec<ImportRow>,
    /// Showing the review list (false: the text box).
    reviewing: bool,
    show_passwords: bool,
    msg: String,
}

struct ImportRow {
    pick: bool,
    found: import::Found,
    /// Already in the vault, or earlier in the list.
    dup: bool,
}

impl ImportRow {
    /// Has what an account needs to be saved.
    fn usable(&self) -> bool {
        !self.found.username.trim().is_empty() && !self.found.password.is_empty()
    }
}

/// How long the Undo toast stays after a delete.
const UNDO_TIME: std::time::Duration = std::time::Duration::from_secs(8);

/// Accounts just deleted, kept until the toast goes away.
struct Undo {
    accounts: Vec<VaultAccount>,
    until: std::time::Instant,
}

/// The first-run guide's pages.
#[derive(Clone, Copy, PartialEq)]
enum Setup {
    Sync,
    Riot,
}
const GITHUB_NEW_REPO: &str = "https://github.com/new?name=lol-vault&visibility=private&description=Warded%20vault%20(encrypted)";
const GITHUB_NEW_TOKEN: &str = "https://github.com/settings/personal-access-tokens/new?name=Warded%20vault%20sync&description=Lets%20Warded%20sync%20its%20encrypted%20vault&contents=write";
const RIOT_APP_TYPE: &str = "https://developer.riotgames.com/app-type";
const RIOT_APPS: &str = "https://developer.riotgames.com/apps";

/// What the select bar does to the ticked accounts.
enum Bulk {
    Delete,
    Region(String),
    Pin(bool),
}

/// A rank lookup finished (from the client after a login, or from the API).
struct RankResult {
    id: String,
    /// Riot ID the client reported (client lookups only).
    riot_id: Option<String>,
    stats: Result<RankStats, String>,
}

/// What the Riot Client and League are doing right now, for the status bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ClientWatch {
    running: riot::Running,
    /// Riot ID signed in to the League client.
    account: Option<String>,
}

/// Looks at the Riot processes every few seconds and repaints when something changed.
fn start_client_watch(ctx: egui::Context) -> Arc<Mutex<ClientWatch>> {
    let shared = Arc::new(Mutex::new(ClientWatch::default()));
    let out = shared.clone();
    std::thread::spawn(move || {
        let agent = rank::agent(true);
        loop {
            let running = riot::running_now();
            let account = if running.league { rank::client_account(&agent) } else { None };
            let now = ClientWatch { running, account };
            // Never hold the lock past this block: the UI reads it every frame.
            let changed = {
                let mut cur = shared.lock().unwrap();
                let changed = *cur != now;
                if changed {
                    *cur = now;
                }
                changed
            };
            if changed {
                ctx.request_repaint();
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
    out
}

/// A dot and a label, in the status bar.
fn status_chip(ui: &mut egui::Ui, on: bool, text: &str, tip: &str) {
    let color = if on { TEAL } else { MUTED };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
        if on {
            ui.painter().circle_filled(rect.center(), 3.5, color);
        } else {
            ui.painter().circle_stroke(rect.center(), 3.0, egui::Stroke::new(1.2, color));
        }
        ui.label(RichText::new(text).color(color).size(12.0)).on_hover_text(tip);
    });
}

#[derive(Default)]
struct RankShared {
    /// An API refresh is running.
    refreshing: bool,
    /// Accounts the running refresh has finished, out of `total`.
    done: usize,
    total: usize,
    /// The account the running refresh is on.
    current: String,
    results: Vec<RankResult>,
    /// Season dates a login read from the League client, with the account's region.
    season: Option<(String, store::SeasonDates)>,
}

/// Where a running API refresh stands, for the top bar.
struct RefreshProgress {
    done: usize,
    total: usize,
    current: String,
}

/// The remote vault uses a different master password.
struct Reunlock {
    bytes: Vec<u8>,
    password: String,
    error: String,
}

#[derive(Clone, PartialEq)]
enum SyncView {
    Idle,
    Running,
    Err(String),
}

#[derive(Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    Available(update::Release),
    Installing,
    /// New exe is in place: start it and close this one.
    Installed(PathBuf),
}

#[derive(Default)]
struct UpdateShared {
    state: UpdateState,
    /// Open the update dialog (a manual check found a release).
    prompt: bool,
}

#[derive(Default)]
struct SyncShared {
    running: bool,
    done: Option<(u64, Result<SyncOutcome, SyncError>)>,
}

struct App {
    dir: PathBuf,
    settings: Settings,
    vault: VaultContents,
    key: Option<VaultKey>,
    screen: Option<Screen>, // None = main list
    gate: Gate,
    search: String,
    /// The add/edit panel. It stays Some while sliding out, after `form_open` goes false.
    form: Option<Form>,
    form_open: bool,
    show_settings: bool,
    /// The champion mastery totals page, shown in place of the list while Some.
    mastery_ui: Option<MasteryUi>,
    /// The bulk import page, shown in place of the list while Some.
    import_ui: Option<ImportUi>,
    /// The first-run guide (GitHub sync, then the Riot API key), shown in place of the list while Some.
    setup: Option<Setup>,
    settings_ui: SettingsUi,
    /// Accounts ticked for a bulk action; the list is in select mode while not empty.
    chosen: Vec<String>,
    /// The accounts deleted last, for a few seconds, so the delete can be undone.
    undo: Option<Undo>,
    /// A game is running: ask before closing it to switch to this account.
    confirm_switch: Option<String>,
    reunlock: Option<Reunlock>,
    ranks: Arc<Mutex<RankShared>>,
    /// Riot Client and League state, kept current by a background thread.
    watch: Arc<Mutex<ClientWatch>>,
    /// Ranks were refreshed from the API once after unlocking.
    auto_refreshed: bool,
    /// Cached so the keyring is not read every frame.
    has_riot_key: bool,
    icons: icons::Icons,
    /// Bumped per login, so an older login's rank lookup knows it is stale.
    login_gen: Arc<AtomicU64>,
    /// Set by a finished login with "Close Warded to tray after login": hide, even if X quits.
    hide_after_login: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    sync: Arc<Mutex<SyncShared>>,
    sync_view: SyncView,
    sync_due: Option<Instant>,
    /// Bumped on every local change, so a finished sync knows if it is stale.
    generation: u64,
    update: Arc<Mutex<UpdateShared>>,
    show_update: bool,
    tray: Option<tray::Tray>,
    window_visible: bool,
    /// Quit for real (tray Quit, update restart), not hide to the tray.
    quitting: bool,
    /// Cached "Start with Windows" state (read from the registry).
    autostart: bool,
    /// Frames until the start-in-tray hide: eframe shows the window after its
    /// first paint no matter what, so it is hidden again right after.
    hide_in: u8,
    /// When auto-lock looks at idle time and the Windows lock next.
    lock_check: Instant,
}

impl App {
    fn new(cc: &eframe::CreationContext, start_hidden: bool) -> Self {
        apply_theme(&cc.egui_ctx);
        let dir = store::data_dir();
        let settings = Settings::load(&dir);
        idle::set_lock_on_shutdown(settings.lock_on_shutdown);
        idle::watch_shutdown();
        let mut app = Self {
            dir,
            settings,
            vault: VaultContents::default(),
            key: None,
            screen: None,
            gate: Gate { remember: true, ..Default::default() },
            search: String::new(),
            form: None,
            form_open: false,
            show_settings: false,
            mastery_ui: None,
            import_ui: None,
            setup: None,
            settings_ui: SettingsUi::default(),
            chosen: Vec::new(),
            undo: None,
            confirm_switch: None,
            reunlock: None,
            ranks: Arc::new(Mutex::new(RankShared::default())),
            watch: start_client_watch(cc.egui_ctx.clone()),
            auto_refreshed: false,
            has_riot_key: store::riot_api_key().is_some(),
            icons: icons::Icons::new(store::data_dir().join("icons")),
            login_gen: Arc::new(AtomicU64::new(0)),
            hide_after_login: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(Status::Idle)),
            sync: Arc::new(Mutex::new(SyncShared::default())),
            sync_view: SyncView::Idle,
            sync_due: None,
            generation: 0,
            update: Arc::default(),
            show_update: false,
            tray: None,
            window_visible: !start_hidden,
            quitting: false,
            autostart: tray::autostart_enabled(),
            hide_in: if start_hidden { 2 } else { 0 },
            lock_check: Instant::now(),
        };
        update::cleanup_old();
        // Small icons are 16 px at 100 % scaling.
        let tray = tray_icon_rgba((16.0 * cc.egui_ctx.pixels_per_point()).round() as u32);
        app.tray = tray::Tray::new(&cc.egui_ctx, tray.as_raw().clone(), tray.width(), tray.height());
        instance::listen(cc.egui_ctx.clone());
        if app.tray.is_none() && start_hidden {
            // No tray to come back from: never stay invisible.
            app.window_visible = true;
            app.hide_in = 0;
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        if app.settings.check_updates {
            app.check_update(&cc.egui_ctx, false);
        }

        match vault::read_file(&store::vault_file(&app.dir)) {
            Ok(Some(bytes)) => {
                let opened = store::remembered_key()
                    .and_then(|k| vault::decrypt(&bytes, &k).ok().map(|c| (k, c)));
                match opened {
                    Some((k, c)) => app.enter(k, c),
                    None => app.screen = Some(Screen::Unlock),
                }
            }
            Ok(None) if store::legacy_account_count(&app.dir) > 0 => app.screen = Some(Screen::Migrate),
            Ok(None) => app.screen = Some(Screen::Welcome),
            Err(e) => {
                app.screen = Some(Screen::Unlock);
                app.gate.error = format!("{e:#}");
            }
        }
        app
    }

    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn set_status(&self, s: Status) {
        *self.status.lock().unwrap() = s;
    }

    /// Vault unlocked: show the list and sync right away.
    fn enter(&mut self, key: VaultKey, contents: VaultContents) {
        self.key = Some(key);
        self.vault = contents;
        self.screen = None;
        self.gate = Gate { remember: true, ..Default::default() };
        if self.settings.sync.enabled() {
            self.sync_due = Some(Instant::now());
        }
    }

    fn apply_remember(&self, remember: bool) {
        let Some(key) = &self.key else { return };
        if remember {
            if let Err(e) = store::remember_key(key) {
                self.set_status(Status::Err(format!("{e:#}")));
            }
        } else {
            store::forget_key();
        }
    }

    // ---------- updates ----------

    /// Look for a newer release. A manual check reports "up to date" and
    /// errors in the status bar and opens the dialog; the start-up one is quiet.
    fn check_update(&self, ctx: &egui::Context, manual: bool) {
        {
            let mut u = self.update.lock().unwrap();
            match u.state {
                UpdateState::Checking | UpdateState::Installing | UpdateState::Installed(_) => return,
                UpdateState::Available(_) if manual => {
                    u.prompt = true;
                    return;
                }
                _ => u.state = UpdateState::Checking,
            }
        }
        let (shared, status, ctx) = (self.update.clone(), self.status.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = update::latest();
            let mut u = shared.lock().unwrap();
            u.state = UpdateState::Idle;
            match res {
                Ok(r) if update::is_newer(&r.version, update::current()) => {
                    u.prompt = manual;
                    u.state = UpdateState::Available(r);
                }
                Ok(_) if manual => {
                    *status.lock().unwrap() = Status::Ok(format!("You're on the latest version (v{})", update::current()));
                }
                Err(e) if manual => *status.lock().unwrap() = Status::Err(format!("Update check failed: {e:#}")),
                _ => {}
            }
            ctx.request_repaint();
        });
    }

    fn install_update(&self, ctx: &egui::Context) {
        let rel = {
            let mut u = self.update.lock().unwrap();
            let UpdateState::Available(r) = &u.state else { return };
            let r = r.clone();
            u.state = UpdateState::Installing;
            r
        };
        self.set_status(Status::Busy(format!("Downloading v{}…", rel.version)));
        let (shared, status, ctx) = (self.update.clone(), self.status.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = update::install(&rel);
            let mut u = shared.lock().unwrap();
            match res {
                Ok(exe) => u.state = UpdateState::Installed(exe),
                Err(e) => {
                    *status.lock().unwrap() = Status::Err(format!("Update failed: {e:#}"));
                    u.state = UpdateState::Available(rel);
                }
            }
            ctx.request_repaint();
        });
    }

    /// Per frame: open the dialog when asked, restart once installed.
    fn poll_update(&mut self, ctx: &egui::Context) {
        let (prompt, installed) = {
            let mut u = self.update.lock().unwrap();
            let prompt = std::mem::take(&mut u.prompt);
            let installed = match std::mem::take(&mut u.state) {
                UpdateState::Installed(exe) => Some(exe),
                other => {
                    u.state = other;
                    None
                }
            };
            (prompt, installed)
        };
        if prompt {
            self.show_update = true;
        }
        let Some(exe) = installed else { return };
        match std::process::Command::new(&exe).arg(instance::AFTER_UPDATE_ARG).spawn() {
            Ok(_) => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(_) => self.set_status(Status::Ok("Updated — restart the launcher to use the new version".into())),
        }
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        if !self.show_update {
            return;
        }
        // None while installing.
        let rel = match &self.update.lock().unwrap().state {
            UpdateState::Available(r) => Some(r.clone()),
            UpdateState::Installing => None,
            _ => {
                self.show_update = false;
                return;
            }
        };
        let mut close = false;
        let mut install = false;
        dialog(ctx, "Update available", Vec2::new(340.0, 0.0)).show(ctx, |ui| {
                if window_header(ui, "Update available") {
                    close = true;
                }
                let Some(rel) = &rel else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                        ui.label(RichText::new("Downloading and installing…").color(TEXT));
                    });
                    ui.label(RichText::new("The launcher restarts by itself when it's done.").color(MUTED).size(11.5));
                    return;
                };
                ui.label(
                    RichText::new(format!("Version {} is available — you have {}.", rel.version, update::current())).color(TEXT),
                );
                if !rel.page.is_empty() {
                    ui.hyperlink_to(RichText::new("What's new").color(ACCENT).size(12.0), &rel.page);
                }
                ui.label(
                    RichText::new("The new version is downloaded from GitHub, checked against its checksum, and the launcher restarts.")
                        .color(MUTED)
                        .size(11.5),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Update and restart")).clicked() {
                        install = true;
                    }
                    if ui.add(secondary_button("Later")).clicked() {
                        close = true;
                    }
                });
            });
        if close {
            self.show_update = false;
        }
        if install {
            self.install_update(ctx);
        }
    }

    // ---------- tray ----------

    fn show_window(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.window_visible = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// Forget the key (in memory and the remembered copy) and the decrypted
    /// accounts; the master password is needed again.
    fn lock(&mut self) {
        if self.key.is_none() || !store::vault_file(&self.dir).exists() {
            return;
        }
        store::forget_key();
        self.key = None;
        self.vault = VaultContents::default();
        self.generation += 1;
        self.form = None;
        self.form_open = false;
        self.reunlock = None;
        self.chosen.clear();
        self.drop_undo();
        self.confirm_switch = None;
        self.show_settings = false;
        self.mastery_ui = None;
        self.setup = None;
        self.settings_ui = SettingsUi::default();
        self.import_ui = None;
        self.gate = Gate { remember: true, ..Default::default() };
        self.screen = Some(Screen::Unlock);
        self.sync_due = None;
        self.set_status(Status::Ok("Vault locked".into()));
    }

    /// Lock the vault after the set time without input on the PC, or when
    /// Windows locks (both per Settings). Checked every 2 seconds; a login in
    /// progress is left to finish first.
    fn auto_lock(&mut self, ctx: &egui::Context) {
        let s = &self.settings;
        if self.key.is_none() || !(s.auto_lock || s.lock_with_windows) {
            return;
        }
        let now = Instant::now();
        if now >= self.lock_check && !matches!(self.status(), Status::Busy(_)) {
            self.lock_check = now + Duration::from_secs(2);
            let locked = s.lock_with_windows && idle::session_locked();
            let idle = if s.auto_lock { idle::idle_secs() } else { None };
            if let Some(why) = idle::reason(idle, locked, s.auto_lock_mins, s.lock_with_windows, s.auto_lock) {
                self.lock();
                if self.key.is_none() {
                    self.set_status(Status::Ok(why));
                }
                return;
            }
        }
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    /// Log in from the tray. Shows the window when it needs the user
    /// (locked vault, or a game that would have to be closed).
    fn tray_login(&mut self, ctx: &egui::Context, id: Option<String>) {
        let Some(id) = id.filter(|_| self.key.is_some()) else { return self.show_window(ctx) };
        if matches!(self.status(), Status::Busy(_)) {
            return;
        }
        self.start_login(ctx, &id, false);
        if self.confirm_switch.is_some() {
            self.show_window(ctx);
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        let Some(tray) = &self.tray else { return };
        for cmd in tray.poll() {
            match cmd {
                tray::TrayCmd::Show => self.show_window(ctx),
                tray::TrayCmd::ToggleWindow if self.window_visible => self.hide_window(ctx),
                tray::TrayCmd::ToggleWindow => self.show_window(ctx),
                tray::TrayCmd::Login(id) => self.tray_login(ctx, Some(id)),
                tray::TrayCmd::PlayLast => {
                    let last = self.vault.live().filter(|a| a.last_used.is_some()).max_by_key(|a| a.last_used).map(|a| a.id.clone());
                    self.tray_login(ctx, last);
                }
                tray::TrayCmd::Refresh => {
                    if self.key.is_some() && self.has_riot_key {
                        self.refresh_ranks(ctx);
                    }
                }
                tray::TrayCmd::Sync => self.start_sync(ctx),
                tray::TrayCmd::Lock => self.lock(),
                tray::TrayCmd::CheckUpdates => {
                    self.show_window(ctx);
                    self.check_update(ctx, true);
                }
                tray::TrayCmd::ToggleAutostart => self.set_autostart(!self.autostart),
                tray::TrayCmd::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn set_autostart(&mut self, on: bool) {
        match tray::set_autostart(on) {
            Ok(()) => self.autostart = on,
            Err(e) => self.set_status(Status::Err(format!("{e:#}"))),
        }
    }

    /// What the tray menu should show right now.
    fn tray_state(&self) -> tray::MenuState {
        let unlocked = self.key.is_some();
        let label = |a: &VaultAccount| {
            let name = match rank::split_riot_id(&a.riot_id) {
                Some((n, t)) => format!("{n} #{t}"),
                None => a.display_name().to_string(),
            };
            if a.region.is_empty() { name } else { format!("{name}  ·  {}", a.region) }
        };
        let mut quick = Vec::new();
        let mut last = None;
        if unlocked {
            // Pinned first, then the most recently used, ten at most.
            let mut accs: Vec<&VaultAccount> = self.vault.live().collect();
            accs.sort_by_key(|a| (!a.pinned, std::cmp::Reverse(a.last_used), a.display_name().to_lowercase()));
            quick = accs.iter().take(10).map(|a| (a.id.clone(), label(a))).collect();
            last = self.vault.live().filter(|a| a.last_used.is_some()).max_by_key(|a| a.last_used).map(label);
        }
        tray::MenuState {
            window_visible: self.window_visible,
            unlocked,
            quick,
            last,
            can_refresh: self.has_riot_key,
            can_sync: self.settings.sync.enabled(),
            autostart: self.autostart,
        }
    }

    fn save_settings(&self) {
        idle::set_lock_on_shutdown(self.settings.lock_on_shutdown);
        if let Err(e) = self.settings.save(&self.dir) {
            self.set_status(Status::Err(format!("Saving settings failed: {e:#}")));
        }
    }

    fn write_vault(&self) {
        let Some(key) = &self.key else { return };
        let res = vault::encrypt(&self.vault, key).and_then(|b| vault::write_file(&store::vault_file(&self.dir), &b));
        if let Err(e) = res {
            self.set_status(Status::Err(format!("Saving the vault failed: {e:#}")));
        }
    }

    /// A local change: write the vault and schedule a push.
    fn persist(&mut self) {
        self.vault.normalize(store::now());
        self.write_vault();
        self.generation += 1;
        if self.settings.sync.enabled() {
            self.settings.sync.pending_push = true;
            self.sync_due = Some(Instant::now() + SYNC_DEBOUNCE);
        }
        self.save_settings();
    }

    // ---------- sync ----------

    fn start_sync(&mut self, ctx: &egui::Context) {
        self.sync_due = None;
        let Some(key) = self.key.clone() else { return };
        if !self.settings.sync.enabled() {
            return;
        }
        let mut shared = self.sync.lock().unwrap();
        if shared.running {
            // Try again once the running one is done.
            self.sync_due = Some(Instant::now() + Duration::from_secs(1));
            return;
        }
        let Some(token) = store::github_token() else {
            self.sync_view = SyncView::Err("No GitHub token — add one in Settings".into());
            return;
        };
        shared.running = true;
        drop(shared);
        self.sync_view = SyncView::Running;

        let cfg = self.settings.sync.clone();
        let snapshot = self.vault.clone();
        let generation = self.generation;
        let shared = self.sync.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let remote = GitHubRemote::new(&cfg.repo, cfg.remote_path(), &token);
            let res = sync::sync_once(&remote, &key, &snapshot, &cfg.last_remote_sha, cfg.pending_push, store::now());
            let mut s = shared.lock().unwrap();
            s.running = false;
            s.done = Some((generation, res));
            ctx.request_repaint();
        });
    }

    fn poll_sync(&mut self) {
        let Some((generation, res)) = self.sync.lock().unwrap().done.take() else { return };
        if self.key.is_none() {
            // Locked meanwhile: drop it; pending_push stays set, so it syncs after unlocking.
            self.sync_view = SyncView::Idle;
            return;
        }
        match res {
            Ok(out) => {
                let now = store::now();
                self.settings.sync.last_remote_sha = out.sha;
                self.settings.sync.last_sync = Some(now);
                if generation == self.generation {
                    self.settings.sync.pending_push = false;
                    if out.contents != self.vault {
                        self.vault = out.contents;
                        self.write_vault();
                    }
                } else {
                    // Edited while syncing: fold the result in and push again.
                    self.vault = vault::merge(&self.vault, &out.contents);
                    self.vault.normalize(now);
                    self.write_vault();
                    self.settings.sync.pending_push = true;
                    self.sync_due = Some(Instant::now());
                }
                self.sync_view = SyncView::Idle;
                self.save_settings();
            }
            Err(SyncError::NeedsPassword(bytes)) => {
                self.sync_view = SyncView::Err(SyncError::NeedsPassword(Vec::new()).to_string());
                self.reunlock = Some(Reunlock { bytes, password: String::new(), error: String::new() });
            }
            Err(e) => self.sync_view = SyncView::Err(e.to_string()),
        }
    }

    // ---------- accounts ----------

    /// `close_game`: the user agreed to close a running game.
    fn start_login(&mut self, ctx: &egui::Context, id: &str, close_game: bool) {
        if !close_game && riot::game_running() {
            self.confirm_switch = Some(id.to_string());
            return;
        }
        let Some(acc) = self.vault.get_mut(id) else { return };
        if acc.password.is_empty() {
            return self.set_status(Status::Err("No password saved for this account — edit it first".into()));
        }
        acc.last_used = Some(store::now());
        let account_id = acc.id.clone();
        let region = acc.region.clone();
        let launch_league = self.settings.launch_league;
        let req = riot::LoginRequest {
            username: acc.username.clone(),
            password: acc.password.clone(),
            client_path: self.settings.riot_client_path.clone(),
            launch_league,
            close_game,
        };
        let close_after = self.settings.close_after_login;
        let close_riot = self.settings.close_riot_client;
        let quit_riot = close_riot && self.settings.quit_riot_client;
        self.persist();

        let status = self.status.clone();
        let ranks = self.ranks.clone();
        let login_gen = self.login_gen.clone();
        let hide_after_login = self.hide_after_login.clone();
        let my_gen = login_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // A newer login took over (e.g. while this one waited for a 2FA code): its status wins.
            let set = |s: Status| {
                if login_gen.load(Ordering::SeqCst) == my_gen {
                    *status.lock().unwrap() = s;
                    ctx.request_repaint();
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                riot::login(req, |p| match p {
                    riot::Progress::Step(s) => set(Status::Busy(s.to_string())),
                    riot::Progress::User(s) => set(Status::Waiting(s.to_string())),
                })
            }))
            .unwrap_or_else(|p| {
                let msg = p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown".into());
                Err(anyhow::anyhow!("Login crashed: {msg}"))
            });
            match result {
                Ok(()) => {
                    // The status bar's League indicator shows the account once it is signed in.
                    set(Status::Idle);
                    if close_riot {
                        let login_gen = login_gen.clone();
                        std::thread::spawn(move || {
                            let current = || login_gen.load(Ordering::SeqCst) == my_gen;
                            if !launch_league {
                                // Without League there is nothing to wait for.
                                riot::close_riot_window();
                                return;
                            }
                            // The window can go to the tray as soon as League starts.
                            let start = std::time::Instant::now();
                            while !riot::running_now().league {
                                if !current() || start.elapsed() > Duration::from_secs(180) {
                                    return; // a newer login owns the client, or League never came
                                }
                                std::thread::sleep(Duration::from_millis(500));
                            }
                            // Closes the window whether the client has minimized it or not.
                            riot::close_riot_window();
                            // Ending the client before League has finished loading breaks the
                            // League login, so wait for that.
                            if quit_riot && rank::wait_for_client_ready(Duration::from_secs(300), current) && current() {
                                std::thread::sleep(Duration::from_secs(3));
                                if current() {
                                    riot::shut_down_riot_client();
                                }
                            }
                        });
                    }
                    if launch_league {
                        // Read rank and Riot ID from the League client once it is up.
                        let current = || login_gen.load(Ordering::SeqCst) == my_gen;
                        let res = rank::from_client(Duration::from_secs(180), store::now(), current);
                        // A newer login owns the client now; this result may be for it.
                        if current() {
                            let (riot_id, stats, season) = match res {
                                Ok(info) => (Some(info.riot_id), Ok(info.stats), info.season),
                                Err(e) => (None, Err(format!("{e:#}")), None),
                            };
                            let mut r = ranks.lock().unwrap();
                            r.results.push(RankResult { id: account_id, riot_id, stats });
                            if let Some(s) = season {
                                r.season = Some((region, s));
                            }
                            drop(r);
                            ctx.request_repaint();
                        }
                    }
                    if close_after {
                        // Give the UI a moment to save the rank first.
                        std::thread::sleep(Duration::from_secs(2));
                        hide_after_login.store(true, Ordering::SeqCst);
                        ctx.request_repaint();
                    }
                }
                Err(e) => set(Status::Err(format!("{e:#}"))),
            }
        });
    }

    /// Refresh every account with a Riot ID from Riot's API (needs a key).
    fn refresh_ranks(&mut self, ctx: &egui::Context) {
        let Some(key) = store::riot_api_key() else {
            return self.set_status(Status::Err("Add a Riot API key in Settings to refresh ranks".into()));
        };
        type Job = (String, String, String, String, Option<vault::MmrEstimate>, Vec<vault::FormGame>);
        let jobs: Vec<Job> = self
            .vault
            .live()
            .filter(|a| !a.riot_id.trim().is_empty())
            .map(|a| {
                let puuid = a.stats.as_ref().map(|s| s.puuid.clone()).unwrap_or_default();
                let mmr = a.stats.as_ref().and_then(|s| s.mmr.clone());
                let form = a.stats.as_ref().map(|s| s.form.clone()).unwrap_or_default();
                (a.id.clone(), a.region.clone(), a.riot_id.clone(), puuid, mmr, form)
            })
            .collect();
        if jobs.is_empty() {
            return self.set_status(Status::Err(
                "No account has a Riot ID yet — log in once, or add it with ✏".into(),
            ));
        }
        {
            let mut r = self.ranks.lock().unwrap();
            if r.refreshing {
                return;
            }
            r.refreshing = true;
            (r.done, r.total, r.current) = (0, jobs.len(), String::new());
        }
        let ranks = self.ranks.clone();
        let show_mmr = self.settings.show_mmr;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let api = rank::Api::new(&key);
            for (id, region, riot_id, puuid, mut mmr, mut form) in jobs {
                ranks.lock().unwrap().current = riot_id.clone();
                ctx.request_repaint();
                let mut res = api.stats(&region, &riot_id, &puuid, store::now());
                if res.is_err() && !puuid.is_empty() {
                    // Cached id may be stale (region changed): look it up again.
                    res = api.stats(&region, &riot_id, "", store::now());
                }
                // Recent form, fetched before the MMR so both share the last game.
                // On error the old dots stay.
                let mut form_err = None;
                if let Ok(s) = &mut res {
                    if s.puuid != puuid {
                        form.clear();
                    }
                    match api.form(&region, &s.puuid, &form) {
                        Ok(f) => form = f,
                        Err(e) => form_err = Some(format!("{riot_id} (recent games): {e:#}")),
                    }
                    s.form = form;
                    // Extra like the form: on error the old list stays (see poll_ranks).
                    s.mastery = api.mastery(&region, &s.puuid).unwrap_or_default();
                }
                // Estimated MMR from the last ranked games. On error the old one stays.
                let mut mmr_err = None;
                if let Ok(s) = &mut res && show_mmr {
                    if s.puuid != puuid {
                        mmr = None;
                    }
                    match api.mmr(&region, &s.puuid, mmr.as_ref()) {
                        Ok(m) => mmr = m,
                        Err(e) => mmr_err = Some(format!("{riot_id} (MMR): {e:#}")),
                    }
                    s.mmr = mmr;
                }
                let stats = res.map_err(|e| format!("{riot_id}: {e:#}"));
                let fatal = matches!(&stats, Err(e) if e.contains("API key") || e.contains("rate limit"))
                    || [&mmr_err, &form_err].iter().any(|e| e.as_ref().is_some_and(|e| e.contains("API key") || e.contains("rate limit")));
                for e in [form_err, mmr_err].into_iter().flatten() {
                    ranks.lock().unwrap().results.push(RankResult { id: id.clone(), riot_id: None, stats: Err(e) });
                }
                {
                    let mut r = ranks.lock().unwrap();
                    r.results.push(RankResult { id, riot_id: None, stats });
                    r.done += 1;
                }
                ctx.request_repaint();
                if fatal {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            ranks.lock().unwrap().refreshing = false;
            ctx.request_repaint();
        });
    }

    fn poll_ranks(&mut self) {
        let season = self.ranks.lock().unwrap().season.take();
        if let Some((region, dates)) = season
            && self.settings.season.get(&region) != Some(&dates)
        {
            self.settings.season.insert(region, dates);
            self.save_settings();
        }
        let results = std::mem::take(&mut self.ranks.lock().unwrap().results);
        if results.is_empty() {
            return;
        }
        let now = store::now();
        let mut changed = false;
        let mut errors = Vec::new();
        let mut updated = 0;
        for r in results {
            let Some(acc) = self.vault.get_mut(&r.id) else { continue };
            match r.stats {
                Ok(mut stats) => {
                    // A client lookup has no MMR estimate: keep the last one.
                    let old = acc.stats.as_ref().filter(|o| o.puuid == stats.puuid || o.puuid.is_empty());
                    if stats.mmr.is_none() {
                        stats.mmr = old.and_then(|o| o.mmr.clone());
                    }
                    // Only the League client knows the decay bank: keep it through API refreshes.
                    if stats.decay.is_none() {
                        stats.decay = old.and_then(|o| o.decay.clone());
                    }
                    if stats.form.is_empty() {
                        stats.form = old.map(|o| o.form.clone()).unwrap_or_default();
                    }
                    if stats.mastery.is_empty() {
                        stats.mastery = old.map(|o| o.mastery.clone()).unwrap_or_default();
                    }
                    stats.lp_history = old.map(|o| o.lp_history.clone()).unwrap_or_default();
                    // Accounts from before the history existed start with their last known rank.
                    if let Some(o) = old.filter(|o| o.lp_history.is_empty()) {
                        rank::record_lp(&mut stats.lp_history, o.solo.as_ref(), o.checked_at);
                    }
                    rank::record_lp(&mut stats.lp_history, stats.solo.as_ref(), stats.checked_at);
                    if let Some(rid) = r.riot_id.filter(|rid| *rid != acc.riot_id) {
                        acc.label = rid.clone();
                        acc.riot_id = rid;
                        acc.updated_at = now;
                    }
                    acc.stats = Some(stats);
                    changed = true;
                    updated += 1;
                }
                Err(e) => errors.push(e),
            }
        }
        if changed {
            self.persist();
        }
        if !errors.is_empty() {
            errors.dedup();
            self.set_status(Status::Err(format!("Rank not updated — {}", errors.join("; "))));
        } else if updated > 1 {
            self.set_status(Status::Ok(format!("Ranks updated for {updated} accounts")));
        }
    }

    fn toggle_pin(&mut self, id: &str) {
        if let Some(a) = self.vault.get_mut(id) {
            a.pinned = !a.pinned;
            a.updated_at = store::now();
            self.persist();
        }
    }

    fn copy(&mut self, id: &str, what: CopyWhat) {
        let Some(a) = self.vault.get(id) else { return };
        let (text, label, secret) = match what {
            CopyWhat::Username => (a.username.clone(), "Username", false),
            CopyWhat::Password => (a.password.clone(), "Password", true),
            CopyWhat::RiotId => (a.riot_id.clone(), "Riot ID", false),
        };
        if text.is_empty() {
            return self.set_status(Status::Err(format!("{label} is empty")));
        }
        match copy_to_clipboard(text, secret) {
            Ok(()) if secret => self.set_status(Status::Ok(format!("{label} copied — clipboard clears in 30 s"))),
            Ok(()) => self.set_status(Status::Ok(format!("{label} copied"))),
            Err(e) => self.set_status(Status::Err(format!("Copy failed: {e}"))),
        }
    }

    fn save_form(&mut self) {
        let Some(f) = self.form.as_mut() else { return };
        if f.username.trim().is_empty() {
            f.error = "Username is required".into();
            return;
        }
        if f.id.is_none() && f.password.is_empty() {
            f.error = "Password is required".into();
            return;
        }
        let id = f.id.clone().unwrap_or_else(store::new_id);
        let existing = self.vault.get(&id).cloned();
        let password = if f.password.is_empty() {
            existing.as_ref().map(|a| a.password.clone()).unwrap_or_default()
        } else {
            std::mem::take(&mut f.password)
        };
        let riot_id = f.riot_id.trim().to_string();
        if !riot_id.is_empty() && rank::split_riot_id(&riot_id).is_none() {
            f.error = "Riot ID must look like Name#TAG".into();
            return;
        }
        // The Riot ID is the name. The label mirrors it so older versions show it too.
        let label = if !riot_id.is_empty() {
            riot_id.clone()
        } else {
            existing.as_ref().map(|a| a.label.clone()).filter(|l| !l.trim().is_empty()).unwrap_or_else(|| f.username.trim().to_string())
        };
        let region = f.region.clone();
        // Keep the cached account id only while Riot ID and region are unchanged.
        let stats = existing.as_ref().and_then(|a| a.stats.clone()).map(|mut s| {
            let same = existing.as_ref().is_some_and(|a| a.riot_id == riot_id && a.region == region);
            if !same {
                s.puuid.clear();
            }
            s
        });
        self.vault.upsert(VaultAccount {
            id,
            label,
            username: f.username.trim().to_string(),
            password,
            region,
            note: f.note.trim().to_string(),
            last_used: existing.as_ref().and_then(|a| a.last_used),
            updated_at: store::now(),
            deleted: false,
            pinned: existing.as_ref().is_some_and(|a| a.pinned),
            riot_id,
            stats,
        });
        self.form_open = false;
        self.persist();
    }

    /// Delete accounts right away, keeping a copy for a few seconds so the
    /// toast's Undo (or Ctrl+Z) can bring them back.
    fn delete(&mut self, ids: &[String]) {
        let now = store::now();
        let kept: Vec<VaultAccount> = ids.iter().filter_map(|id| self.vault.get(id).cloned()).collect();
        if kept.is_empty() {
            return;
        }
        for a in &kept {
            self.vault.delete(&a.id, now);
        }
        self.settings.expanded.retain(|e| !ids.contains(e));
        self.chosen.retain(|e| !ids.contains(e));
        self.drop_undo();
        self.undo = Some(Undo { accounts: kept, until: std::time::Instant::now() + UNDO_TIME });
        self.persist();
    }

    /// Bring the last deleted accounts back.
    fn undo_delete(&mut self) {
        let Some(mut u) = self.undo.take() else { return };
        let now = store::now();
        let n = u.accounts.len();
        for mut a in u.accounts.drain(..) {
            a.deleted = false;
            a.updated_at = now;
            self.vault.upsert(a);
        }
        self.persist();
        self.set_status(Status::Ok(if n == 1 { "Account restored".into() } else { format!("{n} accounts restored") }));
    }

    /// Forget the copies kept for undo, wiping their passwords.
    fn drop_undo(&mut self) {
        if let Some(mut u) = self.undo.take() {
            for a in &mut u.accounts {
                zeroize::Zeroize::zeroize(&mut a.password);
            }
        }
    }

    /// The "Deleted … Undo" toast at the bottom of the list, and its Ctrl+Z.
    fn undo_toast(&mut self, ctx: &egui::Context, area: egui::Rect) {
        let Some(u) = &self.undo else { return };
        let left = u.until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            self.drop_undo();
            return;
        }
        let text = match u.accounts.as_slice() {
            [a] => format!("Deleted \"{}\"", if a.label.is_empty() { &a.username } else { &a.label }),
            all => format!("Deleted {} accounts", all.len()),
        };
        let mut undo = !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
        egui::Area::new(egui::Id::unique("undo-toast"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(area.center_bottom() - Vec2::new(0.0, 18.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(CHIP)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(text).color(TEXT));
                            ui.add_space(12.0);
                            let b = ui.add(egui::Label::new(RichText::new("Undo").color(ACCENT).strong()).sense(egui::Sense::click()));
                            if b.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                undo = true;
                            }
                            ui.label(RichText::new("Ctrl+Z").color(MUTED).size(12.0));
                        });
                    });
            });
        if undo {
            self.undo_delete();
        } else {
            ctx.request_repaint_after(left);
        }
    }

    /// Apply one of the select bar's actions to the ticked accounts.
    fn bulk(&mut self, action: Bulk) {
        let ids = self.chosen.clone();
        match action {
            Bulk::Delete => {
                self.delete(&ids);
                self.chosen.clear();
                return;
            }
            Bulk::Region(r) => {
                for id in &ids {
                    if let Some(a) = self.vault.get_mut(id) {
                        if a.region != r {
                            a.region = r.clone();
                            // A cached account id is only valid for its region.
                            if let Some(s) = a.stats.as_mut() {
                                s.puuid.clear();
                            }
                            a.updated_at = store::now();
                        }
                    }
                }
                let n = ids.len();
                self.set_status(Status::Ok(format!("Region set to {r} for {n} account{}", if n == 1 { "" } else { "s" })));
            }
            Bulk::Pin(pin) => {
                for id in &ids {
                    if let Some(a) = self.vault.get_mut(id) {
                        if a.pinned != pin {
                            a.pinned = pin;
                            a.updated_at = store::now();
                        }
                    }
                }
            }
        }
        self.persist();
    }

    // ---------- gate screens ----------

    fn check_new_password(&mut self) -> bool {
        let g = &mut self.gate;
        if g.password.chars().count() < MIN_MASTER_LEN {
            g.error = format!("Use at least {MIN_MASTER_LEN} characters");
            return false;
        }
        if g.password != g.confirm {
            g.error = "Passwords don't match".into();
            return false;
        }
        true
    }

    fn submit_gate(&mut self, screen: Screen) {
        self.gate.error.clear();
        let remember = self.gate.remember;
        match screen {
            Screen::Welcome => {}
            Screen::Migrate => {
                if !self.check_new_password() {
                    return;
                }
                let key = match VaultKey::create(&self.gate.password) {
                    Ok(k) => k,
                    Err(e) => return self.gate.error = format!("{e:#}"),
                };
                match store::migrate_legacy(&self.dir, &key, store::legacy_password) {
                    Ok(m) => {
                        for id in &m.migrated_ids {
                            store::delete_legacy_password(id);
                        }
                        self.settings = Settings::load(&self.dir);
                        self.enter(key, m.contents);
                        self.apply_remember(remember);
                        self.setup = Some(Setup::Sync);
                        if m.missing_passwords.is_empty() {
                            self.set_status(Status::Ok("Accounts moved into the encrypted vault".into()));
                        } else {
                            self.set_status(Status::Err(format!(
                                "No saved password for: {} — edit to add one",
                                m.missing_passwords.join(", ")
                            )));
                        }
                    }
                    Err(e) => self.gate.error = format!("{e:#}"),
                }
            }
            Screen::Create => {
                if !self.check_new_password() {
                    return;
                }
                match VaultKey::create(&self.gate.password) {
                    Ok(k) => {
                        self.enter(k, VaultContents::default());
                        self.apply_remember(remember);
                        self.persist();
                        self.setup = Some(Setup::Sync);
                    }
                    Err(e) => self.gate.error = format!("{e:#}"),
                }
            }
            Screen::Unlock => {
                let bytes = match vault::read_file(&store::vault_file(&self.dir)) {
                    Ok(Some(b)) => b,
                    Ok(None) => return self.gate.error = "Vault file is missing".into(),
                    Err(e) => return self.gate.error = format!("{e:#}"),
                };
                match vault::open_with_password(&bytes, &self.gate.password) {
                    Ok((k, c)) => {
                        self.enter(k, c);
                        self.apply_remember(remember);
                    }
                    Err(e) => self.gate.error = e.to_string(),
                }
            }
            Screen::Connect => self.connect_existing(),
        }
    }

    /// New PC: download the vault from GitHub and unlock it.
    fn connect_existing(&mut self) {
        let Some(repo) = sync::parse_repo(&self.gate.repo) else {
            return self.gate.error = "Repo must look like owner/name".into();
        };
        if self.gate.token.trim().is_empty() {
            return self.gate.error = "Paste your GitHub token".into();
        }
        let remember = self.gate.remember;
        let remote = GitHubRemote::new(&repo, store::DEFAULT_REMOTE_PATH, &self.gate.token);
        let (key, contents, sha, pending) = match remote.get() {
            Ok(Some((bytes, sha))) => match vault::open_with_password(&bytes, &self.gate.password) {
                Ok((k, c)) => (k, c, sha, false),
                Err(e) => return self.gate.error = e.to_string(),
            },
            Ok(None) => {
                // Empty repo: start a fresh vault there.
                if !self.check_new_password() {
                    return;
                }
                match VaultKey::create(&self.gate.password) {
                    Ok(k) => (k, VaultContents::default(), String::new(), true),
                    Err(e) => return self.gate.error = format!("{e:#}"),
                }
            }
            Err(e) => return self.gate.error = e.to_string(),
        };
        if let Err(e) = store::set_github_token(&self.gate.token) {
            return self.gate.error = format!("{e:#}");
        }
        self.settings.sync = store::SyncConfig {
            repo,
            path: String::new(),
            last_remote_sha: sha,
            pending_push: pending,
            last_sync: Some(store::now()),
        };
        self.save_settings();
        self.enter(key, contents);
        self.apply_remember(remember);
        self.write_vault();
        if !self.has_riot_key {
            self.setup = Some(Setup::Riot);
        }
    }

    fn gate_ui(&mut self, ui: &mut egui::Ui, screen: Screen) {
        let mut submit = false;
        let mut goto = None;
        // The lock screen gets the large logo when there is room for it.
        if screen == Screen::Unlock && ui.available_height() > 420.0 {
            ui.add_space(4.0);
            lock_brand(ui);
            ui.add_space(18.0);
        } else {
            ui.add_space(30.0);
        }
        ui.vertical_centered(|ui| {
            egui::Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let g = &mut self.gate;
                    let (title, intro) = match screen {
                        Screen::Migrate => (
                            "Set a master password",
                            "Your accounts and passwords will move into one encrypted vault, \
                             which can be synced to a private GitHub repo.",
                        ),
                        Screen::Welcome => ("Welcome", "Create a new vault, or connect to the one you synced from another PC."),
                        Screen::Create => ("Create vault", "Choose a master password. It can't be recovered — don't lose it."),
                        Screen::Connect => ("Connect to GitHub", TOKEN_HELP),
                        Screen::Unlock => ("Unlock", "Enter your master password."),
                    };
                    ui.label(RichText::new(title).size(18.0).color(TEXT).bold());
                    ui.label(RichText::new(intro).color(MUTED).size(12.0));
                    ui.add_space(8.0);

                    if screen == Screen::Welcome {
                        if ui.add(primary_button("Create new vault")).clicked() {
                            goto = Some(Screen::Create);
                        }
                        if ui.add(secondary_button("Connect to GitHub vault")).clicked() {
                            goto = Some(Screen::Connect);
                        }
                        return;
                    }

                    if screen == Screen::Connect {
                        field_label(ui, "Repo (owner/name)");
                        ui.add(text_input(&mut g.repo).hint_text("yourname/lol-vault"));
                        field_label(ui, "GitHub token");
                        ui.add(text_input(&mut g.token).password(true));
                    }
                    field_label(ui, "Master password");
                    let pw = ui.add(text_input(&mut g.password).password(true));
                    if screen == Screen::Unlock && !pw.has_focus() && g.password.is_empty() && g.error.is_empty() {
                        pw.request_focus();
                    }
                    if matches!(screen, Screen::Migrate | Screen::Create | Screen::Connect) {
                        field_label(
                            ui,
                            if screen == Screen::Connect { "Confirm (only needed for an empty repo)" } else { "Confirm" },
                        );
                        ui.add(text_input(&mut g.confirm).password(true));
                    }
                    ui.add_space(4.0);
                    ui.checkbox(&mut g.remember, "Remember on this PC");
                    if !g.error.is_empty() {
                        ui.label(RichText::new(&g.error).color(DANGER));
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let label = match screen {
                            Screen::Migrate => "Create vault",
                            Screen::Create => "Create",
                            Screen::Connect => "Connect",
                            _ => "Unlock",
                        };
                        if ui.add(primary_button(label)).clicked() {
                            submit = true;
                        }
                        if matches!(screen, Screen::Create | Screen::Connect) && ui.add(secondary_button("Back")).clicked() {
                            goto = Some(Screen::Welcome);
                        }
                    });
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                });
        });
        if let Some(s) = goto {
            self.gate = Gate { remember: true, ..Default::default() };
            self.screen = Some(s);
        } else if submit {
            self.submit_gate(screen);
        }
    }
}

impl eframe::App for App {
    /// Background work. eframe also calls this while the window is minimized or
    /// hidden (when `ui` doesn't run), so tray clicks and "show" requests from a
    /// second start still get through.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let ctx = ctx.clone();
        self.poll_sync();
        self.poll_update(&ctx);
        self.handle_tray(&ctx);
        self.auto_lock(&ctx);
        if instance::show_requested() {
            self.show_window(&ctx);
        }
        if self.hide_in > 0 {
            self.hide_in -= 1;
            if self.hide_in == 0 && !self.window_visible {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint();
            }
        }
        if self.hide_after_login.swap(false, Ordering::SeqCst) {
            // Without a tray icon there is nothing to hide to: close.
            if self.tray.is_some() {
                self.hide_window(&ctx);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if self.tray.is_some() {
            // X hides to the tray unless quitting for real.
            if ctx.input(|i| i.viewport().close_requested()) && self.settings.close_to_tray && !self.quitting {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_window(&ctx);
            }
            let st = self.tray_state();
            if let Some(t) = self.tray.as_mut() {
                t.set_state(st);
            }
            if !self.window_visible {
                // Keep handling tray clicks while hidden.
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        if let Some(due) = self.sync_due {
            let now = Instant::now();
            if due <= now {
                self.start_sync(&ctx);
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let unlocked = self.screen.is_none();
        if unlocked {
            self.poll_ranks();
            if !self.auto_refreshed {
                self.auto_refreshed = true;
                // Refresh on start when a key is set and some rank is older than 30 min.
                let stale = self.vault.live().any(|a| {
                    !a.riot_id.is_empty() && a.stats.as_ref().is_none_or(|s| store::now().saturating_sub(s.checked_at) > 1800)
                });
                if stale && self.has_riot_key {
                    self.refresh_ranks(&ctx);
                }
            }
        }
        let refreshing = {
            let r = self.ranks.lock().unwrap();
            r.refreshing.then(|| RefreshProgress { done: r.done, total: r.total, current: r.current.clone() })
        };

        let status = self.status();
        let busy = matches!(status, Status::Busy(_));

        // The window has no Windows title bar: the header is the title bar.
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        resize_edges(&ctx, maximized);

        // Header
        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 20, right: 10, top: 14, bottom: 14 }))
            .show(ui, |ui| {
                // Empty header space moves the window; a double-click maximizes it.
                let bar = ui.interact(
                    ui.max_rect().expand2(Vec2::new(20.0, 14.0)),
                    ui.scope_id().with("title-bar"),
                    egui::Sense::click_and_drag(),
                );
                if bar.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                } else if bar.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.horizontal(|ui| {
                    brand(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        window_buttons(ui, maximized);
                        if unlocked {
                            ui.add_space(8.0);
                            ui.painter().vline(
                                ui.cursor().right(),
                                egui::Rangef::new(ui.max_rect().center().y - 10.0, ui.max_rect().center().y + 10.0),
                                Stroke::new(1.0, BORDER),
                            );
                            ui.add_space(8.0);
                            if glyph_button(ui, Glyph::Gear, "Settings").clicked() {
                                if self.show_settings {
                                    self.show_settings = false;
                                    self.settings_ui = SettingsUi::default();
                                } else {
                                    self.form = None;
                                    self.form_open = false;
                                    self.import_ui = None;
                                    self.show_settings = true;
                                    self.mastery_ui = None;
                                }
                            }
                            if glyph_button(ui, Glyph::Trophy, "Champion mastery across all accounts").clicked() {
                                if self.mastery_ui.is_some() {
                                    self.mastery_ui = None;
                                } else {
                                    self.form = None;
                                    self.form_open = false;
                                    self.import_ui = None;
                                    self.show_settings = false;
                                    self.settings_ui = SettingsUi::default();
                                    self.mastery_ui = Some(MasteryUi::default());
                                }
                            }
                            // Update: accent "Update" pill when a newer release is known,
                            // otherwise a quiet "check for updates" icon.
                            let available = match &self.update.lock().unwrap().state {
                                UpdateState::Available(r) => Some(Some(r.version.clone())),
                                UpdateState::Checking | UpdateState::Installing => Some(None),
                                _ => None,
                            };
                            match available {
                                Some(Some(v)) => {
                                    if tinted_button(ui, Glyph::Download, "Update", true, false)
                                        .on_hover_text(format!("Version {v} is available"))
                                        .clicked()
                                    {
                                        self.show_update = true;
                                    }
                                }
                                Some(None) => {
                                    ui.add_sized([30.0, 30.0], egui::Spinner::new().size(14.0).color(ACCENT));
                                }
                                None => {
                                    let tip = format!("Check for updates (v{})", update::current());
                                    if glyph_button(ui, Glyph::Download, &tip).clicked() {
                                        self.check_update(&ctx, true);
                                    }
                                }
                            }
                            if self.has_riot_key {
                                if let Some(p) = &refreshing {
                                    refresh_progress(ui, p);
                                } else if glyph_button(ui, Glyph::Refresh, "Refresh ranks").clicked() {
                                    self.refresh_ranks(&ctx);
                                }
                            }
                            ui.add_space(4.0);
                            if accent_button(ui, Glyph::Plus, "Add account", true).clicked() {
                                self.form = Some(Form { region: "EUW".into(), ..Default::default() });
                                self.import_ui = None;
                                self.form_open = true;
                                self.show_settings = false;
                                self.mastery_ui = None;
                                self.settings_ui = SettingsUi::default();
                            }
                        }
                    });
                });
            });

        // Status bar
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::symmetric(20, 8)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (color, text) = match &status {
                        Status::Idle => (MUTED, String::new()),
                        Status::Busy(s) | Status::Waiting(s) => (TEXT, s.clone()),
                        Status::Ok(s) => (TEAL, s.clone()),
                        Status::Err(s) => (DANGER, s.clone()),
                    };
                    let w = self.watch.lock().unwrap().clone();
                    status_chip(
                        ui,
                        w.running.riot_client,
                        "Riot Client",
                        if w.running.riot_client { "The Riot Client is running" } else { "The Riot Client is not running" },
                    );
                    let (league, tip) = match (&w.account, w.running.game, w.running.league) {
                        (Some(a), true, _) => (format!("In game: {a}"), format!("A League game is running, signed in as {a}")),
                        (None, true, _) => ("In game".to_string(), "A League game is running".to_string()),
                        (Some(a), false, _) => (format!("League: {a}"), format!("The League client is signed in as {a}")),
                        (None, false, true) => ("League".to_string(), "The League client is starting".to_string()),
                        (None, false, false) => ("League".to_string(), "The League client is not running".to_string()),
                    };
                    status_chip(ui, w.running.league || w.running.game, &league, &tip);
                    let spin = busy || matches!(status, Status::Waiting(_));
                    if spin || !text.is_empty() {
                        ui.label(RichText::new("·").color(MUTED));
                    }
                    if spin {
                        ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                    }
                    if !text.is_empty() {
                        ui.label(RichText::new(text).color(color).size(12.0));
                    }
                    if unlocked {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.settings.sync.enabled() {
                                let (text, color, tip) = match &self.sync_view {
                                    SyncView::Running => ("Syncing…".to_string(), ACCENT, String::new()),
                                    SyncView::Err(e) => ("Sync error".to_string(), DANGER, e.clone()),
                                    SyncView::Idle => match self.settings.sync.last_sync {
                                        _ if self.settings.sync.pending_push => ("Not synced yet".into(), MUTED, String::new()),
                                        Some(t) => (format!("Synced {}", ago(t)), TEAL, String::new()),
                                        None => ("Not synced yet".into(), MUTED, String::new()),
                                    },
                                };
                                let r = ui.label(RichText::new(text).color(color).size(12.0));
                                if !tip.is_empty() {
                                    r.on_hover_text(tip);
                                }
                            }
                            if let Some(c) = season_countdown(&self.settings.season, store::now()) {
                                ui.label(RichText::new("·").color(MUTED));
                                let color = match c.urgency {
                                    0 => MUTED,
                                    1 => Color32::from_rgb(230, 175, 80),
                                    _ => Color32::from_rgb(230, 110, 110),
                                };
                                ui.label(RichText::new(c.text).color(color).size(12.0)).on_hover_text(c.tip);
                                if c.urgency == 2 {
                                    ui.ctx().request_repaint_after(Duration::from_secs(30));
                                }
                            }
                        });
                    }
                });
            });

        // Gate screens replace the list until the vault is open.
        if let Some(screen) = self.screen {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
                .show(ui, |ui| self.gate_ui(ui, screen));
            return;
        }

        // Settings is a page in place of the list.
        if self.show_settings {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
                .show(ui, |ui| self.settings_page(ui));
            self.dialogs(&ctx);
            return;
        }
        if self.mastery_ui.is_some() {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
                .show(ui, |ui| self.mastery_page(ui));
            self.dialogs(&ctx);
            return;
        }
        if self.import_ui.is_some() {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
                .show(ui, |ui| self.import_page(ui));
            self.dialogs(&ctx);
            return;
        }
        if self.setup.is_some() {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
                .show(ui, |ui| self.setup_page(ui, &ctx));
            self.dialogs(&ctx);
            return;
        }

        // Account list
        let mut card_action = None;
        // The card being edited, kept bright while the rest of the list is dimmed.
        let editing = self.form.as_ref().and_then(|f| f.id.clone());
        let mut editing_rect = None;
        let mut select_all = false;
        let mut bulk: Option<Bulk> = None;
        let mut toggle: Option<String> = None;
        let list_area = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
            .show(ui, |ui| {
                let selecting = !self.chosen.is_empty();
                if !selecting {
                let mut sort = self.settings.sort;
                let search = ui
                    .horizontal(|ui| {
                        let search = ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text("Search accounts…")
                                .desired_width((ui.available_width() - 160.0).max(120.0))
                                .margin(Margin::symmetric(12, 8)),
                        );
                        ui.add_space(4.0);
                        ui.spacing_mut().interact_size.y = search.rect.height();
                        egui::ComboBox::from_id_salt("sort")
                            .selected_text(RichText::new(format!("Sort: {}", sort.label())).color(TEXT))
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                for by in store::SortBy::ALL {
                                    ui.selectable_value(&mut sort, by, by.label());
                                }
                            })
                            .response
                            .on_hover_text("Pinned accounts stay on top, sorted the same way");
                        search
                    })
                    .inner;
                if sort != self.settings.sort {
                    self.settings.sort = sort;
                    self.save_settings();
                }
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    search.request_focus();
                }
                if search.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.search.clear();
                }
                } else {
                    // Select mode: the bulk actions take the search row's place.
                    ui.horizontal(|ui| {
                        ui.set_min_height(36.0);
                        let n = self.chosen.len();
                        ui.label(RichText::new(format!("{n} selected")).color(TEXT).strong().size(14.5));
                        ui.add_space(6.0);
                        if ui.link("Select all").clicked() {
                            select_all = true;
                        }
                        ui.add_space(10.0);
                        let mut region = String::new();
                        egui::ComboBox::from_id_salt("bulk-region")
                            .selected_text(RichText::new("Set region").color(TEXT))
                            .width(110.0)
                            .show_ui(ui, |ui| {
                                for r in REGIONS {
                                    ui.selectable_value(&mut region, r.to_string(), *r);
                                }
                            });
                        if !region.is_empty() {
                            bulk = Some(Bulk::Region(region));
                        }
                        let all_pinned = self.chosen.iter().all(|id| self.vault.get(id).is_some_and(|a| a.pinned));
                        if ui.add(secondary_button(if all_pinned { "Unpin" } else { "Pin" })).clicked() {
                            bulk = Some(Bulk::Pin(!all_pinned));
                        }
                        let del = egui::Button::new(RichText::new("Delete").color(Color32::WHITE))
                            .fill(DANGER)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(90.0, 32.0));
                        if ui.add(del).on_hover_text("Can be undone for a few seconds").clicked() {
                            bulk = Some(Bulk::Delete);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(secondary_button("Done")).on_hover_text("Leave select mode (Esc)").clicked() {
                                self.chosen.clear();
                            }
                        });
                    });
                }
                ui.add_space(14.0);

                if self.vault.live_count() == 0 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No accounts yet").size(18.0).color(TEXT));
                        ui.add_space(4.0);
                        ui.label(RichText::new("Add one to get started.").color(MUTED));
                    });
                    return;
                }

                let q = self.search.trim().to_lowercase();
                let mut accounts: Vec<&VaultAccount> = self.vault.live().filter(|a| matches_search(a, &q)).collect();
                // The pinned group is split off below, keeping this order.
                sort_accounts(&mut accounts, self.settings.sort);
                if select_all {
                    self.chosen = accounts.iter().map(|a| a.id.clone()).collect();
                }

                if accounts.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("No matching accounts").color(MUTED)));
                    return;
                }
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let (pinned, rest): (Vec<_>, Vec<_>) = accounts.into_iter().partition(|a| a.pinned);
                    for (title, list) in [("PINNED", pinned), ("ACCOUNTS", rest)] {
                        if list.is_empty() {
                            continue;
                        }
                        section_label(ui, title, list.len());
                        // Each account is its own raised card, like the panels on DPM.
                        ui.scope(|ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 6.0;
                                for acc in list {
                                    let expanded = self.settings.expanded.contains(&acc.id);
                                    let selected = editing.as_deref() == Some(acc.id.as_str());
                                    let card = ui.scope(|ui| {
                                        account_card(
                                            ui,
                                            acc,
                                            busy,
                                            self.settings.launch_league,
                                            self.settings.show_mmr,
                                            self.settings.show_champions,
                                            &self.settings.links,
                                            expanded,
                                            selected,
                                            self.settings.click_to_expand,
                                            &mut self.icons,
                                        )
                                    });
                                    let mut a = card.inner;
                                    let rect = card.response.rect;
                                    if selected {
                                        editing_rect = Some(rect.intersect(ui.clip_rect()));
                                    }
                                    if selecting {
                                        // The whole card toggles it; its own buttons are covered.
                                        a = CardAction::None;
                                        let hit = ui
                                            .interact(rect, ui.make_persistent_id(("pick", &acc.id)), egui::Sense::click())
                                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                                        if hit.clicked() {
                                            toggle = Some(acc.id.clone());
                                        }
                                        let checked = self.chosen.contains(&acc.id);
                                        let painter = ui.painter_at(rect);
                                        if checked {
                                            painter.rect_stroke(
                                                rect.shrink(0.5),
                                                CornerRadius::same(10),
                                                Stroke::new(1.5, ACCENT),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        let c = rect.right_top() + Vec2::new(-18.0, 18.0);
                                        if checked {
                                            painter.circle_filled(c, 9.0, ACCENT);
                                            paint_glyph(&painter, c, 5.0, Glyph::Check, ON_ACCENT);
                                        } else {
                                            painter.circle(c, 9.0, CARD, Stroke::new(1.5, MUTED));
                                        }
                                    } else if ui.input(ctrl_clicked)
                                        && ui.rect_contains_pointer(rect)
                                    {
                                        // Ctrl+click starts select mode with this account.
                                        a = CardAction::None;
                                        toggle = Some(acc.id.clone());
                                    }
                                    if !matches!(a, CardAction::None) {
                                        card_action = Some((acc.id.clone(), a));
                                    }
                                }
                            });
                        ui.add_space(16.0);
                    }
                });
            });

        match card_action {
            Some((id, CardAction::Login)) => self.start_login(&ctx, &id, false),
            Some((id, CardAction::Edit)) => {
                if let Some(a) = self.vault.get(&id) {
                    self.form = Some(Form {
                        id: Some(a.id.clone()),
                        username: a.username.clone(),
                        region: a.region.clone(),
                        riot_id: a.riot_id.clone(),
                        note: a.note.clone(),
                        ..Default::default()
                    });
                    self.form_open = true;
                }
            }
            Some((id, CardAction::Delete)) => self.delete(&[id]),
            Some((id, CardAction::Select)) => self.chosen.push(id),
            Some((id, CardAction::Pin)) => self.toggle_pin(&id),
            Some((id, CardAction::Copy(what))) => self.copy(&id, what),
            Some((id, CardAction::Toggle)) => {
                let open = &mut self.settings.expanded;
                match open.iter().position(|e| *e == id) {
                    Some(i) => {
                        open.remove(i);
                    }
                    None => open.push(id),
                }
                self.save_settings();
            }
            Some((_, CardAction::None)) | None => {}
        }

        if let Some(id) = toggle {
            match self.chosen.iter().position(|c| *c == id) {
                Some(i) => {
                    self.chosen.remove(i);
                }
                None => self.chosen.push(id),
            }
        }
        if !self.chosen.is_empty() && !self.form_open && esc_pressed(&ctx) {
            self.chosen.clear();
        }
        if let Some(a) = bulk {
            self.bulk(a);
        }
        self.undo_toast(&ctx, list_area.response.rect);

        self.form_drawer(&ctx, list_area.response.rect, editing_rect);
        self.dialogs(&ctx);
    }
}

impl App {
    /// The small popups, shown over whichever page is open.
    fn dialogs(&mut self, ctx: &egui::Context) {
        self.update_window(ctx);
        self.switch_window(ctx);
        self.reunlock_window(ctx);
    }
}

enum CardAction {
    None,
    Login,
    Edit,
    Delete,
    /// Start select mode with this card ticked.
    Select,
    Pin,
    Copy(CopyWhat),
    /// Fold the card's details out or in.
    Toggle,
}

#[derive(Clone, Copy)]
enum CopyWhat {
    Username,
    Password,
    RiotId,
}

/// Best first for rank and MMR (accounts without one last), A–Z for names;
/// ties go to the most recently played.
fn sort_accounts(accounts: &mut [&VaultAccount], by: store::SortBy) {
    use std::cmp::Reverse;
    use store::SortBy;
    let recent = |a: &VaultAccount| Reverse(a.last_used.unwrap_or(0));
    fn stats(a: &VaultAccount) -> Option<&RankStats> { a.stats.as_ref() }
    match by {
        SortBy::LastUsed => accounts.sort_by_key(|a| recent(a)),
        SortBy::Rank => accounts.sort_by_key(|a| {
            let solo = stats(a).and_then(|s| s.solo.as_ref()).map(rank::score);
            let flex = stats(a).and_then(|s| s.flex.as_ref()).map(rank::score);
            (Reverse(solo), Reverse(flex), recent(a))
        }),
        SortBy::Mmr => accounts.sort_by_key(|a| (Reverse(stats(a).and_then(mmr_of).map(|m| m.score)), recent(a))),
        SortBy::Name => accounts.sort_by_cached_key(|a| {
            let name = rank::split_riot_id(&a.riot_id).map_or(a.display_name(), |(n, _)| n);
            (name.to_lowercase(), recent(a))
        }),
    }
}

fn matches_search(a: &VaultAccount, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let rank = a.stats.as_ref().map(|s| rank_line(s)).unwrap_or_default();
    [&a.label, &a.username, &a.region, &a.note, &a.riot_id, &rank].iter().any(|f| f.to_lowercase().contains(q))
}

/// "Gold II · 54 LP" (solo queue, else flex).
fn rank_line(s: &RankStats) -> String {
    match (&s.solo, &s.flex) {
        (Some(r), _) => rank::describe(r),
        (None, Some(r)) => format!("{} (Flex)", rank::describe(r)),
        (None, None) => "Unranked".into(),
    }
}

/// "10W 8L · 56% WR"
fn win_loss(r: &vault::Rank) -> String {
    let games = r.wins + r.losses;
    if games == 0 {
        return "0W 0L".into();
    }
    let wr = (r.wins * 100 + games / 2) / games;
    format!("{}W {}L · {wr}% WR", r.wins, r.losses)
}

/// "Emerald III", "Master", "Gold I (Flex)", "Unranked"
fn rank_title(s: &RankStats) -> String {
    let title = |r: &vault::Rank| {
        let t = rank::tier_name(&r.tier);
        if r.division.is_empty() { t } else { format!("{t} {}", r.division) }
    };
    match (&s.solo, &s.flex) {
        (Some(r), _) => title(r),
        (None, Some(r)) => format!("{} (Flex)", title(r)),
        (None, None) => "Unranked".into(),
    }
}

/// The MMR estimate worth showing: from a Solo/Duo game (older versions also
/// stored Flex ones) with at least 3 ranked players.
fn mmr_of(s: &RankStats) -> Option<&vault::MmrEstimate> {
    s.mmr.as_ref().filter(|m| m.players >= 3 && m.queue == 420)
}

/// The account's own Solo/Duo rank, which the estimate is compared with.
fn own_rank<'a>(s: &'a RankStats, _: &vault::MmrEstimate) -> Option<&'a vault::Rank> {
    s.solo.as_ref()
}
/// Some(true) when the lobby was a division (100 LP) or more above the account's rank, Some(false) when
/// that far below, None when about equal (or the account has no Solo/Duo rank).
/// Some(true) when the lobby was clearly above the account's rank, Some(false) when below.
fn mmr_trend(s: &RankStats, m: &vault::MmrEstimate) -> Option<bool> {
    match own_rank(s, m).map(|r| m.score - rank::score(r)) {
        Some(d) if d >= 100 => Some(true),
        Some(d) if d <= -100 => Some(false),
        _ => None,
    }
}

/// Header size of the logo, in points (height).
const LOGO: f32 = 38.0;

/// Header logo (assets/logo.png, recolored to the accent), a hairline, then
/// "WARDED" in spaced capitals over "ACCOUNT VAULT", spread to end where the
/// name ends.
fn brand(ui: &mut egui::Ui) {
    use egui::epaint::Mesh;
    use egui::{Shape, pos2, vec2};
    let tex = logo_texture(ui.ctx());
    let size = tex.resolution_vec2() * (LOGO / tex.resolution_vec2().y);
    ui.add(egui::Image::new((tex.id(), size)));

    let gap = 11.0 - ui.spacing().item_spacing.x;
    ui.add_space(gap);
    let (line, _) = ui.allocate_exact_size(vec2(1.0, 30.0), egui::Sense::hover());
    let mut m = Mesh::default();
    let mid = Color32::from_rgb(58, 61, 88);
    for (y, c) in [(line.top(), Color32::TRANSPARENT), (line.center().y, mid), (line.bottom(), Color32::TRANSPARENT)] {
        m.colored_vertex(pos2(line.left(), y), c);
        m.colored_vertex(pos2(line.right(), y), c);
    }
    for i in [0, 2] {
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i + 1, i + 3, i + 2);
    }
    ui.painter().add(Shape::mesh(m));
    ui.add_space(gap);

    let painter = ui.painter();
    let name = painter.layout_job(gradient_text("WARDED", 15.0, 5.0));
    let tag_font = FontId::new(8.5, bold_family());
    let tag_h = painter.layout_no_wrap("A".into(), tag_font.clone(), MUTED).size().y;
    const SPACE: f32 = 3.0;
    let (rect, _) = ui.allocate_exact_size(vec2(name.size().x, name.size().y + SPACE + tag_h), egui::Sense::hover());
    let tag_top = rect.top() + name.size().y + SPACE;
    let painter = ui.painter();
    painter.galley(rect.min, name, TEXT);
    spread_text(painter, pos2(rect.left(), tag_top), rect.width(), "ACCOUNT VAULT", tag_font, MUTED);
}

/// `text` on one line from `left`, its letters spaced evenly so it is exactly
/// `width` wide.
fn spread_text(painter: &egui::Painter, left: egui::Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let glyphs: Vec<_> = text.chars().map(|c| painter.layout_no_wrap(c.to_string(), font.clone(), color)).collect();
    let used: f32 = glyphs.iter().map(|g| g.size().x).sum();
    let gap = (width - used) / (glyphs.len().max(2) - 1) as f32;
    let mut x = left.x;
    for g in glyphs {
        let w = g.size().x;
        painter.galley(egui::pos2(x, left.y), g, color);
        x += w + gap;
    }
}

/// The logo as a texture, made once and kept in egui's memory.
fn logo_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("brand-logo");
    ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let opts = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let tex = ctx.load_texture("brand-logo", logo_image(), opts);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    })
}

/// `word` in the brand font, its letters fading from pale lavender into the
/// accent, like the ward's glow, with `spacing` points between letters.
fn gradient_text(word: &str, size: f32, spacing: f32) -> egui::text::LayoutJob {
    const FROM: [f32; 3] = [240.0, 238.0, 255.0];
    const TO: [f32; 3] = [118.0, 108.0, 250.0];
    let n = word.chars().count().max(2) as f32 - 1.0;
    let mut job = egui::text::LayoutJob::default();
    for (i, ch) in word.chars().enumerate() {
        let t = i as f32 / n;
        let c = |k: usize| (FROM[k] + (TO[k] - FROM[k]) * t).round() as u8;
        let format = egui::TextFormat {
            font_id: FontId::new(size, bold_family()),
            color: Color32::from_rgb(c(0), c(1), c(2)),
            ..Default::default()
        };
        // One section per letter, so the spacing goes in as leading space:
        // egui adds `extra_letter_spacing` only inside a section.
        job.append(&ch.to_string(), if i == 0 { 0.0 } else { spacing }, format);
    }
    job
}

/// The lock screen's centered logo: a larger icon on a soft accent glow, then
/// "WARDED" in spaced capitals and the tagline.
fn lock_brand(ui: &mut egui::Ui) {
    use egui::epaint::Mesh;
    use egui::{Shape, pos2, vec2};
    const ICON: f32 = 76.0;
    const GLOW: f32 = 62.0;
    ui.vertical_centered(|ui| {
        let tex = logo_texture(ui.ctx());
        let size = tex.resolution_vec2() * (ICON / tex.resolution_vec2().y);
        let (rect, _) = ui.allocate_exact_size(vec2(GLOW * 2.0, ICON + 8.0), egui::Sense::hover());
        let icon = egui::Rect::from_center_size(pos2(rect.center().x, rect.top() + 4.0 + ICON / 2.0), size);
        // The glow centers on the disc, which is the top of the logo above its pointer.
        let center = pos2(icon.center().x, icon.top() + size.x / 2.0);
        let mut m = Mesh::default();
        m.colored_vertex(center, Color32::from_rgba_unmultiplied(139, 140, 248, 70));
        const STEPS: u32 = 48;
        for i in 0..STEPS {
            let a = i as f32 / STEPS as f32 * std::f32::consts::TAU;
            m.colored_vertex(center + GLOW * vec2(a.cos(), a.sin()), Color32::TRANSPARENT);
            m.add_triangle(0, 1 + i, 1 + (i + 1) % STEPS);
        }
        let painter = ui.painter();
        painter.add(Shape::mesh(m));
        egui::Image::new((tex.id(), size)).paint_at(ui, icon);

        ui.add_space(6.0);
        ui.add(egui::Label::new(gradient_text("WARDED", 20.0, 7.0)).selectable(false));
        ui.add_space(2.0);
        let mut tag = egui::text::LayoutJob::default();
        tag.append(
            "ACCOUNT VAULT",
            0.0,
            egui::TextFormat { font_id: FontId::proportional(11.0), color: MUTED, extra_letter_spacing: 3.6, ..Default::default() },
        );
        ui.add(egui::Label::new(tag).selectable(false));
    });
}

fn logo_image() -> egui::ColorImage {
    let img = logo_rgba();
    egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

/// assets/logo.png cropped to its visible part, with its red turned into a
/// bright violet and its translucent dark-red disc into deep indigo. Alpha and
/// shading stay as drawn. Also the source of the app icon (`write_app_icon`).
fn logo_rgba() -> image::RgbaImage {
    let mut img = image::load_from_memory(include_bytes!("../assets/logo.png")).expect("logo.png").to_rgba8();
    let (w, h) = img.dimensions();
    let seen = |x: u32, y: u32| img.get_pixel(x, y)[3] > 8;
    let cols: Vec<u32> = (0..w).filter(|&x| (0..h).any(|y| seen(x, y))).collect();
    let rows: Vec<u32> = (0..h).filter(|&y| (0..w).any(|x| seen(x, y))).collect();
    let (x0, x1, y0, y1) = (cols[0], *cols.last().unwrap(), rows[0], *rows.last().unwrap());
    img = image::imageops::crop_imm(&img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();

    let (red, fill) = ([255.0, 33.0], [78.0, 43.0]); // R, G of the source colors
    let (to_red, to_fill) = ([164.0, 165.0, 255.0], [34.0, 34.0, 66.0]);
    for p in img.pixels_mut() {
        let [r, g, b, _] = p.0.map(f32::from);
        // How far from the disc's fill toward the red, and how much darker or
        // lighter than that mix this pixel is (shadow, highlight).
        let t = (((r - g) - (fill[0] - fill[1])) / ((red[0] - red[1]) - (fill[0] - fill[1]))).clamp(0.0, 1.0);
        let expect = fill[0] + (red[0] - fill[0]) * t;
        let shade = (r.max(g).max(b) / expect).clamp(0.0, 1.3);
        for i in 0..3 {
            p.0[i] = ((to_fill[i] + (to_red[i] - to_fill[i]) * t) * shade).min(255.0) as u8;
        }
    }
    img
}

/// The logo's disc without its pointer, for icons: square, and readable down to
/// 16 px where the pointer would only shrink the disc.
fn logo_disc() -> image::RgbaImage {
    let logo = logo_rgba();
    image::imageops::crop_imm(&logo, 0, 0, logo.width(), logo.width().min(logo.height())).to_image()
}

/// The tray icon, resampled to exactly `px` pixels so Windows doesn't scale it.
fn tray_icon_rgba(px: u32) -> image::RgbaImage {
    image::imageops::resize(&logo_disc(), px, px, image::imageops::FilterType::Lanczos3)
}

/// Small filled triangle: green pointing up, or red pointing down.
fn trend_arrow(ui: &mut egui::Ui, up: bool) -> egui::Response {
    use egui::{Shape, pos2};
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(9.0, 12.0), egui::Sense::hover());
    let (c, w, h) = (rect.center(), 4.0, 3.5);
    let (pts, col) = if up {
        (vec![pos2(c.x, c.y - h), pos2(c.x + w, c.y + h), pos2(c.x - w, c.y + h)], Color32::from_rgb(110, 200, 130))
    } else {
        (vec![pos2(c.x - w, c.y - h), pos2(c.x + w, c.y - h), pos2(c.x, c.y + h)], Color32::from_rgb(230, 110, 110))
    };
    ui.painter().add(Shape::convex_polygon(pts, col, Stroke::NONE));
    resp
}

fn mmr_tooltip(s: &RankStats, m: &vault::MmrEstimate) -> String {
    let queue = "Solo/Duo";
    let used: Vec<_> = m.games.iter().filter(|g| g.players >= 3).collect();
    let games = match used.len() {
        // Saved by an older version: from the newest game alone.
        0 | 1 => format!("your last {queue} game ({}, {})", if m.win { "won" } else { "lost" }, ago(m.played_at)),
        n => {
            let wins = used.iter().filter(|g| g.win).count();
            format!("your last {n} {queue} games ({wins}W {}L, newest {})", n - wins, ago(m.played_at))
        }
    };
    let mut t = format!(
        "Estimated MMR: {}\nAverage rank of the {} ranked players in {games}.",
        rank::describe(&rank::rank_of_score(m.score)),
        m.players,
    );
    if let Some(r) = own_rank(s, m) {
        let d = m.score - rank::score(r);
        t.push_str(&match d {
            -99..=99 => format!("\nAbout your {queue} rank (within a division)."),
            _ if d > 0 => format!("\nAbout {d} LP above your {queue} rank."),
            _ => format!("\nAbout {} LP below your {queue} rank.", -d),
        });
    }
    t.push_str("\nRiot doesn't publish MMR: this is a guess from the players' current ranks, similar to MMR sites.");
    t
}

/// "about 12 days banked", "can't decay below Diamond", … (Solo/Duo only).
fn decay_text(s: &RankStats) -> Option<String> {
    let solo = s.solo.as_ref()?;
    Some(match rank::decay_days_left(s, store::now()) {
        Some(0) => "decaying now".to_string(),
        Some(left) => format!("about {left} days banked"),
        None if rank::decay_rules(&solo.tier).is_none() => "can't decay below Diamond".to_string(),
        None => "unknown until the next login with League".to_string(),
    })
}

/// LP over time like DPM's chart: dashed lines at the tier borders marked with
/// the tier's crest, a line colored by tier and a fading fill below it.
fn lp_chart(ui: &mut egui::Ui, h: &[vault::LpPoint], now: u64, width: f32, icons: &mut icons::Icons) {
    use egui::epaint::{Mesh, PathStroke};
    use egui::{Rect, Shape, pos2, vec2};
    const APEX: i32 = 2800; // Master 0 LP
    let ctx = ui.ctx().clone();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 130.0), egui::Sense::hover());
    let plot = Rect::from_min_max(rect.min + vec2(28.0, 9.0), rect.max - vec2(4.0, 9.0));
    let min = h.iter().map(|p| p.score).min().unwrap_or(0);
    let max = h.iter().map(|p| p.score).max().unwrap_or(0);
    // Whole tiers below Master, so tier borders frame the line; 100 LP steps above.
    let lo = if min >= APEX { APEX } else { min / 400 * 400 };
    let hi = if max >= APEX { APEX + ((max - APEX) / 100 + 1) * 100 } else { (max / 400 + 1) * 400 };
    let (t0, t1) = (h[0].at, now.max(h[h.len() - 1].at + 1));
    let x = |t: u64| plot.left() + plot.width() * (t - t0) as f32 / (t1 - t0) as f32;
    let y = |s: i32| plot.bottom() - plot.height() * (s - lo) as f32 / (hi - lo) as f32;
    // Color of the tier at a height in the plot.
    let color_at = move |py: f32| {
        let s = lo as f32 + (plot.bottom() - py) / plot.height() * (hi - lo) as f32;
        color_of_tier(&rank::rank_of_score(s.round() as i32).tier)
    };
    let painter = ui.painter().clone();
    let mut b = lo;
    while b <= hi.min(APEX) {
        let yy = y(b);
        painter.extend(Shape::dashed_line(&[pos2(plot.left(), yy), pos2(plot.right(), yy)], Stroke::new(1.0, MUTED.gamma_multiply(0.3)), 5.0, 5.0));
        if let Some(tex) = icons.get(&ctx, icons::crest(&rank::rank_of_score(b).tier)) {
            let r = Rect::from_center_size(pos2(rect.left() + 12.0, yy), Vec2::splat(20.0));
            painter.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        b += 400;
    }
    let mut pts: Vec<_> = h.iter().map(|p| pos2(x(p.at), y(p.score))).collect();
    pts.push(pos2(plot.right(), y(h[h.len() - 1].score)));
    // Fill: the line's color at the top fading out toward the bottom.
    let mut mesh = Mesh::default();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(a, color_at(a.y).gamma_multiply(0.22));
        mesh.colored_vertex(b, color_at(b.y).gamma_multiply(0.22));
        mesh.colored_vertex(pos2(b.x, plot.bottom()), Color32::TRANSPARENT);
        mesh.colored_vertex(pos2(a.x, plot.bottom()), Color32::TRANSPARENT);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(pts, PathStroke::new_uv(2.0, move |_, p| color_at(p.y))));
}

/// One dot per recent Solo/Duo game, oldest left: green win, red loss, gray remake.
fn form_dots(ui: &mut egui::Ui, form: &[vault::FormGame]) -> egui::Response {
    let (r, gap) = (3.0, 3.0);
    let size = Vec2::new(form.len() as f32 * (2.0 * r + gap) - gap, 12.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    for (i, g) in form.iter().rev().enumerate() {
        let color = match (g.remake, g.win) {
            (true, _) => MUTED,
            (_, true) => Color32::from_rgb(110, 200, 130),
            _ => Color32::from_rgb(230, 110, 110),
        };
        let center = egui::pos2(rect.left() + r + i as f32 * (2.0 * r + gap), rect.center().y);
        ui.painter().circle_filled(center, r, color);
    }
    resp
}

/// A "·" separator drawn as a dot on the same line as [`form_dots`]: the font's
/// own middle dot sits lower, at the middle of the lowercase letters.
fn sep_dot(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(4.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 1.2, MUTED);
}

/// The card shows the decay warning from this many days left.
const DECAY_WARN_DAYS: u32 = 7;

fn decay_tooltip(s: &RankStats, left: u32) -> String {
    let (per_game, cap) = s.solo.as_ref().and_then(|r| rank::decay_rules(&r.tier)).unwrap_or((0, 0));
    let read = s.decay.as_ref().map(|d| ago(d.read_at)).unwrap_or_default();
    let head = if left == 0 {
        "Solo/Duo LP is decaying: play a ranked Solo/Duo game to stop it.".to_string()
    } else {
        format!("About {left} day{} left before Solo/Duo LP starts to decay.", if left == 1 { "" } else { "s" })
    };
    format!(
        "{head}\nEach Solo/Duo game banks {per_game} day{} (at most {cap}).\nRead from the League client {read}; a newer game seen with the Riot API counts too.",
        if per_game == 1 { "" } else { "s" }
    )
}

fn tier_color(s: &RankStats) -> Color32 {
    color_of_tier(s.solo.as_ref().or(s.flex.as_ref()).map(|r| r.tier.as_str()).unwrap_or(""))
}

fn color_of_tier(tier: &str) -> Color32 {
    match tier {
        "IRON" => Color32::from_rgb(150, 140, 135),
        "BRONZE" => Color32::from_rgb(190, 130, 90),
        "SILVER" => Color32::from_rgb(180, 195, 210),
        "GOLD" => GOLD,
        "PLATINUM" => Color32::from_rgb(80, 200, 190),
        "EMERALD" => Color32::from_rgb(70, 200, 120),
        "DIAMOND" => Color32::from_rgb(120, 150, 245),
        "MASTER" => Color32::from_rgb(190, 110, 230),
        "GRANDMASTER" => Color32::from_rgb(230, 90, 90),
        "CHALLENGER" => Color32::from_rgb(240, 210, 120),
        _ => MUTED,
    }
}

fn account_card(
    ui: &mut egui::Ui,
    acc: &VaultAccount,
    busy: bool,
    launch_league: bool,
    show_mmr: bool,
    show_champions: bool,
    links: &links::LinkSettings,
    expanded: bool,
    selected: bool,
    click_to_expand: bool,
    icons: &mut icons::Icons,
) -> CardAction {
    let mut action = CardAction::None;
    let id = ui.make_persistent_id(&acc.id);
    let hovered = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);

    // Click-to-fold: a click area over the card's top part, from last frame's layout. It goes in
    // before the card's own widgets, so those sit on top and keep their clicks (Play, ⋯, links).
    let head_id = id.with("head");
    if click_to_expand {
        if let Some(head) = ui.ctx().data(|d| d.get_temp::<egui::Rect>(head_id)) {
            if ui.interact(head, head_id, egui::Sense::click()).clicked() {
                action = CardAction::Toggle;
            }
        }
    }
    let mut head_bottom = f32::NAN;

    let resp = egui::Frame::new()
        .fill(if hovered { CARD_HOVER } else { CARD })
        .stroke(if selected {
            Stroke::new(1.5, ACCENT)
        } else {
            Stroke::new(1.0, if expanded { ACCENT.gamma_multiply(0.35) } else { BORDER })
        })
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            head_bottom = ui.horizontal(|ui| {
                if click_to_expand {
                    // Selectable text would take the click for selecting instead.
                    ui.style_mut().interaction.selectable_labels = false;
                }
                // Avatar: equipped summoner icon (letter while loading/unknown), level below.
                let name = acc.display_name();
                let ctx = ui.ctx().clone();
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                let profile = acc.stats.as_ref().map(|s| s.profile_icon).filter(|&i| i > 0);
                match profile.and_then(|i| icons.get(&ctx, icons::Icon::Profile(i)).cloned()) {
                    Some(tex) => {
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex))
                            .corner_radius(22)
                            .paint_at(ui, rect);
                    }
                    None => {
                        ui.painter().circle_filled(rect.center(), 22.0, avatar_color(name));
                        let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, FontId::proportional(18.0), Color32::WHITE);
                    }
                }
                if let Some(level) = acc.stats.as_ref().map(|s| s.level).filter(|&l| l > 0) {
                    let galley = ui.painter().layout_no_wrap(level.to_string(), FontId::proportional(9.5), TEXT);
                    let pill = egui::Rect::from_center_size(
                        egui::pos2(rect.center().x, rect.bottom() - 1.0),
                        galley.size() + Vec2::new(10.0, 2.0),
                    );
                    ui.painter().rect(pill, CornerRadius::same(7), BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                    ui.painter().galley(pill.center() - galley.size() / 2.0, galley, TEXT);
                }
                ui.add_space(8.0);

                // Stats-site links for this account, in settings order. The text
                // column leaves room for them so they line up on every row.
                let sites: Vec<_> = rank::split_riot_id(&acc.riot_id)
                    .map(|(n, t)| links.enabled().filter_map(|s| Some((s, s.profile_url(&acc.region, n, t)?))).collect())
                    .unwrap_or_default();
                let links_w = if sites.is_empty() { 0.0 } else { 6.0 + 32.0 * sites.len() as f32 };
                let champs: Vec<&vault::ChampMastery> = acc
                    .stats
                    .as_ref()
                    .filter(|_| show_champions)
                    .map_or(&[][..], |s| &s.mastery)
                    .iter()
                    .filter(|c| rank::is_champion(c.champion))
                    .take(3)
                    .collect();
                // Champions go only where the name and rank line keep 260 px.
                let champs_w = if champs.is_empty() { 0.0 } else { 10.0 + CHAMP_CHIP * champs.len() as f32 };
                let base_w = ui.available_width() - 34.0 - 34.0 - 88.0 - links_w - 8.0;
                let champs = if base_w - champs_w >= 260.0 { champs } else { Vec::new() };
                let text_w = (base_w - if champs.is_empty() { 0.0 } else { champs_w }).max(90.0);

                ui.vertical(|ui| {
                    ui.set_max_width(text_w);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let riot = (!acc.riot_id.is_empty()).then(|| rank::split_riot_id(&acc.riot_id)).flatten();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(egui::Label::new(RichText::new(riot.map_or(name, |(n, _)| n)).size(15.0).color(TEXT).bold()).truncate());
                        if let Some((_, tag)) = riot {
                            ui.label(RichText::new(format!("#{tag}")).color(MUTED).size(13.0));
                        }
                        // Pin: always visible when pinned, otherwise on hover.
                        if acc.pinned || hovered {
                            let tip = if acc.pinned { "Unpin" } else { "Pin to top" };
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                            let color = if acc.pinned { ACCENT } else if resp.hovered() { TEXT } else { MUTED };
                            paint_glyph(ui.painter(), r.center(), 6.5, Glyph::Star(acc.pinned), color);
                            if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                action = CardAction::Pin;
                            }
                        }
                    });

                    // "EUW · [crest] Emerald III 54 LP ●●●●● · MMR [crest] II · Decay in 2d"
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if !acc.region.is_empty() {
                            ui.label(RichText::new(&acc.region).color(MUTED).size(12.0));
                        }
                        if let Some(s) = &acc.stats {
                            if !acc.region.is_empty() {
                                sep_dot(ui);
                            }
                            let shown = s.solo.as_ref().or(s.flex.as_ref());
                            let tier = shown.map(|r| r.tier.as_str()).unwrap_or("");
                            if let Some(tex) = icons.get(&ctx, icons::crest(tier)).cloned() {
                                ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex)).fit_to_exact_size(Vec2::splat(16.0)));
                            }
                            ui.label(RichText::new(rank_title(s)).color(tier_color(s)).size(12.0).bold());
                            if let Some(r) = shown {
                                ui.label(RichText::new(format!("{} LP", r.lp)).color(MUTED).size(12.0));
                            }
                            if !s.form.is_empty() {
                                ui.add_space(2.0);
                                form_dots(ui, &s.form);
                            }
                            // "· MMR [crest] III": the estimated rank without LP, like the open card; hover for the rest.
                            if let Some(m) = mmr_of(s).filter(|_| show_mmr) {
                                sep_dot(ui);
                                let r = rank::rank_of_score(m.score);
                                let label = ui.label(RichText::new("MMR").color(MUTED).size(11.0));
                                crest_image(ui, icons, &r.tier, 16.0);
                                let text = if r.division.is_empty() { rank::tier_name(&r.tier) } else { r.division.clone() };
                                let mark = ui.label(RichText::new(text).color(color_of_tier(&r.tier)).size(12.0).bold());
                                label.union(mark).on_hover_text(mmr_tooltip(s, m));
                            }
                            if let Some(left) = rank::decay_days_left(s, store::now()).filter(|d| *d <= DECAY_WARN_DAYS) {
                                let (text, color) = match left {
                                    0 => ("Decaying".to_string(), Color32::from_rgb(230, 110, 110)),
                                    1..=3 => (format!("Decay in {left}d"), Color32::from_rgb(230, 110, 110)),
                                    _ => (format!("Decay in {left}d"), Color32::from_rgb(230, 175, 80)),
                                };
                                sep_dot(ui);
                                ui.label(RichText::new(text).color(color).size(12.0).bold());
                            }
                        }
                    });

                    let mut sub = acc.username.clone();
                    if !acc.note.is_empty() {
                        sub.push_str("  ·  ");
                        sub.push_str(&acc.note);
                    }
                    if let Some(t) = acc.last_used {
                        sub.push_str(&format!("  ·  {}", ago(t)));
                    }
                    ui.add(egui::Label::new(RichText::new(sub).color(MUTED.gamma_multiply(0.8)).size(11.0)).truncate());
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let tip = if expanded { "Hide details" } else { "Show details: LP chart, recent games, Solo and Flex" };
                    if glyph_button(ui, Glyph::Chevron(expanded), tip).clicked() {
                        action = CardAction::Toggle;
                    }
                    let (menu, _) = egui::containers::menu::MenuButton::from_button(glyph_button_base()).ui(ui, |ui| {
                        ui.set_min_width(160.0);
                        if ui.button("Edit…").clicked() {
                            action = CardAction::Edit;
                        }
                        if ui.button("Select").on_hover_text("Tick several accounts to change or delete them together (or Ctrl+click a card)").clicked() {
                            action = CardAction::Select;
                        }
                        ui.separator();
                        if ui.button("Copy username").clicked() {
                            action = CardAction::Copy(CopyWhat::Username);
                        }
                        if ui.button("Copy password").on_hover_text("Cleared from the clipboard after 30 s").clicked() {
                            action = CardAction::Copy(CopyWhat::Password);
                        }
                        if !acc.riot_id.is_empty() && ui.button("Copy Riot ID").clicked() {
                            action = CardAction::Copy(CopyWhat::RiotId);
                        }
                        ui.separator();
                        if ui.button(RichText::new("Delete").color(DANGER)).on_hover_text("Can be undone for a few seconds").clicked() {
                            action = CardAction::Delete;
                        }
                    });
                    paint_glyph_button(ui, &menu, Glyph::Dots);
                    menu.on_hover_text("More");
                    let (label, tip) = if launch_league {
                        ("Play", "Log in and start League")
                    } else {
                        ("Login", "Log in to the Riot Client")
                    };
                    if tinted_button(ui, Glyph::Play, label, !busy, hovered).on_hover_text(tip).clicked() {
                        action = CardAction::Login;
                    }

                    // Stats-site buttons, left of Play, in settings order.
                    // In a very narrow window, only as many as fit; the rest drop off the end.
                    let fit = ((ui.available_width() - 2.0) / 32.0).max(0.0) as usize;
                    if !sites.is_empty() && fit > 0 {
                        ui.add_space(6.0);
                    }
                    for (site, url) in sites.into_iter().take(fit).rev() {
                        if site_button(ui, icons, site).on_hover_text(format!("Open on {}", site.name())).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }

                    // Top champions by mastery, highest on the left.
                    if !champs.is_empty() {
                        ui.add_space(10.0);
                        for c in champs.iter().rev() {
                            champ_chip(ui, icons, c);
                        }
                    }
                });
            })
            .response
            .rect
            .bottom();
            if expanded {
                account_details(ui, acc, show_mmr, icons);
            }
        })
        .response;

    // Hover only — no click sense on the row, so it can't swallow button clicks.
    let now_hovered = ui.rect_contains_pointer(resp.rect);
    ui.ctx().data_mut(|d| d.insert_temp(id, now_hovered));
    if click_to_expand {
        // Only the top part folds: clicks in the open details (chart, games) do nothing.
        let bottom = if expanded { head_bottom + 6.0 } else { resp.rect.bottom() };
        let head = egui::Rect::from_min_max(resp.rect.min, egui::pos2(resp.rect.right(), bottom));
        ui.ctx().data_mut(|d| d.insert_temp(head_id, head));
    }
    action
}

/// Width of one champion on a card row, gap included.
const CHAMP_CHIP: f32 = 32.0;

/// A champion's square icon with its mastery level in a pill below; hover for points.
fn champ_chip(ui: &mut egui::Ui, icons: &mut icons::Icons, c: &vault::ChampMastery) {
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(CHAMP_CHIP - 4.0, 34.0), egui::Sense::hover());
    let rect = egui::Rect::from_center_size(slot.center() - Vec2::new(0.0, 3.0), Vec2::splat(26.0));
    let ctx = ui.ctx().clone();
    match icons.get(&ctx, icons::Icon::Champion(c.champion)).cloned() {
        Some(tex) => {
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex)).corner_radius(6).paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, CornerRadius::same(6), BORDER);
        }
    }
    let ring = if resp.hovered() { ACCENT } else { BORDER };
    ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, ring), egui::StrokeKind::Outside);
    if c.level > 0 {
        let galley = ui.painter().layout_no_wrap(c.level.to_string(), FontId::proportional(8.5), TEXT);
        let pill = egui::Rect::from_center_size(egui::pos2(rect.center().x, rect.bottom() + 1.0), galley.size() + Vec2::new(8.0, 1.0));
        ui.painter().rect(pill, CornerRadius::same(6), BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
        ui.painter().galley(pill.center() - galley.size() / 2.0, galley, TEXT);
    }
    let name = icons.champion_name(&ctx, c.champion);
    resp.on_hover_text(format!("{name}\nMastery {} · {} points", c.level, thousands(c.points)));
}

/// 412530 → "412,530".
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The folded-out part of a card: Solo and Flex, the LP chart, recent games, note.
fn account_details(ui: &mut egui::Ui, acc: &VaultAccount, show_mmr: bool, icons: &mut icons::Icons) {
    let now = store::now();
    ui.add_space(8.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, BORDER));
    ui.add_space(10.0);
    match &acc.stats {
        None => {
            ui.label(
                RichText::new("No rank data yet: log in with \"Start League after login\" on, or refresh with a Riot API key.")
                    .color(MUTED)
                    .size(12.0),
            );
        }
        Some(s) => {
            if ui.available_width() >= 600.0 {
                ui.horizontal_top(|ui| {
                    let card = ui.vertical(|ui| {
                        ui.set_width(280.0);
                        ranked_card(ui, s, show_mmr, now, icons);
                    });
                    ui.add_space(12.0);
                    // The games end level with the bottom of the ranked card.
                    let height = card.response.rect.height();
                    ui.vertical(|ui| games_list(ui, &s.form, icons, Some(height)));
                });
            } else {
                ranked_card(ui, s, show_mmr, now, icons);
                ui.add_space(12.0);
                games_list(ui, &s.form, icons, None);
            }
        }
    }
    ui.add_space(10.0);
    let mut info = format!("Login: {}", acc.username);
    if let Some(t) = acc.last_used {
        info.push_str(&format!("  ·  last login {}", ago(t)));
    }
    ui.label(RichText::new(info).color(MUTED).size(11.5));
    if !acc.note.is_empty() {
        ui.add(egui::Label::new(RichText::new(format!("Note: {}", acc.note)).color(TEXT).size(12.0)).wrap());
    }
}

fn detail_heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(HEADING).size(11.0).bold().extra_letter_spacing(0.5));
}

/// "EMERALD IV - 66 LP", "MASTER - 120 LP"
fn rank_caps(r: &vault::Rank) -> String {
    match r.division.as_str() {
        "" => format!("{} - {} LP", r.tier.to_uppercase(), r.lp),
        d => format!("{} {d} - {} LP", r.tier.to_uppercase(), r.lp),
    }
}

/// "IV - 66 LP" next to a crest; "120 LP" from Master up.
fn division_lp(r: &vault::Rank) -> String {
    match r.division.as_str() {
        "" => format!("{} LP", r.lp),
        d => format!("{d} - {} LP", r.lp),
    }
}

fn crest_image(ui: &mut egui::Ui, icons: &mut icons::Icons, tier: &str, size: f32) {
    let ctx = ui.ctx().clone();
    match icons.get(&ctx, icons::crest(tier)).cloned() {
        Some(tex) => {
            ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex)).fit_to_exact_size(Vec2::splat(size)));
        }
        None => {
            ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
        }
    }
}

/// Solo/Duo laid out like DPM's ranked card: crest and rank, LP gained, the LP
/// chart, peak and MMR; then Flex.
fn ranked_card(ui: &mut egui::Ui, s: &RankStats, show_mmr: bool, now: u64, icons: &mut icons::Icons) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                detail_heading(ui, "RANKED SOLO/DUO");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("Updated {}", ago(s.checked_at))).color(MUTED).size(10.5));
                });
            });

            // Crest left, rank right.
            ui.horizontal(|ui| {
                crest_image(ui, icons, s.solo.as_ref().map_or("", |r| r.tier.as_str()), 52.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(4.0);
                    match &s.solo {
                        Some(r) => {
                            ui.label(RichText::new(rank_caps(r)).color(color_of_tier(&r.tier)).size(17.0).bold());
                            ui.label(RichText::new(win_loss(r)).color(MUTED).size(12.0));
                        }
                        None => {
                            ui.label(RichText::new("UNRANKED").color(MUTED).size(17.0).bold());
                        }
                    }
                    if let Some(decay) = decay_text(s) {
                        let left = rank::decay_days_left(s, now);
                        let color = match left {
                            Some(0..=3) => DANGER,
                            Some(d) if d <= DECAY_WARN_DAYS => Color32::from_rgb(230, 175, 80),
                            _ => MUTED,
                        };
                        let resp = ui.label(RichText::new(format!("Decay: {decay}")).color(color).size(11.0));
                        if let Some(left) = left {
                            resp.on_hover_text(decay_tooltip(s, left));
                        }
                    }
                });
            });

            let h = &s.lp_history;
            if s.solo.is_some() {
                let changes: Vec<(&str, i32)> = [(30, "Last 30d"), (7, "Last 7d")]
                    .iter()
                    .filter_map(|&(days, name)| rank::lp_change(h, now.saturating_sub(days * 86_400)).map(|d| (name, d)))
                    .collect();
                if !changes.is_empty() {
                    ui.horizontal(|ui| {
                        for (name, d) in changes {
                            lp_chip(ui, name, d);
                        }
                    });
                }
                if h.len() >= 2 {
                    lp_chart(ui, h, now, ui.available_width(), icons);
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new("The LP chart starts with the next rank change: each login with League and each Riot API refresh saves it.")
                                .color(MUTED)
                                .size(11.0),
                        )
                        .wrap(),
                    );
                }
            }

            // Peak (highest rank saved here) and the MMR estimate side by side.
            let peak = h.iter().map(|p| p.score).chain(s.solo.as_ref().map(rank::score)).max();
            let mmr = mmr_of(s).filter(|_| show_mmr);
            if peak.is_some() || mmr.is_some() {
                ui.separator();
                ui.columns(2, |cols| {
                    if let Some(p) = peak {
                        let since = h.first().map(|p| ago(p.at)).unwrap_or_else(|| "now".into());
                        rank_stat(&mut cols[0], "PEAK", &rank::rank_of_score(p), None, icons)
                            .on_hover_text(format!("Highest Solo/Duo rank saved here (since {since})."));
                    }
                    if let Some(m) = mmr {
                        let col = &mut cols[if peak.is_some() { 1 } else { 0 }];
                        rank_stat(col, "MMR", &rank::rank_of_score(m.score), mmr_trend(s, m), icons).on_hover_text(mmr_tooltip(s, m));
                    }
                });
            }

            ui.separator();
            ui.horizontal(|ui| {
                detail_heading(ui, "RANKED FLEX");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &s.flex {
                    Some(r) => {
                        ui.label(RichText::new(division_lp(r)).color(color_of_tier(&r.tier)).size(13.0).bold())
                            .on_hover_text(format!("{}\n{}", rank::describe(r), win_loss(r)));
                        crest_image(ui, icons, &r.tier, 20.0);
                    }
                    None => {
                        ui.label(RichText::new("Unranked").color(MUTED).size(12.5));
                    }
                });
            });
        });
}

/// "Last 7d ▲ 45 LP"
fn lp_chip(ui: &mut egui::Ui, name: &str, d: i32) {
    egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(name).color(MUTED).size(11.0));
            if d != 0 {
                trend_arrow(ui, d > 0);
            }
            ui.label(RichText::new(if d == 0 { "±0".to_string() } else { d.abs().to_string() }).color(TEXT).size(13.0).bold());
            ui.label(RichText::new("LP").color(MUTED).size(11.0));
        });
    });
}

/// "PEAK  [crest] IV - 66 LP", with an optional trend arrow.
fn rank_stat(ui: &mut egui::Ui, name: &str, r: &vault::Rank, trend: Option<bool>, icons: &mut icons::Icons) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(RichText::new(name).color(MUTED).size(11.0).bold());
        crest_image(ui, icons, &r.tier, 20.0);
        ui.label(RichText::new(division_lp(r)).color(color_of_tier(&r.tier)).size(12.5).bold());
        if let Some(up) = trend {
            trend_arrow(ui, up);
        }
    })
    .response
}

/// One row per recent Solo/Duo game: champion, result, K/D/A, CS, length, when.
/// With `fit`, the rows grow so a full list ends that far below its top.
fn games_list(ui: &mut egui::Ui, form: &[vault::FormGame], icons: &mut icons::Icons, fit: Option<f32>) {
    const ROW: f32 = 36.0; // 26 content + 2 × 5 margin
    const GAP: f32 = 4.0;
    let ctx = ui.ctx().clone();
    let top = ui.cursor().top();
    detail_heading(ui, "RECENT SOLO/DUO GAMES");
    if form.is_empty() {
        ui.label(
            RichText::new("None seen yet: they come from the League client at login and from Riot API refreshes.").color(MUTED).size(11.5),
        );
        return;
    }
    // Spread the room left under the heading: whole pixels onto each row's
    // margin, the rest into the gaps, so a full list ends exactly at `fit`.
    // A shorter list is sized as if full, so its rows keep the same height and
    // spacing and the room left over stays empty at the bottom.
    let n = form.len().max(vault::FORM_GAMES) as f32;
    let room = fit.map_or(0.0, |h| h - (ui.cursor().top() - top) - (n * ROW + (n - 1.0) * GAP)).max(0.0);
    let pad = ((room / n / 2.0).floor()).min(20.0);
    let gap = if n > 1.0 { GAP + (room - 2.0 * pad * n) / (n - 1.0) } else { GAP };
    // One tinted row per game, blue for a win and red for a loss, like DPM.
    ui.spacing_mut().item_spacing.y = gap;
    for g in form {
        let (result, color, fill) = match (g.remake, g.win) {
            (true, _) => ("Remake", MUTED, PANEL),
            (_, true) => ("Win", ACCENT, WIN_BG),
            _ => ("Loss", DANGER, LOSS_BG),
        };
        egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(8, 5 + pad as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Drop the less important columns when the row is narrow (details beside the ranked card).
            let w = ui.available_width();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                // A colored bar at the left edge marks the result.
                let (bar, _) = ui.allocate_exact_size(Vec2::new(3.0, 26.0), egui::Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(2), color);
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
                match (g.champion > 0).then(|| icons.get(&ctx, icons::Icon::Champion(g.champion)).cloned()).flatten() {
                    Some(tex) => {
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex)).corner_radius(5).paint_at(ui, rect);
                    }
                    None => {
                        ui.painter().rect_filled(rect, CornerRadius::same(5), BORDER);
                    }
                }
                ui.add_sized([50.0, 18.0], egui::Label::new(RichText::new(result).color(color).size(12.0).bold()));
                if g.champion == 0 {
                    // Saved before details were kept: filled in by the next refresh.
                    ui.add_sized([210.0, 18.0], egui::Label::new(RichText::new("—").color(MUTED).size(12.0)));
                } else {
                    let mins = (g.duration as f32 / 60.0).max(1.0);
                    let ratio = if g.deaths == 0 { "Perfect".to_string() } else { format!("{:.1}", (g.kills + g.assists) as f32 / g.deaths as f32) };
                    // K / D / A with the deaths in red, as on DPM.
                    let mut kda = egui::text::LayoutJob::default();
                    let font = FontId::proportional(13.0);
                    let part = |job: &mut egui::text::LayoutJob, t: &str, c: Color32| {
                        job.append(t, 0.0, egui::TextFormat { font_id: font.clone(), color: c, ..Default::default() })
                    };
                    part(&mut kda, &format!("{} / ", g.kills), TEXT);
                    part(&mut kda, &g.deaths.to_string(), DANGER);
                    part(&mut kda, &format!(" / {}", g.assists), TEXT);
                    ui.add_sized([74.0, 18.0], egui::Label::new(kda));
                    if w >= 330.0 {
                        ui.add_sized([62.0, 18.0], egui::Label::new(RichText::new(format!("{ratio} KDA")).color(GOLD).size(12.0).bold()));
                    }
                    if w >= 480.0 {
                        ui.add_sized([110.0, 18.0], egui::Label::new(RichText::new(format!("{} CS · {:.1}/m", g.cs, g.cs as f32 / mins)).color(MUTED).size(12.0)));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(ago(g.played_at)).color(MUTED).size(11.5));
                    if g.duration > 0 && w >= 400.0 {
                        ui.label(RichText::new(format!("{}:{:02}", g.duration / 60, g.duration % 60)).color(TEXT).size(12.0));
                    }
                });
            });
        });
    }
}

impl App {
    /// Add or edit an account in a panel that slides in from the right over the
    /// list. The list stays in view, dimmed, except the card being edited; a
    /// click on it, Esc, Cancel or the X slides the panel out again.
    fn form_drawer(&mut self, ctx: &egui::Context, area: egui::Rect, cut: Option<egui::Rect>) {
        if self.form.is_none() {
            return;
        }
        let t = ctx.animate_bool_with_time(egui::Id::unique("form-drawer-t"), self.form_open, 0.18);
        if !self.form_open && t == 0.0 {
            self.form = None;
            return;
        }
        let ease = egui::emath::easing::cubic_out(t);
        let w = if area.width() < 560.0 { area.width() } else { 400.0 };
        let panel = egui::Rect::from_min_size(egui::pos2(area.right() - w * ease, area.top()), Vec2::new(w, area.height()));
        let mut close = false;
        // Checked before the panel draws: Esc or Enter that closes a dropdown in it must not
        // also close the panel or save.
        let popup_open = egui::Popup::is_any_open(ctx);

        egui::Area::new(egui::Id::unique("form-drawer"))
            .order(egui::Order::Middle)
            .fixed_pos(area.min)
            .show(ctx, |ui| {
                ui.set_clip_rect(area);
                // Dim the list around the edited card.
                let shade = Color32::from_black_alpha((130.0 * ease) as u8);
                let p = ui.painter();
                match cut.filter(|c| c.is_positive()) {
                    Some(c) => {
                        p.rect_filled(egui::Rect::from_min_max(area.min, egui::pos2(area.right(), c.top())), 0.0, shade);
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(area.left(), c.bottom()), area.max), 0.0, shade);
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(area.left(), c.top()), egui::pos2(c.left(), c.bottom())), 0.0, shade);
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(c.right(), c.top()), egui::pos2(area.right(), c.bottom())), 0.0, shade);
                    }
                    None => {
                        p.rect_filled(area, 0.0, shade);
                    }
                }
                let outside = egui::Rect::from_min_max(area.min, egui::pos2(panel.left(), area.bottom()));
                if ui.allocate_rect(outside, egui::Sense::click()).clicked() {
                    close = true;
                }

                ui.scope_builder(egui::UiBuilder::new().max_rect(panel), |ui| {
                    egui::Frame::new()
                        .fill(PANEL)
                        .shadow(egui::Shadow { offset: [-6, 0], blur: 28, spread: 0, color: Color32::from_black_alpha(150) })
                        .inner_margin(Margin::same(18))
                        .show(ui, |ui| {
                            ui.set_min_size(panel.size() - Vec2::splat(36.0));
                            ui.set_max_width(panel.width() - 36.0);
                            close |= self.form_fields(ui, popup_open);
                        });
                    ui.painter().vline(panel.left(), panel.y_range(), Stroke::new(1.0, BORDER));
                });
            });

        if self.form_open && (close || (!popup_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)))) {
            self.form_open = false;
        }
    }

    /// The fields of the add/edit panel. Returns true when it should close.
    fn form_fields(&mut self, ui: &mut egui::Ui, popup_open: bool) -> bool {
        let ctx = ui.ctx().clone();
        let open = self.form_open;
        let Some(form) = self.form.as_mut() else { return false };
        let editing = form.id.is_some();
        let mut save = false;
        let mut cancel = window_header(ui, if editing { "Edit account" } else { "Add account" });
        let mut bulk = false;
        ui.add_space(6.0);

        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            field_label(ui, "Riot ID (shown as the name — filled in after the first login if empty)");
            ui.add(text_input(&mut form.riot_id).hint_text("Name#TAG"));
            field_label(ui, "Username");
            ui.add(text_input(&mut form.username));
            field_label(ui, if editing { "Password (leave empty to keep)" } else { "Password" });
            ui.horizontal(|ui| {
                let w = ui.available_width() - 40.0;
                ui.add_sized([w, 30.0], text_input(&mut form.password).password(!form.show_password));
                let tip = if form.show_password { "Hide password" } else { "Show password" };
                if glyph_button(ui, if form.show_password { Glyph::EyeOff } else { Glyph::Eye }, tip).clicked() {
                    form.show_password = !form.show_password;
                }
            });
            field_label(ui, "Region");
            egui::ComboBox::from_id_salt("region")
                .width(ui.available_width())
                .selected_text(if form.region.is_empty() { "—" } else { &form.region })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut form.region, String::new(), "—");
                    for r in REGIONS {
                        ui.selectable_value(&mut form.region, r.to_string(), *r);
                    }
                });
            field_label(ui, "Note");
            ui.add(text_input(&mut form.note).hint_text("optional, e.g. Main, Smurf…"));

            if !form.error.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(&form.error).color(DANGER));
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add(primary_button("Save")).clicked() {
                    save = true;
                }
                if ui.add(secondary_button("Cancel")).clicked() {
                    cancel = true;
                }
            });
            if !editing {
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Have a list?").color(MUTED));
                    bulk = ui.link("Import several accounts at once").clicked();
                });
            }
        });
        if !popup_open && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            save = true;
        }
        // While sliding out the panel only shows, it doesn't act.
        if bulk && open {
            self.form = None;
            self.form_open = false;
            self.import_ui = Some(ImportUi::default());
            return false;
        }
        if save && open {
            self.save_form();
        }
        cancel
    }

    /// Settings as a page in place of the account list. Wide windows get a
    /// section list on the left that jumps to a section and marks the one in view.
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut back = page_title(ui, "Settings");
        let mut changed = false;
        let mut action = None;
        let sync_on = self.settings.sync.enabled();
        let repo = self.settings.sync.repo.clone();
        let last_sync = self.settings.sync.last_sync;
        let remembered = store::remembered_key().is_some();
        let dir = self.dir.clone();
        let has_riot_key = self.has_riot_key;
        let has_tray = self.tray.is_some();
        let mut autostart = self.autostart;
        let s = &mut self.settings;
        let su = &mut self.settings_ui;

        if !su.msg.is_empty() {
            ui.label(RichText::new(&su.msg).color(if su.msg_ok { TEAL } else { DANGER }));
            ui.add_space(6.0);
        }

        let wide = ui.available_width() >= 620.0;
        let jump = su.jump.take();
        let active = su.active;
        let opening = !std::mem::replace(&mut su.shown, true);
        let mut nav_jump = None;
        let mut tops = [f32::INFINITY; SETTINGS_SECTIONS.len()];
        let mut view_top = 0.0;

        let mut body = |ui: &mut egui::Ui, tops: &mut [f32; SETTINGS_SECTIONS.len()], view_top: &mut f32| {
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if opening {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| {
                *view_top = ui.clip_rect().top();
                ui.set_width(ui.available_width() - 8.0);
                let mut section = |ui: &mut egui::Ui, i: usize, add: &mut dyn FnMut(&mut egui::Ui)| {
                    tops[i] = settings_section(ui, SETTINGS_SECTIONS[i], jump == Some(i), add);
                };

                section(ui, 0, &mut |ui| {
                    field_label(ui, "RiotClientServices.exe (empty = auto-detect)");
                    changed |= ui
                        .add(text_input(&mut s.riot_client_path).hint_text(r"C:\Riot Games\Riot Client\RiotClientServices.exe"))
                        .changed();
                    ui.add_space(4.0);
                    changed |= ui.checkbox(&mut s.launch_league, "Start League after login").changed();
                    changed |= ui.checkbox(&mut s.close_after_login, "Close Warded to tray after login").changed();
                    changed |= ui
                        .checkbox(&mut s.close_riot_client, "Close the Riot Client to its tray after login")
                        .on_hover_text("As soon as League starts (or right after login, without League).")
                        .changed();
                    if s.close_riot_client {
                        ui.indent("quit_riot", |ui| {
                            changed |= ui
                                .checkbox(&mut s.quit_riot_client, "Shut it down completely once League has loaded")
                                .on_hover_text(
                                    "Ends RiotClientServices.exe. Saves memory, but the next login or \
                                     game launch has to start the Riot Client again.",
                                )
                                .changed();
                        });
                    }
                    changed |= ui
                        .checkbox(&mut s.click_to_expand, "Click a card to show its details (not just the arrow)")
                        .changed();
                    changed |= ui
                        .checkbox(&mut s.show_champions, "Show each account's top 3 champions on its card")
                        .on_hover_text(
                            "By mastery points. Hidden on a row when the window is too narrow. \
                             The totals across all accounts are behind the trophy button at the top.",
                        )
                        .changed();
                    changed |= ui
                        .checkbox(&mut s.check_updates, format!("Check for updates on start (you have v{})", update::current()))
                        .changed();
                    if has_tray {
                        changed |= ui
                            .checkbox(&mut s.close_to_tray, "Close to tray (the X button keeps it running in the tray)")
                            .changed();
                        changed |= ui.checkbox(&mut s.start_minimized, "Start minimized to tray").changed();
                        if ui.checkbox(&mut autostart, "Start with Windows (in the tray)").changed() {
                            action = Some(SettingsAction::Autostart(autostart));
                        }
                    }
                });

                section(ui, 1, &mut |ui| {
                    if sync_on {
                        let when = last_sync.map(ago).unwrap_or_else(|| "never".into());
                        ui.label(RichText::new(format!("Synced with {repo} — last sync {when}")).color(TEXT).size(12.0));
                        ui.horizontal(|ui| {
                            if ui.add(secondary_button("Sync now")).clicked() {
                                action = Some(SettingsAction::SyncNow);
                            }
                            if ui.add(secondary_button("Disconnect")).clicked() {
                                action = Some(SettingsAction::Disconnect);
                            }
                        });
                        field_label(ui, "Replace token (when it expires)");
                        ui.horizontal(|ui| {
                            let w = ui.available_width() - 100.0;
                            ui.add_sized([w, 30.0], text_input(&mut su.token).password(true));
                            if ui.add(secondary_button("Save")).clicked() {
                                action = Some(SettingsAction::SaveToken);
                            }
                        });
                    } else {
                        ui.label(RichText::new(TOKEN_HELP).color(MUTED).size(11.5));
                        field_label(ui, "Repo (owner/name)");
                        ui.add(text_input(&mut su.repo).hint_text("yourname/lol-vault"));
                        field_label(ui, "GitHub token");
                        ui.add(text_input(&mut su.token).password(true));
                        ui.add_space(4.0);
                        if ui.add(primary_button("Connect & sync")).clicked() {
                            action = Some(SettingsAction::Connect);
                        }
                    }
                });

                section(ui, 2, &mut |ui| {
                    field_label(ui, "Current");
                    ui.add(text_input(&mut su.old_pw).password(true));
                    field_label(ui, "New");
                    ui.add(text_input(&mut su.new_pw).password(true));
                    field_label(ui, "Confirm new");
                    ui.add(text_input(&mut su.new_pw2).password(true));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add(secondary_button("Change password")).clicked() {
                            action = Some(SettingsAction::ChangePassword);
                        }
                        if remembered
                            && ui.add(secondary_button("Forget this PC")).on_hover_text("Ask for the master password on every start").clicked()
                        {
                            action = Some(SettingsAction::Forget);
                        }
                    });
                    ui.add_space(10.0);
                    field_label(ui, "Auto-lock");
                    changed |= ui.checkbox(&mut s.auto_lock, "Lock when there is no keyboard or mouse input for").changed();
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(24.0); // under the checkbox's text
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        let mut presets = vec![5, 10, 15, 30, 60, 120];
                        // A time set before the presets existed stays selectable.
                        if !presets.contains(&s.auto_lock_mins) {
                            presets.push(s.auto_lock_mins);
                            presets.sort_unstable();
                        }
                        for mins in presets {
                            let label = if mins % 60 == 0 { format!("{} h", mins / 60) } else { format!("{mins} min") };
                            if choice_chip(ui, s.auto_lock, s.auto_lock_mins == mins, &label).clicked() {
                                s.auto_lock_mins = mins;
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    changed |= ui.checkbox(&mut s.lock_with_windows, "Lock when Windows locks (Win+L, sleep)").changed();
                    changed |= ui.checkbox(&mut s.lock_on_shutdown, "Lock when Windows shuts down, restarts or signs out").changed();
                    ui.label(
                        RichText::new(
                            "Input anywhere on the PC counts, so playing keeps the vault open. \
                             Locking also forgets \"Remember on this PC\" until you unlock again.",
                        )
                        .color(MUTED)
                        .size(11.5),
                    );
                });

                section(ui, 3, &mut |ui| {
                    ui.label(
                        RichText::new("Shown for accounts with a Riot ID (and a region, except DPM).").color(MUTED).size(11.5),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        for site in links::ALL {
                            changed |= ui.checkbox(s.links.get_mut(site), site.name()).changed();
                        }
                    });
                });

                section(ui, 4, &mut |ui| {
                    ui.label(
                        RichText::new(
                            "Optional. Without a key, rank and level update whenever you log in with \
                             \"Start League after login\" on. With a key from developer.riotgames.com \
                             all accounts with a Riot ID refresh at once. Personal dev keys expire after 24 h. \
                             The key stays in Windows Credential Manager and is never synced.",
                        )
                        .color(MUTED)
                        .size(11.5),
                    );
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - if has_riot_key { 200.0 } else { 100.0 };
                        ui.add_sized(
                            [w, 30.0],
                            text_input(&mut su.riot_key)
                                .password(true)
                                .hint_text(if has_riot_key { "Key saved — paste a new one to replace" } else { "RGAPI-…" }),
                        );
                        if ui.add(secondary_button("Save")).clicked() {
                            action = Some(SettingsAction::SaveRiotKey);
                        }
                        if has_riot_key && ui.add(secondary_button("Remove")).clicked() {
                            action = Some(SettingsAction::RemoveRiotKey);
                        }
                    });
                    changed |= ui
                        .checkbox(&mut s.show_mmr, "Estimate MMR from the last ranked games")
                        .on_hover_text(
                            "On refresh, averages the current ranks of the other players in each account's last 5 \
                             Solo/Duo games, never Flex. Needs the key; about 10 extra requests per new game \
                             (all 5 games on the first refresh), so refreshing many accounts can take a few minutes.",
                        )
                        .changed();
                });

                section(ui, 5, &mut |ui| {
                    ui.label(
                        RichText::new(
                            "Export writes an encrypted copy of the vault (same master password). \
                             Import merges a backup into your accounts — nothing is overwritten by older data.",
                        )
                        .color(MUTED)
                        .size(11.5),
                    );
                    ui.horizontal(|ui| {
                        if ui.add(secondary_button("Export backup…")).clicked() {
                            action = Some(SettingsAction::ExportBackup);
                        }
                        if ui.add(secondary_button("Import backup…")).clicked() {
                            action = Some(SettingsAction::ImportBackup);
                        }
                    });
                    if su.import_bytes.is_some() {
                        field_label(ui, "This backup uses another master password — enter it");
                        ui.horizontal(|ui| {
                            let w = ui.available_width() - 100.0;
                            ui.add_sized([w, 30.0], text_input(&mut su.import_pw).password(true));
                            if ui.add(secondary_button("Import")).clicked() {
                                action = Some(SettingsAction::ImportWithPassword);
                            }
                        });
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Local files: {}", dir.display())).color(MUTED).size(11.5));
                });

                // Room for the last section to scroll up to the top, so the
                // section list can jump to it.
                let last = tops[SETTINGS_SECTIONS.len() - 1];
                let used = ui.cursor().top() - last;
                ui.add_space((ui.clip_rect().height() - used).max(0.0));
            });
        };

        if wide {
            let size = ui.available_size();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(Vec2::new(170.0, size.y), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (i, (title, _)) in SETTINGS_SECTIONS.iter().enumerate() {
                        if nav_item(ui, title, i == active).clicked() {
                            nav_jump = Some(i);
                        }
                    }
                });
                ui.add_space(16.0);
                ui.allocate_ui_with_layout(ui.available_size(), egui::Layout::top_down(egui::Align::Min), |ui| {
                    body(ui, &mut tops, &mut view_top)
                });
            });
        } else {
            body(ui, &mut tops, &mut view_top);
        }
        // The section in view: the last one whose title has reached the top.
        drop(body);
        let su = &mut self.settings_ui;
        su.active = tops.iter().rposition(|&t| t <= view_top + 24.0).unwrap_or(0);
        if let Some(i) = jump {
            // Until the scroll lands, keep the clicked section marked.
            su.active = i;
        }
        if nav_jump.is_some() {
            su.jump = nav_jump;
        }

        if changed {
            self.save_settings();
        }
        if let Some(a) = action {
            self.settings_action(a, &ctx);
        }
        back |= esc_pressed(&ctx);
        if back {
            self.show_settings = false;
            self.settings_ui = SettingsUi::default();
        }
    }

    /// The bulk import page: paste a list or open a file, then review what was
    /// found and import the ticked accounts.
    fn import_page(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut back = page_title(ui, "Import accounts");
        let mut find = false;
        let mut open_file = false;
        let mut save = false;
        let Some(iu) = self.import_ui.as_mut() else { return };

        if !iu.reviewing {
            ui.label(
                RichText::new(
                    "Paste your account list or open a text file. Any layout works: user:pass lines, CSV, \
                     \"Username: …\" blocks, or values on their own lines. You check everything before it is saved, \
                     and nothing leaves this computer.",
                )
                .color(MUTED),
            );
            ui.add_space(8.0);
            if !iu.msg.is_empty() {
                ui.label(RichText::new(&iu.msg).color(DANGER));
                ui.add_space(4.0);
            }
            let h = (ui.available_height() - 52.0).max(120.0);
            egui::ScrollArea::vertical().max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut iu.text)
                        .hint_text("For example:\n\nalpha01:secret1\nbravo02----secret2----EUW\n\nUsername: charlie03\nPassword: secret3")
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .min_size(Vec2::new(0.0, h))
                        .margin(Margin::same(10)),
                );
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!iu.text.trim().is_empty(), primary_button("Find accounts")).clicked() {
                    find = true;
                }
                if ui.add(secondary_button("Open file…")).clicked() {
                    open_file = true;
                }
            });
        } else {
            let found = iu.rows.len();
            let picked = iu.rows.iter().filter(|r| r.pick).count();
            ui.horizontal(|ui| {
                let unsure = iu.rows.iter().filter(|r| r.dup || !r.found.doubts.is_empty()).count();
                let mut text = format!("Found {found} account{}.", if found == 1 { "" } else { "s" });
                if unsure > 0 {
                    text += &format!(" Check the {unsure} marked ⚠ before ticking them.");
                }
                ui.label(RichText::new(text).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut iu.show_passwords, "Show passwords");
                });
            });
            ui.add_space(6.0);
            let h = (ui.available_height() - 52.0).max(120.0);
            let show = iu.show_passwords;
            egui::ScrollArea::vertical().max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 8.0);
                for (i, r) in iu.rows.iter_mut().enumerate() {
                    import_row(ui, i, r, show);
                    ui.add_space(6.0);
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = format!("Import {picked} account{}", if picked == 1 { "" } else { "s" });
                if ui.add_enabled(picked > 0, primary_button(&label)).clicked() {
                    save = true;
                }
                if ui.add(secondary_button("Back to text")).clicked() {
                    iu.reviewing = false;
                }
                ui.add_space(6.0);
                if ui.link("Tick all usable").clicked() {
                    for r in &mut iu.rows {
                        r.pick = r.usable();
                    }
                }
                if ui.link("Untick all").clicked() {
                    for r in &mut iu.rows {
                        r.pick = false;
                    }
                }
            });
        }

        if open_file {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Open account list")
                .add_filter("Text", &["txt", "csv", "tsv"])
                .add_filter("All files", &["*"])
                .pick_file()
            {
                match std::fs::read(&path) {
                    Ok(b) if b.len() > 5_000_000 => iu.msg = "That file is too large for an account list".into(),
                    Ok(b) => {
                        iu.text = decode_text(&b);
                        find = true;
                    }
                    Err(e) => iu.msg = format!("Could not read {}: {e}", path.display()),
                }
            }
        }
        back |= esc_pressed(&ctx);
        if back {
            if iu.reviewing {
                iu.reviewing = false;
            } else {
                self.import_ui = None;
            }
        }
        if find {
            self.import_find();
        }
        if save {
            self.import_save();
        }
    }

    /// Read the text into the review list.
    fn import_find(&mut self) {
        let mut seen: std::collections::HashSet<String> = self.vault.live().map(|a| a.username.trim().to_lowercase()).collect();
        let Some(iu) = self.import_ui.as_mut() else { return };
        iu.rows = import::parse(&iu.text)
            .into_iter()
            .map(|found| {
                let key = found.username.trim().to_lowercase();
                let dup = !key.is_empty() && !seen.insert(key);
                let mut r = ImportRow { pick: false, found, dup };
                r.pick = r.usable() && !r.dup && r.found.doubts.iter().all(|d| *d == import::DOUBT_GUESSED);
                r
            })
            .collect();
        if iu.rows.is_empty() {
            iu.msg = "No accounts found in that text".into();
        } else {
            iu.msg.clear();
            iu.reviewing = true;
            iu.show_passwords = false;
        }
    }

    /// Add the ticked accounts to the vault.
    fn import_save(&mut self) {
        let Some(iu) = self.import_ui.take() else { return };
        let mut n = 0;
        for r in iu.rows.into_iter().filter(|r| r.pick && r.usable()) {
            let f = r.found;
            let username = f.username.trim().to_string();
            let riot_id = Some(f.riot_id.trim().to_string()).filter(|id| rank::split_riot_id(id).is_some()).unwrap_or_default();
            let label = if riot_id.is_empty() { username.clone() } else { riot_id.clone() };
            self.vault.upsert(VaultAccount {
                id: store::new_id(),
                label,
                username,
                password: f.password,
                region: f.region,
                note: f.note.trim().to_string(),
                last_used: None,
                updated_at: store::now(),
                deleted: false,
                pinned: false,
                riot_id,
                stats: None,
            });
            n += 1;
        }
        self.persist();
        self.set_status(Status::Ok(format!("Imported {n} account{}", if n == 1 { "" } else { "s" })));
    }

    /// The first-run guide: connect GitHub sync, then add a Riot API key. Both can be skipped
    /// and set up later in Settings.
    fn setup_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(step) = self.setup else { return };
        let mut action = None;
        let mut skip = false;
        let su = &mut self.settings_ui;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(560.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let n = if step == Setup::Sync { 1 } else { 2 };
                    ui.label(RichText::new(format!("SETUP · STEP {n} OF 2")).color(ACCENT).size(11.5).strong());
                    let (title, intro) = match step {
                        Setup::Sync => (
                            "Sync with GitHub",
                            "Optional. Keeps an encrypted copy of your vault in a private GitHub repo, so it is \
                             backed up and your other PCs can use it. GitHub only ever sees the encrypted file.",
                        ),
                        Setup::Riot => (
                            "Riot API key",
                            "Optional. With a key, rank, LP and level refresh for all your accounts at once. \
                             Without one, they only update when you log in with \"Start League after login\" on. \
                             The key stays on this PC and is never synced.",
                        ),
                    };
                    ui.label(RichText::new(title).size(22.0).color(TEXT).bold());
                    ui.label(RichText::new(intro).color(MUTED));
                    ui.add_space(10.0);
                    match step {
                        Setup::Sync => {
                            guide_step(
                                ui,
                                1,
                                "Create a private repo for the vault. The page opens with the name lol-vault and \
                                 Private already set: just click Create repository.",
                                Some(("Create repo on GitHub", GITHUB_NEW_REPO)),
                            );
                            guide_step(
                                ui,
                                2,
                                "Create a token for it. Under Repository access choose \"Only select repositories\" \
                                 and pick that repo. Contents: Read and write is already set. Click Generate token \
                                 and copy it.",
                                Some(("Create token on GitHub", GITHUB_NEW_TOKEN)),
                            );
                            guide_step(ui, 3, "Paste both here.", None);
                            field_label(ui, "Repo (owner/name)");
                            ui.add(text_input(&mut su.repo).hint_text("yourname/lol-vault"));
                            field_label(ui, "GitHub token");
                            ui.add(text_input(&mut su.token).password(true).hint_text("github_pat_…"));
                        }
                        Setup::Riot => {
                            guide_step(
                                ui,
                                1,
                                "Sign in with your Riot account and choose Personal API Key. Fill in the form: a name \
                                 such as Warded and a short description, for example \"Shows the rank of my own \
                                 accounts\". Personal keys are accepted automatically.",
                                Some(("Register on developer.riotgames.com", RIOT_APP_TYPE)),
                            );
                            guide_step(
                                ui,
                                2,
                                "Open your apps, click the new app and copy its API key (it starts with RGAPI-). \
                                 Unlike the dashboard's development key, it doesn't expire after 24 hours.",
                                Some(("Open my Riot apps", RIOT_APPS)),
                            );
                            guide_step(ui, 3, "Paste it here.", None);
                            field_label(ui, "Riot API key");
                            ui.add(text_input(&mut su.riot_key).password(true).hint_text("RGAPI-…"));
                        }
                    }
                    if !su.msg.is_empty() && !su.msg_ok {
                        ui.label(RichText::new(&su.msg).color(DANGER));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let (go, act) = match step {
                            Setup::Sync => ("Connect", SettingsAction::Connect),
                            Setup::Riot => ("Save key", SettingsAction::SaveRiotKey),
                        };
                        if ui.add(primary_button(go)).clicked() {
                            action = Some(act);
                        }
                        if ui.add(secondary_button("Skip")).on_hover_text("You can do this later in Settings").clicked() {
                            skip = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new("Both steps can also be done later in Settings.").color(MUTED).size(11.5));
                });
            });
        });

        let mut next = skip;
        if let Some(a) = action {
            self.settings_action(a, ctx);
            next = self.settings_ui.msg_ok;
        }
        if next {
            let done = std::mem::take(&mut self.settings_ui.msg);
            self.setup = match step {
                Setup::Sync if !self.has_riot_key => Some(Setup::Riot),
                _ => None,
            };
            if self.setup.is_none() {
                self.set_status(Status::Ok(if done.is_empty() { "You're all set. Add your first account".into() } else { done }));
            }
        }
    }

    fn settings_action(&mut self, action: SettingsAction, ctx: &egui::Context) {
        let su = &mut self.settings_ui;
        let result: Result<String, String>;
        match action {
            SettingsAction::SyncNow => {
                self.start_sync(ctx);
                return;
            }
            SettingsAction::Autostart(on) => {
                self.set_autostart(on);
                return;
            }
            SettingsAction::Disconnect => {
                store::delete_github_token();
                self.settings.sync = store::SyncConfig::default();
                self.sync_view = SyncView::Idle;
                self.save_settings();
                result = Ok("Disconnected. Your accounts stay on this PC.".into());
            }
            SettingsAction::SaveToken => {
                if su.token.trim().is_empty() {
                    result = Err("Paste a token first".into());
                } else if let Err(e) = store::set_github_token(&su.token) {
                    result = Err(format!("{e:#}"));
                } else {
                    su.token.clear();
                    self.sync_due = Some(Instant::now());
                    result = Ok("Token saved".into());
                }
            }
            SettingsAction::Connect => match sync::parse_repo(&su.repo) {
                None => result = Err("Repo must look like owner/name".into()),
                Some(_) if su.token.trim().is_empty() => result = Err("Paste your GitHub token".into()),
                Some(repo) => {
                    if let Err(e) = store::set_github_token(&su.token) {
                        result = Err(format!("{e:#}"));
                    } else {
                        su.token.clear();
                        self.settings.sync = store::SyncConfig { repo, pending_push: true, ..Default::default() };
                        self.save_settings();
                        self.sync_due = Some(Instant::now());
                        result = Ok("Connected — syncing…".into());
                    }
                }
            },
            SettingsAction::ChangePassword => {
                result = self.change_password();
            }
            SettingsAction::Forget => {
                store::forget_key();
                result = Ok("This PC will ask for the master password next time".into());
            }
            SettingsAction::SaveRiotKey => {
                let key = su.riot_key.trim().to_string();
                if key.is_empty() {
                    result = Err("Paste a key first".into());
                } else if let Err(e) = store::set_riot_api_key(&key) {
                    result = Err(format!("{e:#}"));
                } else {
                    su.riot_key.clear();
                    self.has_riot_key = true;
                    self.refresh_ranks(ctx);
                    result = Ok("Riot API key saved — refreshing ranks…".into());
                }
            }
            SettingsAction::RemoveRiotKey => {
                store::delete_riot_api_key();
                self.has_riot_key = false;
                result = Ok("Riot API key removed".into());
            }
            SettingsAction::ExportBackup => result = self.export_backup(),
            SettingsAction::ImportBackup => result = self.import_backup(),
            SettingsAction::ImportWithPassword => {
                let bytes = su.import_bytes.clone().unwrap_or_default();
                result = match vault::open_with_password(&bytes, &su.import_pw) {
                    Ok((_, theirs)) => {
                        su.import_bytes = None;
                        su.import_pw.clear();
                        Ok(self.merge_backup(&theirs))
                    }
                    Err(e) => Err(e.to_string()),
                };
            }
        }
        let su = &mut self.settings_ui;
        match result {
            Ok(m) => {
                su.msg = m;
                su.msg_ok = true;
            }
            Err(m) => {
                su.msg = m;
                su.msg_ok = false;
            }
        }
    }

    fn change_password(&mut self) -> Result<String, String> {
        let Some(key) = &self.key else { return Err("Vault is locked".into()) };
        let su = &mut self.settings_ui;
        let old_ok = VaultKey::derive(&su.old_pw, &key.kdf).map(|k| *k.key == *key.key).unwrap_or(false);
        if !old_ok {
            return Err("Current master password is wrong".into());
        }
        if su.new_pw.chars().count() < MIN_MASTER_LEN {
            return Err(format!("Use at least {MIN_MASTER_LEN} characters"));
        }
        if su.new_pw != su.new_pw2 {
            return Err("New passwords don't match".into());
        }
        let new_key = VaultKey::create(&su.new_pw).map_err(|e| format!("{e:#}"))?;
        let remembered = store::remembered_key().is_some();
        su.old_pw.clear();
        su.new_pw.clear();
        su.new_pw2.clear();
        self.key = Some(new_key);
        if remembered {
            self.apply_remember(true);
        }
        self.persist();
        Ok(if self.settings.sync.enabled() {
            "Master password changed. Other PCs will ask for the new one on their next sync.".into()
        } else {
            "Master password changed".into()
        })
    }

    fn export_backup(&mut self) -> Result<String, String> {
        let Some(key) = &self.key else { return Err("Vault is locked".into()) };
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export encrypted backup")
            .set_file_name(format!("lol-vault-backup-{}.lolvault", date_string(store::now())))
            .add_filter("Vault backup", &["lolvault"])
            .save_file()
        else {
            return Err("Export cancelled".into());
        };
        let bytes = vault::encrypt(&self.vault, key).map_err(|e| format!("{e:#}"))?;
        vault::write_file(&path, &bytes).map_err(|e| format!("{e:#}"))?;
        Ok(format!("Backup saved to {}", path.display()))
    }

    fn import_backup(&mut self) -> Result<String, String> {
        let Some(key) = &self.key else { return Err("Vault is locked".into()) };
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import backup")
            .add_filter("Vault backup", &["lolvault"])
            .pick_file()
        else {
            return Err("Import cancelled".into());
        };
        let bytes = std::fs::read(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        match vault::decrypt(&bytes, key) {
            Ok(theirs) => Ok(self.merge_backup(&theirs)),
            Err(vault::OpenError::DifferentSalt) => {
                self.settings_ui.import_bytes = Some(bytes);
                self.settings_ui.import_pw.clear();
                Err("This backup has a different master password — enter it below".into())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Merge a backup into the vault (keeping the current master password).
    fn merge_backup(&mut self, theirs: &VaultContents) -> String {
        let before = self.vault.live_count();
        self.vault = vault::merge(&self.vault, theirs);
        self.persist();
        if self.settings.sync.enabled() {
            self.sync_due = Some(Instant::now());
        }
        let added = self.vault.live_count().saturating_sub(before);
        format!("Backup imported — {added} new account(s), others merged")
    }

    fn switch_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_switch.clone() else { return };
        let name = self.vault.get(&id).map(|a| a.display_name().to_string()).unwrap_or_default();
        let mut decision = None;
        dialog(ctx, "Game running", Vec2::new(360.0, 0.0)).show(ctx, |ui| {
                if window_header(ui, "Game running") {
                    decision = Some(false);
                }
                ui.label(
                    RichText::new(format!(
                        "A League game is running. Switching to \"{name}\" closes the game and the Riot Client. Continue?"
                    ))
                    .color(TEXT),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(RichText::new("Close game & switch").color(Color32::WHITE)).fill(DANGER).min_size(Vec2::new(150.0, 30.0)))
                        .clicked()
                    {
                        decision = Some(true);
                    }
                    if ui.add(secondary_button("Cancel")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                self.confirm_switch = None;
                self.start_login(ctx, &id, true);
            }
            Some(false) => self.confirm_switch = None,
            None => {}
        }
    }

    /// The vault on GitHub uses another master password (changed elsewhere,
    /// or a different vault was already in the repo).
    fn reunlock_window(&mut self, ctx: &egui::Context) {
        let Some(r) = self.reunlock.as_mut() else { return };
        let mut submit = false;
        let mut cancel = false;
        dialog(ctx, "Master password changed", Vec2::new(360.0, 0.0)).show(ctx, |ui| {
                if window_header(ui, "Master password changed") {
                    cancel = true;
                }
                ui.label(
                    RichText::new(
                        "The vault on GitHub uses a different master password. \
                         Enter it to merge both and use that password from now on.",
                    )
                    .color(TEXT),
                );
                ui.add(text_input(&mut r.password).password(true));
                if !r.error.is_empty() {
                    ui.label(RichText::new(&r.error).color(DANGER));
                }
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Unlock")).clicked() {
                        submit = true;
                    }
                    if ui.add(secondary_button("Later")).clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
            });
        if cancel {
            self.reunlock = None;
            return;
        }
        if !submit {
            return;
        }
        match vault::open_with_password(&r.bytes, &r.password) {
            Ok((key, theirs)) => {
                self.reunlock = None;
                let remembered = store::remembered_key().is_some();
                self.vault = vault::merge(&self.vault, &theirs);
                self.key = Some(key);
                if remembered {
                    self.apply_remember(true);
                }
                self.persist();
                self.sync_due = Some(Instant::now());
            }
            Err(e) => r.error = e.to_string(),
        }
    }
}

#[derive(Clone, Copy)]
enum SettingsAction {
    SyncNow,
    Disconnect,
    SaveToken,
    Connect,
    ChangePassword,
    Forget,
    SaveRiotKey,
    RemoveRiotKey,
    ExportBackup,
    ImportBackup,
    ImportWithPassword,
    Autostart(bool),
}

// ---------- widgets & helpers ----------

/// Copy to the clipboard. Secrets stay out of Windows clipboard history and
/// cloud sync, and are cleared after 30 s if nothing else was copied since.
fn copy_to_clipboard(text: String, secret: bool) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    if !secret {
        return cb.set_text(text).map_err(|e| e.to_string());
    }
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        cb.set().exclude_from_history().exclude_from_cloud().text(text.clone()).map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    cb.set_text(text.clone()).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if cb.get_text().is_ok_and(|t| t == text) {
                let _ = cb.clear();
            }
        }
    });
    Ok(())
}

/// Unix seconds → "YYYY-MM-DD" (UTC).
fn date_string(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Unix seconds → "7 Jan 2027, 00:59" in the PC's time zone (UTC where that can't be read).
fn local_time(secs: u64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        let t = (secs + 11_644_473_600) * 10_000_000;
        let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 {
            let month = MONTHS[(local.wMonth as usize).clamp(1, 12) - 1];
            return format!("{} {month} {}, {:02}:{:02}", local.wDay, local.wYear, local.wHour, local.wMinute);
        }
    }
    let ymd = date_string(secs);
    let (y, rest) = ymd.split_at(4);
    let m: usize = rest[1..3].parse().unwrap_or(1);
    let d: u32 = rest[4..6].parse().unwrap_or(1);
    format!("{d} {} {y}, {:02}:{:02} UTC", MONTHS[m.clamp(1, 12) - 1], secs % 86_400 / 3600, secs % 3600 / 60)
}

/// The status bar's ranked season countdown.
struct SeasonCountdown {
    text: String,
    tip: String,
    /// 0 more than a week left, 1 within a week, 2 within a day.
    urgency: u8,
}

/// "12 days", "5 hours", "3 minutes".
fn time_left(secs: u64) -> String {
    let plural = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match secs {
        172_800.. => plural(secs / 86_400, "day"),
        7_200.. => plural(secs / 3_600, "hour"),
        _ => plural((secs / 60).max(1), "minute"),
    }
}

/// Countdown to the soonest ranked season end still ahead, or to the next season's start
/// between seasons. None when the client never reported dates or they are all past.
fn season_countdown(seasons: &std::collections::BTreeMap<String, store::SeasonDates>, now: u64) -> Option<SeasonCountdown> {
    let soonest = |at: fn(&store::SeasonDates) -> u64| seasons.values().map(at).filter(|&t| t > now).min();
    let (text, urgency) = if let Some(end) = soonest(|d| d.end) {
        let left = end - now;
        let urgency = match left {
            ..86_400 => 2,
            ..604_800 => 1,
            _ => 0,
        };
        (format!("Ranked season ends in {}", time_left(left)), urgency)
    } else {
        (format!("Next ranked season in {}", time_left(soonest(|d| d.next_start)? - now)), 0)
    };
    let mut tip: Vec<String> = seasons
        .iter()
        .filter(|(_, d)| d.end > now || d.next_start > now)
        .map(|(region, d)| {
            let region = if region.is_empty() { "Your server".to_string() } else { region.clone() };
            let mut line = if d.end > now { format!("{region}: ends {}", local_time(d.end)) } else { format!("{region}: ended") };
            if d.next_start > now.max(d.end) {
                line += &format!(", next season starts {}", local_time(d.next_start));
            }
            line
        })
        .collect();
    tip.push("Read from the League client when you log in".into());
    Some(SeasonCountdown { text, tip: tip.join("\n"), urgency })
}

fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(ON_ACCENT).bold())
        .fill(ACCENT)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(96.0, 32.0))
}

fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(TEXT))
        .fill(CHIP)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(90.0, 32.0))
}

/// Title row with a large close button that turns red on hover; the whole
/// button area is clickable. Returns true when it was clicked.
fn window_header(ui: &mut egui::Ui, title: &str) -> bool {
    // Text in dialogs isn't selectable, so dragging it moves the dialog.
    ui.style_mut().interaction.selectable_labels = false;
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(16.0).color(TEXT).bold());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(32.0, 28.0), egui::Sense::click());
            let hovered = resp.hovered();
            if hovered {
                ui.painter().rect_filled(rect, CornerRadius::same(6), DANGER);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            paint_glyph(ui.painter(), rect.center(), 5.0, Glyph::Close, if hovered { Color32::WHITE } else { MUTED });
            clicked = resp.on_hover_text("Close").clicked();
        });
    });
    ui.separator();
    clicked
}

/// A dialog in the style of the settings window: no system title bar (the
/// content starts with [`window_header`]), opens centered, and can be dragged
/// by its header or background. It re-centers each time it opens.
fn dialog(ctx: &egui::Context, title: &'static str, size: Vec2) -> egui::Window<'static> {
    let seen = egui::Id::unique(("dialog-seen", title));
    let pass = ctx.cumulative_pass_nr();
    // Not shown in the previous pass → it was just opened.
    let fresh = ctx.data(|d| d.get_temp::<u64>(seen)).is_none_or(|prev| prev + 1 < pass);
    ctx.data_mut(|d| d.insert_temp(seen, pass));
    let center = ctx.content_rect().center();
    let window = egui::Window::new(title)
        .id(egui::Id::unique(("dialog", title)))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(center)
        .fixed_size(size);
    if fresh { window.current_pos(center) } else { window }
}

/// One found account in the import review list: tick, fields, and why it may be wrong.
fn import_row(ui: &mut egui::Ui, i: usize, r: &mut ImportRow, show_password: bool) {
    let usable = r.usable();
    if !usable {
        r.pick = false;
    }
    let stroke = if r.pick { ACCENT.gamma_multiply(0.45) } else { BORDER };
    egui::Frame::new()
        .fill(if r.pick { CARD } else { PANEL })
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let tip = if usable { "Import this account" } else { "Needs a username and a password" };
                ui.add_enabled(usable, egui::Checkbox::without_text(&mut r.pick)).on_hover_text(tip);
                let f = &mut r.found;
                let gap = ui.spacing().item_spacing.x;
                let w = ui.available_width() - 84.0 - gap * 3.0;
                ui.add_sized([w * 0.3, 28.0], text_input(&mut f.username).hint_text("Username"));
                ui.add_sized([w * 0.3, 28.0], text_input(&mut f.password).hint_text("Password").password(!show_password));
                egui::ComboBox::from_id_salt(("import-region", i))
                    .width(84.0)
                    .selected_text(if f.region.is_empty() { "—" } else { &f.region })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut f.region, String::new(), "—");
                        for reg in REGIONS {
                            ui.selectable_value(&mut f.region, reg.to_string(), *reg);
                        }
                    });
                ui.add_sized([ui.available_width(), 28.0], text_input(&mut f.note).hint_text("Note"));
            });
            let mut why: Vec<&str> = Vec::new();
            if r.dup {
                why.push("Already in your vault, or twice in the list");
            }
            why.extend(r.found.doubts.iter().copied());
            if !r.found.riot_id.is_empty() {
                ui.label(RichText::new(format!("Riot ID {}", r.found.riot_id)).color(MUTED).size(12.0));
            }
            if !why.is_empty() {
                ui.label(RichText::new(format!("⚠ {}", why.join(" · "))).color(GOLD).size(12.0));
            }
        });
}

/// A text file as a string: UTF-8 or UTF-16 (what Notepad saves as "Unicode").
fn decode_text(b: &[u8]) -> String {
    let utf16 = |le: bool| {
        let units: Vec<u16> =
            b[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    match b {
        [0xFF, 0xFE, ..] => utf16(true),
        [0xFE, 0xFF, ..] => utf16(false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

/// Escape, unless it is closing an open dropdown.
fn esc_pressed(ctx: &egui::Context) -> bool {
    !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

/// Back arrow and a large title at the top of a page. Returns true when the
/// arrow was clicked.
fn page_title(ui: &mut egui::Ui, title: &str) -> bool {
    let back = ui
        .horizontal(|ui| {
            let back = glyph_button(ui, Glyph::Back, "Back (Esc)").clicked();
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(title).size(22.0).color(TEXT).bold()).selectable(false));
            back
        })
        .inner;
    ui.add_space(14.0);
    back
}

/// Settings sections: title and one line on what is in it.
const SETTINGS_SECTIONS: [(&str, &str); 6] = [
    ("General", "Riot Client, startup and the account list"),
    ("Cloud sync", "Keep the vault in a private GitHub repo"),
    ("Master password", "The password that unlocks the vault, and auto-lock"),
    ("Profile links", "Buttons next to Play that open the account on stats sites"),
    ("Riot API", "Rank refresh and MMR estimate"),
    ("Backup", "Export or import an encrypted copy of the vault"),
];

/// A settings section: title, a line under it, and its rows on a panel.
/// Returns the y of the title, for the section list.
fn settings_section(ui: &mut egui::Ui, (title, sub): (&str, &str), jump: bool, add: &mut dyn FnMut(&mut egui::Ui)) -> f32 {
    let top = ui.cursor().top();
    let r = ui.add(egui::Label::new(RichText::new(title).size(17.0).color(TEXT).bold()).selectable(false));
    if jump {
        r.scroll_to_me(Some(egui::Align::TOP));
    }
    ui.label(RichText::new(sub).color(MUTED).size(12.5));
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui);
        });
    ui.add_space(24.0);
    top
}

/// One row of the settings section list; the current one is highlighted.
fn nav_item(ui: &mut egui::Ui, title: &str, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), egui::Sense::click());
    let hot = resp.hovered();
    if active || hot {
        ui.painter().rect_filled(rect, CornerRadius::same(8), if active { CHIP } else { CARD_HOVER });
    }
    if active {
        let bar = egui::Rect::from_min_size(rect.min + Vec2::new(0.0, 9.0), Vec2::new(3.0, rect.height() - 18.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), ACCENT);
    }
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let text = RichText::new(title).size(13.5).color(if active || hot { TEXT } else { MUTED });
    let text = if active { text.bold() } else { text };
    let galley = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
    ui.painter().galley(egui::pos2(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0), galley, TEXT);
    resp
}

/// Small grey caps header above a group of rows, e.g. "ACCOUNTS 4".
fn section_label(ui: &mut egui::Ui, title: &str, count: usize) {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(title).size(11.0).color(HEADING).bold().extra_letter_spacing(1.0));
        ui.label(RichText::new(count.to_string()).size(11.0).color(MUTED.gamma_multiply(0.6)));
    });
    ui.add_space(2.0);
}

/// Line icons drawn with the painter, so they look the same everywhere and
/// don't depend on emoji fonts.
#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Plus,
    Download,
    Gear,
    Refresh,
    Dots,
    Close,
    Eye,
    EyeOff,
    Star(bool),
    /// Points down (fold out) or up (fold in).
    Chevron(bool),
    /// Arrow pointing left.
    Back,
    /// A cup on a stand (champion mastery).
    Trophy,
    /// A tick mark.
    Check,
}

/// Paints `g` centred on `c`; `r` is roughly half the icon's size.
fn paint_glyph(p: &egui::Painter, c: egui::Pos2, r: f32, g: Glyph, col: Color32) {
    use std::f32::consts::{PI, TAU};
    use egui::{Shape, pos2, vec2};
    let st = Stroke::new(1.6, col);
    let at = |a: f32, d: f32| c + vec2(a.cos(), a.sin()) * d;
    match g {
        Glyph::Play => {
            let pts = vec![c + vec2(-0.55 * r, -0.75 * r), c + vec2(0.8 * r, 0.0), c + vec2(-0.55 * r, 0.75 * r)];
            p.add(Shape::convex_polygon(pts, col, Stroke::new(1.0, col)));
        }
        Glyph::Plus => {
            p.line_segment([c - vec2(r, 0.0), c + vec2(r, 0.0)], st);
            p.line_segment([c - vec2(0.0, r), c + vec2(0.0, r)], st);
        }
        Glyph::Download => {
            // Arrow into a tray.
            p.line_segment([c + vec2(0.0, -r), c + vec2(0.0, 0.35 * r)], st);
            p.add(Shape::line(vec![c + vec2(-0.5 * r, -0.15 * r), c + vec2(0.0, 0.4 * r), c + vec2(0.5 * r, -0.15 * r)], st));
            p.add(Shape::line(vec![c + vec2(-r, 0.3 * r), c + vec2(-r, r), c + vec2(r, r), c + vec2(r, 0.3 * r)], st));
        }
        Glyph::Close => {
            p.line_segment([c - vec2(r, r), c + vec2(r, r)], st);
            p.line_segment([c + vec2(-r, r), c + vec2(r, -r)], st);
        }
        Glyph::Chevron(up) => {
            let s = if up { -1.0 } else { 1.0 };
            let pts = vec![c + vec2(-0.6 * r, -0.3 * r * s), c + vec2(0.0, 0.3 * r * s), c + vec2(0.6 * r, -0.3 * r * s)];
            p.add(Shape::line(pts, st));
        }
        Glyph::Check => {
            p.add(Shape::line(vec![c + vec2(-0.75 * r, 0.05 * r), c + vec2(-0.2 * r, 0.6 * r), c + vec2(0.8 * r, -0.55 * r)], Stroke::new(2.0, col)));
        }
        Glyph::Back => {
            p.line_segment([c + vec2(-0.8 * r, 0.0), c + vec2(0.8 * r, 0.0)], st);
            p.add(Shape::line(vec![c + vec2(-0.1 * r, -0.7 * r), c + vec2(-0.8 * r, 0.0), c + vec2(-0.1 * r, 0.7 * r)], st));
        }
        Glyph::Trophy => {
            // Cup: straight rim, sides curving into the stem.
            let mut outline = vec![c + vec2(-0.6 * r, -0.85 * r)];
            outline.extend((0..=12).map(|i| {
                let a = PI * i as f32 / 12.0;
                pos2(c.x - 0.6 * r * a.cos(), c.y - 0.85 * r + 0.9 * r * a.sin())
            }));
            outline.push(c + vec2(0.6 * r, -0.85 * r));
            p.add(Shape::closed_line(outline, st));
            // Handles.
            for s in [-1.0, 1.0] {
                let pts: Vec<_> = (0..=8)
                    .map(|i| {
                        let a = -PI / 2.0 + PI * i as f32 / 8.0;
                        pos2(c.x + s * (0.6 * r + 0.3 * r * a.cos()), c.y - 0.55 * r + 0.3 * r * a.sin())
                    })
                    .collect();
                p.add(Shape::line(pts, st));
            }
            // Stem and base.
            p.line_segment([c + vec2(0.0, 0.05 * r), c + vec2(0.0, 0.65 * r)], st);
            p.line_segment([c + vec2(-0.5 * r, 0.85 * r), c + vec2(0.5 * r, 0.85 * r)], Stroke::new(2.0, col));
        }
        Glyph::Dots => {
            for dx in [-0.75, 0.0, 0.75] {
                p.circle_filled(c + vec2(dx * r, 0.0), 1.6, col);
            }
        }
        Glyph::Gear => {
            p.circle_stroke(c, 0.58 * r, st);
            p.circle_stroke(c, 0.22 * r, st);
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                p.line_segment([at(a, 0.58 * r), at(a, 0.95 * r)], Stroke::new(2.4, col));
            }
        }
        Glyph::Refresh => {
            // 300° arc with an arrowhead at its end.
            let (start, sweep) = (-PI / 3.0, 5.0 * PI / 3.0);
            let rad = 0.75 * r;
            let pts: Vec<_> = (0..=24).map(|i| at(start + sweep * i as f32 / 24.0, rad)).collect();
            p.add(Shape::line(pts, st));
            let end = start + sweep;
            let tip = at(end, rad);
            let tangent = vec2(-end.sin(), end.cos());
            let normal = vec2(end.cos(), end.sin());
            let head = 0.45 * r;
            p.add(Shape::convex_polygon(
                vec![tip + tangent * head, tip - normal * head * 0.8, tip + normal * head * 0.8],
                col,
                Stroke::NONE,
            ));
        }
        Glyph::Eye | Glyph::EyeOff => {
            let n = 16;
            let curve = |sign: f32| -> Vec<egui::Pos2> {
                (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32 * 2.0 - 1.0;
                        pos2(c.x + t * r, c.y + sign * 0.6 * r * (1.0 - t * t))
                    })
                    .collect()
            };
            let mut outline = curve(-1.0);
            outline.extend(curve(1.0).into_iter().rev());
            p.add(Shape::closed_line(outline, st));
            p.circle_filled(c, 0.28 * r, col);
            if matches!(g, Glyph::EyeOff) {
                p.line_segment([c + vec2(-r, r * 0.85), c + vec2(r, -r * 0.85)], st);
            }
        }
        Glyph::Star(filled) => {
            let pts: Vec<_> = (0..10)
                .map(|i| at(-PI / 2.0 + i as f32 * PI / 5.0, if i % 2 == 0 { r } else { 0.42 * r }))
                .collect();
            if filled {
                // Non-convex: inner pentagon plus five tip triangles.
                let inner: Vec<_> = (0..5).map(|i| pts[2 * i + 1]).collect();
                p.add(Shape::convex_polygon(inner, col, Stroke::NONE));
                for i in 0..5 {
                    let tri = vec![pts[(2 * i + 9) % 10], pts[2 * i], pts[2 * i + 1]];
                    p.add(Shape::convex_polygon(tri, col, Stroke::NONE));
                }
            }
            p.add(Shape::closed_line(pts, Stroke::new(1.2, col)));
        }
    }
}

/// An empty frameless square button; draw on it with `paint_glyph_button`.
fn glyph_button_base() -> egui::Button<'static> {
    egui::Button::new("").frame(false).min_size(Vec2::splat(30.0))
}

fn paint_glyph_button(ui: &egui::Ui, resp: &egui::Response, g: Glyph) {
    let lit = resp.hovered() || resp.has_focus();
    if lit {
        ui.painter().rect_filled(resp.rect, CornerRadius::same(8), CHIP_HOVER);
    }
    paint_glyph(ui.painter(), resp.rect.center(), 7.0, g, if lit { TEXT } else { MUTED });
}

/// Small square button showing a stats site's favicon (a letter until it loads).
fn site_button(ui: &mut egui::Ui, icons: &mut icons::Icons, site: links::Site) -> egui::Response {
    let resp = ui.add(egui::Button::new("").frame(false).min_size(Vec2::splat(28.0)));
    let lit = resp.hovered() || resp.has_focus();
    let painter = ui.painter();
    painter.rect(
        resp.rect,
        CornerRadius::same(7),
        if lit { BORDER } else { Color32::TRANSPARENT },
        Stroke::new(1.0, if lit { MUTED.gamma_multiply(0.6) } else { BORDER }),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(resp.rect.center(), Vec2::splat(16.0));
    match icons.get(ui.ctx(), icons::Icon::Site(site.domain())) {
        Some(tex) => {
            let tint = if lit { Color32::WHITE } else { Color32::from_white_alpha(215) };
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex))
                .tint(tint)
                .corner_radius(3)
                .paint_at(ui, icon_rect);
        }
        None => {
            painter.text(icon_rect.center(), egui::Align2::CENTER_CENTER, site.letter(), FontId::proportional(12.0), if lit { TEXT } else { MUTED });
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The refresh button while a refresh runs: a ring that fills as accounts finish, with a
/// short segment circling the rest so a slow account still shows it's working.
fn refresh_progress(ui: &mut egui::Ui, p: &RefreshProgress) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
    let painter = ui.painter();
    let c = rect.center();
    let r = 8.0;
    let arc = |from: f32, to: f32, stroke: Stroke| {
        // Angles in turns, 0 at the top, clockwise.
        let steps = ((to - from) * 64.0).ceil().max(2.0) as usize;
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|k| {
                let a = (from + (to - from) * k as f32 / steps as f32) * std::f32::consts::TAU;
                c + Vec2::new(a.sin(), -a.cos()) * r
            })
            .collect();
        painter.add(egui::Shape::line(pts, stroke));
    };
    painter.circle_stroke(c, r, Stroke::new(2.5, BORDER));
    let frac = if p.total == 0 { 0.0 } else { (p.done as f32 / p.total as f32).min(1.0) };
    if frac > 0.0 {
        arc(0.0, frac, Stroke::new(2.5, ACCENT));
    }
    if frac < 1.0 {
        // The segment runs round the part still to do.
        let t = (ui.input(|i| i.time) as f32 * 0.6).fract();
        let len = (1.0 - frac).min(0.18);
        let start = frac + (1.0 - frac - len) * (0.5 - 0.5 * (t * std::f32::consts::TAU).cos());
        arc(start, start + len, Stroke::new(2.5, ACCENT.gamma_multiply(0.45)));
    }
    ui.ctx().request_repaint();
    let tip = match (p.done < p.total, p.current.is_empty()) {
        (true, false) => format!("Refreshing ranks: {} of {}, now {}", p.done + 1, p.total, p.current),
        _ => format!("Refreshing ranks: {} of {} done", p.done, p.total),
    };
    resp.on_hover_text(tip);
}

fn glyph_button(ui: &mut egui::Ui, g: Glyph, tip: &str) -> egui::Response {
    let resp = ui.add(glyph_button_base());
    paint_glyph_button(ui, &resp, g);
    resp.on_hover_text(tip)
}

/// Minimize, maximize/restore and close, laid out right to left.
fn window_buttons(ui: &mut egui::Ui, maximized: bool) {
    use egui::{ViewportCommand as Cmd, vec2};
    #[derive(Clone, Copy, PartialEq)]
    enum W {
        Close,
        Max,
        Min,
    }
    ui.spacing_mut().item_spacing.x = 2.0;
    for w in [W::Close, W::Max, W::Min] {
        let resp = ui.add(egui::Button::new("").frame(false).min_size(vec2(36.0, 30.0)));
        let lit = resp.hovered();
        let p = ui.painter();
        if lit {
            let fill = if w == W::Close { Color32::from_rgb(196, 43, 28) } else { CHIP_HOVER };
            p.rect_filled(resp.rect, CornerRadius::same(8), fill);
        }
        let col = if lit { Color32::WHITE } else { MUTED };
        let st = Stroke::new(1.2, col);
        let c = resp.rect.center();
        let r = 5.0;
        match w {
            W::Close => {
                p.line_segment([c - vec2(r, r), c + vec2(r, r)], st);
                p.line_segment([c + vec2(-r, r), c + vec2(r, -r)], st);
            }
            W::Max if maximized => {
                // Restore: a window behind another.
                let front = egui::Rect::from_center_size(c + vec2(-1.5, 1.5), Vec2::splat(8.0));
                p.rect_stroke(front, CornerRadius::same(1), st, egui::StrokeKind::Middle);
                p.add(egui::Shape::line(
                    vec![front.left_top() + vec2(2.5, -2.5), front.right_top() + vec2(2.5, -2.5), front.right_bottom() + vec2(2.5, -2.5)],
                    st,
                ));
            }
            W::Max => {
                let rect = egui::Rect::from_center_size(c, Vec2::splat(10.0));
                p.rect_stroke(rect, CornerRadius::same(1), st, egui::StrokeKind::Middle);
            }
            W::Min => {
                p.line_segment([c - vec2(r, 0.0), c + vec2(r, 0.0)], st);
            }
        }
        let (tip, cmd) = match w {
            W::Close => ("Close", Cmd::Close),
            W::Max if maximized => ("Restore", Cmd::Maximized(false)),
            W::Max => ("Maximize", Cmd::Maximized(true)),
            W::Min => ("Minimize", Cmd::Minimized(true)),
        };
        if resp.on_hover_text(tip).clicked() {
            ui.ctx().send_viewport_cmd(cmd);
        }
    }
}

/// Without a Windows frame, the window resizes from a thin band along its edges.
fn resize_edges(ctx: &egui::Context, maximized: bool) {
    use egui::{CursorIcon, ResizeDirection as D};
    const BAND: f32 = 8.0;
    if maximized {
        return;
    }
    let rect = ctx.content_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let (l, r) = (pos.x - rect.left() < BAND, rect.right() - pos.x < BAND);
    let (t, b) = (pos.y - rect.top() < BAND, rect.bottom() - pos.y < BAND);
    let dir = match (l, r, t, b) {
        (true, _, true, _) => D::NorthWest,
        (_, true, true, _) => D::NorthEast,
        (true, _, _, true) => D::SouthWest,
        (_, true, _, true) => D::SouthEast,
        (true, ..) => D::West,
        (_, true, ..) => D::East,
        (_, _, true, _) => D::North,
        (_, _, _, true) => D::South,
        _ => return,
    };
    ctx.set_cursor_icon(match dir {
        D::NorthWest | D::SouthEast => CursorIcon::ResizeNwSe,
        D::NorthEast | D::SouthWest => CursorIcon::ResizeNeSw,
        D::West | D::East => CursorIcon::ResizeHorizontal,
        D::North | D::South => CursorIcon::ResizeVertical,
    });
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
    }
}

/// Filled accent button with a leading line icon ("▶ Play", "+ Add account").
fn accent_button(ui: &mut egui::Ui, g: Glyph, text: &str, enabled: bool) -> egui::Response {
    tinted_button(ui, g, text, enabled, true)
}

/// Like `accent_button`; with `strong == false` it is a quiet grey button that
/// only turns accent on hover.
fn tinted_button(ui: &mut egui::Ui, g: Glyph, text: &str, enabled: bool, strong: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(13.5), ON_ACCENT);
    let icon_w = 12.0;
    let gap = 7.0;
    let size = Vec2::new((galley.size().x + icon_w + gap + 28.0).max(84.0), 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let hot = enabled && resp.hovered();
    let (fill, fg) = match (enabled, strong || hot) {
        (false, _) if strong => (ACCENT.gamma_multiply(0.35), ON_ACCENT.gamma_multiply(0.7)),
        (false, _) => (CHIP.gamma_multiply(0.6), MUTED.gamma_multiply(0.6)),
        (true, true) => (if hot { ACCENT_HOVER } else { ACCENT }, ON_ACCENT),
        (true, false) => (CHIP, TEXT),
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(13.5), fg);
    let content_w = icon_w + gap + galley.size().x;
    let left = rect.center().x - content_w / 2.0;
    paint_glyph(ui.painter(), egui::pos2(left + icon_w / 2.0, rect.center().y), 5.0, g, fg);
    let text_pos = egui::pos2(left + icon_w + gap, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, fg);
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn text_input(s: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(s).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7))
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).color(MUTED).size(12.0));
}

fn avatar_color(seed: &str) -> Color32 {
    let h = seed.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    let palette = [
        Color32::from_rgb(52, 84, 140),
        Color32::from_rgb(110, 62, 130),
        Color32::from_rgb(36, 120, 112),
        Color32::from_rgb(140, 80, 50),
        Color32::from_rgb(70, 110, 60),
        Color32::from_rgb(130, 50, 70),
    ];
    palette[h as usize % palette.len()]
}

fn ago(t: u64) -> String {
    let d = store::now().saturating_sub(t);
    match d {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", d / 60),
        3600..=86_399 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86_400),
    }
}

/// Font family for bold text (see [`Bold`]).
fn bold_family() -> egui::FontFamily {
    egui::FontFamily::Name("bold".into())
}

/// Plus Jakarta Sans (assets/fonts, SIL Open Font License) for all text, with a
/// heavier cut as the "bold" family. egui's own fonts stay behind it as a
/// fallback for symbols it doesn't have.
fn apply_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily};
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (name, data, family) in [
        ("jakarta", &include_bytes!("../assets/fonts/PlusJakartaSans-Medium.ttf")[..], FontFamily::Proportional),
        ("jakarta-bold", &include_bytes!("../assets/fonts/PlusJakartaSans-SemiBold.ttf")[..], bold_family()),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
        let mut list = vec![name.to_string()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
}

/// `.bold()` for [`RichText`]: the bold font, in place of egui's `strong()`
/// which only brightens the color.
trait Bold {
    fn bold(self) -> Self;
}

impl Bold for RichText {
    fn bold(self) -> Self {
        self.strong().family(bold_family())
    }
}

fn apply_theme(ctx: &egui::Context) {
    apply_fonts(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = Color32::from_rgb(9, 10, 15);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(8);
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.bg_fill = CHIP;
    v.widgets.inactive.weak_bg_fill = CHIP;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.weak_bg_fill = CHIP_HOVER;
    v.widgets.hovered.bg_fill = CHIP_HOVER;
    v.faint_bg_color = CARD;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
    });
}

fn window_icon() -> Arc<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).map(|i| i.to_rgba8());
    Arc::new(match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    })
}

fn main() -> eframe::Result {
    if !instance::acquire() {
        return Ok(());
    }
    // Started by "Start with Windows", or set to start minimized: go straight to the tray.
    let start_hidden =
        std::env::args().any(|a| a == tray::AUTOSTART_ARG) || Settings::load(&store::data_dir()).start_minimized;
    let run = |renderer| {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title("Warded")
                .with_decorations(false)
                .with_inner_size([660.0, 640.0])
                .with_min_inner_size([460.0, 420.0])
                .with_icon(window_icon())
                .with_visible(!start_hidden),
            renderer,
            ..Default::default()
        };
        eframe::run_native("Warded", options, Box::new(move |cc| {
            APP_STARTED.store(true, Ordering::SeqCst);
            Ok(Box::new(App::new(cc, start_hidden)))
        }))
    };
    // OpenGL (glow) needs far less memory than wgpu, which loads the driver's
    // Direct3D and OpenGL parts. wgpu stays as the fallback for PCs where
    // OpenGL fails (some remote desktops and VMs, very old GPUs).
    // LOLVAULT_RENDERER=wgpu skips OpenGL.
    if std::env::var("LOLVAULT_RENDERER").is_ok_and(|r| r.eq_ignore_ascii_case("wgpu")) {
        return run(eframe::Renderer::Wgpu);
    }
    // eframe panics (rather than erroring) when it can't set up OpenGL. Only
    // failures before the app started fall back; a panic in the app itself
    // goes on as a panic.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(eframe::Renderer::Glow))) {
        Ok(Err(e)) if !APP_STARTED.load(Ordering::SeqCst) => {
            eprintln!("OpenGL failed ({e}), retrying with wgpu");
            run(eframe::Renderer::Wgpu)
        }
        Err(_) if !APP_STARTED.load(Ordering::SeqCst) => {
            eprintln!("OpenGL failed, retrying with wgpu");
            run(eframe::Renderer::Wgpu)
        }
        Ok(res) => res,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Set once the renderer is up and the app is created.
static APP_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date_string(0), "1970-01-01");
        assert_eq!(date_string(951_782_400), "2000-02-29");
        assert_eq!(date_string(1_796_515_200), "2026-12-06");
    }

    #[test]
    fn season_countdown_picks_the_next_end() {
        use store::SeasonDates;
        let day = 86_400;
        let now = 1_000 * day;
        assert!(season_countdown(&Default::default(), now).is_none());
        let mut s = std::collections::BTreeMap::new();
        s.insert("EUW".to_string(), SeasonDates { end: now + 30 * day, next_start: now + 31 * day });
        s.insert("NA".to_string(), SeasonDates { end: now + 5 * day + 3600, next_start: 0 });
        let c = season_countdown(&s, now).unwrap();
        assert_eq!(c.text, "Ranked season ends in 5 days");
        assert_eq!(c.urgency, 1);
        assert!(c.tip.contains("EUW: ends") && c.tip.contains("next season starts") && c.tip.contains("NA: ends"));
        // Last day: hours, then minutes.
        assert_eq!(season_countdown(&s, now + 5 * day - 3 * 3600).unwrap().text, "Ranked season ends in 4 hours");
        assert_eq!(season_countdown(&s, now + 5 * day - 3 * 3600).unwrap().urgency, 2);
        assert_eq!(season_countdown(&s, now + 5 * day + 3599).unwrap().text, "Ranked season ends in 1 minute");
        // NA is over: EUW's end counts, and more than a week out is calm.
        let c = season_countdown(&s, now + 6 * day).unwrap();
        assert_eq!((c.text.as_str(), c.urgency), ("Ranked season ends in 24 days", 0));
        assert!(c.tip.contains("NA: ended") || !c.tip.contains("NA"));
        // Between seasons: count to the next start; afterwards nothing until the client reports again.
        assert_eq!(season_countdown(&s, now + 30 * day + 1).unwrap().text, "Next ranked season in 23 hours");
        assert!(season_countdown(&s, now + 32 * day).is_none());
    }

    #[test]
    fn local_time_formats_a_readable_date() {
        // The hour depends on the PC's time zone, so only the shape is checked.
        let t = local_time(1_799_279_940);
        assert!(t.contains("2027,") && t.contains(':'), "{t}");
    }

    #[test]
    fn search_matches_rank_and_riot_id() {
        let a = VaultAccount {
            label: "Main".into(),
            riot_id: "Kalle#EUW".into(),
            stats: Some(RankStats {
                solo: Some(vault::Rank { tier: "GOLD".into(), division: "II".into(), lp: 5, ..Default::default() }),
                level: 30,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(matches_search(&a, "kalle"));
        assert!(matches_search(&a, "gold"));
        assert!(!matches_search(&a, "diamond"));
        let s = a.stats.as_ref().unwrap();
        assert_eq!(rank_line(s), "Gold II · 5 LP");
        assert_eq!(rank_title(s), "Gold II");
        let r = vault::Rank { wins: 10, losses: 8, ..Default::default() };
        assert_eq!(win_loss(&r), "10W 8L · 56% WR");
        assert_eq!(a.display_name(), "Kalle#EUW");
    }

    #[test]
    fn sort_orders_accounts() {
        let ranked = |id: &str, tier: &str, used: u64| VaultAccount {
            id: id.into(),
            riot_id: format!("{id}#EUW"),
            last_used: Some(used),
            stats: Some(RankStats {
                solo: Some(vault::Rank { tier: tier.into(), division: "I".into(), ..Default::default() }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let a = ranked("bob", "GOLD", 3);
        let b = ranked("Alice", "DIAMOND", 1);
        let c = VaultAccount { id: "carl".into(), riot_id: "carl#EUW".into(), last_used: Some(2), ..Default::default() };
        let ids = |by| {
            let mut v = vec![&a, &b, &c];
            sort_accounts(&mut v, by);
            v.iter().map(|x| x.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(ids(store::SortBy::LastUsed), ["bob", "carl", "Alice"]);
        assert_eq!(ids(store::SortBy::Rank), ["Alice", "bob", "carl"]);
        assert_eq!(ids(store::SortBy::Name), ["Alice", "bob", "carl"]);
    }
}

/// Writes a demo vault (password "demo-password") with fake accounts to
/// $LOLVAULT_DATA_DIR, for previewing the UI without real data:
/// `LOLVAULT_DATA_DIR=… cargo test write_demo_vault -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn write_demo_vault() {
    let dir = PathBuf::from(std::env::var("LOLVAULT_DATA_DIR").expect("set LOLVAULT_DATA_DIR"));
    std::fs::create_dir_all(&dir).unwrap();
    let now = store::now();
    let rank = |tier: &str, division: &str, lp, wins, losses| {
        Some(vault::Rank { tier: tier.into(), division: division.into(), lp, wins, losses })
    };
    let demo = [
        ("Nightfall#EUW", "nightfall01", "EUW", "Main", 4568, 312, rank("EMERALD", "II", 54, 120, 101), true, 2),
        ("Paper Tiger#4417", "papertiger", "EUW", "", 5212, 87, rank("GOLD", "I", 12, 34, 30), true, 30),
        ("Quiet Storm#NA1", "quietstorm", "NA", "Smurf", 29, 41, None, false, 3_600),
        ("Low Orbit#EUNE", "loworbit", "EUNE", "", 6, 230, rank("DIAMOND", "IV", 0, 9, 11), false, 90_000),
    ];
    let mut c = VaultContents::default();
    for (i, (riot, user, region, note, icon, level, solo, pinned, ago_s)) in demo.into_iter().enumerate() {
        c.upsert(VaultAccount {
            id: format!("demo{i}"),
            riot_id: riot.into(),
            label: riot.into(),
            username: user.into(),
            password: "not-a-real-password".into(),
            region: region.into(),
            note: note.into(),
            last_used: Some(now - ago_s),
            updated_at: now,
            pinned,
            stats: Some(demo_extras(i, now, RankStats {
                profile_icon: icon,
                level,
                solo,
                checked_at: now,
                mmr: demo_mmr(i, now),
                mastery: demo_champs(i),
                ..Default::default()
            })),
            ..Default::default()
        });
    }
    // DEMO_EXTRA=14 adds that many more accounts, to preview a long list.
    let extra: usize = std::env::var("DEMO_EXTRA").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    const NAMES: [&str; 8] = ["Glass Cannon", "Tidecaller", "Mid Or Feed", "Ember Fox", "Night Owl", "Stonewall", "Blue Buff", "Ward Hoarder"];
    for k in 0..extra {
        // A number only once the names repeat.
        let name = match k / NAMES.len() {
            0 => format!("{}#EUW", NAMES[k]),
            round => format!("{} {}#EUW", NAMES[k % NAMES.len()], round + 1),
        };
        let mut mastery = demo_champs(k % 4);
        for m in &mut mastery {
            m.points = m.points * (k as u64 % 5 + 2) / 4;
        }
        c.upsert(VaultAccount {
            id: format!("extra{k}"),
            riot_id: name.clone(),
            label: name,
            username: format!("extra{k}"),
            password: "not-a-real-password".into(),
            region: "EUW".into(),
            updated_at: now,
            stats: Some(RankStats { profile_icon: 29, level: 30 + k as u32, checked_at: now, mastery, ..Default::default() }),
            ..Default::default()
        });
    }
    let key = VaultKey::create("demo-password").unwrap();
    vault::write_file(&store::vault_file(&dir), &vault::encrypt(&c, &key).unwrap()).unwrap();
    // Goes to the separate demo credential namespace (LOLVAULT_DATA_DIR is set).
    store::remember_key(&key).unwrap();
}

/// Demo recent games, LP history over the last month and, for Diamond+, a decay bank.
#[cfg(test)]
fn demo_extras(i: usize, now: u64, mut s: RankStats) -> RankStats {
    let Some(solo) = s.solo.clone() else { return s };
    let mut seed = i as u64 * 7919 + 17;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    const CHAMPS: [u32; 8] = [157, 103, 222, 412, 64, 21, 99, 238];
    // One account with a short list, to show the layout with fewer games.
    s.form = (0..if i == 1 { 2 } else { 5 })
        .map(|g| {
            let duration = 1200 + rnd(900) as u32;
            vault::FormGame {
                match_id: format!("DEMO_{i}_{g}"),
                played_at: now - (g + 1) * 7200,
                win: rnd(2) == 0,
                remake: rnd(15) == 0,
                champion: CHAMPS[rnd(8) as usize],
                kills: rnd(12) as u32,
                deaths: rnd(9) as u32,
                assists: rnd(14) as u32,
                cs: duration / 60 * (5 + rnd(4) as u32),
                duration,
            }
        })
        .collect();
    // Walk back from the current rank: about 20 LP per game, a few games a day.
    let mut score = rank::score(&solo);
    let mut points = vec![vault::LpPoint { at: now, score }];
    let mut t = now;
    for _ in 0..40 {
        t -= 6 * 3600 + rnd(18 * 3600);
        score = (score - (rnd(45) as i32 - 20)).max(0);
        points.push(vault::LpPoint { at: t, score });
    }
    points.reverse();
    s.lp_history = points;
    if rank::decay_rules(&solo.tier).is_some() {
        s.decay = Some(vault::DecayBank { days: [2, 6, 20][i % 3], read_at: now - 3600 });
    }
    s
}

/// Demo champion mastery (made-up numbers), most points first.
#[cfg(test)]
fn demo_champs(i: usize) -> Vec<vault::ChampMastery> {
    let all: [&[(u32, u32, u64)]; 4] = [
        &[(103, 37, 412_530), (238, 18, 198_204), (99, 9, 87_410), (517, 7, 64_200), (84, 5, 38_900), (61, 4, 27_330), (412, 3, 18_020), (1, 2, 8_150)],
        &[(222, 14, 151_002), (21, 8, 72_995), (412, 5, 41_380), (51, 5, 39_870), (202, 4, 26_540), (99, 2, 9_300)],
        &[(64, 4, 28_115), (157, 2, 9_870), (103, 2, 7_420), (238, 1, 1_250)],
        &[(412, 52, 603_117), (99, 21, 230_455), (64, 11, 119_860), (89, 9, 91_300), (222, 6, 52_040), (25, 5, 40_115), (103, 3, 19_870), (157, 2, 11_200), (1, 1, 1_420)],
    ];
    all[i].iter().map(|&(champion, level, points)| vault::ChampMastery { champion, level, points }).collect()
}

/// Demo MMR estimates: above, below and about the rank shown.
#[cfg(test)]
fn demo_mmr(i: usize, now: u64) -> Option<vault::MmrEstimate> {
    let score = [2330, 1180, 0, 2380][i];
    (i != 2).then(|| vault::MmrEstimate { match_id: format!("EUW1_{i}"), queue: 420, played_at: now - 5_400, score, players: 9, win: i == 0, games: Vec::new() })
}

/// Renders the logo's disc (`logo_disc`) to assets/icon.ico (16–256 px) and
/// assets/icon.png. Run after changing the logo: `cargo test write_app_icon -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn write_app_icon() {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    let disc = logo_disc();
    let render = |size: u32| image::imageops::resize(&disc, size, size, image::imageops::FilterType::Lanczos3);
    let frames: Vec<IcoFrame> = [16, 20, 24, 32, 40, 48, 64, 128, 256]
        .into_iter()
        .map(|s| IcoFrame::as_png(render(s).as_raw(), s, s, image::ExtendedColorType::Rgba8).unwrap())
        .collect();
    IcoEncoder::new(std::fs::File::create("assets/icon.ico").unwrap()).encode_images(&frames).unwrap();
    render(256).save("assets/icon.png").unwrap();
}

/// A Ctrl+click this frame. The click's own modifiers count too, for when
/// Ctrl and the click reach the window together.
fn ctrl_clicked(i: &egui::InputState) -> bool {
    i.events.iter().any(|e| {
        matches!(e, egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. } if modifiers.command)
    }) || (i.modifiers.command && i.pointer.primary_clicked())
}

/// One option of a row of choices, such as the auto-lock times. Dimmed when not `enabled`.
fn choice_chip(ui: &mut egui::Ui, enabled: bool, selected: bool, text: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(12.5), Color32::PLACEHOLDER);
    let size = Vec2::new((galley.size().x + 24.0).max(56.0), 28.0);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let (fill, stroke, color) = match (selected, resp.hovered() && enabled) {
        (true, _) => (ACCENT.gamma_multiply(0.18), ACCENT, TEXT),
        (false, true) => (CHIP_HOVER, BORDER, TEXT),
        (false, false) => (CHIP, BORDER, MUTED),
    };
    let fade = if enabled { 1.0 } else { 0.45 };
    let p = ui.painter();
    p.rect(rect, egui::CornerRadius::same(8), fill.gamma_multiply(fade), egui::Stroke::new(1.0, stroke.gamma_multiply(fade)), egui::StrokeKind::Inside);
    p.galley(rect.center() - galley.size() / 2.0, galley, color.gamma_multiply(fade));
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// One numbered step of the setup guide, with a button that opens its page.
fn guide_step(ui: &mut egui::Ui, n: usize, text: &str, link: Option<(&str, &str)>) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 11.0, CHIP);
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, n.to_string(), egui::FontId::proportional(12.0), ACCENT);
        ui.vertical(|ui| {
            ui.label(RichText::new(text).color(TEXT));
            if let Some((label, url)) = link {
                if ui.add(secondary_button(&format!("{label} ↗"))).on_hover_text(url).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
        });
    });
    ui.add_space(6.0);
}
