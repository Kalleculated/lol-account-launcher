//! Local files, settings, keyring helpers and the one-time migration from
//! the old accounts.json + per-account Credential Manager entries.

use crate::vault::{self, VaultAccount, VaultContents, VaultKey};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const KEYRING_SERVICE: &str = "lol-account-launcher";
const TOKEN_ENTRY: &str = "github-token";
const KEY_ENTRY: &str = "vault-key";
const RIOT_KEY_ENTRY: &str = "riot-api-key";
pub const DEFAULT_REMOTE_PATH: &str = "vault.lolvault";


/// Order of the account list (pinned accounts stay in their own group on top).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    #[default]
    LastUsed,
    Rank,
    Mmr,
    Name,
}

impl SortBy {
    pub const ALL: [SortBy; 4] = [SortBy::LastUsed, SortBy::Rank, SortBy::Mmr, SortBy::Name];

    pub fn label(self) -> &'static str {
        match self {
            SortBy::LastUsed => "Last login",
            SortBy::Rank => "Rank",
            SortBy::Mmr => "MMR",
            SortBy::Name => "Name",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Optional override for RiotClientServices.exe
    pub riot_client_path: String,
    /// Start League automatically after login
    pub launch_league: bool,
    /// Hide Warded in the tray (or close it, without a tray) after a successful login
    pub close_after_login: bool,
    /// Once League starts, close the Riot Client's window (it stays in the tray).
    pub close_riot_client: bool,
    /// With `close_riot_client`: once League is up, end RiotClientServices.exe entirely.
    pub quit_riot_client: bool,
    /// Look for a newer release on GitHub at start.
    pub check_updates: bool,
    /// The window close button hides to the tray instead of quitting.
    pub close_to_tray: bool,
    /// Start hidden in the tray.
    pub start_minimized: bool,
    /// Each card shows the account's top three champions by mastery.
    pub show_champions: bool,
    /// Estimate MMR from the last ranked games on rank refresh (Riot API key).
    pub show_mmr: bool,
    pub sync: SyncConfig,
    /// Stats-site buttons shown on each account.
    pub links: crate::links::LinkSettings,
    /// Order of the account list.
    pub sort: SortBy,
    /// A click anywhere on a card (outside its buttons) folds it out or in.
    pub click_to_expand: bool,
    /// Ids of the accounts whose card is folded out.
    pub expanded: Vec<String>,
    /// Lock the vault after `auto_lock_mins` without keyboard or mouse input on the PC.
    pub auto_lock: bool,
    pub auto_lock_mins: u32,
    /// Lock the vault when Windows locks.
    pub lock_with_windows: bool,
    /// Forget "Remember on this PC" when Windows shuts down, restarts or signs out.
    pub lock_on_shutdown: bool,
    /// The mastery page lists champions from this combined level up; 0 = all.
    pub mastery_min_level: u32,
    /// When the ranked season ends, by region, as the League client last reported it.
    pub season: std::collections::BTreeMap<String, SeasonDates>,
}

/// End of the current ranked Solo/Duo season (or split) and start of the next one, in
/// unix seconds, read from the League client. `next_start` is 0 when not announced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeasonDates {
    pub end: u64,
    pub next_start: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            riot_client_path: String::new(),
            launch_league: true,
            close_after_login: false,
            close_riot_client: false,
            quit_riot_client: false,
            check_updates: true,
            close_to_tray: true,
            start_minimized: false,
            show_champions: true,
            show_mmr: true,
            sync: SyncConfig::default(),
            links: Default::default(),
            sort: SortBy::default(),
            click_to_expand: true,
            expanded: Vec::new(),
            auto_lock: true,
            auto_lock_mins: 15,
            lock_with_windows: true,
            lock_on_shutdown: false,
            mastery_min_level: 7,
            season: Default::default(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    /// "owner/name"; empty = sync off.
    pub repo: String,
    /// File path inside the repo.
    pub path: String,
    /// Blob sha of the remote file we last merged with.
    pub last_remote_sha: String,
    /// Local changes not yet pushed.
    pub pending_push: bool,
    /// Unix secs of the last successful sync.
    pub last_sync: Option<u64>,
}

impl SyncConfig {
    pub fn enabled(&self) -> bool {
        !self.repo.is_empty()
    }

    pub fn remote_path(&self) -> &str {
        if self.path.is_empty() { DEFAULT_REMOTE_PATH } else { &self.path }
    }
}

// ---------- paths ----------

pub fn data_dir() -> PathBuf {
    // Override for demos/screenshots with a throwaway vault.
    if let Some(d) = std::env::var_os("LOLVAULT_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("", "", "LolAccountLauncher")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn settings_file(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

pub fn vault_file(dir: &Path) -> PathBuf {
    dir.join("vault.lolvault")
}

fn legacy_file(dir: &Path) -> PathBuf {
    dir.join("accounts.json")
}

// ---------- settings ----------

impl Settings {
    /// settings.json, falling back to the settings block of a legacy accounts.json.
    pub fn load(dir: &Path) -> Self {
        let read = |p: PathBuf| fs::read_to_string(p).ok();
        if let Some(s) = read(settings_file(dir)) {
            return serde_json::from_str(&s).unwrap_or_default();
        }
        read(legacy_file(dir))
            .and_then(|s| serde_json::from_str::<LegacyData>(&s).ok())
            .map(|d| d.settings)
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        vault::write_file(&settings_file(dir), serde_json::to_string_pretty(self)?.as_bytes())
    }
}

// ---------- legacy + migration ----------

#[derive(Deserialize)]
struct LegacyAccount {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    last_used: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LegacyData {
    accounts: Vec<LegacyAccount>,
    settings: Settings,
}

fn load_legacy(dir: &Path) -> Option<LegacyData> {
    let s = fs::read_to_string(legacy_file(dir)).ok()?;
    serde_json::from_str(&s).ok()
}

/// Number of accounts in a legacy accounts.json waiting to be migrated.
pub fn legacy_account_count(dir: &Path) -> usize {
    load_legacy(dir).map(|d| d.accounts.len()).unwrap_or(0)
}

pub struct Migrated {
    pub contents: VaultContents,
    /// Ids whose passwords were moved (their keyring entries can go).
    pub migrated_ids: Vec<String>,
    /// Labels of accounts with no saved password.
    pub missing_passwords: Vec<String>,
}

/// Build a vault from the legacy files, write it, verify it reads back, then
/// rename accounts.json. Does not delete keyring entries — the caller does
/// that afterwards with `migrated_ids`.
pub fn migrate_legacy(
    dir: &Path,
    key: &VaultKey,
    password_of: impl Fn(&str) -> Option<String>,
) -> Result<Migrated> {
    let legacy = load_legacy(dir).unwrap_or_default();
    let now = now();
    let mut contents = VaultContents::default();
    let mut migrated_ids = Vec::new();
    let mut missing_passwords = Vec::new();
    for a in legacy.accounts {
        let password = match password_of(&a.id) {
            Some(p) => {
                migrated_ids.push(a.id.clone());
                p
            }
            None => {
                missing_passwords.push(if a.label.is_empty() { a.username.clone() } else { a.label.clone() });
                String::new()
            }
        };
        contents.upsert(VaultAccount {
            id: a.id,
            label: a.label,
            username: a.username,
            password,
            region: a.region,
            note: a.note,
            last_used: a.last_used,
            updated_at: now,
            deleted: false,
            ..Default::default()
        });
    }
    contents.normalize(now);

    // Settings move to settings.json (keep any that already exist).
    if !settings_file(dir).exists() {
        legacy.settings.save(dir)?;
    }

    let path = vault_file(dir);
    vault::write_file(&path, &vault::encrypt(&contents, key)?)?;
    let back = vault::read_file(&path)?.context("vault vanished after writing")?;
    match vault::decrypt(&back, key) {
        Ok(c) if c == contents => {}
        _ => bail!("vault did not read back correctly; old data left untouched"),
    }

    let legacy_path = legacy_file(dir);
    if legacy_path.exists() {
        fs::rename(&legacy_path, dir.join("accounts.json.migrated")).context("could not rename accounts.json")?;
    }
    Ok(Migrated { contents, migrated_ids, missing_passwords })
}

// ---------- keyring ----------

fn entry(user: &str) -> Result<keyring::Entry> {
    // A demo data dir gets its own credentials, so it never touches the real
    // remembered key, GitHub token or Riot API key.
    let service = if std::env::var_os("LOLVAULT_DATA_DIR").is_some_and(|d| !d.is_empty()) {
        "lol-account-launcher-demo"
    } else {
        KEYRING_SERVICE
    };
    keyring::Entry::new(service, user).context("credential store unavailable")
}

fn get_secret(user: &str) -> Option<String> {
    entry(user).ok()?.get_password().ok()
}

fn set_secret(user: &str, value: &str) -> Result<()> {
    entry(user)?.set_password(value).context("could not save to the credential manager")
}

fn delete_secret(user: &str) {
    if let Ok(e) = entry(user) {
        let _ = e.delete_credential();
    }
}

/// Old per-account password (pre-vault).
pub fn legacy_password(id: &str) -> Option<String> {
    get_secret(id)
}

pub fn delete_legacy_password(id: &str) {
    delete_secret(id)
}

pub fn github_token() -> Option<String> {
    get_secret(TOKEN_ENTRY).filter(|t| !t.is_empty())
}

pub fn set_github_token(token: &str) -> Result<()> {
    set_secret(TOKEN_ENTRY, token.trim())
}

pub fn delete_github_token() {
    delete_secret(TOKEN_ENTRY)
}

pub fn riot_api_key() -> Option<String> {
    get_secret(RIOT_KEY_ENTRY).filter(|t| !t.is_empty())
}

pub fn set_riot_api_key(key: &str) -> Result<()> {
    set_secret(RIOT_KEY_ENTRY, key.trim())
}

pub fn delete_riot_api_key() {
    delete_secret(RIOT_KEY_ENTRY)
}

pub fn remembered_key() -> Option<VaultKey> {
    VaultKey::from_remembered(&get_secret(KEY_ENTRY)?)
}

pub fn remember_key(key: &VaultKey) -> Result<()> {
    set_secret(KEY_ENTRY, &key.to_remembered())
}

pub fn forget_key() {
    delete_secret(KEY_ENTRY)
}

// ---------- misc ----------

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn new_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::test_key;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lolvault-test-{name}-{}", new_id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn migration_moves_accounts_and_passwords() {
        let dir = temp_dir("migrate");
        fs::write(
            legacy_file(&dir),
            r#"{"accounts":[
                {"id":"1","label":"Main","username":"mainuser","region":"EUW","note":"n","last_used":42},
                {"id":"2","label":"Smurf","username":"smurfuser","region":"","note":""}
              ],
              "settings":{"riot_client_path":"C:\\x.exe","login_delay_secs":5.0,"launch_league":false,"close_after_login":true}}"#,
        )
        .unwrap();
        let key = test_key("pw");
        let m = migrate_legacy(&dir, &key, |id| (id == "1").then(|| "secret1".to_string())).unwrap();

        assert_eq!(m.migrated_ids, ["1"]);
        assert_eq!(m.missing_passwords, ["Smurf"]);
        let bytes = fs::read(vault_file(&dir)).unwrap();
        let c = vault::decrypt(&bytes, &key).unwrap();
        assert_eq!(c.live_count(), 2);
        let main = c.get("1").unwrap();
        assert_eq!((main.username.as_str(), main.password.as_str(), main.last_used), ("mainuser", "secret1", Some(42)));
        assert_eq!(c.get("2").unwrap().password, "");

        assert!(!legacy_file(&dir).exists());
        assert!(dir.join("accounts.json.migrated").exists());
        let s = Settings::load(&dir);
        assert_eq!(s.riot_client_path, r"C:\x.exe");
        assert!(s.close_after_login && !s.launch_league);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn settings_load_from_legacy_then_own_file() {
        let dir = temp_dir("settings");
        fs::write(legacy_file(&dir), r#"{"accounts":[],"settings":{"login_delay_secs":7.0,"launch_league":false}}"#).unwrap();
        assert!(!Settings::load(&dir).launch_league);
        let mut s = Settings::default();
        s.sync.repo = "me/vault".into();
        s.save(&dir).unwrap();
        let s = Settings::load(&dir);
        assert_eq!(s.sync.repo, "me/vault");
        assert!(s.launch_league);
        fs::remove_dir_all(dir).ok();
    }
}
