//! Updates through Velopack, prepared but quiet: when the app runs from an installation
//! (Setup.exe or the portable package), it asks the update source once per start, in the
//! background, whether a newer version exists. The interface then offers "Eine neue Version
//! ist verfügbar" with a button that downloads it and restarts the app, but only outside a
//! call; the app never restarts on its own.
//!
//! What the request reveals: the computer's IP address to the update host and, for an HTTP
//! source, the installed version, the app id ("VidConfer") and the channel (`releases.win.json`)
//! in the address. The per-installation staging id that Velopack would add for staged
//! roll-outs is left empty. A GitHub source asks `api.github.com` for the newest releases and
//! fetches their `releases.<channel>.json`. Nothing else is sent; no telemetry.
//!
//! The source: `VIDCONFER_UPDATE_URL`, else the setting `updateUrl` in einstellungen.json,
//! else the GitHub releases of the public repository. "off" switches the check off.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use velopack::bundle::Manifest;
use velopack::sources::{GithubSource, HttpSource, UpdateSource};
use velopack::{Error, HttpOptions, UpdateCheck, UpdateInfo, UpdateManager, VelopackAsset, VelopackAssetFeed};

/// The public repository whose GitHub releases carry the Velopack packages.
pub const DEFAULT_SOURCE: &str = "https://github.com/henningmattes/VidConfer";
/// Overrides the source (also "off").
pub const ENV_URL: &str = "VIDCONFER_UPDATE_URL";
/// Diagnostics: write the result of the check as JSON to this file.
pub const ENV_REPORT: &str = "VIDCONFER_UPDATE_REPORT";

pub const TEXT_AVAILABLE: &str = "Eine neue Version ist verfügbar";

/// Where updates come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Off,
    /// GitHub releases of `https://github.com/OWNER/REPO`.
    Github(String),
    /// A folder with `releases.<channel>.json` and the packages; always ends with `/`.
    Http(String),
}

impl Source {
    pub fn describe(&self) -> String {
        match self {
            Source::Off => "off".into(),
            Source::Github(url) | Source::Http(url) => url.clone(),
        }
    }
}

/// The first of environment variable, setting and built-in default that is set decides.
pub fn select_source(env: Option<&str>, setting: Option<&str>) -> Result<Source, String> {
    let chosen = [env, setting]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|v| !v.is_empty())
        .unwrap_or(DEFAULT_SOURCE);
    parse_source(chosen)
}

/// `https://github.com/OWNER/REPO` (GitHub releases), another `https://` address (a folder
/// served over HTTP), `http://` only for this computer (tests), or "off".
pub fn parse_source(value: &str) -> Result<Source, String> {
    let value = value.trim();
    if ["off", "aus", "none"].contains(&value.to_ascii_lowercase().as_str()) {
        return Ok(Source::Off);
    }
    let lower = value.to_ascii_lowercase();
    let (secure, rest) = if lower.starts_with("https://") {
        (true, &value[8..])
    } else if lower.starts_with("http://") {
        (false, &value[7..])
    } else {
        return Err(format!("Die Update-Adresse muss mit https:// beginnen: {value}"));
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    }
    .to_ascii_lowercase();
    if host.is_empty() || authority.contains('@') || value.contains(['?', '#', ' ', '\\']) {
        return Err(format!("Ungültige Update-Adresse: {value}"));
    }
    if !secure && !["localhost", "127.0.0.1", "::1"].contains(&host.as_str()) {
        return Err(format!("Unverschlüsseltes http:// ist nur für diesen Computer erlaubt: {value}"));
    }
    if host == "github.com" || host == "www.github.com" {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let [owner, repo] = parts[..] else {
            return Err(format!("Erwartet wird https://github.com/BESITZER/REPOSITORY: {value}"));
        };
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        return Ok(Source::Github(format!("https://github.com/{owner}/{repo}")));
    }
    let mut url = value.to_owned();
    if !url.ends_with('/') {
        url.push('/');
    }
    Ok(Source::Http(url))
}

/// An HTTP source without the per-installation staging id in the address.
struct PrivateHttpSource(HttpSource);

impl UpdateSource for PrivateHttpSource {
    fn get_release_feed(&self, channel: &str, app: &Manifest, _staged_user_id: &str) -> Result<VelopackAssetFeed, Error> {
        self.0.get_release_feed(channel, app, "")
    }

    fn download_release_entry(&self, asset: &VelopackAsset, local_file: &Path, progress: Option<Sender<i16>>) -> Result<(), Error> {
        self.0.download_release_entry(asset, local_file, progress)
    }
}

fn update_source(source: &Source) -> Option<Box<dyn UpdateSource>> {
    match source {
        Source::Off => None,
        Source::Github(url) => Some(Box::new(GithubSource::new(url, None, false))),
        Source::Http(url) => {
            // A dead server must not keep the thread forever; downloads may take a while.
            let options = HttpOptions { TimeoutMilliseconds: 15 * 60 * 1000, ..Default::default() };
            Some(Box::new(PrivateHttpSource(HttpSource::new_with_options(url, options))))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// Switched off, or the check has not finished.
    Idle,
    /// Not installed with Velopack (a development build): no request is made.
    NotInstalled,
    Checking,
    UpToDate,
    Available { version: String },
    Downloading { version: String },
    /// Downloaded; applied when the app restarts.
    Ready { version: String },
    /// The check or the download failed (no network, no releases yet); the interface stays quiet
    /// after a failed check.
    Failed { message: String, version: Option<String> },
}

type Repaint = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    state: UpdateState,
    current: Option<String>,
    manager: Option<UpdateManager>,
    update: Option<UpdateInfo>,
    repaint: Option<Repaint>,
    dismissed: bool,
}

/// The update check of this process (at most one per start).
pub struct Updater {
    source: Source,
    inner: Mutex<Inner>,
    report: Option<PathBuf>,
}

impl Updater {
    /// Starts the check in the background, unless the source is off or the app is not
    /// installed.
    pub fn start(source: Source, report: Option<PathBuf>) -> Arc<Updater> {
        let updater = Arc::new(Updater {
            source,
            inner: Mutex::new(Inner {
                state: UpdateState::Idle,
                current: None,
                manager: None,
                update: None,
                repaint: None,
                dismissed: false,
            }),
            report,
        });
        let Some(source) = update_source(&updater.source) else {
            updater.write_report();
            return updater;
        };
        let worker = updater.clone();
        let spawned = std::thread::Builder::new().name("vidconfer-update".into()).spawn(move || worker.check(source));
        if spawned.is_err() {
            updater.set(UpdateState::Failed { message: "thread".into(), version: None });
        }
        updater
    }

    /// For interface tests: an updater that only reports `state` (no check, no request).
    #[doc(hidden)]
    pub fn with_state(state: UpdateState) -> Arc<Updater> {
        let updater = Updater::start(Source::Off, None);
        updater.inner.lock().unwrap().state = state;
        updater
    }

    fn check(&self, source: Box<dyn UpdateSource>) {
        // Fails without a Velopack installation (Update.exe next to the app's folder).
        let manager = match UpdateManager::new_boxed(source, None, None) {
            Ok(manager) => manager,
            Err(_) => return self.set(UpdateState::NotInstalled),
        };
        self.inner.lock().unwrap().current = Some(manager.get_current_version_as_string());
        self.set(UpdateState::Checking);
        let state = match manager.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(info)) => {
                let version = info.TargetFullRelease.Version.clone();
                self.inner.lock().unwrap().update = Some(*info);
                UpdateState::Available { version }
            }
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => UpdateState::UpToDate,
            Err(error) => UpdateState::Failed { message: error.to_string(), version: None },
        };
        self.inner.lock().unwrap().manager = Some(manager);
        self.set(state);
    }

    fn set(&self, state: UpdateState) {
        let repaint = {
            let mut inner = self.inner.lock().unwrap();
            inner.state = state;
            inner.repaint.clone()
        };
        self.write_report();
        if let Some(repaint) = repaint {
            repaint();
        }
    }

    /// The interface's repaint callback (the check may finish before the window exists).
    pub fn set_repaint(&self, repaint: Repaint) {
        self.inner.lock().unwrap().repaint = Some(repaint);
    }

    pub fn state(&self) -> UpdateState {
        self.inner.lock().unwrap().state.clone()
    }

    /// "Später": no notice for the rest of this start.
    pub fn dismiss(&self) {
        self.inner.lock().unwrap().dismissed = true;
    }

    pub fn dismissed(&self) -> bool {
        self.inner.lock().unwrap().dismissed
    }

    /// Downloads the update in the background; [`UpdateState::Ready`] afterwards.
    pub fn download(self: &Arc<Self>) {
        let (manager, update) = {
            let inner = self.inner.lock().unwrap();
            if !matches!(inner.state, UpdateState::Available { .. } | UpdateState::Failed { version: Some(_), .. }) {
                return;
            }
            match (inner.manager.clone(), inner.update.clone()) {
                (Some(m), Some(u)) => (m, u),
                _ => return,
            }
        };
        let version = update.TargetFullRelease.Version.clone();
        self.set(UpdateState::Downloading { version: version.clone() });
        let worker = self.clone();
        let _ = std::thread::Builder::new().name("vidconfer-update-download".into()).spawn(move || {
            let state = match manager.download_updates(&update, None) {
                Ok(()) => UpdateState::Ready { version },
                Err(error) => UpdateState::Failed { message: error.to_string(), version: Some(version) },
            };
            worker.set(state);
        });
    }

    /// Hands the downloaded update to Velopack's updater, which waits until this process has
    /// exited, applies it and starts the new version. The caller closes the window right
    /// after (only outside a call).
    pub fn apply_after_exit(&self) -> Result<(), String> {
        let inner = self.inner.lock().unwrap();
        let (Some(manager), Some(update), UpdateState::Ready { .. }) = (&inner.manager, &inner.update, &inner.state) else {
            return Err("Kein heruntergeladenes Update.".into());
        };
        manager
            .wait_exit_then_apply_updates(update, false, true, Vec::<String>::new())
            .map_err(|e| e.to_string())
    }

    /// Diagnostics (`VIDCONFER_UPDATE_REPORT`): the state as JSON, written after every change.
    fn write_report(&self) {
        let Some(path) = &self.report else { return };
        let inner = self.inner.lock().unwrap();
        let (state, version, message) = match &inner.state {
            UpdateState::Idle => ("idle", None, None),
            UpdateState::NotInstalled => ("not-installed", None, None),
            UpdateState::Checking => ("checking", None, None),
            UpdateState::UpToDate => ("up-to-date", None, None),
            UpdateState::Available { version } => ("available", Some(version.clone()), None),
            UpdateState::Downloading { version } => ("downloading", Some(version.clone()), None),
            UpdateState::Ready { version } => ("ready", Some(version.clone()), None),
            UpdateState::Failed { message, version } => ("failed", version.clone(), Some(message.clone())),
        };
        let report = serde_json::json!({
            "source": self.source.describe(),
            "current": inner.current,
            "state": state,
            "version": version,
            "message": message,
        });
        let _ = std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_the_setting_and_the_default() {
        assert_eq!(select_source(None, None), Ok(Source::Github(DEFAULT_SOURCE.into())));
        assert_eq!(select_source(Some(""), Some("  ")), Ok(Source::Github(DEFAULT_SOURCE.into())));
        assert_eq!(
            select_source(None, Some("https://video.if-schule.de/downloads/windows")),
            Ok(Source::Http("https://video.if-schule.de/downloads/windows/".into()))
        );
        assert_eq!(
            select_source(Some("http://localhost:4879/"), Some("https://video.if-schule.de/downloads/windows/")),
            Ok(Source::Http("http://localhost:4879/".into()))
        );
        assert_eq!(select_source(Some("off"), None), Ok(Source::Off));
        assert_eq!(select_source(None, Some("AUS")), Ok(Source::Off));
    }

    #[test]
    fn github_addresses_become_release_sources() {
        assert_eq!(parse_source("https://github.com/henningmattes/VidConfer/"), Ok(Source::Github(DEFAULT_SOURCE.into())));
        assert_eq!(parse_source("https://GitHub.com/henningmattes/VidConfer.git"), Ok(Source::Github(DEFAULT_SOURCE.into())));
        assert!(parse_source("https://github.com/henningmattes").is_err());
        assert!(parse_source("https://github.com/a/b/releases").is_err());
    }

    #[test]
    fn unsafe_or_odd_addresses_are_refused() {
        assert!(parse_source("http://video.if-schule.de/downloads/windows/").is_err(), "plain http to a server");
        assert!(parse_source("ftp://example.org/").is_err());
        assert!(parse_source("C:\\Releases").is_err());
        assert!(parse_source("https://user:pw@example.org/").is_err());
        assert!(parse_source("https://example.org/?x=1").is_err());
        assert!(parse_source("https:///").is_err());
        assert_eq!(parse_source("http://127.0.0.1:4879"), Ok(Source::Http("http://127.0.0.1:4879/".into())));
        assert_eq!(parse_source("http://[::1]:4879/r"), Ok(Source::Http("http://[::1]:4879/r/".into())));
    }

    #[test]
    fn a_development_build_makes_no_request() {
        // The test binary is not installed with Velopack: the check ends without a request
        // (the local address would fail loudly if it were contacted: nothing listens there).
        let report = std::env::temp_dir().join(format!("vidconfer-update-test-{}.json", std::process::id()));
        let updater = Updater::start(Source::Http("http://127.0.0.1:9/".into()), Some(report.clone()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(updater.state(), UpdateState::Idle | UpdateState::Checking) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(updater.state(), UpdateState::NotInstalled);
        let text = std::fs::read_to_string(&report).unwrap();
        assert!(text.contains("not-installed"), "{text}");
        let _ = std::fs::remove_file(report);
        assert_eq!(Updater::start(Source::Off, None).state(), UpdateState::Idle);
    }
}
