//! Profile links to stats sites (DPM, DeepLoL, U.GG, OP.GG, League of Graphs).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Site {
    Dpm,
    DeepLol,
    UGg,
    OpGg,
    LeagueOfGraphs,
}

pub const ALL: [Site; 5] = [Site::Dpm, Site::DeepLol, Site::UGg, Site::OpGg, Site::LeagueOfGraphs];

/// Which sites get a button on each account (Settings → Profile links).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkSettings {
    pub dpm: bool,
    pub deeplol: bool,
    pub ugg: bool,
    pub opgg: bool,
    pub leagueofgraphs: bool,
}

impl LinkSettings {
    pub fn get_mut(&mut self, site: Site) -> &mut bool {
        match site {
            Site::Dpm => &mut self.dpm,
            Site::DeepLol => &mut self.deeplol,
            Site::UGg => &mut self.ugg,
            Site::OpGg => &mut self.opgg,
            Site::LeagueOfGraphs => &mut self.leagueofgraphs,
        }
    }

    pub fn enabled(&self) -> impl Iterator<Item = Site> + '_ {
        let on = [self.dpm, self.deeplol, self.ugg, self.opgg, self.leagueofgraphs];
        ALL.into_iter().zip(on).filter(|(_, on)| *on).map(|(s, _)| s)
    }
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Site::Dpm => "DPM.LOL",
            Site::DeepLol => "DeepLoL",
            Site::UGg => "U.GG",
            Site::OpGg => "OP.GG",
            Site::LeagueOfGraphs => "League of Graphs",
        }
    }

    /// Domain used for the favicon.
    pub fn domain(self) -> &'static str {
        match self {
            Site::Dpm => "dpm.lol",
            Site::DeepLol => "deeplol.gg",
            Site::UGg => "u.gg",
            Site::OpGg => "op.gg",
            Site::LeagueOfGraphs => "leagueofgraphs.com",
        }
    }

    /// Fallback badge letter while the favicon loads (or if it can't).
    pub fn letter(self) -> &'static str {
        match self {
            Site::Dpm => "D",
            Site::DeepLol => "L",
            Site::UGg => "U",
            Site::OpGg => "O",
            Site::LeagueOfGraphs => "G",
        }
    }

    /// Profile page for `name#tag` on `region` ("EUW", "NA", …). None when the
    /// site needs a region the account doesn't have.
    pub fn profile_url(self, region: &str, name: &str, tag: &str) -> Option<String> {
        let id = format!("{}-{}", encode(name), encode(tag));
        let short = || short_region(region);
        Some(match self {
            Site::Dpm => format!("https://dpm.lol/{id}"),
            Site::DeepLol => format!("https://www.deeplol.gg/summoner/{}/{id}", short()?),
            Site::UGg => format!("https://u.gg/lol/profile/{}/{id}/overview", crate::rank::platform(region)?),
            Site::OpGg => format!("https://op.gg/lol/summoners/{}/{id}", short()?),
            Site::LeagueOfGraphs => {
                let r = match region {
                    "SEA" => "sg",
                    _ => short()?,
                };
                format!("https://www.leagueofgraphs.com/summoner/{r}/{id}")
            }
        })
    }
}

fn short_region(region: &str) -> Option<&'static str> {
    Some(match region {
        "EUW" => "euw",
        "EUNE" => "eune",
        "NA" => "na",
        "KR" => "kr",
        "BR" => "br",
        "LAN" => "lan",
        "LAS" => "las",
        "OCE" => "oce",
        "TR" => "tr",
        "RU" => "ru",
        "JP" => "jp",
        "SEA" => "sea",
        "TW" => "tw",
        "VN" => "vn",
        "ME" => "me",
        _ => return None,
    })
}

/// Percent-encode a URL path segment (UTF-8; unreserved characters kept).
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_spaces_and_unicode() {
        assert_eq!(encode("Hide on bush"), "Hide%20on%20bush");
        assert_eq!(encode("Ünï"), "%C3%9Cn%C3%AF");
        assert_eq!(encode("a-b.c_d~e"), "a-b.c_d~e");
    }

    #[test]
    fn builds_profile_urls() {
        let u = |s: Site, r| s.profile_url(r, "Maybach Express", "Dobby");
        assert_eq!(u(Site::Dpm, "EUW").unwrap(), "https://dpm.lol/Maybach%20Express-Dobby");
        assert_eq!(u(Site::DeepLol, "EUW").unwrap(), "https://www.deeplol.gg/summoner/euw/Maybach%20Express-Dobby");
        assert_eq!(u(Site::UGg, "EUNE").unwrap(), "https://u.gg/lol/profile/eun1/Maybach%20Express-Dobby/overview");
        assert_eq!(u(Site::OpGg, "NA").unwrap(), "https://op.gg/lol/summoners/na/Maybach%20Express-Dobby");
        assert_eq!(u(Site::LeagueOfGraphs, "SEA").unwrap(), "https://www.leagueofgraphs.com/summoner/sg/Maybach%20Express-Dobby");
        // No region: only DPM works.
        assert!(u(Site::Dpm, "").is_some());
        assert!(ALL[1..].iter().all(|s| u(*s, "").is_none()));
    }

    #[test]
    fn enabled_keeps_site_order() {
        let mut l = LinkSettings::default();
        assert_eq!(l.enabled().count(), 0);
        *l.get_mut(Site::OpGg) = true;
        *l.get_mut(Site::Dpm) = true;
        assert_eq!(l.enabled().collect::<Vec<_>>(), [Site::Dpm, Site::OpGg]);
    }
}
