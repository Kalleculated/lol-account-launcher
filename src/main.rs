#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod riot;
mod store;

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, RichText, Stroke, Vec2};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use store::{Account, Data};

// Palette
const BG: Color32 = Color32::from_rgb(9, 14, 24);
const PANEL: Color32 = Color32::from_rgb(14, 22, 36);
const CARD: Color32 = Color32::from_rgb(20, 30, 48);
const CARD_HOVER: Color32 = Color32::from_rgb(26, 39, 61);
const BORDER: Color32 = Color32::from_rgb(40, 56, 82);
const GOLD: Color32 = Color32::from_rgb(214, 178, 106);
const TEAL: Color32 = Color32::from_rgb(38, 196, 180);
const TEXT: Color32 = Color32::from_rgb(226, 230, 238);
const MUTED: Color32 = Color32::from_rgb(130, 142, 162);
const DANGER: Color32 = Color32::from_rgb(222, 88, 88);

const REGIONS: &[&str] = &["EUW", "EUNE", "NA", "KR", "BR", "LAN", "LAS", "OCE", "TR", "RU", "JP", "SEA", "TW", "VN", "ME"];

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Busy(String),
    Ok(String),
    Err(String),
}

#[derive(Default)]
struct Form {
    id: Option<String>, // Some = editing
    label: String,
    username: String,
    password: String,
    show_password: bool,
    region: String,
    note: String,
    error: String,
}

struct App {
    data: Data,
    search: String,
    form: Option<Form>,
    show_settings: bool,
    confirm_delete: Option<String>,
    status: Arc<Mutex<Status>>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        apply_theme(&cc.egui_ctx);
        Self {
            data: Data::load(),
            search: String::new(),
            form: None,
            show_settings: false,
            confirm_delete: None,
            status: Arc::new(Mutex::new(Status::Idle)),
        }
    }

    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn set_status(&self, s: Status) {
        *self.status.lock().unwrap() = s;
    }

    fn save(&mut self) {
        if let Err(e) = self.data.save() {
            self.set_status(Status::Err(format!("Save failed: {e}")));
        }
    }

    fn start_login(&mut self, ctx: &egui::Context, id: &str) {
        let Some(acc) = self.data.accounts.iter_mut().find(|a| a.id == id) else { return };
        let password = match store::get_password(&acc.id) {
            Ok(p) => p,
            Err(e) => return self.set_status(Status::Err(format!("{e:#}"))),
        };
        acc.last_used = Some(store::now());
        let name = acc.label.clone();
        let req = riot::LoginRequest {
            username: acc.username.clone(),
            password,
            client_path: self.data.settings.riot_client_path.clone(),
            delay: Duration::from_secs_f32(self.data.settings.login_delay_secs),
            launch_league: self.data.settings.launch_league,
        };
        let close_after = self.data.settings.close_after_login;
        self.save();

        let status = self.status.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let set = |s: Status| {
                *status.lock().unwrap() = s;
                ctx.request_repaint();
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                riot::login(req, |msg| set(Status::Busy(msg.to_string())))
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
                    set(Status::Ok(format!("Logged in as {name}")));
                    if close_after {
                        std::thread::sleep(Duration::from_secs(2));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Err(e) => set(Status::Err(format!("{e:#}"))),
            }
        });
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
        if !f.password.is_empty() {
            if let Err(e) = store::set_password(&id, &f.password) {
                f.error = format!("{e:#}");
                return;
            }
        }
        let label = if f.label.trim().is_empty() { f.username.trim().to_string() } else { f.label.trim().to_string() };
        let acc = Account {
            id: id.clone(),
            label,
            username: f.username.trim().to_string(),
            region: f.region.clone(),
            note: f.note.trim().to_string(),
            last_used: None,
        };
        match self.data.accounts.iter_mut().find(|a| a.id == id) {
            Some(existing) => {
                let last = existing.last_used;
                *existing = Account { last_used: last, ..acc };
            }
            None => self.data.accounts.push(acc),
        }
        self.form = None;
        self.save();
    }

    fn delete(&mut self, id: &str) {
        store::delete_password(id);
        self.data.accounts.retain(|a| a.id != id);
        self.save();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let status = self.status();
        let busy = matches!(status, Status::Busy(_));

        // Header
        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(20, 16)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("ACCOUNT LAUNCHER").font(FontId::proportional(22.0)).color(GOLD).strong());
                        ui.label(RichText::new("League of Legends").color(MUTED).size(12.0));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(icon_button("⚙")).on_hover_text("Settings").clicked() {
                            self.show_settings = !self.show_settings;
                        }
                        if ui.add(primary_button("+  Add account")).clicked() {
                            self.form = Some(Form { region: "EUW".into(), ..Default::default() });
                        }
                    });
                });
            });

        // Status bar
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(20, 8)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot, text) = match &status {
                        Status::Idle => (MUTED, "Ready".to_string()),
                        Status::Busy(s) => (GOLD, s.clone()),
                        Status::Ok(s) => (TEAL, s.clone()),
                        Status::Err(s) => (DANGER, s.clone()),
                    };
                    if busy {
                        ui.add(egui::Spinner::new().size(12.0).color(GOLD));
                    } else {
                        ui.label(RichText::new("●").color(dot));
                    }
                    ui.label(RichText::new(text).color(TEXT).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{} accounts", self.data.accounts.len())).color(MUTED).size(12.0));
                    });
                });
            });

        // Account list
        let mut login_id = None;
        let mut edit_id = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("🔍  Search accounts…")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(12, 8)),
                );
                ui.add_space(14.0);

                if self.data.accounts.is_empty() {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No accounts yet").size(18.0).color(TEXT));
                        ui.add_space(4.0);
                        ui.label(RichText::new("Add one to get started.").color(MUTED));
                    });
                    return;
                }

                let q = self.search.to_lowercase();
                let mut accounts: Vec<&Account> = self
                    .data
                    .accounts
                    .iter()
                    .filter(|a| {
                        q.is_empty()
                            || a.label.to_lowercase().contains(&q)
                            || a.username.to_lowercase().contains(&q)
                            || a.region.to_lowercase().contains(&q)
                            || a.note.to_lowercase().contains(&q)
                    })
                    .collect();
                accounts.sort_by_key(|a| std::cmp::Reverse(a.last_used.unwrap_or(0)));

                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for acc in accounts {
                        match account_card(ui, acc, busy) {
                            CardAction::Login => login_id = Some(acc.id.clone()),
                            CardAction::Edit => edit_id = Some(acc.id.clone()),
                            CardAction::Delete => self.confirm_delete = Some(acc.id.clone()),
                            CardAction::None => {}
                        }
                        ui.add_space(10.0);
                    }
                });
            });

        if let Some(id) = login_id {
            self.start_login(&ctx, &id);
        }
        if let Some(id) = edit_id {
            if let Some(a) = self.data.accounts.iter().find(|a| a.id == id) {
                self.form = Some(Form {
                    id: Some(a.id.clone()),
                    label: a.label.clone(),
                    username: a.username.clone(),
                    region: a.region.clone(),
                    note: a.note.clone(),
                    ..Default::default()
                });
            }
        }

        self.form_window(&ctx);
        self.settings_window(&ctx);
        self.delete_window(&ctx);
    }
}

enum CardAction {
    None,
    Login,
    Edit,
    Delete,
}

fn account_card(ui: &mut egui::Ui, acc: &Account, busy: bool) -> CardAction {
    let mut action = CardAction::None;
    let id = ui.make_persistent_id(&acc.id);
    let hovered = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);

    let resp = egui::Frame::new()
        .fill(if hovered { CARD_HOVER } else { CARD })
        .stroke(Stroke::new(1.0, if hovered { GOLD.gamma_multiply(0.6) } else { BORDER }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Avatar
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(42.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 21.0, avatar_color(&acc.label));
                ui.painter().circle_stroke(rect.center(), 21.0, Stroke::new(1.5, GOLD.gamma_multiply(0.7)));
                let initial = acc.label.chars().next().unwrap_or('?').to_uppercase().to_string();
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, FontId::proportional(19.0), Color32::WHITE);
                ui.add_space(8.0);

                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&acc.label).size(16.0).color(TEXT).strong());
                        if !acc.region.is_empty() {
                            badge(ui, &acc.region);
                        }
                    });
                    let mut sub = acc.username.clone();
                    if !acc.note.is_empty() {
                        sub.push_str("  ·  ");
                        sub.push_str(&acc.note);
                    }
                    ui.label(RichText::new(sub).color(MUTED).size(12.5));
                    if let Some(t) = acc.last_used {
                        ui.label(RichText::new(format!("Last used {}", ago(t))).color(MUTED.gamma_multiply(0.8)).size(11.0));
                    }
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(icon_button("🗑")).on_hover_text("Delete").clicked() {
                        action = CardAction::Delete;
                    }
                    if ui.add(icon_button("✏")).on_hover_text("Edit").clicked() {
                        action = CardAction::Edit;
                    }
                    ui.add_space(4.0);
                    if ui.add_enabled(!busy, primary_button("▶  Login")).clicked() {
                        action = CardAction::Login;
                    }
                });
            });
        })
        .response;

    // Hover only — no click sense on the card, so it can't swallow button clicks.
    let now_hovered = ui.rect_contains_pointer(resp.rect);
    ui.ctx().data_mut(|d| d.insert_temp(id, now_hovered));
    action
}

impl App {
    fn form_window(&mut self, ctx: &egui::Context) {
        let Some(form) = self.form.as_mut() else { return };
        let editing = form.id.is_some();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;

        egui::Window::new(if editing { "Edit account" } else { "Add account" })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size([360.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                field_label(ui, "Display name");
                ui.add(text_input(&mut form.label).hint_text("e.g. Main, Smurf…"));
                field_label(ui, "Username");
                ui.add(text_input(&mut form.username));
                field_label(ui, if editing { "Password (leave empty to keep)" } else { "Password" });
                ui.horizontal(|ui| {
                    let w = ui.available_width() - 40.0;
                    ui.add_sized([w, 30.0], text_input(&mut form.password).password(!form.show_password));
                    if ui.add(icon_button(if form.show_password { "🙈" } else { "👁" })).clicked() {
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
                ui.add(text_input(&mut form.note).hint_text("optional"));

                if !form.error.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&form.error).color(DANGER));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Save")).clicked() {
                        save = true;
                    }
                    if ui.add(secondary_button("Cancel")).clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
            });

        if save {
            self.save_form();
        } else if cancel || !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.form = None;
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut changed = false;
        let s = &mut self.data.settings;
        egui::Window::new("Settings")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size([420.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                field_label(ui, "RiotClientServices.exe (empty = auto-detect)");
                changed |= ui
                    .add(text_input(&mut s.riot_client_path).hint_text(r"C:\Riot Games\Riot Client\RiotClientServices.exe"))
                    .changed();
                field_label(ui, "Delay before typing (raise if the login screen loads slowly)");
                changed |= ui.add(egui::Slider::new(&mut s.login_delay_secs, 0.5..=15.0).suffix(" s")).changed();
                ui.add_space(4.0);
                changed |= ui.checkbox(&mut s.launch_league, "Start League after login").changed();
                changed |= ui.checkbox(&mut s.close_after_login, "Close launcher after login").changed();
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Accounts: {}\nPasswords are stored in the system credential manager.",
                        store::data_dir().display()
                    ))
                    .color(MUTED)
                    .size(11.5),
                );
            });
        if changed {
            self.save();
        }
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_settings = false;
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete.clone() else { return };
        let name = self.data.accounts.iter().find(|a| a.id == id).map(|a| a.label.clone()).unwrap_or_default();
        let mut decision = None;
        egui::Window::new("Delete account")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("Delete \"{name}\" and its saved password?")).color(TEXT));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(DANGER).min_size(Vec2::new(90.0, 30.0))).clicked() {
                        decision = Some(true);
                    }
                    if ui.add(secondary_button("Cancel")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.delete(&id);
                self.confirm_delete = None;
            }
            Some(false) => self.confirm_delete = None,
            None => {}
        }
    }
}

// ---------- widgets & helpers ----------

fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(BG).strong())
        .fill(GOLD)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(96.0, 32.0))
}

fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(TEXT))
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(90.0, 32.0))
}

fn icon_button(icon: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(icon.to_string()).size(15.0).color(TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::splat(32.0))
}

fn text_input(s: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(s).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7))
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).color(MUTED).size(12.0));
}

fn badge(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(TEAL.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, TEAL.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(TEAL).size(10.5).strong());
        });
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

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = Color32::from_rgb(11, 18, 30);
    v.selection.bg_fill = GOLD.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, GOLD);
    v.hyperlink_color = TEAL;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(6);
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, GOLD.gamma_multiply(0.7));
    v.widgets.active.bg_stroke = Stroke::new(1.0, GOLD);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
    });
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Account Launcher")
            .with_inner_size([560.0, 640.0])
            .with_min_inner_size([460.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native("Account Launcher", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
