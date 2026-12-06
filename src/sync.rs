//! Sync of the vault file with a private GitHub repo via the Contents API.

use crate::vault::{self, OpenError, VaultContents, VaultKey};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteError {
    /// The file changed on GitHub since we read it.
    Conflict,
    Auth,
    NotFound,
    Network(String),
    Other(String),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteError::Conflict => write!(f, "The vault changed on GitHub at the same time — try again"),
            RemoteError::Auth => write!(f, "GitHub token invalid or expired — paste a new one in Settings"),
            RemoteError::NotFound => write!(f, "Repo not found, or the token has no access to it"),
            RemoteError::Network(e) => write!(f, "Offline — changes are saved locally and will sync later ({e})"),
            RemoteError::Other(e) => write!(f, "GitHub error: {e}"),
        }
    }
}

pub trait Remote {
    /// Current file bytes and blob sha, or None if the file does not exist yet.
    fn get(&self) -> Result<Option<(Vec<u8>, String)>, RemoteError>;
    /// Write the file; `prev_sha` must be the sha we based the change on
    /// (None = create). Returns the new sha.
    fn put(&self, bytes: &[u8], prev_sha: Option<&str>) -> Result<String, RemoteError>;
}

// ---------- GitHub ----------

pub struct GitHubRemote {
    repo: String,
    path: String,
    token: String,
    agent: ureq::Agent,
}

/// Validate "owner/name".
pub fn parse_repo(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches("https://github.com/").trim_end_matches('/').trim_end_matches(".git");
    let (owner, name) = s.split_once('/')?;
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

impl GitHubRemote {
    pub fn new(repo: &str, path: &str, token: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        Self { repo: repo.into(), path: path.into(), token: token.trim().into(), agent }
    }

    fn url(&self, suffix: &str) -> String {
        format!("https://api.github.com/repos/{}{suffix}", self.repo)
    }

    fn send(&self, req: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<(u16, String), RemoteError> {
        let mut resp = self.with_headers(req).call().map_err(|e| RemoteError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().map_err(|e| RemoteError::Network(e.to_string()))?;
        Ok((status, body))
    }

    fn with_headers<B>(&self, req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        req.header("Authorization", format!("Bearer {}", self.token))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "lol-account-launcher")
    }
}

/// Map a non-success status to an error.
pub fn status_error(status: u16, body: &str) -> RemoteError {
    let msg = || {
        serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
            .unwrap_or_else(|| format!("HTTP {status}"))
    };
    match status {
        401 => RemoteError::Auth,
        403 if body.contains("rate limit") => RemoteError::Other(msg()),
        403 | 404 => RemoteError::NotFound,
        409 | 422 => RemoteError::Conflict,
        _ => RemoteError::Other(msg()),
    }
}

/// Parse a Contents API GET response into (bytes, sha).
pub fn parse_get_body(body: &str) -> Result<(Vec<u8>, String), RemoteError> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| RemoteError::Other(format!("bad response: {e}")))?;
    let sha = v.get("sha").and_then(|s| s.as_str()).ok_or_else(|| RemoteError::Other("no sha in response".into()))?;
    let content: String = v
        .get("content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| RemoteError::Other("no content in response".into()))?
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = B64.decode(content).map_err(|e| RemoteError::Other(format!("bad content: {e}")))?;
    Ok((bytes, sha.to_string()))
}

impl Remote for GitHubRemote {
    fn get(&self) -> Result<Option<(Vec<u8>, String)>, RemoteError> {
        let (status, body) = self.send(self.agent.get(&self.url(&format!("/contents/{}", self.path))))?;
        match status {
            200 => parse_get_body(&body).map(Some),
            404 => {
                // 404 is also what GitHub returns for a repo we can't see.
                let (s, b) = self.send(self.agent.get(&self.url("")))?;
                if s == 200 { Ok(None) } else { Err(status_error(s, &b)) }
            }
            s => Err(status_error(s, &body)),
        }
    }

    fn put(&self, bytes: &[u8], prev_sha: Option<&str>) -> Result<String, RemoteError> {
        let mut body = serde_json::json!({ "message": "Update vault", "content": B64.encode(bytes) });
        if let Some(sha) = prev_sha {
            body["sha"] = sha.into();
        }
        let req = self.with_headers(self.agent.put(&self.url(&format!("/contents/{}", self.path))));
        let mut resp = req.send(body.to_string()).map_err(|e| RemoteError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(|e| RemoteError::Network(e.to_string()))?;
        if status != 200 && status != 201 {
            return Err(status_error(status, &text));
        }
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| RemoteError::Other(format!("bad response: {e}")))?;
        v.pointer("/content/sha")
            .and_then(|s| s.as_str())
            .map(String::from)
            .ok_or_else(|| RemoteError::Other("no sha in response".into()))
    }
}

// ---------- engine ----------

#[derive(Debug)]
pub struct SyncOutcome {
    pub contents: VaultContents,
    /// Sha of the remote file now matching `contents`.
    pub sha: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub pushed: bool,
}

#[derive(Debug)]
pub enum SyncError {
    /// The remote vault uses a different master password; carries its bytes
    /// so the UI can unlock it with the new password.
    NeedsPassword(Vec<u8>),
    Remote(RemoteError),
    Vault(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::NeedsPassword(_) => {
                write!(f, "The master password was changed on another PC — enter the new one")
            }
            SyncError::Remote(e) => write!(f, "{e}"),
            SyncError::Vault(e) => write!(f, "{e}"),
        }
    }
}

const MAX_ATTEMPTS: usize = 3;

/// One pull-merge-push cycle. Never touches local files.
pub fn sync_once(
    remote: &dyn Remote,
    key: &VaultKey,
    local: &VaultContents,
    last_sha: &str,
    pending_push: bool,
    now: u64,
) -> Result<SyncOutcome, SyncError> {
    let mut local = local.clone();
    local.normalize(now);
    let enc = |c: &VaultContents| vault::encrypt(c, key).map_err(|e| SyncError::Vault(format!("{e:#}")));

    for _ in 0..MAX_ATTEMPTS {
        let (merged, base_sha, need_push) = match remote.get().map_err(SyncError::Remote)? {
            None => (local.clone(), None, true),
            Some((_, sha)) if sha == last_sha => (local.clone(), Some(sha), pending_push),
            Some((bytes, sha)) => {
                let mut theirs = match vault::decrypt(&bytes, key) {
                    Ok(c) => c,
                    Err(OpenError::DifferentSalt) => return Err(SyncError::NeedsPassword(bytes)),
                    Err(e) => return Err(SyncError::Vault(format!("Could not open the vault on GitHub: {e}"))),
                };
                theirs.normalize(now);
                let mut merged = vault::merge(&local, &theirs);
                merged.normalize(now);
                let need = merged != theirs;
                (merged, Some(sha), need)
            }
        };
        if !need_push {
            return Ok(SyncOutcome { contents: merged, sha: base_sha.unwrap_or_default(), pushed: false });
        }
        match remote.put(&enc(&merged)?, base_sha.as_deref()) {
            Ok(sha) => return Ok(SyncOutcome { contents: merged, sha, pushed: true }),
            Err(RemoteError::Conflict) => continue,
            Err(e) => return Err(SyncError::Remote(e)),
        }
    }
    Err(SyncError::Remote(RemoteError::Conflict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::{acc, test_key};
    use std::cell::RefCell;

    /// In-memory remote. `conflicts` makes the next N puts fail with Conflict
    /// (and simulates another PC writing in between by bumping the sha).
    #[derive(Default)]
    struct Fake {
        file: RefCell<Option<(Vec<u8>, String)>>,
        counter: RefCell<u32>,
        conflicts: RefCell<u32>,
        puts: RefCell<u32>,
        fail: RefCell<Option<RemoteError>>,
    }

    impl Fake {
        fn set(&self, bytes: Vec<u8>) {
            *self.counter.borrow_mut() += 1;
            *self.file.borrow_mut() = Some((bytes, format!("sha{}", self.counter.borrow())));
        }
        fn sha(&self) -> String {
            self.file.borrow().as_ref().map(|f| f.1.clone()).unwrap_or_default()
        }
        fn contents(&self, key: &VaultKey) -> VaultContents {
            vault::decrypt(&self.file.borrow().as_ref().unwrap().0, key).unwrap()
        }
    }

    impl Remote for Fake {
        fn get(&self) -> Result<Option<(Vec<u8>, String)>, RemoteError> {
            if let Some(e) = self.fail.borrow().clone() {
                return Err(e);
            }
            Ok(self.file.borrow().clone())
        }
        fn put(&self, bytes: &[u8], prev: Option<&str>) -> Result<String, RemoteError> {
            *self.puts.borrow_mut() += 1;
            if *self.conflicts.borrow() > 0 {
                *self.conflicts.borrow_mut() -= 1;
                return Err(RemoteError::Conflict);
            }
            let cur = self.file.borrow().as_ref().map(|f| f.1.clone());
            if cur.as_deref() != prev {
                return Err(RemoteError::Conflict);
            }
            self.set(bytes.to_vec());
            Ok(self.sha())
        }
    }

    fn c(accs: Vec<vault::VaultAccount>) -> VaultContents {
        VaultContents { accounts: accs }
    }

    #[test]
    fn empty_remote_gets_pushed() {
        let k = test_key("pw");
        let r = Fake::default();
        let out = sync_once(&r, &k, &c(vec![acc("a", 1)]), "", true, 10).unwrap();
        assert!(out.pushed);
        assert_eq!(out.sha, r.sha());
        assert_eq!(r.contents(&k), c(vec![acc("a", 1)]));
    }

    #[test]
    fn unchanged_remote_and_nothing_pending_does_nothing() {
        let k = test_key("pw");
        let r = Fake::default();
        r.set(vault::encrypt(&c(vec![acc("a", 1)]), &k).unwrap());
        let out = sync_once(&r, &k, &c(vec![acc("a", 1)]), &r.sha(), false, 10).unwrap();
        assert!(!out.pushed);
        assert_eq!(*r.puts.borrow(), 0);
    }

    #[test]
    fn unchanged_remote_with_pending_pushes() {
        let k = test_key("pw");
        let r = Fake::default();
        r.set(vault::encrypt(&c(vec![acc("a", 1)]), &k).unwrap());
        let local = c(vec![acc("a", 1), acc("b", 2)]);
        let out = sync_once(&r, &k, &local, &r.sha(), true, 10).unwrap();
        assert!(out.pushed);
        assert_eq!(r.contents(&k), local);
    }

    #[test]
    fn remote_ahead_is_pulled_without_push() {
        let k = test_key("pw");
        let r = Fake::default();
        r.set(vault::encrypt(&c(vec![acc("a", 1)]), &k).unwrap());
        let old = r.sha();
        r.set(vault::encrypt(&c(vec![acc("a", 1), acc("b", 5)]), &k).unwrap());
        let out = sync_once(&r, &k, &c(vec![acc("a", 1)]), &old, false, 10).unwrap();
        assert!(!out.pushed);
        assert_eq!(out.contents, c(vec![acc("a", 1), acc("b", 5)]));
        assert_eq!(out.sha, r.sha());
    }

    #[test]
    fn both_changed_are_merged_and_pushed() {
        let k = test_key("pw");
        let r = Fake::default();
        r.set(vault::encrypt(&c(vec![acc("a", 1)]), &k).unwrap());
        let old = r.sha();
        r.set(vault::encrypt(&c(vec![acc("a", 1), acc("remote", 5)]), &k).unwrap());
        let out = sync_once(&r, &k, &c(vec![acc("a", 1), acc("local", 6)]), &old, true, 10).unwrap();
        assert!(out.pushed);
        let want = c(vec![acc("a", 1), acc("local", 6), acc("remote", 5)]);
        assert_eq!(out.contents, want);
        assert_eq!(r.contents(&k), want);
    }

    #[test]
    fn conflict_retries_then_succeeds() {
        let k = test_key("pw");
        let r = Fake::default();
        *r.conflicts.borrow_mut() = 2;
        let out = sync_once(&r, &k, &c(vec![acc("a", 1)]), "", true, 10).unwrap();
        assert!(out.pushed);
        assert_eq!(*r.puts.borrow(), 3);
    }

    #[test]
    fn three_conflicts_give_up() {
        let k = test_key("pw");
        let r = Fake::default();
        *r.conflicts.borrow_mut() = 3;
        let err = sync_once(&r, &k, &c(vec![acc("a", 1)]), "", true, 10).unwrap_err();
        assert!(matches!(err, SyncError::Remote(RemoteError::Conflict)));
    }

    #[test]
    fn changed_password_elsewhere_needs_password() {
        let r = Fake::default();
        let other = crate::vault::VaultKey::derive(
            "new",
            &crate::vault::KdfParams { alg: "argon2id".into(), m_kib: 64, t: 1, p: 1, salt: B64.encode([3u8; 16]) },
        )
        .unwrap();
        r.set(vault::encrypt(&c(vec![acc("a", 1)]), &other).unwrap());
        let err = sync_once(&r, &test_key("pw"), &c(vec![]), "", false, 10).unwrap_err();
        assert!(matches!(err, SyncError::NeedsPassword(_)));
        assert_eq!(*r.puts.borrow(), 0);
    }

    #[test]
    fn remote_errors_surface() {
        let k = test_key("pw");
        for e in [RemoteError::Auth, RemoteError::Network("down".into())] {
            let r = Fake::default();
            *r.fail.borrow_mut() = Some(e.clone());
            let err = sync_once(&r, &k, &c(vec![acc("a", 1)]), "", true, 10).unwrap_err();
            assert!(matches!(err, SyncError::Remote(ref got) if *got == e));
        }
    }

    #[test]
    fn parses_github_get_body_with_newlines() {
        let payload = B64.encode(b"{\"hello\":\"world, this is long enough to wrap the base64 line\"}");
        let wrapped = format!("{}\n{}\n", &payload[..20], &payload[20..]);
        let body = serde_json::json!({ "sha": "abc123", "content": wrapped, "encoding": "base64" }).to_string();
        let (bytes, sha) = parse_get_body(&body).unwrap();
        assert_eq!(sha, "abc123");
        assert_eq!(bytes, b"{\"hello\":\"world, this is long enough to wrap the base64 line\"}");
    }

    #[test]
    fn status_codes_map() {
        assert_eq!(status_error(401, ""), RemoteError::Auth);
        assert_eq!(status_error(404, ""), RemoteError::NotFound);
        assert_eq!(status_error(409, ""), RemoteError::Conflict);
        assert_eq!(status_error(422, ""), RemoteError::Conflict);
        assert_eq!(status_error(500, r#"{"message":"boom"}"#), RemoteError::Other("boom".into()));
    }

    #[test]
    fn repo_parsing() {
        assert_eq!(parse_repo("me/vault").as_deref(), Some("me/vault"));
        assert_eq!(parse_repo(" https://github.com/me/my-vault.git ").as_deref(), Some("me/my-vault"));
        assert_eq!(parse_repo("me"), None);
        assert_eq!(parse_repo("me/a b"), None);
        assert_eq!(parse_repo("me/a/b"), None);
    }
}

/// Live check against the real GitHub API. Opt-in:
/// LOLVAULT_TEST_REPO=owner/name LOLVAULT_TEST_TOKEN=... cargo test live_github -- --ignored
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn live_github() {
        let repo = std::env::var("LOLVAULT_TEST_REPO").expect("LOLVAULT_TEST_REPO");
        let token = std::env::var("LOLVAULT_TEST_TOKEN").expect("LOLVAULT_TEST_TOKEN");
        let r = GitHubRemote::new(&repo, "selftest.lolvault", &token);
        assert_eq!(r.get().unwrap(), None, "selftest file must not exist yet");
        let sha1 = r.put(b"one", None).unwrap();
        assert_eq!(r.get().unwrap(), Some((b"one".to_vec(), sha1.clone())));
        assert_eq!(r.put(b"dup", None).unwrap_err(), RemoteError::Conflict, "create over existing");
        let sha2 = r.put(b"two", Some(&sha1)).unwrap();
        assert_eq!(r.put(b"stale", Some(&sha1)).unwrap_err(), RemoteError::Conflict, "stale sha");
        assert_eq!(r.get().unwrap().unwrap(), (b"two".to_vec(), sha2));
        let bad = GitHubRemote::new(&repo, "selftest.lolvault", "ghp_invalid");
        assert_eq!(bad.get().unwrap_err(), RemoteError::Auth);
        let missing = GitHubRemote::new(&format!("{repo}-does-not-exist"), "x", &token);
        assert_eq!(missing.get().unwrap_err(), RemoteError::NotFound);
    }
}
