//! Launch profiles: how a runtime other than VIctory must be started, chosen by its program's
//! name, not by the project that ships it. One for now: larp (`larp.exe`, the CNF project's
//! runtime).
//!
//! Adapted from XSEmu's larp runner (zortos293/XSEmu v0.5.3, GPL-3.0-or-later, its catalog
//! entry `larp` and Runner.cpp): the start larp's own launch script makes, the options it
//! offers, the versions known broken, the caches a new version cannot reuse, and the author's
//! ready-made package, whose compiled replacement shaders a build without them takes.
//!
//! - The start ([`Profile::command`]): every variable with the profile's prefix is cleared but
//!   the ones set here and the player's own switches with that prefix; the cache and the data
//!   go to the launcher's per-project folders (outside `target`, so they outlive rebuilds and
//!   updates); `run <game> --execute --console series-x|series-s`, the options' arguments, then
//!   `--` and the title's own. The working folder is the program's.
//! - [`Profile::clear_on_version_change`]: cache folders emptied before the first run of
//!   another version (larp's translated shaders and pipeline blobs; its `dstorage` and
//!   `images` are kept). Only inside the launcher's own cache folder for the project.
//! - [`Profile::broken_versions`]: Play is refused, and Update offered, for these.
//! - The upscaler's own options and the smoother shader loading ([`Options::dlss_model`],
//!   [`Options::fsr_auto_exposure`], [`Options::smooth_shaders`]): switches larp documents
//!   (larpcity/larp, GPL-3.0-or-later: `docs/environment-variables.md`), offered as Ignition
//!   offers them (zro-zro-zro-zro/Ignition, MIT: `MainForm.Graphics.cs`, `MainForm.Features.cs`).
//! - The player's controls ([`Controls`]), the stream budget picked from the card's video
//!   memory ([`Profile::stream_budget_mb`]) and the NVIDIA driver's shader heap
//!   ([`Profile::shader_heap_mb`]): adapted from larp's own launchers and setup guide
//!   (larpcity/larp, GPL-3.0-or-later: `docs/launchers/*.bat`, `docs/setup-and-quickstart.md`).
//! - [`Prebuilt`]: kept in one small table so the maintainer can change or drop it, and used
//!   only while [`OFFER_PREBUILT`] is true. Only its `shader-replace` folder is taken
//!   ([`install_replacements`]), into the launcher's folder for the build; the program stays
//!   the one built from source.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether a profile's [`Prebuilt`] package is downloaded when a build has no compiled
/// replacement shaders. Approved by the maintainer (2026-12-05): a third party's package, never
/// hosted by the launcher, holding shaders made from the game's own; the player takes
/// responsibility. False: such a build is stopped at Play with an explanation instead.
pub(crate) const OFFER_PREBUILT: bool = true;

/// A ready-made package of the runtime, from its author, hosted by a third party (never by
/// the launcher): its compiled replacement shaders are taken when the source build made none.
/// Its SHA-256 is checked before anything is unpacked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prebuilt {
    /// The version, as its host names it.
    pub tag: &'static str,
    /// The download link; `{tag}` stands for [`Self::tag`].
    pub url: &'static str,
    pub asset: &'static str,
    pub sha256: &'static str,
    /// The compiled replacement shaders' folder inside the package.
    pub replacements: &'static str,
}

impl Prebuilt {
    pub(crate) fn url(&self) -> String {
        self.url.replace("{tag}", self.tag)
    }
}

/// How one runtime is started.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Profile {
    /// Its name in logs and the window (`launch_profile` in the project's view).
    pub id: &'static str,
    /// The program's file name without its extension.
    pub program: &'static str,
    /// Every variable with this prefix is cleared before the start, but those set here.
    pub prefix: &'static str,
    pub cache_var: &'static str,
    pub data_var: &'static str,
    pub frame_rate_var: &'static str,
    /// The frame rate set when the player chose Default.
    pub default_frame_rate: u32,
    /// The variable naming DLSS's model preset ([`Options::dlss_model`]).
    pub dlss_model_var: &'static str,
    /// The variable, and its value, that turn FSR's automatic exposure off.
    pub fsr_exposure_off: (&'static str, &'static str),
    /// The variable, and its value (ms), that make each frame wait a moment for a pipeline
    /// still compiling ([`Options::smooth_shaders`]).
    pub shader_wait: (&'static str, &'static str),
    /// Variables naming a folder beside the program, set when that folder exists.
    pub beside_program: &'static [(&'static str, &'static str)],
    /// The variable naming the compiled replacement shaders' folder, and that folder's name.
    pub replacements: Option<(&'static str, &'static str)>,
    /// The "Lower stream budget" option's argument; its value is [`Profile::stream_budget_mb`].
    pub stream_budget: &'static str,
    /// The stream budget (MB) by the card's video memory: the first entry whose bound (GB)
    /// is above it; [`Self::default_stream_budget`] when the launcher does not know it.
    pub stream_budgets: &'static [(u32, u32)],
    pub default_stream_budget: u32,
    /// The variables each controls choice sets, as the runtime's own launchers set them.
    pub controls: &'static [(Controls, &'static [(&'static str, &'static str)])],
    /// The subcommand that sets the NVIDIA driver's shader heap for the program, if it has one.
    pub shader_heap_command: Option<&'static str>,
    /// The title's own argument for skipping its intro videos (after `--`).
    pub skip_intro: &'static [&'static str],
    /// Folders in the cache emptied before the first run of another version.
    pub clear_on_version_change: &'static [&'static str],
    /// The folder in the cache that holds what the first run makes (the pipelines).
    pub first_run_folder: &'static str,
    pub broken_versions: &'static [&'static str],
    pub prebuilt: Option<Prebuilt>,
}

/// The launch profiles, by program.
pub(crate) const PROFILES: &[Profile] = &[Profile {
    id: "larp",
    program: "larp",
    prefix: "LARP_",
    cache_var: "LARP_CACHE_DIR",
    data_var: "LARP_DATA_DIR",
    frame_rate_var: "LARP_FRAME_RATE",
    default_frame_rate: 60,
    dlss_model_var: "LARP_DLSS_PRESET",
    fsr_exposure_off: ("LARP_FSR_AUTO_EXPOSURE", "0"),
    // larp's FAQ and troubleshooting guide suggest 8 ms against hitches while driving.
    shader_wait: ("LARP_PIPELINE_WAIT_MS", "8"),
    beside_program: &[("LARP_DLSS_PATH", "dlss"), ("LARP_FSR_PATH", "fsr")],
    replacements: Some(("LARP_SHADER_REPLACE", "shader-replace")),
    stream_budget: "--stream-budget",
    // larp's setup guide: 6 GB cards 1500, 8-10 GB 2500, 12 GB and more 3000 (cards report a
    // little under their size, so the bounds sit between the sizes).
    stream_budgets: &[(7, 1500), (11, 2500), (u32::MAX, 3000)],
    default_stream_budget: 2000,
    // larp's docs/launchers: 3-Play-*-KBM.bat, 4-Play-*-Gamepad-Xbox.bat, 5-Play-*-Gamepad-PS.bat.
    controls: &[
        (
            Controls::Keyboard,
            &[
                ("LARP_CONTROLS", "mnk"),
                ("LARP_PROMPTS", "keys"),
                ("LARP_MOUSE_CAMERA", "direct"),
                ("LARP_KEYBOARD_DRIVING", "1"),
                ("LARP_VEHICLE_AUTO_CENTER", "0"),
            ],
        ),
        (
            Controls::Xbox,
            &[("LARP_CONTROLS", "pad"), ("LARP_PROMPTS", "xbox")],
        ),
        (
            Controls::PlayStation,
            &[
                ("LARP_CONTROLS", "pad"),
                ("LARP_PROMPTS", "playstation"),
                ("LARP_DS_TRIGGERS", "1"),
            ],
        ),
    ],
    shader_heap_command: Some("nv-profile"),
    skip_intro: &["-skipToIIS"],
    clear_on_version_change: &["shaders", "pipelines"],
    first_run_folder: "pipelines",
    // 2026.12.05 shipped an empty shader-replace folder: wrong ray-traced shadows and light.
    broken_versions: &["2026.12.05"],
    // The author's release package, as XSEmu hosts it (its catalog entry `larp`). It holds
    // compiled replacement shaders made from the title's own shader programs, and NVIDIA's
    // DLSS files under NVIDIA's licence. Offered only when OFFER_PREBUILT is true; set this to
    // None to drop it.
    prebuilt: Some(Prebuilt {
        tag: "2026.12.05.3",
        url: "https://pub-da8e4edb40894fb6b3e26e9cdffb1688.r2.dev/larp/{tag}/larp-win64.zip",
        asset: "larp-win64.zip",
        sha256: "3b52013c4a48c7a4df31032da8358b23bdf798f12def71d2b099cadfe11ed9ac",
        replacements: "bin/shader-replace",
    }),
}];

/// What the player plays with, for a profile's start: the input mode and the button prompts
/// its launchers pair with it. Auto sets nothing (the runtime picks).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Controls {
    #[default]
    Auto,
    Keyboard,
    Xbox,
    #[serde(rename = "playstation")]
    PlayStation,
}

/// The player's choices for a profile's start (per project, with the launcher's defaults;
/// `runtime` in the graphics settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    /// The model DLSS draws with; None leaves larp's own choice (M).
    pub dlss_model: Option<DlssModel>,
    /// FSR works out the picture's brightness itself; off leaves that to the game.
    pub fsr_auto_exposure: bool,
    /// Each frame waits a moment for a pipeline still compiling instead of drawing without
    /// it: fewer long hitches, a few short ones.
    pub smooth_shaders: bool,
    /// Frames a second; None for the profile's default.
    pub frame_rate: Option<u32>,
    pub stream_budget: bool,
    pub skip_intro: bool,
    pub controls: Controls,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dlss_model: None,
            fsr_auto_exposure: true,
            smooth_shaders: false,
            frame_rate: None,
            stream_budget: false,
            skip_intro: true,
            controls: Controls::Auto,
        }
    }
}

/// DLSS's model presets offered (`LARP_DLSS_PRESET`): the ones larp's documentation calls
/// useful with a recent DLSS file. larp asks for M when none is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DlssModel {
    J,
    K,
    L,
    M,
}

impl DlssModel {
    fn letter(self) -> &'static str {
        match self {
            DlssModel::J => "J",
            DlssModel::K => "K",
            DlssModel::L => "L",
            DlssModel::M => "M",
        }
    }
}

/// The frame rates offered besides Default.
pub(crate) const FRAME_RATES: &[u32] = &[30, 40, 60];

/// The profile of a program, by its file name.
pub(crate) fn for_program(exe: &Path) -> Option<&'static Profile> {
    let stem = exe.file_stem()?.to_str()?;
    PROFILES
        .iter()
        .find(|profile| profile.program.eq_ignore_ascii_case(stem))
        .or_else(|| PROFILES.iter().find(|profile| is_fork_of(exe, profile)))
}

/// A fork renamed from the profile's program (vodka.exe is larp's): the program reads the
/// profile's data folder setting (`LARP_DATA_DIR`). Read once per program, size and time.
fn is_fork_of(exe: &Path, profile: &Profile) -> bool {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Seen = HashMap<(PathBuf, u64, Option<std::time::SystemTime>, &'static str), bool>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let Ok(meta) = std::fs::metadata(exe) else {
        return false;
    };
    if !meta.is_file() || meta.len() > 512 * 1024 * 1024 {
        return false;
    }
    let key = (
        exe.to_path_buf(),
        meta.len(),
        meta.modified().ok(),
        profile.id,
    );
    if let Some(&known) = SEEN
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .get(&key)
    {
        return known;
    }
    let found = std::fs::read(exe).is_ok_and(|bytes| {
        let needle = profile.data_var.as_bytes();
        bytes.windows(needle.len()).any(|w| w == needle)
    });
    SEEN.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(key, found);
    found
}

#[test]
fn a_renamed_fork_of_larp_is_larp() {
    let dir = std::env::temp_dir().join(format!("vil-fork-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fork = dir.join("vodka.exe");
    std::fs::write(&fork, b"MZ...reads LARP_DATA_DIR at start...").unwrap();
    let other = dir.join("victory.exe");
    std::fs::write(&other, b"MZ...reads VICTORY_DATA_DIR...").unwrap();
    assert_eq!(for_program(&fork).map(|p| p.id), Some("larp"));
    assert!(for_program(&other).is_none());
    assert!(for_program(&dir.join("missing.exe")).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Whether a folder holds compiled replacement shaders (`.dxil`).
pub(crate) fn has_compiled_replacements(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dxil"))
        })
}

/// Whether a download's SHA-256 (`digest`, hex) is the one the table names for `prebuilt`.
pub(crate) fn checksum_matches(prebuilt: &Prebuilt, digest: &str) -> bool {
    digest.trim().eq_ignore_ascii_case(prebuilt.sha256)
}

/// Unpacks the compiled replacement shaders of `prebuilt`'s package (`zip`, whose SHA-256
/// the download measured as `digest`) into `dest`, replacing what it held. Nothing is unpacked
/// when the digest is not the table's, or the package has no compiled shaders. The files
/// unpacked.
pub(crate) fn install_replacements(
    prebuilt: &Prebuilt,
    zip: &Path,
    digest: &str,
    dest: &Path,
) -> Result<usize, String> {
    if !checksum_matches(prebuilt, digest) {
        return Err(format!(
            "{} does not match its SHA-256 checksum, so it was not used",
            prebuilt.asset
        ));
    }
    let file = std::fs::File::open(zip).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let part = dest.with_extension("part");
    let _ = std::fs::remove_dir_all(&part);
    let prefix = Path::new(prebuilt.replacements);
    let result = (|| {
        let mut count = 0;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(|error| error.to_string())?;
            let Some(name) = entry.enclosed_name() else {
                continue;
            };
            let Ok(relative) = name.strip_prefix(prefix) else {
                continue;
            };
            if entry.is_dir() || relative.as_os_str().is_empty() {
                continue;
            }
            let to = part.join(relative);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            let mut out = std::fs::File::create(&to).map_err(|error| error.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|error| error.to_string())?;
            count += 1;
        }
        if !has_compiled_replacements(&part) {
            return Err(format!(
                "{} has no compiled replacement shaders in {}",
                prebuilt.asset, prebuilt.replacements
            ));
        }
        if dest.exists() {
            std::fs::remove_dir_all(dest).map_err(|error| error.to_string())?;
        }
        std::fs::rename(&part, dest).map_err(|error| error.to_string())?;
        Ok(count)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    result
}

/// Where a start's files go.
pub(crate) struct Folders<'a> {
    pub cache: &'a Path,
    pub data: &'a Path,
    /// Where else the replacements may be (the build's own `target\shader-replace`).
    pub replacements: &'a [PathBuf],
}

impl Profile {
    /// The ready-made package to install, when [`OFFER_PREBUILT`] allows one.
    pub(crate) fn offered_prebuilt(&self) -> Option<&Prebuilt> {
        self.prebuilt.as_ref().filter(|_| OFFER_PREBUILT)
    }

    /// Whether `version` is known broken.
    /// The stream budget (MB) for a card with `vram_gb` of video memory.
    pub(crate) fn stream_budget_mb(&self, vram_gb: Option<f64>) -> u32 {
        let Some(vram) = vram_gb.filter(|gb| *gb > 0.0) else {
            return self.default_stream_budget;
        };
        self.stream_budgets
            .iter()
            .find(|(below, _)| vram < f64::from(*below))
            .map_or(self.default_stream_budget, |(_, mb)| *mb)
    }

    /// The NVIDIA driver shader heap (MB) larp's setup guide gives a card with `vram_gb`:
    /// 2048 from 12 GB of video memory, else 1024 (also when the launcher does not know).
    pub(crate) fn shader_heap_mb(vram_gb: Option<f64>) -> u32 {
        if vram_gb.is_some_and(|gb| gb >= 11.0) {
            2048
        } else {
            1024
        }
    }

    pub(crate) fn is_broken(&self, version: &str) -> bool {
        self.broken_versions.contains(&version.trim())
    }

    /// A folder the launcher keeps for every build of this profile, for a `beside_program`
    /// variable whose folder a build lacks: AMD's FidelityFX files for larp's `LARP_FSR_PATH`
    /// and NVIDIA's DLSS files (streamline.rs) for its `LARP_DLSS_PATH`, once they are fetched
    /// and checked.
    pub(crate) fn shared_folder(&self, var: &str) -> Option<PathBuf> {
        match (self.id, var) {
            ("larp", "LARP_FSR_PATH") => crate::fsr_files::ready(),
            ("larp", "LARP_DLSS_PATH") => crate::streamline::larp_ready(),
            _ => None,
        }
    }

    /// The compiled replacements' folder for `exe`: beside it (a package's layout), two
    /// folders up (a build's `target`), else one of `others`; the first that holds compiled
    /// shaders, else the first that exists.
    pub(crate) fn replacements_for(&self, exe: &Path, others: &[PathBuf]) -> Option<PathBuf> {
        let (_, folder) = self.replacements?;
        let at = exe.parent()?;
        let places: Vec<PathBuf> = [Some(at), at.parent().and_then(Path::parent)]
            .into_iter()
            .flatten()
            .map(|dir| dir.join(folder))
            .chain(others.iter().cloned())
            .collect();
        places
            .iter()
            .find(|dir| has_compiled_replacements(dir))
            .or_else(|| places.iter().find(|dir| dir.is_dir()))
            .cloned()
    }

    /// The command that starts the title, as the runtime's own launch script does.
    /// `switches` are the player's `NAME=value` lines; only those with the prefix are taken.
    /// `args` are the player's own: `run`'s first, then after `--` the title's.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command(
        &self,
        exe: &Path,
        game_exe: &Path,
        series_s: bool,
        vram_gb: Option<f64>,
        options: Options,
        folders: &Folders,
        switches: &str,
        args: &[String],
    ) -> Command {
        let mut command = Command::new(exe);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with(self.prefix) {
                command.env_remove(name);
            }
        }
        // Vice Mods VI's files may sit in the game folder (vice_mods.rs): its runtimes load mods
        // only when the app started the game ("modded"), so the launcher's own start says clean.
        command.env("VICEMODS_PLAY_MODE", "clean");
        command
            .env(self.cache_var, folders.cache)
            .env(self.data_var, folders.data)
            .env(
                self.frame_rate_var,
                options
                    .frame_rate
                    .filter(|fps| FRAME_RATES.contains(fps))
                    .unwrap_or(self.default_frame_rate)
                    .to_string(),
            );
        // The upscaler's options and the shader wait, under the player's own switches.
        if let Some(model) = options.dlss_model {
            command.env(self.dlss_model_var, model.letter());
        }
        if !options.fsr_auto_exposure {
            command.env(self.fsr_exposure_off.0, self.fsr_exposure_off.1);
        }
        if options.smooth_shaders {
            command.env(self.shader_wait.0, self.shader_wait.1);
        }
        let dir = exe.parent().unwrap_or(Path::new("."));
        for (var, folder) in self.beside_program {
            let path = dir.join(folder);
            if path.is_dir() {
                command.env(var, path);
            } else if let Some(shared) = self.shared_folder(var) {
                // VILauncher Plus: a build made from source has no `fsr` folder; AMD's files
                // the launcher fetched and checked (fsr_files.rs) stand in. The player's own
                // switch below still wins.
                command.env(var, shared);
            }
        }
        if let (Some((var, _)), Some(found)) = (
            self.replacements,
            self.replacements_for(exe, folders.replacements),
        ) {
            command.env(var, found);
        }
        // The controls choice, under the player's own switches.
        if let Some((_, vars)) = self.controls.iter().find(|(c, _)| *c == options.controls) {
            for (name, value) in *vars {
                command.env(name, value);
            }
        }
        for line in switches.lines() {
            if let Some((name, value)) = line.trim().split_once('=') {
                let name = name.trim();
                if name.starts_with(self.prefix) && !name.contains(char::is_whitespace) {
                    command.env(name, value.trim());
                }
            }
        }
        command.current_dir(dir);
        command
            .arg("run")
            .arg(game_exe)
            .arg("--execute")
            .args(["--console", if series_s { "series-s" } else { "series-x" }]);
        if options.stream_budget {
            command
                .arg(self.stream_budget)
                .arg(self.stream_budget_mb(vram_gb).to_string());
        }
        let split = args.iter().position(|arg| arg == "--");
        let (run_args, title_args) = match split {
            Some(at) => (&args[..at], &args[at + 1..]),
            None => (args, &[][..]),
        };
        command.args(run_args);
        let skip = if options.skip_intro {
            self.skip_intro
        } else {
            &[]
        };
        if !skip.is_empty() || !title_args.is_empty() {
            command.arg("--").args(skip).args(title_args);
        }
        command
    }

    /// Before a run of `version`: empties the cache folders another version's output fills,
    /// when the cache was last used by another version, and notes `version`. Only inside
    /// `cache`. The folders emptied.
    pub(crate) fn clear_for_version(
        &self,
        cache: &Path,
        version: &str,
    ) -> std::io::Result<Vec<PathBuf>> {
        let note = cache.join("launcher-version.txt");
        let version = version.trim();
        let last = std::fs::read_to_string(&note).ok();
        let mut cleared = Vec::new();
        if last.as_deref().is_some_and(|last| last.trim() != version) {
            for folder in self.clear_on_version_change {
                let dir = cache.join(folder);
                if dir.starts_with(cache) && dir.is_dir() {
                    std::fs::remove_dir_all(&dir)?;
                    cleared.push(dir);
                }
            }
        }
        if last.as_deref().map(str::trim) != Some(version) {
            std::fs::create_dir_all(cache)?;
            std::fs::write(&note, version)?;
        }
        Ok(cleared)
    }

    /// Whether the next run is the first, which makes every pipeline (minutes to an hour).
    pub(crate) fn first_run(&self, cache: &Path) -> bool {
        std::fs::read_dir(cache.join(self.first_run_folder))
            .map_or(true, |mut entries| entries.next().is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn larp() -> &'static Profile {
        for_program(Path::new("x/release/LARP.exe")).unwrap()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vil-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn env(command: &Command, name: &str) -> Option<Option<String>> {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
    }

    #[test]
    fn a_profile_is_chosen_by_its_programs_name() {
        assert_eq!(larp().id, "larp");
        assert!(for_program(Path::new("victory.exe")).is_none());
        let prebuilt = larp().prebuilt.as_ref().unwrap();
        assert!(prebuilt.url().contains("/larp/2026.12.05.3/larp-win64.zip"));
        assert_eq!(prebuilt.sha256.len(), 64);
        assert!(larp().is_broken("2026.12.05") && !larp().is_broken(prebuilt.tag));
        assert_eq!(larp().offered_prebuilt().is_some(), OFFER_PREBUILT);
    }

    #[test]
    fn larp_starts_as_its_own_launch_script_starts_it() {
        let root = temp("command");
        let bin = root.join("bin");
        std::fs::create_dir_all(bin.join("dlss")).unwrap();
        std::fs::create_dir_all(bin.join("shader-replace")).unwrap();
        let exe = bin.join("larp.exe");
        let (cache, data) = (root.join("cache"), root.join("data"));
        let folders = Folders {
            cache: &cache,
            data: &data,
            replacements: &[],
        };
        let game = Path::new("G:/game/title.exe");
        let command = larp().command(
            &exe,
            game,
            false,
            None,
            Options::default(),
            &folders,
            "VICTORY_X=1\nLARP_LOG=info",
            &[],
        );
        assert_eq!(
            args(&command),
            [
                "run",
                &game.to_string_lossy(),
                "--execute",
                "--console",
                "series-x",
                "--",
                "-skipToIIS"
            ]
        );
        assert_eq!(
            env(&command, "VICEMODS_PLAY_MODE"),
            Some(Some("clean".into()))
        );
        assert_eq!(env(&command, "LARP_FRAME_RATE"), Some(Some("60".into())));
        assert_eq!(env(&command, "LARP_LOG"), Some(Some("info".into())));
        assert!(env(&command, "VICTORY_X").is_none());
        assert!(env(&command, "LARP_DLSS_PATH").is_some());
        // No `fsr` folder beside this build: the launcher's checked copy, when it has one.
        assert_eq!(
            env(&command, "LARP_FSR_PATH").flatten(),
            crate::fsr_files::ready().map(|dir| dir.to_string_lossy().into_owned())
        );
        // The player's own folder wins over it.
        let mine = larp().command(
            &exe,
            game,
            false,
            None,
            Options::default(),
            &folders,
            "LARP_FSR_PATH=C:\\mine",
            &[],
        );
        assert_eq!(env(&mine, "LARP_FSR_PATH"), Some(Some("C:\\mine".into())));
        assert_eq!(
            env(&command, "LARP_SHADER_REPLACE"),
            Some(Some(
                bin.join("shader-replace").to_string_lossy().into_owned()
            ))
        );
        assert_eq!(command.get_current_dir(), Some(bin.as_path()));
        // Series S, 30 fps, the lower stream budget, the intro kept, the player's arguments.
        let options = Options {
            dlss_model: None,
            fsr_auto_exposure: true,
            smooth_shaders: false,
            frame_rate: Some(30),
            stream_budget: true,
            skip_intro: false,
            controls: Controls::Auto,
        };
        let own = ["--fast".to_owned(), "--".to_owned(), "-title".to_owned()];
        let command = larp().command(&exe, game, true, None, options, &folders, "", &own);
        assert_eq!(
            args(&command)[3..],
            [
                "--console",
                "series-s",
                "--stream-budget",
                "2000",
                "--fast",
                "--",
                "-title"
            ]
        );
        assert_eq!(env(&command, "LARP_FRAME_RATE"), Some(Some("30".into())));
        // A rate not offered (a hand-edited settings file) falls back to the default.
        let odd = Options {
            frame_rate: Some(7),
            ..options
        };
        let command = larp().command(&exe, game, true, None, odd, &folders, "", &[]);
        assert_eq!(env(&command, "LARP_FRAME_RATE"), Some(Some("60".into())));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_stream_budget_follows_the_cards_video_memory() {
        let p = larp();
        assert_eq!(p.stream_budget_mb(None), 2000);
        assert_eq!(p.stream_budget_mb(Some(0.0)), 2000);
        assert_eq!(p.stream_budget_mb(Some(6.0)), 1500);
        assert_eq!(p.stream_budget_mb(Some(7.8)), 2500);
        assert_eq!(p.stream_budget_mb(Some(10.0)), 2500);
        assert_eq!(p.stream_budget_mb(Some(11.9)), 3000);
        assert_eq!(p.stream_budget_mb(Some(24.0)), 3000);
        assert_eq!(Profile::shader_heap_mb(Some(8.0)), 1024);
        assert_eq!(Profile::shader_heap_mb(Some(11.9)), 2048);
        assert_eq!(Profile::shader_heap_mb(None), 1024);
        let root = temp("budget");
        let folders = Folders {
            cache: &root,
            data: &root,
            replacements: &[],
        };
        let options = Options {
            stream_budget: true,
            ..Options::default()
        };
        let exe = root.join("larp.exe");
        let command = p.command(
            &exe,
            Path::new("g.exe"),
            true,
            Some(8.0),
            options,
            &folders,
            "",
            &[],
        );
        assert_eq!(args(&command)[5..7], ["--stream-budget", "2500"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn controls_set_what_larps_own_launchers_set_under_the_players_switches() {
        let root = temp("controls");
        let folders = Folders {
            cache: &root,
            data: &root,
            replacements: &[],
        };
        let exe = root.join("larp.exe");
        let start = |controls, switches: &str| {
            let options = Options {
                controls,
                ..Options::default()
            };
            larp().command(
                &exe,
                Path::new("g.exe"),
                false,
                None,
                options,
                &folders,
                switches,
                &[],
            )
        };
        let auto = start(Controls::Auto, "");
        assert!(env(&auto, "LARP_CONTROLS").is_none());
        let keys = start(Controls::Keyboard, "LARP_PROMPTS=xbox");
        assert_eq!(env(&keys, "LARP_CONTROLS"), Some(Some("mnk".into())));
        assert_eq!(env(&keys, "LARP_KEYBOARD_DRIVING"), Some(Some("1".into())));
        // The player's own switch wins.
        assert_eq!(env(&keys, "LARP_PROMPTS"), Some(Some("xbox".into())));
        let pad = start(Controls::PlayStation, "");
        assert_eq!(env(&pad, "LARP_CONTROLS"), Some(Some("pad".into())));
        assert_eq!(env(&pad, "LARP_PROMPTS"), Some(Some("playstation".into())));
        assert_eq!(env(&pad, "LARP_DS_TRIGGERS"), Some(Some("1".into())));
        let xbox = start(Controls::Xbox, "");
        assert_eq!(env(&xbox, "LARP_PROMPTS"), Some(Some("xbox".into())));
        assert!(env(&xbox, "LARP_DS_TRIGGERS").is_none());
        // Old settings without the choice load as Auto.
        let old: Options = serde_json::from_str(r#"{"frame_rate":30}"#).unwrap();
        assert_eq!(old.controls, Controls::Auto);
        let ps: Options = serde_json::from_str(r#"{"controls":"playstation"}"#).unwrap();
        assert_eq!(ps.controls, Controls::PlayStation);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_version_empties_only_the_caches_it_cannot_reuse() {
        let cache = temp("cache");
        for folder in ["shaders", "pipelines", "dstorage", "images"] {
            std::fs::create_dir_all(cache.join(folder)).unwrap();
            std::fs::write(cache.join(folder).join("a"), b"x").unwrap();
        }
        // The first look notes the version and clears nothing.
        assert!(larp().clear_for_version(&cache, "v1").unwrap().is_empty());
        assert!(!larp().first_run(&cache));
        assert!(larp().clear_for_version(&cache, "v1").unwrap().is_empty());
        let cleared = larp().clear_for_version(&cache, "v2").unwrap();
        assert_eq!(cleared.len(), 2);
        assert!(!cache.join("shaders").exists() && !cache.join("pipelines").exists());
        assert!(cache.join("dstorage/a").is_file() && cache.join("images/a").is_file());
        assert!(larp().first_run(&cache));
        let _ = std::fs::remove_dir_all(&cache);
    }

    fn package(path: &Path) {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("bin/larp.exe", "exe"),
            ("bin/shader-replace/a.compute.dxil", "dxil"),
            ("bin/shader-replace/a.compute.views", "views"),
            ("README.txt", "readme"),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn a_package_with_another_checksum_is_not_unpacked() {
        let root = temp("package-bad");
        let zip = root.join("larp-win64.zip");
        package(&zip);
        let dest = root.join("shader-replace");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("kept.dxil"), b"old").unwrap();
        let prebuilt = larp().prebuilt.as_ref().unwrap();
        assert!(!checksum_matches(prebuilt, &"0".repeat(64)));
        assert!(checksum_matches(prebuilt, &prebuilt.sha256.to_uppercase()));
        let error = install_replacements(prebuilt, &zip, &"0".repeat(64), &dest).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        // What was there stays, and nothing was unpacked.
        assert!(dest.join("kept.dxil").is_file());
        assert!(!dest.join("a.compute.dxil").exists());
        assert!(!dest.with_extension("part").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_the_packages_replacement_shaders_are_unpacked() {
        let root = temp("package-good");
        let zip = root.join("larp-win64.zip");
        package(&zip);
        let dest = root.join("shader-replace");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("stale.dxil"), b"old").unwrap();
        let prebuilt = Prebuilt {
            sha256: "ab".repeat(32).leak(),
            ..*larp().prebuilt.as_ref().unwrap()
        };
        let digest = "AB".repeat(32);
        assert_eq!(
            install_replacements(&prebuilt, &zip, &digest, &dest).unwrap(),
            2
        );
        assert_eq!(std::fs::read(dest.join("a.compute.dxil")).unwrap(), b"dxil");
        assert!(dest.join("a.compute.views").is_file());
        assert!(!dest.join("stale.dxil").exists() && !dest.join("larp.exe").exists());
        let exe = root.join("release").join("larp.exe");
        assert_eq!(
            larp().replacements_for(&exe, std::slice::from_ref(&dest)),
            Some(dest.clone())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_upscalers_options_and_the_shader_wait_set_larps_switches() {
        let root = temp("upscaler");
        let folders = Folders {
            cache: &root,
            data: &root,
            replacements: &[],
        };
        let exe = root.join("larp.exe");
        let start = |options: Options, switches: &str| {
            larp().command(
                &exe,
                Path::new("g.exe"),
                false,
                None,
                options,
                &folders,
                switches,
                &[],
            )
        };
        // Left alone, larp chooses.
        let plain = start(Options::default(), "");
        for var in [
            "LARP_DLSS_PRESET",
            "LARP_FSR_AUTO_EXPOSURE",
            "LARP_PIPELINE_WAIT_MS",
        ] {
            assert!(env(&plain, var).is_none(), "{var}");
        }
        let chosen = Options {
            dlss_model: Some(DlssModel::K),
            fsr_auto_exposure: false,
            smooth_shaders: true,
            ..Options::default()
        };
        let command = start(chosen, "");
        assert_eq!(env(&command, "LARP_DLSS_PRESET"), Some(Some("K".into())));
        assert_eq!(
            env(&command, "LARP_FSR_AUTO_EXPOSURE"),
            Some(Some("0".into()))
        );
        assert_eq!(
            env(&command, "LARP_PIPELINE_WAIT_MS"),
            Some(Some("8".into()))
        );
        // The player's own switch wins.
        let command = start(chosen, "LARP_DLSS_PRESET=L");
        assert_eq!(env(&command, "LARP_DLSS_PRESET"), Some(Some("L".into())));
        // Settings saved before these options load with larp's own choices.
        let old: Options =
            serde_json::from_str(r#"{"frame_rate":30,"stream_budget":true,"skip_intro":true}"#)
                .unwrap();
        assert_eq!(
            (old.dlss_model, old.fsr_auto_exposure, old.smooth_shaders),
            (None, true, false)
        );
        let saved: Options = serde_json::from_str(r#"{"dlss_model":"M"}"#).unwrap();
        assert_eq!(saved.dlss_model, Some(DlssModel::M));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compiled_replacements_are_dxil_files() {
        let dir = temp("dxil");
        std::fs::write(dir.join("a.compute.hlsl"), b"").unwrap();
        assert!(!has_compiled_replacements(&dir));
        std::fs::write(dir.join("a.compute.dxil"), b"").unwrap();
        assert!(has_compiled_replacements(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
