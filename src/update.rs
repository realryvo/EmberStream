//! Self-update from GitHub Releases: check, download, verify, swap the exe and restart.
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// "owner/name". GitHub Actions sets this while building a release, so builds made
/// anywhere else have updates switched off.
const REPO: Option<&str> = option_env!("GITHUB_REPOSITORY");
const API: &str = "https://api.github.com";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const EXE: &str = "EmberStream.exe";

#[derive(Clone, PartialEq)]
pub enum State {
    Checking,
    /// Nothing to install (up to date, offline, or updates are off).
    Idle,
    Downloading(String),
    Ready { version: String, file: PathBuf },
}

pub type Updater = Arc<Mutex<State>>;

fn parse(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.trim_start_matches('v').split('.').map(|p| p.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn newer(found: &str, than: &str) -> bool {
    matches!((parse(found), parse(than)), (Some(a), Some(b)) if a > b)
}

fn get(url: &str) -> Result<ureq::Response, String> {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(30))
        .build()
        .get(url)
        .set("User-Agent", "EmberStream")
        .call()
        .map_err(|e| e.to_string())
}

/// Download the latest release if it is newer than `have`.
fn fetch(repo: &str, have: &str, state: &Updater) -> Result<Option<(String, PathBuf)>, String> {
    let release: serde_json::Value = get(&format!("{API}/repos/{repo}/releases/latest"))?.into_json().map_err(|e| e.to_string())?;
    let version = release["tag_name"].as_str().unwrap_or_default().trim_start_matches('v').to_string();
    if !newer(&version, have) {
        return Ok(None);
    }
    let asset = |name: &str| {
        release["assets"]
            .as_array()
            .and_then(|all| all.iter().find(|a| a["name"] == name))
            .and_then(|a| a["browser_download_url"].as_str())
            .ok_or(format!("the release has no {name}"))
    };
    let (exe_url, sum_url) = (asset(EXE)?, asset(&format!("{EXE}.sha256"))?);
    *state.lock().unwrap() = State::Downloading(version.clone());
    let expected = get(sum_url)?.into_string().map_err(|e| e.to_string())?;
    let expected = expected.split_whitespace().next().unwrap_or_default().to_lowercase();
    let mut bytes = Vec::new();
    get(exe_url)?.into_reader().take(200_000_000).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err("the download was damaged".into());
    }
    let dir = crate::config::data_dir().join("update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("EmberStream-{version}.exe"));
    std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
    Ok(Some((version, file)))
}

/// Check now, then every 30 minutes while the app stays open.
pub fn start() -> Updater {
    // Left behind by the previous update.
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("old.exe"));
    }
    let Some(repo) = REPO else { return Arc::new(Mutex::new(State::Idle)) };
    let state: Updater = Arc::new(Mutex::new(State::Checking));
    let shared = state.clone();
    std::thread::spawn(move || loop {
        let before = shared.lock().unwrap().clone();
        let have = match &before {
            State::Ready { version, .. } => version.clone(),
            _ => CURRENT.to_string(),
        };
        let next = match fetch(repo, &have, &shared) {
            Ok(Some((version, file))) => State::Ready { version, file },
            // Keep an update that is already waiting.
            _ if matches!(before, State::Ready { .. }) => before,
            _ => State::Idle,
        };
        *shared.lock().unwrap() = next;
        std::thread::sleep(Duration::from_secs(30 * 60));
    });
    state
}

/// Put `file` where this program is and start it. The caller must then quit.
pub fn install(file: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = exe.with_extension("old.exe");
    let _ = std::fs::remove_file(&old);
    // Windows lets a running exe be renamed, but not overwritten.
    std::fs::rename(&exe, &old).map_err(|e| format!("cannot write to the app's folder ({e})"))?;
    let started = std::fs::copy(file, &exe)
        .and_then(|_| std::process::Command::new(&exe).arg("--updated").spawn());
    if let Err(e) = started {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare_as_numbers() {
        assert!(super::newer("v0.10.0", "0.9.3"));
        assert!(!super::newer("0.5.0", "0.5.0"));
        assert!(!super::newer("0.4.9", "0.5.0"));
        assert!(!super::newer("nightly", "0.5.0"));
    }
}
