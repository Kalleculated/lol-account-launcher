//! Rank and level, read either from the running League client (right after a
//! login, no key needed) or from Riot's public API with a personal key.

use crate::vault::{Rank, RankStats};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Value;
use std::time::{Duration, Instant};

/// What the client knows about the account that is logged in.
pub struct ClientInfo {
    pub riot_id: String,
    pub stats: RankStats,
}

fn agent(insecure_local: bool) -> ureq::Agent {
    let mut cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false);
    if insecure_local {
        // The League client serves 127.0.0.1 with a self-signed certificate.
        cfg = cfg.tls_config(ureq::tls::TlsConfig::builder().disable_verification(true).build());
    }
    cfg.build().into()
}

fn get_json(req: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<(u16, Value)> {
    let mut resp = req.call().map_err(|e| anyhow!("{e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| anyhow!("{e}"))?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

// ---------- League client ----------

/// Poll the League client until it reports the logged-in summoner. Stops early
/// once `current()` turns false (another login started).
pub fn from_client(timeout: Duration, now: u64, current: impl Fn() -> bool) -> Result<ClientInfo> {
    let agent = agent(true);
    let start = Instant::now();
    let mut last_err = anyhow!("League client did not start");
    while start.elapsed() < timeout && current() {
        match try_client(&agent, now) {
            Ok(info) => return Ok(info),
            Err(e) => last_err = e,
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Err(last_err)
}

fn try_client(agent: &ureq::Agent, now: u64) -> Result<ClientInfo> {
    let dir = crate::riot::league_dir().context("League client is not running")?;
    let lock = std::fs::read_to_string(dir.join("lockfile")).context("League client is still starting")?;
    let (port, password) = parse_lockfile(&lock).context("unreadable League lockfile")?;
    let auth = format!("Basic {}", B64.encode(format!("riot:{password}")));
    let get = |path: &str| -> Result<Value> {
        let (status, v) = get_json(agent.get(format!("https://127.0.0.1:{port}{path}")).header("Authorization", &auth))?;
        if status != 200 {
            bail!("League client answered {status} for {path}");
        }
        Ok(v)
    };
    let me = get("/lol-summoner/v1/current-summoner")?;
    // Ranked data arrives a moment after the summoner; give it time so a ranked
    // account is not shown as unranked.
    std::thread::sleep(Duration::from_secs(5));
    let ranked = get("/lol-ranked/v1/current-ranked-stats")?;
    parse_client(&me, &ranked, now)
}

/// `LeagueClient:pid:port:password:https`
pub fn parse_lockfile(s: &str) -> Option<(u16, String)> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    Some((parts[2].parse().ok()?, parts[3].to_string()))
}

pub fn parse_client(me: &Value, ranked: &Value, now: u64) -> Result<ClientInfo> {
    let name = me["gameName"].as_str().unwrap_or_default();
    let tag = me["tagLine"].as_str().unwrap_or_default();
    if name.is_empty() {
        bail!("League client has no summoner yet");
    }
    let queue = |q: &str| {
        let e = &ranked["queueMap"][q];
        rank_from(e["tier"].as_str(), e["division"].as_str(), &e["leaguePoints"], &e["wins"], &e["losses"])
    };
    Ok(ClientInfo {
        riot_id: if tag.is_empty() { name.to_string() } else { format!("{name}#{tag}") },
        stats: RankStats {
            level: me["summonerLevel"].as_u64().unwrap_or(0) as u32,
            profile_icon: me["profileIconId"].as_u64().unwrap_or(0) as u32,
            solo: queue("RANKED_SOLO_5x5"),
            flex: queue("RANKED_FLEX_SR"),
            puuid: me["puuid"].as_str().unwrap_or_default().to_string(),
            checked_at: now,
        },
    })
}

fn rank_from(tier: Option<&str>, division: Option<&str>, lp: &Value, wins: &Value, losses: &Value) -> Option<Rank> {
    let tier = tier.unwrap_or_default().trim().to_uppercase();
    if tier.is_empty() || tier == "NONE" || tier == "UNRANKED" {
        return None;
    }
    let apex = matches!(tier.as_str(), "MASTER" | "GRANDMASTER" | "CHALLENGER");
    let division = division.unwrap_or_default();
    Some(Rank {
        division: if apex || division == "NA" { String::new() } else { division.to_string() },
        tier,
        lp: lp.as_i64().unwrap_or(0) as i32,
        wins: wins.as_u64().unwrap_or(0) as u32,
        losses: losses.as_u64().unwrap_or(0) as u32,
    })
}

// ---------- Riot API ----------

/// Platform host for a region shown in the app.
pub fn platform(region: &str) -> Option<&'static str> {
    Some(match region {
        "EUW" => "euw1",
        "EUNE" => "eun1",
        "NA" => "na1",
        "KR" => "kr",
        "BR" => "br1",
        "LAN" => "la1",
        "LAS" => "la2",
        "OCE" => "oc1",
        "TR" => "tr1",
        "RU" => "ru",
        "JP" => "jp1",
        "SEA" => "sg2",
        "TW" => "tw2",
        "VN" => "vn2",
        "ME" => "me1",
        _ => return None,
    })
}

/// Regional host for the account (Riot ID) API.
fn regional(region: &str) -> &'static str {
    match region {
        "NA" | "BR" | "LAN" | "LAS" => "americas",
        "KR" | "JP" | "OCE" | "SEA" | "TW" | "VN" => "asia",
        _ => "europe",
    }
}

pub fn split_riot_id(id: &str) -> Option<(&str, &str)> {
    let (name, tag) = id.trim().rsplit_once('#')?;
    let (name, tag) = (name.trim(), tag.trim());
    (!name.is_empty() && !tag.is_empty()).then_some((name, tag))
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct Api {
    agent: ureq::Agent,
    key: String,
}

impl Api {
    pub fn new(key: &str) -> Self {
        Self { agent: agent(false), key: key.trim().to_string() }
    }

    fn get(&self, url: &str, what: &str) -> Result<Value> {
        let (status, v) = get_json(self.agent.get(url).header("X-Riot-Token", &self.key))?;
        match status {
            200 => Ok(v),
            401 | 403 => bail!("Riot API key is invalid or expired — paste a new one in Settings"),
            404 => bail!("{what} not found"),
            429 => bail!("Riot API rate limit — try again in a minute"),
            s => bail!("Riot API answered {s}"),
        }
    }

    /// Rank and level of one account. `puuid` may be empty (looked up from the Riot ID).
    pub fn stats(&self, region: &str, riot_id: &str, puuid: &str, now: u64) -> Result<RankStats> {
        let platform = platform(region).context("set the account's region first")?;
        let puuid = if puuid.is_empty() {
            let (name, tag) = split_riot_id(riot_id).context("Riot ID must look like Name#TAG")?;
            let url = format!(
                "https://{}.api.riotgames.com/riot/account/v1/accounts/by-riot-id/{}/{}",
                regional(region),
                encode(name),
                encode(tag)
            );
            let v = self.get(&url, &format!("Riot ID {riot_id}"))?;
            v["puuid"].as_str().context("no puuid in answer")?.to_string()
        } else {
            puuid.to_string()
        };
        let base = format!("https://{platform}.api.riotgames.com/lol");
        let summoner = self.get(&format!("{base}/summoner/v4/summoners/by-puuid/{puuid}"), &format!("{riot_id} on {region}"))?;
        let entries = self.get(&format!("{base}/league/v4/entries/by-puuid/{puuid}"), "ranked entries")?;
        Ok(parse_entries(&summoner, &entries, &puuid, now))
    }
}

pub fn parse_entries(summoner: &Value, entries: &Value, puuid: &str, now: u64) -> RankStats {
    let queue = |q: &str| {
        entries.as_array().and_then(|a| a.iter().find(|e| e["queueType"] == q)).and_then(|e| {
            rank_from(e["tier"].as_str(), e["rank"].as_str(), &e["leaguePoints"], &e["wins"], &e["losses"])
        })
    };
    RankStats {
        level: summoner["summonerLevel"].as_u64().unwrap_or(0) as u32,
        profile_icon: summoner["profileIconId"].as_u64().unwrap_or(0) as u32,
        solo: queue("RANKED_SOLO_5x5"),
        flex: queue("RANKED_FLEX_SR"),
        puuid: puuid.to_string(),
        checked_at: now,
    }
}

// ---------- display ----------

pub fn tier_name(tier: &str) -> String {
    let mut c = tier.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c.flat_map(|x| x.to_lowercase())).collect(),
        None => String::new(),
    }
}

/// "Gold II · 54 LP", "Master · 120 LP"
pub fn describe(r: &Rank) -> String {
    let mut s = tier_name(&r.tier);
    if !r.division.is_empty() {
        s.push(' ');
        s.push_str(&r.division);
    }
    format!("{s} · {} LP", r.lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lockfile() {
        assert_eq!(parse_lockfile("LeagueClient:1234:52437:abcDEF_12:https\n"), Some((52437, "abcDEF_12".into())));
        assert_eq!(parse_lockfile("garbage"), None);
    }

    #[test]
    fn client_answer() {
        let me = json!({"gameName": "Kalle", "tagLine": "EUW", "summonerLevel": 312, "puuid": "p-1", "profileIconId": 5432});
        let ranked = json!({"queueMap": {
            "RANKED_SOLO_5x5": {"tier": "GOLD", "division": "II", "leaguePoints": 54, "wins": 10, "losses": 8},
            "RANKED_FLEX_SR": {"tier": "", "division": "NA", "leaguePoints": 0},
        }});
        let info = parse_client(&me, &ranked, 99).unwrap();
        assert_eq!(info.riot_id, "Kalle#EUW");
        assert_eq!(info.stats.level, 312);
        assert_eq!(info.stats.profile_icon, 5432);
        assert_eq!(info.stats.puuid, "p-1");
        assert_eq!(info.stats.checked_at, 99);
        let solo = info.stats.solo.unwrap();
        assert_eq!(describe(&solo), "Gold II · 54 LP");
        assert_eq!((solo.wins, solo.losses), (10, 8));
        assert!(info.stats.flex.is_none());
        assert!(parse_client(&json!({}), &ranked, 1).is_err());
    }

    #[test]
    fn api_answer() {
        let summoner = json!({"summonerLevel": 77});
        let entries = json!([
            {"queueType": "RANKED_FLEX_SR", "tier": "MASTER", "rank": "I", "leaguePoints": 120, "wins": 1, "losses": 2},
        ]);
        let s = parse_entries(&summoner, &entries, "p", 5);
        assert_eq!(s.level, 77);
        assert!(s.solo.is_none());
        assert_eq!(describe(&s.flex.unwrap()), "Master · 120 LP");
    }

    #[test]
    fn riot_ids_and_hosts() {
        assert_eq!(split_riot_id(" Some Name #EUW "), Some(("Some Name", "EUW")));
        assert_eq!(split_riot_id("NoTag"), None);
        assert_eq!(split_riot_id("#EUW"), None);
        assert_eq!(encode("Some Name"), "Some%20Name");
        assert_eq!(encode("Ä"), "%C3%84");
        assert_eq!(platform("EUW"), Some("euw1"));
        assert_eq!(platform(""), None);
        assert_eq!(regional("KR"), "asia");
    }
}
