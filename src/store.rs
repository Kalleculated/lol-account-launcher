use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

const KEYRING_SERVICE: &str = "lol-account-launcher";

#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub username: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub last_used: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Optional override for RiotClientServices.exe
    pub riot_client_path: String,
    /// Seconds to wait after the login window appears before typing
    pub login_delay_secs: f32,
    /// Start League automatically after login
    pub launch_league: bool,
    /// Close the launcher after a successful login
    pub close_after_login: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            riot_client_path: String::new(),
            login_delay_secs: 3.0,
            launch_league: true,
            close_after_login: false,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Data {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub settings: Settings,
}

pub fn data_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "LolAccountLauncher")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn data_file() -> PathBuf {
    data_dir().join("accounts.json")
}

impl Data {
    pub fn load() -> Self {
        fs::read_to_string(data_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = data_file();
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn new_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}")
}

// Passwords never touch the JSON file: they live in the OS credential store
// (Windows Credential Manager / macOS Keychain).

fn entry(id: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, id).context("credential store unavailable")
}

pub fn set_password(id: &str, password: &str) -> Result<()> {
    entry(id)?.set_password(password).context("could not save password")
}

pub fn get_password(id: &str) -> Result<String> {
    entry(id)?.get_password().context("no saved password for this account")
}

pub fn delete_password(id: &str) {
    if let Ok(e) = entry(id) {
        let _ = e.delete_credential();
    }
}
