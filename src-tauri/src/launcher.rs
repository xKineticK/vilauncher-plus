//! The launcher itself, without a window: the project list, installs,
//! builds, Play, saves, the settings and the background job. The window
//! (src/main.rs and the web UI in ../src) asks it for a snapshot and sends
//! it actions (src/commands.rs); it says when something changed through
//! [`Ctx`].
//!
//! No game files are included or downloaded: the player supplies their own.

use crate::notify::Ctx;
use crate::{
    brand, build_activity, build_zip, diagnose, fullscreen, job_log, own_launcher, patches,
    previous, release, rust_project, saves, script_preset, tools, updater,
};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod actions;
mod autoplay;
pub(crate) use autoplay::plain_start;
mod bulk;
#[cfg(all(test, windows))]
mod bulk_tests;
mod find_actions;
#[cfg(all(test, windows))]
mod parallel_install_tests;
mod presets;
mod reported;
mod reshade_actions;
mod save_import;
mod start_fixes;
mod version_pick;
mod vicemods_actions;
mod view;

pub(crate) use actions::{Action, Outcome, SaveChoice};
pub(crate) use view::{LogView, Snapshot};

pub(crate) const EXE_NAME: &str = "game_scarlett_master.exe";
/// What a game folder must hold: the executable, its config and the main archives.
const REQUIRED: &[&str] = &[
    EXE_NAME,
    "MicrosoftGame.Config",
    "common.rpf",
    "data.rpf",
    "levels.rpf",
    "script.rpf",
    "shaders.rpf",
    "textures.rpf",
];

/// What the lists say about a project beyond the play data: its VIPortLive id (its page is
/// viportlive.com/projects/<id>), whether it was taken down (and why), its tier and activity,
/// and its page on actiVIty.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Listing {
    pub id: Option<String>,
    /// The build's page on actiVIty, when actiVIty lists it.
    #[serde(default)]
    pub url: Option<String>,
    /// What actiVIty says about the build beyond the play data, when it lists it.
    #[serde(default)]
    pub activity: Option<crate::activity_api::BuildInfo>,
    pub nuked: Option<String>,
    /// A copy of the repository on another git host (the list's `mirror`), as a clone link.
    /// While the GitHub repo is gone, installs and updates come from it and the project is not
    /// marked down.
    #[serde(default)]
    pub mirror: Option<String>,
    pub tier: Option<String>,
    pub stars: Option<u64>,
    pub commits7d: Option<u64>,
}

/// A project the player can pick.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Project {
    #[serde(default)]
    pub listing: Listing,
    name: String,
    /// `owner/name` on GitHub.
    repo: String,
    branch: Option<String>,
    gpu: Vec<String>,
    fps: Option<f64>,
    render: Option<f64>,
    verified: bool,
    summary: String,
    custom: bool,
    /// A build already on this PC (not downloaded or built by the launcher).
    #[serde(default)]
    local_exe: Option<String>,
    #[serde(default)]
    archive_exe: Option<PathBuf>,
    /// Added from a download link (download.rs): the file chosen in Add a build (its manifest
    /// key or name), empty when the link's choice for this PC is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download: Option<String>,
    /// What works, from the tracker.
    #[serde(default)]
    highlights: Vec<String>,
    /// What still stops it, from the tracker.
    #[serde(default)]
    blockers: Vec<String>,
}

impl Project {
    fn is_git(&self) -> bool {
        self.local_exe.is_none() && self.archive_exe.is_none()
    }

    /// A source tree imported from a ZIP: built in its folder, with no git remote.
    fn is_source_archive(&self) -> bool {
        self.repo.starts_with("archive://") && self.is_git()
    }

    fn archive_program(&self) -> Option<PathBuf> {
        self.archive_exe
            .as_ref()
            .map(|exe| repo_dir(&self.repo).join(exe))
    }

    fn runs_standalone(&self) -> bool {
        self.archive_exe
            .as_deref()
            .is_some_and(|exe| !build_zip::is_victory(exe))
            || rust_install(&self.repo).is_some_and(|install| !install.victory)
    }

    /// Whether GitHub no longer has the repo: taken down, or only on a mirror now. Its releases
    /// are not looked for there.
    fn off_github(&self) -> bool {
        self.listing.nuked.is_some() || self.listing.mirror.is_some()
    }

    fn web_url(&self) -> String {
        if let Some(mirror) = &self.listing.mirror {
            return mirror.clone();
        }
        if self.repo.contains("://") {
            repo_link_parts(&self.repo).0.to_owned()
        } else {
            format!("https://github.com/{}", self.repo)
        }
    }

    fn clone_url(&self) -> String {
        if let Some(mirror) = &self.listing.mirror {
            return mirror.clone();
        }
        if self.repo.contains("://") {
            repo_link_parts(&self.repo).0.to_owned()
        } else {
            format!("https://github.com/{}.git", self.repo)
        }
    }

    /// The folder inside the repo the project lives in, for a link to one folder of a bigger repo.
    fn subdir(&self) -> Option<&str> {
        repo_link_parts(&self.repo).1
    }
}

/// A link id is the clone URL, then `#folder` when the project is one folder of the repo.
fn repo_link_parts(repo: &str) -> (&str, Option<&str>) {
    match repo.split_once('#') {
        Some((url, folder)) if repo.contains("://") && !folder.is_empty() => (url, Some(folder)),
        _ => (repo, None),
    }
}

/// What is kept between runs.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    game_dir: String,
    /// Optional HTTP proxy for network access, applied when the launcher starts.
    proxy_url: String,
    /// "8 GB graphics card fix": smaller textures and a grey stand-in for missing ones.
    fix_8gb: bool,
    /// "Brighter shadows": a constant ambient light where ray tracing does not run.
    bright_shadows: bool,
    /// Whether the defaults above were set once.
    defaults_set: bool,
    /// The FSR upscaler DLL the player chose (Settings › Graphics), for the title's FidelityFX path.
    fsr_dll: Option<String>,
    /// Windows builds on a Mac: the compatibility runner and MetalFX (runner.rs).
    mac_runner: crate::runner::Choice,
    /// Play in borderless fullscreen (off: a normal window). Off by default.
    fullscreen: bool,
    /// Default output resolution for projects without their own graphics settings.
    output: OutputResolution,
    /// Default memory saver for projects without their own graphics settings.
    memory: MemorySaver,
    /// Default launch-profile options (launch_profile.rs) for projects without their own.
    runtime: crate::launch_profile::Options,
    /// Where projects are downloaded and built (empty: the default folder).
    install_dir: String,
    /// Where the shader and pipeline caches go, one folder per build (empty: `<install folder>\cache`).
    cache_dir: String,
    /// One saves folder every build plays from (empty: each build its own, `<install folder>\data\<build>`).
    saves_dir: String,
    /// Updates put off with "Later": (repo, the new version's commit).
    later: Vec<(String, String)>,
    /// The branch a git project is built from when the player chose one (repo, branch).
    /// Without one, the project's own branch from the feed is used.
    branches: Vec<(String, String)>,
    selected: Option<String>,
    /// Favourite projects, by `project_key`: a group at the top of the sidebar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    favorites: Vec<String>,
    /// Projects the player watches (to install later, say), by `project_key`: a group
    /// under the favourites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    watched: Vec<String>,
    custom: Vec<Project>,
    /// Installed projects as the list last had them, kept after VIPortLive drops or takes them down.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept: Vec<Project>,
    series_s: bool,
    render_scale: f32,
    extra_env: String,
    gpu_filter: usize,
    /// Show the projects VIPortLive took down. Off: hidden; on: listed, and they open VIPortLive's page.
    show_nuked: bool,
    /// The list's order: catalog, name, reported FPS, stars, recent commits, personal FPS.
    list_sort: usize,
    /// Which projects to list: 0 all, 1 tracked, 2 watchlist.
    list_tier: usize,
    /// The player's PC, where it differs from what the launcher found (advanced "By PC spec"): GB.
    spec_ram_gb: Option<f64>,
    spec_vram_gb: Option<f64>,
    /// Translate the shaders into the cache (`victory translate --cache`) before each Play.
    warm_before_play: bool,
    /// When the launcher opens, play the game played last (or the only one installed), after
    /// a countdown the player can cancel (#313). Off by default.
    play_on_open: bool,
    /// The in-game bar over the game while it plays (ingame_bar.rs). Off by default.
    ingame_bar: bool,
    /// The keys that close the game from inside it (quit_hotkey.rs): Alt+F4 by default, or off.
    quit_hotkey: crate::quit_hotkey::Setting,
    /// With the warm-up, also build the GPU pipelines (`--pipelines`; can take hours).
    warm_pipelines: bool,
    /// Extra arguments for `victory run`; the game's own go after `--`.
    launch_args: String,
    project_launch: std::collections::BTreeMap<String, ProjectLaunch>,
    launch_presets: Vec<LaunchPreset>,
    play_stats: crate::play_stats::History,
    include_exact_60_fps: bool,
    /// The version of the legal notice the player agreed to (0: not yet).
    notice_accepted: u32,
    /// Skip the warning shown before an update replaces a build (off: it is shown).
    skip_update_warning: bool,
    save_protection: bool,
    /// Let AI agents read logs and, when the player confirms each step, apply patches. Off by default.
    agent_access: bool,
    /// Developer mode (Settings › Developer): the tools for people who build, test and debug
    /// projects. Off by default; turning it off turns agent access off too.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    developer_mode: bool,
    /// Developer mode: each job's log is also kept in `logs/history/<slug>/` (the newest
    /// [`crate::job_log::HISTORY_KEEP`]), not only overwritten in `logs/<slug>.log`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    keep_log_history: bool,
    /// Developer mode: Cargo's verbose output in builds, and full Rust backtraces in builds and at Play.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    verbose_builds: bool,
    /// Developer mode: a project with a `diag` profile and a `diagnostics` feature (VIctory-NVIDIA
    /// and its forks) is built with them: `--profile diag --features diagnostics`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    diagnostics_builds: bool,
    /// Developer mode: the agent runner in Settings › Developer (agent_runner.rs). Off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    agent_runner_on: bool,
    /// The agent the runner starts ("claude", "codex", "gemini"); none: the first one installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_runner_agent: Option<String>,
    /// The agent runner approves every changing step itself, without asking ("agent-auto-approve"
    /// warning, each time it is turned on). Off by default; off again with agent access or
    /// Developer mode.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    agent_runner_auto_approve: bool,
    /// Developer mode's test harness (harness.rs): runs from the window, the CLI and agents. Off
    /// by default; the CLI and the agent tools refuse while it is off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    harness_on: bool,
    /// Discord shows what the player is doing in the launcher (discord.rs). Off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) discord_presence: bool,
    /// No question when a session ends whether to share it (sharing stays a click). Off by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    never_ask_share: bool,
    /// Keyboard keys drive the game's controller controls (controller_keys.rs). Off by default.
    controller_keys_on: bool,
    /// The key the player chose for a controller control, by control id; absent: the layer's own.
    controller_key_bindings: std::collections::BTreeMap<String, u16>,
    /// PS4 and PS5 pads play as Xbox pads through the launcher's XInput bridge (pad_bridge.rs).
    /// Off by default.
    ps_pads_on: bool,
    /// The Vice Mods VI profile ("preset") each build plays with, by project key; a build not
    /// here plays clean. Only the choice: the presets and their mods are Vice Mods VI's own.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    vicemods_presets: std::collections::BTreeMap<String, String>,
    /// Programs found on this PC (Add a build › Find builds on this PC) that a listed project
    /// plays where they are, by project key: its `local_exe`. Never deleted by the launcher.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    found_programs: std::collections::BTreeMap<String, String>,
    /// Ids of the responsibility warnings the player accepted ("import-repo", "agent-access", "agent-patch").
    acknowledged: Vec<String>,
    /// Projects (repo) the player said they trust before their first install: the launcher
    /// builds and runs their code, and does not vouch for it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    trusted: Vec<String>,
    /// The window's language as a tag ("en", "fa", "zh-TW", "zh-CN"); none: the system's.
    pub(crate) language: Option<String>,
}

impl Saved {
    /// Developer mode is on. Agent access from before Developer mode existed counts as on.
    pub(crate) fn developer(&self) -> bool {
        self.developer_mode || self.agent_access
    }

    /// After agent access or Developer mode changed: auto-approve stays on only while both are
    /// on, and the agent runner is told whether it may approve on its own.
    pub(crate) fn agent_gates_changed(&mut self) {
        if !(self.developer() && self.agent_access) {
            self.agent_runner_auto_approve = false;
        }
        crate::agent_runner::set_auto_approve(crate::agent_runner::auto_approves(
            self.agent_runner_auto_approve,
            self.developer(),
            self.agent_access,
        ));
    }

    /// The saved proxy, which `main` sets for the whole process before any thread starts.
    pub(crate) fn proxy_url(&self) -> &str {
        &self.proxy_url
    }

    /// The folders the player chose (install, cache, saves, game), for
    /// [`crate::report::private_text`]: none of them leaves the PC.
    pub(crate) fn chosen_dirs(&self) -> Vec<String> {
        vec![
            self.install_dir.clone(),
            self.cache_dir.clone(),
            self.saves_dir.clone(),
            self.game_dir.clone(),
        ]
    }
}

/// The legal notice's version: raised when its text changes in a way that needs a new yes.
pub(crate) const NOTICE_VERSION: u32 = 2;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LaunchPreset {
    name: String,
    args: String,
    switches: Option<String>,
    #[serde(default)]
    script_options: Option<script_preset::Options>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_script: Option<String>,
}

impl LaunchPreset {
    fn apply(&self, launch: &mut ProjectLaunch) {
        launch.args = Some(self.args.clone());
        if let Some(switches) = &self.switches {
            launch.switches = Some(switches.clone());
            launch.script_options = self.script_options;
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProjectLaunch {
    args: Option<String>,
    switches: Option<String>,
    script_options: Option<script_preset::Options>,
    selected_preset: Option<String>,
    preset_choice_confirmed: bool,
    /// Records a custom script accepted by an earlier build.
    confirmed_repo_script: Option<String>,
    graphics: Option<GraphicsSettings>,
    notes: String,
    /// Keep the game's own F1 settings for resolution, render scale and upscaler: the
    /// launcher then does not send those settings on each start (they would overwrite F1).
    #[serde(default)]
    keep_game_settings: bool,
    /// Add-ons turned on for this project, with what turning them off puts back (addons.rs).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    addons: std::collections::BTreeMap<String, crate::addons::Applied>,
}

impl ProjectLaunch {
    fn has_confirmed_preset(&self) -> bool {
        self.preset_choice_confirmed
            || self.selected_preset.is_some()
            || self.confirmed_repo_script.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct GraphicsSettings {
    series_s: bool,
    render_scale: f32,
    fix_8gb: bool,
    bright_shadows: bool,
    fullscreen: bool,
    #[serde(default)]
    output: OutputResolution,
    #[serde(default)]
    memory: MemorySaver,
    /// A launch profile's options (launch_profile.rs): larp's frame rate, stream budget and
    /// intro videos. Other builds ignore them.
    #[serde(default)]
    runtime: crate::launch_profile::Options,
}

/// How hard the game is asked to give memory back (after VIctory-LITE's low-memory launcher by
/// vix0e0e, GPL-3.0, as KLBF Lab's "Memory Light" carries it). Each switch is set under both names
/// a fork may read it by: `VICTORY_` (VIctory-LITE and the forks with its code) and `KLBF_`
/// (KLBF Lab's port). A fork without them ignores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum MemorySaver {
    #[default]
    Normal,
    /// For 16 GB of RAM: idle memory given back sooner. Mostly against out-of-memory crashes.
    Light,
    /// For 8 GB of video memory too: also fewer slots and smaller texture uploads, and textures
    /// capped at 512 pixels (a softer picture).
    VeryLight,
}

impl MemorySaver {
    /// The switches, without a prefix ([`Self::lines`] adds both).
    fn switches(self) -> &'static [(&'static str, &'static str)] {
        // LITE's POOL_BLOCK_MB=4 is left out: KLBF Lab found Light crashing with it at the first
        // uploads on an RX 9070 XT.
        const LIGHT: &[(&str, &str)] = &[
            ("LIBRARY_IDLE_MS", "15000"),
            ("SNAPSHOT_POOL_MB", "128"),
            ("EXACT_TRIM", "1"),
            ("DSTORAGE_RAM_ACCOUNTING", "1"),
            ("SCRATCH_SPARE_MB", "32"),
            ("POOL_IDLE_BLOCKS", "2"),
            ("STAGING_SPARES", "2"),
            ("STAGING_PACK", "1"),
            ("TILE_IDLE_RELEASE", "1"),
            ("WINDOW_IDLE_MS", "2500"),
            ("SEND_SPARE_MB", "32"),
        ];
        const VERY_LIGHT: &[(&str, &str)] = &[
            ("LIBRARY_IDLE_MS", "15000"),
            ("SNAPSHOT_POOL_MB", "128"),
            ("EXACT_TRIM", "1"),
            ("DSTORAGE_RAM_ACCOUNTING", "1"),
            ("SCRATCH_SPARE_MB", "32"),
            ("POOL_IDLE_BLOCKS", "2"),
            ("STAGING_SPARES", "2"),
            ("STAGING_PACK", "1"),
            ("TILE_IDLE_RELEASE", "1"),
            ("WINDOW_IDLE_MS", "1500"),
            ("SEND_SPARE_MB", "16"),
            ("DYNAMIC_SLOTS", "262144"),
            ("TEXTURE_STAGE_MB", "64"),
            ("CARD_BUFFERS_MB", "128"),
            ("TEXTURE_MAX_DIM", "512"),
            ("TEXTURE_MAX_DIM_AUX", "256"),
            ("TEXTURE_PRESSURE_CAP", "1"),
            // The title buffers kept on the card (about 630 MB on an 8 GB card by default) stay in
            // the PC's memory instead: shaders read them over the bus, the card keeps the room.
            ("CARD_WINDOWS_MB", "0"),
        ];
        match self {
            Self::Normal => &[],
            Self::Light => LIGHT,
            Self::VeryLight => VERY_LIGHT,
        }
    }

    /// The switches as Launch options lines, each under both prefixes.
    fn lines(self) -> String {
        self.switches()
            .iter()
            .flat_map(|(name, value)| {
                crate::script_preset::SWITCH_PREFIXES
                    .iter()
                    .map(move |prefix| format!("\n{prefix}{name}={value}"))
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum OutputResolution {
    #[default]
    Default,
    P720,
    P936,
    P1080,
    P1440,
    P2160,
    /// 16:9 at the main display's height, no wider than it: the whole height used, no stretching
    /// (5120x1440 gives 2560x1440). 1920x1080 when the display is not known.
    Screen,
}

impl OutputResolution {
    fn dimensions(self) -> Option<String> {
        match self {
            Self::Default => None,
            Self::P720 => Some("1280x720".into()),
            Self::P936 => Some("1664x936".into()),
            Self::P1080 => Some("1920x1080".into()),
            Self::P1440 => Some("2560x1440".into()),
            Self::P2160 => Some("3840x2160".into()),
            Self::Screen => {
                let (width, height) = screen_16_9(crate::platform::primary_screen());
                Some(format!("{width}x{height}"))
            }
        }
    }

    /// The output's height in pixels, `None` for the game's own.
    fn height(self) -> Option<u32> {
        let size = self.dimensions()?;
        size.split_once('x')?.1.parse().ok()
    }
}

/// A 16:9 size at the screen's height, no wider than the screen (KLBF Lab's choice for its
/// presets): 2560x1080 gives 1920x1080, 1920x1200 gives 1920x1080. No screen: 1920x1080.
fn screen_16_9(screen: Option<(u32, u32)>) -> (u32, u32) {
    let Some((width, height)) = screen.filter(|(w, h)| *w > 0 && *h > 0) else {
        return (1920, 1080);
    };
    let mut out = ((height as f64 * 16.0 / 9.0).round() as u32, height);
    if out.0 > width {
        out = (width, (width as f64 * 9.0 / 16.0).round() as u32);
    }
    // Even sizes: some upscalers refuse odd ones.
    (out.0 & !1, out.1 & !1)
}

#[cfg(test)]
#[test]
fn screen_output_fits_the_screen_height_at_16_9() {
    assert_eq!(screen_16_9(Some((1920, 1080))), (1920, 1080));
    assert_eq!(screen_16_9(Some((5120, 1440))), (2560, 1440));
    assert_eq!(screen_16_9(Some((3440, 1440))), (2560, 1440));
    assert_eq!(screen_16_9(Some((1920, 1200))), (1920, 1080));
    assert_eq!(screen_16_9(Some((1366, 768))), (1364, 768));
    assert_eq!(screen_16_9(None), (1920, 1080));
}

#[cfg(test)]
#[test]
fn the_memory_saver_sets_each_switch_under_both_names() {
    assert!(MemorySaver::Normal.lines().is_empty());
    let light = MemorySaver::Light.lines();
    assert!(light.contains("\nVICTORY_EXACT_TRIM=1") && light.contains("\nKLBF_EXACT_TRIM=1"));
    assert!(!light.contains("POOL_BLOCK_MB"));
    assert!(!light.contains("TEXTURE_MAX_DIM"));
    let very = MemorySaver::VeryLight.lines();
    assert!(
        very.contains("\nVICTORY_TEXTURE_MAX_DIM=512")
            && very.contains("\nKLBF_WINDOW_IDLE_MS=1500")
    );
    assert!(MemorySaver::Light < MemorySaver::VeryLight);
}

impl Saved {
    fn default_graphics(&self) -> GraphicsSettings {
        GraphicsSettings {
            series_s: self.series_s,
            render_scale: self.render_scale,
            fix_8gb: self.fix_8gb,
            bright_shadows: self.bright_shadows,
            fullscreen: self.fullscreen,
            output: self.output,
            memory: self.memory,
            runtime: self.runtime,
        }
    }

    fn set_default_graphics(&mut self, graphics: GraphicsSettings) {
        self.series_s = graphics.series_s;
        self.render_scale = graphics.render_scale;
        self.fix_8gb = graphics.fix_8gb;
        self.bright_shadows = graphics.bright_shadows;
        self.fullscreen = graphics.fullscreen;
        self.output = graphics.output;
        self.memory = graphics.memory;
        self.runtime = graphics.runtime;
    }

    fn graphics_for(&self, repo: &str) -> GraphicsSettings {
        self.project_launch
            .get(&project_key(repo))
            .and_then(|project| project.graphics)
            .unwrap_or_else(|| self.default_graphics())
    }

    fn launch_overrides(&self, repo: &str) -> (Vec<String>, String) {
        let graphics = self.graphics_for(repo);
        let project = self.project_launch.get(&project_key(repo));
        let args = project
            .and_then(|p| p.args.as_deref())
            .unwrap_or(&self.launch_args);
        let switches = project.and_then(|p| p.switches.as_deref());
        let mut extra = switches.map_or_else(|| self.extra_env.clone(), |_| String::new());
        if graphics.fix_8gb {
            extra.push_str("\nVICTORY_TEXTURE_DROP_MIPS=2\nVICTORY_NULL_COLOR=grey");
        }
        if graphics.bright_shadows {
            extra.push_str("\nVICTORY_AMBIENT=0.6");
        }
        extra.push_str(&graphics.memory.lines());
        if let Some(switches) = switches {
            extra.push('\n');
            extra.push_str(switches);
        }
        (split_args(args), extra)
    }

    /// Whether the project starts with the switches its own play script sets: its selected
    /// preset is one read from the project's scripts, and the player has not changed them.
    fn script_switches(&self, repo: &str) -> bool {
        let key = project_key(repo);
        let Some(launch) = self.project_launch.get(&key) else {
            return false;
        };
        let Some(name) = launch.selected_preset.as_deref() else {
            return false;
        };
        launch.switches.is_some()
            && self.launch_presets.iter().any(|preset| {
                preset.name == name
                    && preset.repo_script.is_some()
                    && preset.projects.contains(&key)
                    && preset.switches == launch.switches
            })
    }
}

#[cfg(test)]
#[test]
fn switches_from_the_projects_own_script_are_told_from_the_players() {
    let mut saved = Saved::default();
    let preset = LaunchPreset {
        name: "play".into(),
        args: String::new(),
        switches: Some("VICTORY_ASYNC_SUBMIT=1".into()),
        script_options: Some(script_preset::Options::default()),
        projects: Vec::new(),
        repo_script: Some("play".into()),
    };
    let mut launch = ProjectLaunch::default();
    presets::apply_to_profile(
        &mut saved.launch_presets,
        &mut launch,
        "owner/revictory",
        preset,
    )
    .unwrap();
    saved
        .project_launch
        .insert("owner/revictory".into(), launch);
    assert!(saved.script_switches("owner/revictory"));
    assert!(!saved.script_switches("owner/other"));
    // The player changed them: then they are the player's.
    saved
        .project_launch
        .get_mut("owner/revictory")
        .unwrap()
        .switches = Some("VICTORY_ASYNC_SUBMIT=1\nVICTORY_EXPERIMENT=1".into());
    assert!(!saved.script_switches("owner/revictory"));
}

#[cfg(test)]
#[test]
fn default_graphics_round_trip_and_respect_project_overrides() {
    // Settings written by older versions have no output field.
    let mut saved: Saved = serde_json::from_str(r#"{"fullscreen":true}"#).unwrap();
    assert_eq!(saved.default_graphics().output, OutputResolution::Default);
    assert!(saved.default_graphics().fullscreen);
    let mut graphics = saved.default_graphics();
    graphics.series_s = true;
    graphics.render_scale = 0.75;
    graphics.fix_8gb = true;
    graphics.bright_shadows = true;
    graphics.fullscreen = false;

    let mut local = graphics;
    local.output = OutputResolution::P720;
    saved.project_launch.insert(
        "owner/custom".into(),
        ProjectLaunch {
            graphics: Some(local),
            ..ProjectLaunch::default()
        },
    );

    for output in [
        OutputResolution::P720,
        OutputResolution::P936,
        OutputResolution::P1080,
        OutputResolution::P1440,
        OutputResolution::P2160,
        OutputResolution::Default,
    ] {
        graphics.output = output;
        saved.set_default_graphics(graphics);
        assert!(saved.default_graphics() == graphics);
        let json = serde_json::to_string(&saved).unwrap();
        saved = serde_json::from_str(&json).unwrap();
        assert!(saved.default_graphics() == graphics);
        assert!(saved.graphics_for("owner/inherited") == graphics);
        assert!(saved.graphics_for("Owner/Custom") == local);
    }

    saved
        .project_launch
        .get_mut("owner/custom")
        .unwrap()
        .graphics = None;
    assert!(saved.graphics_for("owner/custom") == graphics);
}

#[cfg(test)]
#[test]
fn the_game_program_must_start_like_a_windows_program() {
    let root = std::env::temp_dir().join(format!("vl-game-magic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        game_program_problem(&root).is_none(),
        "a missing file is not this check's"
    );
    std::fs::write(root.join(EXE_NAME), b"PKzip archive").unwrap();
    let problem = game_program_problem(&root).expect("a zip under the game's name");
    assert!(problem.contains("not a Windows program"));
    std::fs::write(root.join(EXE_NAME), b"MZ\x90\x00").unwrap();
    assert!(game_program_problem(&root).is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn keeping_the_game_settings_leaves_the_render_variables_unset() {
    let root = std::env::temp_dir().join(format!("vl-keep-f1-{}", std::process::id()));
    let mut launch = test_launch(root.clone());
    launch.series_s = true;
    launch.output = OutputResolution::P1080;
    let project = test_project();
    let names = |launch: &Launch| {
        let mut c = Command::new("victory");
        victory_env(&mut c, &project, launch);
        c.get_envs()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert!(names(&launch)
        .iter()
        .any(|key| key == "VICTORY_RENDER_SCALE"));
    launch.keep_game_settings = true;
    let kept = names(&launch);
    assert!(!kept.iter().any(|key| key == "VICTORY_RENDER_SCALE"
        || key == "VICTORY_OUTPUT"
        || key == "VICTORY_OWN_UPSCALER"));
}

#[cfg(test)]
#[test]
fn a_repo_with_no_rust_source_says_so() {
    // A repo that ships only ready-made programs has no Cargo.toml to build.
    let root = std::env::temp_dir().join(format!("vl-no-cargo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("program.exe"), b"MZ").unwrap();
    let error = cargo_workspace(&root).unwrap_err();
    assert!(error.contains("no Rust source"), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn a_chosen_branch_must_be_a_plain_git_branch_name() {
    for good in [
        "dev",
        "main",
        "feat/auto-vram",
        "release-1.2",
        "v2026.11.27",
    ] {
        assert!(valid_branch(good), "{good}");
    }
    for bad in [
        "", "-x", "a..b", "a//b", "/a", "a/", "a.lock", "a b", "a;rm", "a$b", "x.", "é",
    ] {
        assert!(!valid_branch(bad), "{bad}");
    }
}

#[cfg(test)]
#[test]
fn a_program_without_victory_symbols_is_not_a_victory_fork() {
    // RAZDA4A_XEN.exe exports D3D12SDKVersion and D3D12SDKPath and has a `run` command; a
    // program without them (or one that is not a program at all) is run as it always was.
    let root = std::env::temp_dir().join(format!("vl-fork-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let plain = root.join("game.exe");
    std::fs::write(&plain, b"MZ\x90\x00 no symbols").unwrap();
    assert!(!is_victory_fork(&plain));
    let symbols = root.join("fork.exe");
    std::fs::write(&symbols, b"MZ\x90\x00D3D12SDKVersion\0D3D12SDKPath\0").unwrap();
    assert!(!is_victory_fork(&symbols));
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn project_launch_overrides_are_independent_and_can_be_empty() {
    let mut saved = Saved {
        launch_args: "--strict".into(),
        extra_env: "VICTORY_GLOBAL=1".into(),
        ..Saved::default()
    };
    saved.project_launch.insert(
        "owner/test".into(),
        ProjectLaunch {
            args: Some(String::new()),
            switches: None,
            ..ProjectLaunch::default()
        },
    );
    assert_eq!(
        saved.launch_overrides("Owner/Test"),
        (Vec::new(), "VICTORY_GLOBAL=1".into())
    );
    saved.project_launch.get_mut("owner/test").unwrap().switches = Some("VICTORY_LOCAL=1".into());
    assert_eq!(
        saved.launch_overrides("owner/test"),
        (Vec::new(), "\nVICTORY_LOCAL=1".into())
    );
    assert_eq!(
        saved.launch_overrides("owner/other"),
        (vec!["--strict".into()], "VICTORY_GLOBAL=1".into())
    );
    let mut graphics = saved.default_graphics();
    graphics.series_s = true;
    graphics.render_scale = 0.5;
    graphics.fix_8gb = true;
    graphics.fullscreen = true;
    saved.project_launch.get_mut("owner/test").unwrap().graphics = Some(graphics);
    assert!(saved.graphics_for("Owner/Test").fullscreen);
    assert!(!saved.graphics_for("owner/other").fullscreen);
    assert!(saved
        .launch_overrides("owner/test")
        .1
        .contains("VICTORY_TEXTURE_DROP_MIPS=2"));
    assert!(!saved
        .launch_overrides("owner/other")
        .1
        .contains("VICTORY_TEXTURE_DROP_MIPS"));
}

/// Shared state of the background job (download, build, play).
#[derive(Default)]
pub(crate) struct Job {
    running: bool,
    /// A developer run (Kind::DevRun): run_with_output records its command and output.
    dev_run: bool,
    /// The developer run's live log file, while its program runs.
    dev_live: Option<crate::dev_run::LiveLog>,
    /// A test harness run (Kind::Harness): the scenario's watch over the game's own start.
    harness: Option<Arc<crate::harness::Live>>,
    /// The last harness run's verdict, and its file once written.
    harness_verdict: Option<(crate::harness::Verdict, Option<PathBuf>)>,
    play_stats: Option<crate::play_stats::History>,
    session: Option<crate::play_stats::Session>,
    /// The build's own output and the launcher's steps of this Play, for the benchmark.
    telemetry: Option<crate::telemetry::Observer>,
    generation: u64,
    /// The project the job works on.
    repo: Option<String>,
    stage: String,
    /// How far the stage is, read from its tools' output (progress.rs).
    progress: crate::progress::Tracker,
    log: Vec<String>,
    omitted_log_lines: usize,
    imported_project: Option<Project>,
    removed_archive: Option<String>,
    /// The project whose download found its repository taken down (#282).
    taken_down: Option<String>,
    import_error: Option<String>,
    failed: bool,
    /// The process running now, while the player may stop it (a warm-up).
    pid: Option<u32>,
    stoppable: bool,
    /// The player pressed Stop.
    stopped: bool,
    /// The launcher closed the game itself (the F1 menu's restart): not the player, not a crash.
    ended_by_launcher: bool,
    /// The environment and arguments the game's last start was given, for its session record.
    launch_env: Vec<(String, String)>,
    launch_args: Vec<String>,
    /// A build started through its own `play`: the F1 menu's file when the game closed.
    native_menu: Option<String>,
    /// The program runs through a runner on a Mac (runner.rs), so Stop can end it in its bottle.
    through_runner: bool,
    /// The last job's output, for a finding that is fixed before the next Play.
    last_log: Vec<String>,
    /// A game folder the fixer found: the window moves the setting to it.
    fixed_game_dir: Option<String>,
    /// Settings a fixer lowered, applied to the saved project on the next look.
    adjusted_graphics: Option<(String, GraphicsSettings)>,
    /// Switches a repo's own docs recommend: merged into the saved project on the next look.
    adjusted_switches: Option<(String, Vec<(String, String)>)>,
}

/// How a project is started, read from the settings when its job starts.
/// The warm-up and Play share it, so the warm-up fills the cache Play reads.
#[derive(Clone)]
struct Launch {
    save_protection: bool,
    game_dir: PathBuf,
    /// The player's FSR upscaler DLL, if one is set (see [`set_streamline_switches`]).
    fsr_dll: Option<PathBuf>,
    /// On a Mac through a runner with MetalFX on: the player's Streamline folder, for DLSS through MetalFX.
    metalfx: Option<PathBuf>,
    series_s: bool,
    scale: f32,
    output: OutputResolution,
    /// `VICTORY_*` lines: the player's switches and the graphics fixes.
    extra: String,
    use_script_defaults: bool,
    foxhound_preset: bool,
    /// The switches are the project's own play script's, unchanged ([`Saved::script_switches`]).
    script_switches: bool,
    keep_game_settings: bool,
    fullscreen: bool,
    warm_first: bool,
    pipelines: bool,
    /// Show the in-game bar over the game (ingame_bar.rs).
    ingame_bar: bool,
    /// The keys that close the game from inside it (quit_hotkey.rs).
    quit_hotkey: crate::quit_hotkey::Setting,
    /// The Vice Mods VI preset Play starts the build with, through the app; None plays clean.
    vicemods_preset: Option<String>,
    args: Vec<String>,
    program_args: Vec<String>,
    /// The project's settings, so a fix can lower them and have them saved.
    graphics: GraphicsSettings,
    /// The first video card's maker, for the driver page.
    gpu_vendor: Option<&'static str>,
    /// What the PC is, for the advice conditions (known_problems.rs).
    hardware: crate::known_problems::Hardware,
    /// The main card's video memory (the player's own figure first), for a project's Linux
    /// env preset (env_preset.rs).
    vram_gb: Option<f64>,
    /// Developer mode: keep this job's log in `logs/history/` too.
    log_history: bool,
    /// Developer mode: verbose Cargo output and full Rust backtraces.
    verbose: bool,
    /// Developer mode: the project's diagnostics build where it has one.
    diagnostics: bool,
    /// The program of a build found on this PC (found_programs), which Install updates where
    /// it is from its release (found_update.rs).
    found_exe: Option<PathBuf>,
}

/// How long the game files are trusted before they are looked at again.
const FILES_RECHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// The game files `victory translate --cache` reads shaders from (those that exist are passed).
const WARM_FILES: &[&str] = &[
    "shaders.rpf",
    EXE_NAME,
    "XboxBvhBuilder.dll",
    "amd_fidelityfx_upscaler_xbox.dll",
];

/// Launch arguments as the player typed them: split at spaces, "double quotes" keeping one together.
fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::split_args;

    #[test]
    fn f1_menu_lines_are_the_switches_that_apply_at_the_next_play() {
        let text = "VICTORY_DLSS=1\nVICTORY_DLSS_MODE=quality\nnot a switch\nvictory_lower=1\nVICTORY_FRAMEGEN_X=2\n";
        assert_eq!(
            super::f1_menu_switches(text),
            vec![
                ("VICTORY_DLSS".to_string(), "1".to_string()),
                ("VICTORY_DLSS_MODE".to_string(), "quality".to_string()),
                ("VICTORY_FRAMEGEN_X".to_string(), "2".to_string()),
            ]
        );
    }

    #[test]
    fn rtx_generation_reads_the_card_name_as_neptune_does() {
        use super::rtx_generation;
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 4060"), 40);
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 5090"), 50);
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 3050 Ti"), 30);
        assert_eq!(rtx_generation("NVIDIA GeForce GTX 1080"), 0);
        assert_eq!(rtx_generation("RTX 4060x"), 0);
        assert_eq!(rtx_generation("AMD Radeon RX 7900 XT"), 0);
    }

    #[test]
    fn streamline_switches_are_set_only_where_neptune_would_set_them() {
        use super::streamline_switches;
        let rtx40 = [(Some("nvidia"), "NVIDIA GeForce RTX 4060".to_string())];
        let menu = |text: &str| super::f1_menu_switches(text);
        let dir = std::env::temp_dir().join(format!("vl-streamline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // DLSS asked, NVIDIA's files not there: off, and the note names the missing file.
        let dlss = menu("VICTORY_DLSS=1\nVICTORY_DLSS_MODE=quality\n");
        let (env, notes) = streamline_switches(&dlss, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes
                .iter()
                .any(|n| n.contains("sl.interposer.dll is not in")),
            "{notes:?}"
        );

        // With the files: DLSS on, with the menu's mode.
        let files = crate::streamline::needed(true, true);
        for file in &files {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        crate::streamline::record_for_tests(&dir, &files);
        let (env, _) = streamline_switches(&dlss, "", &rtx40, true, true, false, &dir);
        assert!(env.contains(&("VICTORY_DLSS".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_DLSS_MODE".to_string(), "quality".to_string())));
        assert!(env.iter().any(|(name, _)| name == "VICTORY_STREAMLINE_DIR"));
        assert!(!env.iter().any(|(name, _)| name == "VICTORY_FRAMEGEN"));

        // Frame generation needs draw threads; without them it is off.
        let frames = menu("VICTORY_FRAMEGEN=1\nVICTORY_FRAMEGEN_X=3\n");
        let (env, notes) = streamline_switches(&frames, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("Extra draw threads")),
            "{notes:?}"
        );

        // With draw threads, an RTX 40 card gets 2x (3x needs RTX 50).
        let (env, notes) =
            streamline_switches(&frames, "VICTORY_THIN=1", &rtx40, true, true, false, &dir);
        assert!(env.contains(&("VICTORY_FRAMEGEN".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_FRAMEGEN_X".to_string(), "2".to_string())));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("more than 2x needs an RTX 50")),
            "{notes:?}"
        );

        // No NVIDIA card, or the player's own Launch options name the switches: nothing is set.
        let amd = [(Some("amd"), "AMD Radeon RX 7900 XT".to_string())];
        let (env, notes) = streamline_switches(&dlss, "", &amd, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("no NVIDIA RTX card")),
            "{notes:?}"
        );
        let (env, _) =
            streamline_switches(&dlss, "VICTORY_DLSS=0", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());

        // The menu's DLSS off and frame generation off: nothing to do, no note.
        let off = menu("VICTORY_DLSS=0\nVICTORY_FRAMEGEN=0\n");
        let (env, notes) = streamline_switches(&off, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty() && notes.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dlss_runs_through_metalfx_on_a_mac_with_the_players_own_files() {
        use super::streamline_switches;
        let apple = [(Some("apple"), "Apple M5 (Unified Memory)".to_string())];
        let menu = |text: &str| super::f1_menu_switches(text);
        let dir = std::env::temp_dir().join(format!("vl-metalfx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dlss = menu("VICTORY_DLSS=1\nVICTORY_DLSS_MODE=balanced\nVICTORY_FRAMEGEN=1\n");

        // Without MetalFX, a Mac gets nothing (NVIDIA's files are checked on Windows only).
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("checked on Windows only")),
            "{notes:?}"
        );

        // With MetalFX but an empty folder: off, and the note names the missing file.
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, true, &dir);
        assert!(env.is_empty());
        assert!(notes.iter().any(|n| n.contains("is not in")), "{notes:?}");

        // With the files there (no record needed): DLSS on with the menu's mode; frame generation off.
        for file in crate::streamline::needed(false, true) {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, true, &dir);
        assert!(env.contains(&("VICTORY_DLSS".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_DLSS_MODE".to_string(), "balanced".to_string())));
        assert!(!env.iter().any(|(name, _)| name == "VICTORY_FRAMEGEN"));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("frame generation does not run through MetalFX")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("through MetalFX, with the Streamline files")),
            "{notes:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn launch_arguments_split_at_spaces_and_keep_quotes_together() {
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("  --strict   "), ["--strict"]);
        assert_eq!(
            split_args("--strict -- -windowed"),
            ["--strict", "--", "-windowed"]
        );
        assert_eq!(
            split_args(r#"-- -name "two words" """#),
            ["--", "-name", "two words", ""]
        );
    }
}

/// The project list as the background fetch leaves it: not yet, or the list or why not.
type ProjectsSlot = Arc<Mutex<Option<Result<Vec<Project>, String>>>>;
/// The drive search: not started, running, or its result.
type FindingSlot = Arc<Mutex<Option<Option<Result<String, String>>>>>;

pub(crate) struct App {
    pub(crate) saved: Saved,
    pub(crate) updater: updater::Updater,
    /// "Get NVIDIA's files": the background download and its last status.
    pub(crate) streamline: crate::streamline::Shared,
    /// ReShade on a larp build's Graphics tab (reshade.rs): the download and check that run.
    pub(crate) reshade: crate::reshade::Shared,
    projects: ProjectsSlot,
    pub(crate) job: Arc<Mutex<Job>>,
    builds: ProjectBuilds,
    next_generation: u64,
    /// The same job for several projects, one after another (bulk.rs).
    pub(crate) bulk: Option<bulk::Bulk>,
    files: Vec<(&'static str, bool)>,
    files_for: String,
    /// A new install folder waiting for "move the projects there?" (from, to).
    pub(crate) pending_move: Option<(PathBuf, PathBuf)>,
    /// The folder the files were checked in was empty.
    empty: bool,
    /// The game's drive is not connected (an external SSD that is unplugged).
    unplugged: bool,
    /// When the game files were last looked at.
    files_checked: Option<Instant>,
    /// Whether the kept installs were checked against the list that is loaded now.
    kept_synced: bool,
    /// The drive search: `None` idle, `Some(None)` searching, `Some(Some(r))` done.
    finding: FindingSlot,
    /// What is known about each project's install, by repo.
    repos: Arc<Mutex<std::collections::HashMap<String, RepoState>>>,
    /// When every installed project was last checked for updates.
    last_auto_check: Option<Instant>,
    started: Instant,
    /// Why the last drive search found no game.
    pub(crate) find_error: Option<String>,
    /// Says that something changed, so the window asks for a new snapshot.
    pub(crate) ctx: Ctx,
    /// Which projects are on disk, and when that was looked at.
    installed_cache: Arc<Mutex<std::collections::HashMap<String, (Instant, bool)>>>,
    /// The memory each project's text reports, with a hash of that text: read again only when it changes.
    reported_cache: Mutex<std::collections::HashMap<String, (u64, reported::Reported)>>,
    /// The player's PC, once it was looked at (in the background at start).
    pub(crate) system: Arc<Mutex<Option<crate::system::SystemInfo>>>,
    /// The system's languages in order of preference, as the window reported them.
    pub(crate) system_languages: Vec<String>,
    /// Projects whose download found the repository taken down this session (#282), by key.
    taken_down: std::collections::BTreeSet<String>,
    /// Play on open, for this start (autoplay.rs).
    pub(crate) autoplay: autoplay::Autoplay,
}

#[derive(Default)]
struct ProjectBuilds(std::collections::BTreeMap<String, Arc<Mutex<Job>>>);

impl ProjectBuilds {
    fn key(repo: &str) -> String {
        // Use the install folder identity, including Windows' case insensitivity.
        slug(repo).to_ascii_lowercase()
    }

    fn get(&self, repo: &str) -> Option<&Arc<Mutex<Job>>> {
        self.0.get(&Self::key(repo))
    }

    fn start(&mut self, repo: &str, generation: u64) -> Option<Arc<Mutex<Job>>> {
        if self
            .get(repo)
            .is_some_and(|job| job.lock().unwrap().running)
        {
            return None;
        }
        let job = Arc::new(Mutex::new(Job {
            running: true,
            generation,
            repo: Some(repo.to_owned()),
            ..Job::default()
        }));
        self.0.insert(Self::key(repo), job.clone());
        Some(job)
    }

    fn running(&self) -> usize {
        self.0
            .values()
            .filter(|job| job.lock().unwrap().running)
            .count()
    }
}

#[test]
fn parallel_builds_reserve_each_install_folder_and_keep_separate_logs() {
    let mut builds = ProjectBuilds::default();
    let first = builds.start("owner/example", 1).unwrap();
    let second = builds.start("owner/other", 2).unwrap();
    assert!(builds.start("Owner/EXAMPLE", 3).is_none());
    first.lock().unwrap().log.push("first".into());
    second.lock().unwrap().log.push("second".into());
    assert_eq!(builds.running(), 2);
    assert_eq!(
        builds.get("owner/example").unwrap().lock().unwrap().log,
        ["first"]
    );
    assert_eq!(
        builds.get("owner/other").unwrap().lock().unwrap().log,
        ["second"]
    );
    first.lock().unwrap().running = false;
    assert_eq!(builds.running(), 1);
    assert!(builds.start("owner/example", 3).is_some());
}

/// How often installed projects are checked for updates: every 15 minutes.
const AUTO_CHECK_SECS: f64 = 15.0 * 60.0;

/// A project's install on this PC and the newest version online.
#[derive(Clone, Default)]
pub(crate) struct RepoState {
    checking: bool,
    /// Built and ready to play.
    installed: bool,
    /// The commit the installed build was made from.
    built: Option<String>,
    /// The newest commit online (`None` while unknown or unreachable).
    remote: Option<String>,
    activity: Option<build_activity::BuildActivity>,
    /// The project's own launcher (own_launcher.rs), when it has one.
    own_launcher: Option<OwnLauncher>,
}

/// A project's own launcher: its name, and whether it is on this PC or comes with its release.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct OwnLauncher {
    pub name: String,
    pub ready: bool,
}

/// What the background job does.
#[derive(Clone, PartialEq)]
pub(crate) enum Kind {
    Install,
    Play(saves::LaunchSave),
    Uninstall,
    /// Shaders into the cache ahead of time, without playing.
    Warm,
    /// Known problems: fix and verify them without playing.
    Fix,
    /// The player's "Clear shader cache" (opt-in), through the same fix step as Fix.
    ClearCache,
    /// Swap the installed build with the previous one (previous.rs).
    Rollback,
    /// Developer mode's "Run in console": one start the way Play does it, with no session
    /// record, its output kept live in a file and its command saved as a script (dev_run.rs).
    DevRun,
    /// Developer mode's test harness (harness.rs): a developer run watched by a scenario, which
    /// stops it and writes a verdict.
    Harness(Box<crate::harness::Scenario>),
    /// Open the project's own launcher, fetching it from the release first (own_launcher.rs).
    OwnLauncher,
    /// Set the NVIDIA driver's shader heap for a launch profile's program (larp's
    /// `nv-profile`), as administrator.
    ShaderHeap,
}

/// Whether `name` is a branch a player may build: letters, digits and `._/-`, in git's
/// rules for branch names (no `..`, no empty parts, no leading `-`), checked before git sees it.
pub(crate) fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
}

/// Adds `repo` to a list of projects (favourites, watched) or takes it off; adding twice keeps one.
fn mark(list: &mut Vec<String>, repo: &str, on: bool) {
    let key = project_key(repo);
    list.retain(|marked| *marked != key);
    if on {
        list.push(key);
    }
}

#[test]
fn a_mark_is_kept_once_whatever_the_case_of_its_repo() {
    let mut favorites = Vec::new();
    mark(&mut favorites, "Owner/Build", true);
    mark(&mut favorites, "owner/build", true);
    mark(&mut favorites, "https://example.com/A.git", true);
    assert_eq!(favorites, ["owner/build", "https://example.com/A.git"]);
    mark(&mut favorites, "OWNER/build", false);
    mark(&mut favorites, "owner/unknown", false);
    assert_eq!(favorites, ["https://example.com/A.git"]);
    // Settings written before favourites and watched existed still load, and an
    // empty list is not written.
    let saved: Saved = serde_json::from_str("{}").unwrap();
    assert!(saved.favorites.is_empty() && saved.watched.is_empty());
    // Settings written before the quit hotkey existed have it on, as Alt+F4.
    assert_eq!(saved.quit_hotkey.to_string(), "Alt+F4");
    let json = serde_json::to_string(&saved).unwrap();
    assert!(
        !json.contains("favorites") && !json.contains("watched"),
        "{json}"
    );
}

fn project_key(repo: &str) -> String {
    if repo.contains("://") {
        repo.to_owned()
    } else {
        repo.to_ascii_lowercase()
    }
}

pub(crate) fn slug(repo: &str) -> String {
    if repo.contains("://") {
        let hash = ring::digest::digest(&ring::digest::SHA256, repo.as_bytes());
        let hex: String = hash.as_ref()[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return format!("git-{hex}");
    }
    repo.replace('/', "_")
}

/// A build's id for Vice Mods VI (vicemods.json and its links): the project's folder name in
/// lowercase, `[a-z0-9_.-]{1,64}`, the same across updates. A longer or odder one is hashed.
pub(crate) fn vicemods_build_id(repo: &str) -> String {
    let id = slug(repo).to_ascii_lowercase();
    let plain = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
    if plain {
        return id;
    }
    let hash = ring::digest::digest(&ring::digest::SHA256, project_key(repo).as_bytes());
    let hex: String = hash.as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("b-{hex}")
}

#[derive(Serialize, Deserialize)]
struct RustInstall {
    executable: Option<PathBuf>,
    /// The program is a VIctory build under its own name (`valhalla`): played as one.
    #[serde(default)]
    victory: bool,
}

fn rust_install_file(repo: &str) -> PathBuf {
    target_dir(repo).join("mandyhub-rust.json")
}

fn record_rust_install(repo: &str, install: &RustInstall) -> Result<(), String> {
    let marker = rust_install_file(repo);
    let temporary = marker.with_extension("tmp");
    let record = serde_json::to_vec(install).map_err(|error| error.to_string())?;
    std::fs::write(&temporary, record)
        .and_then(|_| std::fs::rename(&temporary, &marker))
        .map_err(|error| format!("Could not record the installed Rust project: {error}"))
}

fn rust_install(repo: &str) -> Option<RustInstall> {
    serde_json::from_slice(&std::fs::read(rust_install_file(repo)).ok()?).ok()
}

fn project_installed(repo: &str) -> bool {
    match rust_install(repo) {
        Some(install) => install
            .executable
            .is_none_or(|exe| target_dir(repo).join(exe).is_file()),
        None => built_exe(repo).is_file(),
    }
}
fn repo_dir(repo: &str) -> PathBuf {
    workspace().join("repos").join(slug(repo))
}
fn target_dir(repo: &str) -> PathBuf {
    workspace().join("target").join(slug(repo))
}

/// Puts what the build scripts of a build made here left in the source's own `target` folder
/// where its program looks for it, beside the launcher's target folder (rust_project.rs,
/// `place_build_outputs`; CNF's replacement shaders, #375). After every build, and before
/// Play and warm-up, so a build made before this existed plays too. Nothing for a program the
/// player chose or a maker's release.
fn place_build_outputs(job: &Arc<Mutex<Job>>, p: &Project) {
    if !p.is_git()
        || release::read(&target_dir(&p.repo)).is_some_and(|r| r.kind != release::Kind::Repo)
    {
        return;
    }
    let root = repo_dir(&p.repo);
    let Ok(workspace) = cargo_workspace(&root) else {
        return;
    };
    let line =
        match rust_project::place_build_outputs(&workspace.join("target"), &target_dir(&p.repo)) {
            Ok(names) if names.is_empty() => return,
            Ok(names) => format!(
                "Put the build's {} folder beside its program's target folder.",
                names.join(", ")
            ),
            Err(error) => {
                format!("Could not put the build's own files beside its program: {error}")
            }
        };
    job.lock().unwrap().log.push(line);
}
/// The folder ReShade goes in for `p` (reshade.rs): its program's, for a build started through
/// a launch profile (larp, which loads `dxgi.dll` from beside it), on Windows only. None for
/// every other build: VIctory is not known to load a `dxgi.dll` from beside its program.
pub(crate) fn reshade_dir(p: &Project) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let exe = project_exe(p).ok()?;
    crate::launch_profile::for_program(&exe)?;
    exe.parent().map(Path::to_path_buf)
}

/// The launcher's own folder for a build's ReShade: its record and a copy of every file it put
/// beside the program. Inside the build's target folder, so Uninstall takes it too.
pub(crate) fn reshade_store(repo: &str) -> PathBuf {
    target_dir(repo).join("reshade")
}

/// After a job that may have replaced the program folder (an update, a reinstall, a restore),
/// and before Play: ReShade's files go back from the launcher's copy (reshade.rs, `follow`).
fn follow_reshade(job: &Arc<Mutex<Job>>, p: &Project) {
    let Some(dir) = reshade_dir(p) else {
        return;
    };
    if let Some(line) = crate::reshade::follow(&dir, &reshade_store(&p.repo)) {
        job.lock().unwrap().log.push(line);
    }
}

fn built_exe(repo: &str) -> PathBuf {
    let dir = repo_dir(repo);
    let workspace = cargo_workspace(&dir).unwrap_or_else(|_| dir.clone());
    let target = target_dir(repo);
    let executable = victory_program(&target.join(detect_build_profile(&workspace)));
    let previous = victory_program(&target.join("release"));
    if workspace != dir && !executable.is_file() && previous.is_file() {
        return previous;
    }
    executable
}

/// The program a victory build leaves in `dir`: the native name (`victory`),
/// else the `.exe` a Windows build made, else the native name for the error.
fn victory_program(dir: &Path) -> PathBuf {
    let native = dir.join(crate::platform::exe_name("victory"));
    if native.is_file() {
        return native;
    }
    #[cfg(not(windows))]
    {
        let windows = dir.join("victory.exe");
        if windows.is_file() {
            return windows;
        }
    }
    native
}

/// Most projects build at the root. Some wrap a Cargo workspace one level down.
fn cargo_workspace(repo: &Path) -> Result<PathBuf, String> {
    if repo.join("Cargo.toml").is_file() {
        return Ok(repo.to_owned());
    }
    let candidates = nested_workspaces(repo)?;
    match candidates.as_slice() {
        [workspace] => Ok(workspace.clone()),
        [] => Err(format!(
            "No Cargo.toml found at {} or one folder down. The launcher builds Rust source only. This repo has no Rust source, so it cannot be built here: it may ship ready-made programs instead. Ask its maker for the source.",
            repo.display()
        )),
        _ => Err(format!("Multiple nested Cargo projects found in {}. Put a workspace manifest at the repository root.", repo.display())),
    }
}

/// Cargo workspaces one folder down, the ones with a victory app first (only those, if any).
fn nested_workspaces(repo: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(repo)
        .map_err(|error| format!("Could not inspect {}: {error}", repo.display()))?;
    let mut nested = Vec::new();
    let mut victory = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Could not inspect {}: {error}", repo.display()))?;
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && path.join("Cargo.toml").is_file() {
            if path.join("apps/victory/Cargo.toml").is_file() {
                victory.push(path.clone());
            }
            nested.push(path);
        }
    }
    let mut out = if victory.is_empty() { nested } else { victory };
    out.sort();
    Ok(out)
}

/// For a repo that ships one folder per graphics card maker (`Whiplash-NVIDIA`,
/// `Whiplash-AMD`, ...), the folder for this PC's card. None when the repo builds at its root
/// or has a single workspace. An error names the flavours when none fits the card.
fn pick_flavour(repo: &Path, gpu_vendor: Option<&str>) -> Result<Option<String>, String> {
    if repo.join("Cargo.toml").is_file() {
        return Ok(None);
    }
    let candidates = nested_workspaces(repo)?;
    if candidates.len() < 2 {
        return Ok(None);
    }
    let names: Vec<String> = candidates
        .iter()
        .filter_map(|path| path.file_name()?.to_str().map(str::to_owned))
        .collect();
    let words: &[&str] = match gpu_vendor {
        Some("nvidia") => &["nvidia", "geforce", "rtx"],
        Some("amd") => &["amd", "radeon"],
        Some("intel") => &["intel", "arc"],
        _ => &[],
    };
    let fits = |name: &str| {
        name.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| words.contains(&part))
    };
    let matching: Vec<&String> = names.iter().filter(|name| fits(name)).collect();
    match matching.as_slice() {
        [one] => Ok(Some((*one).clone())),
        _ => Err(format!(
            "This repo has one folder per version ({}), and none is clearly for this PC's graphics card. Add the link to the folder you want instead, for example the repo's link followed by /src/branch/main/{} on Codeberg or /tree/main/{} on GitHub.",
            names.join(", "),
            names[0],
            names[0]
        )),
    }
}

#[cfg(test)]
#[test]
fn picks_the_flavour_for_the_graphics_card() {
    let root = std::env::temp_dir().join(format!("vilauncher-flavours-{}", std::process::id()));
    for folder in ["Whiplash-NVIDIA", "Whiplash-AMD"] {
        std::fs::create_dir_all(root.join(folder).join("apps/victory")).unwrap();
        std::fs::write(root.join(folder).join("Cargo.toml"), "").unwrap();
        std::fs::write(root.join(folder).join("apps/victory/Cargo.toml"), "").unwrap();
    }
    std::fs::create_dir_all(root.join("Whiplash-Launcher")).unwrap();
    assert_eq!(
        pick_flavour(&root, Some("nvidia")).unwrap().as_deref(),
        Some("Whiplash-NVIDIA")
    );
    assert_eq!(
        pick_flavour(&root, Some("amd")).unwrap().as_deref(),
        Some("Whiplash-AMD")
    );
    assert!(pick_flavour(&root, Some("intel")).is_err());
    assert!(pick_flavour(&root, None).is_err());
    std::fs::remove_dir_all(root.join("Whiplash-AMD")).unwrap();
    assert_eq!(pick_flavour(&root, Some("amd")).unwrap(), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn finds_a_unique_nested_victory_workspace_and_prefers_the_root() {
    let root = std::env::temp_dir().join(format!("vilauncher-workspace-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let nested = root.join("cool_fox");
    std::fs::create_dir_all(nested.join("apps/victory")).unwrap();
    std::fs::write(nested.join("Cargo.toml"), "[profile.diag]").unwrap();
    std::fs::write(nested.join("apps/victory/Cargo.toml"), "").unwrap();
    assert_eq!(cargo_workspace(&root).unwrap(), nested);
    assert_eq!(detect_build_profile(&nested), "release");
    let other = root.join("other");
    std::fs::create_dir_all(other.join("apps/victory")).unwrap();
    std::fs::write(other.join("Cargo.toml"), "").unwrap();
    std::fs::write(other.join("apps/victory/Cargo.toml"), "").unwrap();
    assert!(cargo_workspace(&root).is_err());
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    assert_eq!(cargo_workspace(&root).unwrap(), root);
    std::fs::remove_dir_all(root).unwrap();
}

fn documented_scarlet_script(root: &Path) -> Option<&'static str> {
    let readme = std::fs::read_to_string(root.join("README.md"))
        .ok()?
        .to_ascii_lowercase()
        .replace('/', "\\");
    if !readme
        .lines()
        .any(|line| line.trim() == "cargo build --release --bin victory")
    {
        return None;
    }
    ["scarlet-fps", "play-3070"].into_iter().find(|stem| {
        let argument = format!(".\\scripts\\{stem}.ps1");
        root.join("scripts").join(format!("{stem}.ps1")).is_file()
            && readme.lines().any(|line| {
                let mut words = line.split_whitespace();
                matches!(words.next(), Some("powershell" | "powershell.exe" | "pwsh"))
                    && words.any(|word| word.trim_matches(['"', '\'']) == argument)
            })
    })
}

/// Chooses the project's build profile, honoring a documented Scarlet release build.
/// The Cargo profile of a project's diagnostics build (Developer mode).
const DIAGNOSTICS_PROFILE: &str = "diag";

/// The workspace has a diagnostics build: a `[profile.diag]` in its Cargo.toml and a
/// `diagnostics` feature on its `victory` package (VIctory-NVIDIA and forks such as blackbebecomp).
fn has_diagnostics_build(workspace: &Path, metadata: &serde_json::Value) -> bool {
    let profile = std::fs::read_to_string(workspace.join("Cargo.toml"))
        .is_ok_and(|text| text.lines().any(|line| line.trim() == "[profile.diag]"));
    profile && diagnostics_feature(metadata)
}

/// The `victory` package of `cargo metadata` has a `diagnostics` feature.
fn diagnostics_feature(metadata: &serde_json::Value) -> bool {
    metadata["packages"].as_array().is_some_and(|packages| {
        packages.iter().any(|package| {
            package["name"] == "victory" && package["features"].get("diagnostics").is_some()
        })
    })
}

#[test]
fn a_diagnostics_build_needs_the_victory_feature() {
    let with =
        serde_json::json!({"packages": [{"name": "victory", "features": {"diagnostics": []}}]});
    let other =
        serde_json::json!({"packages": [{"name": "tool", "features": {"diagnostics": []}}]});
    assert!(diagnostics_feature(&with));
    assert!(!diagnostics_feature(&other));
    assert!(!diagnostics_feature(&serde_json::json!({})));
}

fn detect_build_profile(repo_dir: &Path) -> &'static str {
    // Players get the plain release build. A project's `diag` profile is its development
    // build (slower, with diagnostics) and is not what a player should run by default.
    let _ = repo_dir;
    "release"
}

/// Reads VICTORY_* environment variables from a project's scripts/play.ps1.
fn detect_launch_env(repo_dir: &Path) -> Vec<(String, String)> {
    let script = repo_dir.join("scripts").join("play.ps1");
    let Ok(text) = std::fs::read_to_string(&script) else {
        return Vec::new();
    };
    // Only what the script sets when run with no arguments: not both sides of `if ($Safe)`,
    // and never a value it fills from a variable (`VICTORY_GAME_DIR = $Game`).
    script_preset::default_settings(&text)
}
/// The commit an installed build was made from, written after a build.
fn built_file(repo: &str) -> PathBuf {
    target_dir(repo).join("built-from.txt")
}

/// The build an update replaced, kept for one restore (previous.rs). Not the saves.
fn previous_dir(repo: &str) -> PathBuf {
    workspace().join("previous").join(slug(repo))
}

/// The program the installed build runs: a Rust project's recorded exe, else victory.exe.
/// The program a project's build runs, for Developer mode's dependency check: a local or
/// downloaded program, else the installed build's. None when nothing is installed.
pub(crate) fn dev_program(p: &Project) -> Option<PathBuf> {
    standalone_program(p)
        .ok()
        .or_else(|| Some(installed_exe(&p.repo)))
        .filter(|exe| exe.is_file())
        .map(|exe| crate::platform::program_for(&exe).0)
}

fn installed_exe(repo: &str) -> PathBuf {
    match rust_install(repo).and_then(|install| install.executable) {
        Some(exe) => target_dir(repo).join(exe),
        None => built_exe(repo),
    }
}

/// The newest commit of `p`'s branch online (`git ls-remote`, no download).
fn remote_head(p: &Project) -> Option<String> {
    let url = p.clone_url();
    let mut c = tools::git();
    c.args(["ls-remote", "--"]).arg(&url);
    match &p.branch {
        Some(b) => c.arg(format!("refs/heads/{b}")),
        None => c.arg("HEAD"),
    };
    hide_window(&mut c);
    let out = c.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .next()
        .filter(|hash| {
            matches!(hash.len(), 40 | 64) && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map(str::to_string)
}

fn repo_state(p: &Project) -> RepoState {
    let mut state = repo_state_of_build(p);
    if state.installed {
        state.own_launcher = own_launcher_of(p);
    }
    state
}

/// The name a launcher goes by: its file's name without the extension, and without what a
/// release adds after it (`XSEmuLauncher-windows.zip` is XSEmuLauncher).
fn launcher_name(file: &str) -> String {
    let stem = Path::new(file)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cut = stem
        .find(['-', '_', ' '])
        .filter(|at| stem[..*at].to_ascii_lowercase().contains("launcher"));
    cut.map_or(stem.clone(), |at| stem[..at].to_owned())
}

/// The installed project's own launcher: on this PC, else in its latest release (not looked
/// for online when the project was taken down).
fn own_launcher_of(p: &Project) -> Option<OwnLauncher> {
    let target = target_dir(&p.repo);
    let play = project_exe(p).ok();
    if let Some(program) = own_launcher::installed(&target, play.as_deref()) {
        let name = program.file_name()?.to_string_lossy().into_owned();
        return Some(OwnLauncher {
            name: launcher_name(&name),
            ready: true,
        });
    }
    if p.off_github() || p.local_exe.is_some() {
        return None;
    }
    let repo = release::github_repo(&p.repo)?;
    let latest = release::latest(&repo).ok().flatten()?;
    let installed_from = release::read(&target).map(|record| record.asset);
    let asset = own_launcher::in_release(&latest.assets, installed_from.as_deref())?;
    Some(OwnLauncher {
        name: launcher_name(&asset.name),
        ready: false,
    })
}

/// Opens the project's own launcher, fetching it from the latest release when it is not on
/// this PC or a newer one is out. It runs beside VILauncher; the job ends once it starts.
fn open_own_launcher(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project) -> Result<(), String> {
    let target = target_dir(&p.repo);
    let play = project_exe(p).ok();
    let say = |line: String| job.lock().unwrap().log.push(line);
    let mut program = own_launcher::installed(&target, play.as_deref());
    let online = (!p.off_github() && p.local_exe.is_none())
        .then(|| release::github_repo(&p.repo))
        .flatten();
    if let Some(repo) = online {
        match release::latest(&repo) {
            Ok(Some(latest)) => {
                let installed_from = release::read(&target).map(|record| record.asset);
                let asset = own_launcher::in_release(&latest.assets, installed_from.as_deref());
                // A launcher the project installed itself is used as it is; one fetched from
                // an older release is fetched again.
                let stale = own_launcher::fetched_tag(&target).is_some_and(|tag| tag != latest.tag);
                if let Some(asset) = asset.filter(|_| program.is_none() || stale) {
                    stage(job, ctx, msg_str!("Downloading the project's own launcher"));
                    say(format!(
                        "Getting {} from release {}.",
                        asset.name, latest.tag
                    ));
                    let beside = play
                        .as_deref()
                        .and_then(Path::parent)
                        .map_or_else(|| target.clone(), Path::to_path_buf);
                    program = Some(own_launcher::fetch(
                        asset,
                        &latest.tag,
                        &target,
                        &beside,
                        &say,
                    )?);
                }
            }
            Ok(None) => {}
            // Offline, or GitHub busy: a launcher already here still opens.
            Err(error) if program.is_some() => {
                say(format!("Could not look at its release: {error}"))
            }
            Err(error) => return Err(error),
        }
    }
    let program = program
        .ok_or_else(|| String::from(msg_str!("This project has no launcher of its own.")))?;
    stage(job, ctx, msg_str!("Opening the project's own launcher"));
    let (exe, dir) = crate::platform::program_for(&program);
    let mut command = Command::new(&exe);
    give_fidelityfx(&mut command, &program, "", &say);
    command.current_dir(dir.unwrap_or_else(|| {
        program
            .parent()
            .map_or_else(|| target.clone(), Path::to_path_buf)
    }));
    crate::runner::adapt(&mut command);
    say(format!("Opening {}.", program.display()));
    match command.spawn() {
        Ok(_) => Ok(()),
        // A launcher that asks for administrator rights goes through Windows' prompt.
        // The job waits for the player's answer, so a No is said, not silently dropped.
        Err(error) if crate::platform::needs_elevation(&error) => {
            say(format!(
                "{} asks for administrator rights: opening it through Windows' administrator prompt.",
                program.display()
            ));
            start_elevated_detached(command, launcher_name(&program.to_string_lossy()))
        }
        Err(error) => Err(format!("Could not open {}: {error}", program.display())),
    }
}

/// VILauncher Plus: a port that reads AMD's FidelityFX folder from a variable of its own
/// (fsr_files.rs, Vesper's `VESPER_FIDELITYFX_DIR`) is given the launcher's checked folder,
/// fetched first when it is not there yet, unless the player's switches name their own.
fn give_fidelityfx(command: &mut Command, program: &Path, switches: &str, say: &dyn Fn(String)) {
    let Some(var) = crate::fsr_files::variable_for(program) else {
        return;
    };
    if crate::fsr_files::set_by_player(switches, var) {
        return;
    }
    match crate::fsr_files::ready().map_or_else(|| crate::fsr_files::ensure(say), Ok) {
        Ok(dir) => {
            say(format!(
                "{var}: AMD's FidelityFX files in {}.",
                dir.display()
            ));
            command.env(var, dir);
        }
        Err(error) => say(format!(
            "AMD's FidelityFX files could not be fetched, so FSR stays off: {error}"
        )),
    }
}

/// Starts `command`'s program as administrator, after Windows asks the player, and returns
/// once it started (it runs on beside VILauncher). Err with a plain message when the player
/// answered No, or Windows could not start it.
fn start_elevated_detached(command: Command, name: String) -> Result<(), String> {
    let (sender, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = sender.clone();
        let result = crate::platform::run_elevated(&command, move |_| {
            let _ = started.send(Ok(()));
        });
        let failed = match result {
            Ok(Some(_)) => return,
            Ok(None) => msg!("{name} needs administrator rights, and Windows' prompt was answered No, so it was not started. Open it again and choose Yes to start it."),
            Err(error) => format!("could not start {name} as administrator: {error}"),
        };
        let _ = sender.send(Err(failed));
    });
    // The first answer: started, or why not. A thread that ended without one started it.
    answer.recv().unwrap_or(Ok(()))
}

/// What is installed of `p`, and the newest version online.
fn repo_state_of_build(p: &Project) -> RepoState {
    if let Some(exe) = p.archive_program() {
        return RepoState {
            installed: crate::platform::is_program(&exe),
            activity: build_activity::BuildActivity::read(&target_dir(&p.repo)),
            ..RepoState::default()
        };
    }
    if let Some(exe) = &p.local_exe {
        // A release folder found on this PC tells its version (found_update.rs); the newest is
        // its repo's latest release. With no version told, no update is claimed.
        let installed = Path::new(exe).is_file();
        let version = installed
            .then(|| crate::found_update::version_of(Path::new(exe)))
            .flatten();
        let remote = version
            .as_ref()
            .filter(|_| !p.off_github() && p.listing.nuked.is_none())
            .and_then(|_| release::github_repo(&p.repo))
            .and_then(|repo| release::latest(&repo).ok().flatten())
            .map(|latest| latest.tag);
        return RepoState {
            installed,
            built: Some(version.unwrap_or_else(|| "local".into())),
            remote,
            ..RepoState::default()
        };
    }
    // Installed from its release: the version is the release's tag, and the newest is the latest
    // release's (an answer GitHub has not changed costs nothing from the hourly limit).
    // From a download link: the newest is what the link offers now (download.rs).
    if let Some(record) =
        release::read(&target_dir(&p.repo)).filter(|r| r.kind != release::Kind::Repo)
    {
        let built = std::fs::read_to_string(built_file(&p.repo))
            .ok()
            .map(|s| s.trim().to_string());
        return RepoState {
            checking: false,
            installed: project_installed(&p.repo),
            remote: if p.off_github() {
                None
            } else if let Some(source) = &record.source {
                crate::download::current_tag(source)
            } else {
                release::github_repo(&p.repo)
                    .and_then(|repo| release::latest(&repo).ok().flatten())
                    .map(|latest| same_version_as(built.as_deref(), latest.tag))
            },
            built,
            activity: build_activity::BuildActivity::read(&target_dir(&p.repo)),
            own_launcher: None,
        };
    }
    RepoState {
        checking: false,
        installed: project_installed(&p.repo),
        built: std::fs::read_to_string(built_file(&p.repo))
            .ok()
            .map(|s| s.trim().to_string()),
        // A taken-down project is not fetched from its repo again: its copy stays as it is.
        remote: if p.is_source_archive() || p.listing.nuked.is_some() || is_download(p) {
            None
        } else {
            remote_head(p)
        },
        activity: build_activity::BuildActivity::read(&target_dir(&p.repo)),
        own_launcher: None,
    }
}

/// The note on a project whose download found its repository taken down. Settings only; the window shows its own wording.
const TAKEN_DOWN_NOTE: &str = "Its repository was taken down after a DMCA notice.";

/// Marks the projects whose repository a download found taken down (`gone`, by key),
/// unless the list already says why they are down.
fn mark_taken_down(projects: &mut [Project], gone: &std::collections::BTreeSet<String>) {
    for p in projects {
        // A project with a mirror is downloaded from it, whatever GitHub answered.
        if p.listing.nuked.is_none()
            && p.listing.mirror.is_none()
            && gone.contains(&project_key(&p.repo))
        {
            p.listing.nuked = Some(TAKEN_DOWN_NOTE.into());
        }
    }
}

/// The note on a kept install the list no longer carries. Settings only; the window shows its own wording.
const REMOVED_NOTE: &str = "Removed from the project list. The installed copy is kept.";

/// The installs to keep, given the list: each installed project the list has, as it has it now;
/// and each earlier kept project the list no longer has, while it is still installed (marked removed).
/// A project that is no longer installed is dropped.
fn keep_installed(
    previous: &[Project],
    list: &[Project],
    installed: impl Fn(&str) -> bool,
) -> Vec<Project> {
    let mut kept: Vec<Project> = list
        .iter()
        .filter(|p| installed(&p.repo))
        .cloned()
        .collect();
    for old in previous {
        let key = project_key(&old.repo);
        let listed = list.iter().any(|p| project_key(&p.repo) == key);
        let already = kept.iter().any(|k| project_key(&k.repo) == key);
        if listed || already || !installed(&old.repo) {
            continue;
        }
        let mut gone = old.clone();
        if gone.listing.nuked.is_none() {
            gone.listing.nuked = Some(REMOVED_NOTE.into());
        }
        kept.push(gone);
    }
    kept
}

/// A folder from what the player typed or picked: quotes and spaces off, and
/// the folder of a file if a file was given (the game's exe, say).
fn normalize_dir(s: &str) -> PathBuf {
    let t = s.trim().trim_matches('"').trim();
    let p = PathBuf::from(t);
    if p.is_file() {
        p.parent().map(Path::to_path_buf).unwrap_or(p)
    } else {
        p
    }
}

/// The folder holding the game's exe: `dir` itself or a folder under it, at
/// most `depth` levels down.
fn find_game_in(dir: &Path, depth: u32) -> Option<PathBuf> {
    find_game_where(dir, depth, &|_| true)
}

/// [`find_game_in`], taking only a folder `accept` agrees to: a folder with the game's program
/// but not every file (a partial copy) does not hide a whole one further on.
fn find_game_where(dir: &Path, depth: u32, accept: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    walk_for_game(dir, depth, accept, &[])
}

/// [`find_game_where`], not going into the folders in `skip` (searched already).
fn walk_for_game(
    dir: &Path,
    depth: u32,
    accept: &dyn Fn(&Path) -> bool,
    skip_folders: &[PathBuf],
) -> Option<PathBuf> {
    if dir.join(EXE_NAME).is_file() && accept(dir) {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        // Not worth walking into.
        let skip = [
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
            "appdata",
            // macOS
            "library",
            "system",
            "private",
            "applications",
            "volumes",
        ];
        if name.starts_with('$') || name.starts_with('.') || skip.contains(&name.as_str()) {
            continue;
        }
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let path = e.path();
            if skip_folders.iter().any(|done| same_folder(done, &path)) {
                continue;
            }
            if let Some(found) = walk_for_game(&path, depth - 1, accept, skip_folders) {
                return Some(found);
            }
        }
    }
    None
}

/// How many folders down the search for the game walks under the home folder and each
/// drive's root: deep enough for `D:\Games\Xbox\<title>\Content` and
/// `<home>\Downloads\<copy>\<title>`.
const GAME_SEARCH_DEPTH: u32 = 4;

/// Where the search for the game looks after the chosen folder, in order: the player's home
/// folder (a copy unpacked in Downloads, on the Desktop or in Documents), then the root of
/// every drive or disk. Each place once, and not the chosen folder, which is searched first.
fn game_search_places(chosen: &Path, home: Option<PathBuf>, roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    for place in home.into_iter().chain(roots) {
        if place.as_os_str().is_empty()
            || same_folder(&place, chosen)
            || places.iter().any(|known| same_folder(known, &place))
        {
            continue;
        }
        places.push(place);
    }
    places
}

/// Whether two paths name the same folder, ignoring a trailing separator (and case on
/// Windows). An empty path is no folder.
fn same_folder(a: &Path, b: &Path) -> bool {
    fn text(path: &Path) -> Option<String> {
        let text = path.to_string_lossy();
        if text.is_empty() {
            return None;
        }
        let trimmed = text.trim_end_matches(['\\', '/']);
        let trimmed = if trimmed.is_empty() {
            &text[..1]
        } else {
            trimmed
        };
        Some(if cfg!(windows) {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        })
    }
    matches!((text(a), text(b)), (Some(a), Some(b)) if a == b)
}

/// What a search for the game found: a folder with every required file, else the first folder
/// with the game's program that lacks some (a partial copy) and what it lacks.
struct GameSearch {
    complete: Option<PathBuf>,
    partial: Option<(PathBuf, Vec<&'static str>)>,
}

/// Looks for a folder with every required game file: in `chosen` and under it, under the same
/// path on a drive that changed letter, then in each of `places` ([`game_search_places`]).
fn search_for_game(chosen: &Path, places: &[PathBuf]) -> GameSearch {
    let partial = std::cell::RefCell::new(None);
    let complete = |dir: &Path| {
        let missing = missing_game_files(dir);
        if missing.is_empty() {
            return true;
        }
        partial
            .borrow_mut()
            .get_or_insert_with(|| (dir.to_path_buf(), missing));
        false
    };
    let mut found = None;
    let mut walked: Vec<PathBuf> = Vec::new();
    if chosen.is_dir() {
        found = find_game_where(chosen, 3, &complete);
        walked.push(chosen.to_path_buf());
    }
    if found.is_none() {
        found = find_moved_game(chosen).filter(|dir| complete(dir));
    }
    for place in places {
        if found.is_some() {
            break;
        }
        found = walk_for_game(place, GAME_SEARCH_DEPTH, &complete, &walked);
        walked.push(place.clone());
    }
    GameSearch {
        complete: found,
        partial: partial.into_inner(),
    }
}

/// The places a search walks, for the log: `C:\Users\me, C:\, D:\`.
fn listed_places(places: &[PathBuf]) -> String {
    places
        .iter()
        .map(|place| place.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The part of a saved folder after its drive: `Games\Scarlett` for `E:\Games\Scarlett`.
fn folder_tail(saved: &Path) -> Option<PathBuf> {
    let tail: PathBuf = saved
        .components()
        .skip_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    (!tail.as_os_str().is_empty()).then_some(tail)
}

/// The same folder on another connected drive or volume that holds the game,
/// for when the drive letter or volume name changed (an external SSD that
/// came back as F: instead of E:, a volume that remounted under another name).
fn find_moved_game(saved: &Path) -> Option<PathBuf> {
    let tail = folder_tail(saved)?;
    crate::platform::moved_folder_candidates(saved, &tail)
        .into_iter()
        .find(|candidate| candidate.join(EXE_NAME).is_file())
}

fn drive_connected(dir: &Path) -> bool {
    crate::platform::drive_connected(dir)
}

/// The home folder, then every drive's or volume's folders, four levels down, for the game: a
/// folder with every required file, else the first with the game's program (the file list
/// then shows what it lacks).
fn search_drives() -> Result<String, String> {
    let places = game_search_places(
        Path::new(""),
        crate::platform::home_folder(),
        crate::platform::game_search_roots(),
    );
    let search = search_for_game(Path::new(""), &places);
    match search.complete.or(search.partial.map(|(dir, _)| dir)) {
        Some(found) => Ok(found.display().to_string()),
        None => Err(msg_str!(
            "The game was not found on any drive. Choose its folder with Browse."
        )
        .into()),
    }
}

/// Where the launcher keeps repos it downloads: `%LOCALAPPDATA%\VILauncher` unless moved.
pub(crate) fn workspace() -> PathBuf {
    INSTALL_DIR
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(default_workspace)
}

/// `%LOCALAPPDATA%\VILauncher`: where projects go unless the player chose
/// another folder (Settings: Install folder).
pub(crate) fn default_workspace() -> PathBuf {
    brand::local_base().join(brand::FOLDER)
}

/// The install folder the player chose, if any.
static INSTALL_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn set_install_dir(dir: &str) {
    let d = dir.trim();
    *INSTALL_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

/// The shader cache folder the player chose, if any (Settings: Shader cache folder).
static CACHE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The shared saves folder the player chose, if any (Settings: Saves folder).
static SAVES_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The save folders of builds found on this PC (found_programs), by project key: the `data`
/// folder beside the program, where the build and its own launcher keep its saves. Kept in step
/// with the list by `use_found_programs`.
static FOUND_DATA: Mutex<std::collections::BTreeMap<String, PathBuf>> =
    Mutex::new(std::collections::BTreeMap::new());

fn set_cache_dir(dir: &str) {
    let d = dir.trim();
    *CACHE_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

fn set_saves_dir(dir: &str) {
    let d = dir.trim();
    *SAVES_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

/// Where every build's shader and pipeline cache lives: the chosen folder, else
/// `<workspace>\cache`. Each build has its own folder inside ([`project_cache`]).
/// A folder the player chose that is on a drive that is not connected now (an unplugged
/// external SSD): what it is ("install", "cache", "saves", "game"), the folder, and the drive.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub(crate) struct OfflineFolder {
    pub what: &'static str,
    pub path: String,
    pub drive: String,
}

/// The drive part of a folder, for people: `D:` on Windows, the volume's name under
/// `/Volumes` on macOS, else the folder itself.
pub(crate) fn drive_label(dir: &Path) -> String {
    let mut parts = dir.components();
    match parts.next() {
        Some(std::path::Component::Prefix(prefix)) => {
            prefix.as_os_str().to_string_lossy().into_owned()
        }
        Some(std::path::Component::RootDir) => match (parts.next(), parts.next()) {
            (Some(volumes), Some(volume)) if volumes.as_os_str() == "Volumes" => {
                volume.as_os_str().to_string_lossy().into_owned()
            }
            _ => dir.display().to_string(),
        },
        _ => dir.display().to_string(),
    }
}

impl Saved {
    /// The chosen folders whose drive is not connected. Default folders are on the system
    /// drive and are never listed.
    pub(crate) fn offline_folders(&self) -> Vec<OfflineFolder> {
        [
            ("install", &self.install_dir),
            ("cache", &self.cache_dir),
            ("saves", &self.saves_dir),
            ("game", &self.game_dir),
        ]
        .into_iter()
        .filter(|(_, dir)| !dir.trim().is_empty())
        .map(|(what, dir)| (what, PathBuf::from(dir.trim())))
        .filter(|(_, dir)| !drive_connected(dir))
        .map(|(what, dir)| OfflineFolder {
            what,
            drive: drive_label(&dir),
            path: dir.display().to_string(),
        })
        .collect()
    }

    /// Why a job cannot start now: the install, cache or saves folder is on a drive that is not
    /// connected. (The game folder has its own message where Play checks it.)
    pub(crate) fn offline_block(&self) -> Option<String> {
        let offline = self.offline_folders();
        let first = offline.iter().find(|f| f.what != "game")?;
        Some(match first.what {
            "install" => msg!("The drive with your install folder ({drive}) is not connected. Plug it in, or choose another install folder in Settings › Storage.", drive = first.drive),
            "cache" => msg!("The drive with your shader cache folder ({drive}) is not connected. Plug it in, or choose another cache folder in Settings › Storage.", drive = first.drive),
            _ => msg!("The drive with your saves folder ({drive}) is not connected. Plug it in, or choose another saves folder in Settings › Storage.", drive = first.drive),
        })
    }
}

#[test]
fn drive_labels_name_the_drive() {
    if cfg!(windows) {
        assert_eq!(drive_label(Path::new(r"D:\VILauncher")), "D:");
    }
    assert_eq!(drive_label(Path::new("/Volumes/SSD/VIL")), "SSD");
    assert_eq!(drive_label(Path::new("/home/me/VIL")), "/home/me/VIL");
}

fn cache_root() -> PathBuf {
    CACHE_DIR
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| workspace().join("cache"))
}

/// The build's shader cache (`VICTORY_CACHE_DIR`).
fn project_cache(repo: &str) -> PathBuf {
    cache_root().join(slug(repo))
}

/// The cache folder a run of `repo` gets: [`project_cache`], unless that is inside the game
/// folder (a workspace placed in it), which builds refuse to keep the game files untouched (#244);
/// then the default workspace's cache, else one in the system's temporary folder.
fn run_cache(repo: &str, game_dir: &Path) -> PathBuf {
    start_fixes::cache_outside_game(
        project_cache(repo),
        game_dir,
        &[
            default_workspace().join("cache").join(slug(repo)),
            std::env::temp_dir()
                .join("VILauncher-cache")
                .join(slug(repo)),
        ],
    )
}

/// The shared saves folder, when the player chose one.
fn shared_saves() -> Option<PathBuf> {
    SAVES_DIR.lock().unwrap().clone()
}

/// The folder a build plays from (`VICTORY_DATA_DIR` / `LARP_DATA_DIR`, its save profiles): the
/// shared saves folder when one is set; for a build found on this PC, the `data` folder beside
/// its program, so Continue plays the save it already has; else `<workspace>\data\<build>`.
fn project_data(repo: &str) -> PathBuf {
    shared_saves()
        .or_else(|| FOUND_DATA.lock().unwrap().get(&project_key(repo)).cloned())
        .unwrap_or_else(|| project_state(repo))
}

/// The launcher's own notes on a build (`last-run.txt`): always `<workspace>\data\<build>`,
/// so builds that share a saves folder still keep their own.
fn project_state(repo: &str) -> PathBuf {
    workspace().join("data").join(slug(repo))
}

/// The parts of an install folder that belong to projects.
const PROJECT_PARTS: &[&str] = &[
    "repos",
    "target",
    "cache",
    "data",
    "checkpoints",
    "deleted-saves",
];

/// Whether `dir` holds any installed project.
fn has_projects(dir: &Path) -> bool {
    std::fs::read_dir(dir.join("repos"))
        .map(|mut d| d.next().is_some())
        .unwrap_or(false)
}

/// Moves a folder: a rename on the same drive, else a copy and a delete.
fn move_dir(from: &Path, to: &Path, log: &dyn Fn(String)) -> std::io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !to.exists() && std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to, log)?;
    std::fs::remove_dir_all(from)
}

fn copy_dir(from: &Path, to: &Path, log: &dyn Fn(String)) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target, log)?;
        } else {
            std::fs::copy(e.path(), &target)?;
        }
    }
    log(format!("copied {}", from.display()));
    Ok(())
}

/// The launcher had other names before (Mandyhub, VI Launcher). On the first
/// start, the newest of their settings folders is copied, not moved, so the
/// old launcher keeps working beside this one. Projects are not copied: see
/// `legacy_workspace`.
pub(crate) fn migrate_old_folders() {
    let base = brand::roaming_base();
    let new = base.join(brand::FOLDER);
    if new.exists() {
        return;
    }
    if let Some(old) = brand::LEGACY_FOLDERS
        .iter()
        .map(|name| base.join(name))
        .find(|old| old.is_dir())
    {
        if copy_dir(&old, &new, &|_| {}).is_err() {
            let _ = std::fs::remove_dir_all(&new);
        }
    }
}

/// An install folder of the launcher's earlier names that holds projects:
/// used in place of a new, empty one, so nothing has to be built again.
fn legacy_workspace() -> Option<PathBuf> {
    let base = brand::local_base();
    brand::LEGACY_FOLDERS
        .iter()
        .map(|name| base.join(name))
        .find(|dir| has_projects(dir))
}

/// Words kept out of the source as text: the game's name in the ways other
/// sites write it, to replace or skip (`clean_text`, `names_the_game`), and
/// PortWatch's field name for scores. Each byte is XORed with 0x5A.
const NAMES: &[&[u8]] = &[
    &[
        29, 40, 59, 52, 62, 122, 14, 50, 63, 60, 46, 122, 27, 47, 46, 53, 122, 12, 19,
    ],
    &[
        29, 40, 59, 52, 62, 122, 14, 50, 63, 60, 46, 122, 27, 47, 46, 53, 122, 108,
    ],
    &[29, 14, 27, 122, 12, 19],
    &[29, 14, 27, 122, 108],
    &[29, 14, 27, 108],
    &[29, 14, 27, 12, 19],
    &[61, 46, 59, 108],
    &[61, 46, 59, 122, 108],
];
const KEYS: &[&[u8]] = &[
    &[61, 46, 59, 108],
    &[61, 46, 59, 44, 51],
    &[61, 40, 59, 52, 62, 46, 50, 63, 60, 46, 59, 47, 46, 53],
];
const FIELD: &[u8] = &[61, 46, 59];

fn hidden(words: &[&[u8]]) -> Vec<String> {
    words
        .iter()
        .map(|w| w.iter().map(|b| (b ^ 0x5A) as char).collect())
        .collect()
}

/// Text from other sites without the game's name: "the game" in its place.
pub(crate) fn clean_text(s: &str) -> String {
    let mut out = s.to_string();
    for pat in hidden(NAMES) {
        let pat = pat.as_str();
        for (from, to) in [
            (format!("{pat}'s"), "the game's".to_string()),
            (pat.to_string(), "the game".to_string()),
        ] {
            out = out.replace(&from, &to);
        }
    }
    out.replace(" PC port of the game", " PC port")
        .replace("the game PC", "the game on PC")
}

/// Whether a repo's own name carries the game's name (not shown).
fn names_the_game(s: &str) -> bool {
    let l = s.to_lowercase().replace(['-', '_', ' ', '.'], "");
    hidden(KEYS).iter().any(|k| l.contains(k.as_str()))
}

/// A repo link the player pasted: the project id, and the branch the link pointed at.
#[derive(Debug, PartialEq)]
pub(crate) struct GitLink {
    pub repo: String,
    pub branch: Option<String>,
}

/// A clone link from a link the player pasted, which may be a page of the repo's website
/// (GitHub `/tree/<branch>/<folder>`, GitLab `/-/tree/...`, Codeberg, Gitea and Forgejo
/// `/src/branch/...`, Bitbucket `/src/...`): the branch and folder are taken from it.
/// A link to one folder keeps it as `#folder`, so only that folder is checked out.
pub(crate) fn parse_git_link(link: &str) -> Option<GitLink> {
    let repo = parse_git_repo(link)?;
    let plain = GitLink { repo, branch: None };
    let link = link.trim();
    let full = if link.contains("://") {
        link.to_owned()
    } else {
        format!("https://{link}")
    };
    let Ok(mut url) = url::Url::parse(&full) else {
        return Some(plain);
    };
    if !matches!(url.scheme(), "https" | "http") {
        return Some(plain);
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let Some(segments) = url.path_segments() else {
        return Some(plain);
    };
    let segments: Vec<String> = segments
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let Some((base, branch, folder)) = split_browse_path(&host, &segments) else {
        return Some(plain);
    };
    if branch.as_deref().is_some_and(|b| !valid_branch(b)) {
        return None;
    }
    let folder_ok = |folder: &str| {
        folder.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    };
    if folder.as_deref().is_some_and(|f| !folder_ok(f)) {
        return None;
    }
    url.set_path(&segments[..base].join("/"));
    let repo = match folder {
        // GitHub stays `owner/name`; other sites keep the clone link.
        None => parse_git_repo(url.as_str())?,
        Some(folder) => format!("{}#{folder}", url.as_str().trim_end_matches('/')),
    };
    Some(GitLink { repo, branch })
}

/// Where a repo website's page path splits: (segments of the repo itself, branch, folder).
fn split_browse_path(
    host: &str,
    segments: &[String],
) -> Option<(usize, Option<String>, Option<String>)> {
    let rest = |from: usize| (segments.len() > from).then(|| segments[from..].join("/"));
    // GitLab: <group/.../project>/-/tree|blob/<branch>/<folder>
    if let Some(dash) = segments.iter().position(|s| s == "-") {
        if dash >= 2
            && matches!(
                segments.get(dash + 1).map(String::as_str),
                Some("tree" | "blob")
            )
        {
            return Some((dash, segments.get(dash + 2).cloned(), rest(dash + 3)));
        }
        return None;
    }
    if segments.len() < 3 {
        return None;
    }
    match segments[2].as_str() {
        // SourceHut: ~<owner>/<name>/tree/<branch>/item/<folder>
        "tree" if host == "git.sr.ht" => {
            let folder = (segments.get(4).map(String::as_str) == Some("item"))
                .then(|| rest(5))
                .flatten();
            Some((2, segments.get(3).cloned(), folder))
        }
        // GitHub, GitHub Enterprise, Gitee: <owner>/<name>/tree|blob/<branch>/<folder>
        "tree" | "blob" => Some((2, segments.get(3).cloned(), rest(4))),
        // Gitea, Forgejo, Codeberg: <owner>/<name>/src/branch|tag|commit/<ref>/<folder>
        "src" if matches!(segments.get(3).map(String::as_str), Some("branch" | "tag")) => {
            Some((2, segments.get(4).cloned(), rest(5)))
        }
        "src" if segments.get(3).map(String::as_str) == Some("commit") => Some((2, None, rest(5))),
        // Bitbucket: <owner>/<name>/src/<branch>/<folder>
        "src" if host == "bitbucket.org" => Some((2, segments.get(3).cloned(), rest(4))),
        _ => None,
    }
}

#[cfg(test)]
#[test]
fn repo_website_links_become_clone_links_with_branch_and_folder() {
    let link = |s: &str| parse_git_link(s).map(|l| (l.repo, l.branch));
    assert_eq!(
        link("https://codeberg.org/fheiofhoehio/whipcream/src/branch/main/Whiplash-NVIDIA/"),
        Some((
            "https://codeberg.org/fheiofhoehio/whipcream#Whiplash-NVIDIA".into(),
            Some("main".into())
        ))
    );
    assert_eq!(
        link("https://codeberg.org/owner/project"),
        Some(("https://codeberg.org/owner/project".into(), None))
    );
    assert_eq!(
        link("https://codeberg.org/owner/project/src/branch/dev"),
        Some((
            "https://codeberg.org/owner/project".into(),
            Some("dev".into())
        ))
    );
    assert_eq!(
        link("https://github.com/Owner/Project/tree/dev"),
        Some(("Owner/Project".into(), Some("dev".into())))
    );
    assert_eq!(
        link("https://github.com/Owner/Project/tree/main/sub/dir"),
        Some((
            "https://github.com/Owner/Project#sub/dir".into(),
            Some("main".into())
        ))
    );
    assert_eq!(
        link("https://gitlab.com/group/sub/project/-/tree/main/game"),
        Some((
            "https://gitlab.com/group/sub/project#game".into(),
            Some("main".into())
        ))
    );
    assert_eq!(
        link("https://bitbucket.org/owner/project/src/main/"),
        Some((
            "https://bitbucket.org/owner/project".into(),
            Some("main".into())
        ))
    );
    assert_eq!(
        link("https://github.com/Owner/Project.git"),
        Some(("Owner/Project".into(), None))
    );
    assert!(link("https://codeberg.org/o/p/src/branch/main/a%20b").is_none());
    assert_eq!(
        link("https://git.sr.ht/~someone/project/tree/main/item/game"),
        Some((
            "https://git.sr.ht/~someone/project#game".into(),
            Some("main".into())
        ))
    );
    assert_eq!(
        link("https://gitee.com/owner/project/tree/master"),
        Some((
            "https://gitee.com/owner/project".into(),
            Some("master".into())
        ))
    );
    assert_eq!(
        link("https://git.example.org/owner/project.git"),
        Some(("https://git.example.org/owner/project.git".into(), None))
    );
    let p = |repo: &str| Project {
        repo: repo.into(),
        ..test_project()
    };
    let nested = p("https://codeberg.org/o/p#Whiplash-NVIDIA");
    assert_eq!(nested.clone_url(), "https://codeberg.org/o/p");
    assert_eq!(nested.subdir(), Some("Whiplash-NVIDIA"));
    assert_eq!(p("Owner/Project").subdir(), None);
}

/// `owner/name` from a GitHub link or `owner/name` itself.
fn parse_git_repo(link: &str) -> Option<String> {
    let link = link.trim();
    let normalized;
    let link = if !link.contains("://")
        && link.split('/').next()?.contains('.')
        && !link.starts_with("github.com/")
    {
        normalized = format!("https://{link}");
        &normalized
    } else {
        link
    };
    if !link.contains("://") {
        return parse_repo(link);
    }
    let mut url = url::Url::parse(link).ok()?;
    if !matches!(url.scheme(), "https" | "http" | "ssh" | "git")
        || url.host_str().is_none()
        || (url.scheme() != "ssh" && !url.username().is_empty())
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/').to_owned();
    if path.is_empty() {
        return None;
    }
    if url.host_str() == Some("github.com")
        && matches!(url.scheme(), "https" | "http")
        && url.port().is_none()
    {
        return parse_repo(url.as_str());
    }
    url.set_path(&path);
    Some(url.into())
}

#[cfg(test)]
#[test]
fn custom_git_links_preserve_non_github_paths_and_old_github_ids() {
    assert_eq!(
        parse_git_repo("https://github.com/Owner/Project.git").as_deref(),
        Some("Owner/Project")
    );
    assert_eq!(
        parse_git_repo("Owner/Project").as_deref(),
        Some("Owner/Project")
    );
    assert_eq!(
        parse_git_repo("gitlab.example.org/group/SubGroup/Project.git").as_deref(),
        Some("https://gitlab.example.org/group/SubGroup/Project.git")
    );
    assert_eq!(
        parse_git_repo("ssh://git@192.0.2.1:2222/group/project.git").as_deref(),
        Some("ssh://git@192.0.2.1:2222/group/project.git")
    );
    for invalid in [
        "file:///C:/",
        "ext::cmd/path",
        "https://user:password@git.example/repo",
        "https://git.example/",
    ] {
        assert!(parse_git_repo(invalid).is_none(), "{invalid}");
    }
}

fn parse_repo(link: &str) -> Option<String> {
    let s = link.trim().trim_end_matches('/').trim_end_matches(".git");
    let s = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
        .or_else(|| s.strip_prefix("github.com/"))
        .unwrap_or(s);
    let mut parts = s.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |p: &str| {
        p.chars().any(|c| c.is_ascii_alphanumeric())
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

/// A project id from the list: GitHub's `owner/name` as it is, or a clone link for a
/// project on another site, which the list writes as `codeberg.org/owner/name`.
fn feed_repo(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains("://") || raw.split('/').next()?.contains('.') {
        return parse_git_link(raw).map(|link| link.repo);
    }
    parse_repo(raw)?;
    Some(raw.to_owned())
}

#[cfg(test)]
#[test]
fn list_projects_on_other_sites_get_a_clone_link() {
    assert_eq!(
        feed_repo("codeberg.org/fheiofhoehio/whipcream").as_deref(),
        Some("https://codeberg.org/fheiofhoehio/whipcream")
    );
    assert_eq!(
        feed_repo("https://gitlab.com/group/project").as_deref(),
        Some("https://gitlab.com/group/project")
    );
    assert_eq!(
        feed_repo("github.com/Owner/Project").as_deref(),
        Some("Owner/Project")
    );
    assert_eq!(feed_repo("Owner/Project").as_deref(), Some("Owner/Project"));
    let p = Project {
        repo: feed_repo("codeberg.org/o/p").unwrap(),
        ..test_project()
    };
    assert_eq!(p.clone_url(), "https://codeberg.org/o/p");
    assert!(feed_repo("not a repo").is_none());
}

/// `list` with the launcher's own ports ([`brand::PINNED_PROJECTS`]) after it, each one only
/// while the list does not have its repository.
fn with_pinned(mut list: Vec<Project>) -> Vec<Project> {
    for (name, repo, branch, gpu, summary) in brand::PINNED_PROJECTS {
        if list.iter().any(|p| p.repo.eq_ignore_ascii_case(repo)) {
            continue;
        }
        list.push(Project {
            listing: Listing::default(),
            name: (*name).to_owned(),
            repo: (*repo).to_owned(),
            branch: branch.map(str::to_owned),
            gpu: gpu.iter().map(|g| (*g).to_owned()).collect(),
            fps: None,
            render: None,
            verified: false,
            summary: (*summary).to_owned(),
            custom: false,
            local_exe: None,
            archive_exe: None,
            download: None,
            highlights: Vec::new(),
            blockers: Vec::new(),
        });
    }
    list
}

#[test]
fn a_launchers_window_is_not_asked_for_its_help() {
    let dir = std::env::temp_dir().join(format!("vilauncher-plus-help-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A program that would answer if it were run: a launcher's name keeps it from running.
    let launcher = dir.join("VesperLauncher.exe");
    std::fs::write(&launcher, b"MZ").unwrap();
    assert_eq!(victory_help_uncached(&launcher, "run"), None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_launchers_own_ports_are_listed_once() {
    let list = with_pinned(Vec::new());
    assert_eq!(list.len(), brand::PINNED_PROJECTS.len());
    assert!(list.iter().all(|p| !p.custom && p.is_git()));
    let again = with_pinned(list.clone());
    assert_eq!(again.len(), list.len());
    let feed = vec![Project {
        repo: "XKINETICK/larp-amd".into(),
        custom: false,
        ..test_project()
    }];
    assert_eq!(with_pinned(feed).len(), 1);
}

/// The public projects, best first: actiVIty's ranked list with VIPortLive's takedowns laid
/// over it; without actiVIty, VIPortLive's list, else PortWatch's.
fn fetch_projects() -> Result<Vec<Project>, String> {
    let key = brand::activity_key();
    let (activity, overlay) = std::thread::scope(|scope| {
        let activity = key
            .as_deref()
            .map(|key| scope.spawn(move || fetch_activity(key)));
        let mut errors = Vec::new();
        let mut overlay = None;
        for (name, url) in brand::PROJECT_SOURCES {
            match fetch_list(name, url) {
                Ok(list) => {
                    overlay = Some(list);
                    break;
                }
                Err(e) => errors.push(e),
            }
        }
        let activity = activity.map(|handle| {
            handle.join().unwrap_or_else(|_| {
                let (name, error) = (brand::ACTIVITY_NAME, "the request stopped");
                Err(msg!("{name} could not be reached: {error}."))
            })
        });
        (activity, overlay.ok_or(errors))
    });
    match (activity, overlay) {
        (Some(Ok(builds)), overlay) => Ok(with_pinned(merge_activity(
            builds,
            overlay.unwrap_or_default(),
        ))),
        (_, Ok(list)) => Ok(with_pinned(list)),
        (activity, Err(mut errors)) => {
            if let Some(Err(e)) = activity {
                errors.insert(0, e);
            }
            // One per line, so the window can show each in the player's language.
            Err(errors.join("\n"))
        }
    }
}

/// actiVIty's active builds, in its order. The key goes in a header, never in the link, so
/// no error message can carry it.
fn fetch_activity(key: &str) -> Result<Vec<Project>, String> {
    let name = brand::ACTIVITY_NAME;
    let body: serde_json::Value = ureq::get(brand::ACTIVITY_BUILDS)
        .set("User-Agent", brand::USER_AGENT)
        .set("X-API-Key", key)
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|error| {
            let error = match error {
                ureq::Error::Status(code, _) => format!("HTTP {code}"),
                other => other.kind().to_string(),
            };
            msg!("{name} could not be reached: {error}.")
        })?
        .into_json()
        .map_err(|error| msg!("{name} sent something unreadable: {error}."))?;
    parse_activity(&body)
}

/// The builds in actiVIty's `/builds` answer: a list, or an object holding it under `builds`.
/// Retired builds and builds without a repository are left out.
fn parse_activity(body: &serde_json::Value) -> Result<Vec<Project>, String> {
    let name = brand::ACTIVITY_NAME;
    let builds = body
        .as_array()
        .or_else(|| body["builds"].as_array())
        .or_else(|| body["items"].as_array())
        .or_else(|| body["data"].as_array())
        .ok_or_else(|| msg!("{name}'s list has no projects."))?;
    let mut ranked: Vec<(u64, usize, Project)> = builds
        .iter()
        .enumerate()
        .filter_map(|(at, b)| {
            if !b["retiredAt"].is_null() {
                return None;
            }
            let repo = feed_repo(b["repo"]["url"].as_str()?)?;
            if names_the_game(&repo) || names_the_game(b["name"].as_str().unwrap_or("")) {
                return None;
            }
            let project = Project {
                name: clean_text(b["name"].as_str().unwrap_or(&repo)),
                branch: None,
                gpu: texts(&b["vendors"]),
                fps: b["benchmark"]["avgFps"].as_f64(),
                render: None,
                verified: b["verified"].as_bool() == Some(true),
                summary: clean_text(b["summary"].as_str().unwrap_or("")),
                highlights: Vec::new(),
                blockers: Vec::new(),
                listing: Listing {
                    url: b["url"]
                        .as_str()
                        .filter(|url| url.starts_with("https://"))
                        .map(str::to_owned),
                    stars: b["repo"]["stars"].as_u64(),
                    activity: Some(crate::activity_api::BuildInfo::read(b)),
                    ..Listing::default()
                },
                custom: false,
                local_exe: None,
                archive_exe: None,
                download: None,
                repo,
            };
            Some((b["rank"].as_u64().unwrap_or(u64::MAX), at, project))
        })
        .collect();
    ranked.sort_by_key(|(rank, at, _)| (*rank, *at));
    Ok(ranked.into_iter().map(|(_, _, p)| p).collect())
}

/// actiVIty's list with what VIPortLive (or PortWatch) knows laid over each build: its
/// takedown, mirror, branch, tier, picture accuracy and notes. Projects the overlay marks
/// taken down that actiVIty doesn't list are added at the end, so installed copies stay
/// listed and "Show taken-down projects" still has them.
fn merge_activity(builds: Vec<Project>, overlay: Vec<Project>) -> Vec<Project> {
    let mut overlay: std::collections::BTreeMap<String, Project> = overlay
        .into_iter()
        .map(|p| (project_key(&p.repo), p))
        .collect();
    let mut out: Vec<Project> = builds
        .into_iter()
        .map(|mut p| {
            let Some(o) = overlay.remove(&project_key(&p.repo)) else {
                return p;
            };
            p.listing.id = o.listing.id;
            p.listing.nuked = o.listing.nuked;
            p.listing.mirror = o.listing.mirror;
            p.listing.tier = o.listing.tier;
            p.listing.stars = p.listing.stars.or(o.listing.stars);
            p.listing.commits7d = o.listing.commits7d;
            p.branch = o.branch;
            p.render = o.render;
            p.fps = p.fps.or(o.fps);
            if p.gpu.is_empty() {
                p.gpu = o.gpu;
            }
            if p.summary.is_empty() {
                p.summary = o.summary;
            }
            p.highlights = o.highlights;
            p.blockers = o.blockers;
            p
        })
        .collect();
    out.extend(overlay.into_values().filter(|p| p.listing.nuked.is_some()));
    out
}

/// A list of strings from the tracker, without the game's name and blanks.
fn texts(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| x.as_str())
                .map(|s| clean_text(s.trim()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// One source's list. VIPortLive's feed has the same shape as PortWatch's tracker.
fn fetch_list(name: &str, url: &str) -> Result<Vec<Project>, String> {
    let body: serde_json::Value = ureq::get(url)
        .set("User-Agent", brand::USER_AGENT)
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|error| msg!("{name} could not be reached: {error}."))?
        .into_json()
        .map_err(|error| msg!("{name} sent something unreadable: {error}."))?;
    parse_list(name, &body)
}

/// The note on a project the list says is gone from GitHub (`stats.missing`) without saying why.
/// Settings only; the window shows its own wording.
const MISSING_NOTE: &str = "Its repository is no longer on GitHub.";

/// The projects in one source's list. A project whose repository is gone (taken down, or
/// `stats.missing`) stays in it, marked down: its installed copy still plays, and "Show
/// taken-down projects" lists it. Every taken-down entry is also `missing`, so leaving those
/// out hid installed builds and left the switch nothing to show.
fn parse_list(name: &str, body: &serde_json::Value) -> Result<Vec<Project>, String> {
    let efforts = body["efforts"]
        .as_array()
        .ok_or_else(|| msg!("{name}'s list has no projects."))?;
    // PortWatch keeps each project's scores under a field named after the game.
    let field = hidden(&[FIELD]).remove(0);
    let mut out: Vec<Project> = efforts
        .iter()
        .filter_map(|e| {
            let repo = feed_repo(e["repo"].as_str()?)?;
            if names_the_game(&repo) || names_the_game(e["name"].as_str().unwrap_or("")) {
                return None;
            }
            let missing = e["stats"]["missing"].as_bool() == Some(true);
            // A copy on another git host, while the GitHub repo is gone: installed and updated
            // from there, so the project is not marked down.
            let mirror = e["mirror"]
                .as_str()
                .and_then(feed_repo)
                .filter(|link| link.contains("://"));
            let nuked = e["nuked"]
                .as_object()
                .map(|_| clean_text(e["nuked"]["note"].as_str().unwrap_or("Taken down")))
                .or_else(|| missing.then(|| MISSING_NOTE.to_owned()))
                .filter(|_| mirror.is_none());
            if nuked.is_none() && e["stats"]["archived"].as_bool() == Some(true) {
                return None;
            }
            Some(Project {
                name: clean_text(e["name"].as_str().unwrap_or(&repo)),
                branch: e["branch"].as_str().map(str::to_string),
                gpu: e["gpu"]
                    .as_array()
                    .map(|g| {
                        g.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                fps: e[field.as_str()]["fps"].as_f64(),
                render: e[field.as_str()]["render"].as_f64(),
                verified: e["verification"].as_str() == Some("portwatch"),
                summary: clean_text(e["summary"].as_str().unwrap_or("")),
                highlights: texts(&e["highlights"]),
                blockers: texts(&e["blockers"]),
                listing: Listing {
                    id: e["id"].as_str().map(str::to_string),
                    url: None,
                    activity: None,
                    // `nuked` is an object (a note on the takedown) when the project was taken down.
                    nuked,
                    mirror,
                    tier: e["tier"].as_str().map(str::to_string),
                    stars: e["stats"]["stars"].as_u64(),
                    commits7d: e["stats"]["commits7d"].as_u64(),
                },
                custom: false,
                local_exe: None,
                archive_exe: None,
                download: None,
                repo,
            })
        })
        .collect();
    let score = |p: &Project| {
        p.render.unwrap_or(0.0) * 10.0 + p.fps.unwrap_or(0.0) + if p.verified { 5.0 } else { 0.0 }
    };
    out.sort_by(|a, b| score(b).total_cmp(&score(a)));
    Ok(out)
}

/// Runs a spawned program without a console window opening (Windows).
pub(crate) fn hide_window(c: &mut Command) {
    crate::platform::configure_background_command(c);
}

impl App {
    fn import_build_zip(&mut self, ctx: &Ctx, input: PathBuf) {
        if self.builds.running() > 0 {
            return;
        }
        let name = input
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Imported build")
            .to_owned();
        let job = self.job.clone();
        let ctx = ctx.clone();
        {
            let mut state = job.lock().unwrap();
            if state.running {
                return;
            }
            *state = Job {
                running: true,
                stage: msg_str!("Extracting build ZIP").into(),
                ..Job::default()
            };
        }
        std::thread::spawn(move || {
            let result = (|| -> Result<Project, String> {
                use ring::rand::{SecureRandom, SystemRandom};
                let mut id = [0; 16];
                SystemRandom::new()
                    .fill(&mut id)
                    .map_err(|_| msg_str!("Could not create a build ID."))?;
                let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
                let repo = format!("archive://{hex}");
                std::fs::create_dir_all(workspace().join("repos"))
                    .map_err(|error| error.to_string())?;
                let folder = repo_dir(&repo);
                // The archive's hash is the build's identity (the same ZIP is the same build).
                let archive_hash = crate::session_record::sha256_file(&input);
                // A program is ready to play. A source tree is not built yet: Install builds it,
                // as it builds a linked repo, so nothing is recorded as built here.
                let executable = match build_zip::extract(&input, &folder, &[name.as_str()])? {
                    build_zip::Extracted::Program(exe) => Some(exe),
                    build_zip::Extracted::Source => {
                        let is_victory = cargo_workspace(&folder).is_ok_and(|workspace| {
                            workspace.join("apps/victory/Cargo.toml").is_file()
                        });
                        if !is_victory {
                            let _ = std::fs::remove_dir_all(&folder);
                            return Err(msg_str!("The ZIP contains no program.").into());
                        }
                        job.lock().unwrap().log.push(
                            "Source imported. Press Install to build it (the first build takes several minutes)."
                                .into(),
                        );
                        None
                    }
                };
                if let Ok(hash) = &archive_hash {
                    let kept = std::fs::create_dir_all(target_dir(&repo))
                        .and_then(|_| std::fs::write(archive_hash_file(&repo), hash));
                    if let Err(error) = kept {
                        job.lock()
                            .unwrap()
                            .log
                            .push(format!("Could not record the archive's hash: {error}"));
                    }
                }
                if executable.is_some() {
                    let target = target_dir(&repo);
                    if let Err(error) = std::fs::create_dir_all(&target)
                        .and_then(|_| std::fs::write(built_file(&repo), "zip"))
                        .and_then(|_| build_activity::BuildActivity::record_build(&target, false))
                    {
                        job.lock()
                            .unwrap()
                            .log
                            .push(format!("Could not record the import date: {error}"));
                    }
                }
                Ok(Project {
                    name,
                    repo,
                    archive_exe: executable,
                    download: None,
                    custom: true,
                    branch: None,
                    gpu: Vec::new(),
                    fps: None,
                    render: None,
                    verified: false,
                    summary: String::new(),
                    local_exe: None,
                    highlights: Vec::new(),
                    blockers: Vec::new(),
                    listing: Default::default(),
                })
            })();
            let mut state = job.lock().unwrap();
            state.running = false;
            match result {
                Ok(project) => {
                    state.stage = msg_str!("Build imported").into();
                    state.imported_project = Some(project);
                }
                Err(error) => {
                    state.stage = msg_str!("Build import failed").into();
                    state.failed = true;
                    state.log.push(format!("ERROR: {error}"));
                    state.import_error = Some(error);
                }
            }
            ctx.request_repaint();
        });
    }

    /// The launcher's state alone: nothing is looked up, on disk or online.
    fn without_background(ctx: Ctx, saved: Saved) -> App {
        App {
            saved,
            updater: updater::Updater::default(),
            streamline: Arc::new(Mutex::new(crate::streamline::Fetch::default())),
            reshade: Arc::new(Mutex::new(crate::reshade::Work::default())),
            projects: Arc::new(Mutex::new(None)),
            job: Arc::new(Mutex::new(Job::default())),
            builds: ProjectBuilds::default(),
            next_generation: 0,
            bulk: None,
            files: Vec::new(),
            files_for: String::new(),
            pending_move: None,
            empty: false,
            unplugged: false,
            files_checked: None,
            kept_synced: false,
            finding: Arc::new(Mutex::new(None)),
            repos: Arc::new(Mutex::new(std::collections::HashMap::new())),
            last_auto_check: None,
            started: Instant::now(),
            find_error: None,
            ctx,
            installed_cache: Arc::new(Mutex::new(std::collections::HashMap::new())),
            reported_cache: Mutex::new(std::collections::HashMap::new()),
            system: Arc::new(Mutex::new(None)),
            system_languages: Vec::new(),
            taken_down: Default::default(),
            autoplay: Default::default(),
        }
    }

    /// This PC's main graphics card maker: `nvidia`, `amd`, `intel` or `other`; None before
    /// the system is read.
    pub(crate) fn gpu_vendor(&self) -> Option<&'static str> {
        self.system
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|system| system.gpus.first())
            .map(|gpu| match gpu.vendor {
                crate::system::Vendor::Nvidia => "nvidia",
                crate::system::Vendor::Amd => "amd",
                crate::system::Vendor::Intel => "intel",
                _ => "other",
            })
    }

    pub(crate) fn new(ctx: Ctx, mut saved: Saved) -> App {
        crate::controller_keys::configure(saved.controller_keys_on, &saved.controller_key_bindings);
        crate::pad_bridge::configure(saved.ps_pads_on);
        if saved.render_scale <= 0.0 {
            saved.render_scale = 0.5;
        }
        let mut app = App::without_background(ctx.clone(), saved);
        app.apply_language();
        if !app.saved.defaults_set {
            app.saved.defaults_set = true;
            app.saved.fix_8gb = true;
            app.saved.bright_shadows = true;
            app.saved.series_s = true;
            app.saved.render_scale = 0.5;
        }
        if app.saved.install_dir.trim().is_empty() && !has_projects(&default_workspace()) {
            if let Some(old) = legacy_workspace() {
                app.saved.install_dir = old.display().to_string();
            }
        }
        set_install_dir(&app.saved.install_dir);
        set_cache_dir(&app.saved.cache_dir);
        // Folders an uninstall moved aside before the launcher closed are deleted now.
        empty_trash_in_background();
        set_saves_dir(&app.saved.saves_dir);
        app.updater.check(&ctx);
        app.refresh_projects(&ctx);
        let (system, system_ctx) = (app.system.clone(), ctx.clone());
        std::thread::spawn(move || {
            let info = crate::system::detect();
            *system.lock().unwrap() = Some(info);
            system_ctx.request_repaint();
        });
        let job = app.job.clone();
        std::thread::spawn(move || {
            let _ = tools::detect();
            job.lock().unwrap().stage = String::new();
            ctx.request_repaint();
        });
        app
    }

    fn refresh_projects(&mut self, ctx: &Ctx) {
        *self.projects.lock().unwrap() = None;
        self.kept_synced = false;
        let (slot, ctx) = (self.projects.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = fetch_projects();
            *slot.lock().unwrap() = Some(r);
            ctx.request_repaint();
        });
    }

    fn check_files(&mut self) {
        // Looked at again every few seconds, so a drive pulled out while the launcher is open shows up.
        let fresh = self
            .files_checked
            .is_some_and(|at| at.elapsed() < FILES_RECHECK);
        let same = self.files_for == self.saved.game_dir && !self.files.is_empty();
        if same && fresh {
            return;
        }
        // Walking the folder tree only when the folder changed or Play asked; the drive-letter lookup is cheap.
        let walk = !same || self.files_checked.is_none();
        self.files_checked = Some(Instant::now());
        let chosen = !self.saved.game_dir.trim().is_empty();
        let mut dir = normalize_dir(&self.saved.game_dir);
        // The exe in a folder under the one given: that folder is the game's.
        // Or the same folder on another drive, when the drive letter changed.
        if chosen && !dir.join(EXE_NAME).is_file() {
            let below = if walk { find_game_in(&dir, 2) } else { None };
            if let Some(found) = below.or_else(|| find_moved_game(&dir)) {
                dir = found;
            }
        }
        let text = dir.display().to_string();
        if chosen && text != self.saved.game_dir {
            self.saved.game_dir = text;
        }
        self.unplugged = chosen && !drive_connected(&dir);
        self.empty = chosen
            && !self.unplugged
            && std::fs::read_dir(&dir)
                .map(|mut d| d.next().is_none())
                .unwrap_or(true);
        self.files = REQUIRED
            .iter()
            .map(|f| (*f, chosen && !self.unplugged && dir.join(f).is_file()))
            .collect();
        self.files_for = self.saved.game_dir.clone();
    }

    fn files_ok(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.1)
    }

    fn all_projects(&self) -> Vec<Project> {
        let guard = self.projects.lock().unwrap();
        let list: &[Project] = match &*guard {
            Some(Ok(list)) => list,
            _ => &[],
        };
        let mut v: Vec<Project> = self.saved.custom.clone();
        v.extend(list.iter().cloned());
        v.extend(self.kept_missing(list));
        mark_taken_down(&mut v, &self.taken_down);
        self.use_found_programs(&mut v);
        // A branch the player chose replaces the feed's, for install, update and the version check.
        for p in v.iter_mut().filter(|p| p.is_git()) {
            if let Some(chosen) = self.chosen_branch(&p.repo) {
                p.branch = Some(chosen.to_owned());
            }
        }
        v
    }

    /// Takes the installs the list has now into `saved.kept`, as the list has them.
    fn sync_kept(&mut self, list: &[Project]) {
        self.saved.kept = keep_installed(&self.saved.kept, list, project_installed);
    }

    /// Kept installs the list does not carry (dropped, or taken down and left out).
    /// A program found on this PC (Add a build › On this PC) plays where it is, unless the
    /// launcher installed the project itself since. For the actions and the window's list alike.
    fn use_found_programs(&self, projects: &mut [Project]) {
        let mut data = std::collections::BTreeMap::new();
        for p in projects.iter_mut().filter(|p| p.is_git()) {
            let key = project_key(&p.repo);
            if let Some(exe) = self.saved.found_programs.get(&key) {
                if !repo_dir(&p.repo).exists() {
                    p.local_exe = Some(exe.clone());
                    if let Some(dir) = Path::new(exe).parent() {
                        data.insert(key, dir.join("data"));
                    }
                }
            }
        }
        *FOUND_DATA.lock().unwrap() = data;
    }

    fn kept_missing(&self, list: &[Project]) -> Vec<Project> {
        self.saved
            .kept
            .iter()
            .filter(|k| {
                !list
                    .iter()
                    .any(|p| project_key(&p.repo) == project_key(&k.repo))
            })
            .cloned()
            .collect()
    }

    /// The branch the player chose for `repo`, if any.
    fn chosen_branch(&self, repo: &str) -> Option<&str> {
        self.saved
            .branches
            .iter()
            .find(|(saved, _)| project_key(saved) == project_key(repo))
            .map(|(_, branch)| branch.as_str())
    }

    /// Looks again at `p`'s install and the newest version online.
    fn check_repo(&self, ctx: &Ctx, p: &Project) {
        {
            let mut m = self.repos.lock().unwrap();
            let e = m.entry(p.repo.clone()).or_default();
            if e.checking {
                return;
            }
            e.checking = true;
        }
        let (repos, ctx, p) = (self.repos.clone(), ctx.clone(), p.clone());
        std::thread::spawn(move || {
            let st = repo_state(&p);
            repos.lock().unwrap().insert(p.repo.clone(), st);
            ctx.request_repaint();
        });
    }

    fn state_of(&self, repo: &str) -> Option<RepoState> {
        self.repos.lock().unwrap().get(repo).cloned()
    }

    /// Resolve endpoints here, never trust a webview-supplied base or head.
    pub(crate) fn update_notes_key(&self, repo: &str) -> Option<crate::update_notes::Key> {
        let p = self.all_projects().into_iter().find(|p| p.repo == repo)?;
        // A release install's versions are tags, not commits to compare; so are a found build's.
        if p.local_exe.is_some()
            || release::read(&target_dir(repo)).is_some_and(|r| r.kind != release::Kind::Repo)
        {
            return None;
        }
        let head = self.update_for(&p)?;
        let base = std::fs::read_to_string(built_file(repo))
            .ok()?
            .trim()
            .to_owned();
        Some((p.repo, p.branch, base, head))
    }

    /// A newer version online than the one installed, and not put off.
    fn update_for(&self, p: &Project) -> Option<String> {
        if let Some(exe) = self.found_program_of(p) {
            return self.found_update_for(p, exe);
        }
        if !p.is_git() {
            return None;
        }
        // Not while this project is being installed or updated.
        if self
            .builds
            .get(&p.repo)
            .is_some_and(|job| job.lock().unwrap().running)
        {
            return None;
        }
        {
            let j = self.job.lock().unwrap();
            if j.running && j.repo.as_deref() == Some(p.repo.as_str()) {
                return None;
            }
        }
        let remote = self.state_of(&p.repo)?.remote?;
        // What is installed now, from disk: a check that started before the
        // last update finished must not bring the old version back.
        if !project_installed(&p.repo) {
            return None;
        }
        let built = std::fs::read_to_string(built_file(&p.repo))
            .ok()
            .map(|s| s.trim().to_string());
        let newer = built.as_deref() != Some(remote.as_str());
        let later = self
            .saved
            .later
            .iter()
            .any(|(r, c)| r == &p.repo && c == &remote);
        (newer && !later).then_some(remote)
    }

    /// The program of `p` when it plays from a build found on this PC (found_programs).
    pub(crate) fn found_program_of<'a>(&self, p: &'a Project) -> Option<&'a str> {
        let exe = p.local_exe.as_deref()?;
        (self
            .saved
            .found_programs
            .get(&project_key(&p.repo))
            .map(String::as_str)
            == Some(exe))
        .then_some(exe)
    }

    /// A newer release than the found build's version (found_update.rs), and not put off.
    fn found_update_for(&self, p: &Project, exe: &str) -> Option<String> {
        if self.job.lock().unwrap().running
            && self.job.lock().unwrap().repo.as_deref() == Some(p.repo.as_str())
        {
            return None;
        }
        if !Path::new(exe).is_file() {
            return None;
        }
        let state = self.state_of(&p.repo)?;
        let (built, remote) = (state.built?, state.remote?);
        let later = self
            .saved
            .later
            .iter()
            .any(|(r, c)| r == &p.repo && c == &remote);
        (crate::found_update::is_newer(&remote, &built) && !later).then_some(remote)
    }

    /// Development only: whether the current job runs, and its stage.
    pub(crate) fn job_running(&self) -> (bool, String) {
        let job = self.job.lock().unwrap();
        (job.running || self.builds.running() > 0, job.stage.clone())
    }

    /// The command line (cli.rs): `repo`'s job, if it has one: whether it runs, its stage (in
    /// English) and whether it failed.
    pub(crate) fn project_job_state(&self, repo: &str) -> Option<(bool, String, bool)> {
        let job = self.project_job(repo)?.lock().unwrap();
        Some((job.running, job.stage.clone(), job.failed))
    }

    /// The command line (cli.rs): the last test harness run's verdict and its file.
    pub(crate) fn harness_verdict(&self) -> Option<(crate::harness::Verdict, Option<PathBuf>)> {
        self.job.lock().unwrap().harness_verdict.clone()
    }

    fn project_job(&self, repo: &str) -> Option<&Arc<Mutex<Job>>> {
        if let Some(build) = self.builds.get(repo) {
            return Some(build);
        }
        (self.job.lock().unwrap().repo.as_deref() == Some(repo)).then_some(&self.job)
    }

    /// Development only: whether the project list has arrived.
    pub(crate) fn list_ready(&self) -> bool {
        self.projects
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|list| list.is_ok())
    }

    fn start(&mut self, ctx: &Ctx, p: Project, kind: Kind) {
        if self.job.lock().unwrap().running {
            return;
        }
        self.next_generation += 1;
        let job = if kind == Kind::Install {
            let Some(job) = self.builds.start(&p.repo, self.next_generation) else {
                return;
            };
            job
        } else {
            if self.builds.running() > 0 {
                return;
            }
            self.builds.0.remove(&ProjectBuilds::key(&p.repo));
            self.job.clone()
        };
        let found_exe = self.found_program_of(&p).map(PathBuf::from);
        let updating = kind == Kind::Install && (project_installed(&p.repo) || found_exe.is_some());
        let skip_save_io = (updating || kind == Kind::Rollback) && !self.saved.save_protection;
        {
            let mut j = job.lock().unwrap();
            let last: Vec<String> =
                if j.log.is_empty() || j.repo.as_deref() != Some(p.repo.as_str()) {
                    if skip_save_io {
                        Vec::new()
                    } else {
                        // After a restart, the last run's output is read from where the crash saved it.
                        std::fs::read_to_string(project_state(&p.repo).join("last-run.txt"))
                            .map(|text| text.lines().map(str::to_owned).collect())
                            .unwrap_or_default()
                    }
                } else {
                    j.log.iter().rev().take(800).rev().cloned().collect()
                };
            *j = Job {
                running: true,
                generation: self.next_generation,
                stage: msg_str!("Starting").into(),
                repo: Some(p.repo.clone()),
                play_stats: matches!(kind, Kind::Play(_)).then(|| self.saved.play_stats.clone()),
                dev_run: matches!(kind, Kind::DevRun | Kind::Harness(_)),
                last_log: last,
                ..Default::default()
            };
        }
        let settings = self.saved.project_launch.get(&project_key(&p.repo));
        let (args, extra) = self.saved.launch_overrides(&p.repo);
        let graphics = self.saved.graphics_for(&p.repo);
        let gpu_vendor = self.gpu_vendor();
        let mut launch = Launch {
            save_protection: self.saved.save_protection,
            game_dir: PathBuf::from(&self.saved.game_dir),
            series_s: graphics.series_s,
            scale: graphics.render_scale,
            output: graphics.output,
            extra,
            use_script_defaults: settings.is_some_and(|settings| {
                settings.switches.is_some() && settings.script_options.is_some()
            }),
            foxhound_preset: settings.is_some_and(|settings| {
                settings.confirmed_repo_script.as_deref() == Some("play-foxhound")
            }),
            script_switches: self.saved.script_switches(&p.repo),
            keep_game_settings: self
                .saved
                .project_launch
                .get(&project_key(&p.repo))
                .is_some_and(|launch| launch.keep_game_settings),
            fullscreen: graphics.fullscreen,
            warm_first: self.saved.warm_before_play,
            pipelines: self.saved.warm_pipelines,
            ingame_bar: self.saved.ingame_bar,
            quit_hotkey: self.saved.quit_hotkey,
            vicemods_preset: matches!(kind, Kind::Play(_))
                .then(|| self.vicemods_play_preset(&p))
                .flatten(),
            args,
            program_args: settings
                .and_then(|settings| settings.args.as_deref())
                .map(split_args)
                .unwrap_or_default(),
            graphics,
            gpu_vendor,
            hardware: self.hardware(),
            vram_gb: self.saved.spec_vram_gb.or_else(|| {
                self.system
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|system| crate::system::main_gpu(&system.gpus))
                    .and_then(|gpu| gpu.vram_gb)
            }),
            fsr_dll: self.saved.fsr_dll.as_ref().map(PathBuf::from),
            metalfx: {
                crate::runner::apply(&self.saved.mac_runner);
                crate::runner::metalfx_dir()
            },
            log_history: self.saved.developer() && self.saved.keep_log_history,
            verbose: self.saved.developer() && self.saved.verbose_builds,
            diagnostics: self.saved.developer() && self.saved.diagnostics_builds,
            found_exe,
        };
        let (ctx, repos) = (ctx.clone(), self.repos.clone());
        let installed_cache = self.installed_cache.clone();
        let system = self.system.lock().unwrap().clone();
        let preset = settings
            .and_then(|settings| settings.selected_preset.as_deref())
            .map(|name| recorded_preset(&self.saved.launch_presets, name));
        // What the saved log must not hold: the folders the player chose, and a local program's.
        let mut chosen = self.saved.chosen_dirs();
        chosen.extend(
            p.local_exe
                .as_deref()
                .and_then(|exe| Path::new(exe).parent())
                .map(|dir| dir.to_string_lossy().into_owned()),
        );
        std::thread::spawn(move || {
            // An update, a rollback or a removal replaces the build's folder, where Vice Mods VI's
            // larp loader keeps its saves: they go to the save backups first.
            if (kind == Kind::Install && updating)
                || matches!(kind, Kind::Uninstall | Kind::Rollback)
            {
                keep_modded_saves(&job, &p);
            }
            let r = match &kind {
                Kind::Install => install(&job, &ctx, &p, updating, &mut launch)
                    .inspect(|()| follow_reshade(&job, &p))
                    .inspect(|()| restore_launcher_profile(&p)),
                Kind::Play(choice) => {
                    let r = play(&job, &ctx, &p, &mut launch, choice);
                    finish_session(&job, &p, &launch, system.as_ref(), preset.as_deref());
                    r
                }
                Kind::Uninstall => uninstall(&job, &ctx, &p),
                Kind::Warm => warm(&job, &ctx, &p, &launch),
                Kind::Fix => fix_known_problems(&job, &ctx, &p, &mut launch),
                Kind::ClearCache => clear_shader_cache_job(&job, &ctx, &p, &mut launch),
                Kind::Rollback => rollback(&job, &ctx, &p, launch.save_protection)
                    .inspect(|()| follow_reshade(&job, &p))
                    .inspect(|()| restore_launcher_profile(&p)),
                // No finish_session: a developer run is not a played session.
                Kind::DevRun => play(&job, &ctx, &p, &mut launch, &saves::LaunchSave::Continue),
                Kind::Harness(scenario) => harness_run(&job, &ctx, &p, &mut launch, scenario),
                Kind::OwnLauncher => open_own_launcher(&job, &ctx, &p),
                Kind::ShaderHeap => shader_heap_job(&job, &ctx, &p, &launch),
            };
            // The kinds that start the game (record_play_spawn): Discord is told it ended.
            if matches!(kind, Kind::Play(_) | Kind::DevRun | Kind::Harness(_)) {
                crate::discord::stopped_playing();
            }
            {
                let mut j = job.lock().unwrap();
                j.pid = None;
                j.stoppable = false;
                match r {
                    _ if j.stopped => j.stage = msg_str!("Stopped").into(),
                    Ok(()) => {
                        if kind == Kind::Uninstall && p.archive_exe.is_some() {
                            j.removed_archive = Some(p.repo.clone());
                        }
                        j.stage = match kind {
                            Kind::Install if updating => msg_str!("Updated: ready to play").into(),
                            Kind::Install => msg_str!("Installed: ready to play").into(),
                            Kind::Play(_) => {
                                if p.runs_standalone() {
                                    msg_str!("Program closed").into()
                                } else {
                                    msg_str!("Game closed").into()
                                }
                            }
                            Kind::Uninstall => msg_str!("Uninstalled").into(),
                            Kind::Warm => msg_str!("Shaders warmed up: ready to play").into(),
                            Kind::Fix => {
                                msg_str!("Checked: everything a known fix covers is in place")
                                    .into()
                            }
                            Kind::Rollback => {
                                msg_str!("Restored the previous build: ready to play").into()
                            }
                            Kind::ClearCache => msg_str!("Shader cache cleared").into(),
                            Kind::DevRun => msg_str!("Developer run ended").into(),
                            Kind::Harness(_) => msg_str!("Test harness: passed").into(),
                            Kind::OwnLauncher => {
                                msg_str!("The project's own launcher is open").into()
                            }
                            Kind::ShaderHeap => msg_str!("NVIDIA shader heap set").into(),
                        }
                    }
                    Err(e) => {
                        j.failed = true;
                        j.stage = match kind {
                            Kind::Install if updating => msg_str!(
                                "Update failed: the old version is still installed (see the log)"
                            )
                            .into(),
                            Kind::Install => msg_str!("Install failed (see the log)").into(),
                            Kind::Warm => msg_str!("Warm-up failed (see the log)").into(),
                            Kind::Fix => msg_str!("Fix and verify failed (see the log)").into(),
                            Kind::Rollback => msg_str!("Restore failed (see the log)").into(),
                            Kind::DevRun => msg_str!("Developer run failed (see the log)").into(),
                            Kind::Harness(_) => {
                                msg_str!("Test harness: did not pass (see the verdict)").into()
                            }
                            Kind::ClearCache => {
                                msg_str!("Clearing the shader cache failed (see the log)").into()
                            }
                            Kind::OwnLauncher => msg_str!(
                                "The project's own launcher could not be opened (see the log)"
                            )
                            .into(),
                            Kind::ShaderHeap => {
                                msg_str!("Setting the NVIDIA shader heap failed (see the log)")
                                    .into()
                            }
                            _ => msg_str!("Failed").into(),
                        };
                        j.log.push(format!("ERROR: {e}"));
                    }
                }
            }
            // The output stays on disk for `log <repo>` after the window closes (logs\<slug>.log).
            let final_stage = job.lock().unwrap().stage.clone();
            // The game folder the job used, which a fixer may have moved from the saved one.
            chosen.push(launch.game_dir.to_string_lossy().into_owned());
            let private = crate::report::private_text(&workspace(), chosen);
            // The verdict's file goes in the log too.
            if matches!(kind, Kind::Harness(_)) {
                write_harness_verdict(&job, &p, &private);
            }
            let output = job.lock().unwrap().log.clone();
            job_log::write(
                &workspace(),
                &slug(&p.repo),
                &final_stage,
                &output,
                &private,
                matches!(kind, Kind::Play(_)),
                launch.log_history,
            );
            if matches!(
                kind,
                Kind::Install | Kind::Uninstall | Kind::Rollback | Kind::OwnLauncher
            ) {
                let st = repo_state(&p);
                repos.lock().unwrap().insert(p.repo.clone(), st);
                // The window's short-lived answer from disk is stale now: an uninstall can finish
                // within the two seconds it is kept.
                installed_cache.lock().unwrap().remove(&p.repo);
            } else if matches!(kind, Kind::Play(_)) && p.local_exe.is_none() {
                if let Some(state) = repos.lock().unwrap().get_mut(&p.repo) {
                    state.activity = build_activity::BuildActivity::read(&target_dir(&p.repo));
                }
            }
            job.lock().unwrap().running = false;
            ctx.request_repaint();
        });
    }
}

fn stage(job: &Arc<Mutex<Job>>, ctx: &Ctx, s: &str) {
    let mut j = job.lock().unwrap();
    j.stage = s.to_string();
    j.progress.reset();
    j.log.push(format!("== {s}"));
    ctx.request_repaint();
}

/// Removes the lock files an ended git left in the project folder `dir` (#362, #372: an update
/// stopped part way left `shallow.lock`, and every later fetch refused with exit code 128).
fn clear_stale_git_locks(job: &Arc<Mutex<Job>>, dir: &Path) {
    let removed = crate::git_locks::clear_stale(dir);
    if !removed.is_empty() {
        job.lock().unwrap().log.push(format!(
            "Removed lock files a stopped git run left in the project folder: {}.",
            removed.join(", ")
        ));
    }
}

/// Checks out only `folder` (and the files at the repo's root) for a project that is one
/// folder of a bigger repo, so the build finds that folder's workspace one level down.
fn sparse_checkout(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    dir: &std::path::Path,
    folder: &str,
) -> Result<(), String> {
    run(
        job,
        ctx,
        tools::git()
            .args(["sparse-checkout", "set", "--"])
            .arg(folder)
            .current_dir(dir),
    )
}

/// Fetches a project's git submodules (when it has a `.gitmodules`), shallowly, so the
/// build finds their sources. A plain clone or fetch leaves them empty.
fn init_submodules(job: &Arc<Mutex<Job>>, ctx: &Ctx, dir: &std::path::Path) -> Result<(), String> {
    if !dir.join(".gitmodules").is_file() {
        return Ok(());
    }
    stage(job, ctx, "Downloading the project's submodules");
    run_download(
        job,
        ctx,
        || {
            let mut c = tools::git();
            c.args([
                "submodule",
                "update",
                "--init",
                "--recursive",
                "--progress",
                "--depth",
                "1",
            ])
            .current_dir(dir);
            c
        },
        || {},
    )
}

/// Protect the active managed save before an update or rollback.
fn backup_before_port_change(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    operation: &str,
) -> Result<(), String> {
    if p.runs_standalone() {
        job.lock()
            .unwrap()
            .log
            .push("Standalone program: save location unknown; back up its saves manually.".into());
        return Ok(());
    }
    let data = project_data(&p.repo);
    if shared_saves().is_some() && !data.is_dir() {
        return Err(msg!(
            "Save backup failed: the shared saves folder is unavailable."
        ));
    }
    job.lock()
        .unwrap()
        .log
        .push("Checking active save before changing the build.".into());
    ctx.request_repaint();
    let line = match saves::before_change(&workspace(), &data, operation) {
        Ok(Some(path)) => format!("Verified save checkpoint: {}", path.display()),
        Ok(None) => "No active save files to back up.".into(),
        Err(error) => {
            return Err(msg!(
                "Stopped before changing build: save backup failed: {error}"
            ))
        }
    };
    job.lock().unwrap().log.push(line);
    ctx.request_repaint();
    Ok(())
}

/// Downloads `p` (or its newest version) and builds it, once; it stays
/// installed until the player updates it.
fn install(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    l: &mut Launch,
) -> Result<(), String> {
    // A version picked in the Changes tab is for this install only (versions.rs).
    let _picked = crate::versions::hold(&p.repo);
    // A build found on this PC is updated where it is, from its release.
    if let Some(exe) = l.found_exe.clone() {
        return update_found(job, ctx, p, &exe, l);
    }
    if updating && l.save_protection {
        backup_before_port_change(job, ctx, p, "update")?;
    }
    let ws = workspace();
    std::fs::create_dir_all(ws.join("repos")).map_err(|e| {
        // The install folder's drive is gone (an external one unplugged or dropping out).
        if !drive_connected(&ws) || drive_dropped(&[e.to_string()]) {
            msg_str!("The drive with the install folder is not connected or not responding. Plug it back in (an external drive works best plugged straight into the PC), or choose an install folder on another drive in Settings › Storage. Then press Install again.").to_owned()
        } else {
            format!("cannot make {}: {e}", ws.display())
        }
    })?;
    // A download link: its file is downloaded and installed; a ZIP of source goes on to the
    // build below, with the link's version as what was built.
    let downloaded = if is_download(p) {
        match install_from_download(job, ctx, p, updating, l)? {
            None => return Ok(()),
            Some(tag) => Some(tag),
        }
    } else {
        None
    };
    // A project installed from its release is updated from its release: its source, which the
    // launcher cannot build, is not downloaded again.
    if let Some(record) = release::read(&target_dir(&p.repo))
        .filter(|r| r.kind != release::Kind::Repo && downloaded.is_none())
    {
        let found = release_for(job, p, l)?.ok_or_else(|| {
            format!(
                "This project was installed from its release {}, and its latest release has no download for this PC now.",
                record.tag
            )
        })?;
        return install_from_release(job, ctx, p, updating, found);
    }
    // Where the build being replaced runs from, read before the download changes anything.
    let replaced = updating.then(|| installed_exe(&p.repo));
    let dir = repo_dir(&p.repo);
    let url = p.clone_url();
    if downloaded.is_some() {
        // The download's source was put in its folder above.
    } else if p.is_source_archive() {
        // The source tree is already in its folder (imported from a ZIP): nothing to download.
        if !dir.is_dir() {
            return Err("the imported source folder is missing; import the ZIP again".into());
        }
    } else if dir.join(".git").is_dir() {
        stage(job, ctx, msg_str!("Downloading the new version"));
        clear_stale_git_locks(job, &dir);
        let refspec = crate::versions::refspec(&p.repo)
            .unwrap_or_else(|| p.branch.clone().unwrap_or_else(|| "HEAD".into()));
        // A mirrored project is fetched from its mirror: `origin` is still the GitHub repo
        // it was cloned from. The remote is left as it is, for when GitHub has it again.
        let from = p.listing.mirror.clone().unwrap_or_else(|| "origin".into());
        run_download(
            job,
            ctx,
            || {
                let mut c = tools::git();
                c.args(["fetch", "--progress", "--depth", "1", &from, &refspec])
                    .current_dir(&dir);
                c
            },
            || {},
        )?;
        if let Some(folder) = p.subdir() {
            sparse_checkout(job, ctx, &dir, folder)?;
        }
        // Uncommitted edits in the folder are saved as a patch before the reset discards them.
        let patches_dir = ws.join("patches");
        match patches::save(&dir, &patches_dir, &slug(&p.repo)) {
            Ok(None) => {}
            Ok(Some(saved)) => {
                let mut j = job.lock().unwrap();
                j.log.push(format!(
                    "Your uncommitted changes were saved to {} before the update.",
                    saved.path.display()
                ));
                for (path, why) in &saved.skipped {
                    j.log.push(format!(
                        "Could not read {path}, so its changes are not in the patch ({why}). Antivirus or another program may be holding it."
                    ));
                }
                drop(j);
                if let Err(error) = patches::rotate(&patches_dir, &slug(&p.repo), patches::KEEP) {
                    job.lock()
                        .unwrap()
                        .log
                        .push(format!("Could not remove old patch files: {error}"));
                }
            }
            Err(error) => {
                return Err(format!(
                    "The update stopped before the project folder was changed, because your uncommitted changes could not be saved to {}: {error}",
                    patches_dir.display()
                ));
            }
        }
        run(
            job,
            ctx,
            tools::git()
                .args(["reset", "--hard", "FETCH_HEAD"])
                .current_dir(&dir),
        )?;
        init_submodules(job, ctx, &dir)?;
    } else {
        stage(job, ctx, msg_str!("Downloading the project"));
        let existed = dir.exists();
        run_download(
            job,
            ctx,
            || {
                let mut c = tools::git();
                c.args(["clone", "--progress", "--depth", "1"]);
                if p.subdir().is_some() {
                    c.arg("--sparse");
                }
                if let Some(b) = &p.branch {
                    c.args(["--branch", b]);
                }
                c.arg("--").arg(&url).arg(&dir);
                c
            },
            // A failed clone can leave its half-made folder, which the next clone refuses.
            || {
                if !existed {
                    let _ = std::fs::remove_dir_all(&dir);
                }
            },
        )?;
        if let Some(folder) = p.subdir() {
            sparse_checkout(job, ctx, &dir, folder)?;
        }
        init_submodules(job, ctx, &dir)?;
    }
    // A repo with one folder per card maker: keep only the folder for this PC's card. The
    // checkout remembers it, so updates and the build find that one workspace.
    if p.subdir().is_none() && dir.join(".git").is_dir() {
        if let Some(folder) = pick_flavour(&dir, l.gpu_vendor)? {
            job.lock().unwrap().log.push(format!(
                "This repo has a version for each graphics card maker; building {folder} for this PC's card."
            ));
            sparse_checkout(job, ctx, &dir, &folder)?;
        }
    }
    // Source the launcher cannot build (no Rust, or a Tauri app missing what `tauri build`
    // makes): its release is installed instead when it has a download for this PC.
    let unbuildable = if p.is_source_archive() || downloaded.is_some() {
        None
    } else {
        release::unbuildable(&dir)
    };
    if let Some(why) = &unbuildable {
        job.lock()
            .unwrap()
            .log
            .push(format!("The launcher cannot build this project: {why}."));
        let lookup_failed = match release_for(job, p, l) {
            Ok(Some(found)) => return install_from_release(job, ctx, p, updating, found),
            Ok(None) => None,
            Err(error) => {
                job.lock()
                    .unwrap()
                    .log
                    .push(format!("Could not look at its release: {error}"));
                Some(error)
            }
        };
        // GitHub took the project down (#369): that one fact is what the player needs, not
        // why its files cannot be built.
        let taken_down = lookup_failed
            .as_deref()
            .is_some_and(|error| error == release::TAKEN_DOWN);
        let taken_down_error = || {
            String::from(if updating {
                release::TAKEN_DOWN
            } else {
                release::TAKEN_DOWN_INSTALL
            })
        };
        match cargo_workspace(&dir) {
            Err(error) => {
                // Last, a ready-made program in the repo's own files (RAZDA4A-XEN ships its exe).
                if let Some(program) = repo_program(p, &dir) {
                    return install_repo_program(job, ctx, p, updating, &dir, &program);
                }
                if taken_down {
                    return Err(taken_down_error());
                }
                return Err(format!(
                    "{error} Its GitHub release has no download for this PC either, and its files have no program for this PC."
                ));
            }
            // A Tauri app missing what only its release has: building it can only fail with
            // Tauri's "resource path doesn't exist" (#262, #286, #291). Say why instead.
            Ok(_) if why.contains("Tauri app") => {
                if taken_down {
                    return Err(taken_down_error());
                }
                return Err(match lookup_failed {
                    Some(error) => format!(
                        "The launcher cannot build this project ({why}), and its GitHub release could not be read: {error}. Press Install again in a few minutes."
                    ),
                    None => format!(
                        "The launcher cannot build this project ({why}), and its GitHub release has no download for this PC."
                    ),
                });
            }
            Ok(_) => {}
        }
    }
    stage(
        job,
        ctx,
        msg_str!("Building (the first time takes several minutes)"),
    );
    let target = target_dir(&p.repo);
    // An update keeps the build it replaces, so a failed build can be put back (previous.rs).
    let previous = previous_dir(&p.repo);
    let kept = match &replaced {
        Some(old) => previous::keep_for_update(old, &built_file(&p.repo), &previous)?,
        None => false,
    };
    let mut built = build_project(job, ctx, p, &dir, &target, l.verbose, l.diagnostics);
    // Windows refused Cargo's download folder (#246): once more with the launcher's own.
    if built.is_err()
        && tools::cargo_home_override().is_none()
        && cargo_folder_refused(&job.lock().unwrap().log)
    {
        use_own_cargo_home(job);
        stage(
            job,
            ctx,
            msg_str!("Building again with the launcher's own Cargo folder"),
        );
        built = build_project(job, ctx, p, &dir, &target, l.verbose, l.diagnostics);
    }
    if let Err(error) = built {
        let mut old_back = false;
        if replaced.is_some() {
            match previous::restore_failed(&previous) {
                Ok(()) => old_back = kept,
                Err(restore) => job
                    .lock()
                    .unwrap()
                    .log
                    .push(format!("Could not put the old version back: {restore}")),
            }
        }
        let next = failed_build(
            &error,
            old_back,
            unbuildable.is_some(),
            &job.lock().unwrap().log,
        );
        match next {
            FailedBuild::KeepOld => return Err(UPDATE_CODE_BROKEN.to_owned()),
            FailedBuild::Stop => return Err(error),
            FailedBuild::TryRelease(why) => {
                // The build's own explanation first, so a cause on this PC is still seen.
                let mut job = job.lock().unwrap();
                job.log.push(format!("The build failed: {error}"));
                job.log.push(why.to_owned());
            }
        }
        match release_for(job, p, l) {
            Ok(Some(found)) => return install_from_release(job, ctx, p, updating, found),
            Ok(None) => {}
            Err(lookup) => job
                .lock()
                .unwrap()
                .log
                .push(format!("Could not look at its release: {lookup}")),
        }
        return Err(error);
    }
    place_build_outputs(job, p);
    // A build of a runtime without its compiled replacement shaders (a source without them)
    // takes them from its author's ready-made package now; Play tries again if this fails.
    if let Some((profile, exe)) = project_exe(p)
        .ok()
        .and_then(|exe| crate::launch_profile::for_program(&exe).map(|profile| (profile, exe)))
    {
        if let Err(error) = ensure_replacements(job, ctx, p, profile, &exe) {
            job.lock().unwrap().log.push(error.reason().to_owned());
        }
    }
    // The runtime loads Microsoft's D3D12 Agility files from D3D12\ next to its exe. Put them
    // there now and check them, so the new build is playable as soon as it finishes.
    // Other Rust programs need none of that.
    let runtime = project_exe(p)
        .ok()
        .filter(|exe| !p.runs_standalone() || diagnose::exe_names_agility(exe));
    if let Some(exe) = runtime {
        let data = project_data(&p.repo);
        let cache = run_cache(&p.repo, &l.game_dir);
        let check = diagnose::Check {
            exe: &exe,
            game_dir: &l.game_dir,
            repo_dir: &repo_dir(&p.repo),
            data: &data,
            cache: &cache,
            last_log: &[],
            switches: &check_switches(l, starts_native(&exe, l)),
            installed: true,
            game_ok: game_files_ok(&l.game_dir),
            unplugged: !drive_connected(&l.game_dir),
            slow: false,
            free_bytes: None,
            gpu: l.gpu_vendor,
            hardware: Some(&l.hardware),
            // No game output is read here.
            commit_fix: diagnose::CommitFix::default(),
        };
        for finding in diagnose::preflight_with_permissions(&check, !updating || l.save_protection)
        {
            if finding.heavy {
                continue;
            }
            match apply_finding(job, ctx, p, l, &exe, &finding) {
                Ok(Some(done)) => job
                    .lock()
                    .unwrap()
                    .log
                    .push(format!("Fixed after building: {done}")),
                Ok(None) => {}
                Err(error) => job.lock().unwrap().log.push(format!(
                    "Could not fix it after building: {error}. Play tries again before starting."
                )),
            }
            ctx.request_repaint();
        }
    }
    // The commit built; a source tree has none, so it is marked as built from its ZIP.
    let stamp = if p.is_source_archive() {
        Some("source".to_owned())
    } else if let Some(tag) = &downloaded {
        Some(tag.clone())
    } else {
        let mut c = tools::git();
        c.args(["rev-parse", "HEAD"]).current_dir(&dir);
        hide_window(&mut c);
        c.output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    if let Some(stamp) = stamp {
        let record = std::fs::write(built_file(&p.repo), stamp)
            .and_then(|_| build_activity::BuildActivity::record_build(&target, updating));
        if let Err(error) = record {
            job.lock()
                .unwrap()
                .log
                .push(format!("Could not record the update: {error}"));
        }
    }
    Ok(())
}

fn build_project(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    dir: &Path,
    target: &Path,
    verbose: bool,
    diagnostics: bool,
) -> Result<(), String> {
    let workspace = cargo_workspace(dir)?;
    let _slot = build_slot(job, ctx);
    let toolchain = prepare_rust(job, ctx, &workspace)?;
    let metadata = rust_project::metadata(&workspace)?;
    // A listed project is built by name only when its workspace has the `victory` program
    // (under any name); otherwise the whole workspace is built and its program found from
    // Cargo's output.
    let victory = rust_project::victory_program(&metadata)
        .filter(|_| !p.custom || rust_project::is_victory(&workspace, &metadata));
    // VIctory games are Windows-only (their code calls Windows' own libraries), and so is a
    // workspace whose own packages say so (a VIctory layer crate, or a Windows library on every
    // target) whatever its program is called (AnyXboxX, #439). On Linux the program is built
    // for Windows with MinGW and played through Proton (#401); on macOS the build would end in
    // dozens of compile errors (#255, #263), so it is not started.
    let windows_only = victory.is_some() || rust_project::windows_only(&metadata);
    let cross = rust_project::cross_target(std::env::consts::OS, windows_only);
    if windows_only && !cfg!(windows) && cross.is_none() {
        job.lock()
            .unwrap()
            .log
            .push(WINDOWS_ONLY_PROJECT.to_owned());
        return Err(WINDOWS_ONLY_PROJECT.to_owned());
    }
    if let Some(triple) = cross {
        prepare_cross_build(job, ctx, &workspace, toolchain.as_deref(), triple)?;
    }
    // Developer mode can ask for the project's diagnostics build, where it has one.
    let diagnostics =
        diagnostics && victory.is_some() && has_diagnostics_build(&workspace, &metadata);
    let profile = if diagnostics {
        DIAGNOSTICS_PROFILE
    } else if victory.is_some() {
        detect_build_profile(&workspace)
    } else {
        "release"
    };
    let has_lockfile = workspace.join("Cargo.lock").is_file();
    let crates = crate::progress::crates_in_lock(&workspace);
    job.lock().unwrap().progress.expect_crates(crates);
    let cargo_build = |locked: bool| {
        let mut cargo = tools::cargo_for(&workspace);
        if let Some(toolchain) = &toolchain {
            cargo.env("RUSTUP_TOOLCHAIN", toolchain);
        }
        cargo.args(["build", "--profile", profile, "--target-dir"]);
        cargo.arg(target);
        if let Some(triple) = cross {
            cargo.args(["--target", triple]);
        }
        if locked {
            cargo.arg("--locked");
        }
        cargo.current_dir(&workspace);
        crate::progress::cargo_bar(&mut cargo);
        // Developer mode: every rustc command line, and a full backtrace when a build script
        // panics.
        if verbose {
            cargo.arg("-v");
            cargo.env("RUST_BACKTRACE", "full");
        }
        if diagnostics {
            cargo.args(["--features", "diagnostics"]);
        }
        cargo
    };
    if diagnostics {
        job.lock().unwrap().log.push(format!(
            "Developer mode: diagnostics build (--profile {DIAGNOSTICS_PROFILE} --features diagnostics)."
        ));
    }
    if let Some(program) = victory {
        let renamed = program != "victory";
        let by_name = renamed || documented_scarlet_script(&workspace).is_some();
        build_locked(job, has_lockfile, |locked| {
            let mut cargo = cargo_build(locked);
            cargo.args(["-p", "victory"]);
            if by_name {
                cargo.args(["--bin", program]);
            }
            run(job, ctx, &mut cargo)
        })
        .map_err(|error| explain_build_failure(job, error))?;
        let dir = target.join(profile);
        let executable = if let Some(triple) = cross {
            rust_project::cross_program(target, triple, profile, program)
        } else if renamed {
            dir.join(crate::platform::exe_name(program))
        } else {
            victory_program(&dir)
        };
        if !executable.is_file() {
            return Err(format!("the build made no {}", executable.display()));
        }
        let marker = rust_install_file(&p.repo);
        // A diagnostics build's program is under target\diag\, and a build for Windows made on
        // Linux under target/x86_64-pc-windows-gnu/: not where Play looks by default.
        if renamed || profile != "release" || cross.is_some() {
            let executable = executable
                .strip_prefix(target)
                .map(Path::to_path_buf)
                .map_err(|error| error.to_string())?;
            record_rust_install(
                &p.repo,
                &RustInstall {
                    executable: Some(executable),
                    victory: true,
                },
            )?;
        } else if marker.exists() {
            std::fs::remove_file(marker).map_err(|error| error.to_string())?;
        }
    } else {
        let artifacts = Arc::new(Mutex::new(Vec::new()));
        build_locked(job, has_lockfile, |locked| {
            artifacts.lock().unwrap().clear();
            let captured = artifacts.clone();
            let mut cargo = cargo_build(locked);
            cargo.args(["--workspace", "--message-format=json-render-diagnostics"]);
            run_with_output(
                job,
                ctx,
                &mut cargo,
                |_| {},
                move |line| {
                    let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                        return Some(line);
                    };
                    if message["reason"] == "compiler-artifact" && message["executable"].is_string()
                    {
                        captured.lock().unwrap().push(message);
                        return None;
                    }
                    message["message"]["rendered"].as_str().map(str::to_owned)
                },
            )
        })
        .map_err(|error| explain_build_failure(job, error))?;
        // Built for Windows on Linux, the program is the `.exe` under
        // target/x86_64-pc-windows-gnu/release/, which Play starts through Proton as it does
        // any Windows program; it is not a VIctory build, so it is played as its own program.
        let artifacts = artifacts.lock().unwrap();
        let executable = rust_project::select_executable(&metadata, &artifacts)
            .map(|exe| Path::new(exe).strip_prefix(target).map(Path::to_owned))
            .transpose()
            .map_err(|_| "Cargo reported an executable outside the install folder")?;
        record_rust_install(
            &p.repo,
            &RustInstall {
                executable,
                victory: false,
            },
        )?;
    }
    Ok(())
}

/// Gets a Windows-only project ready to build for Windows on Linux (#401): MinGW's linker must
/// be there (the player installs it with the system's packages), and Rust's `triple` target
/// is added to the toolchain the project builds with (its rust-toolchain.toml counts).
fn prepare_cross_build(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    workspace: &Path,
    toolchain: Option<&str>,
    triple: &str,
) -> Result<(), String> {
    let say = |line: String| job.lock().unwrap().log.push(line);
    let path = crate::platform::with_tool_dirs(std::env::var_os("PATH"));
    if let Some(problem) = rust_project::cross_linker_problem(path.as_deref()) {
        say(problem.to_owned());
        return Err(problem.to_owned());
    }
    say(format!(
        "This project is Windows-only: building it for Windows ({triple}) with MinGW, to play through Proton."
    ));
    let rustup = tools::rustup().ok_or_else(|| {
        String::from(msg_str!(
            "Building this project for Windows needs rustup, which was not found. Press Fix and verify to set up Rust, then press Install again."
        ))
    })?;
    stage(job, ctx, msg_str!("Setting up the Rust toolchain"));
    let mut add = Command::new(&rustup);
    add.args(["target", "add", triple]).current_dir(workspace);
    if let Some(toolchain) = toolchain {
        add.env("RUSTUP_TOOLCHAIN", toolchain);
    }
    hide_window(&mut add);
    run(job, ctx, &mut add)
        .map_err(|error| format!("Could not add Rust's {triple} target: {error}"))
}

/// A release download for this PC: the release and the file to install. None when the project
/// is not on GitHub, has no release, or its release has nothing for this PC (the log says why).
fn release_for(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &Launch,
) -> Result<Option<(release::Release, release::Asset, release::Kind)>, String> {
    let Some(repo) = release::github_repo(&p.repo) else {
        return Ok(None);
    };
    let say = |line: String| job.lock().unwrap().log.push(line);
    let latest = crate::versions::release_wanted(&p.repo, &repo);
    if latest
        .as_ref()
        .is_err_and(|error| error == release::TAKEN_DOWN)
    {
        let mut j = job.lock().unwrap();
        j.taken_down = j.repo.clone();
    }
    let Some(found) = latest? else {
        say(format!("{repo} has no GitHub release."));
        return Ok(None);
    };
    let pc = release::Pc::this(l.hardware.os_build);
    // A release with nothing for this PC can have a twin of the same version that does
    // (#422: larp's Linux/Proton ZIP is in the pre-release `v1.2.4-linux`).
    let found = match release::choose(&found.assets, &pc) {
        Some(_) => found,
        None => match release::companion(&repo, &found.tag, &pc) {
            Some(companion) => {
                say(format!(
                    "Its release {} has no download for this PC; taking {}, made for it.",
                    found.tag, companion.tag
                ));
                companion
            }
            None => found,
        },
    };
    let Some((asset, kind)) = release::choose(&found.assets, &pc) else {
        let windows = release::Pc {
            os: release::Os::Windows,
            arm: false,
            windows10: false,
        };
        if pc.os != release::Os::Windows && release::choose(&found.assets, &windows).is_some() {
            say(format!(
                "Its release {} has Windows downloads only: install it on a Windows PC.",
                found.tag
            ));
        } else {
            say(format!(
                "Its release {} has no download for this PC.",
                found.tag
            ));
        }
        return Ok(None);
    };
    let asset = asset.clone();
    Ok(Some((found, asset, kind)))
}

/// The last part of `p`'s repo link: `OpenScarlett` for `californiaAlmonds/OpenScarlett`.
fn repo_name(p: &Project) -> String {
    repo_link_parts(&p.repo)
        .0
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The ready-made program `p`'s checkout ships for this PC (release.rs), relative to `dir`.
fn repo_program(p: &Project, dir: &Path) -> Option<PathBuf> {
    let repo_name = repo_name(p);
    let pc = release::Pc::this(None);
    release::prebuilt_program(dir, &[repo_name.as_str(), p.name.as_str()], pc.os)
}

/// Records `program`, a ready-made program in `p`'s checkout, as the one Play starts. It runs
/// from the checkout; the commit is recorded, so updates come from the repo as for a build.
fn install_repo_program(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    dir: &Path,
    program: &Path,
) -> Result<(), String> {
    stage(
        job,
        ctx,
        msg_str!("Installing the program in the project's files"),
    );
    let full = dir.join(program);
    job.lock().unwrap().log.push(format!(
        "Installing {} from the program in its repository: {}.",
        p.name,
        program.display()
    ));
    crate::platform::make_executable(&full);
    let target = target_dir(&p.repo);
    std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
    // Kept relative to the install folder (workspace/target/<slug> to workspace/repos/<slug>),
    // so the record holds when the player moves the install folder.
    let executable = Path::new("..")
        .join("..")
        .join("repos")
        .join(slug(&p.repo))
        .join(program);
    // A VIctory fork under its own name (RAZDA4A_XEN.exe) is played the VIctory way.
    let victory = build_zip::is_victory(program) || is_victory_fork(&full);
    record_rust_install(
        &p.repo,
        &RustInstall {
            executable: Some(executable),
            victory,
        },
    )?;
    let commit = {
        let mut c = tools::git();
        c.args(["rev-parse", "HEAD"]).current_dir(dir);
        hide_window(&mut c);
        c.output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    release::write(
        &target,
        &release::Record {
            tag: commit.clone(),
            asset: program
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            kind: release::Kind::Repo,
            source: None,
        },
    )?;
    let record = std::fs::write(built_file(&p.repo), &commit)
        .and_then(|_| build_activity::BuildActivity::record_build(&target, updating));
    if let Err(error) = record {
        job.lock()
            .unwrap()
            .log
            .push(format!("Could not record the install: {error}"));
    }
    Ok(())
}

/// Whether `p` installs from a download link (download.rs) rather than a Git clone: added
/// from Add a build as one, installed from one before, or a list link to a file.
/// Whether installing or updating `p` may compile it. A release's download, or a download
/// link's program, compiles nothing. A download link not installed before is taken as a
/// program; if it turns out to be a ZIP of source, its build still waits for [`BUILD_SLOT`].
fn may_compile(p: &Project) -> bool {
    if p.local_exe.is_some() {
        return false;
    }
    match release::read(&target_dir(&p.repo)) {
        Some(record) => matches!(record.kind, release::Kind::Repo | release::Kind::Source),
        None => !is_download(p),
    }
}

/// One build at a time (#334). Builds side by side share rustup's toolchains folder, which
/// rustup does not lock: forks pin the same toolchain in rust-toolchain.toml, so when it is
/// new, both builds' rustup install it into the same folder at once, and a build whose
/// `rustc -vV` meets the half-made one "repairs" it (uninstall, install again) under the
/// other build's compiler. Two release builds at once also need twice the memory.
/// Held from getting Rust ready to the end of Cargo's build; downloads do not wait for it.
static BUILD_SLOT: Mutex<()> = Mutex::new(());

/// Takes [`BUILD_SLOT`], saying so on the job while another build holds it.
fn build_slot(job: &Arc<Mutex<Job>>, ctx: &Ctx) -> std::sync::MutexGuard<'static, ()> {
    match BUILD_SLOT.try_lock() {
        Ok(slot) => return slot,
        // A build that panicked left nothing half-done that the lock guards.
        Err(std::sync::TryLockError::Poisoned(slot)) => return slot.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {}
    }
    let stage_before = job.lock().unwrap().stage.clone();
    stage(job, ctx, msg_str!("Waiting for the other build to finish"));
    let slot = BUILD_SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    stage(job, ctx, &stage_before);
    slot
}

fn is_download(p: &Project) -> bool {
    p.download.is_some()
        || release::read(&target_dir(&p.repo)).is_some_and(|r| r.source.is_some())
        || (p.repo.contains("://") && crate::download::looks_like_download(&p.repo))
}

/// Installs `p` from its download link: asks the link for its files, takes the one chosen in
/// Add a build (or the one for this PC's card), downloads and checks it, and installs it as a
/// release's file. A ZIP of source is moved to the project's folder and its version returned,
/// for the build that follows; a program or setup is installed, and None returned.
fn install_from_download(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    l: &Launch,
) -> Result<Option<String>, String> {
    use crate::download;
    stage(job, ctx, msg_str!("Looking at the download link"));
    let saved = p.download.as_deref().filter(|file| !file.is_empty());
    let vendor = download::Vendor::from_word(l.gpu_vendor);
    let offer = match download::probe(&p.repo, vendor, l.hardware.os_build, saved.is_none())? {
        download::Probed::Download(offer) => offer,
        download::Probed::Git => {
            return Err(
                "This link is a Git repository, not a download. Remove it and add it again.".into(),
            )
        }
    };
    let file = match download::pick(&offer, saved) {
        Some(file) if file.leans.is_some() && file.leans != vendor => {
            job.lock().unwrap().log.push(format!(
                "{} looks made for {:?} cards, not this PC's card.",
                file.name,
                file.leans.expect("checked")
            ));
            file.clone()
        }
        Some(file) => file.clone(),
        None if saved.is_some() => {
            return Err(msg_str!("That file is not offered at the link any more.").into())
        }
        None => {
            let names: Vec<&str> = offer.files.iter().map(|f| f.name.as_str()).collect();
            job.lock()
                .unwrap()
                .log
                .push(format!("The link offers: {}", names.join(", ")));
            return Err(msg_str!(
                "The link offers several files, and none clearly fits this PC's graphics card. Add it again from Add a build and choose one."
            )
            .into());
        }
    };
    job.lock().unwrap().log.push(format!(
        "Installing {} from {}: {}{}.",
        p.name,
        offer.host,
        file.name,
        file.version
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default()
    ));
    let target = target_dir(&p.repo);
    let downloads = target.join(release::FOLDER).join("download");
    std::fs::create_dir_all(&downloads).map_err(|error| error.to_string())?;
    if let (Some(size), Some(free)) = (file.size, crate::platform::free_bytes(&downloads)) {
        // A ZIP needs room for itself and what it unpacks to.
        let need = if file.format == download::Format::Zip {
            size * 3
        } else {
            size * 2
        };
        if free < need {
            let (need, free) = (
                format!("{:.1}", need as f64 / 1e9),
                format!("{:.1}", free as f64 / 1e9),
            );
            return Err(msg!(
                "There is not enough free disk space for the download: it needs {need} GB and {free} GB is free."
            ));
        }
    }
    let path = downloads.join(&file.name);
    stage(job, ctx, msg_str!("Downloading the file"));
    let hex = download::fetch(&file, &path, &|line| {
        job.lock().unwrap().log.push(line);
        ctx.request_repaint();
    })?;
    job.lock().unwrap().log.push(format!(
        "Downloaded {} (SHA-256 {hex}{}).",
        file.name,
        if file.sha256.is_some() {
            ", as the link gives"
        } else {
            ""
        }
    ));
    // The file's hash is the build's identity, as for an imported ZIP.
    if let Err(error) = std::fs::write(archive_hash_file(&p.repo), &hex) {
        job.lock()
            .unwrap()
            .log
            .push(format!("Could not record the download's hash: {error}"));
    }
    let mut kind = file.format.kind();
    if kind == release::Kind::Program && release::setup_maker_of(&path).is_some() {
        kind = release::Kind::Setup;
    }
    let tag = download::tag_of(&file).unwrap_or_else(|| hex[..12].to_owned());
    let source = download::Source {
        link: p.repo.clone(),
        host: offer.host.clone(),
        file: file.name.clone(),
        key: file.key.clone(),
        sha256: Some(hex),
    };
    if kind == release::Kind::Zip {
        stage(job, ctx, msg_str!("Unpacking the download"));
    }
    let installed = install_file(
        job,
        ctx,
        p,
        updating,
        &path,
        (&file.name, &file.url),
        kind,
        &tag,
        Some(source.clone()),
    )?;
    if kind == release::Kind::Zip {
        // Unpacked: the ZIP itself is not needed again.
        let _ = std::fs::remove_file(&path);
    }
    if installed {
        return Ok(None);
    }
    // Source: it moves to the project's folder and is built there, as a repo is.
    let app = target.join(release::FOLDER).join("app");
    if cargo_workspace(&app).is_err() {
        let _ = std::fs::remove_dir_all(&app);
        return Err(msg_str!(
            "The download holds no program, and no source the launcher can build."
        )
        .into());
    }
    let dir = repo_dir(&p.repo);
    if dir.exists() {
        remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
    }
    std::fs::rename(&app, &dir).map_err(|error| error.to_string())?;
    // A program recorded before (an earlier version's) is not the one the build makes.
    let _ = std::fs::remove_file(rust_install_file(&p.repo));
    release::write(
        &target,
        &release::Record {
            tag: tag.clone(),
            asset: file.name.clone(),
            kind: release::Kind::Source,
            source: Some(source),
        },
    )?;
    job.lock()
        .unwrap()
        .log
        .push("The download is source: building it.".to_owned());
    Ok(Some(tag))
}

/// Installs `p` from a release download (release.rs): unpacks a ZIP, keeps a lone program, or
/// runs a setup quietly into the project's install folder; then records the program for Play
/// and the release for Update and Uninstall.
fn install_from_release(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    (found, asset, kind): (release::Release, release::Asset, release::Kind),
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Installing from the project's release"));
    job.lock().unwrap().log.push(format!(
        "Installing {} from its GitHub release {}: {}.",
        p.name, found.tag, asset.name
    ));
    let target = target_dir(&p.repo);
    let root = target.join(release::FOLDER);
    let downloads = root.join("download");
    std::fs::create_dir_all(&downloads).map_err(|error| error.to_string())?;
    let file = downloads.join(&asset.name);
    stage(job, ctx, msg_str!("Downloading the project's release"));
    release::download(&asset, &file, &|line| {
        job.lock().unwrap().log.push(line);
        ctx.request_repaint();
    })?;
    install_file(
        job,
        ctx,
        p,
        updating,
        &file,
        (&asset.name, &asset.url),
        kind,
        &found.tag,
        None,
    )?;
    Ok(())
}

/// Updates a build found on this PC (found_programs) where it is, from its repo's latest
/// release: downloads the release's ZIP into the launcher's own folder, checks it, and unpacks
/// it over the build's folder (found_update.rs), deleting nothing there.
fn update_found(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    exe: &Path,
    l: &Launch,
) -> Result<(), String> {
    let say = |line: String| job.lock().unwrap().log.push(line);
    let folder = exe
        .parent()
        .ok_or_else(|| format!("{} is not in a folder", exe.display()))?
        .to_path_buf();
    if crate::platform::programs_running_under(&folder) {
        return Err(msg_str!("Close the game first: the build found on this PC is running, and its files cannot be replaced while it runs.").into());
    }
    stage(job, ctx, msg_str!("Updating the build found on this PC"));
    let installed = crate::found_update::version_of(exe);
    let (found, asset, kind) = release_for(job, p, l)?.ok_or_else(|| {
        String::from(msg_str!("Its latest release has no download for this PC, so the build found on this PC was not updated."))
    })?;
    if kind != release::Kind::Zip {
        return Err(msg_str!("Its latest release is not a ZIP, so it cannot be unpacked over the build found on this PC. Download it from the release page instead.").into());
    }
    say(format!(
        "Updating the build in its own folder from {} to release {}: {}.",
        installed.as_deref().unwrap_or("an unknown version"),
        found.tag,
        asset.name
    ));
    let downloads = target_dir(&p.repo).join(release::FOLDER).join("download");
    std::fs::create_dir_all(&downloads).map_err(|error| error.to_string())?;
    let file = downloads.join(&asset.name);
    stage(job, ctx, msg_str!("Downloading the project's release"));
    release::download(&asset, &file, &|line| {
        job.lock().unwrap().log.push(line);
        ctx.request_repaint();
    })?;
    // The release's own checksums, when it lists them, as well as GitHub's.
    let sums = found.assets.iter().find(|a| {
        let name = a.name.to_ascii_lowercase();
        name.starts_with("sha256sums") || name == "checksums.txt"
    });
    if let Some(sums) = sums {
        let list = downloads.join(&sums.name);
        release::download(sums, &list, &|_| {})?;
        let text = std::fs::read_to_string(&list).unwrap_or_default();
        let hex = crate::found_update::sha256_of(&file)?;
        match crate::found_update::sums_agree(&text, &asset.name, &hex) {
            Some(true) => say(format!(
                "{} matches the release's {}.",
                asset.name, sums.name
            )),
            Some(false) => {
                let _ = std::fs::remove_file(&file);
                return Err(format!(
                    "The download does not match the release's {}: nothing was changed.",
                    sums.name
                ));
            }
            None => say(format!("{} does not list {}.", sums.name, asset.name)),
        }
        let _ = std::fs::remove_file(&list);
    }
    // Checked again just before the files change.
    if crate::platform::programs_running_under(&folder) {
        return Err(msg_str!("Close the game first: the build found on this PC is running, and its files cannot be replaced while it runs.").into());
    }
    stage(job, ctx, msg_str!("Updating the build found on this PC"));
    let program = exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup = crate::found_update::backup_dir(&folder, &crate::found_update::stamp_now());
    let placed = crate::found_update::extract_over(&file, &folder, &program, &backup);
    let _ = std::fs::remove_file(&file);
    let placed = placed?;
    say(format!(
        "Wrote {} files of release {}; kept {} of the player's files as they were.",
        placed.written,
        found.tag,
        placed.kept.len()
    ));
    if !placed.backed_up.is_empty() {
        say(format!(
            "Copied {} before replacing them to {}.",
            placed.backed_up.join(", "),
            backup.display()
        ));
    }
    if let Some(now) = crate::found_update::version_of(exe) {
        say(format!("The build now says it is version {now}."));
    }
    Ok(())
}

/// Installs a downloaded file (a release's or a download link's, `asset` is its name and link):
/// unpacks a ZIP, keeps a lone program, or runs a setup quietly into the project's install
/// folder; then records the program for Play and the version for Update and Uninstall.
/// False when a download link's ZIP holds source: it is left unpacked in `from-release/app`
/// for the caller to build.
#[allow(clippy::too_many_arguments)]
fn install_file(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    file: &Path,
    (asset_name, asset_url): (&str, &str),
    kind: release::Kind,
    tag: &str,
    source: Option<crate::download::Source>,
) -> Result<bool, String> {
    let target = target_dir(&p.repo);
    let app = target.join(release::FOLDER).join("app");
    // What runs from the folder now is closed, so its files can be replaced.
    if app.exists() {
        crate::platform::stop_programs_under(&app);
    }
    let program = match kind {
        release::Kind::Zip => {
            if app.exists() {
                remove_tree_forcibly(&app, &|line| job.lock().unwrap().log.push(line))?;
            }
            let repo_name = repo_name(p);
            let names = [repo_name.as_str(), p.name.as_str(), asset_name];
            match build_zip::extract(file, &app, &names)? {
                build_zip::Extracted::Program(exe) => exe,
                build_zip::Extracted::Source if source.is_some() => return Ok(false),
                build_zip::Extracted::Source => {
                    return Err(format!(
                        "{asset_name} holds source, not a program, so there is nothing ready to install."
                    ))
                }
            }
        }
        release::Kind::Program => {
            std::fs::create_dir_all(&app).map_err(|error| error.to_string())?;
            let program = app.join(asset_name);
            std::fs::copy(file, &program).map_err(|error| error.to_string())?;
            crate::platform::make_executable(&program);
            PathBuf::from(asset_name)
        }
        release::Kind::Repo | release::Kind::Source => {
            return Err("a release download is never the repo's own files".into())
        }
        release::Kind::Setup | release::Kind::Msi => {
            if !cfg!(windows) {
                return Err(format!(
                    "{asset_name} is a Windows setup: install this project on a Windows PC."
                ));
            }
            stage(job, ctx, msg_str!("Running the project's setup"));
            std::fs::create_dir_all(&app).map_err(|error| error.to_string())?;
            let (program, arguments) = if kind == release::Kind::Msi {
                (
                    PathBuf::from("msiexec"),
                    format!(
                        "/i \"{}\" /passive /norestart INSTALLDIR=\"{}\"",
                        file.display(),
                        app.display()
                    ),
                )
            } else {
                let maker = release::setup_maker_of(file).ok_or_else(|| {
                    format!(
                        "{asset_name} is not a setup the launcher can run quietly (NSIS or Inno Setup). Download and run it yourself from {asset_url}."
                    )
                })?;
                (file.to_path_buf(), release::setup_arguments(maker, &app))
            };
            job.lock().unwrap().log.push(format!(
                "Running {asset_name} quietly into {}",
                app.display()
            ));
            ctx.request_repaint();
            let code = crate::platform::run_setup(&program, &arguments)?;
            if code != 0 {
                return Err(format!(
                    "{asset_name} ended with exit code {code}: nothing was installed."
                ));
            }
            release::installed_program(&app, asset_name).ok_or_else(|| {
                format!(
                    "{asset_name} finished, but no program is in {}.",
                    app.display()
                )
            })?
        }
    };
    let program = Path::new(release::FOLDER).join("app").join(program);
    job.lock()
        .unwrap()
        .log
        .push(format!("Installed {}", target.join(&program).display()));
    record_rust_install(
        &p.repo,
        &RustInstall {
            victory: build_zip::is_victory(&program),
            executable: Some(program),
        },
    )?;
    release::write(
        &target,
        &release::Record {
            tag: tag.to_owned(),
            asset: asset_name.to_owned(),
            kind,
            source,
        },
    )?;
    let record = std::fs::write(built_file(&p.repo), tag)
        .and_then(|_| build_activity::BuildActivity::record_build(&target, updating));
    if let Err(error) = record {
        job.lock()
            .unwrap()
            .log
            .push(format!("Could not record the install: {error}"));
    }
    Ok(true)
}

/// A failed build's error, or what to do when its log shows a known cause: the linker could
/// not find the Windows SDK's `kernel32.lib` (LNK1181), so the SDK is not installed (#87).
fn explain_build_failure(job: &Arc<Mutex<Job>>, error: String) -> String {
    let log = &job.lock().unwrap().log;
    build_failure_hint(log).map_or(error, str::to_owned)
}

/// What to do about a failed build whose log shows a cause the player can act on.
fn build_failure_hint(log: &[String]) -> Option<&'static str> {
    let has = |needle: &str| log.iter().any(|line| line.contains(needle));
    // The drive dropped out under the build (an external one, mid-build): every write after
    // fails, with Windows' "device does not exist", "not connected" or "not ready".
    if drive_dropped(log) {
        return Some(msg_str!("The drive with the install folder stopped responding or was disconnected during the build, so the build could not write its files. This is the drive, not the project: check its cable and power (an external drive works best plugged straight into the PC), let Windows scan and repair it, or move the install folder to an internal drive in Settings › Storage. Then press Install again."));
    }
    // The drive filled up while the build wrote its files or Cargo its downloads (#310).
    if log.iter().any(|line| tools::disk_full(line)) {
        return Some(msg_str!("The drive is full, so the build could not write its files. Free space on the drive with the install folder (Settings › Storage) and on the one with your user folder, where Rust keeps its downloads: a build needs several GB. Then press Install again."));
    }
    if windows_sdk_missing(log) {
        return Some(msg_str!("The Windows SDK is missing or incomplete, so Rust cannot link the program (LNK1181: a Windows library such as kernel32.lib or dbghelp.lib was not found). Press Fix and verify to install the C++ build tools with it, or add the Windows 11 SDK in the Visual Studio Installer (Modify, Individual components), then press Install again."));
    }
    // Smart App Control or an organisation's App Control (WDAC) policy refuses programs it
    // does not know, and every build makes new ones (#209, #211, #220).
    if has("os error 4551") || has("Application Control policy has blocked") {
        return Some(msg_str!("Windows blocked the programs the build makes (os error 4551: an Application Control policy). Smart App Control, or a policy set by your school or workplace, refuses new unsigned programs, and building a project from source makes many. Check Windows Security, App & browser control, Smart App Control: while it is On, projects cannot be built on this PC. Turning it off is your choice; on some Windows versions it cannot be turned back on without resetting Windows. On a managed PC, ask its administrator. Antivirus exclusions do not change this policy."));
    }
    // Cargo's download folder belongs to another account or refuses writing (#246).
    if has("Access is denied. (os error 5)") && (has(".cargo") || has("cargo-home")) {
        return Some(msg_str!("Windows refused access to Rust's download folder (.cargo), so Cargo could not keep the project's libraries. The launcher tried its own Cargo folder too. Antivirus may be holding the files: allow the launcher's install folder and the .cargo folder in your user folder, or delete the .cargo\\registry folder there, then press Install again."));
    }
    // A MinGW (-gnu) Rust toolchain linking through a clang without MinGW's libgcc (#166).
    if has("unable to find library -lgcc") || has("cannot find -lgcc") {
        return Some(msg_str!("Rust is set up for MinGW (the -gnu toolchain), and its linker cannot find MinGW's libgcc. The launcher builds with Visual C++ instead when the C++ build tools are installed: press Fix and verify to install them, then press Install again. Or run `rustup default stable-msvc` in a terminal."));
    }
    // A MinGW (-gnu) Rust toolchain without MinGW's own tools: no gcc for build scripts, no
    // dlltool for the windows crates (#277).
    if mingw_tools_missing(log) {
        return Some(msg_str!("Rust is set up for MinGW (the -gnu toolchain), and MinGW's tools (gcc, dlltool) are not on this PC. The launcher builds with Visual C++ instead when the C++ build tools are installed: press Fix and verify to install them, then press Install again. Or run `rustup default stable-msvc` in a terminal."));
    }
    // The C++ build tools' linker without their C runtime libraries (#268).
    if cpp_libraries_missing(log) {
        return Some(msg_str!("The C++ build tools are missing their libraries, so Rust cannot link the program (LNK1104: msvcrt.lib). Press Fix and verify to add them, or add the MSVC C++ x64/x86 build tools and a Windows SDK in the Visual Studio Installer (Modify, Individual components), then press Install again."));
    }
    // The project's build compiles its own shaders with dxc, and dxc refused one (#377).
    if shader_source_refused(log) {
        return Some(msg_str!("The project's own shader code (its .hlsl files) did not compile. The shader compiler on this PC (dxc, from the Windows SDK) refused it: this is a problem in the project's code, which the launcher cannot change. Tell the project's makers, and press Update once they have fixed it."));
    }
    // The project's build compiles its shaders with dxc, and this PC has none (#422: larp on
    // Linux, where no Windows SDK brings it).
    if shader_compiler_missing(log) {
        return Some(msg_str!("This project compiles its shaders with Microsoft's shader compiler (dxc), and this PC has none. On Windows it comes with the Windows SDK. Elsewhere, download it from github.com/microsoft/DirectXShaderCompiler/releases (the linux_dxc archive on Linux) and put its bin folder on the PATH, or set DXC to the dxc program, then press Install again."));
    }
    // macOS: the C compiler found no SDK, so a crate's C code (cc-rs) stopped at its first
    // system header (#450: blake3, "'assert.h' file not found").
    if cfg!(target_os = "macos") && c_headers_missing(log) {
        return Some(msg_str!("The C compiler could not find macOS's C headers (such as assert.h), so a library the project uses could not be built. The Xcode Command Line Tools are missing or incomplete, which can happen after a macOS update. In Terminal run xcode-select --install; if it says they are already installed, install the Command Line Tools update that System Settings › General › Software Update offers. Then press Install again."));
    }
    // Last, as the causes on this PC above come first: the project's own code.
    if project_code_broken(log) {
        return Some(PROJECT_CODE_BROKEN);
    }
    None
}

/// The latest release's tag as the installed version is compared with: the installed tag when
/// it is a twin of the same version made for this PC (`v1.2.4-linux` for `v1.2.4`, #422), so
/// no update is offered for the release it was taken in place of.
fn same_version_as(built: Option<&str>, latest: String) -> String {
    match built {
        Some(built) if built.starts_with(&format!("{latest}-")) => built.to_owned(),
        _ => latest,
    }
}

/// What an Install or Update does after its build failed.
#[derive(Debug, PartialEq)]
enum FailedBuild {
    /// The update's code does not build, and the build it replaced was put back: that one stays.
    KeepOld,
    /// The maker's release is installed instead when it has a download for this PC, whatever
    /// stopped the build. The text says why, for the log.
    TryRelease(&'static str),
    /// The build's error is the answer: the release was already looked for.
    Stop,
}

/// What follows a failed build whose error (after [`explain_build_failure`]) is `error`:
/// `old_back` when the update's earlier build was put back, `looked_before` when the release
/// was already looked for because the source was found unbuildable before the build.
fn failed_build(error: &str, old_back: bool, looked_before: bool, log: &[String]) -> FailedBuild {
    // The project's own code does not build (#361, #363, #374, #379): its maker's to fix.
    let broken = error == PROJECT_CODE_BROKEN;
    // An update that does not build leaves the build it replaced, which still plays.
    if broken && old_back {
        return FailedBuild::KeepOld;
    }
    if looked_before {
        return FailedBuild::Stop;
    }
    if broken {
        return FailedBuild::TryRelease("The project's own code does not build right now; its GitHub release is installed instead when it has a download for this PC.");
    }
    // Tauri's build missing the files only its release has.
    if release::build_needs_release(log) {
        return FailedBuild::TryRelease(
            "The build needs files that come only with the maker's release.",
        );
    }
    // A cause on this PC (missing tools, a full drive): the release needs no build, so it is
    // installed instead too. The cause stays in the log, and is the answer without a release.
    FailedBuild::TryRelease("The build failed on this PC; its GitHub release is installed instead when it has a download for this PC.")
}

/// A failed build whose log shows a mistake in the project's own code (#361, #374, #379).
const PROJECT_CODE_BROKEN: &str = msg_str!("This project's own code does not build right now. The build stopped on a mistake in the project itself, not on something missing from this PC, so only the project's maker can fix it. Try again after the project's next update, or pick another project.");

/// The same, for an update whose build failed while the build it replaced was put back.
const UPDATE_CODE_BROKEN: &str = msg_str!("This update of the project does not build. The build stopped on a mistake in the project's own code, not on something missing from this PC, so only the project's maker can fix it. Your earlier version is still installed and plays as before.");

/// Rust's error codes for a build folder or a toolchain this PC has (a crate made by another
/// Rust version, a missing standard library, a feature the installed Rust does not offer):
/// not the project's code.
const TOOLCHAIN_ERRORS: [&str; 5] = ["E0460", "E0463", "E0514", "E0658", "E0786"];

/// Whether clang stopped at a C standard header it could not find ("fatal error: 'assert.h'
/// file not found"): no SDK reached the compiler (#450).
fn c_headers_missing(log: &[String]) -> bool {
    const HEADERS: [&str; 10] = [
        "assert.h", "stdio.h", "stdlib.h", "string.h", "stddef.h", "stdint.h", "stdarg.h",
        "limits.h", "errno.h", "unistd.h",
    ];
    log.iter().any(|line| {
        line.contains("file not found")
            && HEADERS
                .iter()
                .any(|header| line.contains(&format!("fatal error: '{header}' file not found")))
    })
}

#[test]
fn a_missing_c_standard_header_is_found() {
    let log = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    assert!(c_headers_missing(&log(
        "  cargo:warning=c/blake3_impl.h:4:10: fatal error: 'assert.h' file not found
  cargo:warning=1 error generated."
    )));
    // A project's own missing header is the project's.
    assert!(!c_headers_missing(&log(
        "src/x.c:1:10: fatal error: 'blake3.h' file not found"
    )));
    assert!(!c_headers_missing(&log(
        "error[E0425]: cannot find value `x`"
    )));
}

/// Whether a failed build's log shows a mistake in the project's own code: a Rust compile
/// error (`error[E0425]`, #361), the linker's unresolved symbols (LNK2019 / LNK1120, #374: a
/// Windows library the project does not link), or the project's own build script stopping
/// (#379: an input file the repo lacks). A build script in Cargo's download folder (a
/// dependency looking for something on this PC) is not counted, nor a Windows-only project
/// built off Windows.
/// Whether a build script could not start the shader compiler dxc (larp's build.rs: "dxc (dxc)
/// did not start: No such file or directory (os error 2); name the compiler in DXC").
fn shader_compiler_missing(log: &[String]) -> bool {
    log.iter()
        .any(|line| line.contains("did not start") && line.contains("name the compiler in DXC"))
}

fn project_code_broken(log: &[String]) -> bool {
    if log
        .iter()
        .any(|line| line == WINDOWS_ONLY_PROJECT || line == WINDOWS_ONLY_ON_LINUX)
    {
        return false;
    }
    let compile_error = |line: &str| {
        line.match_indices("error[E").any(|(at, _)| {
            let code = &line[at + "error[".len()..];
            !TOOLCHAIN_ERRORS.iter().any(|known| code.starts_with(known))
        })
    };
    let link_error = |line: &str| {
        line.contains("unresolved external symbol")
            || line.contains("LNK2019")
            || line.contains("LNK1120")
    };
    let script_failed = log
        .iter()
        .any(|line| line.contains("failed to run custom build command for"));
    let own_script_panicked = |line: &str| {
        script_failed
            && line.contains("panicked at")
            && ![".cargo", "cargo-home", "registry", "checkouts"]
                .iter()
                .any(|folder| line.contains(folder))
    };
    log.iter()
        .any(|line| compile_error(line) || link_error(line) || own_script_panicked(line))
}

/// Whether a build log has dxc's error for one of the project's own `.hlsl` files
/// (`<file>.hlsl:199:25: error: ...`), which its build script compiles (#377).
fn shader_source_refused(log: &[String]) -> bool {
    log.iter().any(|line| {
        let line = line.to_ascii_lowercase();
        [".hlsl:", ".hlsli:"].iter().any(|ext| {
            line.split(ext)
                .nth(1)
                .is_some_and(|rest| rest.contains(": error:"))
        })
    })
}

/// Whether a build log shows the drive going away: Windows' codes for a device that no longer
/// exists (433), is not connected (1167) or not ready (21), and I/O or hardware errors (1117,
/// 483). The codes, unlike their text, are the same in every language of Windows.
fn drive_dropped(log: &[String]) -> bool {
    log.iter().any(|line| {
        [
            "(os error 433)",
            "(os error 1167)",
            "(os error 21)",
            "(os error 1117)",
            "(os error 483)",
        ]
        .iter()
        .any(|code| line.contains(code))
    })
}

/// Whether a build log shows a MinGW toolchain whose gcc or dlltool is not installed (#277).
fn mingw_tools_missing(log: &[String]) -> bool {
    log.iter().any(|line| {
        let line = line.to_ascii_lowercase();
        (line.contains("failed to find tool") && line.contains("gcc"))
            || line.contains("error calling dlltool")
            || (line.contains("dlltool") && line.contains("program not found"))
    })
}

/// Whether a build log has the linker's LNK1104 error for a library of the C++ build tools'
/// C runtime (`msvcrt.lib`, `vcruntime.lib`, `libcmt.lib`, `msvcprt.lib`) (#268).
fn cpp_libraries_missing(log: &[String]) -> bool {
    log.iter().any(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("lnk1104")
            && ["msvcrt.lib", "vcruntime.lib", "libcmt.lib", "msvcprt.lib"]
                .iter()
                .any(|lib| line.contains(lib))
    })
}

/// Whether a failed build's log shows Windows refusing Cargo's download folder (#246).
fn cargo_folder_refused(log: &[String]) -> bool {
    log.iter().any(|line| {
        (line.contains("Access is denied. (os error 5)")
            || line.contains("Permission denied (os error 13)"))
            && (line.contains(".cargo") || line.contains("registry"))
    })
}

/// Gets Rust ready to build `workspace`: repairs a toolchain rustup cannot use (#163, #183),
/// keeps Cargo's downloads in the launcher's own folder when Windows refuses the player's
/// (#246), and on Windows builds with the MSVC toolchain when the active one is MinGW's
/// (#166). Returns the toolchain the build runs with (`RUSTUP_TOOLCHAIN`), when not the
/// project's own choice.
fn prepare_rust(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    workspace: &Path,
) -> Result<Option<String>, String> {
    if tools::cargo_home_override().is_none() {
        if let Some(home) = tools::player_cargo_home() {
            if !tools::cargo_home_writable(&home) {
                use_own_cargo_home(job);
            }
        }
    }
    let version = repair_rust_toolchain(job, ctx, Some(workspace))?;
    if !cfg!(windows) {
        return Ok(None);
    }
    let Some(host) = version.as_deref().and_then(tools::rustc_host) else {
        return Ok(None);
    };
    if !tools::is_windows_gnu(host) || !crate::platform::build_tools_installed() {
        return Ok(None);
    }
    let Some(rustup) = tools::rustup() else {
        return Ok(None);
    };
    let mut show = Command::new(&rustup);
    show.args(["show", "active-toolchain"])
        .current_dir(workspace);
    hide_window(&mut show);
    let active = show
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "stable".into());
    let msvc = tools::msvc_toolchain(&active);
    job.lock().unwrap().log.push(format!(
        "Rust's active toolchain is {active} (MinGW). The launcher links with Visual C++, so this build uses {msvc}."
    ));
    stage(job, ctx, msg_str!("Setting up the Rust toolchain"));
    let mut install = Command::new(&rustup);
    install.args(["toolchain", "install", &msvc, "--profile", "minimal"]);
    match run(job, ctx, &mut install) {
        Ok(()) => Ok(Some(msvc)),
        Err(error) => {
            job.lock().unwrap().log.push(format!(
                "Could not install {msvc} ({error}); building with {active}."
            ));
            Ok(None)
        }
    }
}

/// From now on the launcher's builds keep Cargo's downloads in `<workspace>/cargo-home`.
fn use_own_cargo_home(job: &Arc<Mutex<Job>>) {
    let own = workspace().join("cargo-home");
    job.lock().unwrap().log.push(format!(
        "The .cargo folder in your user folder refuses writing, so Cargo keeps this build's downloads in {}.",
        own.display()
    ));
    tools::use_cargo_home(own);
}

/// Checks that rustc answers (in `dir`, so a project's rust-toolchain.toml counts) and
/// repairs the toolchain with rustup when it does not: no default toolchain set, or one
/// whose install was interrupted. Returns rustc's `-vV` answer when it answers.
fn repair_rust_toolchain(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    dir: Option<&Path>,
) -> Result<Option<String>, String> {
    let check = || -> Result<String, String> {
        let mut c = tools::rustc();
        c.arg("-vV");
        if let Some(dir) = dir {
            c.current_dir(dir);
        }
        hide_window(&mut c);
        let out = c
            .output()
            .map_err(|error| format!("could not start rustc: {error}"))?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if !out.status.success() {
            return Err(text.trim().to_owned());
        }
        // rustc can answer while cargo of the same toolchain is missing, from an install cut
        // short (#321): "the 'cargo.exe' binary … is not applicable to the '1.98.1-…'
        // toolchain". Only a toolchain problem counts: a cargo not found is the build's to say.
        let mut cargo = match dir {
            Some(dir) => tools::cargo_for(dir),
            None => tools::cargo(),
        };
        cargo.arg("-V");
        if let Some(dir) = dir {
            cargo.current_dir(dir);
        }
        hide_window(&mut cargo);
        if let Ok(out) = cargo.output() {
            let answer = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            if !out.status.success() && tools::toolchain_problem(&answer).is_some() {
                return Err(answer);
            }
        }
        Ok(text)
    };
    let failure = match check() {
        Ok(version) => return Ok(Some(version)),
        Err(failure) => failure,
    };
    // rustup fetches a project's pinned toolchain when rustc is first asked: on a full drive
    // that fails, and no repair can help (#310).
    if tools::disk_full(&failure) {
        job.lock()
            .unwrap()
            .log
            .push(format!("rustc did not answer: {failure}"));
        return Err(rust_drive_full());
    }
    // rustup fetches that toolchain from the internet: a dropped connection is no damage, and
    // the repair (which uninstalls first) would only make things worse (#416).
    if tools::download_failed(&failure) {
        job.lock()
            .unwrap()
            .log
            .push(format!("rustc did not answer: {failure}"));
        return Err(RUST_DOWNLOAD_FAILED.to_owned());
    }
    let Some(rustup) = tools::rustup() else {
        // No rustup to repair with: the build reports Rust's own error.
        return Ok(None);
    };
    let problem = tools::toolchain_problem(&failure).unwrap_or(tools::ToolchainProblem::NoDefault);
    stage(job, ctx, msg_str!("Repairing the Rust toolchain"));
    job.lock()
        .unwrap()
        .log
        .push(format!("rustc did not answer: {failure}"));
    for args in tools::toolchain_repair(&problem) {
        let mut c = Command::new(&rustup);
        c.args(&args);
        if let Some(dir) = dir {
            c.current_dir(dir);
        }
        let result = run(job, ctx, &mut c);
        if args.get(1).map(String::as_str) == Some("uninstall") {
            // rustup can refuse to uninstall a toolchain whose manifest is gone: remove
            // its folder, so the install after it starts clean.
            if let (Err(_), Some(name), Some(toolchains)) =
                (&result, args.get(2), tools::rustup_toolchains())
            {
                let folder = toolchains.join(name);
                if folder.is_dir() {
                    job.lock().unwrap().log.push(format!(
                        "Removing the damaged toolchain folder {}",
                        folder.display()
                    ));
                    let _ = std::fs::remove_dir_all(&folder);
                }
            }
            continue;
        }
        if result.is_err() && job_log_shows_full_drive(job) {
            return Err(rust_drive_full());
        }
        result.map_err(|error| format!("Rust: {error}"))?;
    }
    match check() {
        Ok(version) => {
            job.lock()
                .unwrap()
                .log
                .push("The Rust toolchain answers again.".into());
            Ok(Some(version))
        }
        Err(still) if tools::disk_full(&still) => {
            job.lock().unwrap().log.push(still);
            Err(rust_drive_full())
        }
        Err(still) if tools::download_failed(&still) => {
            job.lock().unwrap().log.push(still);
            Err(RUST_DOWNLOAD_FAILED.to_owned())
        }
        Err(still) => Err(match problem {
            tools::ToolchainProblem::Broken(toolchain)
            | tools::ToolchainProblem::NotInstalled(toolchain) => msg!(
                "Rust's toolchain {toolchain} is damaged and the repair did not work: {still}. Run `rustup toolchain uninstall {toolchain}` and then `rustup toolchain install {toolchain}` in a terminal, or reinstall Rust from rustup.rs, then press Install again."
            ),
            tools::ToolchainProblem::NoDefault => msg!(
                "Rust's toolchain is damaged and the repair did not work: {still}. Run `rustup toolchain uninstall stable` and then `rustup default stable` in a terminal, or reinstall Rust from rustup.rs, then press Install again."
            ),
        }),
    }
}

/// What a Rust toolchain whose download broke off is told as (#416).
const RUST_DOWNLOAD_FAILED: &str = msg_str!("Rust could not download the toolchain this project needs: the connection to static.rust-lang.org broke off. Nothing on this PC is damaged. Check the internet connection (a VPN, proxy, firewall or antivirus can block the download), then press Install again.");

/// Whether the last lines of the job's log say the drive is full.
fn job_log_shows_full_drive(job: &Arc<Mutex<Job>>) -> bool {
    let job = job.lock().unwrap();
    job.log
        .iter()
        .rev()
        .take(40)
        .any(|line| tools::disk_full(line))
}

/// What to do when rustup could not unpack Rust for want of space: the drive with rustup's
/// folder (`.rustup`, or `RUSTUP_HOME`) is named, with the space left on it (#310).
fn rust_drive_full() -> String {
    let home = tools::rustup_home();
    let free = home
        .as_deref()
        .and_then(|home| {
            // The folder itself, else the nearest one above it that exists.
            home.ancestors().find(|dir| dir.is_dir())
        })
        .and_then(free_bytes);
    rust_drive_full_text(home.as_deref(), free)
}

/// [`rust_drive_full`]'s message for rustup's folder `home` with `free` bytes left on its drive.
fn rust_drive_full_text(home: Option<&Path>, free: Option<u64>) -> String {
    let folder = home.map_or_else(|| ".rustup".to_owned(), |home| home.display().to_string());
    match free {
        Some(bytes) => {
            let free = format!("{:.1} GB", bytes as f64 / 1_073_741_824.0);
            msg!(
                "The drive with Rust's folder ({folder}) is full: rustup could not unpack the Rust toolchain this project needs, and only {free} is free there. A toolchain takes about 1.5 GB, and the build needs several more. Free at least 5 GB on that drive, then press Install again."
            )
        }
        None => msg!(
            "The drive with Rust's folder ({folder}) is full: rustup could not unpack the Rust toolchain this project needs. A toolchain takes about 1.5 GB, and the build needs several more. Free at least 5 GB on that drive, then press Install again."
        ),
    }
}

#[cfg(test)]
#[test]
fn a_full_drive_names_rusts_folder_and_its_free_space() {
    let home = Path::new("D:/rust/.rustup");
    let text = rust_drive_full_text(Some(home), Some(300 * 1024 * 1024));
    assert!(text.contains("D:/rust/.rustup"), "{text}");
    assert!(text.contains("0.3 GB"), "{text}");
    assert!(!text.contains("damaged"), "{text}");
    let unknown = rust_drive_full_text(None, None);
    assert!(
        unknown.contains(".rustup") && unknown.contains("is full"),
        "{unknown}"
    );
}

/// Libraries of the Windows SDK (`Windows Kits\10\Lib\<version>\um\x64`) that Rust programs
/// and their build scripts link: std links kernel32, ntdll, ws2_32, bcrypt and others, and
/// a build script dbghelp (#311).
const WINDOWS_SDK_LIBS: &[&str] = &[
    "kernel32.lib",
    "dbghelp.lib",
    "advapi32.lib",
    "ntdll.lib",
    "ws2_32.lib",
    "bcrypt.lib",
    "userenv.lib",
    "user32.lib",
    "gdi32.lib",
    "ole32.lib",
    "oleaut32.lib",
    "shell32.lib",
    "uuid.lib",
    "synchronization.lib",
    "crypt32.lib",
    "secur32.lib",
    "winmm.lib",
    "d3d12.lib",
    "dxgi.lib",
    "dxguid.lib",
];

/// Whether a build log has the linker's LNK1181 error for a library of the Windows SDK.
fn windows_sdk_missing(log: &[String]) -> bool {
    log.iter().any(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("lnk1181") && WINDOWS_SDK_LIBS.iter().any(|lib| line.contains(lib))
    })
}

#[cfg(test)]
#[test]
fn a_missing_windows_sdk_is_told_from_the_linker_error() {
    let log = vec![
        "error: linking with `link.exe` failed: exit code: 1181".to_string(),
        "  = note: LINK : fatal error LNK1181: cannot open input file 'kernel32.lib'".to_string(),
    ];
    assert!(windows_sdk_missing(&log));
    let other =
        vec!["  = note: LINK : fatal error LNK1181: cannot open input file 'foo.lib'".to_string()];
    assert!(!windows_sdk_missing(&other));
    // #311: serde's build script could not link dbghelp.lib.
    let dbghelp = vec![
        "  = note: LINK : fatal error LNK1181: cannot open input file 'dbghelp.lib'".to_string(),
        "error: could not compile `serde` (build script) due to 1 previous error".to_string(),
    ];
    assert!(windows_sdk_missing(&dbghelp));
    assert!(build_failure_hint(&dbghelp)
        .unwrap()
        .contains("Windows SDK"));
}

#[cfg(test)]
#[test]
fn build_failures_with_a_known_cause_are_explained() {
    let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    // #209, #211, #220
    let blocked = lines("error: failed to run custom build command for `quote v1.0.47`\nCaused by:\n  An Application Control policy has blocked this file. (os error 4551)");
    assert!(build_failure_hint(&blocked)
        .unwrap()
        .contains("Smart App Control"));
    // #246
    let denied = lines("error: failed to open `C:\\Users\\x\\.cargo\\registry\\cache\\index.crates.io-1949cf8c6b5b557f\\mimalloc-0.1.52.crate`\nCaused by:\n  Access is denied. (os error 5)");
    assert!(build_failure_hint(&denied).unwrap().contains(".cargo"));
    assert!(cargo_folder_refused(&lines(
        "warning: failed to write cache, path: C:\\Users\\x\\.cargo\\registry\\index\\i/mi, error: Access is denied. (os error 5)"
    )));
    assert!(!cargo_folder_refused(&lines(
        "Access is denied. (os error 5)"
    )));
    // #166
    let gnu = lines("  = note: lld: error: unable to find library -lgcc_eh\n          lld: error: unable to find library -lgcc");
    assert!(build_failure_hint(&gnu).unwrap().contains("MinGW"));
    // #277: MinGW's gcc and dlltool are not installed.
    let no_mingw = lines("  error occurred in cc-rs: failed to find tool \"gcc.exe\": program not found (see https://docs.rs/cc/latest/cc/#compile-time-requirements for help)\nwarning: build failed, waiting for other jobs to finish...\nerror: error calling dlltool 'dlltool.exe': program not found\nerror: could not compile `windows-sys` (lib) due to 1 previous error");
    assert!(build_failure_hint(&no_mingw).unwrap().contains("dlltool"));
    assert!(mingw_tools_missing(&lines(
        "error: error calling dlltool 'dlltool.exe': program not found"
    )));
    assert!(!mingw_tools_missing(&lines(
        "warning: unused variable: `gcc`"
    )));
    // #268: the linker without the C runtime's libraries.
    let no_crt = lines("  = note: some arguments are omitted. use `--verbose` to show all linker arguments\n  = note: LINK : fatal error LNK1104: cannot open file 'msvcrt.lib'");
    assert!(build_failure_hint(&no_crt).unwrap().contains("LNK1104"));
    // #377: CNF's replacement shaders, refused by the PC's dxc.
    let hlsl = lines("  C:\\ws\\repos\\git-c5\\apps\\larp\\..\\..\\shaders\\replace\\ecbdc68c0c21db6f.compute.hlsl:199:25: error: cannot refer to class template 'matrix' without a template argument list\n      float3 r2 = asfloat(matrix.Load3(min(mb + 32u, MAX_BYTE)));");
    assert!(build_failure_hint(&hlsl).unwrap().contains(".hlsl"));
    assert!(!shader_source_refused(&lines(
        "warning: shaders/replace/a.compute.hlsl: 2 warnings"
    )));
    // #422: a twin release of the same version is up to date; a newer version is not.
    assert_eq!(
        same_version_as(Some("v1.2.4-linux"), "v1.2.4".into()),
        "v1.2.4-linux"
    );
    assert_eq!(
        same_version_as(Some("v1.2.4-linux"), "v1.2.5".into()),
        "v1.2.5"
    );
    assert_eq!(same_version_as(None, "v1.2.5".into()), "v1.2.5");
    // #422: larp's build script found no dxc (Linux); not the project's code.
    let no_dxc = lines("error: failed to run custom build command for `larp v0.1.0 (/ws/repos/larpcity_larp/apps/larp)`\n  thread 'main' (89128) panicked at apps/larp/build.rs:155:5:\n  replacement shaders:\n  dxc (dxc) did not start: No such file or directory (os error 2); name the compiler in DXC");
    assert!(build_failure_hint(&no_dxc).unwrap().contains("(dxc)"));
    assert!(!cpp_libraries_missing(&lines(
        "LINK : fatal error LNK1104: cannot open file 'target\\release\\victory.exe'"
    )));
    // #208: the Windows SDK, in any language of the linker's text.
    let sdk = lines(
        "  = note: LINK : fatal error LNK1181: не удается открыть входной файл \"kernel32.lib\"",
    );
    assert!(build_failure_hint(&sdk).unwrap().contains("Windows SDK"));
    // #310: the drive filled up during the build.
    let full = lines("error: failed to write `C:\\x\\target\\release\\deps\\libserde.rlib`\nCaused by:\n  There is not enough space on the disk. (os error 112)");
    assert!(build_failure_hint(&full).unwrap().contains("drive is full"));
    let enospc = lines("error: could not write output to /x/target/release/deps/a.o: No space left on device (os error 28)");
    assert!(build_failure_hint(&enospc)
        .unwrap()
        .contains("drive is full"));
    assert_eq!(
        build_failure_hint(&lines("error[E0308]: mismatched types")),
        Some(PROJECT_CODE_BROKEN)
    );
    assert_eq!(
        build_failure_hint(&lines("warning: unused variable: `off`")),
        None
    );
}

#[cfg(test)]
#[test]
fn a_build_that_stops_on_the_projects_own_code_says_its_maker_must_fix_it() {
    let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    // #361, #363: VIctory-lap's victory-gpu at its upstream HEAD.
    let rustc = lines("error[E0425]: cannot find function `memo_line` in this scope\nFor more information about this error, try `rustc --explain E0425`.\nerror: could not compile `victory-gpu` (lib) due to 1 previous error; 2 warnings emitted");
    assert_eq!(build_failure_hint(&rustc), Some(PROJECT_CODE_BROKEN));
    // #374: PercyScarlett's d3d12_xs does not link user32.
    let linker = lines("          d3d12_xs.rcgu.o : error LNK2019: unresolved external symbol IsWindowVisible referenced in function cb\n          d3d12_xs.dll : fatal error LNK1120: 7 unresolved externals\nerror: could not compile `d3d12_xs` (lib) due to 1 previous error; 129 warnings emitted");
    assert_eq!(build_failure_hint(&linker), Some(PROJECT_CODE_BROKEN));
    // #379: xbox-emulator's own build script needs a file its repo does not have.
    let script = lines("error: failed to run custom build command for `connectedstorageservice_proxystub v0.1.0`\n  thread 'main' (2388) panicked at crates\\compat\\connectedstorageservice_proxystub\\build.rs:5:9:\n  missing input file data/proxy_19041.bin");
    assert_eq!(build_failure_hint(&script), Some(PROJECT_CODE_BROKEN));
    // A dependency's build script looking for something on this PC is not the project's code.
    let dependency = lines("error: failed to run custom build command for `openssl-sys v0.9.100`\n  thread 'main' panicked at C:\\Users\\<private>\\.cargo\\registry\\src\\index.crates.io-1\\openssl-sys-0.9.100\\build\\find_normal.rs:190:5:\n  Could not find directory of OpenSSL installation");
    assert_eq!(build_failure_hint(&dependency), None);
    // A panic outside a build script (the launcher's own tools) is not counted either.
    assert_eq!(
        build_failure_hint(&lines("thread 'main' panicked at src/main.rs:1:1")),
        None
    );
    // Errors from the Rust installed here, or a stale build folder, are not the project's.
    for line in [
        "error[E0463]: can't find crate for `std`",
        "error[E0514]: found crate `serde` compiled by an incompatible version of rustc",
        "error[E0658]: use of unstable library feature `let_chains`",
    ] {
        assert_eq!(build_failure_hint(&lines(line)), None, "{line}");
    }
    // A cause on this PC comes first: the SDK's missing kernel32.lib beside rustc's error.
    let sdk = lines("  = note: LINK : fatal error LNK1181: cannot open input file 'kernel32.lib'\nerror[E0425]: x");
    assert!(build_failure_hint(&sdk).unwrap().contains("Windows SDK"));
    // A Windows-only project built off Windows is told as that.
    let windows_only = vec![
        "error[E0433]: cannot find module or crate `windows_sys` in this scope".to_owned(),
        WINDOWS_ONLY_PROJECT.to_owned(),
    ];
    assert_eq!(build_failure_hint(&windows_only), None);
}

#[cfg(test)]
#[test]
fn a_build_broken_upstream_falls_back_to_the_release_or_keeps_the_earlier_build() {
    let none: Vec<String> = Vec::new();
    // Install: the project's release is tried.
    assert!(matches!(
        failed_build(PROJECT_CODE_BROKEN, false, false, &none),
        FailedBuild::TryRelease(_)
    ));
    // Update with the earlier build put back: that build stays, the release is not fetched.
    assert_eq!(
        failed_build(PROJECT_CODE_BROKEN, true, false, &none),
        FailedBuild::KeepOld
    );
    // The release was already looked for before the build: not twice.
    assert_eq!(
        failed_build(PROJECT_CODE_BROKEN, false, true, &none),
        FailedBuild::Stop
    );
    // A cause on this PC (the drive filled up, missing tools) tries the release too.
    assert!(matches!(
        failed_build("The drive is full", false, false, &none),
        FailedBuild::TryRelease(_)
    ));
    assert!(matches!(
        failed_build("The drive is full", true, false, &none),
        FailedBuild::TryRelease(_)
    ));
    // ...but not twice when it was looked for before the build.
    assert_eq!(
        failed_build("The drive is full", false, true, &none),
        FailedBuild::Stop
    );
    // Tauri's build missing its bundled files still tries the release, update or not.
    let tauri = vec!["resource path `x` doesn't exist".to_owned()];
    assert!(matches!(
        failed_build("cargo ended with exit code: 101", true, false, &tauri),
        FailedBuild::TryRelease(_)
    ));
}

#[cfg(test)]
#[test]
fn a_cargo_lock_left_behind_its_cargo_toml_is_told_from_cargos_refusal() {
    // #352: PercyScarlett's Cargo.lock still named its previous version.
    let log = vec![
        "error: cannot update the lock file C:\\x\\Cargo.lock because --locked was passed to prevent this".to_string(),
        "help: to generate the lock file without accessing the network, remove the --locked flag and use --offline instead.".to_string(),
    ];
    assert!(stale_lockfile(&log));
    assert!(!stale_lockfile(&[
        "error[E0308]: mismatched types".to_string()
    ]));
}

#[cfg(test)]
#[test]
fn a_download_after_a_network_error_is_tried_again_then_explained() {
    let job = Arc::new(Mutex::new(Job::default()));
    let ctx = Ctx::new(|| {});
    let tries = std::sync::atomic::AtomicUsize::new(0);
    // A command that prints a 504 and fails, as git does on a busy server (#191).
    let failing = || {
        tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                "echo fatal: The requested URL returned error: 504 1>&2 && exit 128",
            ]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                "echo 'fatal: The requested URL returned error: 504' >&2; exit 128",
            ]);
            c
        };
        c.stdin(Stdio::null());
        c
    };
    let started = Instant::now();
    let error = run_download_with(&job, &ctx, failing, || {}, &[0, 0]).unwrap_err();
    assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(error.contains("3 times"), "{error}");
    assert!(started.elapsed().as_secs() < 30);
    // A lasting error is not tried again.
    let lasting = || {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo fatal: repository not found 1>&2 && exit 128"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo 'fatal: repository not found' >&2; exit 128"]);
            c
        };
        c.stdin(Stdio::null());
        c
    };
    let error = run_download_with(&job, &ctx, lasting, || {}, &[0, 0]).unwrap_err();
    assert!(!error.contains("times"), "{error}");
    assert!(error.contains("no longer available"), "{error}");
    assert!(job.lock().unwrap().taken_down.is_none());
    // A DMCA takedown (#282): told plainly, tried once, and the project marked taken down.
    job.lock().unwrap().repo = Some("owner/gone".into());
    let tries = std::sync::atomic::AtomicUsize::new(0);
    let dmca = || {
        tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                "echo remote: Repository unavailable due to DMCA takedown. 1>&2 && echo fatal: The requested URL returned error: 403 1>&2 && exit 128",
            ]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                "echo 'remote: Repository unavailable due to DMCA takedown.' >&2; echo 'fatal: The requested URL returned error: 403' >&2; exit 128",
            ]);
            c
        };
        c.stdin(Stdio::null());
        c
    };
    let error = run_download_with(&job, &ctx, dmca, || {}, &[0, 0]).unwrap_err();
    assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(error, release::TAKEN_DOWN);
    assert!(!error.contains("exit code"), "{error}");
    assert_eq!(
        job.lock().unwrap().taken_down.as_deref(),
        Some("owner/gone")
    );
}

#[cfg(test)]
#[test]
fn a_certificate_git_cannot_check_is_tried_with_the_systems_store_then_explained() {
    // #360: "SSL certificate problem: unable to get local issuer certificate".
    let job = Arc::new(Mutex::new(Job::default()));
    let ctx = Ctx::new(|| {});
    let tries = std::sync::atomic::AtomicUsize::new(0);
    let failing = || {
        tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                "echo fatal: unable to access 'https://github.com/a/b.git/': SSL certificate problem: unable to get local issuer certificate 1>&2 && exit 128",
            ]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                "echo \"fatal: unable to access 'https://github.com/a/b.git/': SSL certificate problem: unable to get local issuer certificate\" >&2; exit 128",
            ]);
            c
        };
        c.stdin(Stdio::null());
        c
    };
    let error = run_download_with(&job, &ctx, failing, || {}, &[0, 0]).unwrap_err();
    // Once more with Windows' own store; not a network error, so not tried three times.
    let expected = if cfg!(windows) { 2 } else { 1 };
    assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), expected);
    assert!(error.contains("security certificate"), "{error}");
    assert!(!error.contains("exit code"), "{error}");
    if cfg!(windows) {
        let args: Vec<_> = tools::git()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .windows(2)
            .any(|w| w == ["-c", "http.sslBackend=schannel"]));
    }
}

#[test]
fn a_taken_down_download_marks_its_project_down() {
    let mut projects = vec![listed_project("Owner/Gone"), listed_project("owner/fine")];
    let gone = std::iter::once(project_key("owner/gone")).collect();
    mark_taken_down(&mut projects, &gone);
    assert_eq!(projects[0].listing.nuked.as_deref(), Some(TAKEN_DOWN_NOTE));
    assert!(projects[1].listing.nuked.is_none());
}

/// Deletes `p`'s download and build (and its shader cache); its saves stay.
/// Swaps the installed build with the previous one (the one before the last update).
fn rollback(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    save_protection: bool,
) -> Result<(), String> {
    if save_protection {
        backup_before_port_change(job, ctx, p, "rollback")?;
    }
    stage(job, ctx, msg_str!("Restoring the previous build"));
    previous::swap(&previous_dir(&p.repo), &built_file(&p.repo))
}

/// The folders a project's programs run from, where the controller bridge may have gone.
pub(crate) fn pad_bridge_roots(repo: &str) -> Vec<PathBuf> {
    vec![repo_dir(repo), target_dir(repo)]
}

fn uninstall(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project) -> Result<(), String> {
    if p.local_exe.is_some() {
        return Err("this build was not installed by VILauncher".into());
    }
    stage(job, ctx, msg_str!("Uninstalling"));
    crate::pad_bridge::remove_placed(&workspace(), &pad_bridge_roots(&p.repo));
    uninstall_release(job, p);
    let mut moved = false;
    for dir in [
        repo_dir(&p.repo),
        target_dir(&p.repo),
        project_cache(&p.repo),
    ] {
        if dir.exists() {
            job.lock()
                .unwrap()
                .log
                .push(format!("removing {}", dir.display()));
            ctx.request_repaint();
            // A build's folder holds tens of thousands of files, which Windows deletes slowly:
            // moved aside at once, it is deleted after the job, and the project is uninstalled now.
            // A folder link (a build found on this PC) is only unlinked, at once.
            if crate::platform::is_dir_link(&dir) {
                remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
            } else if move_to_trash(&dir).is_some() {
                moved = true;
            } else {
                remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
            }
        }
    }
    if moved {
        empty_trash_in_background();
    }
    Ok(())
}

/// Where uninstalled folders wait to be deleted: in the install folder, so moving one there is
/// a rename on the same drive.
fn trash_dir() -> PathBuf {
    workspace().join("trash")
}

/// Moves `dir` into the trash folder, stopping programs that run from it if the first try is
/// refused. None when it cannot be moved (another drive, a locked file): then it is deleted
/// where it is.
fn move_to_trash(dir: &Path) -> Option<PathBuf> {
    move_to_trash_in(&trash_dir(), dir)
}

fn move_to_trash_in(trash: &Path, dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(trash).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let name = dir.file_name()?.to_string_lossy();
    let kind = dir
        .parent()
        .and_then(Path::file_name)
        .map(|kind| kind.to_string_lossy().into_owned())
        .unwrap_or_default();
    let to = trash.join(format!("{kind}-{name}-{stamp}"));
    if std::fs::rename(dir, &to).is_ok() {
        return Some(to);
    }
    stop_programs_under(dir);
    std::fs::rename(dir, &to).ok().map(|()| to)
}

/// Deletes what is in the trash folder, on its own thread: what this uninstall moved there, or
/// what an earlier one left when the launcher closed before it was done.
pub(crate) fn empty_trash_in_background() {
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        // Folders moved in while it runs are taken on the next pass.
        loop {
            let entries: Vec<PathBuf> = std::fs::read_dir(trash_dir())
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect();
            if entries.is_empty() {
                break;
            }
            let mut removed = false;
            for path in entries {
                removed |= remove_tree_forcibly(&path, &|_| {}).is_ok();
            }
            if !removed {
                break;
            }
        }
        let _ = std::fs::remove_dir(trash_dir());
        RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

#[test]
fn an_uninstalled_folder_is_moved_aside_and_then_deleted() {
    let root = std::env::temp_dir().join(format!("vilauncher-trash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("target").join("owner_repo");
    std::fs::create_dir_all(dir.join("release")).unwrap();
    std::fs::write(dir.join("release").join("victory.exe"), b"MZ").unwrap();
    let to = move_to_trash_in(&root.join("trash"), &dir).unwrap();
    assert!(!dir.exists());
    assert!(to.starts_with(root.join("trash")));
    assert!(to
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("target-owner_repo-"));
    remove_tree_forcibly(&to, &|_| {}).unwrap();
    assert!(!to.exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// For a project a release's setup installed: its own uninstaller runs first, so the setup's
/// shortcuts and its entry in the system's list of programs go too. A failure is logged; the
/// folder is deleted after it either way.
fn uninstall_release(job: &Arc<Mutex<Job>>, p: &Project) {
    let target = target_dir(&p.repo);
    let Some(record) = release::read(&target) else {
        return;
    };
    let app = target.join(release::FOLDER).join("app");
    crate::platform::stop_programs_under(&app);
    let command = match record.kind {
        release::Kind::Setup => release::uninstaller(&app),
        release::Kind::Msi => {
            let package = target
                .join(release::FOLDER)
                .join("download")
                .join(&record.asset);
            package.is_file().then(|| {
                (
                    PathBuf::from("msiexec"),
                    format!("/x \"{}\" /passive /norestart", package.display()),
                )
            })
        }
        release::Kind::Zip
        | release::Kind::Program
        | release::Kind::Repo
        | release::Kind::Source => None,
    };
    if let Some((program, arguments)) = command {
        let line = match crate::platform::run_setup(&program, &arguments) {
            Ok(0) => format!("Ran the uninstaller of {}", record.asset),
            Ok(code) => format!(
                "The uninstaller of {} ended with exit code {code}",
                record.asset
            ),
            Err(error) => format!("Could not run the uninstaller of {}: {error}", record.asset),
        };
        job.lock().unwrap().log.push(line);
    }
}

/// Deletes `dir` even when a program still runs from it or its files are read-only (git's objects are, on Windows).
/// Each try stops the programs running from `dir`, clears read-only flags and deletes; it retries before giving up.
fn remove_tree_forcibly(dir: &Path, log: &dyn Fn(String)) -> Result<(), String> {
    // A folder link (a build found on this PC, find_builds.rs) points at the player's own
    // folder: only the link goes, never what is behind it, and nothing running there is stopped.
    if crate::platform::is_dir_link(dir) {
        log(format!(
            "removing the link {} (the folder it points to stays)",
            dir.display()
        ));
        return crate::platform::remove_dir_link(dir).map_err(|error| {
            msg!(
                "could not remove {path}: {error}",
                path = dir.display(),
                error = error
            )
        });
    }
    // Most folders go in one pass. Clearing read-only flags walks every file once more, so it
    // waits for a refusal (git's objects are read-only on Windows).
    if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
        return Ok(());
    }
    let mut last = None;
    for attempt in 1..=10u64 {
        stop_programs_under(dir);
        clear_read_only(dir);
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(_) if !dir.exists() => return Ok(()),
            Err(error) => {
                log(format!("still busy ({attempt}/10): {error}"));
                last = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(400 * attempt));
            }
        }
    }
    // Also the answer to Clear in Settings: Storage, so the window shows it translated.
    Err(msg!(
        "could not remove {path}: {error}",
        path = dir.display(),
        error = last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

#[test]
fn removing_a_found_build_removes_only_its_link() {
    let root = std::env::temp_dir().join(format!("vilauncher-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // The player's own checkout, with a read-only git object like a real one.
    let theirs = root.join("Downloads").join("CNF-Larp");
    std::fs::create_dir_all(theirs.join(".git").join("objects")).unwrap();
    std::fs::write(theirs.join("Cargo.toml"), b"[workspace]").unwrap();
    let object = theirs.join(".git").join("objects").join("pack.idx");
    std::fs::write(&object, b"object").unwrap();
    let mut perm = std::fs::metadata(&object).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&object, perm).unwrap();
    let link = root.join("workspace").join("repos").join("cnf");
    crate::platform::create_dir_link(&theirs, &link).unwrap();
    assert!(crate::platform::is_dir_link(&link) && link.join("Cargo.toml").is_file());
    assert!(!crate::platform::is_dir_link(&theirs));

    remove_tree_forcibly(&link, &|_| {}).unwrap();
    assert!(!link.exists() && !crate::platform::is_dir_link(&link));
    assert!(
        theirs.join("Cargo.toml").is_file(),
        "the player's folder must stay"
    );
    assert!(object.is_file(), "its git objects too");

    // Moved to the trash and emptied there (the old uninstall path): still only the link.
    crate::platform::create_dir_link(&theirs, &link).unwrap();
    let trashed = move_to_trash_in(&root.join("trash"), &link).unwrap();
    remove_tree_forcibly(&trashed, &|_| {}).unwrap();
    assert!(theirs.join("Cargo.toml").is_file() && object.is_file());

    clear_read_only(&root);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn uninstall_removes_read_only_files_too() {
    let root = std::env::temp_dir().join(format!("vilauncher-uninstall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let objects = root.join("repo").join(".git").join("objects");
    std::fs::create_dir_all(&objects).unwrap();
    let file = objects.join("pack.idx");
    std::fs::write(&file, b"object").unwrap();
    let mut perm = std::fs::metadata(&file).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&file, perm).unwrap();

    remove_tree_forcibly(&root.join("repo"), &|_| {}).unwrap();
    assert!(!root.join("repo").exists());
    std::fs::remove_dir_all(root).ok();
}

#[cfg(test)]
fn listed_project(repo: &str) -> Project {
    Project {
        custom: false,
        repo: repo.into(),
        ..test_project()
    }
}

#[test]
fn a_taken_down_or_missing_project_stays_in_the_list_marked_down() {
    // As VIPortLive lists them on 2026-12-01: a taken-down repo is also `missing`.
    let body = serde_json::json!({ "efforts": [
        { "repo": "owner/live", "name": "Live", "stats": { "missing": false } },
        { "repo": "owner/nuked", "name": "Nuked",
          "nuked": { "at": "2026-12-01", "note": "Disabled by a DMCA notice.", "show": true },
          "stats": { "missing": true, "archived": false } },
        { "repo": "owner/missing", "name": "Missing", "stats": { "missing": true } },
        { "repo": "owner/archived", "name": "Archived", "stats": { "archived": true } },
        { "repo": "owner/mirrored", "name": "Mirrored",
          "stats": { "missing": true, "missingStatus": 451 },
          "mirror": "git.example.org/github/owner--mirrored", "nuked": null },
    ]});
    let list = parse_list("VIPortLive", &body).unwrap();
    let note = |repo: &str| {
        list.iter()
            .find(|p| p.repo == repo)
            .map(|p| p.listing.nuked.clone())
    };
    assert_eq!(note("owner/live"), Some(None));
    assert_eq!(
        note("owner/nuked"),
        Some(Some("Disabled by a DMCA notice.".into()))
    );
    assert_eq!(note("owner/missing"), Some(Some(MISSING_NOTE.into())));
    // An archived repo still downloads, but the list leaves it out as before.
    assert_eq!(note("owner/archived"), None);
    // Gone from GitHub but mirrored: listed as available, cloned and linked from the mirror.
    assert_eq!(note("owner/mirrored"), Some(None));
    let mirrored = list.iter().find(|p| p.repo == "owner/mirrored").unwrap();
    let link = "https://git.example.org/github/owner--mirrored";
    assert_eq!(mirrored.listing.mirror.as_deref(), Some(link));
    assert_eq!(mirrored.clone_url(), link);
    assert_eq!(mirrored.web_url(), link);
    assert!(mirrored.off_github());
    // A download that found the GitHub repo gone does not mark a mirrored project down.
    let mut projects = vec![mirrored.clone()];
    let gone = [project_key("owner/mirrored")].into_iter().collect();
    mark_taken_down(&mut projects, &gone);
    assert!(projects[0].listing.nuked.is_none());
}

#[test]
fn an_installed_project_stays_when_the_list_drops_or_takes_it_down() {
    let installed = |repo: &str| repo != "owner/uninstalled";
    let list = [
        listed_project("owner/kept"),
        listed_project("owner/uninstalled"),
    ];
    // First look: only the installed one is kept, as the list has it.
    let first = keep_installed(&[], &list, installed);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].repo, "owner/kept");
    assert!(first[0].listing.nuked.is_none());
    // VIPortLive drops it: the copy stays, marked removed, so it can be played but not updated.
    let dropped = keep_installed(&first, &[], installed);
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].repo, "owner/kept");
    assert_eq!(dropped[0].listing.nuked.as_deref(), Some(REMOVED_NOTE));
    // It is listed again: the list's own entry replaces the copy.
    let back = keep_installed(&dropped, &[listed_project("owner/kept")], installed);
    assert_eq!(back.len(), 1);
    assert!(back[0].listing.nuked.is_none());
    // Uninstalled: nothing is kept any more.
    let gone = keep_installed(&dropped, &[], |_| false);
    assert!(gone.is_empty());
}

#[cfg(test)]
#[test]
fn activity_builds_are_read_in_rank_order() {
    let body = serde_json::json!({ "builds": [
        { "id": "b", "name": "Second", "rank": 2, "verified": false, "vendors": ["amd"],
          "summary": "Runs.", "benchmark": { "avgFps": 20.5 },
          "repo": { "url": "https://github.com/owner/second", "stars": 3, "eventsLast7d": 1 },
          "retiredAt": null, "url": "https://activity.wtf/builds/b" },
        { "id": "a", "name": "First", "rank": 1, "verified": true, "vendors": ["nvidia"],
          "summary": "", "benchmark": null,
          "repo": { "url": "https://github.com/owner/first", "stars": 42, "eventsLast7d": 3 },
          "retiredAt": null, "url": "https://activity.wtf/builds/a" },
        { "id": "old", "name": "Old", "rank": 3,
          "repo": { "url": "https://github.com/owner/old" },
          "retiredAt": "2026-12-01T00:00:00Z", "url": "https://activity.wtf/builds/old" },
        { "id": "norepo", "name": "No repo", "rank": 4, "repo": null, "retiredAt": null }
    ], "url": "https://activity.wtf/" });
    let list = parse_activity(&body).unwrap();
    let repos: Vec<&str> = list.iter().map(|p| p.repo.as_str()).collect();
    assert_eq!(repos, ["owner/first", "owner/second"]);
    assert!(list[0].verified);
    assert_eq!(list[0].gpu, ["nvidia"]);
    assert_eq!(list[0].fps, None);
    assert_eq!(list[1].fps, Some(20.5));
    assert_eq!(list[0].listing.stars, Some(42));
    let info = list[0].listing.activity.as_ref().unwrap();
    assert_eq!(info.id, "a");
    assert_eq!(info.events_7d, Some(3));
    assert_eq!(
        list[1]
            .listing
            .activity
            .as_ref()
            .unwrap()
            .bench_gpu
            .as_deref(),
        None
    );
    assert_eq!(
        list[0].listing.url.as_deref(),
        Some("https://activity.wtf/builds/a")
    );
    // A bare list is read too.
    let bare = serde_json::Value::Array(body["builds"].as_array().unwrap().clone());
    assert_eq!(parse_activity(&bare).unwrap().len(), 2);
    assert!(parse_activity(&serde_json::json!({ "error": "Missing key." })).is_err());
}

#[cfg(test)]
#[test]
fn takedowns_from_viportlive_are_laid_over_activity() {
    let activity = vec![
        Project {
            repo: "Owner/Ranked".into(),
            verified: true,
            fps: Some(30.0),
            ..test_project()
        },
        Project {
            repo: "owner/plain".into(),
            ..test_project()
        },
    ];
    let mut ranked = Project {
        repo: "owner/ranked".into(),
        branch: Some("dev".into()),
        render: Some(7.0),
        ..test_project()
    };
    ranked.listing.id = Some("ranked".into());
    ranked.listing.mirror = Some("https://codeberg.org/owner/ranked".into());
    let mut gone = Project {
        repo: "owner/gone".into(),
        ..test_project()
    };
    gone.listing.nuked = Some("Disabled by a DMCA notice.".into());
    let unlisted = Project {
        repo: "owner/unlisted".into(),
        ..test_project()
    };
    let list = merge_activity(activity, vec![unlisted, gone, ranked]);
    let repos: Vec<&str> = list.iter().map(|p| p.repo.as_str()).collect();
    assert_eq!(repos, ["Owner/Ranked", "owner/plain", "owner/gone"]);
    assert_eq!(list[0].branch.as_deref(), Some("dev"));
    assert_eq!(list[0].render, Some(7.0));
    assert_eq!(list[0].fps, Some(30.0));
    assert_eq!(list[0].listing.id.as_deref(), Some("ranked"));
    assert!(list[0].listing.mirror.is_some());
    assert!(list[1].listing.nuked.is_none());
    assert_eq!(
        list[2].listing.nuked.as_deref(),
        Some("Disabled by a DMCA notice.")
    );
}

#[cfg(test)]
fn test_project() -> Project {
    Project {
        listing: Listing::default(),
        name: "Test".into(),
        repo: "owner/test".into(),
        branch: None,
        gpu: Vec::new(),
        fps: None,
        render: None,
        verified: false,
        summary: String::new(),
        local_exe: None,
        archive_exe: None,
        download: None,
        custom: true,
        highlights: Vec::new(),
        blockers: Vec::new(),
    }
}

#[test]
fn auto_approve_goes_off_with_agent_access_or_developer_mode() {
    let mut s: Saved = serde_json::from_str(
        r#"{"developer_mode":true,"agent_access":true,"agent_runner_auto_approve":true}"#,
    )
    .unwrap();
    s.agent_gates_changed();
    assert!(s.agent_runner_auto_approve);
    s.agent_access = false;
    s.agent_gates_changed();
    assert!(!s.agent_runner_auto_approve);
    s.agent_access = true;
    s.agent_runner_auto_approve = true;
    s.developer_mode = false;
    // Agent access alone still counts as Developer mode (settings from before it existed).
    s.agent_gates_changed();
    assert!(s.agent_runner_auto_approve);
    s.agent_access = false;
    s.agent_gates_changed();
    assert!(!s.agent_runner_auto_approve);
    assert!(!Saved::default().agent_runner_auto_approve);
    crate::agent_runner::set_auto_approve(false);
}

#[test]
fn existing_settings_default_to_unprotected_saves() {
    let settings: Saved = serde_json::from_str(r#"{"agent_access":true}"#).unwrap();
    assert!(!settings.save_protection);
    assert!(!Saved::default().save_protection);
}

#[test]
fn build_changes_only_read_the_active_save_when_enabled() {
    // Install and shared save folders are process-wide settings.
    const CHILD: &str = "VILAUNCHER_TEST_SAVE_PROTECTION";
    if std::env::var_os(CHILD).is_none() {
        let root =
            std::env::temp_dir().join(format!("vilauncher-save-opt-in-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, &root)
            .args([
                "--exact",
                "launcher::build_changes_only_read_the_active_save_when_enabled",
                "--nocapture",
            ])
            .output()
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    set_install_dir(root.to_str().unwrap());
    let project = Project {
        repo: "archive://fixture".into(),
        ..test_project()
    };
    let data = project_data(&project.repo);
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("active-save"), b"invalid").unwrap();
    let ctx = Ctx::new(|| {});
    let job = Arc::new(Mutex::new(Job::default()));
    let mut launch = test_launch(root.join("no-game"));
    for enabled in [false, true] {
        launch.save_protection = enabled;
        let update = install(&job, &ctx, &project, true, &mut launch).unwrap_err();
        let revert = rollback(&job, &ctx, &project, enabled).unwrap_err();
        if enabled {
            assert!(update.contains("Invalid active save profile"), "{update}");
            assert_eq!(update, revert);
        } else {
            assert!(
                update.contains("imported source folder is missing"),
                "{update}"
            );
            assert_eq!(revert, "No previous build is kept for this project.");
        }
    }
    assert!(!root.join("checkpoints").exists());
}

#[cfg(test)]
fn test_launch(dir: PathBuf) -> Launch {
    Launch {
        save_protection: false,
        game_dir: dir,
        keep_game_settings: false,
        series_s: true,
        scale: 0.5,
        output: OutputResolution::Default,
        extra: String::new(),
        use_script_defaults: false,
        foxhound_preset: false,
        script_switches: false,
        fullscreen: false,
        warm_first: false,
        pipelines: false,
        ingame_bar: false,
        quit_hotkey: crate::quit_hotkey::Setting::default(),
        vicemods_preset: None,
        args: Vec::new(),
        program_args: Vec::new(),
        graphics: GraphicsSettings {
            series_s: true,
            render_scale: 0.5,
            fix_8gb: true,
            bright_shadows: true,
            fullscreen: false,
            output: OutputResolution::Default,
            memory: MemorySaver::Normal,
            runtime: Default::default(),
        },
        gpu_vendor: Some("nvidia"),
        hardware: Default::default(),
        vram_gb: None,
        fsr_dll: None,
        metalfx: None,
        log_history: false,
        verbose: false,
        diagnostics: false,
        found_exe: None,
    }
}

#[test]
fn the_game_folder_is_found_again_with_every_file() {
    let root = std::env::temp_dir().join(format!("vilauncher-find-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    for name in REQUIRED {
        std::fs::write(real.join(name), b"file").unwrap();
    }
    let mut launch = test_launch(root.clone());
    assert!(!game_files_ok(&launch.game_dir));
    fix_game_files(&mut launch, &|_| {}).unwrap();
    assert_eq!(launch.game_dir, real);
    assert!(game_files_ok(&launch.game_dir));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_partial_copy_does_not_hide_the_whole_game_folder() {
    // #213, #218, #240: a folder with the program but not every file came first and stopped
    // the search; the log now says which files the chosen folder lacks.
    let root = std::env::temp_dir().join(format!("vilauncher-partial-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let partial = root.join("a-partial");
    let real = root.join("b-real");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(partial.join(EXE_NAME), b"file").unwrap();
    for name in REQUIRED {
        std::fs::write(real.join(name), b"file").unwrap();
    }
    assert_eq!(missing_game_files(&real), Vec::<&str>::new());
    assert_eq!(missing_game_files(&partial).len(), REQUIRED.len() - 1);
    let mut launch = test_launch(partial.clone());
    let lines = Mutex::new(Vec::new());
    let error =
        fix_game_files_in(&mut launch, &[], &|line| lines.lock().unwrap().push(line)).unwrap_err();
    assert!(lines.lock().unwrap()[0].contains("shaders.rpf"));
    // Nothing whole was found: the message names the partial copy and what it lacks.
    assert!(error.contains(&partial.display().to_string()));
    assert!(error.contains("shaders.rpf"));
    let mut launch = test_launch(root.clone());
    fix_game_files(&mut launch, &|_| {}).unwrap();
    assert_eq!(launch.game_dir, real);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn with_no_game_folder_chosen_the_search_starts_at_home_and_the_drives() {
    // #365, #367, #368, #373: no folder chosen, and the log said "from  onwards".
    let home = PathBuf::from(if cfg!(windows) {
        r"C:\Users\me"
    } else {
        "/home/me"
    });
    let roots: Vec<PathBuf> = if cfg!(windows) {
        vec![r"C:\".into(), r"D:\".into(), r"c:\".into()]
    } else {
        vec![
            "/media/me/SSD".into(),
            "/mnt/games".into(),
            "/media/me/SSD/".into(),
        ]
    };
    let places = game_search_places(Path::new(""), Some(home.clone()), roots.clone());
    // The home folder first, then each drive once.
    assert_eq!(
        places,
        vec![home.clone(), roots[0].clone(), roots[1].clone()]
    );
    let line = game_search_start(Path::new(""), &places);
    assert!(line.starts_with("No game folder is chosen. Searching for the game files in "));
    assert!(line.contains(&home.display().to_string()));
    assert!(!line.contains(" onwards"));
    // A chosen folder is searched on its own first, not again among the places.
    let places = game_search_places(&home, Some(home.clone()), roots.clone());
    assert_eq!(places, vec![roots[0].clone(), roots[1].clone()]);
    let line = game_search_start(&home, &places);
    assert!(line.contains(&format!("from {} onwards, then in ", home.display())));
    // No home and no drive: said plainly, no empty list.
    assert!(game_search_places(Path::new(""), None, Vec::new()).is_empty());
    assert_eq!(
        game_search_start(Path::new(""), &[]),
        "No game folder is chosen and there is no drive to search."
    );
}

#[test]
fn same_folder_ignores_a_trailing_separator() {
    assert!(same_folder(Path::new("/home/me/"), Path::new("/home/me")));
    assert!(same_folder(Path::new("/"), Path::new("/")));
    assert!(!same_folder(Path::new(""), Path::new("")));
    assert!(!same_folder(Path::new("/home/me"), Path::new("/home/meg")));
    if cfg!(windows) {
        assert!(same_folder(
            Path::new(r"C:\Users\Me"),
            Path::new(r"c:\users\me\")
        ));
    }
}

#[test]
fn the_game_is_found_four_folders_down_in_a_searched_place() {
    // A copy unpacked as <home>/Downloads/<copy>/<title>: three folders down from the home
    // folder, four from a drive's root. The old three-level walk from the drives missed it.
    let root =
        std::env::temp_dir().join(format!("vilauncher-search-places-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let game = home.join("Downloads").join("copy").join("title");
    std::fs::create_dir_all(&game).unwrap();
    for name in REQUIRED {
        std::fs::write(game.join(name), b"file").unwrap();
    }
    let drive = root.join("drive");
    let partial = drive.join("a").join("b").join("c");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join(EXE_NAME), b"file").unwrap();
    let mut launch = test_launch(PathBuf::new());
    let lines = Mutex::new(Vec::new());
    fix_game_files_in(&mut launch, &[home.clone(), drive.clone()], &|line| {
        lines.lock().unwrap().push(line)
    })
    .unwrap();
    assert_eq!(launch.game_dir, game);
    assert!(lines.lock().unwrap()[0].starts_with("No game folder is chosen. Searching"));
    // Only the partial copy on the drive: named, with what it lacks.
    let mut launch = test_launch(PathBuf::new());
    let error = fix_game_files_in(&mut launch, std::slice::from_ref(&drive), &|_| {}).unwrap_err();
    assert!(error.contains(&partial.display().to_string()), "{error}");
    assert!(error.contains("MicrosoftGame.Config"), "{error}");
    // Nothing at all: where it looked, never an empty place.
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let error = fix_game_files_in(&mut launch, std::slice::from_ref(&empty), &|_| {}).unwrap_err();
    assert!(
        error.contains(&format!("was found in {}, 4 folders down", empty.display())),
        "{error}"
    );
    assert_eq!(
        fix_game_files_in(&mut launch, &[], &|_| {}).unwrap_err(),
        "There was no drive to search. Choose your game folder with Browse."
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_out_of_memory_fix_lowers_and_records_the_settings() {
    let job = Arc::new(Mutex::new(Job::default()));
    let p = test_project();
    let mut launch = test_launch(PathBuf::from("x"));
    launch.graphics.series_s = false;
    launch.graphics.fix_8gb = false;
    launch.graphics.render_scale = 0.75;
    launch.graphics.output = OutputResolution::P2160;
    launch.series_s = false;
    launch.scale = 0.75;
    launch.output = OutputResolution::P2160;

    fix_graphics(&job, &p, &mut launch, true).unwrap();
    assert_eq!(launch.graphics.render_scale, 0.25);
    assert!(launch.graphics.fix_8gb && launch.graphics.series_s);
    assert_eq!(launch.graphics.output, OutputResolution::P1080);
    assert!(launch.extra.contains("VICTORY_TEXTURE_DROP_MIPS"));
    let saved = job.lock().unwrap().adjusted_graphics.take();
    assert_eq!(saved.map(|(_, g)| g.render_scale), Some(0.25));
}

#[test]
fn a_repo_switch_replaces_a_players_value_and_keeps_other_lines() {
    let merged = merge_switches(
        "VICTORY_OTHER=1\nVICTORY_BVH_BUILDER=1\nVICTORY_LAST=2",
        &[("VICTORY_BVH_BUILDER".into(), "0".into())],
    );
    assert_eq!(
        merged,
        "VICTORY_OTHER=1\nVICTORY_BVH_BUILDER=0\nVICTORY_LAST=2"
    );
    assert!(merged.contains("VICTORY_OTHER=1"));
}

#[test]
fn a_broken_cache_is_deleted_and_checked() {
    let p = Project {
        repo: format!("test/broken-cache-{}", std::process::id()),
        ..test_project()
    };
    let dir = workspace().join("cache").join(slug(&p.repo));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pipelines")).unwrap();
    std::fs::write(dir.join("pipelines").join("host-pipelines.bin"), b"bad").unwrap();
    let job = Arc::new(Mutex::new(Job::default()));

    let done = fix_cache(&p, &job, Path::new("")).unwrap();
    assert!(done.contains("Deleted"));
    assert!(!dir.exists());
}

/// Clears the read-only flag on every file under `dir`, so it can be deleted.
/// Windows needs this for git's read-only objects; `set_readonly(false)` is only ever applied to our own folders.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_read_only(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                clear_read_only(&path);
            }
            let mut perm = meta.permissions();
            if perm.readonly() {
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(&path, perm);
            }
        }
    }
    if let Ok(meta) = std::fs::metadata(dir) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(dir, perm);
        }
    }
}

/// Ends every process whose program lives under `dir` (the game and the runner).
fn stop_programs_under(dir: &Path) {
    crate::platform::stop_programs_under(dir);
}

/// Checks a program can run here: a native or script file, with its execute
/// bit, not under quarantine. Fixes what it can and says what the player can
/// do when it cannot. A macOS `.app` bundle is handed back as it is.
fn runnable(path: PathBuf) -> Result<PathBuf, String> {
    let bundle = path.extension().is_some_and(|ext| ext == "app") && path.is_dir();
    if !bundle && !path.is_file() {
        return Err(format!(
            "{} is missing: install the build again.",
            path.display()
        ));
    }
    if !bundle {
        if crate::platform::binary_kind(&path) == crate::platform::Binary::Windows
            && cfg!(target_os = "macos")
            && crate::runner::current().is_none()
        {
            let program = path.display();
            return Err(msg!(
                "{program} is a Windows program. Choose a runner (CrossOver or Wine) in Settings under Windows builds on this Mac, or build the project from source on macOS."
            ));
        }
        if crate::platform::binary_kind(&path) == crate::platform::Binary::Windows
            && cfg!(target_os = "linux")
            && crate::runner::current().is_none()
        {
            return Err(crate::runner::NO_PROTON.to_owned());
        }
        crate::platform::make_executable(&path);
        if crate::platform::is_quarantined(&path) {
            crate::platform::clear_quarantine(&path);
            if crate::platform::is_quarantined(&path) {
                return Err(format!(
                    "macOS still holds {} in quarantine. Allow it in System Settings > Privacy & Security, or run: xattr -dr com.apple.quarantine \"{}\"",
                    path.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(path)
}

/// The program `p` runs with: its build (under whatever name the project gives it), or a
/// build already on this PC.
fn project_exe(p: &Project) -> Result<PathBuf, String> {
    let exe = p
        .archive_program()
        .or_else(|| p.local_exe.as_ref().map(PathBuf::from))
        .unwrap_or_else(|| installed_exe(&p.repo));
    if crate::platform::is_program(&exe) {
        Ok(exe)
    } else {
        Err("this project is not installed yet: press Install".into())
    }
}

/// The environment victory.exe runs with, the same for the warm-up and for
/// Play: the project's own env vars (from its scripts/play.ps1) first, then
/// the mode, its data and cache folders, and the player's switches.
/// The `VICTORY_OUTPUT` a start sends: the chosen output size, but none on Series S (see
/// [`victory_env`]), where the title keeps its own.
fn output_switch(l: &Launch) -> Option<String> {
    if l.series_s {
        return None;
    }
    l.output.dimensions()
}

#[cfg(test)]
#[test]
fn series_s_starts_keep_the_titles_output_size() {
    let mut l = test_launch(std::env::temp_dir());
    l.output = OutputResolution::P1440;
    l.series_s = true;
    assert_eq!(
        output_switch(&l),
        None,
        "#237: Series S with 2560x1440 stopped at start"
    );
    l.series_s = false;
    assert_eq!(output_switch(&l).as_deref(), Some("2560x1440"));
    l.output = OutputResolution::Default;
    assert_eq!(output_switch(&l), None);
}

fn victory_env(c: &mut Command, p: &Project, l: &Launch) {
    // A ZIP build's program, or one in the repo's own files: its folder and launch scripts.
    let shipped = p.archive_program().or_else(|| {
        release::read(&target_dir(&p.repo))
            .filter(|r| r.kind == release::Kind::Repo)
            .map(|_| installed_exe(&p.repo))
    });
    if let Some(program) = shipped {
        if let Some(directory) = program.parent() {
            c.current_dir(directory);
            if !l.use_script_defaults {
                for (key, value) in build_zip::launch_defaults(directory) {
                    c.env(key, value);
                }
                // A fork's own launch .bat (RAZDA4A XEN.bat) carries its tuned settings.
                for (key, value) in build_zip::batch_defaults(directory) {
                    c.env(key, value);
                }
            }
        }
    }
    // The game's folder is always named, so the runtime never has to guess it (the player's own VICTORY_ lines below still win).
    c.env("VICTORY_GAME_DIR", &l.game_dir);
    // Developer mode: a crash prints its whole backtrace into the log (the player's own lines still win).
    if l.verbose {
        c.env("RUST_BACKTRACE", "full");
    }
    if !l.use_script_defaults {
        for (k, v) in detect_launch_env(&repo_dir(&p.repo)) {
            c.env(&k, &v);
        }
    }
    if !l.keep_game_settings {
        if l.series_s {
            c.env("VICTORY_OWN_UPSCALER", "1");
            c.env("VICTORY_RENDER_SCALE", format!("{:.2}", l.scale));
        }
        // Not on Series S: the output-size patch was worked out on Series X, and on a Series S
        // start (victory-amd, RX 9070 XT, #237) the title stopped in its back-buffer setup 0.7 s
        // in with it; with the title's own output it played. Series S keeps the title's size.
        if let Some(size) = output_switch(l) {
            c.env("VICTORY_OUTPUT", size);
        }
    }
    let data = project_data(&p.repo);
    let _ = std::fs::create_dir_all(&data);
    c.env("VICTORY_DATA_DIR", &data);
    c.env("VICTORY_CACHE_DIR", run_cache(&p.repo, &l.game_dir));
    for line in l.extra.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            // KLBF Lab's own switches (KLBF_FPS_CAP, KLBF_DSTORAGE_CACHE_MB...) as well as VICTORY_ ones.
            if script_preset::has_switch_prefix(k) && k != script_preset::OWN_STARTER_ONLY {
                c.env(k, v.trim());
            }
        }
    }
    // `auto`, from whichever source, is refused by builds that know only `default` and the
    // model letters (#195); it is the default model.
    let preset = c
        .get_envs()
        .find(|(key, _)| *key == "VICTORY_DLSS_PRESET")
        .and_then(|(_, value)| value)
        .map(|value| value.to_string_lossy().into_owned());
    if let Some(fixed) = preset.as_deref().and_then(start_fixes::dlss_preset) {
        c.env("VICTORY_DLSS_PRESET", fixed);
    }
}

/// The F1 menu's file. The game writes it when a choice applies at the next Play; Neptune's own
/// launcher reads it the same way (`%LOCALAPPDATA%\ProjectNeptune\menu.txt`).
fn f1_menu_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        // On a Mac the game runs in a runner's bottle or prefix, and keeps the file there.
        .or_else(|| crate::runner::current().and_then(|runner| runner.local_app_data()))
        .map(|dir| dir.join("ProjectNeptune").join("menu.txt"))
}

fn f1_menu_text() -> Option<String> {
    std::fs::read_to_string(f1_menu_file()?).ok()
}

/// The `VICTORY_NAME=value` lines of the F1 menu's file, in order.
fn f1_menu_switches(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            let valid = name.starts_with("VICTORY_")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            valid.then(|| (name.to_string(), value.trim().to_string()))
        })
        .collect()
}

/// The RTX generation of a card's name (`NVIDIA GeForce RTX 4060` is 40); 0 when it names none.
fn rtx_generation(name: &str) -> u32 {
    let lower = name.to_ascii_lowercase();
    let Some(at) = lower.find("rtx") else {
        return 0;
    };
    if lower[..at]
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return 0;
    }
    let rest = lower[at + 3..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if rest[digits.len()..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return 0;
    }
    let b = digits.as_bytes();
    match b {
        [g @ b'2'..=b'9', b'0', b'5'..=b'9', b'0'] => u32::from(g - b'0') * 10,
        _ => 0,
    }
}

fn extra_sets(extra: &str, name: &str, value: &str) -> bool {
    extra.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(k, v)| k.trim() == name && v.trim() == value)
    })
}

/// Whether the player's lines name the switch `name`, with any value.
fn extra_names(extra: &str, name: &str) -> bool {
    extra
        .lines()
        .any(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == name))
}

/// The DLSS and frame-generation switches for one run, set the way Neptune's own launcher sets them:
/// the F1 menu's saved choice, only on NVIDIA RTX cards, with NVIDIA's files in `dir`. The player's own
/// Launch options that name these switches win (nothing is set then). Returns the switches and, for the
/// run's log, why any were left off.
fn streamline_switches(
    menu: &[(String, String)],
    extra: &str,
    gpus: &[(Option<&str>, String)],
    windows: bool,
    series_s: bool,
    metalfx: bool,
    dir: &Path,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut notes = Vec::new();
    let names_own = ["VICTORY_STREAMLINE_DIR", "VICTORY_DLSS", "VICTORY_FRAMEGEN"]
        .iter()
        .any(|name| {
            extra
                .lines()
                .any(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == *name))
        });
    if names_own {
        return (Vec::new(), notes);
    }
    let value = |name: &str| {
        menu.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let dlss = value("VICTORY_DLSS") == Some("1");
    let mut frames: u32 = if value("VICTORY_FRAMEGEN") == Some("1") {
        value("VICTORY_FRAMEGEN_X")
            .and_then(|x| x.trim().parse::<u32>().ok())
            .filter(|x| *x >= 2)
            .map_or(1, |x| (x - 1).min(5))
    } else {
        0
    };
    if !dlss && frames == 0 {
        return (Vec::new(), notes);
    }
    let gen = gpus
        .iter()
        .filter(|(vendor, _)| *vendor == Some("nvidia"))
        .map(|(_, name)| rtx_generation(name))
        .max()
        .unwrap_or(0);
    let mut why: Option<String> = None;
    if metalfx {
        // A Mac through a runner: its D3DMetal runs DLSS upscaling on MetalFX, on any Apple GPU.
        if frames > 0 {
            notes.push("frame generation does not run through MetalFX: off".into());
            frames = 0;
        }
        if !dlss {
            why = Some("nothing left to turn on".into());
        }
    } else if !windows {
        why = Some("NVIDIA's files are checked on Windows only".into());
    } else if gen < 20 {
        why = Some("no NVIDIA RTX card found".into());
    } else {
        if frames > 0 && gen < 40 {
            notes.push("frame generation needs an RTX 40 or 50 card: off".into());
            frames = 0;
        }
        if frames > 1 && gen < 50 {
            notes.push("more than 2x needs an RTX 50 card: 2x".into());
            frames = 1;
        }
        let draw_threads = extra_sets(extra, "VICTORY_THIN", "1")
            || extra_sets(extra, "VICTORY_ASYNC_SUBMIT", "1");
        if frames > 0 && !draw_threads {
            notes.push(
                "frame generation needs Extra draw threads (VICTORY_THIN=1 in Launch options): off"
                    .into(),
            );
            frames = 0;
        }
        if frames > 0 && !dlss && !series_s {
            notes.push("frame generation on Series X needs DLSS upscaling as well: off".into());
            frames = 0;
        }
        if frames == 0 && !dlss {
            why = Some("nothing left to turn on".into());
        }
    }
    if why.is_none() {
        let files = crate::streamline::needed(frames > 0, dlss);
        // The player's own folder on a Mac has no Windows signature check behind it: the files must be there.
        why = if metalfx {
            crate::streamline::present(dir, &files)
        } else {
            crate::streamline::missing(dir, &files)
        };
    }
    if let Some(why) = why {
        notes.push(format!("DLSS and frame generation off: {why}"));
        return (Vec::new(), notes);
    }
    let mut env = vec![(
        "VICTORY_STREAMLINE_DIR".to_string(),
        dir.display().to_string(),
    )];
    if frames > 0 {
        env.push(("VICTORY_FRAMEGEN".into(), "1".into()));
        env.push(("VICTORY_FRAMEGEN_FRAMES".into(), frames.to_string()));
        env.push(("VICTORY_FRAMEGEN_X".into(), (frames + 1).to_string()));
    }
    if dlss {
        env.push(("VICTORY_DLSS".into(), "1".into()));
        if let Some(mode) = value("VICTORY_DLSS_MODE") {
            env.push(("VICTORY_DLSS_MODE".into(), mode.to_string()));
        }
    }
    if metalfx {
        notes.push(format!(
            "DLSS upscaling through MetalFX, with the Streamline files in {}; the runner's DLSS setting must be on (in CrossOver: the bottle's DLSS)",
            dir.display()
        ));
        return (env, notes);
    }
    let frame_gen = if frames > 0 {
        format!("{}x", frames + 1)
    } else {
        "off".into()
    };
    notes.push(format!(
        "using NVIDIA's Streamline: DLSS upscaling {}, frame generation {frame_gen}, NVIDIA's files in {}",
        if dlss { "on" } else { "off" },
        dir.display()
    ));
    (env, notes)
}

/// Sets this run's Streamline switches on `c` from the F1 menu's file `menu` (see [`streamline_switches`]),
/// logs why any are off, and returns the names it set so the next start can clear them.
fn set_streamline_switches(
    c: &mut Command,
    job: &Arc<Mutex<Job>>,
    l: &Launch,
    menu: &str,
) -> Vec<String> {
    let dir = l
        .metalfx
        .clone()
        .unwrap_or_else(crate::streamline::default_dir);
    let (mut env, notes) = streamline_switches(
        &f1_menu_switches(menu),
        &l.extra,
        &l.hardware.gpus,
        l.hardware.windows,
        l.series_s,
        l.metalfx.is_some(),
        &dir,
    );
    // The FSR upscaler DLL (Settings › Graphics): only when DLSS upscaling is off, as in Neptune's launcher,
    // and not when the player's own Launch options name it. The runtime does not say when its DLL is
    // missing, so the launcher does.
    let dlss_on = env
        .iter()
        .any(|(name, value)| name == "VICTORY_DLSS" && value == "1")
        || extra_sets(&l.extra, "VICTORY_DLSS", "1");
    let names_fsr = l
        .extra
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(k, _)| k.trim() == "VICTORY_FSR_DLL");
    let mut notes = notes;
    if let Some(path) = l.fsr_dll.as_ref() {
        if names_fsr {
            // The player's own line wins.
        } else if dlss_on {
            notes.push("the FSR upscaler DLL is not used while DLSS upscaling is on".into());
        } else if path.is_file() {
            env.push(("VICTORY_FSR_DLL".into(), path.display().to_string()));
        } else {
            notes.push(format!(
                "the upscaler DLL {} is not there: the title's FidelityFX upscaler has no file this run",
                path.display()
            ));
        }
    }
    let mut j = job.lock().unwrap();
    for note in notes {
        j.log.push(note);
    }
    drop(j);
    env.into_iter()
        .map(|(name, value)| {
            c.env(&name, value);
            name
        })
        .collect()
}

/// Runs the game. When the F1 menu saves a choice that applies at the next Play, the game is
/// closed (it saves first) and started again, so the player does not have to restart it.
/// At most a few restarts in one Play. Each start gets the menu's current Streamline switches.
fn run_until_f1_restart(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    l: &Launch,
    spawned: impl Fn(u32),
) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    const RESTARTS_AT_MOST: u32 = 3;
    let mut restarts = 0;
    let mut set_here: Vec<String> = Vec::new();
    loop {
        let menu = f1_menu_text();
        let before = menu.clone();
        for name in set_here.drain(..) {
            c.env_remove(name);
        }
        set_here = set_streamline_switches(c, job, l, menu.as_deref().unwrap_or(""));
        let finished = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (job, finished, changed) = (job.clone(), finished.clone(), changed.clone());
            std::thread::spawn(move || {
                while !finished.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let pid = job.lock().unwrap().pid;
                    if let Some(pid) = pid {
                        if f1_menu_text() != before {
                            // Give the game time to finish writing the file, and check it still differs.
                            std::thread::sleep(std::time::Duration::from_millis(1500));
                            if finished.load(Ordering::Relaxed) || f1_menu_text() == before {
                                continue;
                            }
                            changed.store(true, Ordering::Relaxed);
                            job.lock().unwrap().ended_by_launcher = true;
                            crate::platform::stop_program(pid);
                            break;
                        }
                    }
                }
            })
        };
        let result = run_with(job, ctx, c, &spawned);
        // The process has exited: no pid is left for the watcher to end.
        job.lock().unwrap().pid = None;
        finished.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        // The exit was classified when the process ended (run_with_output). A mark the watcher
        // set after that (the game had already closed by itself) belongs to no start: it must not
        // make the next start's exit look like the launcher's.
        job.lock().unwrap().ended_by_launcher = false;
        let stopped = job.lock().unwrap().stopped;
        if !changed.load(Ordering::Relaxed) {
            return result;
        }
        // The launcher closed the game for the F1 menu: that is not a crash, so nothing is reported for it.
        if stopped || restarts >= RESTARTS_AT_MOST {
            return Ok(());
        }
        restarts += 1;
        // The session goes on: the next start adds to this Play's record (record_play_spawn).
        stage(
            job,
            ctx,
            msg_str!("Restarting the game to apply the F1 menu's choice"),
        );
    }
}

fn victory_help(exe: &Path, subcommand: &str) -> Option<String> {
    // Asked again for every check and start (through Wine or CrossOver on a Mac, seconds each):
    // one answer per program, subcommand and build of the file.
    type Key = (PathBuf, String, Option<std::time::SystemTime>, u64);
    static ANSWERS: std::sync::OnceLock<Mutex<std::collections::HashMap<Key, Option<String>>>> =
        std::sync::OnceLock::new();
    let meta = std::fs::metadata(exe).ok()?;
    let key = (
        exe.to_path_buf(),
        subcommand.to_owned(),
        meta.modified().ok(),
        meta.len(),
    );
    let answers = ANSWERS.get_or_init(Default::default);
    if let Some(answer) = answers.lock().unwrap().get(&key) {
        return answer.clone();
    }
    let answer = victory_help_uncached(exe, subcommand);
    answers.lock().unwrap().insert(key, answer.clone());
    answer
}

fn victory_help_uncached(exe: &Path, subcommand: &str) -> Option<String> {
    // A launcher's window (Vesper's VesperLauncher.exe) does not answer `--help`: it opens, and
    // this waited for the player to close it, with the window started without the launcher's
    // switches. A launcher is not a VIctory fork, so it is not asked.
    if exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(own_launcher::is_launcher_name)
    {
        return None;
    }
    let mut command = Command::new(exe);
    command.args([subcommand, "--help"]);
    crate::runner::adapt(&mut command);
    hide_window(&mut command);
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether a program is a VIctory fork under any name: it exports the Agility SDK symbols
/// and its `run` command answers `--help`. Only then is it started with `run`.
fn is_victory_fork(exe: &Path) -> bool {
    crate::diagnose::exe_names_agility(exe) && victory_help(exe, "run").is_some()
}

/// Some forks open their pipeline bookkeeping files even before the first game run.
fn prepare_pipeline_cache(command: &Command) -> Result<(), String> {
    let Some(cache) = command.get_envs().find_map(|(key, value)| {
        (key == "VICTORY_CACHE_DIR")
            .then_some(value)
            .flatten()
            .filter(|path| !path.is_empty())
    }) else {
        return Ok(());
    };
    let cache = Path::new(cache);
    let folder = command
        .get_current_dir()
        .unwrap_or(Path::new("."))
        .join(cache)
        .join("pipelines");
    std::fs::create_dir_all(&folder).map_err(|error| {
        format!(
            "Could not create the pipeline cache folder {}: {error}",
            folder.display()
        )
    })
}

#[cfg(test)]
#[test]
fn pipeline_warm_up_creates_the_configured_cache_on_first_use() {
    let root =
        std::env::temp_dir().join(format!("vilauncher-pipeline-cache-{}", std::process::id()));
    let mut command = Command::new("victory.exe");
    command
        .current_dir(&root)
        .env("VICTORY_CACHE_DIR", "custom cache");
    prepare_pipeline_cache(&command).unwrap();
    prepare_pipeline_cache(&command).unwrap();
    assert!(root.join("custom cache").join("pipelines").is_dir());
    std::fs::remove_dir(root.join("custom cache").join("pipelines")).unwrap();
    std::fs::remove_dir(root.join("custom cache")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[cfg(all(test, windows))]
#[test]
fn a_moved_game_folder_keeps_its_path_under_the_drive() {
    assert_eq!(
        folder_tail(Path::new(r"E:\Games\Scarlett")),
        Some(PathBuf::from(r"Games\Scarlett"))
    );
    assert_eq!(folder_tail(Path::new(r"E:\")), None);
    assert!(drive_connected(Path::new(r"C:\")));
    assert!(drive_connected(Path::new("relative")));
    assert_eq!(
        drive_connected(Path::new(r"Z:\Games\Scarlett")),
        Path::new(r"Z:\").exists()
    );
}

/// Makes sure a launch profile's program has its compiled replacement shaders: when none of
/// its places holds them and the profile's ready-made package is offered (launch_profile.rs,
/// `OFFER_PREBUILT`), downloads that package from the third party hosting it (never from the
/// launcher), checks its SHA-256 and unpacks only its `shader-replace` folder into the
/// launcher's folder for the build. The folder found, or why there is none.
fn ensure_replacements(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    profile: &crate::launch_profile::Profile,
    exe: &Path,
) -> Result<PathBuf, NoReplacements> {
    let others = replacement_places(&p.repo, profile);
    let found = profile.replacements_for(exe, &others);
    if let Some(found) = found
        .as_ref()
        .filter(|dir| crate::launch_profile::has_compiled_replacements(dir))
    {
        return Ok(found.clone());
    }
    let (Some(prebuilt), Some(dest)) = (profile.offered_prebuilt(), others.last()) else {
        return Err(NoReplacements::Missing(format!(
            "{} has no compiled replacement shaders, and no package to take them from",
            profile.id
        )));
    };
    if !cfg!(windows) {
        return Err(NoReplacements::Missing(format!(
            "{} is for Windows",
            prebuilt.asset
        )));
    }
    stage(
        job,
        ctx,
        msg_str!("Downloading the author's ready-made package"),
    );
    let url = prebuilt.url();
    job.lock().unwrap().log.push(format!(
        "This build has no compiled replacement shaders: downloading them in {} {} from {url}, its author's package hosted by a third party (not by VILauncher), checked against its SHA-256.",
        prebuilt.asset, prebuilt.tag
    ));
    let downloads = target_dir(&p.repo).join("download");
    std::fs::create_dir_all(&downloads)
        .map_err(|error| NoReplacements::Download(error.to_string()))?;
    let file = downloads.join(prebuilt.asset);
    let result = (|| {
        let response = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(30))
            .timeout_read(std::time::Duration::from_secs(120))
            .user_agent(crate::brand::USER_AGENT)
            .build()
            .get(&url)
            .call()
            .map_err(|error| {
                NoReplacements::Download(format!("Could not download {}: {error}", prebuilt.asset))
            })?;
        let digest = release::save(
            response,
            prebuilt.asset,
            None,
            4 * 1024 * 1024 * 1024,
            &file,
            &|line| {
                job.lock().unwrap().log.push(line);
                ctx.request_repaint();
            },
        )
        .map_err(NoReplacements::Download)?;
        if !crate::launch_profile::checksum_matches(prebuilt, &digest) {
            return Err(NoReplacements::Checksum(format!(
                "{} does not match its SHA-256 checksum (expected {}, got {digest}), so it was not used",
                prebuilt.asset, prebuilt.sha256
            )));
        }
        crate::launch_profile::install_replacements(prebuilt, &file, &digest, dest)
            .map_err(NoReplacements::Missing)
    })();
    let _ = std::fs::remove_file(&file);
    let count = result?;
    job.lock().unwrap().log.push(format!(
        "Put {count} files of the package's compiled replacement shaders in {}.",
        dest.display()
    ));
    Ok(dest.clone())
}

/// Why a launch profile's program has no compiled replacement shaders (`ensure_replacements`);
/// each holds the English reason for the log.
#[derive(Debug)]
enum NoReplacements {
    /// None was found and none could be taken from a package.
    Missing(String),
    /// The author's package could not be downloaded.
    Download(String),
    /// The package downloaded is not the one in the table (its SHA-256 differs).
    Checksum(String),
}

impl NoReplacements {
    fn reason(&self) -> &str {
        match self {
            Self::Missing(reason) | Self::Download(reason) | Self::Checksum(reason) => reason,
        }
    }

    /// The plain explanation Play stops with.
    fn explain(&self) -> String {
        match self {
            Self::Missing(_) => msg!("This build has no compiled replacement shaders (its shader-replace folder), so the game cannot start. The build makes them from the project's shaders folder with the shader compiler from the Windows SDK. Press Fix and verify, then Update to build it again. If its source has no shaders folder, only the project's makers can provide them."),
            Self::Download(_) => msg!("This build has no compiled replacement shaders, so the launcher tried to download them in their author's ready-made package, and the download failed. The game cannot start without them. Check the internet connection, then press Play again."),
            Self::Checksum(_) => msg!("This build has no compiled replacement shaders, so the launcher downloaded them in their author's ready-made package, but the file was not the expected one (its checksum differs), so it was not used. The game cannot start without them. Try again later; if it keeps happening, the launcher needs an update."),
        }
    }
}

/// The version a build is: its release's tag when it was installed from one, else the commit
/// (or tag) it was built from.
fn installed_version(repo: &str) -> Option<String> {
    release::read(&target_dir(repo))
        .filter(|r| r.kind != release::Kind::Repo)
        .map(|r| r.tag)
        .or_else(|| std::fs::read_to_string(built_file(repo)).ok())
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Where a launch profile's compiled replacement shaders may be besides the program's own
/// places: the launcher's target folder for the build, where `place_build_outputs` copies
/// them, the source's own `target`, where its build script writes them (CNF's
/// `target\shader-replace`, #375), and last where `ensure_replacements` unpacks the
/// author's package's (kept apart, so a sync of the build's own never empties it). The program looks only beside itself and two folders up
/// (`<install>\target\shader-replace`, shared by every build), so the launcher names the
/// folder it found in the profile's variable.
fn replacement_places(repo: &str, profile: &crate::launch_profile::Profile) -> Vec<PathBuf> {
    let Some((_, folder)) = profile.replacements else {
        return Vec::new();
    };
    let source = repo_dir(repo);
    let source = cargo_workspace(&source).unwrap_or(source);
    vec![
        target_dir(repo).join(folder),
        source.join("target").join(folder),
        target_dir(repo).join("package").join(folder),
    ]
}

/// The command for a runtime with a launch profile (launch_profile.rs, after XSEmu's larp
/// runner): its caches emptied when the version changed, a note when its first run will make
/// every pipeline, then the start its own launch script makes.
#[allow(clippy::too_many_arguments)]
fn profile_command(
    job: &Arc<Mutex<Job>>,
    profile: &crate::launch_profile::Profile,
    l: &Launch,
    exe: &Path,
    replacements: &[PathBuf],
    cache: &Path,
    data: &Path,
    version: Option<&str>,
    asks_itself: bool,
) -> Command {
    let say = |line: String| job.lock().unwrap().log.push(line);
    // `cache` is the launcher's own cache folder for this build (`run_cache`), never a driver's.
    if let Some(version) = version {
        match profile.clear_for_version(cache, version) {
            Ok(cleared) if !cleared.is_empty() => say(format!(
                "A new version of {}: emptied its old translated shaders and pipelines in {}.",
                profile.id,
                cache.display()
            )),
            Ok(_) => {}
            Err(error) => say(format!("Could not empty the old version's caches: {error}")),
        }
    }
    if profile.first_run(cache) {
        say("First run of this build: it holds the game at its menu, with a count across the top, while it makes about 58,000 pipelines (minutes to an hour, depending on the processor). Later runs reuse them, so keep the cache.".to_owned());
    }
    let folders = crate::launch_profile::Folders {
        cache,
        data,
        replacements,
    };
    let _ = std::fs::create_dir_all(cache);
    let _ = std::fs::create_dir_all(data);
    if profile.id == "larp" && !asks_itself {
        first_larp_settings(data, l, &say);
    }
    say(format!(
        "Starting {} as its own launch script does (launch profile {}).",
        exe.display(),
        profile.id
    ));
    profile.command(
        exe,
        &l.game_dir.join(EXE_NAME),
        l.series_s,
        l.vram_gb,
        l.graphics.runtime,
        &folders,
        &l.extra,
        &l.args,
    )
}

/// VILauncher Plus: a larp build's first start begins with the values recommended for this PC
/// (larp_settings.rs) instead of larp's defaults. Only when it has no settings file yet, so
/// nothing the player chose is changed, and only for a build that does not ask the player
/// itself at its first start (LarpCity's `recommend`).
fn first_larp_settings(data: &Path, l: &Launch, say: &dyn Fn(String)) {
    let path = data.join(crate::larp_settings::FILE);
    if path.exists() {
        return;
    }
    let pc = crate::larp_settings::Pc {
        vendor: l.gpu_vendor,
        gpu_name: l
            .hardware
            .gpus
            .iter()
            .find(|(vendor, _)| *vendor == l.gpu_vendor)
            .map(|(_, name)| name.clone()),
        vram_gb: l.vram_gb,
        screen: crate::platform::primary_screen(),
    };
    let Some(text) = crate::larp_settings::first_file(&pc) else {
        return;
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| crate::larp_settings::write(&path, &text));
    match written {
        Ok(()) => say(format!(
            "First start: the game's settings begin with the values recommended for this PC ({}).",
            crate::larp_settings::recommended(&pc)
                .iter()
                .map(|(key, value)| format!("{key} {value}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        Err(error) => say(format!("Could not write the recommended settings: {error}")),
    }
}

/// Whether the build's source makes its own recommendation at the first start (LarpCity's
/// `settings/recommend.rs`); a build without its source is taken to ask, so it is left alone.
fn larp_asks_itself(repo: &str) -> bool {
    let source = repo_dir(repo);
    let source = cargo_workspace(&source).unwrap_or(source);
    !source.is_dir()
        || source
            .join("crates/larp-hle/src/settings/recommend.rs")
            .is_file()
}

/// On a PC with more than one graphics chip (a laptop's processor graphics and its card),
/// asks the system to run the program about to start on the fast one, when the player has
/// not chosen for it (platform's `prefer_high_performance_gpu`; #381: started on Intel's
/// graphics, the game failed). Only a program the launcher installed, in its target folder.
fn prefer_main_gpu(job: &Arc<Mutex<Job>>, p: &Project, l: &Launch, exe: &Path) {
    if l.hardware.gpus.len() < 2 || !exe.starts_with(target_dir(&p.repo)) {
        return;
    }
    let line = match crate::platform::prefer_high_performance_gpu(exe) {
        Ok(false) => return,
        Ok(true) => "This PC has more than one graphics chip: set Windows' graphics choice for this program to High performance (Settings, System, Display, Graphics changes it).".to_owned(),
        Err(error) => format!("Could not set the program's graphics choice: {error}"),
    };
    job.lock().unwrap().log.push(line);
}

/// The log's line for a warm-up that failed before Play: the reason without its own full
/// stop, so the sentence ends with one.
fn warm_up_failed_line(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    format!("Warm-up failed: {reason}. Starting the game anyway.")
}

#[cfg(test)]
#[test]
fn a_failed_warm_up_is_logged_with_one_full_stop() {
    for reason in [
        "this build offers neither translate --cache nor shaders for shader warm-up",
        "This build offers neither translate --cache nor shaders for shader warm-up.",
    ] {
        let line = warm_up_failed_line(reason);
        assert!(!line.contains(".."), "{line}");
        assert!(
            line.ends_with("warm-up. Starting the game anyway."),
            "{line}"
        );
    }
}

/// Fills the same shader cache as Play, using the commands the installed fork exposes.
fn warm(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project, l: &Launch) -> Result<(), String> {
    place_build_outputs(job, p);
    if let Some(profile) = project_exe(p)
        .ok()
        .and_then(|exe| crate::launch_profile::for_program(&exe))
    {
        return Err(format!(
            "{} makes its shaders and pipelines itself on its first run, so the launcher's warm-up is not used for it",
            profile.id
        ));
    }
    let (exe, _) = crate::platform::program_for(&runnable(project_exe(p)?)?);
    let files: Vec<PathBuf> = WARM_FILES
        .iter()
        .map(|f| l.game_dir.join(f))
        .filter(|f| f.is_file())
        .collect();
    if files.is_empty() {
        return Err("the game files were not found: choose their folder in Settings".into());
    }
    let translate = victory_help(&exe, "translate");
    let supports_flag = |help: &str, flag: &str| help.split_whitespace().any(|word| word == flag);
    let translate_cache = translate
        .as_deref()
        .filter(|help| supports_flag(help, "--cache"));
    let mut commands = Vec::new();
    let mut shaders = Command::new(&exe);
    if let Some(help) = translate_cache {
        shaders.args(["translate", "--cache"]);
        if l.pipelines && supports_flag(help, "--pipelines") {
            shaders.arg("--pipelines");
        }
    } else if victory_help(&exe, "shaders").is_some() {
        shaders.arg("shaders");
    } else {
        return Err(
            "this build offers neither translate --cache nor shaders for shader warm-up".into(),
        );
    }
    shaders.args(&files);
    commands.push(shaders);
    if l.pipelines && !translate_cache.is_some_and(|help| supports_flag(help, "--pipelines")) {
        if victory_help(&exe, "warm").is_some_and(|help| supports_flag(&help, "--used")) {
            let mut pipelines = Command::new(&exe);
            pipelines.args(["warm", "--used"]);
            commands.push(pipelines);
        } else {
            job.lock().unwrap().log.push(
                "This build does not expose a supported pipeline warm-up. Warming shaders only."
                    .into(),
            );
        }
    }
    stage(
        job,
        ctx,
        if l.pipelines {
            msg_str!("Warming up shaders and pipelines (this can take hours)")
        } else {
            msg_str!("Warming up shaders (the first time takes minutes)")
        },
    );
    for mut command in commands {
        victory_env(&mut command, p, l);
        if command.get_args().next().is_some_and(|arg| arg == "warm") {
            prepare_pipeline_cache(&command)?;
        }
        job.lock().unwrap().stoppable = true;
        let began = std::time::Instant::now();
        let result = run_with(job, ctx, &mut command, |pid| {
            job.lock().unwrap().pid = Some(pid)
        });
        shader_prep_took(job, began);
        let stopped = {
            let mut j = job.lock().unwrap();
            j.stoppable = false;
            j.pid = None;
            j.stopped
        };
        if stopped {
            return Err("stopped".into());
        }
        result?;
    }
    Ok(())
}

/// The mark of the last translation ahead, in the project's cache: the [`shader_stamp`] it was made for.
const SHADERS_AHEAD_MARK: &str = "shaders-ahead.txt";
/// The pipelines runs wrote down (`VICTORY_PIPELINE_BOOK=1`), and the mark of the last `victory warm`
/// that made them, both in the cache's `pipelines` folder (where `victory warm` keeps its own files).
const PIPELINE_BOOK: &str = "known-pipelines.bin";
const PIPELINES_WARMED_MARK: &str = "warmed.txt";

/// The preparation KLBF Lab's play.ps1 does before each start, for any build that offers its commands:
/// the game's shaders translated ahead once per translator (`victory shaders`), then the pipelines earlier
/// runs wrote down made ahead into the driver's cache (`victory warm`), only when runs wrote down new ones.
/// Without it the game translates and compiles while it plays: stutter, and on KLBF Lab black screens.
/// A step that fails or is missing is logged and Play goes on; the player's Stop stops Play.
fn prepare_ahead(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &Launch,
    exe: &Path,
) -> Result<(), String> {
    let cache = run_cache(&p.repo, &l.game_dir);
    let rpf = l.game_dir.join("shaders.rpf");
    // The player's own warm-up (Settings) translated them already for this Play.
    if !l.warm_first && rpf.is_file() && victory_help(exe, "shaders").is_some() {
        let mut command = Command::new(exe);
        command.arg("shaders").arg(&rpf);
        victory_env(&mut command, p, l);
        let stamp = shader_stamp(exe, &command);
        let mark = cache.join(SHADERS_AHEAD_MARK);
        let have = std::fs::read_to_string(&mark).unwrap_or_default();
        if stamp.as_deref() != Some(have.trim()) {
            stage(
                job,
                ctx,
                msg_str!("Preparing the game's shaders for this build (once per build)"),
            );
            let began = std::time::Instant::now();
            let ran = run_stoppable(job, ctx, &mut command);
            shader_prep_took(job, began);
            match ran? {
                Ok(()) => {
                    if let Some(stamp) = stamp {
                        let _ = std::fs::create_dir_all(&cache);
                        let _ = std::fs::write(&mark, stamp);
                    }
                }
                Err(error) => job.lock().unwrap().log.push(format!(
                    "Translating the shaders ahead failed ({error}); they are translated while playing instead."
                )),
            }
        }
    }
    let pipelines = cache.join("pipelines");
    if warm_needed(
        &pipelines.join(PIPELINE_BOOK),
        &pipelines.join(PIPELINES_WARMED_MARK),
    ) && victory_help(exe, "warm").is_some()
    {
        stage(
            job,
            ctx,
            msg_str!("Preparing the pipelines of earlier runs (only new ones)"),
        );
        let mut command = Command::new(exe);
        command.arg("warm");
        victory_env(&mut command, p, l);
        prepare_pipeline_cache(&command)?;
        let began = std::time::Instant::now();
        let ran = run_stoppable(job, ctx, &mut command);
        shader_prep_took(job, began);
        match ran? {
            Ok(()) => {
                // Only its time counts (warm_needed).
                let _ = std::fs::write(pipelines.join(PIPELINES_WARMED_MARK), "warmed\n");
            }
            Err(error) => job.lock().unwrap().log.push(format!(
                "Making the pipelines ahead stopped early ({error}); the rest are made while playing."
            )),
        }
    }
    Ok(())
}

/// Adds the time since `began` to this Play's shader preparation (the benchmark's `shp`).
fn shader_prep_took(job: &Arc<Mutex<Job>>, began: std::time::Instant) {
    if let Some(telemetry) = job.lock().unwrap().telemetry.as_mut() {
        telemetry.add_shader_prep(began.elapsed().as_secs_f64());
    }
}

/// Runs `command` as a step the player may stop. The outer error is the player's Stop (Play ends
/// there); the inner one is the step's own failure.
fn run_stoppable(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    command: &mut Command,
) -> Result<Result<(), String>, String> {
    job.lock().unwrap().stoppable = true;
    let result = run_with(job, ctx, command, |pid| job.lock().unwrap().pid = Some(pid));
    let stopped = {
        let mut j = job.lock().unwrap();
        j.stoppable = false;
        j.pid = None;
        j.stopped
    };
    if stopped {
        return Err("stopped".into());
    }
    Ok(result)
}

/// What the translations ahead depend on, as KLBF Lab's play.ps1 keys them: the build's translator
/// (`victory shader-fingerprint` where the build has it, else the program's size and time), and the two
/// switches that change what is translated. `None` when the program cannot be read.
fn shader_stamp(exe: &Path, command: &Command) -> Option<String> {
    let translator = victory_output(exe, &["shader-fingerprint"])
        .map(|out| out.trim().to_owned())
        .filter(|id| {
            (1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map(|id| format!("translator|{id}"))
        .or_else(|| {
            let meta = std::fs::metadata(exe).ok()?;
            let modified = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(format!("{}|{}", meta.len(), modified.as_nanos()))
        })?;
    let switch = |name: &str| {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Some(format!(
        "{translator}|probe={}|rays={}",
        switch("VICTORY_PROBE_RAYS"),
        switch("VICTORY_BVH_BUILDER")
    ))
}

/// Whether `victory warm` has work: runs wrote down pipelines (`book`) after the last warm (`mark`).
fn warm_needed(book: &Path, mark: &Path) -> bool {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|meta| meta.modified());
    match (modified(book), modified(mark)) {
        (Err(_), _) => false,
        (Ok(_), Err(_)) => true,
        (Ok(book), Ok(mark)) => book > mark,
    }
}

/// The output of `exe args`, when it ran and succeeded. No window.
fn victory_output(exe: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null());
    crate::runner::adapt(&mut command);
    hide_window(&mut command);
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
#[test]
fn pipelines_are_made_ahead_only_after_runs_wrote_new_ones() {
    let dir = std::env::temp_dir().join(format!("vilauncher-warm-needed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (book, mark) = (dir.join(PIPELINE_BOOK), dir.join(PIPELINES_WARMED_MARK));
    assert!(!warm_needed(&book, &mark), "no book: nothing to make");
    std::fs::write(&book, b"1").unwrap();
    assert!(warm_needed(&book, &mark), "a book never warmed");
    std::fs::write(&mark, b"1").unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&mark)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert!(!warm_needed(&book, &mark), "warmed after the book");
    std::fs::File::options()
        .write(true)
        .open(&book)
        .unwrap()
        .set_modified(later + std::time::Duration::from_secs(60))
        .unwrap();
    assert!(warm_needed(&book, &mark), "runs wrote new pipelines since");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every required game file is in `dir`.
/// The game's program must be a Windows program, which starts with "MZ". A damaged copy, or
/// another file under the game's name, does not; the game's loader then fails with
/// "malformed image". Returns the message for the player when it does not. A missing file
/// is left to the file check.
fn game_program_problem(dir: &Path) -> Option<String> {
    let path = dir.join(EXE_NAME);
    let mut magic = [0u8; 2];
    let read = std::fs::File::open(&path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic));
    match read {
        Ok(()) if &magic == b"MZ" => None,
        Ok(()) => Some(format!(
            "The game's program {} is not a Windows program, so the game cannot load it. Copy the game files again from your own copy, then press Play.",
            path.display()
        )),
        // Listed in the folder but not readable (#320): the build would stop at once with
        // "reading …game_scarlett_master.exe" and exit code 1. A missing file is left to the
        // file check.
        Err(error) if path.is_file() => Some(game_program_unreadable(&path, &error)),
        Err(_) => None,
    }
}

/// The size of the graphics texture database in the retail game (larpcity/larp,
/// docs/setup-and-quickstart.md).
const TTDB_GRAPHICS_SIZE: u64 = 34_411_776;

/// What larp's makers found stops it in an incomplete game copy (larpcity/larp,
/// GPL-3.0-or-later, docs/troubleshooting-and-crashes.md): no `appdata0.rpf` beside the
/// game's program (a stop within a second, +0x2237178), or a `data\ttdb` folder without
/// `graphics\ttdb_graphics.ttpf` (a stop entering the world, +0x3e42541). The stop, if any,
/// and lines for the log: a database of another size, or no `data\ttdb` at all, is only
/// noted, as another version of the game may differ.
fn larp_game_folder_problem(dir: &Path) -> (Option<String>, Vec<String>) {
    let mut notes = Vec::new();
    if !dir.join(EXE_NAME).is_file() {
        // The file check names a missing program.
        return (None, notes);
    }
    if !dir.join("appdata0.rpf").is_file() {
        let renamed = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| {
                let lower = name.to_ascii_lowercase();
                lower.starts_with("appdata0") && lower.ends_with(".rpf")
            });
        let folder = dir.display();
        return (
            Some(match renamed {
                Some(name) => msg!(
                    "The game folder {folder} has {name} but no appdata0.rpf, so the game would stop within a second. Rename {name} to appdata0.rpf, then press Play."
                ),
                None => msg!(
                    "The game folder {folder} has no appdata0.rpf beside game_scarlett_master.exe, so the game would stop within a second. Choose the folder that holds the game's program together with its .rpf files, or copy appdata0.rpf from your own copy of the game, then press Play."
                ),
            }),
            notes,
        );
    }
    let ttdb = dir.join("data").join("ttdb");
    let graphics = ttdb.join("graphics").join("ttdb_graphics.ttpf");
    match std::fs::metadata(&graphics) {
        Ok(meta) if meta.len() != TTDB_GRAPHICS_SIZE => notes.push(format!(
            "{} is {} bytes, not the {TTDB_GRAPHICS_SIZE} of the retail game: if the game stops a few seconds after the title screen, copy it again from your own copy.",
            graphics.display(),
            meta.len()
        )),
        Ok(_) => {}
        Err(_) if ttdb.is_dir() => {
            let folder = dir.display();
            return (
                Some(msg!(
                    "The game folder {folder} has data\\ttdb but not data\\ttdb\\graphics\\ttdb_graphics.ttpf, so the game would stop as it enters the world. Copy that file from your own complete copy of the game into the same place, then press Play."
                )),
                notes,
            );
        }
        Err(_) => notes.push(format!(
            "{} was not found: if the game stops a few seconds after the title screen, the game copy is incomplete.",
            graphics.display()
        )),
    }
    (None, notes)
}

#[cfg(test)]
#[test]
fn an_incomplete_game_copy_is_named_before_larp_starts() {
    let dir = std::env::temp_dir().join(format!("vil-larp-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // No program: left to the file check.
    assert_eq!(larp_game_folder_problem(&dir), (None, vec![]));
    std::fs::write(dir.join(EXE_NAME), b"MZ").unwrap();
    // A renamed package is named.
    std::fs::write(dir.join("appdata0 (1).rpf"), b"x").unwrap();
    let (stop, _) = larp_game_folder_problem(&dir);
    assert!(stop.is_some_and(|stop| stop.contains("Rename appdata0 (1).rpf")));
    std::fs::remove_file(dir.join("appdata0 (1).rpf")).unwrap();
    let (stop, _) = larp_game_folder_problem(&dir);
    assert!(stop.is_some_and(|stop| stop.contains("no appdata0.rpf")));
    std::fs::write(dir.join("appdata0.rpf"), b"x").unwrap();
    // No ttdb folder at all: only noted.
    let (stop, notes) = larp_game_folder_problem(&dir);
    assert_eq!(stop, None);
    assert_eq!(notes.len(), 1);
    // A ttdb folder without the graphics database: stopped.
    std::fs::create_dir_all(dir.join("data/ttdb/graphics")).unwrap();
    let (stop, _) = larp_game_folder_problem(&dir);
    assert!(stop.is_some_and(|stop| stop.contains("ttdb_graphics.ttpf")));
    // Another size: only noted.
    std::fs::write(dir.join("data/ttdb/graphics/ttdb_graphics.ttpf"), b"short").unwrap();
    let (stop, notes) = larp_game_folder_problem(&dir);
    assert_eq!(stop, None);
    assert!(notes[0].contains("not the 34411776"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What to do when the game's program at `path` is listed but cannot be opened.
fn game_program_unreadable(path: &Path, error: &std::io::Error) -> String {
    let path = path.display();
    msg!(
        "The game's program {path} is in the game folder but cannot be opened ({error}), so the build cannot start the game. Copy the game files from your own copy into a folder of your own (a game installed by the Xbox app or the Microsoft Store keeps its files closed to other programs), choose that folder in Settings, then press Play."
    )
}

fn game_files_ok(dir: &Path) -> bool {
    missing_game_files(dir).is_empty()
}

/// The required game files `dir` lacks, for the log: which one is missing says whether the
/// copy is partial or another kind of package.
fn missing_game_files(dir: &Path) -> Vec<&'static str> {
    REQUIRED
        .iter()
        .copied()
        .filter(|name| !dir.join(name).is_file())
        .collect()
}

/// Finds the game folder again: in the chosen folder, under it, on another drive under
/// the same path, else in the home folder and on every drive. Accepts only a folder with
/// every file. With no folder chosen (#365, #367, #368, #373) the search starts at the home
/// folder and the drives.
fn fix_game_files(l: &mut Launch, log: &dyn Fn(String)) -> Result<String, String> {
    let places = game_search_places(
        &l.game_dir,
        crate::platform::home_folder(),
        crate::platform::game_search_roots(),
    );
    fix_game_files_in(l, &places, log)
}

/// [`fix_game_files`] searching `places` after the chosen folder.
fn fix_game_files_in(
    l: &mut Launch,
    places: &[PathBuf],
    log: &dyn Fn(String),
) -> Result<String, String> {
    let chosen = l.game_dir.clone();
    if chosen.is_dir() {
        let missing = missing_game_files(&chosen);
        if !missing.is_empty() {
            log(format!("Not in the chosen folder: {}.", missing.join(", ")));
        }
    }
    log(game_search_start(&chosen, places));
    let search = search_for_game(&chosen, places);
    if let Some(found) = search.complete {
        l.game_dir = found.clone();
        log(format!("Every required file is in {}.", found.display()));
        return Ok(format!(
            "Found the game in {} and checked every required file.",
            found.display()
        ));
    }
    Err(game_not_found(&search, places))
}

/// The log's line on where the search for the game looks.
fn game_search_start(chosen: &Path, places: &[PathBuf]) -> String {
    let chosen_text = chosen.display().to_string();
    match (chosen_text.is_empty(), places.is_empty()) {
        (true, true) => "No game folder is chosen and there is no drive to search.".to_string(),
        (true, false) => format!(
            "No game folder is chosen. Searching for the game files in {}, {GAME_SEARCH_DEPTH} folders down.",
            listed_places(places)
        ),
        (false, true) => format!("Searching for the game files from {chosen_text} onwards."),
        (false, false) => format!(
            "Searching for the game files from {chosen_text} onwards, then in {}, {GAME_SEARCH_DEPTH} folders down.",
            listed_places(places)
        ),
    }
}

/// Why the search found no game folder, and what to do.
fn game_not_found(search: &GameSearch, places: &[PathBuf]) -> String {
    if let Some((dir, missing)) = &search.partial {
        return format!(
            "The game's program is in {}, but that folder lacks {}. Copy every game file from your own copy into one folder, then choose it with Browse.",
            dir.display(),
            missing.join(", ")
        );
    }
    if places.is_empty() {
        return "There was no drive to search. Choose your game folder with Browse.".to_string();
    }
    format!(
        "No folder with every required game file ({EXE_NAME}, MicrosoftGame.Config and the .rpf archives) was found in {}, {GAME_SEARCH_DEPTH} folders down. Choose your game folder with Browse.",
        listed_places(places)
    )
}

/// Installs the missing build tools with the system's own installer and looks again.
fn install_missing_tools(job: &Arc<Mutex<Job>>, ctx: &Ctx) -> Result<(), String> {
    let mut have = tools::detect();
    if have.ready() {
        return Ok(());
    }
    // rustup is there but cargo does not answer: no default toolchain (#183, a Linux
    // distribution's rustup, #189) or a damaged one (#163). rustup repairs it; no installer.
    if have.cargo.is_none() && tools::rustup().is_some() {
        repair_rust_toolchain(job, ctx, None)?;
        have = tools::detect();
        if have.ready() {
            return Ok(());
        }
    }
    // Visual Studio is there without the C++ libraries or the Windows SDK (#268, #87):
    // its own installer adds them; winget would report the Build Tools as installed.
    if !have.clt {
        let missing = crate::platform::build_tools_missing();
        if !missing.is_empty() {
            job.lock().unwrap().log.push(format!(
                "The C++ build tools are missing: {}.",
                missing.join(", ")
            ));
        }
        if let Some((installer, arguments)) = crate::platform::build_tools_modify() {
            let failure = add_build_tools_parts(job, ctx, &installer, &arguments);
            have = tools::detect();
            if have.ready() {
                return Ok(());
            }
            // #342: only the C++ parts are missing and Visual Studio's own installer refused
            // to add them. winget cannot add parts to an installed Visual Studio either, so
            // its absence is not the reason: say what the installer's code means.
            if let Some(failure) = failure {
                if have.git.is_some() && have.cargo.is_some() {
                    return Err(failure);
                }
            }
        }
    }
    let steps = tools::install_steps(&have);
    if steps.is_empty() && cfg!(all(unix, not(target_os = "macos"))) {
        return Err(tools::LINUX_PACKAGES_HINT.to_string());
    }
    if !tools::has_manager() {
        return Err(install_by_hand());
    }
    for step in steps {
        let what = step.what;
        stage(job, ctx, &msg!("Installing {what} (this can take a while)"));
        if step.program == "winget" {
            install_with_winget(job, ctx, what, &step.args)?;
            if what == tools::BUILD_TOOLS {
                add_cpp_tools_to_visual_studio(job, ctx);
            }
            continue;
        }
        let mut c = Command::new(step.program);
        c.args(&step.args);
        if let Err(error) = run(job, ctx, &mut c) {
            // `xcode-select --install` refuses when it thinks the tools are there (a
            // Command Line Tools folder left by an old or moved Xcode): no window opens.
            if !step.opens_installer {
                return Err(format!("{what}: {error}"));
            }
            if !tools::wait_until_installed(what, 5) {
                return Err(format!(
                    "{what}: the installer did not start ({error}). In Terminal run `sudo xcode-select --reset`, then `xcode-select --install`, finish Apple's installer and press Install again."
                ));
            }
            continue;
        }
        if step.opens_installer {
            // Apple's installer returns at once and asks the player in its own window;
            // wait for the tools to answer rather than for the command.
            stage(
                job,
                ctx,
                msg_str!("Waiting for the Command Line Tools installer"),
            );
            if !tools::wait_until_installed(what, 900) {
                return Err(msg!(
                    "the {what} installer was not finished (its window may still be open). Run Install missing tools again when it is."
                ));
            }
        }
    }
    // Rustup can be present while its stable toolchain is not, and then cargo never appears.
    if tools::detect().cargo.is_none() && tools::rustup().is_some() {
        repair_rust_toolchain(job, ctx, None)?;
    }
    // Every installer ran and Visual Studio still lacks a part (winget says the Build Tools are
    // installed, #303): name the parts, so the player can add them in its installer.
    let missing = crate::platform::build_tools_missing();
    if !missing.is_empty() && !tools::detect().clt {
        let parts = missing.join(", ");
        return Err(msg!(
            "The C++ build tools are still missing {parts}. Open the Visual Studio Installer, press Modify on your Visual Studio, add them under Individual components, then press Install missing tools again."
        ));
    }
    // On Linux the launcher installs only Rust (with curl or wget); Git and the C
    // compiler need the system's package manager, so say what to run when a tool is
    // still missing.
    if cfg!(all(unix, not(target_os = "macos"))) {
        let now = tools::detect();
        if !now.ready() {
            return Err(tools::LINUX_PACKAGES_HINT.to_string());
        }
    }
    Ok(())
}

/// Adds the missing C++ tools to the Visual Studio install on this PC with its own installer
/// (Windows asks for permission). A failure is logged and returned as what to do; the
/// look-again decides.
fn add_build_tools_parts(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    installer: &Path,
    arguments: &str,
) -> Option<String> {
    let what = tools::BUILD_TOOLS;
    stage(job, ctx, &msg!("Installing {what} (this can take a while)"));
    job.lock().unwrap().log.push(format!(
        "Visual Studio is installed without the C++ libraries or the Windows SDK; adding them: {} {arguments}",
        installer.display()
    ));
    match crate::platform::run_setup(installer, arguments) {
        // 3010: done, a restart of Windows is needed to finish.
        Ok(0 | 3010) => {
            // The installer can hand the work to its own window and return first.
            if !tools::wait_until_installed(what, 600) {
                job.lock().unwrap().log.push(
                    "The Visual Studio Installer finished, but the C++ libraries or the Windows SDK are still missing.".into(),
                );
            }
            None
        }
        Ok(code) => {
            job.lock().unwrap().log.push(format!(
                "The Visual Studio Installer ended with code {code}."
            ));
            Some(vs_installer_failure(code))
        }
        Err(error) => {
            job.lock().unwrap().log.push(format!(
                "Could not start the Visual Studio Installer: {error}"
            ));
            None
        }
    }
}

/// What the Visual Studio Installer's exit code means for the player, by Microsoft's table
/// (learn.microsoft.com/visualstudio/install/use-command-line-parameters-to-install-visual-studio,
/// "Error codes"). 5007 is "Operation was blocked - the computer does not meet the
/// requirements" (#342).
fn vs_installer_failure(code: i32) -> String {
    let reason = match code {
        5007 => msg_str!(
            "it refused the change because this PC does not meet one of its requirements (a restart Windows is still waiting for can cause this). Restart Windows, then press Fix and verify again. If it refuses again, open the Visual Studio Installer and press Modify on your Visual Studio: it shows what is missing."
        ),
        1001 => msg_str!(
            "the Visual Studio Installer is already open. Close it, then press Fix and verify again."
        ),
        1003 | 8006 => msg_str!(
            "Visual Studio is open. Close it, then press Fix and verify again."
        ),
        1618 => msg_str!(
            "another installation is running. Let it finish (or restart Windows), then press Fix and verify again."
        ),
        740 | 1602 | 5004 | -1073741510 => msg_str!(
            "the change was cancelled, or Windows' permission prompt was declined. Press Fix and verify again and choose Yes when Windows asks."
        ),
        8010 => msg_str!(
            "this version of Windows is not supported by that Visual Studio. Update Windows, then press Fix and verify again."
        ),
        -1073720687 => msg_str!(
            "it could not reach Microsoft's servers. Check the internet connection, then press Fix and verify again."
        ),
        _ => msg_str!(
            "open the Visual Studio Installer, press Modify on your Visual Studio, add Desktop development with C++, then press Fix and verify again. Its logs (dd_setup files in %TEMP%) say what failed."
        ),
    };
    msg!("The Visual Studio Installer could not add the C++ build tools (code {code}): {reason}")
}

#[test]
fn the_visual_studio_installers_codes_say_what_to_do() {
    // #342: "The Visual Studio Installer ended with code 5007." was followed by "winget is
    // not on this PC", which was not why the C++ parts stayed missing.
    let blocked = vs_installer_failure(5007);
    assert!(blocked.contains("code 5007"));
    assert!(blocked.contains("Restart Windows"));
    assert!(!blocked.contains("winget"));
    assert!(vs_installer_failure(8006).contains("Visual Studio is open"));
    assert!(vs_installer_failure(1618).contains("another installation"));
    assert!(vs_installer_failure(1).contains("dd_setup"));
}

/// One winget install. "Already installed" and "restart to finish" are not failures (the
/// look-again decides); a refused permission prompt or a busy Windows Installer stops with
/// what to do; anything else refreshes winget's package list and tries once more.
fn install_with_winget(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    what: &str,
    args: &[String],
) -> Result<(), String> {
    let log = |line: String| job.lock().unwrap().log.push(line);
    let settled = |error: &str| -> Option<Result<(), String>> {
        use tools::WingetOutcome::*;
        match tools::winget_outcome(error) {
            AlreadyInstalled => {
                log(format!("{what} is already installed; checking it."));
                Some(Ok(()))
            }
            RestartToFinish => {
                log(format!(
                    "{what} is installed; Windows asks for a restart to finish ({error})."
                ));
                Some(Ok(()))
            }
            Cancelled => Some(Err(format!(
                "{what}: the install was cancelled, or Windows' permission prompt was declined ({error}). Press Install again and choose Yes when Windows asks."
            ))),
            Blocked => Some(Err(format!(
                "{what}: another installation is running, or Windows needs a restart first ({error}). Let it finish (or restart Windows), then press Install again."
            ))),
            Failed => None,
        }
    };
    let mut c = Command::new("winget");
    c.args(args);
    let error = match run(job, ctx, &mut c) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if let Some(result) = settled(&error) {
        return result;
    }
    log(format!("{what}: winget failed ({error}); retrying once."));
    stage(
        job,
        ctx,
        "Resetting winget's package list, then trying again",
    );
    // `source update` needs no administrator; `source reset` does, so it is the fallback.
    let mut update = Command::new("winget");
    update.args(["source", "update"]);
    if run(job, ctx, &mut update).is_err() {
        let mut reset = Command::new("winget");
        reset.args(["source", "reset", "--force"]);
        let _ = run(job, ctx, &mut reset);
    }
    let mut again = Command::new("winget");
    again.args(args);
    let error = match run(job, ctx, &mut again) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    settled(&error).unwrap_or_else(|| {
        Err(format!(
            "{what}: {error}. Install {what} by hand from {} and press Fix again.",
            tools::manual_install_page(what)
        ))
    })
}

/// Adds the C++ tools and the Windows SDK to a Visual Studio install that is already there,
/// when winget's install left them missing: winget only answers "no newer version" for an
/// installed Build Tools and never adds the components (#87, #208). Nothing happens without
/// a Visual Studio install (and off Windows).
fn add_cpp_tools_to_visual_studio(job: &Arc<Mutex<Job>>, ctx: &Ctx) {
    if crate::platform::build_tools_installed() {
        return;
    }
    if let Some((installer, arguments)) = crate::platform::build_tools_modify() {
        let _ = add_build_tools_parts(job, ctx, &installer, &arguments);
    }
}

/// What to install by hand, on this system.
fn install_by_hand() -> String {
    #[cfg(windows)]
    {
        "winget (the Windows package manager) is not on this PC. Install them by hand: git-scm.com, rustup.rs and the Visual Studio Build Tools (Desktop development with C++).".into()
    }
    #[cfg(target_os = "macos")]
    {
        "Install them by hand: `xcode-select --install` in Terminal, then GitHub Desktop or Homebrew's git, then rustup from rustup.rs.".into()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        tools::LINUX_PACKAGES_HINT.into()
    }
}

fn fix_tools(job: &Arc<Mutex<Job>>, ctx: &Ctx) -> Result<String, String> {
    install_missing_tools(job, ctx)?;
    let have = tools::detect();
    if have.ready() {
        Ok(format!(
            "Git, Rust and the {} are installed and answer{}. The installed git is {}.",
            tools::BUILD_TOOLS,
            if cfg!(windows) { "" } else { " on this Mac" },
            tools::git_version().unwrap_or_else(|| "git".into())
        ))
    } else {
        let missing = have.missing();
        Err(format!(
            "these tools still do not answer: {}. {}",
            missing.join(", "),
            tools::by_hand_hint(&missing)
        ))
    }
}

fn fix_build(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<String, String> {
    if project_exe(p).is_ok() {
        return Ok("The build and its program are still there.".into());
    }
    stage(job, ctx, msg_str!("Rebuilding the missing program"));
    install(job, ctx, p, project_installed(&p.repo), l)?;
    // The build just ran, so a missing program is not "not installed": the file is gone
    // (antivirus often removes a new program) or the build left it elsewhere.
    let expected = installed_exe(&p.repo);
    let found = project_exe(p).map_err(|_| {
        format!(
            "The build finished, but its program is not at {}. Check whether antivirus removed it, then press Fix and verify again.",
            expected.display()
        )
    })?;
    // A release's program is a finished app: started with --version, it would open.
    if release::read(&target_dir(&p.repo)).is_some() {
        return Ok(format!(
            "Installed again from its release: {}.",
            found.display()
        ));
    }
    let (exe, _) = crate::platform::program_for(&found);
    let mut c = Command::new(&exe);
    c.arg("--version");
    hide_window(&mut c);
    let answers = c.output().is_ok_and(|out| out.status.success());
    if !answers {
        return Err(format!(
            "{} was rebuilt but did not answer --version.",
            exe.display()
        ));
    }
    Ok(format!(
        "Rebuilt and checked that {} answers.",
        exe.display()
    ))
}

/// Sets the NVIDIA driver's shader heap for a launch profile's program, as larp's setup guide
/// and its `2-Fix-NVIDIA-ShaderHeap-RunAsAdmin.bat` do (larpcity/larp, GPL-3.0-or-later): the
/// driver's default 512 MB heap fills right after the loading screen and the device is
/// removed (0x887A0005). Runs `<program> nv-profile --mb <2048 from 12 GB, else 1024>` through
/// Windows' administrator prompt, then reads the setting back without it. Windows and NVIDIA
/// cards only; a build without the subcommand is told apart.
fn shader_heap_job(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &Launch,
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Setting the NVIDIA shader heap"));
    if !cfg!(windows) {
        return Err(msg!("The NVIDIA shader heap is set on Windows only."));
    }
    if !l
        .hardware
        .gpus
        .iter()
        .any(|(vendor, _)| *vendor == Some("nvidia"))
    {
        return Err(msg!(
            "This PC has no NVIDIA graphics card, so there is no NVIDIA shader heap to set."
        ));
    }
    let exe = project_exe(p)?;
    let Some(subcommand) =
        crate::launch_profile::for_program(&exe).and_then(|profile| profile.shader_heap_command)
    else {
        return Err(msg!(
            "This build has no command that sets the NVIDIA shader heap."
        ));
    };
    if victory_help(&exe, subcommand).is_none() {
        return Err(msg!("This build of larp has no nv-profile command, which sets the NVIDIA shader heap. Update it to a newer version, then try again."));
    }
    let mb = crate::launch_profile::Profile::shader_heap_mb(l.vram_gb);
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut c = Command::new(&exe);
    c.args([subcommand, "--mb", &mb.to_string()])
        .current_dir(&dir);
    job.lock().unwrap().log.push(format!(
        "Setting the NVIDIA driver's shader heap for {} to {mb} MB ({} {subcommand} --mb {mb}), through Windows' administrator prompt.",
        exe.display(),
        exe.file_name().unwrap_or_default().to_string_lossy()
    ));
    let status = crate::platform::run_elevated(&c, |_| {})
        .map_err(|error| format!("could not start {} as administrator: {error}", exe.display()))?
        .ok_or_else(|| {
            msg!("Setting the NVIDIA shader heap needs administrator rights, and Windows' prompt was answered No, so nothing was changed.")
        })?;
    if !status.success() {
        return Err(format!("{subcommand} --mb {mb} ended with {status}"));
    }
    // Read back, without administrator rights.
    let mut check = Command::new(&exe);
    check.arg(subcommand).current_dir(&dir);
    hide_window(&mut check);
    match check.output() {
        Ok(out) => {
            let mut j = job.lock().unwrap();
            j.log.extend(
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .chain(String::from_utf8_lossy(&out.stderr).lines())
                    .map(str::trim_end)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned),
            );
        }
        Err(error) => job
            .lock()
            .unwrap()
            .log
            .push(format!("Could not read the setting back: {error}")),
    }
    job.lock().unwrap().log.push(format!(
        "The NVIDIA shader heap for {} is set to {mb} MB.",
        exe.display()
    ));
    Ok(())
}

/// The opt-in "Clear shader cache": the one fix the player asked for, run through the
/// same step as Fix and verify (`apply_finding`), so its log and result read the same.
fn clear_shader_cache_job(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Clearing the shader cache"));
    // The fix does not need the program; a missing one is passed as an empty path.
    let exe = project_exe(p).unwrap_or_default();
    let finding = diagnose::Finding {
        title: "The player asked to clear the shader cache.".to_string(),
        detail: "Deletes what is inside the project's cache folder and checks that it is empty; the next Play fills it again.".to_string(),
        fix: Some(diagnose::FIX_CLEAR_SHADER_CACHE),
        heavy: false,
        data: None,
        advice: None,
    };
    apply_finding(job, ctx, p, l, &exe, &finding).map(|_| ())
}

/// Clears the project's shader cache folder (the one `VICTORY_CACHE_DIR` names) and checks it.
fn clear_shader_cache(p: &Project) -> Result<String, String> {
    let root = cache_root();
    let dir = project_cache(&p.repo);
    let bytes = crate::shader_cache::clear(&root, &dir)?;
    Ok(format!(
        "Cleared {:.1} MB from {} and checked it is empty; the next Play fills it again.",
        bytes as f64 / 1_000_000.0,
        dir.display()
    ))
}

fn fix_cache(p: &Project, job: &Arc<Mutex<Job>>, game_dir: &Path) -> Result<String, String> {
    let dir = run_cache(&p.repo, game_dir);
    if !dir.exists() {
        return Ok("The cache folder was already gone.".into());
    }
    remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
    if dir.exists() && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{} is still not empty.", dir.display()));
    }
    Ok(format!(
        "Deleted {}; it is rebuilt on the next Play.",
        dir.display()
    ))
}

/// Deletes the program images the build keeps in its cache folder (`images\`, #370) and checks
/// they are gone; the shaders beside them stay. The next Play writes the image again.
fn fix_image_cache(cache: &Path, job: &Arc<Mutex<Job>>) -> Result<String, String> {
    let dir = cache.join("images");
    if !dir.exists() {
        return Ok("The cached program image was already gone.".into());
    }
    remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
    if dir.exists() && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{} is still not empty.", dir.display()));
    }
    Ok(format!(
        "Deleted {}; the shader cache stays, and the next Play makes the image again.",
        dir.display()
    ))
}

#[cfg(test)]
#[test]
fn the_image_cache_fix_keeps_the_shaders() {
    let cache = std::env::temp_dir().join(format!("vil-image-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::create_dir_all(cache.join("images")).unwrap();
    std::fs::write(cache.join("images").join("victory-image-1.dll"), b"MZ").unwrap();
    std::fs::write(cache.join("pipelines.bin"), b"x").unwrap();
    let job = Arc::new(Mutex::new(Job::default()));
    let done = fix_image_cache(&cache, &job).unwrap();
    assert!(done.contains("Deleted"), "{done}");
    assert!(!cache.join("images").exists());
    assert!(cache.join("pipelines.bin").exists());
    assert!(fix_image_cache(&cache, &job)
        .unwrap()
        .contains("already gone"));
    std::fs::remove_dir_all(&cache).unwrap();
}

/// Clears macOS's quarantine flag from the build and checks it is gone.
fn fix_quarantine(exe: &Path) -> Result<String, String> {
    if !crate::platform::is_quarantined(exe) {
        return Ok(format!("{} is no longer in quarantine.", exe.display()));
    }
    crate::platform::clear_quarantine(exe);
    if crate::platform::is_quarantined(exe) {
        return Err(format!(
            "{} is still in quarantine. Allow it in System Settings > Privacy & Security, or run: xattr -dr com.apple.quarantine \"{}\"",
            exe.display(),
            exe.display()
        ));
    }
    Ok(format!(
        "Cleared the quarantine flag from {} and checked it.",
        exe.display()
    ))
}

/// Sets the execute bit on the build and checks the system sees it.
fn fix_exec_bit(exe: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        crate::platform::make_executable(exe);
        use std::os::unix::fs::PermissionsExt;
        let mode = exe
            .metadata()
            .map_err(|error| error.to_string())?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(format!(
                "{} still is not executable (mode {mode:o}).",
                exe.display()
            ));
        }
        Ok(format!(
            "Set the execute bit on {} and checked it.",
            exe.display()
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = exe;
        Ok("The system has no execute bit.".into())
    }
}

/// Clears read-only flags and proves both folders can be written.
fn fix_permissions(p: &Project, game_dir: &Path) -> Result<String, String> {
    let data = project_data(&p.repo);
    let cache = run_cache(&p.repo, game_dir);
    clear_read_only(&data);
    clear_read_only(&cache);
    if !diagnose::writable(&data) {
        return Err(format!("{} is still not writable.", data.display()));
    }
    if !diagnose::writable(&cache) {
        return Err(format!("{} is still not writable.", cache.display()));
    }
    Ok(format!(
        "Cleared read-only flags and wrote a probe in {} and {}.",
        data.display(),
        cache.display()
    ))
}

fn free_bytes(dir: &Path) -> Option<u64> {
    crate::platform::free_bytes(dir)
}

/// What freeing space removed and what it left: (removed, skipped with the reason).
type Freed = (Vec<String>, Vec<(String, String)>);

/// Folders other apps keep beside the game, never removed as "caches": Vice Mods VI's
/// `vicemods` (with its journal), mod folders, script and plugin folders.
const NEVER_FREED: &[&str] = &["vicemods", "mods", "scripts", "plugins", "update", "data"];

/// Removes the other projects' cache folders under `root`, best effort: a folder whose
/// game runs (`running`) is left alone, and one that cannot be removed (in use, access
/// denied) is skipped and the next one tried. Nothing here stops a program. When the
/// cache folder is the game folder or holds it (a setting pointed there), nothing is
/// removed: its folders are the game's and other apps' (Vice Mods VI's `vicemods`, `mods`).
fn free_other_caches(
    root: &Path,
    game: Option<&Path>,
    keep: &str,
    running: &dyn Fn(&str) -> bool,
    remove: &dyn Fn(&Path) -> std::io::Result<()>,
    log: &dyn Fn(String),
) -> Freed {
    let (mut removed, mut skipped) = (Vec::new(), Vec::new());
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    if let Some(game) = game.filter(|g| !g.as_os_str().is_empty()) {
        if canonical(game).starts_with(canonical(root)) {
            log(format!(
                "Left the shader cache folder {} alone: it is or holds the game folder.",
                root.display()
            ));
            return (removed, skipped);
        }
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return (removed, skipped);
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| !name.eq_ignore_ascii_case(keep) && name != "agility")
        .filter(|name| !NEVER_FREED.iter().any(|n| name.eq_ignore_ascii_case(n)))
        .collect();
    names.sort();
    for name in names {
        if running(&name) {
            log(format!("Kept the cache of {name}: its game is running."));
            skipped.push((name, "its game is running".to_string()));
            continue;
        }
        let dir = root.join(&name);
        clear_read_only(&dir);
        match remove(&dir) {
            Ok(()) => removed.push(name),
            Err(_) if !dir.exists() => removed.push(name),
            Err(error) => {
                log(format!("Skipped the cache of {name}: {error}"));
                skipped.push((name, error.to_string()));
            }
        }
    }
    (removed, skipped)
}

/// Whether a program runs from `name`'s install or build folder.
fn game_running_from(name: &str) -> bool {
    let ws = workspace();
    [ws.join("repos").join(name), ws.join("target").join(name)]
        .iter()
        .any(|dir| dir.is_dir() && crate::platform::programs_running_under(dir))
}

fn fix_disk(p: &Project, job: &Arc<Mutex<Job>>, game: &Path) -> Result<String, String> {
    let ws = workspace();
    let (removed, skipped) = free_other_caches(
        &cache_root(),
        Some(game),
        &slug(&p.repo),
        &game_running_from,
        &|dir| std::fs::remove_dir_all(dir),
        &|line| job.lock().unwrap().log.push(line),
    );
    disk_fix_outcome(removed.len(), skipped.len(), free_bytes(&ws))
}

/// What Fix and verify says after freeing space: `removed` caches went,
/// `skipped` were in use, and the install drive has `after` bytes free. It is
/// joined after the problem's title ("The install drive is nearly full."), so
/// each answer is a sentence of its own (#423).
fn disk_fix_outcome(removed: usize, skipped: usize, after: Option<u64>) -> Result<String, String> {
    let kept = if skipped == 0 {
        String::new()
    } else {
        format!(" {skipped} in use were left alone.")
    };
    let did = if removed == 0 {
        "There was no other project's shader cache to remove".to_string()
    } else {
        format!("Removed {removed} old shader cache(s)")
    };
    let Some(after) = after else {
        return Ok(format!("{did}.{kept}"));
    };
    let gb = after as f64 / 1024.0 / 1024.0 / 1024.0;
    if after < 6 * 1024 * 1024 * 1024u64 {
        return Err(format!(
            "{did}, and the install drive still has only {gb:.1} GB free.{kept} The launcher needs 6 GB there: free space on it, then run Fix and verify again."
        ));
    }
    Ok(format!(
        "{did}; the install drive now has {gb:.1} GB free.{kept}"
    ))
}

#[test]
fn the_disk_fix_answer_reads_as_its_own_sentence() {
    const GB: u64 = 1024 * 1024 * 1024;
    let error = disk_fix_outcome(0, 0, Some(3 * GB)).unwrap_err();
    assert!(
        error.starts_with("There was no other project's shader cache to remove, and"),
        "{error}"
    );
    assert!(error.contains("only 3.0 GB free."), "{error}");
    let error = disk_fix_outcome(2, 1, Some(GB)).unwrap_err();
    assert!(
        error.starts_with("Removed 2 old shader cache(s), and"),
        "{error}"
    );
    assert!(error.contains(" 1 in use were left alone."), "{error}");
    let done = disk_fix_outcome(3, 0, Some(20 * GB)).unwrap();
    assert_eq!(
        done,
        "Removed 3 old shader cache(s); the install drive now has 20.0 GB free."
    );
    assert_eq!(
        disk_fix_outcome(1, 0, None).unwrap(),
        "Removed 1 old shader cache(s)."
    );
}

#[test]
fn freeing_space_skips_busy_and_running_caches_and_keeps_going() {
    let root = std::env::temp_dir().join(format!("vilauncher-free-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for name in ["mine", "agility", "busy", "playing", "old"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("shaders.bin"), b"x").unwrap();
    }
    let lines = Mutex::new(Vec::new());
    let (removed, skipped) = free_other_caches(
        &root,
        None,
        "MINE",
        &|name| name == "playing",
        &|dir| {
            if dir.ends_with("busy") {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Access is denied. (os error 5)",
                ))
            } else {
                std::fs::remove_dir_all(dir)
            }
        },
        &|line| lines.lock().unwrap().push(line),
    );
    assert_eq!(removed, ["old"]);
    assert_eq!(
        skipped
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["busy", "playing"]
    );
    for name in ["mine", "agility", "busy", "playing"] {
        assert!(root.join(name).is_dir(), "{name} must stay");
    }
    assert!(!root.join("old").exists());
    assert_eq!(lines.lock().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn freeing_space_never_touches_the_game_folder_or_mod_folders() {
    let root = std::env::temp_dir().join(format!("vilauncher-free-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for name in ["vicemods", "mods", "scripts", "old"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("journal.json"), b"x").unwrap();
    }
    std::fs::write(root.join("menyoo.asi"), b"x").unwrap();
    let remove = |dir: &Path| std::fs::remove_dir_all(dir);
    let log = |_line: String| {};
    // The cache folder set to the game folder, or a folder above it: nothing goes.
    for game in [root.clone(), root.join("old")] {
        let (removed, _) = free_other_caches(&root, Some(&game), "x", &|_| false, &remove, &log);
        assert!(removed.is_empty());
    }
    for name in ["vicemods", "mods", "scripts", "old"] {
        assert!(
            root.join(name).join("journal.json").is_file(),
            "{name} must stay"
        );
    }
    // A cache folder beside the game: only build caches go, never mod folders or files.
    let elsewhere = std::env::temp_dir().join("vilauncher-free-game-elsewhere");
    let (removed, _) = free_other_caches(&root, Some(&elsewhere), "x", &|_| false, &remove, &log);
    assert_eq!(removed, ["old"]);
    assert!(root.join("vicemods").is_dir() && root.join("mods").is_dir());
    assert!(root.join("scripts").is_dir() && root.join("menyoo.asi").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

/// Sets `K=V` lines in a switch block, replacing an existing value of the same name.
fn merge_switches(existing: &str, pairs: &[(String, String)]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    for (name, value) in pairs {
        let wanted = format!("{name}={value}");
        let prefix = format!("{name}=");
        if let Some(line) = lines
            .iter_mut()
            .find(|line| line.trim_start().starts_with(&prefix))
        {
            *line = wanted;
        } else {
            lines.push(wanted);
        }
    }
    lines.join("\n")
}

/// Adds a switch the project's own docs recommend, then reads it back from the launch block.
fn fix_repo_switch(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &mut Launch,
    data: Option<&str>,
) -> Result<String, String> {
    let pairs: Vec<(String, String)> = data
        .unwrap_or("")
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    if pairs.is_empty() {
        return Err("the repo's switch line could not be read.".into());
    }
    l.extra = merge_switches(&l.extra, &pairs);
    let mut added = Vec::new();
    for (name, value) in &pairs {
        let wanted = format!("{name}={value}");
        if !l.extra.lines().any(|line| line.trim() == wanted) {
            return Err(format!("{wanted} did not stay in the launch switches."));
        }
        added.push(wanted);
    }
    {
        let mut job = job.lock().unwrap();
        match &mut job.adjusted_switches {
            Some((repo, pending)) if repo == &p.repo => {
                for (name, value) in &pairs {
                    if let Some(slot) = pending.iter_mut().find(|(have, _)| have == name) {
                        slot.1 = value.clone();
                    } else {
                        pending.push((name.clone(), value.clone()));
                    }
                }
            }
            slot => *slot = Some((p.repo.clone(), pairs.clone())),
        }
    }
    Ok(format!(
        "Set {} from the project's own notes and read it back; saved for the next Play.",
        added.join(", ")
    ))
}

/// Lowers the settings a crash needs, then checks that the result is below the limits.
fn fix_graphics(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &mut Launch,
    memory: bool,
) -> Result<String, String> {
    let before = l.graphics;
    let mut g = before;
    if memory {
        g.render_scale = g.render_scale.min(0.25);
        if g.output.height().is_some_and(|height| height > 1080) {
            g.output = OutputResolution::P1080;
        }
        // The memory saver gives idle memory back sooner: what out-of-memory crashes need.
        g.memory = g.memory.max(MemorySaver::Light);
    } else {
        g.render_scale = (g.render_scale - 0.15).max(0.25);
    }
    g.fix_8gb = true;
    g.series_s = true;
    if g == before {
        return Ok(format!(
            "The settings were already safe (render scale {:.2}).",
            g.render_scale
        ));
    }
    if g.render_scale > before.render_scale || !g.fix_8gb || !g.series_s {
        return Err("The lowered settings did not pass the check.".into());
    }
    l.graphics = g;
    l.series_s = g.series_s;
    l.scale = g.render_scale;
    l.output = g.output;
    if !l.extra.contains("VICTORY_TEXTURE_DROP_MIPS") {
        l.extra
            .push_str("\nVICTORY_TEXTURE_DROP_MIPS=2\nVICTORY_NULL_COLOR=grey");
    }
    if g.memory != before.memory {
        // This run's switches were made from the old level: add the new one's (later lines win).
        l.extra.push_str(&g.memory.lines());
    }
    job.lock().unwrap().adjusted_graphics = Some((p.repo.clone(), g));
    Ok(format!(
        "Render scale {:.2} -> {:.2}, Series S, texture fix on, output {:?}, memory saver {:?}; saved for the next Play.",
        before.render_scale, g.render_scale, g.output, g.memory
    ))
}

/// The graphics device was lost: [`fix_graphics`]'s lighter step, and on larp with a card of
/// 10 GB of video memory or less (`vram_gb` under 11, the launcher's 2500 MB step), larp's
/// Lower stream budget too. larp's guide for 0x887A0005: "AMD / Low VRAM: Use series-s.cmd,
/// lower stream_budget, delete Larp\cache" (larpcity/larp, docs/troubleshooting-and-crashes.md,
/// section 1); its profile takes neither the render scale nor the texture switches (#448).
fn fix_graphics_device(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &mut Launch,
    larp: bool,
) -> Result<String, String> {
    let done = fix_graphics(job, p, l, false)?;
    if !larp_stream_budget_helps(larp, l.vram_gb) || l.graphics.runtime.stream_budget {
        return Ok(done);
    }
    let mut g = l.graphics;
    g.runtime.stream_budget = true;
    l.graphics = g;
    job.lock().unwrap().adjusted_graphics = Some((p.repo.clone(), g));
    Ok(format!(
        "{done} larp's Lower stream budget on; saved for the next Play."
    ))
}

/// Whether the device fix turns on larp's Lower stream budget: larp, and a card known to have
/// less than 11 GB of video memory.
fn larp_stream_budget_helps(larp: bool, vram_gb: Option<f64>) -> bool {
    larp && vram_gb.is_some_and(|gb| gb > 0.0 && gb < 11.0)
}

#[test]
fn the_device_fix_lowers_larps_stream_budget_on_a_small_card() {
    assert!(larp_stream_budget_helps(true, Some(8.0)));
    assert!(larp_stream_budget_helps(true, Some(6.0)));
    assert!(!larp_stream_budget_helps(true, Some(12.0)));
    assert!(!larp_stream_budget_helps(true, None));
    assert!(!larp_stream_budget_helps(false, Some(8.0)));
    let job = Arc::new(Mutex::new(Job::default()));
    let mut launch = test_launch(std::env::temp_dir());
    launch.vram_gb = Some(8.0);
    launch.graphics.runtime.stream_budget = false;
    let done = fix_graphics_device(&job, &test_project(), &mut launch, true).unwrap();
    assert!(done.contains("stream budget"), "{done}");
    assert!(launch.graphics.runtime.stream_budget && launch.graphics.series_s);
    let (_, saved) = job.lock().unwrap().adjusted_graphics.clone().unwrap();
    assert!(saved.runtime.stream_budget);
    // Another build: the stream budget is larp's alone.
    let mut other = test_launch(std::env::temp_dir());
    other.vram_gb = Some(8.0);
    other.graphics.runtime.stream_budget = false;
    fix_graphics_device(&job, &test_project(), &mut other, false).unwrap();
    assert!(!other.graphics.runtime.stream_budget);
}

/// Windows' commit (RAM and page file) ran out: Series S and the memory saver, which ask
/// Windows for less. The render scale, output and texture fix stay: they are for the card's
/// memory, which had room. The page file is the player's to change (the finding says how).
fn fix_commit(job: &Arc<Mutex<Job>>, p: &Project, l: &mut Launch) -> Result<String, String> {
    let before = l.graphics;
    let mut g = before;
    g.series_s = true;
    g.memory = g.memory.max(MemorySaver::Light);
    if g == before {
        return Ok(format!(
            "The settings were already light (Series S, memory saver {:?}).",
            g.memory
        ));
    }
    l.graphics = g;
    l.series_s = g.series_s;
    if g.memory != before.memory {
        // This run's switches were made from the old level: add the new one's (later lines win).
        l.extra.push_str(&g.memory.lines());
    }
    job.lock().unwrap().adjusted_graphics = Some((p.repo.clone(), g));
    Ok(format!(
        "Series S, memory saver {:?}; render scale {:.2} and output {:?} kept; saved for the next Play.",
        g.memory, g.render_scale, g.output
    ))
}

#[test]
fn the_commit_fix_keeps_the_picture_and_lightens_memory() {
    let job = Arc::new(Mutex::new(Job::default()));
    let mut launch = test_launch(std::env::temp_dir());
    launch.series_s = false;
    launch.graphics.series_s = false;
    launch.graphics.render_scale = 0.75;
    launch.graphics.output = OutputResolution::P1440;
    launch.graphics.memory = MemorySaver::Normal;
    let done = fix_commit(&job, &test_project(), &mut launch).unwrap();
    assert!(done.contains("Series S"), "{done}");
    let g = launch.graphics;
    assert!(g.series_s && launch.series_s);
    assert_eq!(g.memory, MemorySaver::Light);
    assert_eq!(g.render_scale, 0.75);
    assert_eq!(g.output, OutputResolution::P1440);
    assert!(job.lock().unwrap().adjusted_graphics.is_some());
    // Run again: nothing more to change.
    assert!(fix_commit(&job, &test_project(), &mut launch)
        .unwrap()
        .contains("already"));
}

fn open_driver_page(vendor: Option<&str>) -> Result<String, String> {
    let url = match vendor {
        Some("nvidia") => "https://www.nvidia.com/Download/index.aspx",
        Some("amd") => "https://www.amd.com/en/support",
        Some("intel") => "https://www.intel.com/content/www/us/en/download-center/home.html",
        _ => "https://www.microsoft.com/en-us/windows/windows-update",
    };
    open_url(url)?;
    Ok(format!("Opened {url}; install what the maker offers."))
}

fn open_url(url: &str) -> Result<(), String> {
    crate::platform::open_url(url)
}

/// Runs one finding's fix with every check logged. `Ok(None)` is a finding with no automatic fix.
fn apply_finding(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    exe: &Path,
    finding: &diagnose::Finding,
) -> Result<Option<String>, String> {
    let Some(id) = finding.fix else {
        job.lock()
            .unwrap()
            .log
            .push(format!("Warning: {} {}", finding.title, finding.detail));
        return Ok(None);
    };
    job.lock().unwrap().log.push(format!(
        "Fix and verify: {} {}",
        finding.title, finding.detail
    ));
    ctx.request_repaint();
    let logger = |line: String| {
        job.lock().unwrap().log.push(line);
        ctx.request_repaint();
    };
    let done = match id {
        diagnose::FIX_AGILITY => diagnose::fix_logging(
            id,
            exe,
            &repo_dir(&p.repo),
            &workspace().join("cache").join("agility"),
            &logger,
        ),
        diagnose::FIX_NVIDIA => diagnose::fix_logging(
            id,
            exe,
            &repo_dir(&p.repo),
            &workspace().join("cache"),
            &logger,
        ),
        diagnose::FIX_FSR => diagnose::fix_logging(
            id,
            exe,
            &repo_dir(&p.repo),
            &workspace().join("cache"),
            &logger,
        ),
        diagnose::FIX_GAME_FILES => fix_game_files(l, &logger).inspect(|_| {
            // The window moves the game folder setting to the folder found.
            job.lock().unwrap().fixed_game_dir = Some(l.game_dir.display().to_string());
        }),
        diagnose::FIX_TOOLS => fix_tools(job, ctx),
        diagnose::FIX_BUILD => fix_build(job, ctx, p, l),
        diagnose::FIX_CACHE => fix_cache(p, job, &l.game_dir),
        diagnose::FIX_CLEAR_SHADER_CACHE => clear_shader_cache(p),
        diagnose::FIX_IMAGE_CACHE => fix_image_cache(&run_cache(&p.repo, &l.game_dir), job),
        diagnose::FIX_PERMISSIONS => fix_permissions(p, &l.game_dir),
        diagnose::FIX_DISK => fix_disk(p, job, &l.game_dir),
        diagnose::FIX_GRAPHICS_MEMORY => fix_graphics(job, p, l, true),
        diagnose::FIX_COMMIT_MEMORY => fix_commit(job, p, l),
        diagnose::FIX_GRAPHICS_DEVICE => {
            let larp = crate::launch_profile::for_program(exe).is_some_and(|pr| pr.id == "larp");
            fix_graphics_device(job, p, l, larp)
        }
        diagnose::FIX_DRIVER_PAGE => open_driver_page(l.gpu_vendor),
        diagnose::FIX_REPO_SWITCH => fix_repo_switch(job, p, l, finding.data.as_deref()),
        diagnose::FIX_QUARANTINE => fix_quarantine(exe),
        diagnose::FIX_EXEC_BIT => fix_exec_bit(exe),
        _ => Err(format!("There is no fix called {id}.")),
    }
    .map(Some)
    .map_err(|error| format!("{} {error}", finding.title));
    if let Err(error) = &done {
        job.lock()
            .unwrap()
            .log
            .push(format!("Could not fix: {error}"));
    }
    done
}

/// Checks `p` for every known problem, runs each fix that `all` allows and checks the result.
fn run_fixes(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    all: bool,
) -> Result<(), String> {
    let exe = project_exe(p)?;
    let ws = workspace();
    let data = project_data(&p.repo);
    let cache = run_cache(&p.repo, &l.game_dir);
    let last_log = job.lock().unwrap().last_log.clone();
    let check = diagnose::Check {
        exe: &exe,
        game_dir: &l.game_dir,
        repo_dir: &repo_dir(&p.repo),
        data: &data,
        cache: &cache,
        last_log: &last_log,
        switches: &check_switches(l, starts_native(&exe, l)),
        installed: true,
        game_ok: game_files_ok(&l.game_dir),
        unplugged: !drive_connected(&l.game_dir),
        slow: all,
        free_bytes: all.then(|| free_bytes(&ws)).flatten(),
        gpu: l.gpu_vendor,
        hardware: Some(&l.hardware),
        commit_fix: if last_log.is_empty() {
            diagnose::CommitFix::default()
        } else {
            commit_fix_reach(p, l)
        },
    };
    let findings = diagnose::preflight(&check);
    if findings.is_empty() {
        job.lock()
            .unwrap()
            .log
            .push("No known problem was found.".to_string());
        return Ok(());
    }
    let mut tried = 0;
    let mut failures = Vec::new();
    let without_game = runs_without_game(p, l);
    for finding in &findings {
        if finding.heavy && !all {
            job.lock().unwrap().log.push(format!(
                "Left for Fix and verify (heavy): {}",
                finding.title
            ));
            continue;
        }
        // A standalone program can run without the game folder, unless it is started the
        // VIctory way with the game; and without the Agility SDK when it does not name it.
        // The others cannot.
        if (without_game && finding.fix == Some(diagnose::FIX_GAME_FILES))
            || (p.runs_standalone()
                && finding.fix == Some(diagnose::FIX_AGILITY)
                && !diagnose::exe_names_agility(&exe))
        {
            continue;
        }
        tried += 1;
        match apply_finding(job, ctx, p, l, &exe, finding) {
            Ok(Some(done)) => {
                let mut j = job.lock().unwrap();
                j.log.push(format!("Fixed and checked: {done}"));
                if let (Some(telemetry), Some(id)) = (j.telemetry.as_mut(), finding.fix) {
                    telemetry.fixes(&[id]);
                }
            }
            Ok(None) => {}
            Err(error) => failures.push(error),
        }
        ctx.request_repaint();
    }
    if failures.is_empty() {
        job.lock().unwrap().log.push(format!(
            "Verified: {tried} problem(s) fixed or checked; every check passed."
        ));
        Ok(())
    } else {
        Err(failures.join(" | "))
    }
}

/// Full Fix and verify: rebuild first if the program is gone, then every other fix.
fn fix_known_problems(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Checking every known problem"));
    if project_exe(p).is_err() {
        let done = fix_build(job, ctx, p, l)?;
        job.lock()
            .unwrap()
            .log
            .push(format!("Fixed and checked: {done}"));
    }
    run_fixes(job, ctx, p, l, true)
}

/// Whether a build's `play --help` is the play command of VIctory-NVIDIA and the forks with its
/// code: the one that applies the F1 menu's `victory-settings.txt` at every start and restarts the
/// game for it. Told from the program itself, so a build from git, a ZIP or one beside the game
/// is played the same way.
fn has_native_play(help: &str) -> bool {
    [
        "--series-s",
        "--res",
        "--dlss",
        "--set",
        "--no-framegen-ready",
    ]
    .into_iter()
    .all(|flag| help.split_whitespace().any(|word| word == flag))
}

/// The `victory play` arguments for this start, and notes for the log. Err: a launch argument
/// `play` does not take, so the start goes through `run`, where the F1 menu's choices do not apply.
fn native_nvidia_args(l: &Launch, help: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let supports = |flag: &str| help.split_whitespace().any(|word| word == flag);
    let mut notes = Vec::new();
    let mut given: Vec<String> = Vec::new();
    let mut args = l.args.iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(flag, value)| (flag, Some(value)));
        // `run`'s console choice, as `play` says it.
        if flag == "--console" {
            let value = inline.map(str::to_owned).or_else(|| args.next().cloned());
            match value.as_deref() {
                Some("series-s") => given.push("--series-s".into()),
                Some("series-x") => {}
                _ => return Err(format!("{arg} names no console")),
            }
            continue;
        }
        if !supports(flag) {
            return Err(format!(
                "the launch argument {flag} is one `play` does not take"
            ));
        }
        given.push(arg.clone());
        match flag {
            "--series-s" | "--no-framegen-ready" | "--framegen-ready" | "--preload"
                if inline.is_none() => {}
            "--res" | "--dlss" | "--framegen" | "--fg-type" | "--fps" | "--set" => {
                if inline.is_none() {
                    match args.next() {
                        Some(value) if !value.starts_with("--") => given.push(value.clone()),
                        _ => return Err(format!("the launch argument {flag} has no value")),
                    }
                }
            }
            _ => {
                return Err(format!(
                    "the launch argument {arg} is one `play` does not take"
                ))
            }
        }
    }
    let has = |flag: &str| given.iter().any(|arg| arg.split('=').next() == Some(flag));
    let mut native = Vec::new();
    if l.series_s && !has("--series-s") {
        native.push("--series-s".into());
    }
    if !has("--res") {
        // The F1 menu's own picture size wins over this one; it is only the first start's.
        match l.output {
            OutputResolution::Default | OutputResolution::P1440 => {}
            OutputResolution::P1080 => native.extend(["--res".into(), "1080to1440".into()]),
            OutputResolution::P2160 => native.extend(["--res".into(), "4k".into()]),
            other => notes.push(format!(
                "this build's play has no {other:?} output: it uses its own picture size (F1 menu, else 1440p)"
            )),
        }
    }
    native.extend(given);
    if !extra_names(&l.extra, "VICTORY_NATIVE_SIZE") {
        if let Some(size) = native_size_for_screen(screen_for_native_size()) {
            notes.push(format!(
                "this screen is not 16:9: the picture is {size} (VICTORY_NATIVE_SIZE), against this build stopping at the start on such screens; set VICTORY_NATIVE_SIZE in Launch options for another size"
            ));
        }
    }
    Ok((native, notes))
}

/// The file the F1 menu of `victory play` saves its choices in: `victory-settings.txt` in
/// `VICTORY_HOME`, else in `%LOCALAPPDATA%\victory` (the runtime's own home).
fn victory_menu_file() -> Option<PathBuf> {
    // Tests never read the player's own file.
    if cfg!(test) {
        return None;
    }
    let home = std::env::var_os("VICTORY_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("victory"))
        })?;
    Some(home.join("victory-settings.txt"))
}

/// Drops from `switches` every one the F1 menu's file (`menu`) holds, with a value or
/// empty (empty: the player turned it off there).
fn without_f1_saved(switches: &mut std::collections::BTreeMap<&str, &str>, menu: &str) {
    for (name, _) in f1_menu_switches(menu) {
        switches.remove(name.as_str());
    }
}

#[test]
fn switches_saved_in_f1_are_left_to_the_menu() {
    let mut switches: std::collections::BTreeMap<&str, &str> = [
        ("VICTORY_RELAY", "2"),
        ("VICTORY_AMBIENT_SPECULAR", "1"),
        ("VICTORY_CARD_CPU_HEAP", "1"),
        ("VICTORY_FULLSCREEN", "1"),
    ]
    .into_iter()
    .collect();
    let menu = "# Saved by the F1 menu
VICTORY_RELAY=0
VICTORY_AMBIENT_SPECULAR=
VICTORY_FULLSCREEN=1
not a switch
";
    without_f1_saved(&mut switches, menu);
    assert_eq!(
        switches.into_iter().collect::<Vec<_>>(),
        vec![("VICTORY_CARD_CPU_HEAP", "1")]
    );
}

/// VIctory-NVIDIA v2026.11.29.01 sizes its picture after the main screen's shape
/// (apps/victory/src/native_1440p.rs), and players with a screen that is not 16:9 (21:9, 32:9,
/// 16:10, a scaled laptop) report it stopping with 0x80000003 at +0x247af2d or +0x56a2afd
/// (upstream issues #2055, #2060, #2073), which `VICTORY_NATIVE_SIZE=2560x1440`, the size it
/// had before, avoids. Some(that) for such a screen; None for a 16:9 one (within 1%, the
/// build's own rule) or one that is not known.
/// The main screen, for [`native_size_for_screen`]; none in tests, which never depend on the
/// screen of the machine they run on.
fn screen_for_native_size() -> Option<(u32, u32)> {
    if cfg!(test) {
        None
    } else {
        crate::platform::primary_screen()
    }
}

fn native_size_for_screen(screen: Option<(u32, u32)>) -> Option<&'static str> {
    let (w, h) = screen?;
    if w == 0 || h == 0 {
        return None;
    }
    let off = (u64::from(w) * 9).abs_diff(u64::from(h) * 16) * 100 > u64::from(h) * 16;
    off.then_some("2560x1440")
}

#[test]
fn a_screen_that_is_not_16_9_gets_the_old_picture_size() {
    for screen in [(2560, 1440), (1920, 1080), (3840, 2160), (1366, 768)] {
        assert_eq!(native_size_for_screen(Some(screen)), None, "{screen:?}");
    }
    for screen in [
        (3440, 1440),
        (5120, 1440),
        (2560, 1600),
        (1920, 1200),
        (1280, 800),
    ] {
        assert_eq!(
            native_size_for_screen(Some(screen)),
            Some("2560x1440"),
            "{screen:?}"
        );
    }
    assert_eq!(native_size_for_screen(None), None);
}

/// The memory saver on VIctory-NVIDIA (`victory play`). That build sizes its own pools for a
/// PC under 24 GB of RAM and a card of 8 GB or less, so the launcher only adds what its
/// docs/windows-memory.md measured against the crashes the saver is for:
/// - Light and up: two pipeline workers. Each compile asks the driver for commit; a 32 GB PC
///   with 8 workers' worth of compiles reached the Windows commit limit and closed, with two
///   it loaded past that point (the default is up to 8 on a PC with 32 GB or less).
/// - Very light: the VRAM kept for render targets that may come later, lowered from its
///   2,560 MiB (8 GB card) default to 768 MiB and given back once the targets settle (8 s):
///   with the default it was never given back on Series S, where targets stay under 1.5 GiB.
///   Also no title buffers on the card (`VICTORY_CARD_WINDOWS_MB=0`, from 9% of the card's
///   budget, about 630 MiB on an 8 GB card): 8 GB testers saw fewer stalls and distant
///   buildings drawn again once the card was full.
fn native_memory_switches(memory: MemorySaver) -> &'static [(&'static str, &'static str)] {
    match memory {
        MemorySaver::Normal => &[],
        MemorySaver::Light => &[("VICTORY_PIPELINE_WORKERS", "2")],
        MemorySaver::VeryLight => &[
            ("VICTORY_PIPELINE_WORKERS", "2"),
            ("VICTORY_CARD_ROOM_FOR_TARGETS_MB", "768"),
            ("VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS", "8000"),
            ("VICTORY_CARD_WINDOWS_MB", "0"),
        ],
    }
}

#[test]
fn memory_saver_on_native_play_sends_switches_the_build_reads() {
    let root =
        std::env::temp_dir().join(format!("vilauncher-nvidia-memory-{}", std::process::id()));
    let mut launch = test_launch(root.clone());
    let set = |launch: &Launch| -> Vec<String> {
        let command = native_nvidia_command(
            &root.join("victory.exe"),
            &root,
            &test_project(),
            launch,
            &[],
        );
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .filter(|arg| arg.starts_with("VICTORY_"))
            .collect()
    };
    launch.graphics.memory = MemorySaver::Normal;
    assert!(!set(&launch)
        .iter()
        .any(|a| a.starts_with("VICTORY_PIPELINE_WORKERS")));
    launch.graphics.memory = MemorySaver::Light;
    let light = set(&launch);
    assert!(light.contains(&"VICTORY_PIPELINE_WORKERS=2".to_string()));
    assert!(!light
        .iter()
        .any(|a| a.starts_with("VICTORY_CARD_ROOM_FOR_TARGETS")));
    launch.graphics.memory = MemorySaver::VeryLight;
    let very = set(&launch);
    assert!(very.contains(&"VICTORY_CARD_ROOM_FOR_TARGETS_MB=768".to_string()));
    assert!(very.contains(&"VICTORY_CARD_WINDOWS_MB=0".to_string()));
    // The player's own value wins.
    launch.extra = "VICTORY_PIPELINE_WORKERS=4".into();
    let own = set(&launch);
    assert!(own.contains(&"VICTORY_PIPELINE_WORKERS=4".to_string()));
    assert!(!own.contains(&"VICTORY_PIPELINE_WORKERS=2".to_string()));
}

/// Whether a start of `exe` with `l` goes through the build's own `victory play`, as [`play`]
/// decides it: the build offers it, and `play` takes this start's launch arguments.
fn starts_native(exe: &Path, l: &Launch) -> bool {
    victory_help(exe, "play")
        .filter(|help| has_native_play(help))
        .is_some_and(|help| native_nvidia_args(l, &help).is_ok())
}

/// What Fix and verify's commit fix (Series S and the memory saver) reaches when [`play`] starts
/// `p`, so the advice after a crash names only that (#444): Darner was told about VIctory-NVIDIA.
fn commit_fix_reach(p: &Project, l: &Launch) -> diagnose::CommitFix {
    if p.runs_standalone() {
        match standalone_start(p, l) {
            // Started bare: neither the console nor the switches are given.
            (false, None) => return diagnose::CommitFix::Nothing,
            (false, Some(start_fixes::RunCli::GameDir { console, .. })) => {
                return if console {
                    diagnose::CommitFix::SeriesS
                } else {
                    diagnose::CommitFix::Nothing
                };
            }
            _ => {}
        }
    }
    let Ok(exe) = project_exe(p) else {
        return diagnose::CommitFix::default();
    };
    commit_fix_for(
        &p.repo,
        &exe,
        crate::launch_profile::for_program(&exe).is_some(),
        || starts_native(&exe, l),
    )
}

/// [`commit_fix_reach`] for a program started with VIctory's `run` or `play`, or a launch
/// profile's (`profile`). `native`: whether it goes through VIctory-NVIDIA's own `play`.
fn commit_fix_for(
    repo: &str,
    exe: &Path,
    profile: bool,
    native: impl FnOnce() -> bool,
) -> diagnose::CommitFix {
    let stem = exe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // A profile passes only its own prefix's switches (larp: `LARP_`), never the memory saver's.
    if profile {
        return diagnose::CommitFix::SeriesS;
    }
    match crate::vicemods_bridge::runtime_of(repo, exe) {
        "cnf-larp" => diagnose::CommitFix::SeriesS,
        // Through `play` or `run`, it is given the two pipeline workers ([`run_memory_switches`]).
        "darner" => diagnose::CommitFix::Darner,
        // ReVIctory reads `VICTORY_PIPELINE_WORKERS` but none of the memory saver's switches,
        // and Vesper only its own `VESPER_` ones (monte-alt/vesper README): both get Series S.
        "revictory" => diagnose::CommitFix::SeriesS,
        _ if stem == "vesper" => diagnose::CommitFix::SeriesS,
        _ if native() => diagnose::CommitFix::VictoryNvidia,
        _ => diagnose::CommitFix::Run,
    }
}

#[test]
fn the_commit_fix_is_told_per_runtime() {
    use diagnose::CommitFix;
    let reach = |repo: &str, exe: &str, profile: bool, native: bool| {
        commit_fix_for(repo, Path::new(exe), profile, || native)
    };
    // #444: JustCity is Darner, through its own `play` or through `run`.
    assert_eq!(
        reach("JustNowaa/JustCity", "C:/t/darner.exe", false, true),
        CommitFix::Darner
    );
    assert_eq!(
        reach("JustNowaa/JustCity", "C:/t/darner.exe", false, false),
        CommitFix::Darner
    );
    assert_eq!(
        reach("x/VIctory-NVIDIA", "C:/t/victory.exe", false, true),
        CommitFix::VictoryNvidia
    );
    assert_eq!(
        reach("x/VIctory-LITE", "C:/t/victory.exe", false, false),
        CommitFix::Run
    );
    assert_eq!(
        reach("larpcity/larp", "C:/t/larp.exe", true, false),
        CommitFix::SeriesS
    );
    assert_eq!(
        reach("ReTerryDavis/ReVIctory", "C:/t/victory.exe", false, false),
        CommitFix::SeriesS
    );
    assert_eq!(
        reach("monte-alt/vesper", "C:/t/vesper.exe", false, false),
        CommitFix::SeriesS
    );
}

/// The memory saver's switches a `run` start of `exe` is given beside its Launch options lines:
/// Darner's pipeline workers, as its own `play` is given them ([`native_memory_switches`]).
/// Darner reads each `VICTORY_` name as its `DARNER_` one (JustNowaa/JustCity
/// `crates/darner-core/src/renamed.rs`), and `DARNER_PIPELINE_WORKERS` sets how many workers
/// make pipelines (`crates/darner-gpu/src/pipeline/make.rs`); its `docs/rig-launcher.md` lowers
/// them to 2 when Windows' commit runs short. Other builds: none.
fn run_memory_switches(
    repo: &str,
    exe: &Path,
    memory: MemorySaver,
) -> &'static [(&'static str, &'static str)] {
    if crate::vicemods_bridge::runtime_of(repo, exe) == "darner" {
        native_memory_switches(memory)
    } else {
        &[]
    }
}

#[test]
fn darner_started_with_run_gets_the_pipeline_workers() {
    let darner = Path::new("C:/t/darner.exe");
    assert_eq!(
        run_memory_switches("JustNowaa/JustCity", darner, MemorySaver::Light),
        [("VICTORY_PIPELINE_WORKERS", "2")]
    );
    assert!(run_memory_switches("JustNowaa/JustCity", darner, MemorySaver::Normal).is_empty());
    assert!(run_memory_switches(
        "x/VIctory-LITE",
        Path::new("C:/t/victory.exe"),
        MemorySaver::Light
    )
    .is_empty());
    // A player's own line wins: Launch options are set after these.
    let root = std::env::temp_dir();
    let mut launch = test_launch(root.clone());
    launch.graphics.memory = MemorySaver::Light;
    launch.extra = "VICTORY_PIPELINE_WORKERS=4".into();
    let mut command = Command::new(darner);
    for (key, value) in run_memory_switches("JustNowaa/JustCity", darner, launch.graphics.memory) {
        command.env(key, value);
    }
    victory_env(&mut command, &test_project(), &launch);
    let workers = command
        .get_envs()
        .find(|(key, _)| *key == "VICTORY_PIPELINE_WORKERS")
        .and_then(|(_, value)| value)
        .map(|value| value.to_string_lossy().into_owned());
    assert_eq!(workers.as_deref(), Some("4"));
}

/// The switches a start sends, as the checks read them: the player's and the fixes' lines,
/// and, on a start through `victory play` (`native`), the memory saver's that only that start
/// sends, so advice already in effect is not offered and advice that is not still is.
fn check_switches(l: &Launch, native: bool) -> String {
    let mut text = l.extra.clone();
    if native {
        for (key, value) in native_memory_switches(l.graphics.memory) {
            text.push_str(&format!("\n{key}={value}"));
        }
    }
    text
}

#[test]
fn advice_the_memory_saver_already_sends_is_not_offered() {
    let mut launch = test_launch(std::env::temp_dir());
    launch.graphics.memory = MemorySaver::Light;
    let manifest = crate::known_problems::shipped().unwrap();
    let hardware = crate::known_problems::Hardware {
        gpus: vec![(Some("nvidia"), "NVIDIA GeForce RTX 4060".into())],
        ram_gb: Some(16.0),
        os_build: None,
        windows: true,
    };
    let offered = |switches: &str| {
        crate::known_problems::advice_for(&manifest, "owner_VIctory-NVIDIA", &hardware, switches)
            .iter()
            .any(|entry| entry.id == "victory-nvidia-commit-pipeline-workers")
    };
    // Through `victory play` the saver sends it: not offered.
    assert!(!offered(&check_switches(&launch, true)));
    // Through `run` (no native play, or a launch argument it does not take) it is not sent.
    assert!(offered(&check_switches(&launch, false)));
    launch.graphics.memory = MemorySaver::Normal;
    assert!(offered(&check_switches(&launch, true)));
    // A program that is not there has no native play.
    assert!(!starts_native(
        &std::env::temp_dir().join("no-such-victory.exe"),
        &launch
    ));
}

#[test]
fn the_players_value_wins_over_the_memory_saver_also_when_it_is_the_presets() {
    let root =
        std::env::temp_dir().join(format!("vilauncher-nvidia-preset-{}", std::process::id()));
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    std::fs::write(
        root.join("scripts/play-foxhound.ps1"),
        "$settings = @{
VICTORY_PIPELINE_WORKERS = '4'
}",
    )
    .unwrap();
    let mut launch = test_launch(root.clone());
    launch.foxhound_preset = true;
    launch.graphics.memory = MemorySaver::Light;
    launch.extra = "VICTORY_PIPELINE_WORKERS=4".into();
    let command = native_nvidia_command(
        &root.join("victory.exe"),
        &root,
        &test_project(),
        &launch,
        &[],
    );
    let args: Vec<_> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(
        !args.iter().any(|a| a == "VICTORY_PIPELINE_WORKERS=2"),
        "{args:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The Streamline folder a build's own `play` is given: its `nvidia-sdk` copy, else the player's
/// checked download in `fetched`.
fn native_streamline_dir(root: &Path, fetched: &Path) -> Option<PathBuf> {
    let own = root.join("nvidia-sdk/Streamline/bin/x64");
    if own.join("sl.interposer.dll").is_file() {
        return Some(own);
    }
    let base = crate::streamline::needed(false, false);
    crate::streamline::missing(fetched, &base)
        .is_none()
        .then(|| fetched.to_path_buf())
}

#[test]
fn an_auto_dlss_preset_is_sent_as_the_default_model() {
    // #195: miranda refuses VICTORY_DLSS_PRESET=auto ("not one of default, e, f, j, k, l, m").
    let root = std::env::temp_dir().join(format!("vilauncher-dlss-preset-{}", std::process::id()));
    let mut launch = test_launch(root.clone());
    launch.extra = "VICTORY_DLSS_PRESET=auto\nVICTORY_AMBIENT=0.6".into();
    let p = test_project();
    let help = "--series-s --res --dlss --set --no-framegen-ready";
    let (args, _) = native_nvidia_args(&launch, help).unwrap();
    let command = native_nvidia_command(&root.join("victory.exe"), &root, &p, &launch, &args);
    let command_args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(command_args
        .iter()
        .any(|a| a == "VICTORY_DLSS_PRESET=default"));
    assert!(!command_args.iter().any(|a| a == "VICTORY_DLSS_PRESET=auto"));
    let mut run = Command::new("victory");
    victory_env(&mut run, &p, &launch);
    let preset = run
        .get_envs()
        .find(|(key, _)| *key == "VICTORY_DLSS_PRESET")
        .and_then(|(_, value)| value)
        .map(|value| value.to_string_lossy().into_owned());
    assert_eq!(preset.as_deref(), Some("default"));
    // A model letter is left as it is.
    launch.extra = "VICTORY_DLSS_PRESET=k".into();
    let mut run = Command::new("victory");
    victory_env(&mut run, &p, &launch);
    assert!(run
        .get_envs()
        .any(|(key, value)| key == "VICTORY_DLSS_PRESET" && value.is_some_and(|v| v == "k")));
}

#[test]
fn a_cache_inside_the_game_folder_is_not_given_to_the_build() {
    // #244: the workspace inside the game folder; the build refuses such a cache.
    let inside = project_cache("owner/test");
    let game = inside.parent().unwrap().parent().unwrap().to_path_buf();
    let cache = run_cache("owner/test", &game);
    assert!(!cache.starts_with(&game), "{}", cache.display());
    let elsewhere = PathBuf::from("Z:/nowhere/game");
    assert_eq!(
        run_cache("owner/test", &elsewhere),
        project_cache("owner/test")
    );
}

#[test]
fn native_play_is_given_the_players_nvidia_files_when_the_build_has_none() {
    let root = std::env::temp_dir().join(format!("vilauncher-native-sl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let build = root.join("build");
    let fetched = root.join("streamline");
    std::fs::create_dir_all(&build).unwrap();
    // Nothing anywhere: nothing is given.
    assert_eq!(native_streamline_dir(&build, &fetched), None);
    // The player's checked download.
    std::fs::create_dir_all(&fetched).unwrap();
    for file in crate::streamline::needed(false, false) {
        std::fs::write(fetched.join(file), file).unwrap();
    }
    assert_eq!(
        native_streamline_dir(&build, &fetched),
        None,
        "not checked yet"
    );
    crate::streamline::record_for_tests(&fetched, &crate::streamline::needed(false, false));
    assert_eq!(
        native_streamline_dir(&build, &fetched),
        Some(fetched.clone())
    );
    // The build's own copy wins.
    let own = build.join("nvidia-sdk/Streamline/bin/x64");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("sl.interposer.dll"), b"x").unwrap();
    assert_eq!(native_streamline_dir(&build, &fetched), Some(own));
    let _ = std::fs::remove_dir_all(&root);
}

fn native_nvidia_command(
    exe: &Path,
    root: &Path,
    p: &Project,
    l: &Launch,
    args: &[String],
) -> Command {
    let baseline = if l.foxhound_preset {
        std::fs::read_to_string(root.join("scripts/play-foxhound.ps1"))
            .ok()
            .and_then(|script| script_preset::parse(&script).ok())
            .map(|(switches, _)| switches)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let defaults: std::collections::BTreeMap<_, _> = baseline
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let mut command = Command::new(exe);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .arg("play")
        .arg(l.game_dir.join(EXE_NAME));
    let mut switches = std::collections::BTreeMap::new();
    // Every switch the player's lines name, also one left out below for equalling the preset's.
    let mut named = std::collections::BTreeSet::new();
    switches.insert("VICTORY_FULLSCREEN", if l.fullscreen { "1" } else { "0" });
    for (key, value) in l.extra.lines().filter_map(|line| line.split_once('=')) {
        let (key, value) = (key.trim(), value.trim());
        if key.starts_with("VICTORY_")
            && !matches!(
                key,
                "VICTORY_GAME_DIR" | "VICTORY_CACHE_DIR" | "VICTORY_DATA_DIR"
            )
            && !key.starts_with("VICTORY_MENU_")
        {
            named.insert(key);
            let value = if key == "VICTORY_DLSS_PRESET" {
                start_fixes::dlss_preset(value).unwrap_or(value)
            } else {
                value
            };
            if defaults.get(key).copied() == Some(value) {
                switches.remove(key);
            } else {
                switches.insert(key, value);
            }
        }
    }
    // The memory saver's own switches are mostly KLBF Lab's, which this build does not read.
    // These are the ones it does read for the same need; a player's own value wins.
    for (key, value) in native_memory_switches(l.graphics.memory) {
        if !named.contains(key) {
            switches.insert(key, value);
        }
    }
    if !named.contains("VICTORY_NATIVE_SIZE") {
        if let Some(size) = native_size_for_screen(screen_for_native_size()) {
            switches.insert("VICTORY_NATIVE_SIZE", size);
        }
    }
    // `victory play` puts `--set` over what the F1 menu saved, so a switch the player
    // chose in F1 would be undone at every start: those are left to the menu.
    let saved = victory_menu_file()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .unwrap_or_default();
    without_f1_saved(&mut switches, &saved);
    // A DLSS model the menu of another build saved as `auto`, which this one refuses (#195).
    let saved_auto = f1_menu_switches(&saved)
        .iter()
        .rev()
        .find(|(name, _)| name == "VICTORY_DLSS_PRESET")
        .is_some_and(|(_, value)| start_fixes::dlss_preset(value).is_some());
    if saved_auto && !named.contains("VICTORY_DLSS_PRESET") {
        switches.insert("VICTORY_DLSS_PRESET", "default");
    }
    command
        .env("VICTORY_GAME_DIR", &l.game_dir)
        .env("VICTORY_DATA_DIR", project_data(&p.repo))
        .env("VICTORY_CACHE_DIR", run_cache(&p.repo, &l.game_dir));
    // NVIDIA's files: the build's own copy, else the ones the player got with "Get NVIDIA's
    // files" (checked as NVIDIA's). Without either the build says frame generation is off.
    if std::env::var_os("VICTORY_STREAMLINE_DIR").is_none() {
        if let Some(dir) = native_streamline_dir(root, &crate::streamline::default_dir()) {
            command.env("VICTORY_STREAMLINE_DIR", dir);
        }
    }
    for (key, value) in switches {
        command.arg("--set").arg(format!("{key}={value}"));
    }
    command.args(args);
    command
}

#[test]
fn native_nvidia_play_keeps_f1_defaults_and_passes_profile_overrides() {
    let root = std::env::temp_dir().join(format!("vilauncher-nvidia-play-{}", std::process::id()));
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    let script = root.join("scripts/play-foxhound.ps1");
    std::fs::write(&script, "$settings = @{\nVICTORY_DLSS = 'quality'\n}").unwrap();
    let mut launch = test_launch(root.clone());
    launch.foxhound_preset = true;
    launch.extra = "VICTORY_DLSS=quality\nVICTORY_AMBIENT=0.6".into();
    let help = "--series-s --res --dlss --set --no-framegen-ready";
    assert!(has_native_play(help) && !has_native_play("--series-s --res"));
    let (args, _) = native_nvidia_args(&launch, help).unwrap();
    let command = native_nvidia_command(
        &root.join("victory.exe"),
        &root,
        &test_project(),
        &launch,
        &args,
    );
    let command_args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect();
    assert_eq!(command_args[0], "play");
    assert!(command_args.iter().any(|arg| arg == "--series-s"));
    assert!(command_args.iter().any(|arg| arg == "VICTORY_AMBIENT=0.6"));
    assert!(!command_args
        .iter()
        .any(|arg| arg.starts_with("VICTORY_DLSS=")));
    launch.args = vec!["--strict".into()];
    assert!(native_nvidia_args(&launch, help)
        .unwrap_err()
        .contains("--strict"));
    // `run`'s console flag is said the `play` way, and no output refuses `play`.
    launch.series_s = false;
    launch.args = vec!["--console".into(), "series-s".into()];
    for output in [
        OutputResolution::P720,
        OutputResolution::P936,
        OutputResolution::Screen,
    ] {
        launch.output = output;
        let (args, notes) = native_nvidia_args(&launch, help).unwrap();
        assert_eq!(args, ["--series-s"]);
        assert_eq!(notes.len(), 1, "{output:?}");
    }
    launch.args = vec!["--console=series-x".into(), "--dlss".into(), "dlaa".into()];
    launch.output = OutputResolution::P1080;
    let (args, notes) = native_nvidia_args(&launch, help).unwrap();
    assert_eq!(args, ["--res", "1080to1440", "--dlss", "dlaa"]);
    assert!(notes.is_empty());
    std::fs::remove_file(script).unwrap();
    std::fs::remove_dir(root.join("scripts")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

/// The program of a project that is not started the VIctory way: its archive's program, else
/// the one its Rust build made.
fn standalone_program(p: &Project) -> Result<PathBuf, String> {
    if let Some(exe) = p.archive_program() {
        return Ok(exe);
    }
    let exe = rust_install(&p.repo)
        .and_then(|install| install.executable)
        .ok_or("This Rust workspace has no runnable binary.")?;
    Ok(target_dir(&p.repo).join(exe))
}

/// The harness run's watch, once the job reached the game's own start ("Playing"): the fixes,
/// shader steps and warm-up before it are not what the scenario judges.
fn harness_of(j: &Job) -> Option<Arc<crate::harness::Live>> {
    j.harness.clone().filter(|_| j.stage == msg_str!("Playing"))
}

/// Developer mode's test harness (harness.rs): one start the way Run in console does it, with the
/// scenario's switches and arguments, watched by it. The verdict stays with the job; the end of
/// [`App::start`] writes it, scrubbed. Ok only when it passed.
fn harness_run(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    scenario: &crate::harness::Scenario,
) -> Result<(), String> {
    use crate::harness;
    let fork = p.archive_program().is_some_and(|exe| is_victory_fork(&exe));
    let defaults: &[&str] = if !p.runs_standalone() || fork {
        harness::VICTORY_FAIL_MARKERS
    } else {
        &[]
    };
    let live = Arc::new(harness::Live::new(scenario.clone(), defaults)?);
    for (name, value) in &scenario.env {
        l.extra.push_str(&format!(
            "
{name}={value}"
        ));
    }
    l.args.extend(scenario.args.iter().cloned());
    let data = project_data(&p.repo);
    let crashes = harness::crash_sizes(&data);
    {
        let mut j = job.lock().unwrap();
        j.log.push(format!(
            "Test harness: scenario {} ({} s at most, up for {} s).",
            scenario.name, scenario.timeout_s, scenario.min_alive_s
        ));
        j.harness = Some(live.clone());
    }
    let result = play(job, ctx, p, l, &saves::LaunchSave::Continue);
    let stopped = job.lock().unwrap().stopped;
    let commit = std::fs::read_to_string(built_file(&p.repo))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let verdict = live.verdict(
        &p.repo,
        result.err(),
        stopped,
        harness::crash_growth(&data, &crashes),
        commit,
    );
    let outcome = verdict.result;
    let first = verdict.reasons.first().cloned();
    let mut j = job.lock().unwrap();
    j.log.push(format!(
        "Test harness: {} ({} s).",
        outcome.word().to_uppercase(),
        verdict.duration_s
    ));
    for reason in &verdict.reasons {
        j.log.push(format!("  {reason}"));
    }
    j.harness = None;
    j.harness_verdict = Some((verdict, None));
    match outcome {
        harness::Outcome::Pass => Ok(()),
        _ => Err(first.unwrap_or_else(|| "the test harness run did not pass".into())),
    }
}

/// Writes the job's harness verdict to `logs/harness/` and names the file in the log.
fn write_harness_verdict(job: &Arc<Mutex<Job>>, p: &Project, private: &[String]) {
    let mut j = job.lock().unwrap();
    let Some((verdict, file)) = j.harness_verdict.as_mut() else {
        return;
    };
    let line = match crate::harness::write(&workspace(), &slug(&p.repo), verdict, private) {
        Ok(path) => {
            let line = format!("Test harness verdict: {}", path.display());
            *file = Some(path);
            line
        }
        Err(error) => format!("Test harness: the verdict could not be written: {error}"),
    };
    j.log.push(line);
}

/// How a standalone project starts: whether it is a VIctory fork shipped under another name,
/// and the `run` command of another program, when it has one.
fn standalone_start(p: &Project, l: &Launch) -> (bool, Option<start_fixes::RunCli>) {
    standalone_start_with(p, &l.program_args)
}

/// Whether Play of `p` asks which save to start from: a game build, and a standalone one
/// that is started the VIctory way, with the launcher's saves (a renamed fork, or a program
/// with VIctory's `run` command: CNF's larp, Darner; #413). `program_args` are the player's own
/// arguments for the program.
fn asks_for_save(p: &Project, program_args: &[String]) -> bool {
    if !p.runs_standalone() {
        return true;
    }
    let (fork, cli) = standalone_start_with(p, program_args);
    fork || cli == Some(start_fixes::RunCli::Victory)
}

fn standalone_start_with(
    p: &Project,
    program_args: &[String],
) -> (bool, Option<start_fixes::RunCli>) {
    // A Victory fork shipped under another name (RAZDA4A_XEN.exe) is played the Victory way,
    // not run bare: it exports the Agility symbols and has a `run` command.
    let fork = p.archive_program().is_some_and(|exe| is_victory_fork(&exe));
    // Another program the player gave no arguments of their own to: its `run` command, when it
    // has one, says how it starts a game. Run bare, such a program only prints its help and
    // ends with exit code 2 (a renamed fork such as Leonida or vesper; AnyXboxX's wrapper).
    let cli = if p.runs_standalone() && !fork && program_args.is_empty() {
        standalone_program(p)
            .ok()
            .map(|exe| crate::platform::program_for(&exe).0)
            .filter(|exe| {
                std::fs::read(exe).is_ok_and(|bytes| start_fixes::names_console_titles(&bytes))
            })
            .and_then(|exe| victory_help(&exe, "run"))
            .and_then(|help| start_fixes::run_cli(&help))
    } else {
        None
    };
    (fork, cli)
}

/// A standalone program that starts without the game folder: not a fork, and no `run`
/// command that is given the game (#285, #292: vesper was started with a game program that
/// the skipped game-files check would have found missing).
fn runs_without_game(p: &Project, l: &Launch) -> bool {
    p.runs_standalone() && standalone_start(p, l) == (false, None)
}

/// Starts the installed build of `p`, warming its shaders first when the player asked for that.
fn play(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    choice: &saves::LaunchSave,
) -> Result<(), String> {
    job.lock().unwrap().telemetry =
        Some(crate::telemetry::Observer::new(crate::telemetry::Context {
            slug: slug(&p.repo),
            gpu: l.gpu_vendor,
            switches: l.extra.clone(),
            agility: None,
        }));
    place_build_outputs(job, p);
    let (fork, standalone_cli) = standalone_start(p, l);
    let fork_run = standalone_cli == Some(start_fixes::RunCli::Victory);
    if fork_run {
        job.lock().unwrap().log.push(
            "This build has VIctory's run command: starting it with run and the game.".into(),
        );
    }
    if p.runs_standalone() && !fork && !fork_run {
        let raw = standalone_program(p)?;
        // A `.app` runs its own program; anything else is checked first.
        let (exe, dir) = crate::platform::program_for(&runnable(raw)?);
        prefer_main_gpu(job, p, l, &exe);
        let mut command = Command::new(&exe);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        command.args(&l.program_args);
        give_fidelityfx(&mut command, &exe, &l.extra, &|line| {
            job.lock().unwrap().log.push(line)
        });
        if let Some(start_fixes::RunCli::GameDir { console, repo }) = standalone_cli {
            let root = repo_dir(&p.repo);
            let source = root
                .is_dir()
                .then(|| cargo_workspace(&root).unwrap_or(root));
            command.args(start_fixes::game_dir_args(
                console,
                repo,
                &l.game_dir,
                l.series_s,
                source.as_deref(),
            ));
            // Such a wrapper builds and starts VIctory itself: it gets the tools' PATH, and the
            // launcher's saves and cache folders.
            let tools = tools::cargo();
            for (key, value) in tools.get_envs() {
                if let Some(value) = value {
                    command.env(key, value);
                }
            }
            let data = project_data(&p.repo);
            let _ = std::fs::create_dir_all(&data);
            command
                .env("VICTORY_DATA_DIR", data)
                .env("VICTORY_CACHE_DIR", run_cache(&p.repo, &l.game_dir));
            job.lock().unwrap().log.push(
                "This build starts the game with run --game-dir: giving it the game folder.".into(),
            );
        }
        stage(job, ctx, msg_str!("Checking known problems"));
        run_fixes(job, ctx, p, l, false)?;
        prepare_pad_bridge(job, &exe);
        stage(job, ctx, msg_str!("Playing"));
        job.lock().unwrap().stoppable = true;
        job.lock().unwrap().last_log.clear();
        let _ = std::fs::remove_file(project_state(&p.repo).join("last-run.txt"));
        let (bar, started) = (l.ingame_bar, crate::ingame_bar::now_ms());
        let quit = l.quit_hotkey;
        let result = run_with(job, ctx, &mut command, |pid| {
            record_play_spawn(job, p, pid);
            follow_with_bar(job, p, bar, pid, started);
            follow_quit_hotkey(job, quit, pid);
            if let Err(error) = build_activity::BuildActivity::record_run(&target_dir(&p.repo)) {
                job.lock()
                    .unwrap()
                    .log
                    .push(format!("Could not record the launch: {error}"));
            }
        });
        let stopped = {
            let mut j = job.lock().unwrap();
            j.stoppable = false;
            j.pid = None;
            j.stopped
        };
        // A program that runs on its own (an archive's LocalBuild.exe, #449) is read for known
        // problems too: its exit code may be the only sign, as for a lost graphics device.
        if let (Err(error), false) = (&result, stopped) {
            report_known_problems(job, p, l, error);
        }
        return result;
    }
    let (exe, _) = crate::platform::program_for(&runnable(project_exe(p)?)?);
    prefer_main_gpu(job, p, l, &exe);
    // A runtime with its own launch profile (larp): started as its own launch script does.
    let profile = crate::launch_profile::for_program(&exe);
    let version = installed_version(&p.repo);
    if profile.is_some() {
        follow_reshade(job, p);
    }
    if let Some(profile) = profile {
        if version.as_deref().is_some_and(|v| profile.is_broken(v)) {
            return Err(msg!(
                "This version of the build is known to be broken, so Play is stopped. Press Update to install a fixed one."
            ));
        }
        // Without its compiled replacement shaders the runtime stops at once with its own
        // "no replacement shaders" error (#375): say what is missing instead.
        // The author's package's, when the build made none (launch_profile.rs, OFFER_PREBUILT).
        if profile.replacements.is_some() {
            if let Err(error) = ensure_replacements(job, ctx, p, profile, &exe) {
                let others = replacement_places(&p.repo, profile);
                let looked: Vec<String> = others.iter().map(|d| d.display().to_string()).collect();
                job.lock().unwrap().log.push(format!(
                    "{}. Looked beside {}, two folders up, and at {}.",
                    error.reason(),
                    exe.display(),
                    looked.join(", ")
                ));
                return Err(error.explain());
            }
        }
    }
    // Quick known problems are repaired and checked before the game starts; one that cannot
    // be repaired stops the launch here, rather than starting a game that will fail. Heavy ones
    // (a tool install, a rebuild) are left to Fix and verify.
    stage(job, ctx, msg_str!("Checking known problems"));
    run_fixes(job, ctx, p, l, false)?;
    // A damaged or missing game program stops Play now, before minutes of shader work it would waste.
    if let Some(problem) = game_program_problem(&l.game_dir) {
        return Err(problem);
    }
    // larp's documented stops from an incomplete game copy, checked before its long first run.
    if profile.is_some_and(|profile| profile.id == "larp") {
        let (stop, notes) = larp_game_folder_problem(&l.game_dir);
        job.lock().unwrap().log.extend(notes);
        if let Some(stop) = stop {
            return Err(stop);
        }
    }
    let cache = run_cache(&p.repo, &l.game_dir);
    if cache != project_cache(&p.repo) {
        job.lock().unwrap().log.push(format!(
            "The launcher's folder is inside the game folder, where builds refuse a cache: this run's cache is {}. Choose an install folder outside the game folder (Settings) to keep everything in one place.",
            cache.display()
        ));
    }
    // After the fixes, which may have put the Agility SDK beside the program.
    let agility = diagnose::agility_in_use(&exe, &repo_dir(&p.repo));
    if let Some(telemetry) = job.lock().unwrap().telemetry.as_mut() {
        telemetry.agility(agility);
        // Measured from here: 0 when nothing needed preparing.
        telemetry.add_shader_prep(0.0);
    }
    // A profile's runtime makes its pipelines itself, on its first run.
    if l.warm_first && profile.is_none() {
        if let Err(e) = warm(job, ctx, p, l) {
            if job.lock().unwrap().stopped {
                return Err("stopped".into());
            }
            job.lock().unwrap().log.push(warm_up_failed_line(&e));
        }
    }
    prepare_ahead(job, ctx, p, l, &exe)?;
    prepare_pad_bridge(job, &exe);
    stage(job, ctx, msg_str!("Playing"));
    // The build's folder: its repo for a build made here, else the program's own folder.
    let root = repo_dir(&p.repo);
    let root = if root.is_dir() {
        cargo_workspace(&root).unwrap_or(root)
    } else {
        exe.parent().map_or(root, Path::to_path_buf)
    };
    // A build whose own `play` applies the F1 menu's saved choices is started through it: through
    // `run`, those choices would never apply, and its "save and restart" could not restart.
    let native = match victory_help(&exe, "play")
        .filter(|help| profile.is_none() && has_native_play(help))
    {
        None => None,
        Some(help) => match native_nvidia_args(l, &help) {
            Ok((args, notes)) => {
                job.lock().unwrap().log.extend(notes);
                Some(native_nvidia_command(&exe, &root, p, l, &args))
            }
            Err(reason) => {
                job.lock().unwrap().log.push(format!(
                    "Not starting through this build's own play, so the F1 menu's saved choices do not apply this time: {reason}. Remove it from Launch options to use them."
                ));
                None
            }
        },
    };
    // A build started through its own `play` applies the F1 menu's choices itself and restarts
    // itself for those that need it; it also drops every switch given as an environment
    // variable (play.rs's KEPT). The launcher's F1 watcher, which closes the game whenever the
    // menu's file changes, would close it at every F1 change, even one applied at once.
    let native_start = native.is_some();
    let project_data = project_data(&p.repo);
    let data = saves::prepare(&project_data, choice)
        .map_err(|error| format!("Could not prepare saves: {error}"))?;
    // The game's crash log (`<data>\<title id>\crashes.log`) names where it stopped, which its
    // output may not (larp writes it there only): what it gains is read for a failed run.
    let crash_sizes = crate::harness::crash_sizes(&data);
    let mut c = if let Some(profile) = profile {
        profile_command(
            job,
            profile,
            l,
            &exe,
            &replacement_places(&p.repo, profile),
            &cache,
            &data,
            version.as_deref(),
            larp_asks_itself(&p.repo),
        )
    } else if let Some(command) = native {
        job.lock()
            .unwrap()
            .log
            .push("Using native NVIDIA Play for saved F1 settings.".into());
        command
    } else {
        let mut command = Command::new(&exe);
        command
            .arg("run")
            .arg(l.game_dir.join(EXE_NAME))
            .arg("--execute");
        let explicit_console = l
            .args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg == "--console" || arg.starts_with("--console="));
        // A fork's own launch .bat runs it as Series S; the player's output choice still wins.
        let fork_series_s = fork && l.output == OutputResolution::Default;
        let series_s = l.series_s || fork_series_s;
        if !explicit_console && (series_s || l.output != OutputResolution::Default) {
            command.args(["--console", if series_s { "series-s" } else { "series-x" }]);
        }
        // The player's own: more `run` flags, and after `--` the game's.
        command.args(&l.args);
        // Before the Launch options lines, which win (victory_env).
        for (key, value) in run_memory_switches(&p.repo, &exe, l.graphics.memory) {
            command.env(key, value);
        }
        victory_env(&mut command, p, l);
        command
    };
    if data != project_data && profile.is_none() {
        c.env("VICTORY_DATA_DIR", &data);
    }
    give_fidelityfx(&mut c, &exe, &l.extra, &|line| {
        job.lock().unwrap().log.push(line)
    });
    prepare_linux_runner(job, p, l, &exe, &root, &mut c)?;
    let fullscreen = l.fullscreen;
    let game_dir = l.game_dir.clone();
    let (bar, started) = (l.ingame_bar, crate::ingame_bar::now_ms());
    let quit = l.quit_hotkey;
    job.lock().unwrap().stoppable = true;
    job.lock().unwrap().last_log.clear();
    let _ = std::fs::remove_file(project_state(&p.repo).join("last-run.txt"));
    let spawned = |pid| {
        record_play_spawn(job, p, pid);
        if p.local_exe.is_none() {
            if let Err(error) = build_activity::BuildActivity::record_run(&target_dir(&p.repo)) {
                job.lock()
                    .unwrap()
                    .log
                    .push(format!("Could not record the launch: {error}"));
            }
        }
        if fullscreen {
            fullscreen::keep_borderless(pid);
        }
        follow_with_bar(job, p, bar, pid, started);
        follow_quit_hotkey(job, quit, pid);
        // The game's own splash covers the start until its window is up.
        let job = job.clone();
        crate::splash::cover_start(&game_dir, pid, fullscreen, move || {
            job.lock().unwrap().pid == Some(pid)
        });
    };
    let result = if let Some(preset) = l.vicemods_preset.as_deref() {
        play_through_vice_mods(job, p, &exe, &c, preset, spawned)
    } else if profile.is_some() {
        // Not the F1 watcher: a profile's runtime has its own menu.
        run_with(job, ctx, &mut c, spawned)
    } else if native_start {
        let result = run_with(job, ctx, &mut c, spawned);
        // The build applied the F1 menu's choices itself: the session record reads them back,
        // from the file its `play` reads (`victory-settings.txt`), else Neptune's menu file.
        let menu = victory_menu_file()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .or_else(f1_menu_text);
        job.lock().unwrap().native_menu = Some(menu.unwrap_or_default());
        result
    } else {
        run_until_f1_restart(job, ctx, &mut c, l, spawned)
    };
    // The player's Stop is not a crash: nothing is reported for it.
    let stopped = {
        let mut j = job.lock().unwrap();
        j.stoppable = false;
        j.pid = None;
        j.stopped
    };
    if let (Err(error), false) = (&result, stopped) {
        let crashes = crate::harness::crash_growth(&data, &crash_sizes);
        if !crashes.is_empty() {
            let mut j = job.lock().unwrap();
            j.log.push("The game's crash log gained:".to_owned());
            j.log.extend(crashes);
        }
        report_known_problems(job, p, l, error);
    }
    result
}

/// Play with a Vice Mods VI preset: the launcher profile beside the program (the save and cache
/// folders and the player's larp options from `c`, the command a clean Play would run), then
/// `vicemods://play` with the build and the preset. The app switches to the preset, puts its
/// mods in place and starts the build through its loader. The launcher then finds the game by
/// its program and follows it as its own: the in-game bar, the quit keys, Stop, the update lock.
fn play_through_vice_mods(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    exe: &Path,
    c: &Command,
    preset: &str,
    spawned: impl FnOnce(u32),
) -> Result<(), String> {
    use crate::vicemods_bridge as bridge;
    let say = |line: String| job.lock().unwrap().log.push(line);
    if let Some(profile) = bridge::profile_from(c) {
        match bridge::write_profile(exe, &profile) {
            Ok(bridge::Written::At(path)) => {
                // Kept beside the build's state too, to put back after an update.
                let _ = std::fs::create_dir_all(project_state(&p.repo));
                let _ = std::fs::copy(&path, project_state(&p.repo).join(bridge::PROFILE_FILE));
                say(format!("Wrote the launcher profile {}.", path.display()));
            }
            Ok(bridge::Written::Refused(why)) => {
                // vm6's loader refuses a profile whose folders go through a reparse point.
                let _ = std::fs::remove_file(project_state(&p.repo).join(bridge::PROFILE_FILE));
                say(format!(
                    "No launcher profile: the launcher's save or cache folder is {}, which vm6's loader does not accept. Modded play keeps its own saves.",
                    match why {
                        bridge::OwnSaves::OneDrive => "in OneDrive",
                        bridge::OwnSaves::Link => "behind a junction or link",
                    }
                ));
            }
            Err(error) => say(format!("Could not write the launcher profile: {error}")),
        }
    }
    let link = bridge::play_link(&vicemods_build_id(&p.repo), Some(preset))?;
    say(format!(
        "Asking Vice Mods VI to start the build with preset {preset}: {link}"
    ));
    bridge::send(&link).map_err(|error| msg!("Could not reach Vice Mods VI: {error}"))?;
    // The app may ask the player first (the first time, or to sign in): up to five minutes.
    let started = Instant::now();
    let pid = loop {
        if job.lock().unwrap().stopped {
            return Err("stopped".into());
        }
        if let Some(pid) = crate::platform::pid_of_program(exe) {
            break pid;
        }
        // A build the app has not taken from the launcher's list (by its id) opens its Game
        // installs instead of the game: that is "not set up there yet", said at once.
        let waited = started.elapsed();
        if waited > std::time::Duration::from_secs(8) && waited.as_millis() % 4000 < 500 {
            let id = vicemods_build_id(&p.repo);
            let known = crate::vicemods_status::read().is_none_or(|s| s.linked(&id).is_some());
            if !known {
                return Err(msg!(
                    "Vice Mods VI hasn't set up {build} yet. Set it up there, then press Play again.",
                    build = p.name.clone()
                ));
            }
        }
        if started.elapsed() > std::time::Duration::from_secs(300) {
            return Err(msg!(
                "Vice Mods VI did not start the game. Open Vice Mods VI to see why, then press Play again."
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    };
    say(format!("Vice Mods VI started the game (process {pid})."));
    spawned(pid);
    while crate::platform::process_alive(pid) && !job.lock().unwrap().stopped {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(())
}

/// Copies the saves Vice Mods VI's larp loader keeps in the build's own folder
/// (`<program folder>\data`, until the loader takes the launcher profile) into the build's save
/// backups, where Restore offers them. Nothing for other builds or a folder with no save.
fn keep_modded_saves(job: &Arc<Mutex<Job>>, p: &Project) {
    let Ok(exe) = project_exe(p) else {
        return;
    };
    if p.local_exe.is_some() || crate::vicemods_bridge::runtime_of(&p.repo, &exe) != "cnf-larp" {
        return;
    }
    let Some(data) = exe.parent().map(|dir| dir.join("data")) else {
        return;
    };
    let root = save_import::backup_root(&p.repo);
    let line = match saves::backup_from(&root, &data, "modded", None) {
        Ok(Some(id)) => format!(
            "Copied the modded saves in {} to the save backups ({id}).",
            data.display()
        ),
        Ok(None) => return,
        Err(error) => format!(
            "Could not copy the modded saves in {}: {error}",
            data.display()
        ),
    };
    job.lock().unwrap().log.push(line);
}

/// Puts the build's launcher profile back beside its program after an install or update
/// replaced the folder (the copy kept at the last modded Play). Nothing when there is none.
fn restore_launcher_profile(p: &Project) {
    let kept = project_state(&p.repo).join(crate::vicemods_bridge::PROFILE_FILE);
    if let (true, Ok(exe)) = (kept.is_file(), project_exe(p)) {
        if let Some(dir) = crate::vicemods_bridge::profile_root(&exe) {
            let _ = std::fs::copy(&kept, dir.join(crate::vicemods_bridge::PROFILE_FILE));
        }
    }
}

/// Plays a Windows build on Linux through Proton or Wine (#401): the project's Wine settings
/// (its env preset for this card, else the launcher's defaults; env_preset.rs) under what the
/// launcher and the player already set, the discrete card on a laptop with two, and
/// Microsoft's d3dcompiler_47.dll beside the program when the settings load only that copy.
/// Nothing for any other program or system.
fn prepare_linux_runner(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &Launch,
    exe: &Path,
    root: &Path,
    c: &mut Command,
) -> Result<(), String> {
    let Some(runner) = crate::runner::for_program(exe).filter(|runner| runner.is_linux()) else {
        return Ok(());
    };
    let repo = repo_dir(&p.repo);
    let roots: Vec<&Path> = if repo == root {
        vec![root]
    } else {
        vec![root, &repo]
    };
    let (mut vars, preset) = crate::env_preset::for_build(&roots, l.vram_gb);
    let vendors: Vec<Option<&str>> = l.hardware.gpus.iter().map(|(vendor, _)| *vendor).collect();
    vars.extend(
        crate::env_preset::offload(&vendors)
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string())),
    );
    let mut lines = vec![match &preset {
        Some(preset) => format!("Wine settings from the project's {}.", preset.display()),
        None => "The project has no Linux env preset: using the launcher's Wine defaults.".into(),
    }];
    crate::env_preset::fill(c, &vars, |key| std::env::var_os(key).is_some());
    // The overrides the launcher set (the preset's or its defaults), else the player's own.
    let ours = c
        .get_envs()
        .find(|(key, _)| *key == "WINEDLLOVERRIDES")
        .and_then(|(_, value)| value)
        .map(|value| value.to_string_lossy().into_owned());
    let overrides = ours
        .clone()
        .or_else(|| std::env::var("WINEDLLOVERRIDES").ok())
        .unwrap_or_default();
    if crate::proton::needs_own_d3dcompiler(&overrides) {
        let others = std::env::var_os("HOME")
            .map(|home| crate::proton::other_system32s(Path::new(&home)))
            .unwrap_or_default();
        match crate::proton::place_d3dcompiler(
            exe,
            runner.prefix().as_deref(),
            &l.game_dir,
            &others,
        ) {
            Ok(Some(line)) => lines.push(line),
            Ok(None) => {}
            // No copy of Microsoft's on this PC (#407): with the launcher's own settings, play
            // with Wine's compiler rather than not at all, and say where Microsoft's goes.
            Err(folder) if ours.is_some() => {
                c.env(
                    "WINEDLLOVERRIDES",
                    crate::proton::allow_wines_d3dcompiler(&overrides),
                );
                lines.push(format!(
                    "Microsoft's d3dcompiler_47.dll was not found on this PC, so Wine's own is used. With it the world can draw black while menus show. To get Microsoft's, run `winetricks -q d3dcompiler_47` (it goes into ~/.wine, where the launcher finds it), or put your own copy in {}, then press Play again.",
                    folder.display()
                ));
            }
            Err(folder) => {
                job.lock().unwrap().log.extend(lines);
                let folder = folder.display();
                return Err(msg!(
                    "This build needs Microsoft's d3dcompiler_47.dll to run through Proton, and it was not found. Put your own copy of d3dcompiler_47.dll in {folder}, then press Play again."
                ));
            }
        }
    }
    // The first start through the runner: Proton makes its prefix, and the shaders are
    // translated while the game loads.
    let started = project_state(&p.repo).join("runner-started");
    if !started.exists() {
        lines.push(FIRST_RUNNER_START.to_owned());
        let _ = std::fs::create_dir_all(project_state(&p.repo))
            .and_then(|_| std::fs::write(&started, b""));
    }
    job.lock().unwrap().log.extend(lines);
    Ok(())
}

/// Said in the Play log the first time a Windows build starts through Proton or Wine.
const FIRST_RUNNER_START: &str = msg_str!("First start through Proton: the shaders are translated while the game loads, so this launch can take several minutes. Later launches reuse them.");

/// The in-game bar over the game just started (ingame_bar.rs), when the player turned it on.
/// `started`: when Play started it, kept across the F1 menu's restarts.
fn follow_with_bar(job: &Arc<Mutex<Job>>, p: &Project, on: bool, pid: u32, started: u64) {
    if !on {
        return;
    }
    let built = std::fs::read_to_string(built_file(&p.repo)).ok();
    let build = crate::ingame_bar::build_label(built.as_deref());
    let job = job.clone();
    crate::ingame_bar::follow(pid, p.name.clone(), build, started, move || {
        job.lock().unwrap().pid == Some(pid)
    });
}

/// The quit hotkey (quit_hotkey.rs) for the game just started: pressed in its window, it
/// closes the game as Stop does. Watched until the game ends or an F1 restart starts another.
fn follow_quit_hotkey(job: &Arc<Mutex<Job>>, keys: crate::quit_hotkey::Setting, pid: u32) {
    crate::quit_hotkey::set_current(keys);
    let (running, log, stop) = (job.clone(), job.clone(), job.clone());
    crate::quit_hotkey::follow(
        pid,
        move || {
            let j = running.lock().unwrap();
            j.pid == Some(pid) && !j.stopped
        },
        move |line| log.lock().unwrap().log.push(line),
        move |combo| {
            stop.lock()
                .unwrap()
                .log
                .push(format!("Closed with the quit hotkey ({combo})."));
            crate::ingame_bar::mark_stopping();
            actions::stop_play(&stop);
        },
    );
}

/// Puts the PS4/PS5 controller bridge beside the program about to start when the player
/// turned it on (pad_bridge.rs), every Play, so a project's update cannot lose it.
fn prepare_pad_bridge(job: &Arc<Mutex<Job>>, exe: &Path) {
    if let Some(line) = crate::pad_bridge::prepare(exe, &workspace()) {
        job.lock().unwrap().log.push(line);
    }
}

/// After the game stopped badly, names the known problems in its output and keeps those
/// lines for the next start, even across a launcher restart. Nothing is restarted: a fix
/// that can be repaired runs before the next Play.
fn report_known_problems(job: &Arc<Mutex<Job>>, p: &Project, l: &Launch, ended: &str) {
    let mut j = job.lock().unwrap();
    let mut lines = known_problem_lines(&j);
    // How the game ended, as its exit code can be the only sign of the cause: a game that
    // lost its graphics device may exit with 0x887a0005 without printing it (#400).
    lines.push(ended.to_string());
    let data = project_state(&p.repo);
    let kept = std::fs::create_dir_all(&data)
        .and_then(|_| std::fs::write(data.join("last-run.txt"), lines.join("\n")));
    if let Err(error) = kept {
        j.log
            .push(format!("Could not keep the last output: {error}"));
    }
    let context = diagnose::LogContext {
        script_switches: l.script_switches,
        agility_in_place: project_exe(p)
            .is_ok_and(|exe| diagnose::agility_ready(&exe, &repo_dir(&p.repo))),
        commit_fix: commit_fix_reach(p, l),
        larp: project_exe(p).is_ok_and(|exe| {
            crate::launch_profile::for_program(&exe).is_some_and(|pr| pr.id == "larp")
        }),
        nvidia: l
            .hardware
            .gpus
            .iter()
            .any(|(vendor, _)| *vendor == Some("nvidia")),
    };
    for finding in diagnose::from_log_in(&lines, context) {
        j.log.push(found_in_output_line(&finding));
    }
}

/// The log's line for a known problem found after the game stopped. Only a quick fix is
/// "repaired automatically before the next Play": a heavy one (the driver page) is left out of
/// the fixes Play runs, so only Fix and verify does it (#448).
fn found_in_output_line(finding: &diagnose::Finding) -> String {
    let action = match (finding.fix, finding.heavy) {
        (Some(_), false) => " It is repaired automatically before the next Play.",
        (Some(_), true) => " Fix and verify does this; Play does not.",
        (None, _) => "",
    };
    format!(
        "Found in the game's output: {} {}{action}",
        finding.title, finding.detail
    )
}

#[test]
fn only_a_quick_fix_is_repaired_before_the_next_play() {
    // #448: larp's lost device; telemetry said "fixes none", and the driver page, a heavy fix
    // that Play never runs, was said to be repaired automatically.
    let lines = [
        r#"ERROR: "<private>\target\larpcity_larp\release\larp.exe" ended with exit code: 0x887a0005"#,
    ];
    let context = diagnose::LogContext {
        commit_fix: diagnose::CommitFix::SeriesS,
        larp: true,
        ..diagnose::LogContext::default()
    };
    let said: Vec<String> = diagnose::from_log_in(&lines, context)
        .iter()
        .map(found_in_output_line)
        .collect();
    let driver = said
        .iter()
        .find(|line| line.contains("driver may be behind"))
        .expect("the driver page");
    assert!(!driver.contains("repaired automatically"), "{driver}");
    assert!(driver.contains("Fix and verify"), "{driver}");
    let device = said
        .iter()
        .find(|line| line.contains("stopped responding"))
        .expect("the device");
    assert!(device.contains("repaired automatically"), "{device}");
    assert!(!device.contains("lowers the render scale"), "{device}");
    // A program started bare: nothing reaches it, so nothing is repaired.
    let bare = diagnose::LogContext {
        commit_fix: diagnose::CommitFix::Nothing,
        ..diagnose::LogContext::default()
    };
    let device = diagnose::from_log_in(&lines, bare)
        .iter()
        .map(found_in_output_line)
        .find(|line| line.contains("stopped responding"))
        .unwrap();
    assert!(!device.contains("repaired automatically"), "{device}");
}

/// The output read for known problems after the game stopped: the lines that named one
/// earlier in the session (telemetry keeps them), then the last 400. A cause that scrolled
/// out of the last lines still decides the advice and the fix, as it does the session's
/// telemetry (#328: Windows' commit ran short long before the end, and only the card's
/// memory fix was offered).
fn known_problem_lines(j: &Job) -> Vec<String> {
    let tail: Vec<String> = j.log.iter().rev().take(400).rev().cloned().collect();
    let mut lines: Vec<String> = j
        .telemetry
        .as_ref()
        .map(|telemetry| {
            telemetry
                .kept()
                .iter()
                .filter(|line| !tail.contains(line))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    lines.extend(tail);
    lines
}

#[cfg(test)]
#[test]
fn the_whole_sessions_known_problems_decide_the_advice() {
    // #328: Windows' commit ran short early; the end shows only a refusal and the lost device.
    let early = "WARN victory_gpu::memguard: allocation found 112 MB left to commit (RAM and page file) size=268435456".to_string();
    let mut job = Job {
        telemetry: Some(crate::telemetry::Observer::new(
            crate::telemetry::Context::default(),
        )),
        ..Default::default()
    };
    let mut log = vec![early.clone()];
    log.extend((0..500).map(|n| format!("INFO title: streaming {n}")));
    log.push(r#"WARN victory_gpu::pipeline::refused: host pipeline failed (logged once per key) key="37e19ccb4f889f63" stage="compute" hr=0x8007000e lacks="" reason="compute 0x8007000e""#.into());
    log.push("ERROR victory_gpu::device: DXGI_ERROR_DEVICE_REMOVED 0x887A0005".into());
    for line in &log {
        job.telemetry.as_mut().unwrap().observe(line);
    }
    job.log = log;
    let lines = known_problem_lines(&job);
    assert_eq!(lines.len(), 401, "the kept early line, then the last 400");
    assert_eq!(lines[0], early);
    let found = diagnose::from_log(&lines);
    assert!(found
        .iter()
        .any(|f| f.fix == Some(diagnose::FIX_COMMIT_MEMORY)));
    assert!(!found
        .iter()
        .any(|f| f.fix == Some(diagnose::FIX_GRAPHICS_MEMORY)));
    // The last lines alone offered the card's memory fix.
    assert!(diagnose::from_log(&lines[1..])
        .iter()
        .any(|f| f.fix == Some(diagnose::FIX_GRAPHICS_MEMORY)));
}

/// Runs `c`, its output lines into the job's log.
fn run(job: &Arc<Mutex<Job>>, ctx: &Ctx, c: &mut Command) -> Result<(), String> {
    run_with(job, ctx, c, |_| {})
}

/// Runs a Cargo build, `build(locked)`, with `--locked` when the project has a Cargo.lock. A
/// Cargo.lock its maker left behind Cargo.toml (#352: it still named the project's previous
/// version) makes `--locked` refuse before anything is built; the build then runs once more
/// without it, as for a project with no Cargo.lock, and Cargo brings the lock up to date.
fn build_locked(
    job: &Arc<Mutex<Job>>,
    has_lockfile: bool,
    mut build: impl FnMut(bool) -> Result<(), String>,
) -> Result<(), String> {
    let total = |j: &Job| j.omitted_log_lines + j.log.len();
    let before = total(&job.lock().unwrap());
    let result = build(has_lockfile);
    if result.is_err() && has_lockfile {
        let stale = {
            let j = job.lock().unwrap();
            let added = total(&j).saturating_sub(before).min(j.log.len());
            stale_lockfile(&j.log[j.log.len() - added..])
        };
        if stale {
            job.lock().unwrap().log.push(
                "The project's Cargo.lock is out of date with its Cargo.toml (its maker did not update it), so the build runs again without --locked.".to_owned(),
            );
            return build(false);
        }
    }
    result
}

/// Whether Cargo refused a build because `--locked` met a Cargo.lock it would have to change.
fn stale_lockfile(lines: &[String]) -> bool {
    lines
        .iter()
        .any(|line| line.contains("because --locked was passed to prevent this"))
}

/// [`run`], and the lines it added to the job's log (for reading why it failed).
fn run_logged(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
) -> (Result<(), String>, Vec<String>) {
    let total = |j: &Job| j.omitted_log_lines + j.log.len();
    let before = total(&job.lock().unwrap());
    let result = run(job, ctx, c);
    let j = job.lock().unwrap();
    let added = total(&j).saturating_sub(before).min(j.log.len());
    let lines = j.log[j.log.len() - added..].to_vec();
    (result, lines)
}

/// How long a download waits before each new try after a passing network error.
const DOWNLOAD_RETRY_WAITS: [u64; 2] = [3, 10];

/// Runs the git download `make` builds, again after a pause (3 s, then 10 s) when it failed
/// on a passing network error: a busy server's 502/504, a reset connection (#191, #224).
/// `before_retry` clears what the failed try left. Other failures stop at once.
fn run_download(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    make: impl Fn() -> Command,
    before_retry: impl Fn(),
) -> Result<(), String> {
    run_download_with(job, ctx, make, before_retry, &DOWNLOAD_RETRY_WAITS)
}

/// [`run_download`] with its pauses (seconds) given: one more try than pauses.
fn run_download_with(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    make: impl Fn() -> Command,
    before_retry: impl Fn(),
    waits: &[u64],
) -> Result<(), String> {
    let mut tries = 0;
    loop {
        tries += 1;
        let (result, lines) = run_logged(job, ctx, &mut make());
        let error = match result {
            Ok(()) => return Ok(()),
            Err(_) if tools::repository_gone(&lines).is_some() => {
                return Err(repository_gone_error(job, &lines))
            }
            // #360: git's own certificate list lacks the root of an antivirus or proxy that
            // inspects secure connections. Tried once more with the system's own store (Windows).
            Err(_) if tools::certificate_problem(&lines) => {
                if tools::use_system_certificates() {
                    job.lock().unwrap().log.push(
                        "Git could not check the server's certificate with its own certificate list; trying again with the system's certificate store.".to_owned(),
                    );
                    ctx.request_repaint();
                    before_retry();
                    tries -= 1;
                    continue;
                }
                return Err(msg_str!("The download failed because the connection's security certificate could not be checked. This usually means an antivirus, a firewall or a proxy (at work or school) checks secure connections. Turn off its HTTPS or SSL scanning for a moment, or use another network, then try again.").to_owned());
            }
            Err(error) if tools::transient_network_error(&lines) => error,
            Err(error) => return Err(error),
        };
        let Some(wait) = waits.get(tries - 1).copied() else {
            return Err(msg!(
                "The download failed {tries} times because the server or the network did not answer ({error}). Check the internet connection, or try again in a few minutes: the site may be busy."
            ));
        };
        job.lock().unwrap().log.push(format!(
            "The download failed on a network error; trying again in {wait} s (try {} of {}).",
            tries + 1,
            waits.len() + 1
        ));
        ctx.request_repaint();
        before_retry();
        std::thread::sleep(std::time::Duration::from_secs(wait));
    }
}

/// The player's answer to a download whose repository is gone (#282), in place of git's
/// exit code. A takedown also marks the job's project taken down for this session, so the
/// list shows it as such and Install is not offered again.
fn repository_gone_error(job: &Arc<Mutex<Job>>, lines: &[String]) -> String {
    match tools::repository_gone(lines) {
        Some(tools::RepoGone::TakenDown) => {
            let mut j = job.lock().unwrap();
            j.taken_down = j.repo.clone();
            release::TAKEN_DOWN.into()
        }
        _ => msg!(
            "This project's repository is no longer available: the host says it was removed, made private or blocked, so it cannot be downloaded."
        ),
    }
}

/// [`run`], telling `spawned` the process id once it started.
fn run_with(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    spawned: impl FnOnce(u32),
) -> Result<(), String> {
    run_with_output(job, ctx, c, spawned, Some)
}

/// The SHA-256 of an imported ZIP, recorded at import: the build's identity (session_record.rs).
fn archive_hash_file(repo: &str) -> PathBuf {
    target_dir(repo).join("archive-sha256.txt")
}

/// The build `p` is: its commit, or its imported archive's hash (`git:…` / `zip:…`).
fn build_identity(p: &Project) -> Option<String> {
    let built = std::fs::read_to_string(built_file(&p.repo)).ok();
    let archive = std::fs::read_to_string(archive_hash_file(&p.repo)).ok();
    crate::session_record::build_id(built.as_deref(), archive.as_deref())
}

/// The preset's name as a session record (and so a shared payload) keeps it: a preset from the
/// repo's own scripts by its name; one the player named is "custom", so nothing they typed can
/// reach a public issue.
pub(crate) fn recorded_preset(presets: &[LaunchPreset], name: &str) -> String {
    let from_repo = presets
        .iter()
        .any(|saved| saved.name == name && saved.repo_script.is_some());
    if from_repo {
        name.to_owned()
    } else {
        "custom".to_owned()
    }
}

fn memory_saver_name(memory: MemorySaver) -> &'static str {
    match memory {
        MemorySaver::Normal => "normal",
        MemorySaver::Light => "light",
        MemorySaver::VeryLight => "very-light",
    }
}

/// The PC part of a session record, from what the launcher detected.
fn record_pc(system: Option<&crate::system::SystemInfo>) -> crate::session_record::SessionRecord {
    use crate::system::Vendor;
    let gpu = system.and_then(|s| crate::system::main_gpu(&s.gpus));
    crate::session_record::SessionRecord {
        os: std::env::consts::OS.to_owned(),
        osb: system.and_then(|s| s.os_version.clone()),
        gpu: gpu.map(|g| g.name.clone()),
        gvend: crate::bench::vendor_word(gpu.map_or(Vendor::Other, |g| g.vendor)).to_owned(),
        drv: system.zip(gpu).and_then(|(s, g)| s.driver_of(&g.name)),
        vram: gpu.and_then(|g| g.vram_gb).map(|gb| gb.round() as u32),
        ram: system.and_then(|s| s.ram_gb).map(|gb| gb.round() as u32),
        cpu: system.and_then(|s| s.cpu.clone()),
        ..Default::default()
    }
}

/// Ends the Play's session, if the game started: its record is kept with the project's last ones.
fn finish_session(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &Launch,
    system: Option<&crate::system::SystemInfo>,
    preset: Option<&str>,
) {
    let mut j = job.lock().unwrap();
    let Some(session) = j.session.take() else {
        return;
    };
    let cfg = crate::session_record::launch_cfg(&crate::session_record::LaunchFacts {
        envs: &j.launch_env,
        args: &j.launch_args,
        native_menu: j.native_menu.as_deref(),
        metalfx: l.metalfx.is_some(),
        preset,
        memory_saver: Some(memory_saver_name(l.graphics.memory)),
    });
    let run = j
        .through_runner
        .then(crate::runner::current)
        .flatten()
        .map(|runner| runner.kind_word().to_owned());
    let (tel, diag) = j
        .telemetry
        .take()
        .map(|telemetry| telemetry.finish())
        .unzip();
    let finish = crate::play_stats::Finish {
        stopped_by_player: j.stopped,
        through_runner: j.through_runner,
        record: crate::session_record::SessionRecord {
            b: build_identity(p),
            run,
            cfg,
            tel,
            diag,
            ..record_pc(system)
        },
    };
    drop(j);
    let record = session.finish(finish);
    if let (Some(tel), Some(diag)) = (&record.tel, &record.diag) {
        job.lock()
            .unwrap()
            .log
            .push(crate::telemetry::Observer::summary(tel, diag));
    }
}

fn record_play_spawn(job: &Arc<Mutex<Job>>, p: &Project, pid: u32) {
    let mut job = job.lock().unwrap();
    job.pid = Some(pid);
    // A Stop pressed while the program was starting found no pid to end: end it now.
    if job.stopped {
        crate::platform::stop_program(pid);
    }
    // One Play is one session: a start after the F1 menu's restart adds to it.
    if let Some(session) = job.session.as_mut() {
        session.restarted();
    } else {
        job.session = job
            .play_stats
            .take()
            .map(|history| history.start(project_key(&p.repo)));
        // Discord names only a listed project: a custom one may be a private repository.
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        crate::discord::playing((!p.custom).then_some(p.name.as_str()), since);
    }
}

fn run_with_output(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    spawned: impl FnOnce(u32),
    filter: impl Fn(String) -> Option<String> + Send + Sync + 'static,
) -> Result<(), String> {
    if let Some(runner) = crate::runner::adapt(c) {
        let mut j = job.lock().unwrap();
        j.through_runner = true;
        j.log.push(format!(
            "Starting the Windows program through {}.",
            runner.describe()
        ));
    }
    // A developer run: the exact command (after the runner's wrap) as a script, and a live log.
    let dev_run = {
        let j = job.lock().unwrap();
        j.dev_run.then(|| (j.repo.clone(), j.through_runner))
    };
    if let Some((Some(repo), through_runner)) = dev_run {
        let private = crate::report::private_text(&workspace(), Vec::new());
        let files = crate::dev_run::begin(&workspace(), &slug(&repo), c, through_runner, &private);
        let mut j = job.lock().unwrap();
        match files {
            Ok(files) => {
                j.log.push(format!(
                    "Developer run: the output goes to {} as it comes; the command is saved as {} (and {}).",
                    files.log.display(),
                    files.script.display(),
                    files.record.display()
                ));
                if let Some(harness) = harness_of(&j) {
                    harness.files(&files.log, &files.script);
                }
                j.dev_live = Some(files.live);
            }
            Err(error) => j.log.push(format!(
                "Developer run: its files could not be written: {error}"
            )),
        }
    }
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    hide_window(c);
    // A git run is noted while it works, so a Stop or the launcher's exit can end it with the
    // programs it starts, and its folder's locks are not taken for left behind (git_locks.rs).
    let is_git = Path::new(c.get_program())
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("git"));
    if is_git {
        crate::platform::own_process_group(c);
    }
    let mut child = match c.spawn() {
        Ok(child) => child,
        // A program that asks for administrator rights (FurrVI's launcher, issue #267).
        Err(error) if crate::platform::needs_elevation(&error) => {
            return run_elevated(job, c, spawned);
        }
        Err(e) => return Err(format!("could not start {:?}: {e}", c.get_program())),
    };
    let _git_run = is_git.then(|| {
        let repo = job.lock().unwrap().repo.clone();
        crate::git_locks::started(c.get_current_dir(), repo.as_deref(), child.id())
    });
    spawned(child.id());
    // A test harness run: the game's start is watched, and stopped when its scenario says.
    let harness = harness_of(&job.lock().unwrap());
    let harness_watch = harness.clone().map(|live| {
        use std::sync::atomic::{AtomicBool, Ordering};
        live.spawned();
        let done = Arc::new(AtomicBool::new(false));
        let (pid, job) = (child.id(), job.clone());
        let thread = {
            let done = done.clone();
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    if let Some(stop) = live.should_stop() {
                        job.lock().unwrap().log.push(format!(
                            "Test harness: stopping the program ({}).",
                            match stop {
                                crate::harness::Stop::Timeout => "its time is up",
                                crate::harness::Stop::PassMarker => "a pass marker was seen",
                                crate::harness::Stop::FailMarker => "a fail marker was seen",
                            }
                        ));
                        crate::platform::stop_program(pid);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            })
        };
        (done, thread)
    });
    {
        // What this start of a Play was given, for its session record.
        let mut guard = job.lock().unwrap();
        let j = &mut *guard;
        if j.session.is_some() {
            if let Some(telemetry) = j.telemetry.as_mut() {
                let set = c.get_envs().filter(|(_, value)| value.is_some());
                telemetry.spawned(crate::telemetry::switch_count(set.map(|(name, _)| name)));
            }
            j.launch_env = c
                .get_envs()
                .filter_map(|(k, v)| {
                    Some((
                        k.to_string_lossy().into_owned(),
                        v?.to_string_lossy().into_owned(),
                    ))
                })
                .collect();
            j.launch_args = c
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        }
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let filter = Arc::new(filter);
    let live = job.lock().unwrap().dev_live.clone();
    let pipe = |r: Box<dyn std::io::Read + Send>, filter_stdout: bool| {
        let (job, ctx) = (job.clone(), ctx.clone());
        let filter = filter.clone();
        let live = live.clone();
        let harness = harness.clone();
        std::thread::spawn(move || {
            for segment in crate::progress::Segments::new(r) {
                // A line the program redraws in place (git's and Cargo's progress): its count only.
                if segment.redraw {
                    if job.lock().unwrap().progress.observe(&segment.text) {
                        ctx.request_repaint();
                    }
                    continue;
                }
                let line = segment.text;
                // The developer run's file gets every line, before the filter.
                if let Some(live) = &live {
                    crate::dev_run::append(live, &line);
                }
                if let Some(harness) = &harness {
                    harness.line(&line);
                }
                let Some(line) = (if filter_stdout {
                    filter(line)
                } else {
                    Some(line)
                }) else {
                    continue;
                };
                let mut guard = job.lock().unwrap();
                let j = &mut *guard;
                if let Some(session) = &j.session {
                    session.observe(&line);
                    if let Some(telemetry) = j.telemetry.as_mut() {
                        telemetry.observe(&line);
                    }
                }
                if !segment.again {
                    j.progress.observe(&line);
                }
                j.log.push(line);
                if j.log.len() > 4000 {
                    j.log.drain(..1000);
                    j.omitted_log_lines += 1000;
                }
                drop(guard);
                ctx.request_repaint();
            }
        })
    };
    let a = out.map(|o| pipe(Box::new(o), true));
    let b = err.map(|e| pipe(Box::new(e), false));
    // A Play's game: its memory is sampled about every 2 s, and once more after it exited.
    // Not through a Mac runner, whose process is not the game's.
    let sampler = {
        let j = job.lock().unwrap();
        ((j.session.is_some() || harness.is_some()) && !j.through_runner).then(|| {
            use std::sync::atomic::{AtomicBool, Ordering};
            let done = Arc::new(AtomicBool::new(false));
            let pid = child.id();
            let thread = {
                let done = done.clone();
                std::thread::spawn(move || {
                    let mut probe = crate::platform::ProcessProbe::new(pid);
                    while !done.load(Ordering::Relaxed) {
                        probe.sample();
                        for _ in 0..20 {
                            if done.load(Ordering::Relaxed) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                    }
                    probe.sample();
                    probe.peak()
                })
            };
            (done, thread)
        })
    };
    let status = child.wait().map_err(|e| e.to_string());
    let peak = sampler
        .and_then(|(done, thread)| {
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            thread.join().ok()
        })
        .unwrap_or_default();
    {
        let mut j = job.lock().unwrap();
        let by_launcher = std::mem::take(&mut j.ended_by_launcher);
        if let Some(session) = j.session.as_mut() {
            session.process_ended(status.as_ref().ok().copied(), by_launcher, peak);
        }
    }
    if let Some((done, thread)) = harness_watch {
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = thread.join();
    }
    if let (Some(harness), Ok(status)) = (&harness, &status) {
        harness.ended(crate::harness::Exit::of(status), peak);
    }
    for t in [a, b].into_iter().flatten() {
        let _ = t.join();
    }
    // The session stays with the job until the Play ends (a restart adds to it): see finish_session.
    let mut j = job.lock().unwrap();
    if let Some(session) = &j.session {
        let summary = session.summary();
        j.log.push(summary);
    }
    drop(j);
    let status = status?;
    if status.success() {
        return Ok(());
    }
    // A build that fails because the project uses Windows-only libraries says so in the
    // log, where the player reads why it failed.
    let mut j = job.lock().unwrap();
    let recent: Vec<String> = j.log.iter().rev().take(400).cloned().collect();
    if let Some(hint) = windows_only_hint(&recent, cfg!(windows)) {
        j.log.push(hint.to_string());
    }
    drop(j);
    Err(format!("{:?} ended with {status}", c.get_program()))
}

/// Starts `c`'s program as administrator, after Windows asks the player (it refused a plain
/// start with "requires elevation"), and waits for it. Its output does not reach the log.
fn run_elevated(
    job: &Arc<Mutex<Job>>,
    c: &Command,
    spawned: impl FnOnce(u32),
) -> Result<(), String> {
    let name = Path::new(c.get_program())
        .file_name()
        .unwrap_or(c.get_program())
        .to_string_lossy()
        .into_owned();
    job.lock().unwrap().log.push(format!(
        "{name} asks for administrator rights: starting it through Windows' administrator prompt. Its output is not shown here."
    ));
    let status = crate::platform::run_elevated(c, spawned)
        .map_err(|error| format!("could not start {name} as administrator: {error}"))?
        .ok_or_else(|| {
            msg!("{name} needs administrator rights, and Windows' prompt was answered No, so it was not started. Press Play again and choose Yes to start it.")
        })?;
    {
        let mut j = job.lock().unwrap();
        let by_launcher = std::mem::take(&mut j.ended_by_launcher);
        if let Some(session) = j.session.as_mut() {
            session.process_ended(Some(status), by_launcher, Default::default());
        }
        if let Some(session) = &j.session {
            let summary = session.summary();
            j.log.push(summary);
        }
    }
    if status.success() {
        Ok(())
    } else {
        Err(format!("{name} ended with {status}"))
    }
}
/// Why a VIctory project, or another one whose code needs Windows' own libraries, cannot be
/// built on a Mac: the games are Windows-only.
const WINDOWS_ONLY_PROJECT: &str = msg_str!("This project's code uses Windows-only libraries (windows_sys), so it cannot be built on this system. VIctory games are Windows-only: build and play them on Windows.");

/// On Linux, where VIctory builds are built for Windows and played through Proton: another
/// project whose code needs Windows' own libraries.
const WINDOWS_ONLY_ON_LINUX: &str = msg_str!("This project's code uses Windows-only libraries (windows_sys), so it cannot be built on Linux. The launcher builds VIctory projects for Windows and plays them through Proton, but this one is not a VIctory build.");

/// The line the log gets when a build failed because the project's code uses a crate
/// that only builds for Windows (`windows_sys`, `windows`, `winapi`): the games are
/// Windows-only, so the project cannot be built on this system. None on Windows, or when
/// the log does not show that error.
fn windows_only_hint(lines: &[String], windows: bool) -> Option<&'static str> {
    if windows {
        return None;
    }
    let text = if cfg!(target_os = "linux") {
        WINDOWS_ONLY_ON_LINUX
    } else {
        WINDOWS_ONLY_PROJECT
    };
    lines
        .iter()
        .any(|line| names_missing_windows_crate(line) || configured_out_off_windows(line))
        .then_some(text)
}

/// Whether a compiler message (rendered whole, as Cargo's JSON gives it) says the code uses an
/// item that exists only on Windows: rustc's "found an item that was configured out" with the
/// `#[cfg(windows)]` (or `target_os = "windows"`) that gates it (#439).
fn configured_out_off_windows(message: &str) -> bool {
    message.contains("configured out")
        && (message.contains("cfg(windows)") || message.contains("target_os = \"windows\""))
}

/// Whether a compiler error line says a Windows crate, or a path in one, is not there:
/// "cannot find module or crate `windows_sys`", "unresolved import `windows::Win32`",
/// "failed to resolve: use of undeclared crate or module `winapi`" (#255, #263), "use of
/// unresolved module or unlinked crate `windows_sys`", or the standard library's own Windows
/// part, "unresolved import `std::os::windows`" (#439).
fn names_missing_windows_crate(line: &str) -> bool {
    const CRATES: [&str; 4] = ["windows_sys", "windows", "winapi", "windows_core"];
    const STD_WINDOWS: [&str; 2] = ["std::os::windows", "core::os::windows"];
    const MISSING: [&str; 6] = [
        "cannot find",
        "could not find",
        "unresolved",
        "undeclared",
        "failed to resolve",
        "unlinked crate",
    ];
    if !MISSING.iter().any(|needle| line.contains(needle)) {
        return false;
    }
    // Each `quoted` name in the line, and the crate it starts with.
    line.split('`').skip(1).step_by(2).any(|name| {
        CRATES.contains(&name.split("::").next().unwrap_or_default())
            || STD_WINDOWS.iter().any(|path| {
                name.strip_prefix(path)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
            })
    })
}

impl App {
    /// Installs what is missing (winget on Windows, rustup elsewhere), then looks again.
    fn start_tools(&mut self, ctx: &Ctx) {
        if self.builds.running() > 0 {
            return;
        }
        let job = self.job.clone();
        {
            let mut j = job.lock().unwrap();
            if j.running {
                return;
            }
            *j = Job {
                running: true,
                stage: if cfg!(windows) {
                    msg_str!("Installing tools (Windows will ask for permission)")
                } else {
                    msg_str!("Setting up the missing tools")
                }
                .into(),
                ..Default::default()
            };
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = install_missing_tools(&job, &ctx);
            let now = tools::detect();
            let mut j = job.lock().unwrap();
            j.running = false;
            match result {
                Ok(()) if now.ready() => {
                    j.stage = msg_str!("Tools installed: ready to install projects").into()
                }
                Ok(()) => {
                    j.failed = true;
                    j.stage = msg!(
                        "Still missing: {tools}. A restart of Windows can help.",
                        tools = now.missing().join(", ")
                    );
                }
                Err(e) => {
                    j.failed = true;
                    j.stage = msg_str!("Tools not installed (see the log)").into();
                    j.log.push(format!("ERROR: {e}"));
                }
            }
            ctx.request_repaint();
        });
    }

    /// A new install folder: asks first if projects are installed in the old one.
    fn choose_install_dir(&mut self, new: PathBuf) {
        let old = workspace();
        if new == old {
            return;
        }
        if has_projects(&old) {
            self.pending_move = Some((old, new));
        } else {
            self.apply_install_dir(&new);
        }
    }

    fn apply_install_dir(&mut self, new: &Path) {
        self.saved.install_dir = if new == default_workspace() {
            String::new()
        } else {
            new.display().to_string()
        };
        set_install_dir(&self.saved.install_dir);
        // What is installed where is looked at again.
        self.repos.lock().unwrap().clear();
        self.last_auto_check = None;
    }

    /// Moves every installed project from `old` to `new`, then uses `new`.
    fn start_move(&mut self, ctx: &Ctx, old: PathBuf, new: PathBuf) {
        if self.builds.running() > 0 {
            return;
        }
        let job = self.job.clone();
        {
            let mut j = job.lock().unwrap();
            if j.running {
                return;
            }
            *j = Job {
                running: true,
                stage: msg_str!("Moving installed projects").into(),
                ..Default::default()
            };
        }
        let (ctx, repos) = (ctx.clone(), self.repos.clone());
        std::thread::spawn(move || {
            let log = |line: String| {
                job.lock().unwrap().log.push(line);
                ctx.request_repaint();
            };
            let mut result = Ok(());
            for part in PROJECT_PARTS {
                log(format!("moving {}", old.join(part).display()));
                if let Err(e) = move_dir(&old.join(part), &new.join(part), &log) {
                    result = Err(format!("could not move {}: {e}", old.join(part).display()));
                    break;
                }
            }
            let mut j = job.lock().unwrap();
            j.running = false;
            match result {
                Ok(()) => j.stage = msg_str!("Moved: projects are in the new folder").into(),
                Err(e) => {
                    j.failed = true;
                    j.stage = msg_str!("Failed").into();
                    j.log.push(format!("ERROR: {e}"));
                }
            }
            repos.lock().unwrap().clear();
            ctx.request_repaint();
        });
    }

    /// At start and every 15 minutes: every installed project is checked for
    /// a newer version online (no download; `git ls-remote`).
    pub(crate) fn auto_check(&mut self, ctx: &Ctx) {
        let listed = self.projects.lock().unwrap().is_some();
        let due = match self.last_auto_check {
            None => listed || self.started.elapsed().as_secs_f64() > 10.0,
            Some(at) => at.elapsed().as_secs_f64() > AUTO_CHECK_SECS,
        };
        if !due {
            return;
        }
        self.last_auto_check = Some(Instant::now());
        for p in self.all_projects() {
            if p.is_git() && project_installed(&p.repo) {
                self.check_repo(ctx, &p);
            }
        }
    }
}

#[cfg(test)]
mod windows_only_hint_tests {
    use super::windows_only_hint;

    #[test]
    fn a_windows_only_crate_error_explains_the_failed_build_off_windows() {
        // The log from the Linux reports: the project uses windows_sys without a Windows guard.
        let lines = vec![
            "error[E0433]: cannot find module or crate `windows_sys` in this scope".to_string(),
            "error: could not compile `victory-loader` (lib) due to 8 previous errors".to_string(),
        ];
        assert!(windows_only_hint(&lines, false).is_some());
        // On Windows the same text is not a hint; the build fails for another reason.
        assert!(windows_only_hint(&lines, true).is_none());
        // An ordinary build failure gets no hint.
        let other = vec!["error[E0425]: cannot find function `host_resource`".to_string()];
        assert!(windows_only_hint(&other, false).is_none());
        // #255: other rustc wordings, and the `windows` crate.
        for line in [
            "error[E0432]: unresolved import `windows_sys`",
            "error[E0432]: unresolved import `windows::Win32::Graphics::Direct3D12`",
            "error[E0433]: failed to resolve: use of undeclared crate or module `windows_sys`",
            "error[E0433]: failed to resolve: use of unresolved module or unlinked crate `windows`",
            "error[E0433]: failed to resolve: could not find `Win32` in `windows_sys`",
        ] {
            assert!(
                windows_only_hint(&[line.to_string()], false).is_some(),
                "{line}"
            );
        }
        // A crate whose name only starts like one of them is not one.
        let similar = vec!["error[E0432]: unresolved import `windows_shim`".to_string()];
        assert!(windows_only_hint(&similar, false).is_none());
        // Naming the crate without an error is not one either.
        let fine = vec!["   Compiling windows-sys v0.59.0 (`windows_sys`)".to_string()];
        assert!(windows_only_hint(&fine, false).is_none());
    }

    #[test]
    fn current_rustc_wordings_of_windows_only_code_get_the_hint() {
        // #439: rustc 1.85 and later name a missing crate "unresolved module or unlinked
        // crate", and code using the standard library's Windows part or an item gated on
        // Windows fails without naming a Windows crate at all.
        for line in [
            "error[E0433]: failed to resolve: use of unresolved module or unlinked crate `windows_sys`",
            "error[E0433]: failed to resolve: use of unresolved module or unlinked crate `winapi`\n  = help: if you wanted to use a crate named `winapi`, use `cargo add winapi` to add it to your `Cargo.toml`",
            "error[E0432]: unresolved import `windows_core`",
            "error[E0432]: unresolved import `std::os::windows`",
            "error[E0432]: unresolved import `std::os::windows::io::AsRawHandle`",
            "error[E0433]: failed to resolve: could not find `windows` in `os`",
            "error[E0425]: cannot find function `map_view` in module `pe`\n  --> crates/victory-pe/src/lib.rs:40:9\nnote: found an item that was configured out\n  --> crates/victory-pe/src/pe.rs:12:8\n   |\n11 | #[cfg(windows)]\n   |       ------- the item is gated here",
            "error[E0412]: cannot find type `Device` in module `d3d`\nnote: found an item that was configured out\n   |\n 3 | #[cfg(target_os = \"windows\")]",
        ] {
            assert!(
                windows_only_hint(&[line.to_string()], false).is_some(),
                "{line}"
            );
            assert!(windows_only_hint(&[line.to_string()], true).is_none(), "{line}");
        }
        // Another standard library module, or an item configured out for another reason, is
        // not one.
        for line in [
            "error[E0432]: unresolved import `std::os::windowsx`",
            "error[E0432]: unresolved import `std::os::unix::fs::PermissionsExt`",
            "error[E0425]: cannot find function `trace` in module `log`\nnote: found an item that was configured out\n   |\n 3 | #[cfg(feature = \"trace\")]",
        ] {
            assert!(
                windows_only_hint(&[line.to_string()], false).is_none(),
                "{line}"
            );
        }
    }

    #[test]
    fn vesper_s_failed_build_off_windows_gets_the_hint_and_on_windows_does_not() {
        // #345: Vesper's loader imports windows_sys unguarded, so off Windows (its report's
        // cargo is `<home>/.cargo/bin/cargo`, no `.exe`) the crate is missing and every
        // constant after it is too. The same lines on Windows would be another failure.
        let lines: Vec<String> = [
            "error[E0433]: failed to resolve: use of unresolved module or unlinked crate `windows_sys`",
            "  --> crates/vesper-loader/src/crash.rs:14:5",
            "error[E0408]: variable `PAGE_EXECUTE_READ` is not bound in all patterns",
            "    |         variable not in all patterns",
            "help: if you meant to match on a unit struct, unit variant or a `const` item, consider making the path in the pattern qualified: `path::to::ModOrType::PAGE_EXECUTE_READ`",
            "Some errors have detailed explanations: E0408, E0433.",
            "error: could not compile `vesper-loader` (lib) due to 16 previous errors",
        ]
        .map(str::to_string)
        .to_vec();
        assert!(windows_only_hint(&lines, false).is_some());
        assert!(windows_only_hint(&lines, true).is_none());
        // Only the E0408 tail, as the issue's last 16 lines show it, names no missing crate.
        assert!(windows_only_hint(&lines[2..], false).is_none());
    }
}

#[test]
fn a_launcher_goes_by_its_own_name_without_what_the_release_adds() {
    assert_eq!(launcher_name("VesperLauncher.exe"), "VesperLauncher");
    assert_eq!(launcher_name("XSEmuLauncher-windows.zip"), "XSEmuLauncher");
    assert_eq!(launcher_name("XSEmuLauncher.exe"), "XSEmuLauncher");
    // A name whose first part is not the launcher keeps every part.
    assert_eq!(
        launcher_name("Open-Scarlett_Launcher.exe"),
        "Open-Scarlett_Launcher"
    );
}

#[test]
fn a_drive_dropping_out_mid_build_is_named() {
    let log: Vec<String> = [
        r"error: failed to load metadata for path `D:\x\target\p\release\.fingerprint\strsim-1\invoked.timestamp`",
        "Caused by:",
        "  A device which does not exist was specified. (os error 433)",
        "error: could not compile `syn` (lib) due to 1 previous error",
    ]
    .map(String::from)
    .to_vec();
    assert!(drive_dropped(&log));
    assert!(build_failure_hint(&log).unwrap().contains("disconnected"));
    // Path errors alone are not a drive going away.
    let other = vec!["The system cannot find the path specified. (os error 3)".to_owned()];
    assert!(!drive_dropped(&other));
    assert!(!drive_dropped(&["  (os error 4331)".to_owned()]));
}
