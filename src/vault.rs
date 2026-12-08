//! Encrypted vault: one file holding every account *and* its password,
//! protected by a master password (Argon2id -> XChaCha20-Poly1305).
//! The exact bytes of this file are what gets synced to GitHub.

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
use zeroize::{Zeroize, Zeroizing};

pub const FORMAT: &str = "lolvault";
pub const VERSION: u32 = 1;
const AAD: &[u8] = b"lolvault-v1";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
pub const KEY_LEN: usize = 32;
/// Tombstones older than this are dropped on save.
const TOMBSTONE_TTL_SECS: u64 = 90 * 86_400;

// ---------- contents ----------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultContents {
    pub accounts: Vec<VaultAccount>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VaultAccount {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub last_used: Option<u64>,
    /// Bumped on create/edit/delete, not on login.
    #[serde(default)]
    pub updated_at: u64,
    /// Tombstone, kept so a delete propagates to other PCs.
    #[serde(default)]
    pub deleted: bool,
    /// Shown at the top of the list.
    #[serde(default)]
    pub pinned: bool,
    /// "Name#TAG"; filled from the client after a login, or typed in.
    #[serde(default)]
    pub riot_id: String,
    /// Last known rank/level. Merged by its own `checked_at`, not `updated_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<RankStats>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RankStats {
    /// Equipped summoner icon (0 = unknown).
    pub profile_icon: u32,
    pub level: u32,
    pub solo: Option<Rank>,
    pub flex: Option<Rank>,
    /// Riot's account id, cached so API refreshes skip the Riot ID lookup.
    pub puuid: String,
    pub checked_at: u64,
    /// Estimated MMR from the last ranked games (Riot API only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmr: Option<MmrEstimate>,
    /// Solo/Duo decay bank as the League client reported it (Diamond and above).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decay: Option<DecayBank>,
    /// The last Solo/Duo games, newest first (at most `FORM_GAMES`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub form: Vec<FormGame>,
    /// Solo/Duo rank over time, one point per change (oldest first).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lp_history: Vec<LpPoint>,
    /// Every champion with mastery points, most points first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mastery: Vec<ChampMastery>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChampMastery {
    pub champion: u32,
    pub level: u32,
    pub points: u64,
}

/// Points kept per account (about a season of active play).
pub const LP_HISTORY_MAX: usize = 300;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LpPoint {
    /// Unix seconds.
    pub at: u64,
    /// Rank on one scale (`rank::score`): 100 per division, Master 0 LP = 2800.
    pub score: i32,
}

/// How many recent games the form dots show.
pub const FORM_GAMES: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormGame {
    /// "EUW1_123…", so later refreshes only fetch new games.
    pub match_id: String,
    /// When the game ended (unix seconds).
    pub played_at: u64,
    pub win: bool,
    /// Ended by an early surrender (remake): neither win nor loss.
    pub remake: bool,
    /// Champion id; 0 for games saved before details were kept.
    pub champion: u32,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    /// Minions plus monsters.
    pub cs: u32,
    /// Game length in seconds.
    pub duration: u32,
}

/// Days left before Solo/Duo decay starts, as read from the League client at `read_at`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DecayBank {
    pub days: u32,
    pub read_at: u64,
}

/// Riot doesn't publish MMR; like other MMR sites this guesses it from the
/// average current rank of the other players in the last ranked games.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MmrEstimate {
    /// Newest match it includes ("EUW1_123…").
    pub match_id: String,
    /// 420 = Solo/Duo, 440 = Flex.
    pub queue: u32,
    /// When the newest game ended (unix seconds).
    pub played_at: u64,
    /// Average rank on one scale: 100 per division, Iron IV 0 LP = 0, Master 0 LP = 2800.
    pub score: i32,
    /// Ranked players the average is made of (all games together).
    pub players: u32,
    /// Whether the account won the newest game.
    pub win: bool,
    /// The games averaged, newest first (up to `MMR_GAMES`). Empty in estimates
    /// saved by older versions, which came from the newest game alone.
    pub games: Vec<LobbyGame>,
}

/// Solo/Duo games the MMR estimate averages over.
pub const MMR_GAMES: usize = 5;

/// One game's lobby: the average current Solo/Duo rank of the other players.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LobbyGame {
    pub match_id: String,
    pub played_at: u64,
    pub score: i32,
    /// Ranked players of the other 9 (games with fewer than 3 don't count).
    pub players: u32,
    pub win: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rank {
    /// "GOLD", "MASTER", …
    pub tier: String,
    /// "I".."IV"; empty for Master and above.
    pub division: String,
    pub lp: i32,
    pub wins: u32,
    pub losses: u32,
}

impl VaultAccount {
    /// Name shown in the app: the Riot ID, else the old display name, else the username.
    pub fn display_name(&self) -> &str {
        [&self.riot_id, &self.label, &self.username].into_iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or("?")
    }
}

impl VaultContents {
    pub fn live(&self) -> impl Iterator<Item = &VaultAccount> {
        self.accounts.iter().filter(|a| !a.deleted)
    }

    pub fn live_count(&self) -> usize {
        self.live().count()
    }

    pub fn get(&self, id: &str) -> Option<&VaultAccount> {
        self.accounts.iter().find(|a| a.id == id && !a.deleted)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut VaultAccount> {
        self.accounts.iter_mut().find(|a| a.id == id && !a.deleted)
    }

    /// Insert or replace by id.
    pub fn upsert(&mut self, acc: VaultAccount) {
        match self.accounts.iter_mut().find(|a| a.id == acc.id) {
            Some(slot) => *slot = acc,
            None => self.accounts.push(acc),
        }
    }

    /// Turn an account into a tombstone.
    pub fn delete(&mut self, id: &str, now: u64) {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.id == id) {
            a.deleted = true;
            a.updated_at = now;
            a.password.zeroize();
            a.password.clear();
            a.username.clear();
            a.note.clear();
            a.riot_id.clear();
            a.stats = None;
        }
    }

    /// Drop old tombstones and sort by id so equal contents compare equal.
    pub fn normalize(&mut self, now: u64) {
        self.accounts
            .retain(|a| !a.deleted || now.saturating_sub(a.updated_at) <= TOMBSTONE_TTL_SECS);
        self.accounts.sort_by(|a, b| a.id.cmp(&b.id));
    }
}

/// Merge two copies of the vault. Newer `updated_at` wins per account (tie:
/// local); `last_used` is the max of both sides.
pub fn merge(local: &VaultContents, remote: &VaultContents) -> VaultContents {
    let mut out: Vec<VaultAccount> = Vec::new();
    for l in &local.accounts {
        match remote.accounts.iter().find(|r| r.id == l.id) {
            None => out.push(l.clone()),
            Some(r) => {
                let mut win = if r.updated_at > l.updated_at { r.clone() } else { l.clone() };
                win.last_used = l.last_used.max(r.last_used);
                let checked = |s: &Option<RankStats>| s.as_ref().map(|s| s.checked_at);
                win.stats = if checked(&r.stats) > checked(&l.stats) { r.stats.clone() } else { l.stats.clone() };
                if win.deleted {
                    win.stats = None;
                }
                out.push(win);
            }
        }
    }
    for r in &remote.accounts {
        if !local.accounts.iter().any(|l| l.id == r.id) {
            out.push(r.clone());
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    VaultContents { accounts: out }
}

// ---------- key ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KdfParams {
    pub alg: String,
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
    pub salt: String,
}

impl KdfParams {
    pub fn new_random() -> Result<Self> {
        Ok(Self {
            alg: "argon2id".into(),
            m_kib: 65_536,
            t: 3,
            p: 1,
            salt: B64.encode(random_bytes::<SALT_LEN>()?),
        })
    }

    pub fn salt_bytes(&self) -> Result<Vec<u8>> {
        B64.decode(&self.salt).context("bad salt in vault")
    }
}

/// A derived key together with the KDF parameters (incl. salt) it belongs to.
#[derive(Clone)]
pub struct VaultKey {
    pub kdf: KdfParams,
    pub key: Zeroizing<[u8; KEY_LEN]>,
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultKey").field("kdf", &self.kdf).finish_non_exhaustive()
    }
}

impl VaultKey {
    pub fn derive(password: &str, kdf: &KdfParams) -> Result<Self> {
        if kdf.alg != "argon2id" {
            bail!("unsupported key derivation '{}'", kdf.alg);
        }
        let params = argon2::Params::new(kdf.m_kib, kdf.t, kdf.p, Some(KEY_LEN))
            .map_err(|e| anyhow!("bad key derivation parameters: {e}"))?;
        let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        argon
            .hash_password_into(password.as_bytes(), &kdf.salt_bytes()?, key.as_mut())
            .map_err(|e| anyhow!("key derivation failed: {e}"))?;
        Ok(Self { kdf: kdf.clone(), key })
    }

    /// New key with a fresh random salt (new vault / password change).
    pub fn create(password: &str) -> Result<Self> {
        Self::derive(password, &KdfParams::new_random()?)
    }

    /// Serialise for the "remember on this PC" keyring entry.
    pub fn to_remembered(&self) -> String {
        let json = serde_json::json!({ "kdf": self.kdf, "key": B64.encode(self.key.as_ref()) });
        json.to_string()
    }

    pub fn from_remembered(s: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let kdf: KdfParams = serde_json::from_value(v.get("kdf")?.clone()).ok()?;
        let mut raw = Zeroizing::new(B64.decode(v.get("key")?.as_str()?).ok()?);
        if raw.len() != KEY_LEN {
            return None;
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&raw);
        raw.zeroize();
        Some(Self { kdf, key })
    }
}

// ---------- envelope ----------

#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub format: String,
    pub version: u32,
    pub kdf: KdfParams,
    pub cipher: String,
    pub nonce: String,
    pub ciphertext: String,
}

#[derive(Debug, PartialEq)]
pub enum OpenError {
    /// Wrong master password, or the file was tampered with.
    WrongKey,
    /// The key was derived for a different salt (password changed elsewhere).
    DifferentSalt,
    Invalid(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::WrongKey => write!(f, "Wrong master password"),
            OpenError::DifferentSalt => write!(f, "The vault's master password was changed on another PC"),
            OpenError::Invalid(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for OpenError {}

impl Envelope {
    pub fn parse(bytes: &[u8]) -> Result<Self, OpenError> {
        let env: Envelope =
            serde_json::from_slice(bytes).map_err(|e| OpenError::Invalid(format!("vault file is damaged: {e}")))?;
        if env.format != FORMAT {
            return Err(OpenError::Invalid("not a vault file".into()));
        }
        if env.version > VERSION {
            return Err(OpenError::Invalid(
                "vault was made by a newer version of the launcher — please update".into(),
            ));
        }
        if env.cipher != "xchacha20poly1305" {
            return Err(OpenError::Invalid(format!("unsupported cipher '{}'", env.cipher)));
        }
        Ok(env)
    }
}

pub fn encrypt(contents: &VaultContents, key: &VaultKey) -> Result<Vec<u8>> {
    let plain = Zeroizing::new(serde_json::to_vec(contents)?);
    let nonce_bytes = random_bytes::<NONCE_LEN>()?;
    let nonce = XNonce::try_from(&nonce_bytes[..]).map_err(|_| anyhow!("nonce size"))?;
    let cipher = XChaCha20Poly1305::new_from_slice(key.key.as_ref()).map_err(|_| anyhow!("key size"))?;
    let ct = cipher
        .encrypt(&nonce, Payload { msg: &plain, aad: AAD })
        .map_err(|_| anyhow!("encryption failed"))?;
    let env = Envelope {
        format: FORMAT.into(),
        version: VERSION,
        kdf: key.kdf.clone(),
        cipher: "xchacha20poly1305".into(),
        nonce: B64.encode(nonce_bytes),
        ciphertext: B64.encode(ct),
    };
    Ok(serde_json::to_vec_pretty(&env)?)
}

pub fn decrypt(bytes: &[u8], key: &VaultKey) -> Result<VaultContents, OpenError> {
    let env = Envelope::parse(bytes)?;
    if env.kdf != key.kdf {
        return Err(OpenError::DifferentSalt);
    }
    decrypt_env(&env, key)
}

fn decrypt_env(env: &Envelope, key: &VaultKey) -> Result<VaultContents, OpenError> {
    let bad = |what: &str| OpenError::Invalid(format!("vault file is damaged ({what})"));
    let nonce_bytes = B64.decode(&env.nonce).map_err(|_| bad("nonce"))?;
    let nonce = XNonce::try_from(&nonce_bytes[..]).map_err(|_| bad("nonce"))?;
    let ct = B64.decode(&env.ciphertext).map_err(|_| bad("ciphertext"))?;
    let cipher = XChaCha20Poly1305::new_from_slice(key.key.as_ref()).map_err(|_| bad("key"))?;
    let plain = Zeroizing::new(
        cipher
            .decrypt(&nonce, Payload { msg: &ct, aad: AAD })
            .map_err(|_| OpenError::WrongKey)?,
    );
    serde_json::from_slice(&plain).map_err(|e| bad(&e.to_string()))
}

/// Unlock a vault file with the master password. Returns the key (bound to the
/// file's own KDF params) and the contents.
pub fn open_with_password(bytes: &[u8], password: &str) -> Result<(VaultKey, VaultContents), OpenError> {
    let env = Envelope::parse(bytes)?;
    let key = VaultKey::derive(password, &env.kdf).map_err(|e| OpenError::Invalid(format!("{e:#}")))?;
    let contents = decrypt_env(&env, &key)?;
    Ok((key, contents))
}

// ---------- files ----------

pub fn read_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

pub fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no random source: {e}"))?;
    Ok(b)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Cheap KDF params so tests run fast.
    pub fn test_key(password: &str) -> VaultKey {
        let kdf = KdfParams { alg: "argon2id".into(), m_kib: 64, t: 1, p: 1, salt: B64.encode([7u8; 16]) };
        VaultKey::derive(password, &kdf).unwrap()
    }

    pub fn acc(id: &str, updated_at: u64) -> VaultAccount {
        VaultAccount {
            id: id.into(),
            label: format!("label-{id}-{updated_at}"),
            username: format!("user-{id}"),
            password: format!("pw-{id}"),
            updated_at,
            ..Default::default()
        }
    }

    fn contents(accs: Vec<VaultAccount>) -> VaultContents {
        VaultContents { accounts: accs }
    }

    #[test]
    fn roundtrip() {
        let k = test_key("hunter22");
        let c = contents(vec![acc("a", 1), acc("b", 2)]);
        let bytes = encrypt(&c, &k).unwrap();
        assert_eq!(decrypt(&bytes, &k).unwrap(), c);
        let (k2, c2) = open_with_password(&bytes, "hunter22").unwrap();
        assert_eq!(c2, c);
        assert_eq!(*k2.key, *k.key);
    }

    #[test]
    fn wrong_password_fails() {
        let bytes = encrypt(&contents(vec![acc("a", 1)]), &test_key("right")).unwrap();
        assert_eq!(open_with_password(&bytes, "wrong").unwrap_err(), OpenError::WrongKey);
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let k = test_key("pw");
        let bytes = encrypt(&contents(vec![acc("a", 1)]), &k).unwrap();
        let mut env: Envelope = serde_json::from_slice(&bytes).unwrap();
        let mut ct = B64.decode(&env.ciphertext).unwrap();
        ct[0] ^= 1;
        env.ciphertext = B64.encode(ct);
        let bytes = serde_json::to_vec(&env).unwrap();
        assert_eq!(decrypt(&bytes, &k).unwrap_err(), OpenError::WrongKey);
    }

    #[test]
    fn newer_version_rejected() {
        let k = test_key("pw");
        let bytes = encrypt(&VaultContents::default(), &k).unwrap();
        let mut env: Envelope = serde_json::from_slice(&bytes).unwrap();
        env.version = 2;
        let bytes = serde_json::to_vec(&env).unwrap();
        assert!(matches!(decrypt(&bytes, &k), Err(OpenError::Invalid(m)) if m.contains("newer version")));
    }

    #[test]
    fn fresh_nonce_each_time() {
        let k = test_key("pw");
        let c = contents(vec![acc("a", 1)]);
        assert_ne!(encrypt(&c, &k).unwrap(), encrypt(&c, &k).unwrap());
    }

    #[test]
    fn params_read_from_file() {
        // A key made with other params still opens via the password because
        // open_with_password derives with the file's params.
        let kdf = KdfParams { alg: "argon2id".into(), m_kib: 128, t: 2, p: 1, salt: B64.encode([9u8; 16]) };
        let k = VaultKey::derive("pw", &kdf).unwrap();
        let bytes = encrypt(&contents(vec![acc("a", 1)]), &k).unwrap();
        let (k2, _) = open_with_password(&bytes, "pw").unwrap();
        assert_eq!(k2.kdf, kdf);
    }

    #[test]
    fn different_salt_detected() {
        let bytes = encrypt(&contents(vec![acc("a", 1)]), &test_key("pw")).unwrap();
        let other = VaultKey::derive(
            "pw",
            &KdfParams { alg: "argon2id".into(), m_kib: 64, t: 1, p: 1, salt: B64.encode([1u8; 16]) },
        )
        .unwrap();
        assert_eq!(decrypt(&bytes, &other).unwrap_err(), OpenError::DifferentSalt);
    }

    #[test]
    fn remembered_key_roundtrip() {
        let k = test_key("pw");
        let k2 = VaultKey::from_remembered(&k.to_remembered()).unwrap();
        assert_eq!(*k2.key, *k.key);
        assert_eq!(k2.kdf, k.kdf);
        assert!(VaultKey::from_remembered("garbage").is_none());
    }

    #[test]
    fn merge_one_sided_adds_kept() {
        let m = merge(&contents(vec![acc("a", 1)]), &contents(vec![acc("b", 1)]));
        let ids: Vec<_> = m.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn merge_newer_edit_wins_and_tie_prefers_local() {
        let m = merge(&contents(vec![acc("a", 5)]), &contents(vec![acc("a", 9)]));
        assert_eq!(m.accounts[0].label, "label-a-9");
        let m = merge(&contents(vec![acc("a", 9)]), &contents(vec![acc("a", 5)]));
        assert_eq!(m.accounts[0].label, "label-a-9");
        let mut l = acc("a", 5);
        l.label = "local".into();
        let mut r = acc("a", 5);
        r.label = "remote".into();
        let m = merge(&contents(vec![l]), &contents(vec![r]));
        assert_eq!(m.accounts[0].label, "local");
    }

    #[test]
    fn merge_delete_vs_edit() {
        let mut del = acc("a", 10);
        del.deleted = true;
        // newer delete beats older edit
        let m = merge(&contents(vec![acc("a", 5)]), &contents(vec![del.clone()]));
        assert!(m.accounts[0].deleted);
        // newer edit beats older delete
        let m = merge(&contents(vec![del]), &contents(vec![acc("a", 20)]));
        assert!(!m.accounts[0].deleted);
    }

    #[test]
    fn merge_last_used_is_max() {
        let mut l = acc("a", 9);
        l.last_used = Some(100);
        let mut r = acc("a", 1);
        r.last_used = Some(200);
        let m = merge(&contents(vec![l]), &contents(vec![r]));
        assert_eq!(m.accounts[0].last_used, Some(200));
        assert_eq!(m.accounts[0].updated_at, 9);
    }

    #[test]
    fn merge_stats_newest_check_wins() {
        let stats = |t| Some(RankStats { level: t as u32, checked_at: t, ..Default::default() });
        let mut l = acc("a", 9);
        l.stats = stats(100);
        let mut r = acc("a", 1);
        r.stats = stats(200);
        let m = merge(&contents(vec![l.clone()]), &contents(vec![r]));
        assert_eq!(m.accounts[0].stats.as_ref().unwrap().checked_at, 200);
        assert_eq!(m.accounts[0].label, l.label);
        // Local stats are kept when the remote has none.
        let m = merge(&contents(vec![l]), &contents(vec![acc("a", 50)]));
        assert_eq!(m.accounts[0].stats.as_ref().unwrap().checked_at, 100);
    }

    #[test]
    fn normalize_prunes_only_old_tombstones() {
        let now = 1_000 * 86_400;
        let mut old = acc("old", now - 91 * 86_400);
        old.deleted = true;
        let mut recent = acc("recent", now - 10 * 86_400);
        recent.deleted = true;
        let ancient_live = acc("live", 1);
        let mut c = contents(vec![old, recent, ancient_live]);
        c.normalize(now);
        let ids: Vec<_> = c.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["live", "recent"]);
    }
}
