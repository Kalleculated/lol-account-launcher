//! Summoner icons and rank crests, fetched once from CommunityDragon (which
//! mirrors the League client's images) plus stats-site favicons, cached on
//! disk and kept as textures.

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

const CDRAGON: &str = "https://raw.communitydragon.org/latest/plugins";

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Icon {
    /// Summoner icon by id.
    Profile(u32),
    /// Small rank crest: "gold", "emerald", … or "unranked".
    Crest(String),
    /// Favicon of a stats site, by domain.
    Site(&'static str),
    /// Champion square icon by id.
    Champion(u32),
}

impl Icon {
    fn file(&self) -> String {
        match self {
            Icon::Profile(id) => format!("profile-{id}.jpg"),
            Icon::Crest(t) => format!("crest-{t}.svg"),
            Icon::Site(d) => format!("site-{d}.png"),
            Icon::Champion(id) => format!("champion-{id}.png"),
        }
    }

    fn url(&self) -> String {
        match self {
            Icon::Profile(id) => {
                format!("{CDRAGON}/rcp-be-lol-game-data/global/default/v1/profile-icons/{id}.jpg")
            }
            Icon::Site(d) => format!("https://www.google.com/s2/favicons?domain={d}&sz=64"),
            Icon::Champion(id) => format!("{CDRAGON}/rcp-be-lol-game-data/global/default/v1/champion-icons/{id}.png"),
            Icon::Crest(t) => {
                format!("{CDRAGON}/rcp-fe-lol-static-assets/global/default/images/ranked-mini-crests/{t}.svg")
            }
        }
    }
}

type Loaded = Arc<Mutex<Vec<(Icon, Option<ColorImage>)>>>;

pub struct Icons {
    dir: PathBuf,
    textures: HashMap<Icon, TextureHandle>,
    /// Requested (loading, or failed — failures are not retried until restart).
    requested: HashSet<Icon>,
    loaded: Loaded,
}

impl Icons {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, textures: HashMap::new(), requested: HashSet::new(), loaded: Arc::default() }
    }

    /// The texture if it is ready; otherwise starts loading it and returns None.
    pub fn get(&mut self, ctx: &egui::Context, icon: Icon) -> Option<&TextureHandle> {
        for (i, img) in std::mem::take(&mut *self.loaded.lock().unwrap()) {
            if let Some(img) = img {
                let tex = ctx.load_texture(i.file(), img, TextureOptions::LINEAR);
                self.textures.insert(i, tex);
            }
        }
        if !self.textures.contains_key(&icon) && self.requested.insert(icon.clone()) {
            let (dir, loaded, ctx, icon) = (self.dir.clone(), self.loaded.clone(), ctx.clone(), icon.clone());
            std::thread::spawn(move || {
                let img = load(&dir, &icon);
                loaded.lock().unwrap().push((icon, img));
                ctx.request_repaint();
            });
        }
        self.textures.get(&icon)
    }
}

fn load(dir: &PathBuf, icon: &Icon) -> Option<ColorImage> {
    let path = dir.join(icon.file());
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            let b = fetch(&icon.url())?;
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(&path, &b);
            b
        }
    };
    let img = decode(icon, &bytes);
    if img.is_none() {
        let _ = std::fs::remove_file(&path); // bad cache entry: fetch again next start
    }
    img
}

fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
    let mut resp = agent.get(url).call().ok()?;
    resp.body_mut().with_config().limit(5 * 1024 * 1024).read_to_vec().ok()
}

/// Profile icons are scaled to 96 px; crests are rendered at 48 px.
pub fn decode(icon: &Icon, bytes: &[u8]) -> Option<ColorImage> {
    match icon {
        Icon::Site(_) => {
            let img = image::load_from_memory(bytes).ok()?;
            let img = img.resize_exact(32, 32, image::imageops::FilterType::Triangle).to_rgba8();
            Some(ColorImage::from_rgba_unmultiplied([32, 32], img.as_raw()))
        }
        Icon::Champion(_) => {
            let img = image::load_from_memory(bytes).ok()?;
            let img = img.resize_exact(48, 48, image::imageops::FilterType::Triangle).to_rgba8();
            Some(ColorImage::from_rgba_unmultiplied([48, 48], img.as_raw()))
        }
        Icon::Profile(_) => {
            let img = image::load_from_memory(bytes).ok()?;
            let img = img.resize_exact(96, 96, image::imageops::FilterType::Triangle).to_rgba8();
            Some(ColorImage::from_rgba_unmultiplied([96, 96], img.as_raw()))
        }
        Icon::Crest(_) => {
            let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
            const PX: u32 = 48;
            let mut pixmap = resvg::tiny_skia::Pixmap::new(PX, PX)?;
            let size = tree.size();
            let scale = (PX as f32 / size.width()).min(PX as f32 / size.height());
            let dx = (PX as f32 - size.width() * scale) / 2.0;
            let dy = (PX as f32 - size.height() * scale) / 2.0;
            let t = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
            resvg::render(&tree, t, &mut pixmap.as_mut());
            Some(ColorImage::from_rgba_premultiplied([PX as usize, PX as usize], pixmap.data()))
        }
    }
}

/// Crest name for a tier ("GOLD" → "gold"); empty tier → "unranked".
pub fn crest(tier: &str) -> Icon {
    let t = tier.trim().to_lowercase();
    Icon::Crest(if t.is_empty() { "unranked".into() } else { t })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crest_names() {
        assert!(crest("EMERALD") == Icon::Crest("emerald".into()));
        assert!(crest("") == Icon::Crest("unranked".into()));
    }

    /// Fetches real images from CommunityDragon: `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn fetch_and_decode_real_icons() {
        for icon in [crest("EMERALD"), crest(""), crest("CHALLENGER"), Icon::Profile(29), Icon::Champion(157)] {
            let bytes = fetch(&icon.url()).unwrap_or_else(|| panic!("fetch {}", icon.url()));
            let img = decode(&icon, &bytes).expect("decode");
            assert!(img.pixels().iter().any(|p| p.a() > 0), "image is empty: {}", icon.file());
        }
    }
}
