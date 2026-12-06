//! Rank and level, read either from the running League client (right after a
//! login, no key needed) or from Riot's public API with a personal key.

use crate::vault::{MmrEstimate, Rank, RankStats};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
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
            mmr: None,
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
    /// When recent requests went out, to stay under the development key's
    /// limits (20 per second, 100 per 2 minutes).
    sent: Mutex<VecDeque<Instant>>,
    /// League entries already fetched in this run, by puuid (duo partners share lobbies).
    entries: Mutex<HashMap<String, Value>>,
}

impl Api {
    pub fn new(key: &str) -> Self {
        Self { agent: agent(false), key: key.trim().to_string(), sent: Mutex::default(), entries: Mutex::default() }
    }

    /// Wait until one more request fits the rate limits.
    fn throttle(&self) {
        const LIMITS: [(Duration, usize); 2] = [(Duration::from_secs(1), 18), (Duration::from_secs(121), 95)];
        loop {
            let mut sent = self.sent.lock().unwrap();
            let now = Instant::now();
            while sent.front().is_some_and(|t| now.duration_since(*t) > LIMITS[1].0) {
                sent.pop_front();
            }
            let wait = LIMITS
                .iter()
                .filter_map(|&(window, max)| {
                    let recent: Vec<_> = sent.iter().filter(|t| now.duration_since(**t) < window).collect();
                    (recent.len() >= max).then(|| window.saturating_sub(now.duration_since(*recent[recent.len() - max])))
                })
                .max();
            match wait {
                None => {
                    sent.push_back(now);
                    return;
                }
                Some(w) => {
                    drop(sent);
                    std::thread::sleep(w + Duration::from_millis(50));
                }
            }
        }
    }

    fn get(&self, url: &str, what: &str) -> Result<Value> {
        for attempt in 0..2 {
            self.throttle();
            let mut resp = self.agent.get(url).header("X-Riot-Token", &self.key).call().map_err(|e| anyhow!("{e}"))?;
            let status = resp.status().as_u16();
            if status == 429 && attempt == 0 {
                // Someone else used the key too: wait as long as Riot asks (up to 2 minutes).
                let secs = resp.headers().get("Retry-After").and_then(|v| v.to_str().ok()?.trim().parse().ok()).unwrap_or(10u64);
                std::thread::sleep(Duration::from_secs(secs.min(120) + 1));
                continue;
            }
            let text = resp.body_mut().read_to_string().map_err(|e| anyhow!("{e}"))?;
            return match status {
                200 => Ok(serde_json::from_str(&text).unwrap_or(Value::Null)),
                401 | 403 => bail!("Riot API key is invalid or expired — paste a new one in Settings"),
                404 => bail!("{what} not found"),
                429 => bail!("Riot API rate limit — try again in a minute"),
                s => bail!("Riot API answered {s}"),
            };
        }
        unreachable!()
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

    /// League entries of any player, cached for the life of this `Api`.
    fn entries_of(&self, platform: &str, puuid: &str) -> Result<Value> {
        if let Some(v) = self.entries.lock().unwrap().get(puuid) {
            return Ok(v.clone());
        }
        let v = self.get(&format!("https://{platform}.api.riotgames.com/lol/league/v4/entries/by-puuid/{puuid}"), "ranked entries")?;
        self.entries.lock().unwrap().insert(puuid.to_string(), v.clone());
        Ok(v)
    }

    /// Estimated MMR from the account's last ranked game. When no newer game
    /// was played than the one `prev` came from, `prev` is kept (one request).
    pub fn mmr(&self, region: &str, puuid: &str, prev: Option<&MmrEstimate>) -> Result<Option<MmrEstimate>> {
        let platform = platform(region).context("set the account's region first")?;
        let base = format!("https://{}.api.riotgames.com/lol/match/v5/matches", match_host(region));
        let ids = self.get(&format!("{base}/by-puuid/{puuid}/ids?type=ranked&start=0&count=1"), "match history")?;
        let Some(id) = ids.as_array().and_then(|a| a.first()).and_then(|v| v.as_str()) else {
            return Ok(prev.cloned());
        };
        if let Some(p) = prev.filter(|p| p.match_id == id) {
            return Ok(Some(p.clone()));
        }
        let game = self.get(&format!("{base}/{id}"), "last ranked game")?;
        let queue = game["info"]["queueId"].as_u64().unwrap_or(0) as u32;
        let mut scores = Vec::new();
        for other in lobby(&game, puuid) {
            match self.entries_of(platform, other) {
                Ok(entries) => scores.extend(lobby_score(&entries, queue)),
                Err(e) if e.to_string().ends_with("not found") => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Some(estimate(id, &game, puuid, &scores)))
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
        mmr: None,
    }
}


// ---------- MMR estimate ----------

/// Regional host for match-v5 (differs from account-v1 for OCE and SEA).
fn match_host(region: &str) -> &'static str {
    match region {
        "NA" | "BR" | "LAN" | "LAS" => "americas",
        "KR" | "JP" => "asia",
        "OCE" | "SEA" | "TW" | "VN" => "sea",
        _ => "europe",
    }
}

/// The other players of a match (puuids), without `me` and bots.
fn lobby<'a>(game: &'a Value, me: &str) -> Vec<&'a str> {
    game["info"]["participants"]
        .as_array()
        .map(|ps| ps.iter().filter_map(|p| p["puuid"].as_str()).filter(|p| *p != me && !p.is_empty() && *p != "BOT").collect())
        .unwrap_or_default()
}

/// A player's rank as a score, preferring the queue the game was played in.
fn lobby_score(entries: &Value, queue: u32) -> Option<i32> {
    let (first, second) = if queue == 440 { ("RANKED_FLEX_SR", "RANKED_SOLO_5x5") } else { ("RANKED_SOLO_5x5", "RANKED_FLEX_SR") };
    let find = |q: &str| {
        entries.as_array()?.iter().find(|e| e["queueType"] == q).and_then(|e| {
            rank_from(e["tier"].as_str(), e["rank"].as_str(), &e["leaguePoints"], &e["wins"], &e["losses"])
        })
    };
    find(first).or_else(|| find(second)).map(|r| score(&r))
}

fn estimate(id: &str, game: &Value, me: &str, scores: &[i32]) -> MmrEstimate {
    let info = &game["info"];
    let ended = info["gameEndTimestamp"].as_u64().or_else(|| info["gameCreation"].as_u64()).unwrap_or(0);
    let win = info["participants"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["puuid"] == me))
        .and_then(|p| p["win"].as_bool())
        .unwrap_or(false);
    let players = scores.len() as i32;
    MmrEstimate {
        match_id: id.to_string(),
        queue: info["queueId"].as_u64().unwrap_or(0) as u32,
        played_at: ended / 1000,
        score: if players == 0 { 0 } else { (scores.iter().sum::<i32>() + players / 2) / players },
        players: players as u32,
        win,
    }
}

const TIERS: [&str; 7] = ["IRON", "BRONZE", "SILVER", "GOLD", "PLATINUM", "EMERALD", "DIAMOND"];
const DIVISIONS: [&str; 4] = ["IV", "III", "II", "I"];
/// Master 0 LP; Grandmaster and Challenger are Master with more LP.
const APEX: i32 = 400 * TIERS.len() as i32;

/// 100 per division: Iron IV 0 LP = 0, Gold IV 0 LP = 1200, Master 0 LP = 2800.
pub fn score(r: &Rank) -> i32 {
    match TIERS.iter().position(|t| *t == r.tier) {
        Some(t) => {
            let d = DIVISIONS.iter().position(|d| *d == r.division).unwrap_or(0) as i32;
            t as i32 * 400 + d * 100 + r.lp.clamp(0, 100)
        }
        None => APEX + r.lp.max(0),
    }
}

/// The rank a score stands for ("Master" for every score from Master up).
pub fn rank_of_score(s: i32) -> Rank {
    let s = s.max(0);
    if s >= APEX {
        return Rank { tier: "MASTER".into(), lp: s - APEX, ..Default::default() };
    }
    Rank {
        tier: TIERS[(s / 400) as usize].into(),
        division: DIVISIONS[(s % 400 / 100) as usize].into(),
        lp: s % 100,
        ..Default::default()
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
        assert_eq!(match_host("OCE"), "sea");
        assert_eq!(match_host("EUW"), "europe");
        assert_eq!(match_host("LAN"), "americas");
    }

    fn rank(tier: &str, division: &str, lp: i32) -> Rank {
        Rank { tier: tier.into(), division: division.into(), lp, ..Default::default() }
    }

    #[test]
    fn scores() {
        assert_eq!(score(&rank("IRON", "IV", 0)), 0);
        assert_eq!(score(&rank("GOLD", "II", 54)), 1454);
        assert_eq!(score(&rank("DIAMOND", "I", 99)), 2799);
        assert_eq!(score(&rank("MASTER", "", 0)), 2800);
        assert_eq!(score(&rank("CHALLENGER", "", 1200)), 4000);
        // Back and forth.
        for s in [0, 99, 100, 1454, 2799, 2800, 3333] {
            assert_eq!(score(&rank_of_score(s)), s);
        }
        assert_eq!(describe(&rank_of_score(1454)), "Gold II · 54 LP");
        assert_eq!(describe(&rank_of_score(3050)), "Master · 250 LP");
        assert_eq!(describe(&rank_of_score(-5)), "Iron IV · 0 LP");
    }

    #[test]
    fn lobby_estimate() {
        let player = |p: &str, win: bool| json!({"puuid": p, "win": win});
        let game = json!({"info": {"queueId": 440, "gameEndTimestamp": 1_700_000_000_000u64, "participants": [
            player("me", true), player("a", true), player("BOT", false), player("b", false),
        ]}});
        assert_eq!(lobby(&game, "me"), vec!["a", "b"]);
        // Flex game: flex rank counts first, solo when there is no flex rank.
        let a = json!([
            {"queueType": "RANKED_SOLO_5x5", "tier": "GOLD", "rank": "I", "leaguePoints": 0},
            {"queueType": "RANKED_FLEX_SR", "tier": "SILVER", "rank": "I", "leaguePoints": 50},
        ]);
        let b = json!([{"queueType": "RANKED_SOLO_5x5", "tier": "PLATINUM", "rank": "IV", "leaguePoints": 10}]);
        assert_eq!(lobby_score(&a, 440), Some(1150));
        assert_eq!(lobby_score(&a, 420), Some(1500));
        assert_eq!(lobby_score(&b, 440), Some(1610));
        assert_eq!(lobby_score(&json!([]), 420), None);
        let e = estimate("EUW1_1", &game, "me", &[1150, 1610]);
        assert_eq!((e.queue, e.played_at, e.score, e.players, e.win), (440, 1_700_000_000, 1380, 2, true));
        assert_eq!(estimate("x", &game, "me", &[]).players, 0);
    }
}
