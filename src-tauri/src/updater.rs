use crate::notify::Ctx;
use serde::Deserialize;
use std::fs;
use std::io::Read;
#[cfg(windows)]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

use crate::brand::{RELEASE_ASSET as ASSET, REPOSITORY};

pub const RELEASES: &str = "https://github.com/xKineticK/vilauncher-plus/releases";
/// The small file each release carries beside its downloads (`.github/workflows/build.yml`):
/// its tag, and each download's name, size and SHA-256. The update check reads it from
/// `github.com/<repo>/releases/latest/download/`, which is not GitHub's API and does not count
/// against the API's 60 requests an hour per network; the API is asked only when the latest
/// release has no such file (releases made before it).
const MANIFEST: &str = "latest.json";
/// Whether this system's launcher updates itself: VILauncher.exe on Windows, the `.app` on
/// macOS. Linux (AppImage or .deb) is told of a new release the same way, and its Update opens
/// the release's page instead of downloading.
pub const SELF_UPDATE: bool = cfg!(any(windows, target_os = "macos"));
/// The largest manifest or API answer read.
const MAX_ANSWER: u64 = 1024 * 1024;
/// The largest download accepted: the portable exe on Windows, the app bundle's tarball on
/// macOS. Only a guard against a nonsense size, since GitHub's size and SHA-256 are checked
/// after: 2.0's exe (87 MB, with the GTA VI art) went past the old 64 MB bound and every
/// Windows launcher refused it (#223), so it leaves room for years of growth.
const MAX_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

// Linux never downloads an update (see `SELF_UPDATE`), so it never reads the checks.
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
pub struct DownloadedUpdate {
    pub path: PathBuf,
    size: u64,
    digest: String,
}

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Release),
    Downloading,
    Downloaded(DownloadedUpdate),
    Failed(String),
    /// GitHub limits requests from this network until this time (Unix seconds).
    Limited(u64),
}

#[derive(Default)]
pub struct Updater {
    pub state: State,
    pub restart_requested: bool,
    pub restart_error: Option<String>,
    /// The newer release the last check found, kept while it downloads, once it is ready and
    /// after a failed download: the window names it in each of those, and Update tries it again.
    pub release: Option<Release>,
    /// Bytes of the download received so far, and its size, for the update screen's bar.
    pub progress: Arc<Progress>,
    result: Option<Receiver<Result<State, String>>>,
}

/// A download's progress, written by its thread and read by the window's snapshot.
#[derive(Default)]
pub struct Progress {
    pub got: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    /// Bytes received so far and the download's size (0 until the size is known).
    pub fn read(&self) -> (u64, u64) {
        (
            self.got.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

impl Updater {
    pub fn poll(&mut self) {
        let Some(result) = &self.result else { return };
        self.state = match result.try_recv() {
            Ok(Ok(state)) => state,
            Ok(Err(error)) => State::Failed(error),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                State::Failed(msg_str!("Update task stopped unexpectedly.").into())
            }
        };
        self.result = None;
        self.keep_release();
    }

    /// Keeps the release a check found; forgets it when the check says this version is current.
    fn keep_release(&mut self) {
        match &self.state {
            State::Available(release) => self.release = Some(release.clone()),
            State::Current => self.release = None,
            _ => {}
        }
    }

    pub fn check(&mut self, ctx: &Ctx) {
        self.restart_requested = false;
        self.restart_error = None;
        self.start(ctx, State::Checking, check_release);
    }

    /// Downloads the release found: from "available", or again after a failed download.
    /// Anything else (a download already running, one ready) is left as it is.
    pub fn download(&mut self, ctx: &Ctx) {
        if !SELF_UPDATE {
            return;
        }
        let release = match (&self.state, &self.release) {
            (State::Available(release), _) => release.clone(),
            (State::Failed(_) | State::Limited(_), Some(release)) => release.clone(),
            _ => return,
        };
        self.restart_requested = true;
        self.restart_error = None;
        let progress = Arc::new(Progress::default());
        self.progress = progress.clone();
        let repaint = ctx.clone();
        self.start(ctx, State::Downloading, move || {
            download_release(&release, &progress, &repaint)
        });
    }

    fn start(
        &mut self,
        ctx: &Ctx,
        state: State,
        task: impl FnOnce() -> Result<State, String> + Send + 'static,
    ) {
        self.state = state;
        let (send, receive) = mpsc::channel();
        self.result = Some(receive);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(task());
            ctx.request_repaint();
        });
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(crate::brand::USER_AGENT)
        .build()
}

fn version(tag: &str) -> Option<[u32; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut version = [0; 3];
    for number in &mut version {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

fn check_release() -> Result<State, String> {
    let release = match manifest_release()? {
        Lookup::Found(release) => release,
        Lookup::Limited(until) => return Ok(State::Limited(until)),
        Lookup::Missing => match api_release()? {
            Lookup::Found(release) => release,
            Lookup::Limited(until) => return Ok(State::Limited(until)),
            Lookup::Missing => return Ok(State::Current),
        },
    };
    let available = version(&release.tag_name)
        .ok_or(msg_str!("The release tag is not a supported version."))?;
    let current =
        version(env!("CARGO_PKG_VERSION")).ok_or(msg_str!("The installed version is invalid."))?;
    // A release without this system's download is not offered (a macOS build may follow later).
    // Linux updates from the release's page (see [`SELF_UPDATE`]), so any newer release is.
    if available > current && (!SELF_UPDATE || pick_asset(&release, ASSET).is_ok()) {
        Ok(State::Available(release))
    } else {
        Ok(State::Current)
    }
}

/// What a source says of the latest release.
enum Lookup {
    Found(Release),
    /// No release, or (for the manifest) none it can describe: the next source is asked.
    Missing,
    /// GitHub limits requests from this network until this time (Unix seconds).
    Limited(u64),
}

#[derive(Deserialize)]
struct Manifest {
    tag_name: String,
    assets: Vec<ManifestAsset>,
}

#[derive(Deserialize)]
struct ManifestAsset {
    name: String,
    size: u64,
    sha256: String,
}

/// The release a `latest.json` describes; `None` when it is not one.
fn parse_manifest(bytes: &[u8]) -> Option<Release> {
    let manifest: Manifest = serde_json::from_slice(bytes).ok()?;
    version(&manifest.tag_name)?;
    Some(Release {
        tag_name: manifest.tag_name,
        assets: manifest
            .assets
            .into_iter()
            .map(|asset| {
                let hex = asset.sha256.len() == 64
                    && asset.sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
                Asset {
                    name: asset.name,
                    size: asset.size,
                    digest: hex.then(|| format!("sha256:{}", asset.sha256)),
                }
            })
            .collect(),
    })
}

/// The latest release's `latest.json`, from github.com (not the API: see [`MANIFEST`]).
fn manifest_release() -> Result<Lookup, String> {
    let url = format!("{RELEASES}/latest/download/{MANIFEST}");
    match agent().get(&url).call() {
        Ok(response) => {
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(MAX_ANSWER)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            // A manifest this version cannot read is left to the API.
            Ok(parse_manifest(&bytes).map_or(Lookup::Missing, Lookup::Found))
        }
        Err(ureq::Error::Status(status, response)) => {
            let header = |name: &str| response.header(name).map(str::to_owned);
            Ok(
                match crate::github::limit_of(status, header, "", crate::github::now()) {
                    Some(until) => Lookup::Limited(until),
                    // No release yet, one made before the manifest (404), or a hiccup: the API.
                    None => Lookup::Missing,
                },
            )
        }
        Err(error) => Err(error.to_string()),
    }
}

/// The latest release from GitHub's API, for releases without a manifest.
fn api_release() -> Result<Lookup, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    match crate::github::get(&url, MAX_ANSWER) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Lookup::Found)
            .map_err(|error| error.to_string()),
        Err(crate::github::Error::Status(404)) => Ok(Lookup::Missing),
        Err(crate::github::Error::Limited(until)) => Ok(Lookup::Limited(until)),
        Err(crate::github::Error::Status(status)) => Err(msg!(
            "GitHub answered the update check with an error (HTTP {status})."
        )),
        Err(crate::github::Error::TooLarge) => {
            Err(msg_str!("GitHub’s answer to the update check was too large.").into())
        }
        Err(crate::github::Error::Other(error)) => Err(error),
    }
}

/// What the window says while GitHub limits requests from this network: the minutes left,
/// counted each time the window asks, so it stays true.
pub fn limit_message(until: u64, now: u64) -> String {
    if until <= now {
        return msg_str!("GitHub was limiting requests from your network. Try again now, or download the update from the releases page.").into();
    }
    let minutes = (until - now).div_ceil(60);
    msg!("GitHub is limiting requests from your network right now. Try again in {minutes} min, or download the update from the releases page.")
}

/// The asset for this system in a release, or a message saying there is none.
fn pick_asset<'a>(release: &'a Release, asset_name: &str) -> Result<&'a Asset, String> {
    release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| msg!("This release has no {file} download.", file = asset_name))
}

/// Downloads the release's file for this system: `Downloaded`, or `Limited` while GitHub
/// refuses for now.
fn download_release(release: &Release, progress: &Progress, ctx: &Ctx) -> Result<State, String> {
    let asset = pick_asset(release, ASSET)?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .ok_or(msg_str!(
            "GitHub did not provide a SHA-256 checksum for the download."
        ))?;
    if !size_accepted(asset.size) {
        return Err(msg_str!("The download size is outside the supported limit.").into());
    }
    // github.com's download link, never the API's asset endpoint, which the API's limit counts.
    let url = format!("{RELEASES}/download/{}/{ASSET}", release.tag_name);
    let response = match agent().get(&url).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            let header = |name: &str| response.header(name).map(str::to_owned);
            return match crate::github::limit_of(status, header, "", crate::github::now()) {
                Some(until) => Ok(State::Limited(until)),
                None => Err(ureq::Error::Status(status, response).to_string()),
            };
        }
        Err(error) => return Err(error.to_string()),
    };
    progress.total.store(asset.size, Ordering::Relaxed);
    let reader = response.into_reader().take(asset.size + 1);
    let mut told = 0u64;
    let step = (asset.size / 100).max(1);
    let bytes = read_counting(reader, asset.size, |got| {
        progress.got.store(got, Ordering::Relaxed);
        // The window hears of it about every 1%, not for every chunk.
        if got - told >= step {
            told = got;
            ctx.request_repaint();
        }
    })
    .map_err(|error| error.to_string())?;
    if !matches_asset(&bytes, asset.size, digest) {
        return Err(
            msg_str!("The download did not match GitHub’s size and SHA-256 checksum.").into(),
        );
    }
    let folder = crate::default_workspace()
        .join("updates")
        .join(&release.tag_name);
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let temporary = folder.join(format!("{ASSET}.{}.tmp", std::process::id()));
    let executable = folder.join(ASSET);
    fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    if let Err(error) = fs::rename(&temporary, &executable) {
        let _ = fs::remove_file(temporary);
        return Err(error.to_string());
    }
    Ok(State::Downloaded(DownloadedUpdate {
        path: executable,
        size: asset.size,
        digest: digest.to_owned(),
    }))
}

/// Whether a release file of `size` bytes is downloaded at all: not empty, not past `MAX_BYTES`.
fn size_accepted(size: u64) -> bool {
    size > 0 && size <= MAX_BYTES
}

/// Reads `reader` to its end, telling `got` the bytes so far after each chunk. An
/// interrupted read is tried again, as `read_to_end` does.
fn read_counting(
    mut reader: impl Read,
    size: u64,
    mut got: impl FnMut(u64),
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        bytes.extend_from_slice(&chunk[..read]);
        got(bytes.len() as u64);
    }
}

/// Replaces the running launcher and starts the new one. Windows: the
/// portable exe beside it. macOS: the whole `.app` bundle.
#[cfg(windows)]
pub fn restart_with(update: &DownloadedUpdate) -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let staged = executable.with_extension(format!("vilauncher-{}.tmp", std::process::id()));
    let backup = executable.with_extension("vilauncher-previous.exe");
    let source = fs::File::open(&update.path)
        .map_err(|error| msg!("Could not open the downloaded update: {error}"))?;
    let mut bytes = Vec::new();
    source
        .take(update.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if !matches_asset(&bytes, update.size, &update.digest) {
        return Err(msg_str!(
            "The downloaded update changed on disk. Check for updates and download it again."
        )
        .into());
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|error| msg!("Could not stage the update beside VILauncher: {error}"))?;
    let write_result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = (|| -> Result<(), String> {
        write_result.map_err(|error| msg!("Could not save the staged update: {error}"))?;
        match fs::remove_file(&backup) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(msg!("Could not remove the previous update backup: {error}")),
        }
        fs::rename(&executable, &backup)
            .map_err(|error| msg!("Could not move the running launcher aside: {error}"))?;
        let restore = |message: String| match fs::rename(&backup, &executable) {
            Ok(()) => message,
            Err(error) => msg!(
                "{message} Could not restore the previous version: {error}. Backup: {path}",
                path = backup.display()
            ),
        };
        fs::rename(&staged, &executable)
            .map_err(|error| restore(msg!("Could not put the update in place: {error}")))?;
        // `--updated`: started by the update, so it does not play on open (#313).
        if let Err(error) = std::process::Command::new(&executable)
            .arg("--updated")
            .spawn()
        {
            return Err(restore(msg!("Could not start the new version: {error}")));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// Copies an `.app` bundle (or a folder) with `ditto`: it keeps symlinks,
/// permission bits, extended attributes and the code signature intact, which
/// `fs::copy` per file does not.
#[cfg(target_os = "macos")]
fn copy_bundle(from: &PathBuf, to: &Path) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/ditto")
        .arg(from)
        .arg(to)
        .status()
        .map_err(|error| format!("ditto did not run: {error}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| "ditto could not copy the new app bundle".to_string())
}

/// Drops Gatekeeper's quarantine flag so the replaced app starts without a
/// prompt. Best effort: a copy made by `ditto` from a local file may carry none.
#[cfg(target_os = "macos")]
fn clear_quarantine(path: &Path) {
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(path)
        .status();
}

/// Replaces the running `.app` bundle with the downloaded one and starts it.
///
/// The archive's SHA-256 is checked again, it is unpacked into a staging
/// folder on the same volume, its program is checked, and only then is the
/// old bundle moved aside. Any failure puts the old bundle back; a bundle on
/// a read-only volume (a mounted DMG, `/Applications` for another user) is
/// replaced through `osascript` with an administrator prompt instead.
#[cfg(target_os = "macos")]
pub fn restart_with(update: &DownloadedUpdate) -> Result<(), String> {
    fn quoted(path: &std::path::Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
    }

    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let bundle = exe
        .ancestors()
        .find(|part| part.extension().is_some_and(|ext| ext == "app"))
        .ok_or("The launcher is not running from an .app bundle, so it cannot replace itself.")?
        .to_path_buf();
    let parent = bundle
        .parent()
        .ok_or("The app bundle has no folder.")?
        .to_path_buf();
    let name = bundle
        .file_name()
        .ok_or("The app bundle has no name.")?
        .to_owned();
    let stem = name.to_string_lossy().trim_end_matches(".app").to_owned();
    let backup = parent.join(format!(".{stem}.previous"));
    let source = fs::File::open(&update.path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    source
        .take(update.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if !matches_asset(&bytes, update.size, &update.digest) {
        return Err(
            "The downloaded update changed on disk. Check for updates and download it again."
                .into(),
        );
    }
    // A fresh staging folder next to the bundle, so the last steps are renames.
    let staging = update
        .path
        .with_file_name(format!("staged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    let unpack = std::process::Command::new("/usr/bin/tar")
        .arg("-xzf")
        .arg(&update.path)
        .arg("-C")
        .arg(&staging)
        .status()
        .map_err(|error| format!("Could not unpack the update: {error}"))?;
    if !unpack.success() {
        return Err("The downloaded update could not be unpacked.".into());
    }
    let staged_app = fs::read_dir(&staging)
        .map_err(|error| error.to_string())?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "app") && path.is_dir())
        .ok_or("The update archive holds no .app bundle.")?;
    let program = staged_app.join("Contents").join("MacOS");
    let ok = fs::read_dir(&program)
        .ok()
        .map(|mut entries| entries.any(|e| e.is_ok_and(|e| e.path().is_file())))
        .unwrap_or(false);
    if !ok {
        return Err("The update's app bundle holds no program.".into());
    }

    // Into place beside the bundle under its own hidden name (never the bundle's own path,
    // which `ditto` would merge into and a failed swap would then delete), then swap with
    // renames.
    let target = parent.join(format!(".{stem}.incoming.app"));
    if parent_is_read_only(&parent) {
        // A bundle owned by another user: ask for an administrator to do the same steps.
        let script = format!(
            "rm -rf {target} && /usr/bin/ditto {staged} {target} && rm -rf {bundle} && mv {target} {bundle}",
            target = quoted(&target),
            staged = quoted(&staged_app),
            bundle = quoted(&bundle),
        );
        let script = script.replace('\\', "\\\\").replace('"', "\\\"");
        let status = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                &format!("do shell script \"{script}\" with administrator privileges"),
            ])
            .status()
            .map_err(|error| {
                format!("{error} (the update is ready in {})", staged_app.display())
            })?;
        if !status.success() {
            return Err(format!(
                "macOS did not allow replacing the app. Move it to a folder you own, or install the update from {} yourself.",
                staged_app.display()
            ));
        }
    } else {
        let _ = fs::remove_dir_all(&target);
        if let Err(error) = copy_bundle(&staged_app, &target) {
            let _ = fs::remove_dir_all(&target);
            return Err(format!("Could not put the update in place: {error}"));
        }
        clear_quarantine(&target);
        let _ = fs::remove_dir_all(&backup);
        if let Err(error) = fs::rename(&bundle, &backup) {
            let _ = fs::remove_dir_all(&target);
            return Err(format!(
                "Could not move the running launcher aside: {error}"
            ));
        }
        if let Err(error) = fs::rename(&target, &bundle) {
            let _ = fs::rename(&backup, &bundle);
            let _ = fs::remove_dir_all(&target);
            return Err(format!("Could not put the update in place: {error}"));
        }
    }
    // `--updated`: started by the update, so it does not play on open (#313).
    let started = std::process::Command::new("/usr/bin/open")
        .args(["-n"])
        .arg(&bundle)
        .args(["--args", "--updated"])
        .spawn();
    let _ = fs::remove_dir_all(&staging);
    match started {
        Ok(_) => Ok(()),
        Err(error) => Err(format!(
            "The update is in place but could not be started: {error}. Open VILauncher from Applications."
        )),
    }
}

/// Whether the folder refuses a new entry (a mounted DMG, another user's
/// folder). Probed, because permission bits alone mislead on ACLs.
#[cfg(target_os = "macos")]
fn parent_is_read_only(parent: &std::path::Path) -> bool {
    let probe = parent.join(format!(".vilauncher-write-{}", std::process::id()));
    match fs::write(&probe, b"probe") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            false
        }
        Err(_) => true,
    }
}

/// Linux updates from the Releases page: `check_release` never offers an
/// update here, so there is nothing to put in place.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn restart_with(_update: &DownloadedUpdate) -> Result<(), String> {
    Err(format!("Download the new version from {RELEASES}."))
}

fn matches_asset(bytes: &[u8], size: u64, sha256: &str) -> bool {
    let actual = ring::digest::digest(&ring::digest::SHA256, bytes);
    let actual: String = actual
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    bytes.len() as u64 == size && actual.eq_ignore_ascii_case(sha256)
}

#[cfg(test)]
#[test]
fn release_links_follow_the_brand() {
    assert_eq!(
        RELEASES,
        format!("https://github.com/{REPOSITORY}/releases")
    );
    assert_eq!(RELEASES, format!("{}/releases", crate::brand::SOURCE_URL));
}

#[cfg(test)]
fn release_fixture(tag: &str) -> Release {
    Release {
        tag_name: tag.into(),
        assets: Vec::new(),
    }
}

#[cfg(test)]
#[test]
fn the_release_found_is_kept_through_its_download_and_a_failure() {
    let mut updater = Updater {
        state: State::Available(release_fixture("v9.0.0")),
        ..Updater::default()
    };
    updater.keep_release();
    // A download that fails keeps the release, so the window still names it.
    updater.state = State::Failed("offline".into());
    updater.keep_release();
    assert_eq!(
        updater.release.as_ref().map(|r| r.tag_name.as_str()),
        Some("v9.0.0")
    );
    // A later check that finds this version current forgets it.
    updater.state = State::Current;
    updater.keep_release();
    assert!(updater.release.is_none());
}

#[cfg(test)]
#[test]
fn compares_stable_versions_numerically() {
    assert!(version("v0.10.0") > version("0.2.0"));
    assert_eq!(version("v0.2.0"), version("0.2.0"));
    assert!(version("v0.3.0-beta").is_none());
    assert!(version("v0.3.0/other").is_none());
}

#[cfg(test)]
#[test]
fn the_system_s_asset_is_picked_from_a_release() {
    let release = Release {
        tag_name: "v1.2.3".into(),
        assets: vec![
            Asset {
                name: "VILauncher-Plus.exe".into(),
                size: 1,
                digest: None,
            },
            Asset {
                name: "VILauncher-macos.app.tar.gz".into(),
                size: 2,
                digest: None,
            },
        ],
    };
    // Windows updates with VILauncher.exe, macOS with its archive; Linux updates from the
    // Releases page, so no asset is picked there.
    let picked = pick_asset(&release, ASSET);
    if cfg!(windows) {
        assert_eq!(picked.unwrap().size, 1);
    } else if cfg!(target_os = "macos") {
        assert_eq!(picked.unwrap().size, 2);
    } else {
        assert!(picked.is_err());
    }
    assert!(pick_asset(&release, "VILauncher-linux").is_err());
}

#[cfg(test)]
#[test]
fn rejects_changed_or_truncated_downloads() {
    let known = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert!(matches_asset(b"abc", 3, known));
    assert!(!matches_asset(b"abd", 3, known));
    assert!(!matches_asset(b"abc", 4, known));
}

#[cfg(test)]
#[test]
fn a_download_read_goes_on_after_an_interruption() {
    /// Gives each part in turn to one read: bytes, an interruption, or an error.
    struct Flaky {
        parts: Vec<std::io::Result<Vec<u8>>>,
    }
    impl Read for Flaky {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.parts.is_empty() {
                return Ok(0);
            }
            let part = self.parts.remove(0)?;
            out[..part.len()].copy_from_slice(&part);
            Ok(part.len())
        }
    }
    let interrupted = || Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
    let reader = Flaky {
        parts: vec![
            interrupted(),
            Ok(b"ab".to_vec()),
            interrupted(),
            Ok(b"c".to_vec()),
        ],
    };
    let mut seen = Vec::new();
    let bytes = read_counting(reader, 3, |got| seen.push(got)).unwrap();
    assert_eq!(bytes, b"abc");
    assert_eq!(seen, [2, 3]);

    let broken = Flaky {
        parts: vec![Ok(b"a".to_vec()), Err(std::io::Error::other("reset"))],
    };
    assert!(read_counting(broken, 3, |_| {}).is_err());
}

#[cfg(test)]
#[test]
fn the_manifest_describes_the_release_as_the_api_does() {
    let digest = "ab".repeat(32);
    let manifest = format!(
        r#"{{"version":"9.1.0","tag_name":"v9.1.0","assets":[
            {{"name":"VILauncher.exe","size":12,"sha256":"{digest}","url":"{RELEASES}/download/v9.1.0/VILauncher.exe"}},
            {{"name":"VILauncher-macos.app.tar.gz","size":34,"sha256":"not hex"}}]}}"#
    );
    let release = parse_manifest(manifest.as_bytes()).unwrap();
    assert_eq!(release.tag_name, "v9.1.0");
    assert_eq!(release.assets[0].name, "VILauncher.exe");
    assert_eq!(release.assets[0].size, 12);
    assert_eq!(release.assets[0].digest, Some(format!("sha256:{digest}")));
    // A checksum that is not one is dropped, so that download is refused.
    assert_eq!(release.assets[1].digest, None);
    // Not a manifest, or a tag that is not a version: the API is asked instead.
    assert!(parse_manifest(b"<html>").is_none());
    assert!(parse_manifest(br#"{"tag_name":"nightly","assets":[]}"#).is_none());
}

#[cfg(test)]
#[test]
fn release_files_the_size_of_2_1_are_accepted() {
    // 2.1.0's VILauncher.exe and macOS tarball (#223: the exe was refused at 64 MB).
    assert!(size_accepted(87_407_104));
    assert!(size_accepted(148_879_395));
    // Room for the files to grow several times over.
    assert!(size_accepted(600 * 1024 * 1024));
    assert!(!size_accepted(0));
    assert!(!size_accepted(MAX_BYTES + 1));
}

#[cfg(test)]
#[test]
fn the_limit_message_counts_the_minutes_left() {
    assert!(limit_message(1_000 + 61, 1_000).contains("Try again in 2 min"));
    assert!(limit_message(1_000 + 5, 1_000).contains("Try again in 1 min"));
    assert!(limit_message(1_000, 1_000).contains("Try again now"));
}
