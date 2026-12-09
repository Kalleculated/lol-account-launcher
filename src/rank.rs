//! Rank and level, read either from the running League client (right after a
//! login, no key needed) or from Riot's public API with a personal key.

use crate::vault::{ChampMastery, DecayBank, FORM_GAMES, FormGame, LP_HISTORY_MAX, LobbyGame, LpPoint, MMR_GAMES, MmrEstimate, Rank, RankStats};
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
    /// When the ranked season ends on this account's server.
    pub season: Option<crate::store::SeasonDates>,
}

pub(crate) fn agent(insecure_local: bool) -> ureq::Agent {
    let mut cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false);
    if insecure_local {
        // The League client serves 127.0.0.1 with a self-signed certificate.
        cfg = cfg.tls_config(ureq::tls::TlsConfig::builder().disable_verification(true).build());
    }
    cfg.build().into()
}

pub(crate) fn get_json(req: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<(u16, Value)> {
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
    let mut info = parse_client(&me, &ranked, now)?;
    // Recent form is extra: without it the rank is still worth keeping.
    if let Ok(history) = get("/lol-match-history/v1/products/lol/current-summoner/matches?begIndex=0&endIndex=19") {
        info.stats.form = parse_client_form(&history);
    }
    if let Ok(m) = get("/lol-champion-mastery/v1/local-player/champion-mastery") {
        info.stats.mastery = parse_mastery(&m);
    }
    Ok(info)
}

/// The last Solo/Duo games from the League client's match history (only the logged-in
/// player's own stats are in it).
pub fn parse_client_form(history: &Value) -> Vec<FormGame> {
    let mut games: Vec<FormGame> = history["games"]["games"]
        .as_array()
        .map(|gs| {
            gs.iter()
                .filter(|g| g["queueId"].as_u64() == Some(420))
                .filter_map(|g| {
                    let me = g["participants"].as_array()?.first()?;
                    let stats = &me["stats"];
                    let n = |k: &str| stats[k].as_u64().unwrap_or(0) as u32;
                    let created = g["gameCreation"].as_u64().unwrap_or(0) / 1000;
                    let duration = g["gameDuration"].as_u64().unwrap_or(0);
                    Some(FormGame {
                        match_id: format!("{}_{}", g["platformId"].as_str().unwrap_or_default(), g["gameId"].as_u64()?),
                        played_at: created + duration,
                        win: stats["win"].as_bool().unwrap_or(false),
                        remake: stats["gameEndedInEarlySurrender"].as_bool().unwrap_or(false),
                        champion: me["championId"].as_u64().unwrap_or(0) as u32,
                        kills: n("kills"),
                        deaths: n("deaths"),
                        assists: n("assists"),
                        cs: n("totalMinionsKilled") + n("neutralMinionsKilled"),
                        duration: duration as u32,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    games.sort_by(|a, b| b.played_at.cmp(&a.played_at));
    games.truncate(FORM_GAMES);
    games
}

/// Real champions. Game-mode copies (ids 60001 and up, e.g. for Swarm) can have mastery
/// entries too, but they are not champions of their own.
pub fn is_champion(id: u32) -> bool {
    (1..10_000).contains(&id)
}

/// Champion mastery of real champions, most points first. The Riot API and the League client
/// answer with the same fields (the client sometimes wraps the list in `masteries`).
pub fn parse_mastery(v: &Value) -> Vec<ChampMastery> {
    let list = v.as_array().or_else(|| v["masteries"].as_array());
    let mut out: Vec<ChampMastery> = list
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let champion = u32::try_from(m["championId"].as_u64()?).ok().filter(|&id| is_champion(id))?;
            let points = m["championPoints"].as_u64().unwrap_or(0);
            (points > 0).then(|| ChampMastery { champion, level: m["championLevel"].as_u64().unwrap_or(0) as u32, points })
        })
        .collect();
    out.sort_by(|a, b| b.points.cmp(&a.points).then(a.champion.cmp(&b.champion)));
    out
}

/// `LeagueClient:pid:port:password:https`
pub fn parse_lockfile(s: &str) -> Option<(u16, String)> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    Some((parts[2].parse().ok()?, parts[3].to_string()))
}

/// Riot ID of the account signed in to the running League client, if it has one yet.
pub fn client_account(agent: &ureq::Agent) -> Option<String> {
    let dir = crate::riot::league_dir()?;
    let lock = std::fs::read_to_string(dir.join("lockfile")).ok()?;
    let (port, password) = parse_lockfile(&lock)?;
    let auth = format!("Basic {}", B64.encode(format!("riot:{password}")));
    let (status, me) = get_json(agent.get(format!("https://127.0.0.1:{port}/lol-summoner/v1/current-summoner")).header("Authorization", &auth)).ok()?;
    let name = me["gameName"].as_str().filter(|n| status == 200 && !n.is_empty())?;
    Some(match me["tagLine"].as_str().filter(|t| !t.is_empty()) {
        Some(tag) => format!("{name}#{tag}"),
        None => name.to_string(),
    })
}

/// True once the League client has finished loading: the login has succeeded and the
/// client says play is available (its loading bar is done).
pub fn client_ready(agent: &ureq::Agent) -> bool {
    let Some(dir) = crate::riot::league_dir() else { return false };
    let Ok(lock) = std::fs::read_to_string(dir.join("lockfile")) else { return false };
    let Some((port, password)) = parse_lockfile(&lock) else { return false };
    let auth = format!("Basic {}", B64.encode(format!("riot:{password}")));
    let get = |path: &str| get_json(agent.get(format!("https://127.0.0.1:{port}{path}")).header("Authorization", &auth)).ok().filter(|(s, _)| *s == 200).map(|(_, v)| v);
    let logged_in = get("/lol-login/v1/session").is_some_and(|v| v["state"] == "SUCCEEDED");
    logged_in && get("/lol-gameflow/v1/availability").is_some_and(|v| v["isAvailable"] == true)
}

/// Waits until the League client has finished loading (see `client_ready`).
/// False on timeout, or once `current` turns false.
pub fn wait_for_client_ready(timeout: Duration, current: impl Fn() -> bool) -> bool {
    let agent = agent(true);
    let start = Instant::now();
    while start.elapsed() < timeout && current() {
        if client_ready(&agent) {
            return true;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    false
}

/// Season end and next start for Solo/Duo from the client's ranked stats
/// (`seasons.RANKED_SOLO_5x5`, in milliseconds there).
pub fn season_dates(ranked: &Value) -> Option<crate::store::SeasonDates> {
    let s = &ranked["seasons"]["RANKED_SOLO_5x5"];
    let end = s["currentSeasonEnd"].as_u64().filter(|&t| t > 0)? / 1000;
    Some(crate::store::SeasonDates { end, next_start: s["nextSeasonStart"].as_u64().unwrap_or(0) / 1000 })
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
    let solo = queue("RANKED_SOLO_5x5");
    // Only Diamond and above decay; lower tiers report no meaningful count.
    let decay = solo
        .as_ref()
        .filter(|r| decay_rules(&r.tier).is_some())
        .and_then(|_| ranked["queueMap"]["RANKED_SOLO_5x5"]["warnings"]["daysUntilDecay"].as_i64())
        .filter(|d| *d >= 0)
        .map(|d| DecayBank { days: d as u32, read_at: now });
    Ok(ClientInfo {
        season: season_dates(ranked),
        riot_id: if tag.is_empty() { name.to_string() } else { format!("{name}#{tag}") },
        stats: RankStats {
            level: me["summonerLevel"].as_u64().unwrap_or(0) as u32,
            profile_icon: me["profileIconId"].as_u64().unwrap_or(0) as u32,
            solo,
            flex: queue("RANKED_FLEX_SR"),
            puuid: me["puuid"].as_str().unwrap_or_default().to_string(),
            checked_at: now,
            mmr: None,
            decay,
            form: Vec::new(),
            lp_history: Vec::new(),
            mastery: Vec::new(),
        },
    })
}

// ---------- Decay ----------

/// Days banked per Solo/Duo game and the most that can be banked, for tiers that decay.
pub fn decay_rules(tier: &str) -> Option<(u32, u32)> {
    match tier {
        "DIAMOND" => Some((7, 28)),
        "MASTER" | "GRANDMASTER" | "CHALLENGER" => Some((1, 14)),
        _ => None,
    }
}

/// Days left before Solo/Duo decay starts (0 = decaying), for Diamond and above. Counts down
/// from the League client's last reading; a newer Solo/Duo game seen through the Riot API adds
/// one game's worth (more games may have been played, so this errs on the low side).
pub fn decay_days_left(s: &RankStats, now: u64) -> Option<u32> {
    let (per_game, cap) = decay_rules(&s.solo.as_ref()?.tier)?;
    let bank = s.decay.as_ref()?;
    let days_between = |a: u64, b: u64| (b.saturating_sub(a) / 86_400) as u32;
    let (mut days, mut at) = (bank.days.min(cap), bank.read_at);
    if let Some(m) = s.mmr.as_ref().filter(|m| m.queue == 420 && m.played_at > bank.read_at) {
        days = (days.saturating_sub(days_between(at, m.played_at)) + per_game).min(cap);
        at = m.played_at;
    }
    Some(days.saturating_sub(days_between(at, now)))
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
    /// Matches already fetched in this run, by id (form and MMR share the last game).
    matches: Mutex<HashMap<String, Value>>,
}

impl Api {
    pub fn new(key: &str) -> Self {
        Self { agent: agent(false), key: key.trim().to_string(), sent: Mutex::default(), entries: Mutex::default(), matches: Mutex::default() }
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

    /// Mastery of every champion the account has played (one request).
    pub fn mastery(&self, region: &str, puuid: &str) -> Result<Vec<ChampMastery>> {
        let platform = platform(region).context("set the account's region first")?;
        let url = format!("https://{platform}.api.riotgames.com/lol/champion-mastery/v4/champion-masteries/by-puuid/{puuid}");
        Ok(parse_mastery(&self.get(&url, "champion mastery")?))
    }

    /// One match, cached for the life of this `Api`.
    fn game(&self, region: &str, id: &str) -> Result<Value> {
        if let Some(v) = self.matches.lock().unwrap().get(id) {
            return Ok(v.clone());
        }
        let v = self.get(&format!("https://{}.api.riotgames.com/lol/match/v5/matches/{id}", match_host(region)), "Solo/Duo game")?;
        self.matches.lock().unwrap().insert(id.to_string(), v.clone());
        Ok(v)
    }

    /// The last Solo/Duo games, newest first. Games already in `prev` aren't fetched again,
    /// so a refresh without new games costs one request.
    pub fn form(&self, region: &str, puuid: &str, prev: &[FormGame]) -> Result<Vec<FormGame>> {
        let ids = self.get(
            &format!("https://{}.api.riotgames.com/lol/match/v5/matches/by-puuid/{puuid}/ids?queue=420&start=0&count={FORM_GAMES}", match_host(region)),
            "match history",
        )?;
        let mut games = Vec::new();
        for id in ids.as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            // Games saved before details were kept (no champion) are fetched once more.
            match prev.iter().find(|g| g.match_id == id && g.champion != 0) {
                Some(g) => games.push(g.clone()),
                None => games.push(form_game(id, &self.game(region, id)?, puuid)),
            }
        }
        Ok(games)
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

    /// Estimated MMR from the account's last `MMR_GAMES` Solo/Duo games (never Flex). Games
    /// already in `prev` aren't looked up again, so a refresh without new games costs one request.
    pub fn mmr(&self, region: &str, puuid: &str, prev: Option<&MmrEstimate>) -> Result<Option<MmrEstimate>> {
        let platform = platform(region).context("set the account's region first")?;
        let base = format!("https://{}.api.riotgames.com/lol/match/v5/matches", match_host(region));
        let ids = self.get(&format!("{base}/by-puuid/{puuid}/ids?queue=420&start=0&count={MMR_GAMES}"), "match history")?;
        let prev = prev.filter(|p| p.queue == 420);
        let known = prev.map(known_games).unwrap_or_default();
        let mut games = Vec::new();
        for id in ids.as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            if let Some(g) = known.iter().find(|g| g.match_id == id) {
                games.push(g.clone());
                continue;
            }
            let game = self.game(region, id)?;
            let mut scores = Vec::new();
            for other in lobby(&game, puuid) {
                match self.entries_of(platform, other) {
                    Ok(entries) => scores.extend(lobby_score(&entries)),
                    Err(e) if e.to_string().ends_with("not found") => {}
                    Err(e) => return Err(e),
                }
            }
            games.push(lobby_game(id, &game, puuid, &scores));
        }
        Ok(average(games).or_else(|| prev.cloned()))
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
        decay: None,
        form: Vec::new(),
        lp_history: Vec::new(),
        mastery: Vec::new(),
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

/// A player's Solo/Duo rank as a score (None when unranked in Solo/Duo).
fn lobby_score(entries: &Value) -> Option<i32> {
    entries
        .as_array()?
        .iter()
        .find(|e| e["queueType"] == "RANKED_SOLO_5x5")
        .and_then(|e| rank_from(e["tier"].as_str(), e["rank"].as_str(), &e["leaguePoints"], &e["wins"], &e["losses"]))
        .map(|r| score(&r))
}

/// One game of the form dots, from a match-v5 answer.
fn form_game(id: &str, game: &Value, me: &str) -> FormGame {
    let info = &game["info"];
    let ended = info["gameEndTimestamp"].as_u64().or_else(|| info["gameCreation"].as_u64()).unwrap_or(0);
    let p = info["participants"].as_array().and_then(|ps| ps.iter().find(|p| p["puuid"] == me));
    let flag = |k: &str| p.and_then(|p| p[k].as_bool()).unwrap_or(false);
    let n = |k: &str| p.and_then(|p| p[k].as_u64()).unwrap_or(0) as u32;
    FormGame {
        match_id: id.to_string(),
        played_at: ended / 1000,
        win: flag("win"),
        remake: flag("gameEndedInEarlySurrender"),
        champion: n("championId"),
        kills: n("kills"),
        deaths: n("deaths"),
        assists: n("assists"),
        cs: n("totalMinionsKilled") + n("neutralMinionsKilled"),
        duration: info["gameDuration"].as_u64().unwrap_or(0) as u32,
    }
}

/// One game's lobby average from a match-v5 answer and the other players' scores.
fn lobby_game(id: &str, game: &Value, me: &str, scores: &[i32]) -> LobbyGame {
    let info = &game["info"];
    let ended = info["gameEndTimestamp"].as_u64().or_else(|| info["gameCreation"].as_u64()).unwrap_or(0);
    let win = info["participants"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["puuid"] == me))
        .and_then(|p| p["win"].as_bool())
        .unwrap_or(false);
    let players = scores.len() as i32;
    LobbyGame {
        match_id: id.to_string(),
        played_at: ended / 1000,
        score: if players == 0 { 0 } else { (scores.iter().sum::<i32>() + players / 2) / players },
        players: players as u32,
        win,
    }
}

/// The games an estimate already holds (an older single-game estimate counts as one).
fn known_games(m: &MmrEstimate) -> Vec<LobbyGame> {
    if !m.games.is_empty() || m.match_id.is_empty() {
        return m.games.clone();
    }
    vec![LobbyGame { match_id: m.match_id.clone(), played_at: m.played_at, score: m.score, players: m.players, win: m.win }]
}

/// Pools the lobbies of `games` (newest first) into one estimate: every ranked player
/// counts once, so a game with 9 ranked players weighs more than one with 3. Games with
/// fewer than 3 ranked players are left out; None when no game is left.
pub fn average(games: Vec<LobbyGame>) -> Option<MmrEstimate> {
    let newest = games.first()?.clone();
    let used: Vec<&LobbyGame> = games.iter().filter(|g| g.players >= 3).collect();
    let players: i64 = used.iter().map(|g| g.players as i64).sum();
    let score = if players == 0 {
        0
    } else {
        let total: i64 = used.iter().map(|g| g.score as i64 * g.players as i64).sum();
        ((total + players / 2) / players) as i32
    };
    Some(MmrEstimate {
        match_id: newest.match_id,
        queue: 420,
        played_at: newest.played_at,
        score,
        players: players as u32,
        win: newest.win,
        games,
    })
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

// ---------- LP history ----------

/// Adds the current Solo/Duo rank to `history` when it differs from the last point.
pub fn record_lp(history: &mut Vec<LpPoint>, solo: Option<&Rank>, at: u64) {
    let Some(r) = solo else { return };
    let score = score(r);
    if history.last().is_some_and(|p| p.score == score) {
        return;
    }
    history.push(LpPoint { at, score });
    if history.len() > LP_HISTORY_MAX {
        history.drain(..history.len() - LP_HISTORY_MAX);
    }
}

/// LP gained (negative: lost) since `since`, from the rank held then (or the first point,
/// if the history starts later) to the last point. None without two points to compare.
pub fn lp_change(history: &[LpPoint], since: u64) -> Option<i32> {
    let last = history.last()?;
    let from = history.iter().rev().find(|p| p.at <= since).or(history.first())?;
    (history.len() >= 2 && from.at < last.at).then(|| last.score - from.score)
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
    fn mastery_is_sorted_and_skips_empty_entries() {
        let api = json!([
            {"championId": 1, "championLevel": 5, "championPoints": 20000},
            {"championId": 2, "championLevel": 12, "championPoints": 150000},
            {"championId": 3, "championLevel": 1, "championPoints": 0},
            {"championId": -1, "championLevel": 1, "championPoints": 50},
            {"championId": 60001, "championLevel": 2, "championPoints": 4000}
        ]);
        let m = parse_mastery(&api);
        assert_eq!(m.iter().map(|c| c.champion).collect::<Vec<_>>(), [2, 1]);
        assert_eq!((m[0].level, m[0].points), (12, 150000));
        let client = json!({"masteries": [{"championId": 7, "championLevel": 3, "championPoints": 900}]});
        assert_eq!(parse_mastery(&client).len(), 1);
        assert!(parse_mastery(&Value::Null).is_empty());
    }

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
        // Gold can't decay: whatever the client says is ignored.
        assert!(info.stats.decay.is_none());
        assert!(info.season.is_none());
    }

    #[test]
    fn season_dates_from_client() {
        let ranked = json!({"seasons": {
            "RANKED_SOLO_5x5": {"currentSeasonEnd": 1_799_279_940_000u64, "currentSeasonId": 23, "nextSeasonStart": 1_799_323_200_000u64},
            "RANKED_TFT": {"currentSeasonEnd": 1_809_489_600_000u64, "nextSeasonStart": 0},
        }});
        let d = season_dates(&ranked).unwrap();
        assert_eq!((d.end, d.next_start), (1_799_279_940, 1_799_323_200));
        let no_next = json!({"seasons": {"RANKED_SOLO_5x5": {"currentSeasonEnd": 2_000_000u64}}});
        assert_eq!(season_dates(&no_next).unwrap().next_start, 0);
        assert!(season_dates(&json!({"seasons": {"RANKED_SOLO_5x5": {"currentSeasonEnd": 0}}})).is_none());
        assert!(season_dates(&json!({})).is_none());
    }

    #[test]
    fn form_from_client() {
        let game = |id: u64, queue: u64, created: u64, win: bool, remake: bool| json!({
            "gameId": id, "platformId": "EUW1", "queueId": queue, "gameCreation": created * 1000, "gameDuration": 1800,
            "participants": [{"championId": 157, "stats": {"win": win, "gameEndedInEarlySurrender": remake, "kills": 6, "deaths": 1, "assists": 1, "totalMinionsKilled": 200, "neutralMinionsKilled": 25}}]
        });
        let history = json!({"games": {"games": [
            game(1, 420, 1000, true, false),
            game(2, 440, 9000, true, false), // Flex: left out
            game(3, 420, 5000, false, false),
            game(4, 420, 3000, false, true),
            game(5, 420, 100, true, false),
            game(6, 420, 200, true, false),
            game(7, 420, 300, false, false),
        ]}});
        let form = parse_client_form(&history);
        let ids: Vec<&str> = form.iter().map(|g| g.match_id.as_str()).collect();
        assert_eq!(ids, ["EUW1_3", "EUW1_4", "EUW1_1", "EUW1_7", "EUW1_6"]);
        assert_eq!(form[0], FormGame { match_id: "EUW1_3".into(), played_at: 6800, win: false, remake: false, champion: 157, kills: 6, deaths: 1, assists: 1, cs: 225, duration: 1800 });
        assert!(form[1].remake);
        assert!(parse_client_form(&json!({})).is_empty());
    }

    #[test]
    fn form_from_api() {
        let game = json!({"info": {"gameEndTimestamp": 1_700_000_000_000u64, "gameDuration": 1500, "participants": [
            {"puuid": "other", "win": false},
            {"puuid": "me", "win": true, "gameEndedInEarlySurrender": false, "championId": 103, "kills": 2, "deaths": 3, "assists": 9, "totalMinionsKilled": 150, "neutralMinionsKilled": 4},
        ]}});
        let g = form_game("EUW1_9", &game, "me");
        assert_eq!(g, FormGame { match_id: "EUW1_9".into(), played_at: 1_700_000_000, win: true, remake: false, champion: 103, kills: 2, deaths: 3, assists: 9, cs: 154, duration: 1500 });
    }

    #[test]
    fn lp_history() {
        let gold = |div: &str, lp: i32| Rank { tier: "GOLD".into(), division: div.into(), lp, ..Default::default() };
        let mut h = Vec::new();
        record_lp(&mut h, None, 1);
        assert!(h.is_empty());
        record_lp(&mut h, Some(&gold("II", 50)), 100);
        record_lp(&mut h, Some(&gold("II", 50)), 200); // unchanged: no point
        record_lp(&mut h, Some(&gold("II", 70)), 300);
        record_lp(&mut h, Some(&gold("I", 10)), 400);
        assert_eq!(h.iter().map(|p| p.at).collect::<Vec<_>>(), [100, 300, 400]);
        assert_eq!(lp_change(&h, 350), Some(40)); // from Gold II 70 to Gold I 10
        assert_eq!(lp_change(&h, 0), Some(60)); // history starts later: from the first point
        assert_eq!(lp_change(&h, 500), None); // nothing changed since
        assert_eq!(lp_change(&h[..1], 0), None);

        for i in 0..LP_HISTORY_MAX as i32 + 10 {
            record_lp(&mut h, Some(&gold("IV", i % 100)), 1000 + i as u64);
        }
        assert_eq!(h.len(), LP_HISTORY_MAX);
    }

    #[test]
    fn decay() {
        const DAY: u64 = 86_400;
        let me = json!({"gameName": "Kalle", "tagLine": "EUW"});
        let ranked = |tier: &str, days: i64| json!({"queueMap": {"RANKED_SOLO_5x5": {
            "tier": tier, "division": "II", "leaguePoints": 10, "warnings": {"daysUntilDecay": days}
        }}});
        let read = 100 * DAY;
        assert!(parse_client(&me, &ranked("EMERALD", 5), read).unwrap().stats.decay.is_none());
        assert!(parse_client(&me, &ranked("DIAMOND", -1), read).unwrap().stats.decay.is_none());

        let mut s = parse_client(&me, &ranked("DIAMOND", 10), read).unwrap().stats;
        assert_eq!(s.decay, Some(DecayBank { days: 10, read_at: read }));
        assert_eq!(decay_days_left(&s, read + DAY / 2), Some(10));
        assert_eq!(decay_days_left(&s, read + 3 * DAY), Some(7));
        assert_eq!(decay_days_left(&s, read + 30 * DAY), Some(0));

        // A Solo/Duo game 4 days after the reading: 6 left then, +7 for the game.
        s.mmr = Some(MmrEstimate { queue: 420, played_at: read + 4 * DAY, ..Default::default() });
        assert_eq!(decay_days_left(&s, read + 5 * DAY), Some(12));
        // Flex games don't count; neither do games before the reading.
        s.mmr = Some(MmrEstimate { queue: 440, played_at: read + 4 * DAY, ..Default::default() });
        assert_eq!(decay_days_left(&s, read + 5 * DAY), Some(5));
        s.mmr = Some(MmrEstimate { queue: 420, played_at: read - DAY, ..Default::default() });
        assert_eq!(decay_days_left(&s, read + 5 * DAY), Some(5));

        // Master banks 1 day per game, at most 14.
        let mut s = parse_client(&me, &ranked("MASTER", 14), read).unwrap().stats;
        s.mmr = Some(MmrEstimate { queue: 420, played_at: read + DAY / 2, ..Default::default() });
        assert_eq!(decay_days_left(&s, read + 2 * DAY), Some(13));

        // Dropped below Diamond since: no warning.
        s.solo.as_mut().unwrap().tier = "EMERALD".into();
        assert_eq!(decay_days_left(&s, read), None);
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
        let game = json!({"info": {"queueId": 420, "gameEndTimestamp": 1_700_000_000_000u64, "participants": [
            player("me", true), player("a", true), player("BOT", false), player("b", false),
        ]}});
        assert_eq!(lobby(&game, "me"), vec!["a", "b"]);
        // Only the Solo/Duo rank counts; Flex-only players are left out.
        let a = json!([
            {"queueType": "RANKED_SOLO_5x5", "tier": "GOLD", "rank": "I", "leaguePoints": 0},
            {"queueType": "RANKED_FLEX_SR", "tier": "SILVER", "rank": "I", "leaguePoints": 50},
        ]);
        let flex_only = json!([{"queueType": "RANKED_FLEX_SR", "tier": "PLATINUM", "rank": "IV", "leaguePoints": 10}]);
        assert_eq!(lobby_score(&a), Some(1500));
        assert_eq!(lobby_score(&flex_only), None);
        assert_eq!(lobby_score(&json!([])), None);
        let g = lobby_game("EUW1_1", &game, "me", &[1150, 1610]);
        assert_eq!((g.played_at, g.score, g.players, g.win), (1_700_000_000, 1380, 2, true));
        assert_eq!(lobby_game("x", &game, "me", &[]).players, 0);
    }

    #[test]
    fn mmr_average() {
        let g = |id: &str, score, players, win| LobbyGame { match_id: id.into(), played_at: 10, score, players, win };
        // Pooled by player: 9 at 2000 and 3 at 1600 → 1900. The 2-player game is left out.
        let m = average(vec![g("c", 2000, 9, true), g("b", 1600, 3, false), g("a", 100, 2, false)]).unwrap();
        assert_eq!((m.match_id.as_str(), m.score, m.players, m.win, m.queue, m.games.len()), ("c", 1900, 12, true, 420, 3));
        // Too few ranked players in every game: kept, but not worth showing.
        assert_eq!(average(vec![g("a", 1000, 2, true)]).unwrap().players, 0);
        assert_eq!(average(Vec::new()), None);
        // An estimate from an older version counts as its one game.
        let old = MmrEstimate { match_id: "a".into(), queue: 420, played_at: 5, score: 1200, players: 8, win: true, games: Vec::new() };
        assert_eq!(known_games(&old), vec![LobbyGame { match_id: "a".into(), played_at: 5, score: 1200, players: 8, win: true }]);
        assert!(known_games(&MmrEstimate::default()).is_empty());
    }
}
