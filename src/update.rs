//! Self-update from the latest GitHub release: compare versions, download the
//! release .exe, check its SHA-256 against the digest GitHub publishes, then
//! swap it in place of the running exe (Windows allows renaming a running exe).

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};

const LATEST: &str = "https://api.github.com/repos/Kalleculated/lol-account-launcher/releases/latest";
const UA: &str = "warded-updater";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// "0.1.3" (no leading v).
    pub version: String,
    pub page: String,
    pub exe_url: String,
    pub size: u64,
    /// Lower-case hex SHA-256 of the exe.
    pub sha256: String,
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(timeout))).build().into()
}

/// The latest release, whatever its version.
pub fn latest() -> Result<Release> {
    let body = agent(15)
        .get(LATEST)
        .header("User-Agent", UA)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("could not reach GitHub")?
        .body_mut()
        .read_to_string()
        .context("could not read the release info")?;
    parse_release(&body)
}

pub fn parse_release(json: &str) -> Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json).context("bad release info")?;
    let tag = v["tag_name"].as_str().context("release has no tag")?;
    // "Warded-v…exe"; releases from before the rename only have "AccountLauncher-v…exe".
    let exe = |prefix: &str| {
        v["assets"].as_array().into_iter().flatten().find(move |a| a["name"].as_str().is_some_and(|n| n.starts_with(prefix) && n.ends_with(".exe")))
    };
    let asset = exe("Warded-").or_else(|| exe("AccountLauncher-")).context("release has no .exe")?;
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("release .exe has no SHA-256 digest")?
        .to_ascii_lowercase();
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        exe_url: asset["browser_download_url"].as_str().context("asset has no URL")?.to_string(),
        size: asset["size"].as_u64().unwrap_or(0),
        sha256,
    })
}

fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next().unwrap_or(Some(0))?, it.next().unwrap_or(Some(0))?))
}

pub fn is_newer(candidate: &str, than: &str) -> bool {
    matches!((parse_version(candidate), parse_version(than)), (Some(a), Some(b)) if a > b)
}

fn old_path(exe: &std::path::Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Download and verify `rel`, then put it where the running exe is. Returns
/// the exe path to start. The old exe is left as `<name>.old` and removed on
/// the next start.
pub fn install(rel: &Release) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("could not find the running exe")?;
    install_to(rel, exe)
}

fn install_to(rel: &Release, exe: PathBuf) -> Result<PathBuf> {
    let bytes = agent(300)
        .get(&rel.exe_url)
        .header("User-Agent", UA)
        .call()
        .context("download failed")?
        .body_mut()
        .with_config()
        .limit(200 * 1024 * 1024)
        .read_to_vec()
        .context("download failed")?;
    verify(rel, &bytes)?;

    let mut new_name = exe.file_name().unwrap_or_default().to_os_string();
    new_name.push(".new");
    let new = exe.with_file_name(new_name);
    std::fs::write(&new, &bytes).with_context(|| format!("could not write {} (is the folder read-only?)", new.display()))?;

    let old = old_path(&exe);
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e).context("could not move the running exe aside");
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // put the old one back
        let _ = std::fs::remove_file(&new);
        return Err(e).context("could not put the new exe in place");
    }
    Ok(exe)
}

fn verify(rel: &Release, bytes: &[u8]) -> Result<()> {
    if rel.size > 0 && bytes.len() as u64 != rel.size {
        bail!("download is incomplete ({} of {} bytes)", bytes.len(), rel.size);
    }
    if !bytes.starts_with(b"MZ") {
        bail!("download is not a Windows program");
    }
    let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if hash != rel.sha256 {
        bail!("download does not match the release checksum");
    }
    Ok(())
}

/// Remove the exe left behind by the last update, if any.
pub fn cleanup_old() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.1.2", "0.1.1"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("garbage", "0.1.1"));
        assert!(is_newer("0.1.10", "0.1.9"));
    }

    #[test]
    fn parses_github_release() {
        let json = r#"{"tag_name":"v0.1.3","html_url":"https://github.com/x/y/releases/tag/v0.1.3","assets":[
            {"name":"AccountLauncher-v0.1.3-windows-x64.zip","browser_download_url":"https://z/zip","size":5,"digest":"sha256:00"},
            {"name":"AccountLauncher-v0.1.3.exe","browser_download_url":"https://z/exe","size":42,
             "digest":"sha256:FBF8451B01631AC883BBC82F35CCFE30BB8722EB291C971C84B81DC7301F9C84"}]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.version, "0.1.3");
        assert_eq!(r.exe_url, "https://z/exe");
        assert_eq!(r.size, 42);
        assert_eq!(r.sha256, "fbf8451b01631ac883bbc82f35ccfe30bb8722eb291c971c84b81dc7301f9c84");
        // No digest → refuse (nothing to verify against).
        assert!(parse_release(&json.replace("\"digest\":\"sha256:FBF", "\"x\":\"")).is_err());
        // After the rename: the Warded exe wins over the copy under the old name.
        let both = json.replace(
            r#"{"name":"AccountLauncher-v0.1.3.exe""#,
            r#"{"name":"Warded-v0.1.3.exe","browser_download_url":"https://z/new","size":7,"digest":"sha256:FBF8451B01631AC883BBC82F35CCFE30BB8722EB291C971C84B81DC7301F9C84"},
               {"name":"AccountLauncher-v0.1.3.exe""#,
        );
        assert_eq!(parse_release(&both).unwrap().exe_url, "https://z/new");
    }

    /// Network: downloads the real latest release over a dummy exe.
    #[test]
    #[ignore]
    fn install_latest_over_dummy() {
        let dir = std::env::temp_dir().join(format!("lolvault-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Warded.exe");
        std::fs::write(&exe, b"old").unwrap();
        let rel = latest().unwrap();
        assert_eq!(install_to(&rel, exe.clone()).unwrap(), exe);
        let new = std::fs::read(&exe).unwrap();
        assert_eq!(new.len() as u64, rel.size);
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"old");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn verify_checks_hash_and_size() {
        let bytes = b"MZ hello".to_vec();
        let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let rel = Release { version: "1".into(), page: String::new(), exe_url: String::new(), size: 8, sha256: hash };
        assert!(verify(&rel, &bytes).is_ok());
        assert!(verify(&rel, b"MZ hellO").is_err());
        assert!(verify(&Release { size: 9, ..rel.clone() }, &bytes).is_err());
        assert!(verify(&rel, b"PK hello").is_err());
    }
}
