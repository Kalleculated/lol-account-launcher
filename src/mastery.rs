//! Champion mastery summed over every account: the totals page behind the trophy button.

use crate::vault::VaultAccount;
use crate::{
    ACCENT, App, BORDER, CARD, CARD_HOVER, GOLD, MUTED, TEAL, TEXT, esc_pressed, icons, page_title, thousands,
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, RichText, Stroke, Vec2};
use std::collections::HashMap;

#[derive(Default)]
pub struct MasteryUi {
    pub search: String,
    pub sort: MasterySort,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum MasterySort {
    #[default]
    Points,
    Level,
    Accounts,
    Name,
}

impl MasterySort {
    const ALL: [MasterySort; 4] = [Self::Points, Self::Level, Self::Accounts, Self::Name];

    fn label(self) -> &'static str {
        match self {
            Self::Points => "Most points",
            Self::Level => "Level",
            Self::Accounts => "Most accounts",
            Self::Name => "Name",
        }
    }
}

/// One champion over all accounts.
#[derive(Debug, PartialEq)]
pub struct ChampTotal {
    pub champion: u32,
    pub points: u64,
    /// The level all accounts' points together would reach on one account (see
    /// [`level_for_points`]), or the highest level on any one account if that is higher.
    pub level: u32,
    /// (index into the account list, level, points), most points first.
    pub per_account: Vec<(usize, u32, u64)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Totals {
    pub champs: Vec<ChampTotal>,
    pub points: u64,
    /// Sum of every champion level on every account (Riot's mastery score, added up).
    pub score: u64,
    /// Accounts that have mastery data.
    pub counted: usize,
}

/// The mastery level `points` reach on one account, by Riot's thresholds since patch 14.10:
/// 1,800 for level 2 up to 75,600 for level 10, then 11,000 more for each level after that.
/// Marks of Mastery, which the game also asks for from level 5 on, are left out: they can't be
/// added up across accounts.
pub fn level_for_points(points: u64) -> u32 {
    const TOTALS: [u64; 9] = [1_800, 6_000, 12_600, 21_600, 31_600, 42_600, 53_600, 64_600, 75_600];
    if points == 0 {
        return 0;
    }
    match TOTALS.iter().position(|&need| points < need) {
        Some(below) => below as u32 + 1,
        None => 10 + ((points - 75_600) / 11_000) as u32,
    }
}

/// Sums the mastery of `accounts`; champions come out with the most points first.
pub fn totals(accounts: &[&VaultAccount]) -> Totals {
    let mut by_champ: HashMap<u32, ChampTotal> = HashMap::new();
    let mut t = Totals::default();
    for (i, acc) in accounts.iter().enumerate() {
        let list = acc.stats.as_ref().map_or(&[][..], |s| &s.mastery[..]);
        if list.is_empty() {
            continue;
        }
        t.counted += 1;
        // Mastery saved before game-mode copies were left out may still hold some.
        for m in list.iter().filter(|m| crate::rank::is_champion(m.champion)) {
            t.points += m.points;
            t.score += u64::from(m.level);
            let c = by_champ.entry(m.champion).or_insert(ChampTotal { champion: m.champion, points: 0, level: 0, per_account: Vec::new() });
            c.points += m.points;
            c.level = c.level.max(m.level);
            c.per_account.push((i, m.level, m.points));
        }
    }
    t.champs = by_champ.into_values().collect();
    for c in &mut t.champs {
        c.per_account.sort_by(|a, b| b.2.cmp(&a.2));
        // Levels carried over from before Riot's 2024 rework can sit above what the points give.
        c.level = c.level.max(level_for_points(c.points));
    }
    t.champs.sort_by(|a, b| b.points.cmp(&a.points).then(a.champion.cmp(&b.champion)));
    t
}

/// Champions in the game. The list also holds game-mode copies (ids 60001 and up), which
/// mastery never uses.
fn playable(names: &HashMap<u32, String>) -> usize {
    names.keys().filter(|&&id| id < 10_000).count()
}

/// Colour of an account in the bars and the legend.
fn account_color(i: usize) -> Color32 {
    const PALETTE: [Color32; 8] = [
        ACCENT,
        TEAL,
        GOLD,
        Color32::from_rgb(232, 120, 170),
        Color32::from_rgb(90, 165, 240),
        Color32::from_rgb(240, 150, 80),
        Color32::from_rgb(170, 120, 240),
        Color32::from_rgb(120, 210, 220),
    ];
    match PALETTE.get(i) {
        Some(&c) => c,
        // Past the palette: spread hues by the golden angle so neighbours differ.
        None => {
            let hue = (0.13 + i as f32 * 0.381_966).fract();
            let value = if i % 2 == 0 { 0.92 } else { 0.72 };
            egui::ecolor::Hsva::new(hue, 0.55, value, 1.0).into()
        }
    }
}

/// Name and tag of an account as the list shows it, without the tag.
fn short_name(acc: &VaultAccount) -> &str {
    crate::rank::split_riot_id(&acc.riot_id).map_or(acc.display_name(), |(n, _)| n)
}

impl App {
    pub(crate) fn mastery_page(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let back = page_title(ui, "Champion mastery");
        if back || esc_pressed(&ctx) {
            self.mastery_ui = None;
            return;
        }
        let accounts: Vec<&VaultAccount> = self.vault.live().collect();
        let t = totals(&accounts);
        let names = self.icons.champion_names(&ctx);
        let mut min_level = self.settings.mastery_min_level;
        let Some(mu) = self.mastery_ui.as_mut() else { return };

        if t.counted == 0 {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No mastery yet").size(16.0).color(TEXT).strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Mastery comes with the rank: refresh ranks with a Riot API key (Settings → Riot API), \
                         or log in with \"Start League after login\" on.",
                    )
                    .color(MUTED),
                );
            });
            return;
        }

        // Tiles: the sums.
        let tiles = [
            ("Mastery points", thousands(t.points), "all champions, all accounts".to_string()),
            ("Mastery score", thousands(t.score), "all champion levels added".to_string()),
            (
                "Champions played",
                t.champs.len().to_string(),
                if names.is_empty() { "with mastery points".to_string() } else { format!("of {} champions", playable(&names)) },
            ),
            ("Accounts", format!("{} of {}", t.counted, accounts.len()), "with mastery data".to_string()),
        ];
        let gap = 10.0;
        let per_row = if ui.available_width() >= 620.0 { 4 } else { 2 };
        let tile_w = (ui.available_width() - gap * (per_row - 1) as f32) / per_row as f32;
        for row in tiles.chunks(per_row) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (label, value, sub) in row {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(tile_w, 82.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect(rect, CornerRadius::same(10), CARD, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                    let x = rect.left() + 14.0;
                    p.text(egui::pos2(x, rect.top() + 12.0), egui::Align2::LEFT_TOP, *label, FontId::proportional(11.5), MUTED);
                    p.text(egui::pos2(x, rect.top() + 29.0), egui::Align2::LEFT_TOP, value, FontId::proportional(21.0), TEXT);
                    p.text(egui::pos2(x, rect.bottom() - 11.0), egui::Align2::LEFT_BOTTOM, sub, FontId::proportional(10.5), MUTED);
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }

        // Legend: which colour is which account in the bars.
        // Each entry is one widget, so the row wraps instead of widening the page.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
            for (i, acc) in accounts.iter().enumerate() {
                let has = acc.stats.as_ref().is_some_and(|s| !s.mastery.is_empty());
                let galley = ui.painter().layout_no_wrap(short_name(acc).to_string(), FontId::proportional(12.0), if has { TEXT } else { MUTED });
                let (rect, r) = ui.allocate_exact_size(Vec2::new(14.0 + galley.size().x, galley.size().y.max(12.0)), egui::Sense::hover());
                ui.painter().circle_filled(egui::pos2(rect.left() + 4.5, rect.center().y), 4.0, if has { account_color(i) } else { BORDER });
                ui.painter().galley(egui::pos2(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0), galley, TEXT);
                if !has {
                    r.on_hover_text("No mastery data yet: refresh ranks, or log in once");
                }
            }
        });
        ui.add_space(10.0);

        // Search and sort.
        ui.horizontal(|ui| {
            let search = ui.add(
                egui::TextEdit::singleline(&mut mu.search)
                    .hint_text("Search champions…")
                    .desired_width((ui.available_width() - 334.0).max(120.0))
                    .margin(Margin::symmetric(12, 8)),
            );
            ui.add_space(4.0);
            ui.spacing_mut().interact_size.y = search.rect.height();
            let level_label = |l: u32| if l == 0 { "Mastery: all".to_string() } else { format!("Mastery: {l}+") };
            egui::ComboBox::from_id_salt("mastery-min-level")
                .selected_text(RichText::new(level_label(min_level)).color(TEXT))
                .width(132.0)
                .show_ui(ui, |ui| {
                    for l in [0, 2, 3, 4, 5, 7, 10, 15, 20, 30, 50] {
                        ui.selectable_value(&mut min_level, l, level_label(l));
                    }
                })
                .response
                .on_hover_text("List only champions at this mastery level or higher, with the points of all accounts added up");
            egui::ComboBox::from_id_salt("mastery-sort")
                .selected_text(RichText::new(format!("Sort: {}", mu.sort.label())).color(TEXT))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for by in MasterySort::ALL {
                        ui.selectable_value(&mut mu.sort, by, by.label());
                    }
                });
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                search.request_focus();
            }
        });
        let (search, sort) = (mu.search.trim().to_string(), mu.sort);
        if min_level != self.settings.mastery_min_level {
            self.settings.mastery_min_level = min_level;
            self.save_settings();
        }

        let name_of = |id: u32| names.get(&id).cloned().unwrap_or_else(|| format!("Champion {id}"));
        let q = search.to_lowercase();
        let shown_levels = t.champs.iter().filter(|c| c.level >= min_level).count();
        if shown_levels < t.champs.len() {
            ui.add_space(2.0);
            ui.label(
                RichText::new(format!(
                    "{shown_levels} of {} champions at mastery {min_level} or higher",
                    t.champs.len()
                ))
                .size(11.5)
                .color(MUTED),
            );
        }
        ui.add_space(8.0);
        let mut rows: Vec<(usize, &ChampTotal, String)> = t
            .champs
            .iter()
            .enumerate()
            .map(|(place, c)| (place + 1, c, name_of(c.champion)))
            .filter(|(_, c, n)| c.level >= min_level && (q.is_empty() || n.to_lowercase().contains(&q)))
            .collect();
        match sort {
            MasterySort::Points => {}
            MasterySort::Level => rows.sort_by(|a, b| b.1.level.cmp(&a.1.level).then(b.1.points.cmp(&a.1.points))),
            MasterySort::Accounts => {
                rows.sort_by(|a, b| b.1.per_account.len().cmp(&a.1.per_account.len()).then(b.1.points.cmp(&a.1.points)))
            }
            MasterySort::Name => rows.sort_by(|a, b| a.2.to_lowercase().cmp(&b.2.to_lowercase())),
        }
        let max_points = t.champs.first().map_or(1, |c| c.points.max(1));

        if rows.is_empty() {
            let msg = match (search.is_empty(), min_level) {
                (true, _) => format!("No champion has mastery {min_level} or higher yet. Pick a lower level above."),
                (false, 0) => format!("No champion matches \"{search}\""),
                (false, _) => format!("No champion matches \"{search}\" at mastery {min_level} or higher"),
            };
            ui.label(RichText::new(msg).color(MUTED));
            return;
        }
        // A solid bar takes its own room, only while it shows, so rows line up with the tiles.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 50.0, rows.len(), |ui, range| {
            for (place, c, name) in &rows[range] {
                champ_row(ui, &mut self.icons, &accounts, *place, c, name, max_points);
            }
        });
    }
}

/// One champion: place, icon, name, a bar split by account, total points and combined level.
fn champ_row(
    ui: &mut egui::Ui,
    icons: &mut icons::Icons,
    accounts: &[&VaultAccount],
    place: usize,
    c: &ChampTotal,
    name: &str,
    max_points: u64,
) {
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 50.0), egui::Sense::hover());
    let rect = outer.shrink2(Vec2::new(0.0, 3.0));
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();
    p.rect(rect, CornerRadius::same(8), if resp.hovered() { CARD_HOVER } else { CARD }, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
    let cy = rect.center().y;
    let mut x = rect.left() + 10.0;

    p.text(egui::pos2(x + 16.0, cy), egui::Align2::CENTER_CENTER, place.to_string(), FontId::proportional(12.0), MUTED);
    x += 38.0;
    let icon = egui::Rect::from_min_size(egui::pos2(x, cy - 16.0), Vec2::splat(32.0));
    match icons.get(&ctx, icons::Icon::Champion(c.champion)).cloned() {
        Some(tex) => {
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex)).corner_radius(7).paint_at(ui, icon);
        }
        None => {
            p.rect_filled(icon, CornerRadius::same(7), BORDER);
        }
    }
    x += 44.0;
    let accounts_n = c.per_account.len();
    let name_w = 150.0;
    p.text(egui::pos2(x, cy - 2.0), egui::Align2::LEFT_BOTTOM, name, FontId::proportional(14.0), TEXT);
    let sub = if accounts_n == 1 { "1 account".to_string() } else { format!("{accounts_n} accounts") };
    p.text(egui::pos2(x, cy + 2.0), egui::Align2::LEFT_TOP, sub, FontId::proportional(11.0), MUTED);
    x += name_w;

    // Right side: combined level pill, then total points.
    let right = rect.right() - 12.0;
    let level = format!("Mastery {}", c.level);
    let galley = p.layout_no_wrap(level, FontId::proportional(11.0), TEXT);
    // Fixed width, so points line up in one column.
    let pill_w = (galley.size().x + 14.0).max(84.0);
    let pill = egui::Rect::from_min_size(egui::pos2(right - pill_w, cy - 10.0), Vec2::new(pill_w, 20.0));
    let pill_col = if c.level >= 10 { GOLD } else { MUTED };
    p.rect(pill, CornerRadius::same(10), pill_col.gamma_multiply(0.12), Stroke::new(1.0, pill_col.gamma_multiply(0.5)), egui::StrokeKind::Inside);
    p.galley(pill.center() - galley.size() / 2.0, galley, if c.level >= 10 { GOLD } else { TEXT });
    let points_right = pill.left() - 14.0;
    p.text(egui::pos2(points_right, cy), egui::Align2::RIGHT_CENTER, thousands(c.points), FontId::proportional(14.0), TEXT);

    // The bar, split into one segment per account, when there is room for it.
    let bar_left = x + 8.0;
    let bar_right = points_right - 90.0;
    if bar_right - bar_left >= 60.0 {
        let bar = egui::Rect::from_min_max(egui::pos2(bar_left, cy - 4.0), egui::pos2(bar_right, cy + 4.0));
        p.rect_filled(bar, CornerRadius::same(4), BORDER);
        let full = bar.width() * (c.points as f32 / max_points as f32);
        let mut sx = bar.left();
        let n = c.per_account.len();
        for (k, &(i, _, pts)) in c.per_account.iter().enumerate() {
            let w = full * pts as f32 / c.points.max(1) as f32;
            if w <= 0.0 {
                continue;
            }
            let seg = egui::Rect::from_min_max(egui::pos2(sx, bar.top()), egui::pos2(sx + w, bar.bottom()));
            let round = |first: bool, last: bool| CornerRadius {
                nw: if first { 4 } else { 0 },
                sw: if first { 4 } else { 0 },
                ne: if last { 4 } else { 0 },
                se: if last { 4 } else { 0 },
            };
            p.rect_filled(seg, round(k == 0, k + 1 == n), account_color(i));
            sx += w;
        }
    }

    resp.on_hover_ui(|ui| {
        ui.label(RichText::new(name).strong().color(TEXT));
        egui::Grid::new("mastery-breakdown").num_columns(3).spacing([14.0, 4.0]).show(ui, |ui| {
            for &(i, lvl, pts) in &c.per_account {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, account_color(i));
                    ui.label(short_name(accounts[i]));
                });
                ui.label(RichText::new(format!("Mastery {lvl}")).color(MUTED));
                ui.label(thousands(pts));
                ui.end_row();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{ChampMastery, RankStats};

    fn acc(mastery: &[(u32, u32, u64)]) -> VaultAccount {
        VaultAccount {
            stats: Some(RankStats {
                mastery: mastery.iter().map(|&(champion, level, points)| ChampMastery { champion, level, points }).collect(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn sums_points_levels_and_champions() {
        let a = acc(&[(1, 10, 100_000), (2, 3, 20_000)]);
        let b = acc(&[(2, 7, 90_000), (3, 1, 500)]);
        let none = VaultAccount::default();
        let t = totals(&[&a, &none, &b]);
        assert_eq!(t.counted, 2);
        assert_eq!(t.points, 210_500);
        assert_eq!(t.score, 21);
        assert_eq!(t.champs.iter().map(|c| c.champion).collect::<Vec<_>>(), [2, 1, 3]);
        let two = &t.champs[0];
        // 110,000 points together reach level 13, above either account's own level.
        assert_eq!((two.points, two.level), (110_000, 13));
        // An account's own level stays when the points alone give less.
        assert_eq!(t.champs.iter().find(|c| c.champion == 3).unwrap().level, 1);
        // Most points first, with the account's place in the list.
        assert_eq!(two.per_account, [(2, 7, 90_000), (0, 3, 20_000)]);
    }

    #[test]
    fn levels_follow_riots_point_thresholds() {
        let cases = [
            (0, 0),
            (1, 1),
            (1_799, 1),
            (1_800, 2),
            (21_599, 4),
            (21_600, 5),
            (42_600, 7),
            (75_599, 9),
            (75_600, 10),
            (86_599, 10),
            (86_600, 11),
            (1_000_000, 94),
        ];
        for (points, level) in cases {
            assert_eq!(level_for_points(points), level, "{points} points");
        }
    }

    #[test]
    fn game_mode_copies_are_not_counted() {
        // 60001 is a game-mode copy of Annie (id 1).
        let a = acc(&[(1, 5, 50_000), (60001, 3, 9_000)]);
        let t = totals(&[&a]);
        assert_eq!(t.champs.len(), 1);
        assert_eq!((t.points, t.score), (50_000, 5));
    }

    #[test]
    fn no_data_means_nothing_counted() {
        let t = totals(&[&VaultAccount::default()]);
        assert_eq!(t, Totals::default());
    }
}
