//! Known problems: checked before a game starts, read from its log after it stops,
//! and fixed only when the fix can be checked afterwards.
//!
//! Every fix is a real repair followed by a check: a copied file is hashed, a found
//! game folder is asked for every required file, cleared settings are read back, and
//! a freed cache is looked at again. A fix that cannot prove itself is reported as
//! failed instead of claiming success.

use ring::digest::{digest, SHA256};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

pub(crate) const FIX_AGILITY: &str = "agility-dlls";
pub(crate) const FIX_GAME_FILES: &str = "game-files";
pub(crate) const FIX_TOOLS: &str = "build-tools";
pub(crate) const FIX_BUILD: &str = "build";
pub(crate) const FIX_CACHE: &str = "cache";
/// The player's opt-in "Clear shader cache" (never found by `preflight`; only asked for).
pub(crate) const FIX_CLEAR_SHADER_CACHE: &str = "clear-shader-cache";
/// The game's own program image, cached in the project's cache folder (`images\`), could not
/// be loaded: only that folder is deleted, the shaders stay.
pub(crate) const FIX_IMAGE_CACHE: &str = "image-cache";
pub(crate) const FIX_PERMISSIONS: &str = "permissions";
pub(crate) const FIX_DISK: &str = "disk-space";
pub(crate) const FIX_GRAPHICS_MEMORY: &str = "graphics-memory";
/// Windows' commit (RAM and page file) ran out, not the card's memory: Series S and the memory
/// saver, without the render scale and output cuts that are for the card.
pub(crate) const FIX_COMMIT_MEMORY: &str = "commit-memory";
pub(crate) const FIX_GRAPHICS_DEVICE: &str = "graphics-device";
pub(crate) const FIX_DRIVER_PAGE: &str = "driver-page";
pub(crate) const FIX_REPO_SWITCH: &str = "repo-switch";
pub(crate) const FIX_QUARANTINE: &str = "quarantine";
pub(crate) const FIX_EXEC_BIT: &str = "exec-bit";
/// AMD's FidelityFX files for a larp build without its own `fsr` folder (fsr_files.rs).
pub(crate) const FIX_FSR: &str = "fsr-files";
/// NVIDIA's DLSS files for a larp build without its own `dlss` folder (streamline.rs).
pub(crate) const FIX_NVIDIA: &str = "nvidia-files";

/// Microsoft's D3D12 Agility SDK files and the package that holds them. Each copy is
/// checked against a SHA-256: these when the project's own build names no version.
pub(crate) const AGILITY_PINNED: &[(&str, &str)] = &[
    (
        "D3D12Core.dll",
        "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0",
    ),
    (
        "d3d12SDKLayers.dll",
        "3140822f550003d322b0a0681e0c40af7364c561296a1d7eeb96b3258c9cd32d",
    ),
];
const PINNED_PACKAGE: &str = "1.620.2";
const PACKAGE_ID: &str = "microsoft.direct3d.d3d12";
/// The Agility SDK files the launcher knows how to install, in the casing they ship with.
const AGILITY_NAMES: [&str; 2] = ["D3D12Core.dll", "d3d12SDKLayers.dll"];

/// Each `D3D12\` file beside the exe must hash to one of the values listed for its
/// name. A project can name more than one hash near a file (its package's and the
/// file's own), so every name carries the set of acceptable SHA-256 hashes; an empty
/// set means "present".
pub(crate) type Agility = Vec<(String, Vec<String>)>;

/// A known problem: what it is, what to do, whether only the full check covers it,
/// and the fix id if the launcher can repair it.
#[derive(Debug, PartialEq)]
pub(crate) struct Finding {
    pub title: String,
    pub detail: String,
    pub fix: Option<&'static str>,
    /// Heavy checks: a rebuild, a tool install. Play skips them; Fix and verify runs them.
    pub heavy: bool,
    /// Fix data: `K=V` lines for a switch the project's repo recommends.
    pub data: Option<String>,
    /// The shipped advice entry (known_problems.rs) this finding offers. Never applied by a
    /// fix: the player presses Apply, and the window's Apply action names this id.
    pub advice: Option<String>,
}

/// What the launcher is looking at: the build, the game files, the folders it writes,
/// the last game's output and the PC.
pub(crate) struct Check<'a> {
    pub exe: &'a Path,
    pub game_dir: &'a Path,
    /// The project's own folder, for a version its build script names.
    pub repo_dir: &'a Path,
    pub data: &'a Path,
    pub cache: &'a Path,
    pub last_log: &'a [String],
    /// The player's and the fixes' switches, to leave alone ones already set.
    pub switches: &'a str,
    pub installed: bool,
    /// Every required game file is in `game_dir`.
    pub game_ok: bool,
    pub unplugged: bool,
    /// Also run the heavy checks (tools, free space).
    pub slow: bool,
    /// Free bytes on the install drive.
    pub free_bytes: Option<u64>,
    /// The video card vendor, for the driver page.
    pub gpu: Option<&'a str>,
    /// What the PC is, for advice conditions. None when it is not known (no advice).
    pub hardware: Option<&'a crate::known_problems::Hardware>,
    /// What the commit fix reaches on this build's start, for the advice read from `last_log`.
    pub commit_fix: CommitFix,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_hex(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(hex(digest(&SHA256, &bytes).as_ref()))
}

/// A file's SHA-256 in lowercase hex, `None` when it cannot be read.
pub(crate) fn sha256_of(path: &Path) -> Option<String> {
    sha256_hex(path)
}

fn sha256(bytes: &[u8]) -> String {
    hex(digest(&SHA256, bytes).as_ref())
}

/// Writes `bytes` to `dest` only when they are the expected file, replacing any old copy.
pub(crate) fn write_verified(
    dest: &Path,
    bytes: &[u8],
    sha: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let got = sha256(bytes);
    if got != sha {
        return Err(format!(
            "{} did not pass the hash check ({got}, wanted {sha}).",
            dest.display()
        ));
    }
    let temporary = dest.with_extension("part");
    std::fs::write(&temporary, bytes)
        .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, dest)
        .map_err(|error| format!("Could not place {}: {error}", dest.display()))?;
    log(format!("checked {} ({sha})", dest.display()));
    Ok(())
}

/// Whether `dir\D3D12` holds every Agility file at an accepted version. An empty
/// hash set (the project named a file but no hash) means "present".
fn agility_ok(dir: &Path, agility: &Agility) -> bool {
    agility.iter().all(|(name, shas)| {
        let path = dir.join("D3D12").join(name);
        if shas.is_empty() {
            path.is_file()
        } else {
            sha256_hex(&path).is_some_and(|got| shas.contains(&got))
        }
    })
}

/// Whether `dir` is a `D3D12` folder with every expected file.
fn agility_folder_ok(dir: &Path, agility: &Agility) -> bool {
    dir.file_name().is_some_and(|name| name == "D3D12")
        && agility.iter().all(|(name, shas)| {
            let path = dir.join(name);
            if shas.is_empty() {
                path.is_file()
            } else {
                sha256_hex(&path).is_some_and(|got| shas.contains(&got))
            }
        })
}

/// The folder named `D3D12` under `dir` that the build left the Agility SDK in.
fn find_agility_build(dir: &Path, depth: u32) -> Option<PathBuf> {
    if dir.file_name().is_some_and(|name| name == "D3D12") && dir.join("D3D12Core.dll").is_file() {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if let Some(found) = find_agility_build(&entry.path(), depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// Every 64-character hexadecimal string on `lines[start..start+window]`, lowercased,
/// in the order they appear. A project may write more than one (its package's hash and
/// the file's own), so every one is a candidate rather than just the first.
fn hashes_near(lines: &[&str], start: usize, window: usize) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines.iter().skip(start).take(window) {
        let bytes = line.as_bytes();
        let mut run = 0;
        for (at, byte) in bytes.iter().enumerate() {
            if byte.is_ascii_hexdigit() {
                run += 1;
                if run == 64 {
                    found.push(line[at + 1 - 64..=at].to_ascii_lowercase());
                    run = 0;
                }
            } else {
                run = 0;
            }
        }
    }
    found
}

/// The file types a project's Agility version or hash may sit in: source, scripts,
/// build manifests (MSBuild, CMake, Cargo), config and docs.
const PROJECT_TEXT_EXTENSIONS: &[&str] = &[
    "rs", "ps1", "cmd", "bat", "sh", "py", "js", "ts", "cs", "cpp", "cc", "c", "h", "hpp", "lua",
    "toml", "json", "yml", "yaml", "ini", "cfg", "xml", "props", "targets", "csproj", "vcxproj",
    "sln", "cmake", "md", "txt",
];

/// A project's own text files (source, scripts, manifests), capped so a large repo is
/// still cheap to scan.
fn project_text_files(repo: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, left: &mut usize, files: &mut Vec<PathBuf>) {
        if *left == 0 || depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if *left == 0 {
                return;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if !matches!(
                    name.as_str(),
                    ".git" | "target" | "node_modules" | "diagnostics" | "tests"
                ) {
                    walk(&path, depth - 1, left, files);
                }
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    PROJECT_TEXT_EXTENSIONS
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                })
            {
                *left -= 1;
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(repo, 5, &mut 400, &mut files);
    files
}

/// The Agility files a project's own build script checks, by searching its text files
/// for a file name followed by its SHA-256. Empty when it names none.
fn agility_from_project(repo: &Path) -> Agility {
    let mut found: Agility = Vec::new();
    for path in project_text_files(repo) {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > 2_000_000 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            for name in AGILITY_NAMES {
                if !line.contains(name) {
                    continue;
                }
                // Read at most six lines, but stop before the next line that names a
                // different file, so one file's hash is not taken for another's.
                let max = 6.min(lines.len() - i);
                let mut window = max;
                for ahead in 1..max {
                    if AGILITY_NAMES
                        .iter()
                        .any(|other| *other != name && lines[i + ahead].contains(other))
                    {
                        window = ahead;
                        break;
                    }
                }
                let shas = hashes_near(&lines, i, window);
                if shas.is_empty() {
                    continue;
                }
                let at = match found.iter().position(|(have, _)| have == name) {
                    Some(at) => at,
                    None => {
                        found.push((name.to_string(), Vec::new()));
                        found.len() - 1
                    }
                };
                for sha in shas {
                    if !found[at].1.contains(&sha) {
                        found[at].1.push(sha);
                    }
                }
            }
        }
    }
    found
}

/// Every Agility SDK version string on a line: `1.<minor>.<patch>` with `minor` at
/// least 600 (the first version this NuGet package carries). A file version's fourth
/// part is dropped, and a plain number like `1.0.0` or a Windows build is ignored.
fn versions_in(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    for token in line.split(|c: char| c != '.' && !c.is_ascii_digit()) {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() < 3 || parts[0] != "1" {
            continue;
        }
        let Ok(minor) = parts[1].parse::<u32>() else {
            continue;
        };
        if minor < 600 || parts[2].parse::<u32>().is_err() {
            continue;
        }
        let version = format!("1.{minor}.{}", parts[2]);
        if !found.contains(&version) {
            found.push(version);
        }
    }
    found
}

/// The Agility SDK package versions a project pins (e.g. `1.614.1`), in the order found.
/// Read only from lines that name the NuGet package or one of its DLLs, so an unrelated
/// `1.x.y` elsewhere in the repo is not taken for the pinned version. Trying these first
/// fetches the right package directly, rather than hunting Microsoft's list by hash.
fn pinned_versions(repo: &Path) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for path in project_text_files(repo) {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > 2_000_000 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let names_package = line.to_ascii_lowercase().contains(PACKAGE_ID)
                || AGILITY_NAMES.iter().any(|name| line.contains(name));
            if !names_package {
                continue;
            }
            for version in versions_in(line) {
                if !found.contains(&version) {
                    found.push(version);
                }
            }
        }
    }
    found
}

/// Whether the program at `exe` exports the two symbols the D3D12 loader reads to find
/// the Agility SDK: `D3D12SDKVersion` and `D3D12SDKPath`. Without them the `D3D12\`
/// folder beside the program is ignored and the inbox D3D12 runtime is used instead.
///
/// This looks for both names as NUL-terminated strings, which is how the export table
/// stores them. A name that appears only as ordinary text would also pass, so a `true`
/// is strong evidence rather than proof; a `false` is reliable.
pub(crate) fn exe_names_agility(exe: &Path) -> bool {
    let Ok(bytes) = std::fs::read(exe) else {
        return false;
    };
    ["D3D12SDKVersion", "D3D12SDKPath"].iter().all(|name| {
        let mut needle = name.as_bytes().to_vec();
        needle.push(0);
        bytes
            .windows(needle.len())
            .any(|window| window == needle.as_slice())
    })
}

/// Microsoft's packages by the SDK version a program exports as `D3D12SDKVersion` (the middle
/// number: 614 for 1.614.x), newest patch of each: the package, D3D12Core.dll, d3d12SDKLayers.dll.
/// The D3D12 loader uses `D3D12\` only when its D3D12Core.dll is that exact SDK version, so
/// a program asking for 614 fails to load 1.620's (#269, #284: vesper).
const AGILITY_BY_SDK: &[(u32, &str, &str, &str)] = &[
    (
        608,
        "1.608.3",
        "76d7f037d3e1473881ca52a3e4678b0ebe81e753e81512711f7d2a0e61d70683",
        "6bb9830981a5d53e6002ed9efd80a3f83b00cc9498c1958b3b7101e1a3e5f4b7",
    ),
    (
        610,
        "1.610.5",
        "55f32e6e464cdb507059b052e2d0bf89caa0a6e6a522fff6a8e35babc7a43385",
        "429902beb81627e80180b6f023ff1dab91962e8581b7ef0c69f7577fbe43464a",
    ),
    (
        611,
        "1.611.2",
        "31f364f2b3aa1753e7ba9ff912d0721c8f424be5fa14503efddafbb30c635d3b",
        "5dfc320d5ee27190181b1a63e74eb481b07ea727513dbeb38a96db6157969d24",
    ),
    (
        613,
        "1.613.3",
        "25054b020e107b19bb8cceaa7d07f9f727e3c10d4b53ff992ff4e9591ba471f2",
        "9a7b9784a62736b16ddd468b66821960b3588130c7adb060319d734bb19ef72e",
    ),
    (
        614,
        "1.614.1",
        "8a23d826b25b4329522ff451cb52b7f2b34d7f2913cfeb878371ce8bd765fe2d",
        "10a1bb05c914ff8dcea45b50166759edb970677e9458c34a1a99f7e0aee7be87",
    ),
    (
        615,
        "1.615.1",
        "07d286c306f8117321422affd9e6388c12d0fb4be1c7fc689d9e899324feeb24",
        "ec8027b0183d79b9877715e1f482ec516c2b878d4281e391d8445215ac54de33",
    ),
    (
        616,
        "1.616.1",
        "9e47f236fd3244ad88443a61f7d549eced052b42cb9bd78bbeb35a5918c25bb9",
        "0840ff2fbb677fc0019200d85eaf4bfe401b37b151e38311090f8dda47ea9173",
    ),
    (
        618,
        "1.618.5",
        "560f9574372a52ab66ad95ee1222f1eb4c9f6161d8f6b7b025d89f684b07246c",
        "bcec9e1315fb4dbc767371926fb5eb8281de1b3ab1fb530a636b3c193a9a2bbd",
    ),
    (
        619,
        "1.619.6",
        "37fa14281a58cc834076971873006feb8a8d25cddc908d1a345bda1b149ffc7d",
        "7ab48d56d1c18708ebcf16c7c9259b2d783e2b935b85add4a244573b9f03cab4",
    ),
    (
        620,
        "1.620.2",
        "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0",
        "3140822f550003d322b0a0681e0c40af7364c561296a1d7eeb96b3258c9cd32d",
    ),
    (
        621,
        "1.621.0",
        "156098a8827828f378fc62d1a148b44cd062429e7dec14f109540f7b5b2048df",
        "c88965578df1e99c12beb178c77aee0c0359c85f0f50e506cb08afe12ec10cdd",
    ),
];

fn known_set(core: &str, layers: &str) -> Agility {
    vec![
        ("D3D12Core.dll".to_string(), vec![core.to_string()]),
        ("d3d12SDKLayers.dll".to_string(), vec![layers.to_string()]),
    ]
}

/// The Microsoft package a known set of files comes from: the launcher's pinned one, or the
/// one for an SDK version in [`AGILITY_BY_SDK`].
fn known_package(agility: &Agility) -> Option<&'static str> {
    let pinned = known_set(AGILITY_PINNED[0].1, AGILITY_PINNED[1].1);
    if *agility == pinned {
        return Some(PINNED_PACKAGE);
    }
    AGILITY_BY_SDK
        .iter()
        .find(|(_, _, core, layers)| *agility == known_set(core, layers))
        .map(|(_, package, _, _)| *package)
}

/// The value of a 32-bit data export of a Windows program (`D3D12SDKVersion`), read from its
/// export table. `None` for another kind of file, or one that does not export `name`.
fn pe_export_u32(bytes: &[u8], name: &str) -> Option<u32> {
    let u16_at = |at: usize| {
        bytes
            .get(at..at.checked_add(2)?)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..at.checked_add(4)?)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    if bytes.get(0..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)? as usize;
    if bytes.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = pe + 4;
    let sections = usize::from(u16_at(coff + 2)?);
    let optional = coff + 20;
    let directories = match u16_at(optional)? {
        0x20b => optional + 112,
        0x10b => optional + 96,
        _ => return None,
    };
    let section_table = optional + usize::from(u16_at(coff + 16)?);
    let offset = |rva: u32| -> Option<usize> {
        (0..sections.min(96)).find_map(|i| {
            let at = section_table + i * 40;
            let size = u32_at(at + 8)?.max(u32_at(at + 16)?);
            let va = u32_at(at + 12)?;
            let raw = u32_at(at + 20)?;
            (rva >= va && u64::from(rva) < u64::from(va) + u64::from(size))
                .then(|| (rva - va) as usize + raw as usize)
        })
    };
    let exports = u32_at(directories)?;
    if exports == 0 {
        return None;
    }
    let table = offset(exports)?;
    let count = u32_at(table + 24)? as usize;
    let functions = offset(u32_at(table + 28)?)?;
    let names = offset(u32_at(table + 32)?)?;
    let ordinals = offset(u32_at(table + 36)?)?;
    for i in 0..count.min(1 << 16) {
        let at = offset(u32_at(names + i * 4)?)?;
        let end = at + name.len();
        if bytes.get(at..end)? == name.as_bytes() && bytes.get(end) == Some(&0) {
            let ordinal = usize::from(u16_at(ordinals + i * 2)?);
            return u32_at(offset(u32_at(functions + ordinal * 4)?)?);
        }
    }
    None
}

/// The Agility SDK version a program asks the D3D12 loader for (614 for 1.614.x).
pub(crate) fn exe_agility_sdk(exe: &Path) -> Option<u32> {
    pe_export_u32(&std::fs::read(exe).ok()?, "D3D12SDKVersion")
}

/// Whether the Agility SDK files beside `exe` are the ones it asks for, checked, and the
/// program exports `D3D12SDKVersion` and `D3D12SDKPath`, so the D3D12 loader uses them.
pub(crate) fn agility_ready(exe: &Path, repo: &Path) -> bool {
    cfg!(windows)
        && exe
            .parent()
            .is_some_and(|dir| agility_ok(dir, &agility_for_exe(exe, repo)))
        && exe_names_agility(exe)
}

/// The files to install: the project's own pinned set, else Microsoft's current one.
#[cfg(test)]
pub(crate) fn agility_for(repo: &Path) -> Agility {
    let own = agility_from_project(repo);
    if own.iter().any(|(name, _)| name == "D3D12Core.dll") {
        own
    } else {
        known_set(AGILITY_PINNED[0].1, AGILITY_PINNED[1].1)
    }
}

/// The files to install for the program `exe`: the project's own pinned set, else Microsoft's
/// package of the SDK version the program exports, else the launcher's pinned one.
pub(crate) fn agility_for_exe(exe: &Path, repo: &Path) -> Agility {
    let own = agility_from_project(repo);
    if own.iter().any(|(name, _)| name == "D3D12Core.dll") {
        return own;
    }
    exe_agility_sdk(exe)
        .and_then(|sdk| AGILITY_BY_SDK.iter().find(|(v, ..)| *v == sdk))
        .map(|(_, _, core, layers)| known_set(core, layers))
        .unwrap_or_else(|| known_set(AGILITY_PINNED[0].1, AGILITY_PINNED[1].1))
}

/// The Agility SDK package version beside `exe` now (`1.620.2`), when its files are the ones
/// [`agility_for`] accepts and the version is known: the project's pinned one for its own
/// files, else the launcher's. `None` off Windows, or when the files are missing or other.
pub(crate) fn agility_in_use(exe: &Path, repo: &Path) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let agility = agility_for_exe(exe, repo);
    if !agility_ok(exe.parent()?, &agility) {
        return None;
    }
    let own = agility_from_project(repo)
        .iter()
        .any(|(name, _)| name == "D3D12Core.dll");
    if own {
        pinned_versions(repo).into_iter().next()
    } else {
        known_package(&agility).map(str::to_owned)
    }
}

fn package_url(version: &str) -> String {
    format!("https://api.nuget.org/v3-flatcontainer/{PACKAGE_ID}/{version}/{PACKAGE_ID}.{version}.nupkg")
}

pub(crate) fn download(url: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(180))
        .user_agent(crate::brand::USER_AGENT)
        .build();
    let response = agent
        .get(url)
        .call()
        .map_err(|error| format!("Could not download {url}: {error}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {url}: {error}"))?;
    Ok(bytes)
}

/// Reads one entry from a package, or `None` when it has no such entry.
fn package_entry(package: &[u8], name: &str) -> Option<Vec<u8>> {
    let entry = format!("build/native/bin/x64/{name}");
    let mut archive = zip::ZipArchive::new(Cursor::new(package)).ok()?;
    let mut bytes = Vec::new();
    archive.by_name(&entry).ok()?.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The cached package marker: the core hash it belongs to.
fn cached_core(cache: &Path) -> Option<String> {
    std::fs::read_to_string(cache.join("package.txt"))
        .ok()?
        .lines()
        .next()
        .map(str::to_owned)
}

/// Every package version Microsoft lists, newest first.
fn package_versions() -> Result<Vec<String>, String> {
    let body = download(&format!(
        "https://api.nuget.org/v3-flatcontainer/{PACKAGE_ID}/index.json"
    ))?;
    let list: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|error| format!("NuGet's version list is not JSON: {error}"))?;
    let mut versions: Vec<String> = list["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    versions.reverse();
    Ok(versions)
}

/// The version whose files match `agility`, from the cache, a version the project pins,
/// else Microsoft's list. Returns the folder and the files' actual hashes.
fn resolve_package(
    agility: &Agility,
    versions_hint: &[String],
    cache: &Path,
    log: &dyn Fn(String),
) -> Result<(PathBuf, Agility), String> {
    let core_shas = &agility
        .iter()
        .find(|(name, _)| name == "D3D12Core.dll")
        .ok_or("The expected Agility files name no D3D12Core.dll.")?
        .1;
    let dir = cache.join("D3D12");
    if cached_core(cache).is_some_and(|cached| core_shas.contains(&cached))
        && agility_folder_ok(&dir, agility)
    {
        log(format!("Using the checked copy in {}.", dir.display()));
        let actual = agility
            .iter()
            .map(|(name, _)| {
                (
                    name.clone(),
                    vec![sha256_hex(&dir.join(name)).unwrap_or_default()],
                )
            })
            .collect();
        return Ok((dir, actual));
    }
    let known = known_package(agility);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;

    // Download one version, keep it only when its D3D12Core.dll is a hash the project
    // named. `Ok(None)` means "not this one, try the next"; an `Err` is a hard failure.
    let attempt = |version: &str| -> Result<Option<(PathBuf, Agility)>, String> {
        log(format!("Trying Microsoft's {version} package."));
        let package = match download(&package_url(version)) {
            Ok(package) => package,
            Err(error) => {
                log(error);
                return Ok(None);
            }
        };
        let Some(core) = package_entry(&package, "D3D12Core.dll") else {
            return Ok(None);
        };
        let core_hash = sha256(&core);
        if !core_shas.contains(&core_hash) {
            return Ok(None);
        }
        log(format!(
            "Microsoft's {version} holds the project's D3D12Core.dll."
        ));
        let mut actual = Agility::new();
        for (name, expected) in agility {
            let Some(bytes) = package_entry(&package, name) else {
                return Err(format!("Microsoft's {version} has no {name}."));
            };
            let got = sha256(&bytes);
            if !expected.is_empty() && !expected.contains(&got) {
                log(format!(
                    "Microsoft's {version} {name} is {got}, not {}.",
                    expected.join(" or ")
                ));
            }
            actual.push((name.clone(), vec![got]));
            write_verified(&dir.join(name), &bytes, &sha256(&bytes), log)?;
        }
        std::fs::write(
            cache.join("package.txt"),
            format!("{core_hash}\n{version}\n"),
        )
        .map_err(|error| format!("Could not record the package: {error}"))?;
        if !agility_folder_ok(&dir, &actual) {
            return Err("The downloaded D3D12 Agility SDK files did not pass the check.".into());
        }
        Ok(Some((dir.clone(), actual)))
    };

    if let Some(package) = known {
        return match attempt(package)? {
            Some(result) => Ok(result),
            None => Err(format!(
                "Microsoft's {package} package did not hold the expected files."
            )),
        };
    }

    // The version the project pins is tried first, so the right package is fetched
    // directly instead of hunting Microsoft's list and depending on the target being
    // among the newest few.
    let mut tried: Vec<String> = Vec::new();
    for version in versions_hint {
        if version.is_empty() || tried.contains(version) {
            continue;
        }
        tried.push(version.clone());
        if let Some(result) = attempt(version)? {
            return Ok(result);
        }
    }

    // Fall back to Microsoft's list, newest first, when the project named no version
    // or the one it named is gone. Every version is tried: the project's hash may belong
    // to an older package than the newest few.
    log("Reading Microsoft's package versions for the project's files.".to_string());
    for version in package_versions()? {
        if version.is_empty() || tried.contains(&version) {
            continue;
        }
        tried.push(version.clone());
        if let Some(result) = attempt(&version)? {
            return Ok(result);
        }
    }
    let wanted: Vec<String> = core_shas
        .iter()
        .map(|sha| sha.chars().take(12).collect())
        .collect();
    Err(format!(
        "No Microsoft D3D12 Agility SDK package among the {} tried has a D3D12Core.dll \
         matching the project's hash ({}). The project's build may name a version the \
         launcher cannot read; ask its maker for the Microsoft.Direct3D.D3D12 version.",
        tried.len(),
        wanted.join(" or ")
    ))
}

/// Finds a checked copy of the Agility files: in the build, in the cache, else from Microsoft.
fn agility_source(
    exe: &Path,
    repo: &Path,
    cache: &Path,
    log: &dyn Fn(String),
) -> Result<(PathBuf, Agility), String> {
    let agility = agility_for_exe(exe, repo);
    if let Some(dir) = exe.parent() {
        log(format!(
            "Looking for the build's D3D12 files under {}.",
            dir.join("build").display()
        ));
        if let Some(found) = find_agility_build(&dir.join("build"), 6) {
            if agility_folder_ok(&found, &agility) {
                log(format!(
                    "The build left checked files in {}.",
                    found.display()
                ));
                return Ok((found, agility));
            }
            log(format!(
                "The build's {} are the wrong version; Microsoft's are used instead.",
                found.display()
            ));
        } else {
            log("The build did not leave any D3D12 files.".to_string());
        }
    }
    let source = resolve_package(&agility, &pinned_versions(repo), cache, log)?;
    Ok((source.0, source.1))
}

/// Copies the Agility files next to the exe, where they are missing or wrong, and checks them.
fn fix_agility(
    exe: &Path,
    repo: &Path,
    cache: &Path,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let dir = exe.parent().ok_or("The game has no folder.")?;
    let agility = agility_for_exe(exe, repo);
    let dest = dir.join("D3D12");
    if agility_ok(dir, &agility) {
        log(format!(
            "{} already holds both files at the expected version.",
            dest.display()
        ));
        return Ok(format!(
            "The D3D12 Agility SDK files were already in place.{}",
            agility_unused_note(exe)
        ));
    }
    let (source, agility) = agility_source(exe, repo, cache, log)?;
    std::fs::create_dir_all(&dest)
        .map_err(|error| format!("Could not create {}: {error}", dest.display()))?;
    let mut copied = Vec::new();
    for (name, shas) in &agility {
        let to = dest.join(name);
        if sha256_hex(&to).is_some_and(|got| shas.contains(&got)) {
            log(format!("{} is already correct.", to.display()));
            continue;
        }
        let from = source.join(name);
        if !sha256_hex(&from).is_some_and(|got| shas.contains(&got)) {
            return Err(format!(
                "{name} from {} is not the expected Microsoft file, so it was not used.",
                source.display()
            ));
        }
        let bytes =
            std::fs::read(&from).map_err(|error| format!("Could not read {name}: {error}"))?;
        write_verified(&to, &bytes, &sha256(&bytes), log)?;
        copied.push(name.clone());
    }
    if !agility_ok(dir, &agility) {
        return Err("The copied D3D12 Agility SDK files did not pass the check.".into());
    }
    log(format!(
        "{} holds both files and both hashes match.",
        dest.display()
    ));
    Ok(format!(
        "Copied {} and checked them.{}",
        copied.join(", "),
        agility_unused_note(exe)
    ))
}

/// A sentence for the fix's result when the program will not use the copied files.
fn agility_unused_note(exe: &Path) -> &'static str {
    if exe_names_agility(exe) {
        ""
    } else {
        " The program does not export D3D12SDKVersion and D3D12SDKPath, so it will not use these files; its build must add them."
    }
}

/// Whether a small file can be written, read back and removed in `dir`.
pub(crate) fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".vilauncher-write-{}", std::process::id()));
    let wrote = std::fs::write(&probe, b"probe").is_ok()
        && std::fs::read(&probe).is_ok_and(|bytes| bytes == b"probe");
    let _ = std::fs::remove_file(&probe);
    wrote
}

/// The switches in one line of a project's docs: `VICTORY_FOO=1` in backticks.
fn switches_from(line: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for piece in line.split('`') {
        let token = piece.split_whitespace().next().unwrap_or("");
        let Some(rest) = token.strip_prefix("VICTORY_") else {
            continue;
        };
        let name_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        if name_len == 0 {
            continue;
        }
        let name = format!("VICTORY_{}", &rest[..name_len]);
        let value = rest[name_len..]
            .strip_prefix('=')
            .map(|v| {
                v.trim_end_matches([',', '.', ';', ')', ']'])
                    .trim_matches('"')
                    .to_string()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "0".to_string());
        if !found.iter().any(|(have, _)| have == &name) {
            found.push((name, value));
        }
    }
    found
}

/// Current problems a project's own docs name, with the switches they tell you to set:
/// (source, line number, the line, the switches, whether it is a stated known problem).
/// Only headings about known problems or the newest changes are read, so old history does
/// not pile switches on.
/// One switch a repo's notes recommend: (name, line, note, settings, known problem).
type RepoSwitch = (String, usize, String, Vec<(String, String)>, bool);

fn repo_switches(repo: &Path) -> Vec<RepoSwitch> {
    let mut files = vec![repo.join("README.md")];
    if let Ok(entries) = std::fs::read_dir(repo.join("docs")) {
        for entry in entries.flatten().take(8) {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
                files.push(entry.path());
            }
        }
    }
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let source = path
            .strip_prefix(repo)
            .unwrap_or(&path)
            .display()
            .to_string();
        let mut active = false;
        let mut heading_level = 0;
        let mut known = false;
        for (at, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix('#') {
                let level = trimmed.bytes().take_while(|b| *b == b'#').count();
                let lower = rest.to_lowercase();
                if lower.contains("known problem") || lower.contains("newest") {
                    active = true;
                    heading_level = level;
                } else if active && level <= heading_level {
                    active = false;
                }
                known = false;
                continue;
            }
            if !active {
                continue;
            }
            if trimmed.starts_with(['-', '*']) {
                known = false;
            }
            if trimmed.to_lowercase().contains("known problem") {
                known = true;
            }
            let pairs = switches_from(trimmed);
            if pairs.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();
            let recommended = lower.contains("to play")
                || lower.contains("set ")
                || lower.contains("until")
                || lower.contains("turn off");
            if !recommended {
                continue;
            }
            let fresh: Vec<(String, String)> = pairs
                .into_iter()
                .filter(|(name, _)| !seen.contains(name))
                .collect();
            if fresh.is_empty() {
                continue;
            }
            seen.extend(fresh.iter().map(|(name, _)| name.clone()));
            found.push((
                source.clone(),
                at + 1,
                trimmed.trim_start_matches(['-', '*', ' ']).to_string(),
                fresh,
                known,
            ));
        }
    }
    found
}

/// Problems to fix before the game starts.
/// Whether a larp build has no FidelityFX files of its own (no `fsr` folder beside it and no
/// `LARP_FSR_PATH` among the switches) and the launcher's shared copy is not ready.
pub(crate) fn larp_needs_fsr(exe: &Path, switches: &str) -> bool {
    larp_lacks(exe, switches, "fsr", "LARP_FSR_PATH") && crate::fsr_files::ready().is_none()
}

/// The same for NVIDIA's DLSS files, on a PC with an NVIDIA card.
pub(crate) fn larp_needs_dlss(exe: &Path, switches: &str, gpu: Option<&str>) -> bool {
    gpu == Some("nvidia")
        && larp_lacks(exe, switches, "dlss", "LARP_DLSS_PATH")
        && crate::streamline::larp_ready().is_none()
}

/// A larp build with no `folder` beside it and no `var` among the player's switches.
fn larp_lacks(exe: &Path, switches: &str, folder: &str, var: &str) -> bool {
    let larp = crate::launch_profile::for_program(exe).is_some_and(|profile| profile.id == "larp");
    let own = exe.parent().is_some_and(|dir| dir.join(folder).is_dir())
        || switches
            .lines()
            .filter_map(|line| line.split_once('='))
            .any(|(name, _)| name.trim() == var);
    larp && !own
}

pub(crate) fn preflight(check: &Check) -> Vec<Finding> {
    preflight_with_permissions(check, true)
}

pub(crate) fn preflight_with_permissions(check: &Check, probe_permissions: bool) -> Vec<Finding> {
    let mut found = Vec::new();
    let agility = agility_for_exe(check.exe, check.repo_dir);
    if !check.installed {
        found.push(Finding {
            title: "The build is missing or its program was deleted.".to_string(),
            detail:
                "Build downloads the newest version again and checks that its program is there."
                    .to_string(),
            fix: Some(FIX_BUILD),
            heavy: true,
            data: None,
            advice: None,
        });
    } else if cfg!(windows) && !agility_ok(check.exe.parent().unwrap_or(Path::new(".")), &agility) {
        found.push(Finding {
            title: "The D3D12 Agility SDK files are missing or not the expected version.".to_string(),
            detail: "The game needs them in D3D12\\ next to its exe, or device creation fails with 0x887E0003. Fix and verify finds the project's version, installs it and checks every hash.".to_string(),
            fix: Some(FIX_AGILITY),
            heavy: false,
            data: None,
            advice: None,
        });
    }
    // larp without AMD's FidelityFX files: FSR upscaling and its frame generation stay off.
    if check.installed && larp_needs_fsr(check.exe, check.switches) {
        found.push(Finding {
            title: msg_str!("AMD FSR files are not installed for this build.").to_string(),
            detail: msg_str!("Without them FSR upscaling and FSR frame generation stay off, and the picture can come out black. Fix and verify downloads AMD's FidelityFX files from AMD's GitHub and checks every hash.").to_string(),
            fix: Some(FIX_FSR),
            heavy: false,
            data: None,
            advice: None,
        });
    }
    // larp on an NVIDIA card without NVIDIA's DLSS files: DLSS and its frame generation stay off.
    if check.installed && larp_needs_dlss(check.exe, check.switches, check.gpu) {
        found.push(Finding {
            title: msg_str!("NVIDIA DLSS files are not installed for this build.").to_string(),
            detail: msg_str!("Without them DLSS upscaling and DLSS frame generation stay off. Fix and verify downloads NVIDIA's Streamline release from NVIDIA's GitHub (about 280 MB, once) and keeps only the files signed by NVIDIA Corporation.").to_string(),
            fix: Some(FIX_NVIDIA),
            heavy: false,
            data: None,
            advice: None,
        });
    }
    // macOS: a program Gatekeeper or a lost permission bit refuses to start.
    if check.installed && check.exe.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = check
                .exe
                .metadata()
                .map(|meta| meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(true);
            if !executable {
                found.push(Finding {
                    title: "The build's program is not marked executable.".to_string(),
                    detail: "macOS refuses to start it as it is. Fix and verify sets the execute bit and checks that the system sees it."
                        .to_string(),
                    fix: Some(FIX_EXEC_BIT),
                    heavy: false,
                    data: None,
                    advice: None,
                });
            }
        }
        if crate::platform::is_quarantined(check.exe) {
            found.push(Finding {
                title: "macOS holds the build in quarantine.".to_string(),
                detail: "Gatekeeper downloaded-build protection stops an unsigned program. Fix and verify clears the quarantine flag and checks it is gone."
                    .to_string(),
                fix: Some(FIX_QUARANTINE),
                heavy: false,
                data: None,
                advice: None,
            });
        }
    }
    if !check.game_ok {
        if check.game_dir.as_os_str().is_empty() {
            found.push(Finding {
                title: "No game folder is chosen.".to_string(),
                detail: "Choose your game folder with Browse, or let Fix and verify search the drives for every required file.".to_string(),
                fix: Some(FIX_GAME_FILES),
                heavy: false,
                data: None,
                advice: None,
            });
        } else {
            found.push(Finding {
                title: if check.unplugged {
                    "The drive holding your game files is not connected.".to_string()
                } else {
                    "Some required game files are missing from the chosen folder.".to_string()
                },
                detail: "Fix and verify looks in the chosen folder, under it, on the other drives and under the same path on a drive that changed letter, and asks for every required file before accepting a folder.".to_string(),
                fix: Some(FIX_GAME_FILES),
                heavy: false,
                data: None,
                advice: None,
            });
        }
    }
    if probe_permissions && (!writable(check.data) || !writable(check.cache)) {
        found.push(Finding {
            title: "The launcher cannot write its saves or cache folder.".to_string(),
            detail:
                "Fix and verify clears the read-only flags and writes a probe file in both folders."
                    .to_string(),
            fix: Some(FIX_PERMISSIONS),
            heavy: false,
            data: None,
            advice: None,
        });
    }
    if check.slow {
        if !crate::tools::detect().ready() {
            found.push(Finding {
                title: "Building is missing one or more tools.".to_string(),
                detail: format!(
                    "Fix and verify installs the missing Git, Rust or {} and looks again.",
                    crate::tools::BUILD_TOOLS.to_lowercase()
                ),
                fix: Some(FIX_TOOLS),
                heavy: true,
                data: None,
                advice: None,
            });
        }
        if check
            .free_bytes
            .is_some_and(|free| free < 6 * 1024 * 1024 * 1024)
        {
            found.push(Finding {
                title: "The install drive is nearly full.".to_string(),
                detail: "Fix and verify removes the shader caches of other projects and checks the free space again.".to_string(),
                fix: Some(FIX_DISK),
                heavy: true,
                data: None,
                advice: None,
            });
        }
    }
    if check.installed {
        for (source, line, text, pairs, known) in repo_switches(check.repo_dir) {
            if !known && check.last_log.is_empty() && !check.slow {
                continue;
            }
            let pairs: Vec<(String, String)> = pairs
                .into_iter()
                .filter(|(name, _)| {
                    let prefix = format!("{name}=");
                    !check
                        .switches
                        .lines()
                        .any(|line| line.trim_start().starts_with(&prefix))
                })
                .collect();
            if pairs.is_empty() {
                continue;
            }
            let list = pairs
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(" ");
            let title: String = text.chars().take(120).collect();
            found.push(Finding {
                title,
                detail: format!(
                    "{source}:{line} documents this problem and recommends {list}. Fix and verify adds it to this project's switches and reads it back."
                ),
                fix: Some(FIX_REPO_SWITCH),
                heavy: false,
                data: Some(
                    pairs
                        .iter()
                        .map(|(name, value)| format!("{name}={value}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                advice: None,
            });
        }
    }
    // The shipped known problems (known-problems/known-problems.json) that name this project.
    // They are suggestions only: no fix, and a switch the repo notes already named is skipped.
    if check.installed {
        if let (Some(slug), Ok(manifest)) = (
            check.repo_dir.file_name().and_then(|name| name.to_str()),
            crate::known_problems::shipped(),
        ) {
            for entry in crate::known_problems::matching(
                &manifest,
                slug,
                check.gpu,
                check.last_log,
                check.switches,
            ) {
                let name = entry.switch_name();
                let named = found.iter().any(|f| {
                    f.data.as_deref().is_some_and(|data| {
                        data.lines()
                            .any(|line| line.split('=').next() == Some(name))
                    })
                });
                if named {
                    continue;
                }
                found.push(Finding {
                    title: msg!(
                        "Known problem reported for this project: {summary}",
                        summary = entry.summary
                    ),
                    detail: msg!(
                        "Setting {switch} may help ({status}). Source: {source}. The launcher does not set it; add it to this project's switches yourself if it helps.",
                        switch = entry.switch,
                        status = entry.status_label(),
                        source = entry.source
                    ),
                    fix: None,
                    heavy: false,
                    data: None,
                    advice: None,
                });
            }
        }
    }
    // Advice for this PC (known_problems.rs): a switch that may suit its hardware. It is
    // offered with its evidence label and never applied by a fix; the player's Apply sets it.
    if check.installed {
        if let (Some(hardware), Some(slug), Ok(manifest)) = (
            check.hardware,
            check.repo_dir.file_name().and_then(|name| name.to_str()),
            crate::known_problems::shipped(),
        ) {
            for entry in
                crate::known_problems::advice_for(&manifest, slug, hardware, check.switches)
            {
                let Some(advice) = &entry.advice else {
                    continue;
                };
                let title = if crate::known_problems::presentation(advice.evidence)
                    == crate::known_problems::Presentation::Recommended
                {
                    msg!(
                        "Recommended setting for this PC: {summary}",
                        summary = entry.summary
                    )
                } else {
                    msg!(
                        "Possible setting for this PC: {summary}",
                        summary = entry.summary
                    )
                };
                found.push(Finding {
                    title,
                    detail: msg!(
                        "{switch}: {status}. Source: {source}. The launcher does not set it; Apply under Possible settings adds it to this project's switches.",
                        switch = advice.switch,
                        status = advice.evidence.label(),
                        source = advice.source
                    ),
                    fix: None,
                    heavy: false,
                    data: None,
                    advice: Some(entry.id.clone()),
                });
            }
        }
    }
    let log_findings = from_log_in(
        check.last_log,
        LogContext {
            agility_in_place: check.installed && agility_ready(check.exe, check.repo_dir),
            commit_fix: check.commit_fix,
            // Only the device advice reads it here: the shader heap one also needs `nvidia`.
            larp: crate::launch_profile::for_program(check.exe)
                .is_some_and(|profile| profile.id == "larp"),
            ..LogContext::default()
        },
    );
    // The files can be in place and still unused: a program that does not export the
    // Agility symbols never looks in D3D12\. Say so rather than suggesting a file copy.
    if check.installed
        && log_findings.iter().any(|f| f.fix == Some(FIX_AGILITY))
        && !exe_names_agility(check.exe)
    {
        found.push(Finding {
            title: "The game's program does not load the D3D12 Agility SDK.".to_string(),
            detail: "The program does not export D3D12SDKVersion and D3D12SDKPath, so the D3D12\\ folder beside it is ignored. Build downloads the project's newest version and checks again; if it still does not export both, its maker has to add them.".to_string(),
            fix: Some(FIX_BUILD),
            heavy: true,
            data: None,
            advice: None,
        });
    }
    for finding in log_findings {
        if finding.fix == Some(FIX_DRIVER_PAGE) && check.gpu.is_none() {
            continue;
        }
        let duplicate = found.iter().any(|have| match (have.fix, finding.fix) {
            (Some(a), Some(b)) => a == b,
            _ => have.title == finding.title,
        });
        if !duplicate {
            found.push(finding);
        }
    }
    found
}

/// The ids of the problems [`from_log`] finds, for the community benchmark (telemetry.rs):
/// short, stable and never shown to the player.
pub(crate) const LOG_AGILITY_RUNTIME: &str = "log-agility-runtime";
pub(crate) const LOG_SHADER_MODEL: &str = "log-shader-model-6-6";
pub(crate) const LOG_MALFORMED_IMAGE: &str = "log-malformed-image";
pub(crate) const LOG_GAME_PROGRAM_NOT_FOUND: &str = "log-game-program-not-found";
pub(crate) const LOG_OWN_LAUNCHER: &str = "log-own-launcher-only";
pub(crate) const LOG_XMEM_RESERVE: &str = "log-xmem-reserve";
pub(crate) const LOG_UNHANDLED_EXCEPTION: &str = "log-unhandled-exception";
/// The device removed finding and the driver page offered with it share this id.
pub(crate) const LOG_DEVICE_REMOVED: &str = "log-device-removed";
pub(crate) const LOG_COMMIT_MEMORY: &str = "log-commit-memory";
pub(crate) const LOG_OUT_OF_MEMORY: &str = "log-out-of-memory";
pub(crate) const LOG_CACHE_REJECTED: &str = "log-cache-rejected";
pub(crate) const LOG_MACOS_BLOCKED: &str = "log-macos-blocked";
pub(crate) const LOG_PERMISSIONS: &str = "log-permissions";
pub(crate) const LOG_TITLE_DLLS: &str = "log-title-dlls-missing";
pub(crate) const LOG_IMAGE_LOAD: &str = "log-image-load";
pub(crate) const LOG_AMD_COMPILER: &str = "log-amd-shader-compiler";

/// Whether `line` is a crash stack's frame in AMD's shader compiler, the graphics driver's
/// `amdxc64.dll` (#412, #418: `#21 amdxc64.dll+0x63114d`).
fn amd_compiler_frame(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('#') && line.to_ascii_lowercase().contains("amdxc64.dll+0x")
}
pub(crate) const LOG_LARP_CRASH: &str = "log-larp-crash";
pub(crate) const LOG_LARP_WATER_TARGET: &str = "log-larp-water-target";
pub(crate) const LOG_LARP_FSR: &str = "log-larp-fsr-missing";
pub(crate) const LOG_LARP_DLSS: &str = "log-larp-dlss-missing";
pub(crate) const LOG_LARP_FIRST_RUN: &str = "log-larp-first-run-shaders";
pub(crate) const LOG_NVIDIA_SHADER_HEAP: &str = "log-nvidia-shader-heap";

/// Whether `line` is the game's loader refusing the program image it keeps in the cache
/// folder (#370: `LoadLibraryExW(<cache>\images\victory-image-....dll) failed`).
fn cached_image_refused(line: &str) -> bool {
    line.contains("LoadLibraryExW(")
        && line.contains("failed")
        && line.contains("-image-")
        && line.contains("images")
}

/// What a game's crash reporter prints when its code stopped on an exception nothing took.
const UNHANDLED_EXCEPTION_TOKENS: &[&str] = &[
    "VIctory: unhandled exception",
    "Leonida: unhandled exception",
    "larp: unhandled exception",
];

/// The offset in the title's image where larp's crash reporter says the game stopped
/// (`larp: unhandled exception 0x80000003 at larp-image-b99f876b74d4a77f.dll+0x3e42541`, in
/// its output or `<data>\7952987A\crashes.log`), lower case without leading zeros.
fn larp_crash_offset(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("larp-image-")?;
    let (_, rest) = rest.split_once("+0x")?;
    let hex: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
    let hex = hex.trim_start_matches('0').to_ascii_lowercase();
    (!hex.is_empty() && hex.len() <= 16).then_some(hex)
}

/// What larp's documented crash offsets mean (larpcity/larp, GPL-3.0-or-later,
/// docs/troubleshooting-and-crashes.md, section 3), as a title and advice for the player.
/// The offsets are in the retail title's image (b99f876b74d4a77f), so they hold for every
/// larp build of it.
fn larp_crash(offset: &str) -> Option<(&'static str, &'static str)> {
    Some(match offset {
        "3e42541" => (
            msg_str!("The game copy is missing its graphics texture database."),
            msg_str!("The game stopped as it entered the world because data\\ttdb\\graphics\\ttdb_graphics.ttpf is not in the game folder (incomplete copies sometimes leave out the graphics folder). Copy that file from your own complete copy of the game into the game folder, then Play again."),
        ),
        "247af2d" => (
            msg_str!("The game stopped on an output size this build does not support."),
            msg_str!("A resolution other than the console profile's own, set in the game's settings.ini (in the project's data folder, under 7952987A), stops older builds at the start. Press Update for a build that supports 1440p, 1080p, 936p and 720p, or delete the resolution line from settings.ini, then Play again."),
        ),
        "2219650" => (
            msg_str!("Series S cannot run the upscaler at full size."),
            msg_str!("The game stopped during its boot screens because the upscaler scale is 1.0 (native 1080p, DLAA), which Series S does not support. Set upscaler_scale to quality or performance in the F10 menu or in the game's settings.ini (in the project's data folder, under 7952987A), or set Console profile to Series X."),
        ),
        "2237178" | "2237320" => (
            msg_str!("The game could not open its packages."),
            msg_str!("It stopped within a second because appdata0.rpf is missing, damaged or renamed (such as appdata0 (1).rpf), or game_scarlett_master.exe is not in the same folder as the .rpf files. Put the game's program beside appdata0.rpf and the other .rpf files, then Play again."),
        ),
        "1ce6e13" | "29defb1" => (
            msg_str!("A game package file is damaged."),
            msg_str!("The game stopped while it loaded because an .rpf file is cut short or filled with zeros, often story000_restofworld.rpf or levels.rpf after an interrupted copy, even when its size looks right. Copy the .rpf files again from your own copy of the game, then Play again."),
        ),
        "4dcbc9d" => (
            msg_str!("The game found no audio output it could use."),
            msg_str!("It stopped about 15 seconds in because Windows' spatial audio could not be set up on the default playback device. Press Update: newer larp builds keep running without sound. What helped on one PC: in Settings, System, Sound, open the playback device and set Spatial sound to Windows Sonic for Headphones once (you can set it back to Off), then Play again."),
        ),
        "2215c35" | "23cf683" => (
            msg_str!("The game stalled for 30 seconds and its watchdog closed it."),
            msg_str!("Its main loop waited too long, usually on first-time shader work or a slow disk. Play again: the pipelines already made stay in the cache, so it goes on where it stopped."),
        ),
        _ => return None,
    })
}

/// What Vesper prints before the DLL names when the title's own DLLs are not beside it.
const TITLE_DLLS_MISSING: &str = "the title's own DLLs are missing:";

/// The DLL names in Vesper's line about the title's own DLLs ([`TITLE_DLLS_MISSING`]): those
/// before its "not in <folder>", at most twelve.
fn missing_title_dlls(line: &str) -> Option<Vec<String>> {
    let (_, rest) = line.split_once(TITLE_DLLS_MISSING)?;
    let listed = rest.split(" not in ").next().unwrap_or(rest);
    let names: Vec<String> = listed
        .split([',', ' '])
        .map(str::trim)
        .filter(|name| {
            name.len() > 4
                && name.len() <= 64
                && name.to_ascii_lowercase().ends_with(".dll")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
        .take(12)
        .map(str::to_owned)
        .collect();
    (!names.is_empty()).then_some(names)
}

/// What the launcher knows about the start whose output [`from_log_in`] reads.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LogContext {
    /// The start's switches are the ones the project's own play script sets (its preset,
    /// unchanged by the player), so clearing them is not the advice.
    pub(crate) script_switches: bool,
    /// The Agility SDK files beside the program are in place and checked, and the program
    /// exports the symbols that make the D3D12 loader use them ([`agility_ready`]). A
    /// refusal then does not come from a missing runtime, and copying the files again
    /// cannot help (#344).
    pub(crate) agility_in_place: bool,
    /// Which runtime ran and how it was started: what the commit fix ([`FIX_COMMIT_MEMORY`]) and
    /// the device fix ([`FIX_GRAPHICS_DEVICE`]) reach on it, so each runtime is told only what
    /// it gets (#378, #387, #444, #448).
    pub(crate) commit_fix: CommitFix,
    /// The start went through larp's launch profile (launch_profile.rs). Also set by
    /// [`preflight`], from the program's name.
    pub(crate) larp: bool,
    /// The PC has an NVIDIA graphics card.
    pub(crate) nvidia: bool,
}

/// What Fix and verify's commit fix ([`FIX_COMMIT_MEMORY`]: Series S and the memory saver)
/// changes for the build that ran, so the advice names only what it does (#444). The device
/// advice reads it too (#448), with [`LogContext::larp`] for larp among [`CommitFix::SeriesS`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CommitFix {
    /// Started with `run` and the memory saver's switches (VIctory-LITE's code reads them):
    /// Series S and those switches. Also what is said when the start is not known.
    #[default]
    Run,
    /// VIctory-NVIDIA through its own `victory play`: Series S, and two pipeline workers
    /// (`VICTORY_PIPELINE_WORKERS=2`) instead of up to eight.
    VictoryNvidia,
    /// Darner (`darner.exe`): Series S, and `VICTORY_PIPELINE_WORKERS=2`, which Darner reads as
    /// `DARNER_PIPELINE_WORKERS` (JustNowaa/JustCity `crates/darner-core/src/renamed.rs`) in
    /// place of three quarters of the processor's threads
    /// (`crates/darner-gpu/src/pipeline/make.rs`, `worker_count_for`). A console saved in its
    /// F1 menu still wins over Series S.
    Darner,
    /// Series S only: larp's launch profile passes only `LARP_` switches, and ReVIctory or a
    /// wrapper started with `run --game-dir` read none of the memory saver's.
    SeriesS,
    /// Nothing: a standalone program started bare takes neither the console nor the switches.
    Nothing,
}

/// What a line says when the graphics device went away (removed, reset or hung).
pub(crate) const DEVICE_REMOVED_TOKENS: &[&str] = &[
    "DXGI_ERROR_DEVICE_REMOVED",
    "0x887A0005",
    "0x887A0007",
    // Rust writes an exit code in lower case: "ended with exit code: 0x887a0005" (#400).
    "0x887a0005",
    "0x887a0007",
    "device removed",
];

/// Whether `line` is VIctory-NVIDIA's title memory refused for want of room in the title's
/// address window (Windows error 8): the reservation refused, or its commit failed. Its
/// "no room at first" warning alone is not: the runtime may still find room after it.
fn title_window_refused(line: &str) -> bool {
    line.contains("os error 8")
        && (line.contains("XMemVirtualAlloc refused")
            || line.contains("victory_hle::modules::xmem")
                && line.contains("committing virtual memory failed"))
}

/// The exception code in the game's crash reporter line (`VIctory: unhandled exception
/// 0xe06d7363 at ...`), lower case.
fn exception_code(line: &str) -> Option<String> {
    let rest = UNHANDLED_EXCEPTION_TOKENS
        .iter()
        .find_map(|token| line.split_once(token).map(|(_, rest)| rest))?;
    let word = rest.split_whitespace().next()?;
    let hex = word
        .strip_prefix("0x")
        .or_else(|| word.strip_prefix("0X"))?;
    (!hex.is_empty() && hex.len() <= 8 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("0x{}", hex.to_ascii_lowercase()))
}

/// What the exception `code` says, in a sentence for the player.
fn exception_meaning(code: Option<&str>) -> String {
    match code {
        Some("0x80000003") => {
            "The game's code hit exception 0x80000003, a breakpoint trap: it stopped itself on a check that failed, and closed.".to_string()
        }
        Some("0xe06d7363") => {
            "The game's code hit exception 0xe06d7363, a C++ exception that nothing caught, and closed. It often comes from a program file the game loads that is missing or does not fit, such as the D3D12 Agility SDK or the Visual C++ runtime.".to_string()
        }
        Some("0xc0000005") => {
            "The game's code hit exception 0xc0000005, an access violation: it used memory it does not own, and closed.".to_string()
        }
        Some(code) => format!("The game's code hit exception {code} and closed."),
        None => "The game's code hit an exception and closed.".to_string(),
    }
}

/// Problems the game's own output shows, read after it stopped.
#[cfg(test)]
pub(crate) fn from_log<S: AsRef<str>>(lines: &[S]) -> Vec<Finding> {
    from_log_in(lines, LogContext::default())
}

/// [`from_log`] for a start the launcher knows more about.
pub(crate) fn from_log_in<S: AsRef<str>>(lines: &[S], context: LogContext) -> Vec<Finding> {
    from_log_ids_in(lines, context)
        .into_iter()
        .map(|(_, finding)| finding)
        .collect()
}

/// [`from_log`], each finding with its `LOG_*` id.
pub(crate) fn from_log_ids<S: AsRef<str>>(lines: &[S]) -> Vec<(&'static str, Finding)> {
    from_log_ids_in(lines, LogContext::default())
}

/// [`from_log_in`], each finding with its `LOG_*` id.
fn from_log_ids_in<S: AsRef<str>>(
    lines: &[S],
    context: LogContext,
) -> Vec<(&'static str, Finding)> {
    let has = |needles: &[&str]| {
        lines
            .iter()
            .any(|line| needles.iter().any(|needle| line.as_ref().contains(needle)))
    };
    let mut found = Vec::new();
    // "root signature refused" and "Unsupported bit-flag set" come from a D3D12 root
    // signature that asks for flags only the Agility SDK runtime knows, so the game
    // is running on the inbox runtime.
    if cfg!(windows)
        && has(&[
            "Agility SDK runtime missing",
            "0x887E0003",
            "0x887A002D",
            "root signature refused",
            "Unsupported bit-flag set",
        ])
    {
        let finding = if context.agility_in_place {
            // #344: the files were copied and checked before this start and the program asks
            // for them, yet the root signature was still refused. What is left is the video
            // driver (shader model 6.6 heaps) or a Windows too old to load the SDK.
            Finding {
                title: "The game still could not use the D3D12 features it needs.".to_string(),
                detail: "The D3D12 Agility SDK files beside the program are in place and checked, so copying them again does not help. The video driver (or an old Windows 10) refused a feature the game asks for: shader model 6.6 resource heaps. The maker's driver page is opened: install the newest driver it offers, run Windows Update, then Play again.".to_string(),
                fix: Some(FIX_DRIVER_PAGE),
                heavy: true,
                data: None,
                advice: None,
            }
        } else {
            Finding {
                title: "The game could not load the D3D12 Agility SDK.".to_string(),
                detail: "Fix and verify installs and checks the files the project needs, then Play again after it passes.".to_string(),
                fix: Some(FIX_AGILITY),
                heavy: false,
                data: None,
                advice: None,
            }
        };
        found.push((LOG_AGILITY_RUNTIME, finding));
    }
    // Shader model 6.6 needs D3D12 features the Windows 10 inbox runtime may not have. The
    // Agility SDK carries them, so the same fix applies on Windows 10 as on Windows 11.
    if has(&[
        "shader model 6.6 is not supported",
        "shader model 6.6 not supported",
        "shader model 6.6 unsupported",
        "SM 6.6 is not supported",
    ]) {
        found.push((LOG_SHADER_MODEL, Finding {
            title: "This PC's D3D12 runtime does not support shader model 6.6.".to_string(),
            detail: "On Windows 10 the inbox Direct3D 12 runtime may be too old. Fix and verify installs the D3D12 Agility SDK beside the program, which provides shader model 6.6; the program must load it (its build must export D3D12SDKVersion and D3D12SDKPath). The GPU driver must support shader model 6.6 too: update it if Fix and verify still reports this.".to_string(),
            fix: Some(FIX_AGILITY),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // The game's loader cannot read its program: the file is damaged or is not the game.
    if has(&["malformed image"]) {
        found.push((LOG_MALFORMED_IMAGE, Finding {
            title: "The game's program could not be loaded (malformed image).".to_string(),
            detail: "The game's loader found a file it could not read as a program. Copy the game files again from your own copy into the game folder, then press Play. A file of another kind under the game's name also causes this.".to_string(),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // The build was given the game's program and could not open it (#320: vesper's
    // "Error: reading …\game_scarlett_master.exe", caused by "cannot find the file", os
    // error 2, or the path, os error 3). The code is the same in every language of Windows.
    let reads_game = lines.iter().any(|line| {
        let line = line.as_ref().to_ascii_lowercase();
        line.contains("reading") && line.contains(crate::launcher::EXE_NAME)
    });
    if reads_game && has(&["(os error 2)", "(os error 3)"]) {
        found.push((LOG_GAME_PROGRAM_NOT_FOUND, Finding {
            title: msg_str!("The build could not find the game's program.").to_string(),
            detail: msg_str!("It was started with game_scarlett_master.exe from the game folder chosen in Settings, and Windows answered that the file is not there. Choose the folder that holds game_scarlett_master.exe (your own copy of the game files) and check that its drive is connected, or press Fix and verify to search the drives for it. Then press Play.").to_string(),
            fix: Some(FIX_GAME_FILES),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // KLBF Lab (v26.11.9 on) refuses a `run` its own launcher did not start, by its author's
    // choice. The launcher respects that and does not start it as its own launcher would.
    if has(&["starts only from its own launcher"]) {
        found.push((LOG_OWN_LAUNCHER, Finding {
            title: "This build starts only from its own launcher.".to_string(),
            detail: "Its author made it refuse other launchers, so VILauncher can build it and prepare its shaders but cannot start the game. Start it from the launcher that comes with it (for KLBF Lab: KLBF Lab.exe from its release, or play.ps1 in its folder).".to_string(),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // VIctory-NVIDIA v2026.11.29.01 reserves the title's memory under a 2^37 cap
    // (crates/victory-hle/src/modules/xmem.rs, TITLE_TOP_BITS) that runs out on some PCs: the
    // reservation is refused with Windows error 8 and the title stops on 0x80000003 at the start
    // (upstream issues #2081, #2112, #2141, #2150, #2167; PR #2133 fixes it). RAM and the page
    // file are fine there, and the release before starts. The Windows text is in the player's
    // language, so the English token and the error number are matched.
    // The same window also fills up while playing: Series X with DLSS upscaling asks the most of
    // it, and a later allocation is refused (`XMemVirtualAlloc refused`, a 0x80000003 stop) or
    // its commit fails (`committing virtual memory failed`, a C++ exception 0xe06d7363). Series
    // S, or DLSS off, leaves room. Told apart from the start by frames having been shown.
    // Other forks (Darner) log the same lines, and the log does not say which project ran, so
    // the text names no project.
    let xmem = lines.iter().any(|line| title_window_refused(line.as_ref()));
    if xmem {
        let playing = has(&["frame presented", "victory_gpu::frame_times"]);
        let (title, detail) = if playing {
            (
                msg_str!("The game ran out of the memory range this build keeps for it."),
                msg_str!("It is not your RAM or page file: this build keeps the game's memory in an address range that can fill up while playing, soonest on Series X with DLSS on. Until a release fixes it, set Console profile to Series S in the project's graphics settings, or turn DLSS off in the game's F1 menu, or use Restore previous build on the project."),
            )
        } else {
            (
                msg_str!("This build could not reserve the game's memory at the start."),
                msg_str!("It is not your RAM or page file: this build reserves the game's memory in an address range that runs out on some PCs. Use Restore previous build on the project (an earlier release may start), or update when a newer one is out."),
            )
        };
        found.push((
            LOG_XMEM_RESERVE,
            Finding {
                title: title.to_string(),
                detail: detail.to_string(),
                fix: None,
                heavy: false,
                data: None,
                advice: None,
            },
        ));
    }
    // VIctory-NVIDIA's memory guard puts a driver compile off when it would leave Windows'
    // commit (RAM and page file together) under its floor, and the driver refuses one with
    // 0x8007000E when there is none: then the PC is short, not the card, and the refused
    // pipelines stay unmade, their draws missing (freezes, a black picture).
    // The guard's line alone is a compile put off and made later; with a refusal, or an
    // allocation that found no commit left (the runtime's abort), the PC ran short.
    let refused = has(&["out of memory", "0x8007000E", "0x8007000e"]);
    let commit =
        has(&["left to commit"]) || refused && has(&["the commit left would fall under its floor"]);
    let device_removed = has(DEVICE_REMOVED_TOKENS);
    // The game's own crash reporter prints this when its code stops on an exception before
    // or while the title starts: VIctory and its forks as `VIctory:`, Leonida Continued as
    // `Leonida:` (its loader's crash.rs; #318, #332 stopped on 0x80000003 unnamed). The usual
    // cause is an experimental switch, but not when the reservation above is why, and not
    // when memory ran out or the graphics device went away first: the exception follows
    // from that, and clearing the switches does not help (#329).
    // larp's crash reporter names where in the title's image it stopped, and its makers
    // documented what the common places mean: that advice is better than the switches'.
    let larp_crash = lines
        .iter()
        .filter_map(|line| larp_crash_offset(line.as_ref()))
        .find_map(|offset| larp_crash(&offset));
    if let Some((title, detail)) = larp_crash {
        found.push((
            LOG_LARP_CRASH,
            Finding {
                title: title.to_string(),
                detail: detail.to_string(),
                fix: None,
                heavy: false,
                data: None,
                advice: None,
            },
        ));
    }
    // larp stops on purpose (0xC0000409) when it cannot keep a host copy of the water's
    // render target: the wrong graphics chip, or a card whose memory is full.
    if has(&["WaterTarget: no host copy"]) {
        found.push((LOG_LARP_WATER_TARGET, Finding {
            title: msg_str!("The game could not keep its water picture in memory.").to_string(),
            detail: msg_str!("It stopped (WaterTarget: no host copy) because it ran on the wrong graphics chip or the card's memory was full. On a laptop or a PC with integrated graphics, set larp.exe to High performance in Windows Settings, System, Display, Graphics. With 6 to 8 GB of video memory, set Console profile to Series S and turn on Lower stream budget. Let Windows manage the page file size too (System, About, Advanced system settings, Performance, Virtual memory).").to_string(),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // larp says so when `LARP_FSR_PATH` names no folder with AMD's loader (VILauncher Plus).
    // Vesper says the same in its own words when no FidelityFX folder was given to it.
    if has(&[
        "FSR not there",
        "PC FidelityFX requires amd_fidelityfx_upscaler_dx12.dll",
    ]) {
        found.push((LOG_LARP_FSR, Finding {
            title: msg_str!("The game started without AMD FSR.").to_string(),
            detail: msg_str!("Its log says FSR is not there, so FSR upscaling and FSR frame generation were off. Fix and verify downloads AMD's FidelityFX files and checks them; Play again after it passes.").to_string(),
            fix: Some(FIX_FSR),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // larp's DLSS found no model folder: NVIDIA's files were not given to it. larp says this
    // only after NVIDIA's driver started NGX, so only on an NVIDIA card.
    if has(&["model folder none: LARP_DLSS_PATH unset"]) {
        found.push((LOG_LARP_DLSS, Finding {
            title: msg_str!("The game started without NVIDIA DLSS.").to_string(),
            detail: msg_str!("Its log says DLSS found no model folder, so DLSS upscaling and DLSS frame generation were off. Fix and verify downloads NVIDIA's files and checks their signature; Play again after it passes.").to_string(),
            fix: Some(FIX_NVIDIA),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // larp translates every shader again when its cache was made by other translator sources:
    // the first start of a build or version, which players take for a hang.
    if has(&["translates every shader again"]) {
        found.push((LOG_LARP_FIRST_RUN, Finding {
            title: msg_str!("The first start of this version translates every shader.").to_string(),
            detail: msg_str!("The game prepares its shaders before it plays: 30 to 60 minutes with a still or black picture and stutters. Leave it running until it finishes; later starts take about a minute.").to_string(),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    if !xmem && larp_crash.is_none() && has(UNHANDLED_EXCEPTION_TOKENS) {
        // #364, #366: the code is the one the reporter printed (0xe06d7363 there), not an
        // example of another.
        let code = lines.iter().find_map(|line| exception_code(line.as_ref()));
        let what = exception_meaning(code.as_deref());
        // A D3D12 runtime the game could not use makes it throw (0xe06d7363) as it starts.
        let agility = found.iter().any(|(id, _)| *id == LOG_AGILITY_RUNTIME);
        let advice = if commit || refused || device_removed || agility {
            "It followed the problem named with it here (memory running out, the graphics driver stopping, or the D3D12 runtime), so the launch switches are not the cause: leave them as they are and follow the advice for that problem. If it still stops after that, send the report: it has the exception and the game's crash files."
        } else if context.script_switches {
            "Its switches are the ones the project's own play script sets, so leave them: send the report to the project's maker. It has the exception and the game's crash files."
        } else {
            "Open Launch options and clear the extra switches, then Play again. If it still stops, send the report: it has the exception and the game's crash files."
        };
        let detail = format!("{what} {advice}");
        found.push((
            LOG_UNHANDLED_EXCEPTION,
            Finding {
                title: "The game stopped with an unhandled exception.".to_string(),
                detail: detail.to_string(),
                fix: None,
                heavy: false,
                data: None,
                advice: None,
            },
        ));
    }
    // AMD's driver compiles the game's shaders with amdxc64.dll, which crashes on some of
    // them on RX 9060 XT and RX 9070 cards (larpcity/larp's troubleshooting, section 2B).
    if lines.iter().any(|line| amd_compiler_frame(line.as_ref())) {
        found.push((LOG_AMD_COMPILER, Finding {
            title: msg_str!("The AMD graphics driver's shader compiler (amdxc64.dll) crashed.").to_string(),
            detail: msg_str!("It crashed while compiling one of the game's shaders, which is known on Radeon RX 9060 XT and RX 9070 cards. Install the newest AMD driver, and play a build made for AMD cards (larp's AMD release, or larp-amd); then press Clear shader cache, so no shader compiled before is fed to the driver again. If one shader still crashes it, the build's LARP_LEAVE_OUT switch can skip it by its hash.").to_string(),
            fix: Some(FIX_DRIVER_PAGE),
            heavy: true,
            data: None,
            advice: None,
        }));
    }
    // Vesper names the title's own DLLs it found neither beside the program nor in itself
    // (#327): the game copy is partial. Only Vesper says so; VIctory runs without some of
    // them (XboxBvhBuilder.dll), so they are not required game files for every project.
    if let Some(names) = lines
        .iter()
        .find_map(|line| missing_title_dlls(line.as_ref()))
    {
        found.push((LOG_TITLE_DLLS, Finding {
            title: "The game copy is incomplete: some of its own files are missing.".to_string(),
            detail: format!(
                "The game's own files {} are not next to its program, so it stops at the start. Copy every file of your game package into the game folder, next to the game's program (not only the .rpf archives), then Play again. The launcher cannot download them.",
                names.join(", ")
            ),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // NVIDIA's driver gives a D3D12 program a 512 MB shader heap, which larp fills right after
    // the loading screen; larp's own `nv-profile` raises it (larpcity/larp,
    // docs/troubleshooting-and-crashes.md, 2A).
    if device_removed && context.larp && context.nvidia {
        found.push((LOG_NVIDIA_SHADER_HEAP, Finding {
            title: msg_str!("NVIDIA's shader heap may be too small for larp.").to_string(),
            detail: msg_str!("NVIDIA's driver gives a D3D12 program 512 MB for shaders, and larp fills it right after the loading screen, which ends in a lost graphics device (0x887A0005). Open PowerShell as administrator in the build's folder and run .\\larp.exe nv-profile --mb 2048 (--mb 1024 on a card with 8 to 10 GB), then Play again. .\\larp.exe nv-profile alone shows the setting.").to_string(),
            fix: None,
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    if device_removed {
        // What Fix and verify's device fix ([`FIX_GRAPHICS_DEVICE`]: Series S, a lower render
        // scale and the 8 GB card fix) reaches on the build that ran, so each is told only that
        // (#448: larp was told about the render scale and the memory fixes, which it never reads).
        let (detail, fix) = match context.commit_fix {
            CommitFix::Run => (
                msg_str!("Fix and verify turns on Series S and the 8 GB graphics card fix (smaller textures, grey in place of missing ones) and lowers the render scale a step. With Keep the game's own settings on, the render scale is left to the game."),
                Some(FIX_GRAPHICS_DEVICE),
            ),
            // `victory play` is given `--series-s` and the switches as `--set`, never the render
            // scale (native_nvidia_command).
            CommitFix::VictoryNvidia => (
                msg_str!("Fix and verify turns on Series S and the 8 GB graphics card fix (smaller textures, grey in place of missing ones). The launcher's render scale does not reach VIctory-NVIDIA started through its own play."),
                Some(FIX_GRAPHICS_DEVICE),
            ),
            // Darner reads no render scale, texture drop or null colour switch under either name
            // (JustNowaa/JustCity, `DARNER_` names in its crates).
            CommitFix::Darner => (
                msg_str!("Fix and verify turns on Series S, which asks the card for less memory; a console saved in Darner's F1 menu still wins over it. Darner reads neither the launcher's render scale nor the 8 GB graphics card fix."),
                Some(FIX_GRAPHICS_DEVICE),
            ),
            // larp's guide for 0x887A0005: "AMD / Low VRAM: Use series-s.cmd, lower
            // stream_budget, delete Larp\cache" (larpcity/larp,
            // docs/troubleshooting-and-crashes.md, section 1). Its profile passes only `LARP_`
            // switches and the console, never the render scale or the texture switches.
            CommitFix::SeriesS if context.larp => (
                msg_str!("Fix and verify turns on Series S and, on a card with 10 GB of video memory or less, larp's Lower stream budget, as larp's troubleshooting guide gives for this error. The launcher's render scale and 8 GB graphics card fix do not reach larp."),
                Some(FIX_GRAPHICS_DEVICE),
            ),
            // ReVIctory's render scale is the Series X upscaler's (ReTerryDavis/ReVIctory,
            // crates/victory-loader/src/resolution.rs), and Vesper reads only `VESPER_` switches.
            CommitFix::SeriesS => (
                msg_str!("Fix and verify turns on Series S, which asks the card for less memory. This build reads neither the launcher's render scale nor the 8 GB graphics card fix."),
                Some(FIX_GRAPHICS_DEVICE),
            ),
            CommitFix::Nothing => (
                msg_str!("No launcher setting reaches this program, so Fix and verify has nothing to change here. Install the newest video driver, then Play again."),
                None,
            ),
        };
        found.push((
            LOG_DEVICE_REMOVED,
            Finding {
                title: msg_str!("The graphics driver stopped responding.").to_string(),
                detail: detail.to_string(),
                fix,
                heavy: false,
                data: None,
                advice: None,
            },
        ));
        // Heavy: left out of the quick fixes before Play, so only Fix and verify opens it.
        found.push((
            LOG_DEVICE_REMOVED,
            Finding {
                title: msg_str!("The video driver may be behind.").to_string(),
                detail: msg_str!("Fix and verify opens the maker's driver page; install what it offers, then Play again.").to_string(),
                fix: Some(FIX_DRIVER_PAGE),
                heavy: true,
                data: None,
                advice: None,
            },
        ));
    }
    if commit || refused {
        let (id, title, detail, fix) = if commit {
            (
                LOG_COMMIT_MEMORY,
                msg_str!("Windows ran short of memory for the game (RAM and page file)."),
                match context.commit_fix {
                    CommitFix::VictoryNvidia => msg_str!("The game asked Windows for more memory than RAM and the page file left, so shader pipelines were refused and their draws went missing. Close other programs, and let Windows manage the page file size (System, About, Advanced system settings, Performance, Virtual memory), then restart. Fix and verify turns on Series S and the memory saver, which on VIctory-NVIDIA started through its own play prepares two shaders at a time instead of up to eight. It leaves the render scale and output as they are: those are for the card's memory."),
                    CommitFix::Darner => msg_str!("The game asked Windows for more memory than RAM and the page file left, so shader pipelines were refused and their draws went missing. Close other programs, and let Windows manage the page file size (System, About, Advanced system settings, Performance, Virtual memory), then restart. Fix and verify turns on Series S and the memory saver, which on Darner prepares two shaders at a time instead of as many as three quarters of the processor's threads. It leaves the render scale and output as they are: those are for the card's memory. A console saved in Darner's F1 menu still wins over Series S."),
                    CommitFix::SeriesS => msg_str!("The game asked Windows for more memory than RAM and the page file left, so shader pipelines were refused and their draws went missing. Close other programs, and let Windows manage the page file size (System, About, Advanced system settings, Performance, Virtual memory), then restart. Fix and verify turns on Series S, which asks Windows for less memory; the memory saver does not reach this build. It leaves the render scale and output as they are: those are for the card's memory."),
                    CommitFix::Nothing => msg_str!("The game asked Windows for more memory than RAM and the page file left, so shader pipelines were refused and their draws went missing. Close other programs, and let Windows manage the page file size (System, About, Advanced system settings, Performance, Virtual memory), then restart. No launcher setting changes how this build uses memory, so Fix and verify has nothing to repair here."),
                    CommitFix::Run => msg_str!("The game asked Windows for more memory than RAM and the page file left, so shader pipelines were refused and their draws went missing. Close other programs, and let Windows manage the page file size (System, About, Advanced system settings, Performance, Virtual memory), then restart. Fix and verify turns on Series S and the memory saver, which ask Windows for less memory. It leaves the render scale and output as they are: those are for the card's memory."),
                },
                // Nothing to repair: the advice is the page file and other programs, and the
                // log does not say "It is repaired automatically before the next Play".
                (context.commit_fix != CommitFix::Nothing).then_some(FIX_COMMIT_MEMORY),
            )
        } else {
            (
                LOG_OUT_OF_MEMORY,
                "The game ran out of memory.",
                "Fix and verify lowers the render scale, turns on the texture fix and the memory saver, and lowers an output above 1080p to 1080p.",
                Some(FIX_GRAPHICS_MEMORY),
            )
        };
        found.push((
            id,
            Finding {
                title: title.to_string(),
                detail: detail.to_string(),
                fix,
                heavy: false,
                data: None,
                advice: None,
            },
        ));
    }
    // #370: the loader could not map the game's program image it built into the cache folder
    // (Windows error 998, "image has no relocations; its preferred base may be taken"). The
    // file may be damaged, or another program holds that address in the game's process (an
    // overlay or a tool that hooks into games). Deleting the image makes the next Play write it
    // again; a restart frees the address when another program held it.
    if lines.iter().any(|line| cached_image_refused(line.as_ref())) {
        found.push((LOG_IMAGE_LOAD, Finding {
            title: msg_str!("The game could not load its program image from the cache.").to_string(),
            detail: msg_str!("Windows refused to load the game's program file that the build keeps in the project's cache folder. The file may be damaged, or another program may hold the memory it needs. Fix and verify deletes that file (the shader cache stays), and the next Play makes it again. If it happens again, close overlays and programs that hook into games, restart the PC, then Play again.").to_string(),
            fix: Some(FIX_IMAGE_CACHE),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    // These must stay specific to real cache-read failures: the game logs a benign
    // "host pipeline library saved ..." line on every run, so a bare "pipeline library"
    // would delete the shader cache before every Play.
    if has(&[
        "pipelines.rejected",
        "host-pipelines.rejected",
        "pipeline library rejected",
        "pipeline cache rejected",
        "shader cache rejected",
        "corrupt",
        "failed to read the cache",
    ]) {
        found.push((LOG_CACHE_REJECTED, Finding {
            title: "The shader or pipeline cache could not be read.".to_string(),
            detail: "Fix and verify deletes the project's cache folder and checks that it is gone; the next Play fills it again.".to_string(),
            fix: Some(FIX_CACHE),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    if cfg!(target_os = "macos")
        && has(&[
            "cannot be opened because the developer cannot be verified",
            "is damaged and can't be opened",
            "Bad CPU type in executable",
        ])
    {
        found.push((LOG_MACOS_BLOCKED, Finding {
            title: "macOS refused to start the build.".to_string(),
            detail: "Gatekeeper blocked an unsigned program, or the build is for another processor. Fix and verify clears the quarantine flag; Bad CPU means a build made for Intel only (or Apple silicon only)."
                .to_string(),
            fix: Some(FIX_QUARANTINE),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    if has(&[
        "Access is denied",
        "permission denied",
        "os error 5",
        "os error 13",
        "Permission denied (os error 13)",
    ]) {
        found.push((LOG_PERMISSIONS, Finding {
            title: "A file or folder could not be written.".to_string(),
            detail: "Fix and verify clears read-only flags and proves the saves and cache folders writable.".to_string(),
            fix: Some(FIX_PERMISSIONS),
            heavy: false,
            data: None,
            advice: None,
        }));
    }
    found
}

/// Applies the fix `id` to the game at `exe`, then checks it. Returns what was done.
#[cfg(test)]
pub(crate) fn fix(id: &str, exe: &Path, repo: &Path, cache: &Path) -> Result<String, String> {
    fix_logging(id, exe, repo, cache, &|_| {})
}

/// Applies the fix `id` and reports each check in `log`.
pub(crate) fn fix_logging(
    id: &str,
    exe: &Path,
    repo: &Path,
    cache: &Path,
    log: &dyn Fn(String),
) -> Result<String, String> {
    match id {
        FIX_AGILITY => fix_agility(exe, repo, cache, log),
        FIX_FSR => crate::fsr_files::ensure(log)
            .map(|dir| format!("AMD FidelityFX files checked in {}", dir.display())),
        FIX_NVIDIA => crate::streamline::fetch_now(log),
        _ => Err(format!("There is no file fix called {id}.")),
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_crash_in_amds_shader_compiler_is_named() {
        // #418: larp-amd on an RX 9060 XT.
        let log = ["  #21 amdxc64.dll+0x63114d", "  #28 D3D12Core.dll+0x10af92"];
        let found = from_log_ids(&log);
        assert!(found.iter().any(|(id, _)| *id == LOG_AMD_COMPILER));
        assert!(LOG_AMD_COMPILER.len() <= 64);
        assert!(from_log_ids(&["Loaded amdxc64.dll"])
            .iter()
            .all(|(id, _)| *id != LOG_AMD_COMPILER));
    }

    /// A game that lost its graphics device and said so only by its exit code (#400) still
    /// gets the device-removed finding.
    #[test]
    fn a_device_removed_exit_code_alone_is_found() {
        let lines =
            [r#"ERROR: "<private>\target\x\release\victory.exe" ended with exit code: 0x887a0005"#];
        assert!(from_log_ids(&lines)
            .iter()
            .any(|(id, _)| *id == LOG_DEVICE_REMOVED));
    }

    fn temp(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("vilauncher-diagnose-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// A minimal 64-bit Windows program with one section that exports `name` as a u32 `value`.
    fn program_exporting(name: &str, value: u32) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        let put16 =
            |b: &mut Vec<u8>, at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let put32 =
            |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        b[0..2].copy_from_slice(b"MZ");
        put32(&mut b, 0x3c, 0x40);
        b[0x40..0x44].copy_from_slice(b"PE\0\0");
        put16(&mut b, 0x44, 0x8664);
        put16(&mut b, 0x46, 1); // one section
        put16(&mut b, 0x44 + 16, 240); // optional header size
        put16(&mut b, 0x58, 0x20b); // PE32+
        put32(&mut b, 0x58 + 112, 0x1000); // export directory
        put32(&mut b, 0x58 + 116, 0x90);
        let section = 0x58 + 240;
        b[section..section + 5].copy_from_slice(b".data");
        put32(&mut b, section + 8, 0x200);
        put32(&mut b, section + 12, 0x1000);
        put32(&mut b, section + 16, 0x200);
        put32(&mut b, section + 20, 0x200);
        // Export directory at 0x1000 (file 0x200): one name.
        put32(&mut b, 0x200 + 24, 1);
        put32(&mut b, 0x200 + 28, 0x1040);
        put32(&mut b, 0x200 + 32, 0x1050);
        put32(&mut b, 0x200 + 36, 0x1060);
        put32(&mut b, 0x240, 0x1080); // function 0
        put32(&mut b, 0x250, 0x1070); // name 0
        put16(&mut b, 0x260, 0); // ordinal 0
        b[0x270..0x270 + name.len()].copy_from_slice(name.as_bytes());
        put32(&mut b, 0x280, value);
        b
    }

    #[test]
    fn agility_follows_the_sdk_version_the_program_exports() {
        let program = program_exporting("D3D12SDKVersion", 614);
        assert_eq!(pe_export_u32(&program, "D3D12SDKVersion"), Some(614));
        assert_eq!(pe_export_u32(&program, "D3D12SDKPath"), None);
        assert_eq!(pe_export_u32(b"MZ not a program", "D3D12SDKVersion"), None);
        assert_eq!(
            pe_export_u32(
                &program_exporting("D3D12SDKVersionX", 614),
                "D3D12SDKVersion"
            ),
            None
        );

        let root = temp("sdk-version");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let exe = root.join("vesper.exe");
        // #269: vesper exports 614; 1.620's files are not loaded for it.
        std::fs::write(&exe, &program).unwrap();
        let agility = agility_for_exe(&exe, &repo);
        assert_eq!(
            agility[0].1[0],
            AGILITY_BY_SDK.iter().find(|e| e.0 == 614).unwrap().2
        );
        assert_eq!(known_package(&agility), Some("1.614.1"));
        // An SDK version the launcher has no files for, and a program that exports none, keep
        // the pinned package.
        std::fs::write(&exe, program_exporting("D3D12SDKVersion", 9)).unwrap();
        assert_eq!(
            known_package(&agility_for_exe(&exe, &repo)),
            Some(PINNED_PACKAGE)
        );
        std::fs::write(&exe, b"MZ").unwrap();
        assert_eq!(agility_for_exe(&exe, &repo), agility_for(&repo));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_pinned_package_is_the_table_entry_of_its_sdk_version() {
        let (_, package, core, layers) = AGILITY_BY_SDK.iter().find(|e| e.0 == 620).unwrap();
        assert_eq!(*package, PINNED_PACKAGE);
        assert_eq!(*core, AGILITY_PINNED[0].1);
        assert_eq!(*layers, AGILITY_PINNED[1].1);
        for (sdk, package, ..) in AGILITY_BY_SDK {
            assert!(package.starts_with(&format!("1.{sdk}.")), "{package}");
        }
    }

    #[test]
    fn agility_files_left_under_build_are_fixed_and_checked() {
        let root = temp("build");
        let exe = root.join("diag").join("victory.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        // Not the real Microsoft files, so the build's copy must not be used as-is.
        let source = root
            .join("diag")
            .join("build")
            .join("victory-1")
            .join("out")
            .join("D3D12");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("D3D12Core.dll"), b"core").unwrap();
        std::fs::write(source.join("d3d12SDKLayers.dll"), b"layers").unwrap();

        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let check = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &repo,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &[],
            switches: "",
            installed: true,
            game_ok: true,
            unplugged: false,
            slow: false,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        let findings = preflight(&check);
        assert_eq!(findings.len(), 1);
        // On macOS the same build first trips the missing execute bit; the
        // Agility check is a Windows one.
        assert_eq!(
            findings[0].fix,
            Some(if cfg!(windows) {
                FIX_AGILITY
            } else {
                FIX_EXEC_BIT
            })
        );
        // The build's files are not the real Microsoft ones, so the fix falls back
        // to Microsoft's package (this needs the network).
        if cfg!(windows) {
            if let Err(error) = fix(FIX_AGILITY, &exe, &repo, &root.join("cache")) {
                eprintln!("network fix skipped: {error}");
            }
            assert!(agility_ok(exe.parent().unwrap(), &agility_for(&repo)));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_project_naming_its_package_is_read() {
        let root = temp("project");
        std::fs::write(
            root.join("build.rs"),
            r#"
            ("D3D12Core.dll", "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0"),
            ("d3d12SDKLayers.dll", "3140822f550003d322b0a0681e0c40af7364c561296a1d7eeb96b3258c9cd32d"),
            "#,
        )
        .unwrap();
        let agility = agility_for(&root);
        assert_eq!(agility.len(), 2);
        assert_eq!(agility[0].1, vec![AGILITY_PINNED[0].1.to_string()]);
        assert_eq!(agility[1].1, vec![AGILITY_PINNED[1].1.to_string()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_package_hash_beside_the_file_hash_does_not_hide_it() {
        // A project's fetch script often names both its package's SHA-256 and the
        // DLL's, with a comment that mentions the DLL on the line above. The package
        // hash must not be mistaken for the file's: every hash near the name is a
        // candidate, so the real one is still found.
        let root = temp("two-hashes");
        let package = "9880aa91602dd51dd6cf7911a2bca7a2323513b15338573cde014b3356eeaff2";
        let core = "8a23d826b25b4329522ff451cb52b7f2b34d7f2913cfeb878371ce8bd765fe2d";
        std::fs::write(
            root.join("get-d3d12.ps1"),
            format!(
                "# The SHA-256 of the copies tested (D3D12Core.dll 1.614.1.0).\n\
                 $package = '{package}'\n\
                 $core = '{core}'\n"
            ),
        )
        .unwrap();
        let agility = agility_for(&root);
        // Only the file the project named, with both hashes kept as candidates.
        assert_eq!(agility.len(), 1);
        assert_eq!(agility[0].0, "D3D12Core.dll");
        assert!(agility[0].1.contains(&core.to_string()));
        assert!(agility[0].1.contains(&package.to_string()));
        // A file whose hash is the second candidate (the file hash) passes the check,
        // though the package hash is listed first; a file matching neither fails.
        let dir = root.join("game");
        std::fs::create_dir_all(dir.join("D3D12")).unwrap();
        let bytes = b"pretend-d3d12core";
        let set = vec![(
            "D3D12Core.dll".to_string(),
            vec![package.to_string(), sha256(bytes)],
        )];
        std::fs::write(dir.join("D3D12").join("D3D12Core.dll"), bytes).unwrap();
        assert!(agility_ok(&dir, &set));
        std::fs::write(dir.join("D3D12").join("D3D12Core.dll"), b"something else").unwrap();
        assert!(!agility_ok(&dir, &set));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_agility_versions_near_the_package_are_read() {
        // A package version on a line that names the package or a DLL is a candidate; a
        // file version's fourth part is dropped, and unrelated numbers are ignored.
        assert_eq!(
            versions_in("Microsoft.Direct3D.D3D12 1.614.1, D3D12Core.dll 1.614.1.0"),
            vec!["1.614.1"]
        );
        assert_eq!(
            versions_in("param([string]$Version = '1.620.2')"),
            vec!["1.620.2"]
        );
        assert!(versions_in("Windows 11 22H2 build 22623, D3D12 1.0.0").is_empty());

        let root = temp("versions");
        std::fs::write(
            root.join("get-d3d12.ps1"),
            "param([string]$Version = '1.614.1')\n\
             # Microsoft.Direct3D.D3D12 1.614.1, D3D12Core.dll 1.614.1.0.\n\
             $core = '8a23d826b25b4329522ff451cb52b7f2b34d7f2913cfeb878371ce8bd765fe2d'\n",
        )
        .unwrap();
        // A stray version that names neither the package nor a DLL is not picked up.
        std::fs::write(root.join("notes.txt"), "built against runtime 1.700.0\n").unwrap();
        assert_eq!(pinned_versions(&root), vec!["1.614.1"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn victory_nvidia_fetch_script_is_read_with_its_version_and_dll_hash_first() {
        // scripts/get-d3d12.ps1 of trustno1-coder/VIctory-NVIDIA (df2daaf and later): the
        // DLL's hash must come first after its name, and the package's version must be
        // read so the launcher tries Microsoft's 1.614.1 package before the newest list.
        let root = temp("victory-nvidia");
        std::fs::write(
            root.join("get-d3d12.ps1"),
            "param(\n\
             \x20   [string]$Version = '1.614.1',\n\
             \x20   [string]$To = ''\n\
             )\n\
             # The SHA-256 of the copies tested: D3D12Core.dll 1.614.1.0 first, since launchers take the first hash after\n\
             # that name as the DLL's (VILauncher's \"Fix and verify\" took the package's and then refused every package).\n\
             $core = '8A23D826B25B4329522FF451CB52B7F2B34D7F2913CFEB878371CE8BD765FE2D'\n\
             # The package it comes in, Microsoft.Direct3D.D3D12 1.614.1.\n\
             $package = '9880AA91602DD51DD6CF7911A2BCA7A2323513B15338573CDE014B3356EEAFF2'\n\
             $url = \"https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/$Version/microsoft.direct3d.d3d12.$Version.nupkg\"\n",
        )
        .unwrap();
        assert_eq!(pinned_versions(&root), vec!["1.614.1"]);
        let agility = agility_from_project(&root);
        assert_eq!(agility.len(), 1);
        assert_eq!(agility[0].0, "D3D12Core.dll");
        let core = "8a23d826b25b4329522ff451cb52b7f2b34d7f2913cfeb878371ce8bd765fe2d";
        let package = "9880aa91602dd51dd6cf7911a2bca7a2323513b15338573cde014b3356eeaff2";
        assert_eq!(agility[0].1[0], core);
        assert!(agility[0].1.iter().any(|sha| sha == package));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_version_in_an_msbuild_or_source_file_is_read() {
        // A Visual Studio project names its package in a .csproj or .props file, and a
        // C++ build may name it in a header; neither extension was scanned before.
        let root = temp("msbuild");
        std::fs::write(
            root.join("Game.vcxproj"),
            "<PackageReference Include=\"Microsoft.Direct3D.D3D12\" Version=\"1.616.0\" />\n",
        )
        .unwrap();
        std::fs::write(
            root.join("d3d12.h"),
            "// Microsoft.Direct3D.D3D12 1.617.2 is the one built against.\n",
        )
        .unwrap();
        // A binary-looking file type is still ignored.
        std::fs::write(root.join("art.png"), "Microsoft.Direct3D.D3D12 1.999.0\n").unwrap();
        // The order of the files is not fixed, so compare the set.
        let mut found = pinned_versions(&root);
        found.sort();
        assert_eq!(found, vec!["1.616.0", "1.617.2"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_problem_has_its_own_fix() {
        let root = temp("kinds");
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let log = vec![
            "Agility SDK runtime missing".to_string(),
            "DXGI_ERROR_DEVICE_REMOVED 0x887A0005".to_string(),
            "out of memory 0x8007000E".to_string(),
            "host-pipelines.rejected".to_string(),
            "Access is denied (os error 5)".to_string(),
        ];
        let found = from_log(&log);
        for fix_id in [
            FIX_GRAPHICS_DEVICE,
            FIX_DRIVER_PAGE,
            FIX_GRAPHICS_MEMORY,
            FIX_CACHE,
            FIX_PERMISSIONS,
        ] {
            assert!(
                found.iter().any(|finding| finding.fix == Some(fix_id)),
                "missing {fix_id}"
            );
        }
        // The log is a Windows one; the Agility check stays Windows-only.
        assert_eq!(
            found.iter().any(|f| f.fix == Some(FIX_AGILITY)),
            cfg!(windows)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_benign_pipeline_library_save_does_not_wipe_the_cache() {
        // Logged on every normal run; must not be read as a cache failure.
        let good = vec![
            "INFO victory_gpu::pipeline::library: host pipeline library saved bytes=8076908 made=413 loaded=407".to_string(),
        ];
        assert!(from_log(&good).iter().all(|f| f.fix != Some(FIX_CACHE)));
        // A real rejection still is.
        let bad = vec!["victory_gpu::pipeline::library: pipeline library rejected".to_string()];
        assert!(from_log(&bad).iter().any(|f| f.fix == Some(FIX_CACHE)));
    }

    #[test]
    fn short_commit_is_told_from_a_full_card() {
        // VIctory-NVIDIA v2026.11.29.01 on an RTX 4060 with 16 GB of RAM: the memory guard and
        // the driver's refusals, 1137 pipelines never made.
        let commit = vec![
            r#"WARN victory_gpu::memguard: memory guard: a compile is put off (it is made again later; the process goes on) what="c0ffd16bf5bacb43" so_far=1024 free_physical_mb=1664 free_commit_mb=1765 reason="the commit left would fall under its floor""#.to_string(),
            r#"WARN victory_gpu::pipeline::refused: host pipeline failed (logged once per key) key="37e19ccb4f889f63" stage="compute" hr=0x8007000e lacks="" reason="compute 0x8007000e""#.to_string(),
        ];
        let found = from_log(&commit);
        let memory: Vec<_> = found
            .iter()
            .filter(|f| matches!(f.fix, Some(FIX_GRAPHICS_MEMORY | FIX_COMMIT_MEMORY)))
            .collect();
        assert_eq!(memory.len(), 1, "one finding, so the fix runs once");
        // Windows' commit, not the card: the lighter fix.
        assert_eq!(memory[0].fix, Some(FIX_COMMIT_MEMORY));
        assert!(memory[0].title.contains("page file"));
        // The guard's line alone is a compile made later: no finding.
        assert!(from_log(&commit[..1]).is_empty());
        // A refusal alone (the card's own memory) keeps the plain finding.
        let card = vec![commit[1].clone()];
        let found = from_log(&card);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "The game ran out of memory.");
    }

    #[test]
    fn a_missing_build_is_a_heavy_finding() {
        let root = temp("missing-build");
        let exe = root.join("diag").join("victory.exe");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("cache")).unwrap();
        let check = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &root,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &[],
            switches: "",
            installed: false,
            game_ok: true,
            unplugged: false,
            slow: false,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        let found = preflight(&check);
        let build = found
            .iter()
            .find(|f| f.fix == Some(FIX_BUILD))
            .expect("the missing build is reported");
        assert!(build.heavy);
        assert!(found.iter().all(|f| f.fix != Some(FIX_AGILITY)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_repo_known_problem_switch_becomes_a_finding() {
        let root = temp("repo-switch");
        std::fs::write(
            root.join("README.md"),
            "# Fork\n\n## Latest\n\n- No switches here.\n\n### Known problems\n\n- **Crash after 30 s:** set `VICTORY_BVH_BUILDER=0` to play until it is fixed.\n\n## Older\n\n- set `VICTORY_OLD=1` to play.\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("cache")).unwrap();
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let check = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &root,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &[],
            switches: "",
            installed: true,
            game_ok: true,
            unplugged: false,
            slow: true,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        let found = preflight(&check);
        let guide = found
            .iter()
            .find(|f| f.fix == Some(FIX_REPO_SWITCH))
            .expect("the repo's switch is a finding");
        assert_eq!(guide.data.as_deref(), Some("VICTORY_BVH_BUILDER=0"));
        assert!(guide.detail.contains("README.md:"));
        assert!(found
            .iter()
            .all(|f| f.data.as_deref() != Some("VICTORY_OLD=1")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_stated_known_problem_is_used_before_a_crash() {
        let root = temp("repo-known");
        std::fs::write(
            root.join("README.md"),
            "# Fork\n\n### Newest\n\n- **Known problem: a crash.** Until traced, set `VICTORY_A=0` to play.\n- **Water:** set `VICTORY_B=1` for its colour.\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("cache")).unwrap();
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let base = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &root,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &[],
            switches: "",
            installed: true,
            game_ok: true,
            unplugged: false,
            slow: false,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        let quiet = preflight(&base);
        assert_eq!(
            quiet
                .iter()
                .find(|f| f.fix == Some(FIX_REPO_SWITCH))
                .and_then(|f| f.data.clone()),
            Some("VICTORY_A=0".to_string())
        );
        assert!(quiet
            .iter()
            .all(|f| f.data.as_deref() != Some("VICTORY_B=1")));
        // After a crash the newest section's other suggestions are used too.
        let crash = vec!["ERROR: crash".to_string()];
        let loud = Check {
            last_log: &crash,
            ..base
        };
        let found = preflight(&loud);
        assert!(found
            .iter()
            .any(|f| f.data.as_deref() == Some("VICTORY_B=1")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_repo_switch_already_set_is_not_a_finding() {
        let root = temp("repo-set");
        std::fs::write(
            root.join("README.md"),
            "### Known problems\n\n- Crash: set `VICTORY_A=0` to play.\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("cache")).unwrap();
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let check = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &root,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &[],
            switches: "VICTORY_A=1",
            installed: true,
            game_ok: true,
            unplugged: false,
            slow: false,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        assert!(preflight(&check)
            .iter()
            .all(|f| f.fix != Some(FIX_REPO_SWITCH)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_wrong_source_file_is_not_copied() {
        let root = temp("source");
        let dest = root.join("D3D12");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("D3D12Core.dll"), b"wrong core").unwrap();
        let log = |_| {};
        assert!(write_verified(
            &dest.join("D3D12Core.dll"),
            b"wrong core",
            AGILITY_PINNED[0].1,
            &log
        )
        .is_err());
        assert_eq!(
            std::fs::read(dest.join("D3D12Core.dll")).unwrap(),
            b"wrong core"
        );
        assert!(!dest.join("D3D12Core.part").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_checked_file_replaces_an_old_copy() {
        let root = temp("write");
        let dest = root.join("D3D12Core.dll");
        std::fs::write(&dest, b"old").unwrap();
        let good = b"good";
        write_verified(&dest, good, &sha256(good), &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), good);
        assert!(!root.join("D3D12Core.part").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn writable_folders_are_probed_and_read_back() {
        let root = temp("writable");
        assert!(writable(&root.join("data")));
        let file = root.join("a-file");
        std::fs::write(&file, b"x").unwrap();
        assert!(!writable(&file));
        // The probe does not stay behind.
        assert!(!std::fs::read_dir(root.join("data"))
            .unwrap()
            .flatten()
            .any(|e| e
                .file_name()
                .to_string_lossy()
                .starts_with(".vilauncher-write")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_crash_log_names_the_known_problem() {
        let lines = vec!["Error: Agility SDK runtime missing: D3D12Core.dll not found".to_string()];
        let found = from_log(&lines);
        // A Windows-only problem: it is not raised on macOS.
        assert_eq!(found.len(), usize::from(cfg!(windows)));
        if cfg!(windows) {
            assert_eq!(found[0].fix, Some(FIX_AGILITY));
        }
        assert!(from_log(&["ok".to_string()]).is_empty());
    }

    #[test]
    fn a_root_signature_refusal_points_at_the_agility_sdk() {
        // The log from issue #3: the inbox runtime refuses flags only Agility knows.
        let lines = vec![
            "host root signature refused error=The parameter is incorrect. (0x80070057)"
                .to_string(),
            "root signature: Unsupported bit-flag set (root signature flags c00).".to_string(),
        ];
        let found = from_log(&lines);
        // A Windows-only problem: it is not raised on macOS or Linux.
        assert_eq!(found.len(), usize::from(cfg!(windows)));
        if cfg!(windows) {
            assert_eq!(found[0].fix, Some(FIX_AGILITY));
        }
    }

    #[test]
    fn a_refusal_with_the_agility_files_in_place_points_at_the_driver() {
        // #344 (deVIant, GTX 1080 Ti): the files were copied and checked before the start
        // (telemetry "fixes agility-dlls; Agility 1.620.2") and the refusal came again.
        let lines = vec![
            "host root signature refused error=The parameter is incorrect. (0x80070057)"
                .to_string(),
            "root signature: Unsupported bit-flag set (root signature flags c00).".to_string(),
        ];
        let found = from_log_ids_in(
            &lines,
            LogContext {
                agility_in_place: true,
                ..LogContext::default()
            },
        );
        assert_eq!(found.len(), usize::from(cfg!(windows)));
        if cfg!(windows) {
            let (id, finding) = &found[0];
            assert_eq!(*id, LOG_AGILITY_RUNTIME);
            assert_eq!(finding.fix, Some(FIX_DRIVER_PAGE));
            assert!(finding.detail.contains("in place and checked"));
            assert!(!found.iter().any(|(_, f)| f.fix == Some(FIX_AGILITY)));
        }
    }

    #[test]
    fn agility_is_not_ready_without_its_files_or_exports() {
        let root = temp("agility-ready");
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"no exports").unwrap();
        assert!(!agility_ready(&exe, &root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_shader_model_6_6_refusal_points_at_the_agility_sdk() {
        let lines = vec!["error: shader model 6.6 is not supported by this device".to_string()];
        let found = from_log(&lines);
        let hint = found
            .iter()
            .find(|f| f.title.contains("shader model 6.6"))
            .expect("a shader model 6.6 finding");
        assert_eq!(hint.fix, Some(FIX_AGILITY));
        // Unrelated log lines do not raise it.
        let other = vec!["shader model 6.5 compiled".to_string()];
        assert!(!from_log(&other)
            .iter()
            .any(|f| f.title.contains("shader model 6.6")));
    }

    #[test]
    fn a_build_that_refuses_other_launchers_is_named_without_a_fix() {
        // KLBF Lab v26.11.9's text on stderr when `run` has no KLBF_LAUNCHER.
        let lines = vec![
            "KLBF Lab starts only from its own launcher: it prepares the shaders and settings the game needs.".to_string(),
        ];
        let found = from_log(&lines);
        let hint = found
            .iter()
            .find(|f| f.title.contains("its own launcher"))
            .expect("an own-launcher finding");
        assert_eq!(hint.fix, None);
    }

    #[test]
    fn a_refused_title_reservation_is_named_and_not_blamed_on_switches_or_memory() {
        // From upstream issue #2081 (v2026.11.29.01), the reservation then the stop.
        let lines = vec![
            "WARN victory_hle::modules::xmem: XMemVirtualAlloc refused size=6538919936 kind=0x42000 flags=0x23 error=Not enough memory resources are available to process this command. (os error 8)".to_string(),
            "VIctory: unhandled exception 0x80000003 at victory-image-0000+0x1e6c284 on thread 1234".to_string(),
        ];
        let found = from_log(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].title.contains("reserve the game's memory"));
        assert!(found[0].detail.contains("Restore previous build"));
    }

    #[test]
    fn the_commit_memory_finding_names_victory_nvidia_only_on_its_own_play() {
        // #378: Darner was told what the memory saver does on VIctory-NVIDIA; #387 is that
        // build started through `victory play`, where the sentence holds.
        let lines = vec![
            r#"WARN victory_gpu::memguard: memory guard: a compile is put off (it is made again later; the process goes on) what="c0ffd16bf5bacb43" so_far=1024 free_physical_mb=1664 free_commit_mb=1765 reason="the commit left would fall under its floor""#.to_string(),
            r#"WARN victory_gpu::pipeline::refused: host pipeline failed (logged once per key) key="37e19ccb4f889f63" stage="compute" hr=0x8007000e lacks="" reason="compute 0x8007000e""#.to_string(),
        ];
        let commit = |context| {
            from_log_ids_in(&lines, context)
                .into_iter()
                .find(|(id, _)| *id == LOG_COMMIT_MEMORY)
                .expect("the commit finding")
                .1
        };
        let other = commit(LogContext::default());
        assert!(!other.detail.contains("VIctory"), "{}", other.detail);
        assert!(other.detail.contains("ask Windows for less memory"));
        let native = commit(LogContext {
            commit_fix: CommitFix::VictoryNvidia,
            ..LogContext::default()
        });
        assert!(
            native
                .detail
                .contains("on VIctory-NVIDIA started through its own play"),
            "{}",
            native.detail
        );
        assert_eq!(native.fix, Some(FIX_COMMIT_MEMORY));
    }

    #[test]
    fn the_commit_memory_finding_says_what_each_runtime_gets() {
        // #444: JustCity (Darner) was told about VIctory-NVIDIA's "up to eight" workers.
        let lines = vec![
            r#"WARN victory_gpu::memguard: memory guard: a compile is put off (it is made again later; the process goes on) what="c0ffd16bf5bacb43" so_far=1024 free_physical_mb=1664 free_commit_mb=1765 reason="the commit left would fall under its floor""#.to_string(),
            r#"WARN victory_gpu::pipeline::refused: host pipeline failed (logged once per key) key="37e19ccb4f889f63" stage="compute" hr=0x8007000e lacks="" reason="compute 0x8007000e""#.to_string(),
        ];
        let commit = |commit_fix| {
            from_log_ids_in(
                &lines,
                LogContext {
                    commit_fix,
                    ..LogContext::default()
                },
            )
            .into_iter()
            .find(|(id, _)| *id == LOG_COMMIT_MEMORY)
            .expect("the commit finding")
            .1
        };
        let page_file = "let Windows manage the page file size";
        for reach in [
            CommitFix::Run,
            CommitFix::VictoryNvidia,
            CommitFix::Darner,
            CommitFix::SeriesS,
            CommitFix::Nothing,
        ] {
            let found = commit(reach);
            assert!(
                found.detail.contains(page_file),
                "{reach:?}: {}",
                found.detail
            );
            assert!(found.detail.contains("Close other programs"), "{reach:?}");
            assert_eq!(
                found.detail.contains("VIctory-NVIDIA"),
                reach == CommitFix::VictoryNvidia,
                "{reach:?}: {}",
                found.detail
            );
            assert_eq!(
                found.detail.contains("Darner"),
                reach == CommitFix::Darner,
                "{reach:?}: {}",
                found.detail
            );
        }
        let darner = commit(CommitFix::Darner);
        assert!(darner.detail.contains("two shaders at a time"));
        assert!(!darner.detail.contains("up to eight"), "{}", darner.detail);
        assert!(darner.detail.contains("F1 menu still wins over Series S"));
        assert_eq!(darner.fix, Some(FIX_COMMIT_MEMORY));
        // larp, ReVIctory: Series S only, never the memory saver's effect.
        let series_s = commit(CommitFix::SeriesS);
        assert!(series_s
            .detail
            .contains("the memory saver does not reach this build"));
        assert!(!series_s.detail.contains("two shaders"));
        assert_eq!(series_s.fix, Some(FIX_COMMIT_MEMORY));
        // Nothing reaches the build: no fix, so nothing is "repaired automatically".
        let nothing = commit(CommitFix::Nothing);
        assert_eq!(nothing.fix, None);
        assert!(!nothing.detail.contains("turns on"), "{}", nothing.detail);
        assert!(nothing.title.contains("page file"));
    }

    #[test]
    fn the_title_memory_finding_names_no_project() {
        // Darner logs the same refusal; it was told about "this release of VIctory-NVIDIA".
        let refused = "WARN victory_hle::modules::xmem: XMemVirtualAlloc refused size=6538919936 kind=0x42000 flags=0x23 error=Not enough memory resources are available to process this command. (os error 8)";
        let start = vec![refused.to_string()];
        let playing = vec![
            "INFO victory_gpu::queue: frame presented frame=2048".to_string(),
            refused.to_string(),
        ];
        for lines in [&start, &playing] {
            for (id, f) in from_log_ids(lines) {
                assert!(
                    !f.title.contains("VIctory") && !f.detail.contains("VIctory"),
                    "{id}: {}",
                    f.detail
                );
                assert!(!f.detail.contains("next release fixes"), "{}", f.detail);
            }
        }
    }

    #[test]
    fn a_title_window_filled_while_playing_points_at_series_s_and_dlss() {
        // Series X with DLSS on, some seconds in: a later reservation is refused.
        let lines = vec![
            "INFO victory_gpu::queue: frame presented (since the last line: draws and dispatches, and those run on the host) frame=2048 draws=1022 drawn=1022 dispatches=362 dispatched=362".to_string(),
            "WARN victory_hle::modules::xmem: XMemVirtualAlloc: no room at first in the title's window size=2171535360 kind=0x42000 flags=0x23 error=Not enough memory resources are available to process this command. (os error 8) largest_free_mb=1577 free_runs=19 spare_given_back=false at=0x0".to_string(),
            "WARN victory_hle::modules::xmem: XMemVirtualAlloc refused size=2171535360 kind=0x42000 flags=0x23 error=Not enough memory resources are available to process this command. (os error 8)".to_string(),
            "VIctory: unhandled exception 0x80000003 at victory-image-0000.dll+0x5eb1fcc (breakpoint cc eb f8 cc)".to_string(),
        ];
        let found = from_log_ids(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, LOG_XMEM_RESERVE);
        assert!(found[0].1.title.contains("ran out of the memory range"));
        assert!(found[0].1.detail.contains("Series S"));
        assert!(found[0].1.detail.contains("DLSS"));
    }

    #[test]
    fn a_failed_commit_in_the_title_window_is_the_same_problem_not_the_switches() {
        // The commit fails instead, and the game stops on a C++ exception (0xe06d7363);
        // the frame-time summary comes after the stop.
        let lines = vec![
            "WARN victory_hle::modules::xmem: XMemVirtualAlloc: no room at first in the title's window size=8294400 kind=0x203000 flags=0x3 error=Not enough memory resources are available to process this command. (os error 8) largest_free_mb=1 free_runs=3 spare_given_back=false at=0x0".to_string(),
            "WARN victory_hle::modules::xmem: committing virtual memory failed len=8294400 error=Not enough memory resources are available to process this command. (os error 8)".to_string(),
            "VIctory: unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc73fa (C++ .H = 0x00000001 thrown)".to_string(),
            "INFO victory_gpu::frame_times: frame times: 446 frames, median 1.4 ms, p95 2.1, p99 25.3, longest 219.3; 1 over 50 ms, 1 over 100 ms".to_string(),
        ];
        let found = from_log_ids(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, LOG_XMEM_RESERVE);
        assert!(found[0].1.detail.contains("Console profile"));
    }

    #[test]
    fn room_found_after_a_first_miss_is_not_a_refusal() {
        let lines = vec![
            "WARN victory_hle::modules::xmem: XMemVirtualAlloc: no room at first in the title's window size=8294400 kind=0x203000 flags=0x3 error=Not enough memory resources are available to process this command. (os error 8) largest_free_mb=1 free_runs=3 spare_given_back=true at=0x0".to_string(),
        ];
        assert!(!from_log_ids(&lines)
            .iter()
            .any(|(id, _)| *id == LOG_XMEM_RESERVE));
        assert!(!title_window_refused(
            "committing virtual memory failed len=4096 (os error 1455)"
        ));
    }

    #[test]
    fn an_unhandled_exception_is_named_with_the_switches_as_the_likely_cause() {
        let lines = vec!["VIctory: unhandled exception 0x80000003 at game_scarlett_master.exe+0x1ce6e13 on thread 3848".to_string()];
        let found = from_log(&lines);
        let hint = found
            .iter()
            .find(|f| f.title.contains("unhandled exception"))
            .expect("an unhandled exception finding");
        assert_eq!(hint.fix, None);
        assert!(hint.detail.contains("Launch options"));
        assert!(!from_log(&["all good".to_string()])
            .iter()
            .any(|f| f.title.contains("unhandled exception")));
    }

    #[test]
    fn an_unhandled_exception_names_its_own_code() {
        // #364, #366: ReVIctory stopped on 0xe06d7363 and the advice named 0x80000003.
        let cpp = "VIctory: unhandled exception 0xE06D7363 at KERNELBASE.dll+0xc73fa (C++ .H = 0x00000001 thrown)";
        assert_eq!(exception_code(cpp).as_deref(), Some("0xe06d7363"));
        assert_eq!(exception_code("VIctory: unhandled exception at x"), None);
        let found = from_log_ids(&[cpp.to_string()]);
        let (_, hint) = found
            .iter()
            .find(|(id, _)| *id == LOG_UNHANDLED_EXCEPTION)
            .expect("an unhandled exception finding");
        assert!(hint.detail.contains("0xe06d7363"), "{}", hint.detail);
        assert!(hint.detail.contains("C++ exception"), "{}", hint.detail);
        assert!(!hint.detail.contains("0x80000003"), "{}", hint.detail);
        let breakpoint = from_log(&["Leonida: unhandled exception 0x80000003 at x".to_string()]);
        assert!(breakpoint[0]
            .detail
            .contains("0x80000003, a breakpoint trap"));
        let other = from_log(&["VIctory: unhandled exception 0xc000001d at x".to_string()]);
        assert!(other[0].detail.contains("exception 0xc000001d"));
    }

    #[test]
    fn a_cached_program_image_the_loader_refused_is_cleared() {
        // #370: VIctory-NVIDIA's loader could not map its cached image (os error 998).
        let lines = vec![
            r"Error: LoadLibraryExW(<private>\cache\trustno1-coder_VIctory-NVIDIA\images\victory-image-77012e117492312b.dll) failed: Invalid access to memory location. (os error 998) (image has no relocations; its preferred base may be taken)".to_string(),
        ];
        let found = from_log_ids(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, LOG_IMAGE_LOAD);
        assert_eq!(found[0].1.fix, Some(FIX_IMAGE_CACHE));
        assert!(found[0].1.detail.contains("restart the PC"));
        // Another library that failed to load is not this.
        assert!(
            from_log_ids(&[r"LoadLibraryExW(C:\x\nvngx_dlss.dll) failed".to_string()])
                .iter()
                .all(|(id, _)| *id != LOG_IMAGE_LOAD)
        );
        assert!(LOG_IMAGE_LOAD.len() <= 64);
    }

    #[test]
    fn a_cpp_exception_after_a_refused_d3d12_runtime_does_not_blame_the_switches() {
        let lines = vec![
            "ERROR victory_gpu::device: root signature refused: Unsupported bit-flag set"
                .to_string(),
            "VIctory: unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc73fa".to_string(),
        ];
        let found = from_log_ids(&lines);
        let (_, hint) = found
            .iter()
            .find(|(id, _)| *id == LOG_UNHANDLED_EXCEPTION)
            .expect("the exception is still named");
        if cfg!(windows) {
            assert!(found.iter().any(|(id, _)| *id == LOG_AGILITY_RUNTIME));
            assert!(hint.detail.contains("not the cause"), "{}", hint.detail);
            assert!(!hint.detail.contains("clear the extra switches"));
        }
    }

    #[test]
    fn a_game_program_the_build_cannot_find_is_named() {
        // #320: vesper was given the game's program and Windows did not find it.
        let lines: Vec<String> = [
            r"Error: reading D:\Games\GTA\game_scarlett_master.exe",
            "",
            "Caused by:",
            "    The system cannot find the file specified. (os error 2)",
        ]
        .map(String::from)
        .to_vec();
        let found = from_log_ids(&lines);
        let (_, hint) = found
            .iter()
            .find(|(id, _)| *id == LOG_GAME_PROGRAM_NOT_FOUND)
            .expect("a game program finding");
        assert_eq!(hint.fix, Some(FIX_GAME_FILES));
        assert!(hint.detail.contains("game_scarlett_master.exe"));
        // Another file not found is not this.
        let other = vec![
            r"Error: reading D:\x\vesper.toml".to_string(),
            "The system cannot find the file specified. (os error 2)".to_string(),
        ];
        assert!(!from_log_ids(&other)
            .iter()
            .any(|(id, _)| *id == LOG_GAME_PROGRAM_NOT_FOUND));
    }

    #[test]
    fn larps_documented_crash_offsets_are_named() {
        assert_eq!(
            larp_crash_offset("larp: unhandled exception 0x80000003 at larp-image-b99f876b74d4a77f.dll+0x3E42541 on thread 7"),
            Some("3e42541".to_string())
        );
        assert_eq!(
            larp_crash_offset("VIctory: unhandled exception at victory-image-0.dll+0x3e42541"),
            None
        );
        for (offset, words) in [
            ("3e42541", "ttdb_graphics.ttpf"),
            ("247af2d", "resolution"),
            ("2219650", "Series S"),
            ("2237178", "appdata0.rpf"),
            ("2237320", "appdata0.rpf"),
            ("1ce6e13", ".rpf"),
            ("29defb1", ".rpf"),
            ("4dcbc9d", "Spatial sound"),
            ("2215c35", "watchdog"),
            ("23cf683", "watchdog"),
        ] {
            let line = format!(
                "larp: unhandled exception 0x80000003 at larp-image-b99f876b74d4a77f.dll+0x{offset}"
            );
            let found = from_log_ids(&[line]);
            let (id, finding) = &found[0];
            assert_eq!(*id, LOG_LARP_CRASH, "{offset}");
            assert!(
                finding.title.contains(words) || finding.detail.contains(words),
                "{offset}: {finding:?}"
            );
            // Its own advice, not the switches'.
            assert!(
                !found.iter().any(|(id, _)| *id == LOG_UNHANDLED_EXCEPTION),
                "{offset}"
            );
        }
        // Another offset: the plain unhandled exception, with larp's line read like VIctory's.
        let other = from_log_ids(&[
            "larp: unhandled exception 0xc0000005 at larp-image-b99f876b74d4a77f.dll+0x123",
        ]);
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].0, LOG_UNHANDLED_EXCEPTION);
        assert!(other[0].1.detail.contains("0xc0000005"));
    }

    #[test]
    fn larps_water_target_stop_points_at_the_graphics_chip_and_memory() {
        let found = from_log_ids(&[
            "ERROR larp_gpu: WaterTarget: no host copy of the texture; stopping",
            "ERROR: larp.exe ended with exit code: 0xc0000409",
        ]);
        let (_, finding) = found
            .iter()
            .find(|(id, _)| *id == LOG_LARP_WATER_TARGET)
            .expect("the water target finding");
        assert!(finding.detail.contains("High performance"));
        assert!(finding.detail.contains("Series S"));
    }

    #[test]
    fn the_device_finding_says_what_each_runtime_gets() {
        // #448: larp was told Fix and verify lowers the render scale and turns on the memory
        // fixes, which its launch profile never passes.
        let lines = ["ERROR: larp.exe ended with exit code: 0x887a0005"];
        let device = |commit_fix, larp| {
            from_log_ids_in(
                &lines,
                LogContext {
                    commit_fix,
                    larp,
                    ..LogContext::default()
                },
            )
            .into_iter()
            .find(|(id, f)| *id == LOG_DEVICE_REMOVED && f.fix != Some(FIX_DRIVER_PAGE))
            .expect("the device finding")
            .1
        };
        for (reach, larp) in [
            (CommitFix::Run, false),
            (CommitFix::VictoryNvidia, false),
            (CommitFix::Darner, false),
            (CommitFix::SeriesS, true),
            (CommitFix::SeriesS, false),
            (CommitFix::Nothing, false),
        ] {
            let found = device(reach, larp);
            assert!(!found.detail.contains("memory fixes"), "{reach:?}");
            assert!(!found.detail.contains("driver page"), "{reach:?}");
            assert_eq!(
                found.detail.contains("lowers the render scale"),
                reach == CommitFix::Run,
                "{reach:?}: {}",
                found.detail
            );
            assert_eq!(
                found.detail.contains("turns on Series S"),
                reach != CommitFix::Nothing,
                "{reach:?}: {}",
                found.detail
            );
            assert_eq!(
                found.fix,
                (reach != CommitFix::Nothing).then_some(FIX_GRAPHICS_DEVICE),
                "{reach:?}"
            );
        }
        let larp = device(CommitFix::SeriesS, true);
        assert!(
            larp.detail.contains("Lower stream budget"),
            "{}",
            larp.detail
        );
        assert!(larp.detail.contains("do not reach larp"));
        assert!(!device(CommitFix::SeriesS, false)
            .detail
            .contains("stream budget"));
        assert!(device(CommitFix::VictoryNvidia, false)
            .detail
            .contains("8 GB graphics card fix"));
        assert!(device(CommitFix::Darner, false)
            .detail
            .contains("F1 menu still wins"));
        // The driver page is Fix and verify's, never Play's: it is heavy, and says so.
        let driver = from_log_ids_in(&lines, LogContext::default())
            .into_iter()
            .find(|(_, f)| f.fix == Some(FIX_DRIVER_PAGE))
            .unwrap()
            .1;
        assert!(driver.heavy);
        assert!(driver.detail.starts_with("Fix and verify opens"));
    }

    #[test]
    fn a_lost_device_under_larp_on_nvidia_names_the_shader_heap() {
        let lines = ["ERROR: larp.exe ended with exit code: 0x887a0005"];
        let heap = |context| {
            from_log_ids_in(&lines, context)
                .iter()
                .any(|(id, _)| *id == LOG_NVIDIA_SHADER_HEAP)
        };
        let larp_nvidia = LogContext {
            larp: true,
            nvidia: true,
            ..LogContext::default()
        };
        assert!(heap(larp_nvidia));
        assert!(!heap(LogContext {
            nvidia: false,
            ..larp_nvidia
        }));
        assert!(!heap(LogContext {
            larp: false,
            ..larp_nvidia
        }));
        let found = from_log_ids_in(&lines, larp_nvidia);
        let (_, finding) = found
            .iter()
            .find(|(id, _)| *id == LOG_NVIDIA_SHADER_HEAP)
            .unwrap();
        assert!(finding.detail.contains("nv-profile --mb 2048"));
        // The lost device is still named, with its fix.
        assert!(found.iter().any(|(id, _)| *id == LOG_DEVICE_REMOVED));
    }

    #[test]
    fn leonidas_breakpoint_stop_is_named_too() {
        // #318, #332: Leonida Continued stopped on 0x80000003 two seconds in, its crash
        // reporter's upload refused after; the report said "known problems none".
        let lines = vec![
            "Leonida: unhandled exception 0x80000003 at leonida-image.dll+0x1dac734 (breakpoint cc)".to_string(),
            r"2026-12-02T14:03:34.489208Z  INFO title: BacktraceBreakpad:c:\code\xbox\breakpad\src\src\common\windows\http_upload.cc:292:Payload size: 23096504".to_string(),
            "2026-12-02T14:03:34.489969Z  INFO leonida_hle::modules::net: HTTP connection blocked destination=submit.backtrace.io:443".to_string(),
        ];
        let found = from_log_ids(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, LOG_UNHANDLED_EXCEPTION);
        // The crash reporter's lines alone are not the stop.
        assert!(from_log_ids(&lines[1..]).is_empty());
    }

    #[test]
    fn an_exception_after_memory_ran_out_does_not_blame_the_switches() {
        // #329: ReVIctory ran out of memory, then hit an access violation.
        let oom = vec![
            "ERROR victory_gpu::heap: out of memory allocating a 268435456-byte heap hr=0x8007000e".to_string(),
            "VIctory: unhandled exception 0xc0000005 at victory-image-b99f876b74d4a77f.dll+0xa1fa8e (read 0x2b4fbef6a0: nothing mapped there)".to_string(),
        ];
        // #328: the device went away.
        let device = vec![
            "ERROR victory_gpu::device: DXGI_ERROR_DEVICE_REMOVED 0x887A0005".to_string(),
            oom[1].clone(),
        ];
        for lines in [&oom, &device] {
            let found = from_log_ids(lines);
            let (_, hint) = found
                .iter()
                .find(|(id, _)| *id == LOG_UNHANDLED_EXCEPTION)
                .expect("the exception is still named");
            assert!(
                !hint.detail.contains("clear the extra switches"),
                "{}",
                hint.detail
            );
            assert!(hint.detail.contains("not the cause"));
            assert!(
                found.iter().any(|(_, f)| f.fix.is_some()),
                "its fix is offered"
            );
        }
    }

    #[test]
    fn switches_from_the_projects_own_script_are_not_to_be_cleared() {
        let lines = vec!["VIctory: unhandled exception 0x80000003 at victory-image-b99f876b74d4a77f.dll+0x1dac734".to_string()];
        let found = from_log_in(
            &lines,
            LogContext {
                script_switches: true,
                ..LogContext::default()
            },
        );
        assert_eq!(found.len(), 1);
        assert!(!found[0].detail.contains("clear the extra switches"));
        assert!(found[0].detail.contains("project's maker"));
        // The player's own switches: clearing them is still the advice.
        assert!(from_log(&lines)[0]
            .detail
            .contains("clear the extra switches"));
    }

    #[test]
    fn vespers_missing_title_dlls_say_the_copy_is_incomplete() {
        // #327: Vesper exits 1 on Series S, four of the package's DLLs not beside the program.
        let lines = vec![
            r"missing dlls   XboxBvhBuilder.dll, amd_fidelityfx_loader_xbox.dll, libHttpClient.GDK.dll, Bink2Scarlett.dll not in D:\Games\GTA6, and neither the host nor Vesper provides them: the package is incomplete; copy every file of the package next to the executable".to_string(),
            r"Error: the title's own DLLs are missing: XboxBvhBuilder.dll, amd_fidelityfx_loader_xbox.dll, libHttpClient.GDK.dll, Bink2Scarlett.dll not in D:\Games\GTA6, and neither the host nor Vesper provides them: the package is incomplete; copy every file of the package next to the executable (`--unimplemented zero` runs it anyway)".to_string(),
        ];
        let found = from_log_ids(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, LOG_TITLE_DLLS);
        let detail = &found[0].1.detail;
        for name in [
            "XboxBvhBuilder.dll",
            "amd_fidelityfx_loader_xbox.dll",
            "libHttpClient.GDK.dll",
            "Bink2Scarlett.dll",
        ] {
            assert!(detail.contains(name), "{detail}");
        }
        assert!(
            !detail.contains("GTA6"),
            "the folder is not named: {detail}"
        );
        assert!(detail.contains("Copy every file"));
        assert_eq!(found[0].1.fix, None);
        assert!(LOG_TITLE_DLLS.len() <= 64);
        assert_eq!(missing_title_dlls("XboxBvhBuilder.dll not found"), None);
    }

    #[test]
    fn a_malformed_image_points_at_the_game_files() {
        let lines = vec!["error: malformed image: Unknown file magic".to_string()];
        let found = from_log(&lines);
        let hint = found
            .iter()
            .find(|f| f.title.contains("malformed image"))
            .expect("a malformed image finding");
        assert_eq!(hint.fix, None);
        assert!(hint.detail.contains("Copy the game files again"));
    }

    #[test]
    fn a_program_must_name_both_agility_symbols() {
        let root = temp("exports");
        let exe = root.join("victory.exe");
        std::fs::write(&exe, b"MZ....D3D12SDKVersion\0....D3D12SDKPath\0").unwrap();
        assert!(exe_names_agility(&exe));
        std::fs::write(&exe, b"MZ....D3D12SDKVersion\0 no path symbol").unwrap();
        assert!(!exe_names_agility(&exe));
        std::fs::write(&exe, b"MZ....D3D12SDKVersionX\0....D3D12SDKPath").unwrap();
        assert!(!exe_names_agility(&exe));
        assert!(!exe_names_agility(&root.join("missing.exe")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unused_agility_files_are_reported_as_a_build_problem() {
        let root = temp("unused");
        let exe = root.join("victory.exe");
        // Files are in place at the pinned hashes, but the program exports nothing.
        std::fs::write(&exe, b"MZ no agility exports").unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        // The project names its own files and hashes, so no Microsoft download is needed.
        let (core, layers) = (b"core".as_slice(), b"layers".as_slice());
        std::fs::write(
            repo.join("build.txt"),
            format!(
                "D3D12Core.dll\n{}\nd3d12SDKLayers.dll\n{}\n",
                sha256(core),
                sha256(layers)
            ),
        )
        .unwrap();
        let dest = root.join("D3D12");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("D3D12Core.dll"), core).unwrap();
        std::fs::write(dest.join("d3d12SDKLayers.dll"), layers).unwrap();
        let log = vec!["host root signature refused".to_string()];
        let check = Check {
            exe: &exe,
            game_dir: &root,
            repo_dir: &repo,
            data: &root.join("data"),
            cache: &root.join("cache"),
            last_log: &log,
            switches: "",
            installed: true,
            game_ok: true,
            unplugged: false,
            slow: false,
            free_bytes: None,
            gpu: None,
            hardware: None,
            commit_fix: CommitFix::default(),
        };
        let found = preflight(&check);
        // The files pass, so the only Agility finding is the one from the log, and the
        // build finding explains why the files alone cannot fix it. The Agility checks
        // are Windows ones.
        assert_eq!(
            found.iter().any(|f| f.fix == Some(FIX_BUILD)
                && f.title.contains("does not load the D3D12 Agility SDK")),
            cfg!(windows)
        );
        assert!(!preflight(&check)
            .iter()
            .any(|f| f.title.contains("missing or not the expected")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_shipped_known_problem_is_a_suggestion_without_a_fix() {
        let root = temp("manifest");
        // The folder is named as a project's repo folder (owner_victory), so the entry applies.
        let repo = root.join("owner_victory");
        std::fs::create_dir_all(repo.join("data")).unwrap();
        std::fs::create_dir_all(repo.join("cache")).unwrap();
        let exe = repo.join("victory.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let log = vec!["frame 3: black surface on the roof".to_string()];
        let run = |switches: &str, last_log: &[String]| {
            let check = Check {
                exe: &exe,
                game_dir: &repo,
                repo_dir: &repo,
                data: &repo.join("data"),
                cache: &repo.join("cache"),
                last_log,
                switches,
                installed: true,
                game_ok: true,
                unplugged: false,
                slow: false,
                free_bytes: None,
                gpu: Some("nvidia"),
                hardware: None,
                commit_fix: CommitFix::default(),
            };
            preflight(&check)
        };
        // (fix, heavy, data, detail) of each suggestion for the shipped entry.
        let named = |found: &[Finding]| {
            found
                .iter()
                .filter(|f| f.title.contains("Black or incorrect surfaces"))
                .map(|f| (f.fix, f.heavy, f.data.clone(), f.detail.clone()))
                .collect::<Vec<_>>()
        };

        let found = named(&run("", &log));
        assert_eq!(found.len(), 1, "one suggestion for the matching log");
        let (fix, heavy, data, detail) = &found[0];
        assert_eq!(*fix, None, "never applied by the launcher");
        assert!(!heavy);
        assert!(data.is_none());
        assert!(detail.contains("VICTORY_INPLACE=1"));
        assert!(detail.contains("Source: "), "{detail}");
        assert!(detail.contains("reported in a single run"));

        // Without the symptom in the last output, or with the switch already set, nothing shows.
        assert!(named(&run("", &[])).is_empty());
        assert!(named(&run("VICTORY_INPLACE=0", &log)).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn larp_without_fsr_is_named_with_its_fix() {
        // VILauncher Plus: larp-amd built from source, 2026-12-11 (iceboerg00_larp-amd.log).
        let log = [
            "dlss           FSR not there: LARP_FSR_PATH unset (the folder of amd_fidelityfx_loader_dx12.dll)",
            "dlss           not used: neither DLSS nor FSR is there",
        ];
        let found = from_log_ids(&log);
        let fsr = found
            .iter()
            .find(|(id, _)| *id == LOG_LARP_FSR)
            .expect("named");
        assert_eq!(fsr.1.fix, Some(FIX_FSR));
        assert!(LOG_LARP_FSR.len() <= 64);
        let vesper = ["Error: PC FidelityFX requires amd_fidelityfx_upscaler_dx12.dll. Set VESPER_FIDELITYFX_DIR or [paths].fidelityfx_dir to its folder."];
        assert!(from_log_ids(&vesper)
            .iter()
            .any(|(id, _)| *id == LOG_LARP_FSR));
        assert!(!from_log_ids(&["dlss           FSR 3.1 ready"])
            .iter()
            .any(|(id, _)| *id == LOG_LARP_FSR));
    }

    #[test]
    fn larp_without_dlss_on_nvidia_is_named_with_its_fix() {
        let log = ["2026-12-11T14:36:31Z  WARN larp_gpu::dlss: DLSS not used: DLSS is not available (SuperSampling.Available Some(0), FeatureInitResult Some(-1160773631); model folder none: LARP_DLSS_PATH unset)"];
        let found = from_log_ids(&log);
        let dlss = found
            .iter()
            .find(|(id, _)| *id == LOG_LARP_DLSS)
            .expect("named");
        assert_eq!(dlss.1.fix, Some(FIX_NVIDIA));
        assert!(LOG_LARP_DLSS.len() <= 64);
        // The FSR line names the variable too, but not DLSS's model folder.
        assert!(
            !from_log_ids(&["dlss           FSR not there: LARP_FSR_PATH unset"])
                .iter()
                .any(|(id, _)| *id == LOG_LARP_DLSS)
        );
    }

    #[test]
    fn only_an_nvidia_card_needs_nvidias_files_for_larp() {
        let root =
            std::env::temp_dir().join(format!("vilauncher-plus-needs-dlss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let larp = bin.join("larp.exe");
        std::fs::write(&larp, b"").unwrap();
        let shared = crate::streamline::larp_ready().is_some();
        assert_eq!(larp_needs_dlss(&larp, "", Some("nvidia")), !shared);
        assert!(!larp_needs_dlss(&larp, "", Some("amd")));
        assert!(!larp_needs_dlss(
            &larp,
            "LARP_DLSS_PATH=C:\\dlss",
            Some("nvidia")
        ));
        std::fs::create_dir_all(bin.join("dlss")).unwrap();
        assert!(!larp_needs_dlss(&larp, "", Some("nvidia")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn larps_first_shader_translation_is_explained() {
        let log = ["2026-12-11T14:36:30.143346Z  INFO larp_gpu::shader_cache: shader cache: keyed by the translator's sources: a change to its code translates every shader again why=\"the manifest is for other sources\""];
        let found = from_log_ids(&log);
        let first = found
            .iter()
            .find(|(id, _)| *id == LOG_LARP_FIRST_RUN)
            .expect("named");
        assert_eq!(first.1.fix, None);
        assert!(LOG_LARP_FIRST_RUN.len() <= 64);
    }

    #[test]
    fn only_a_larp_build_without_its_own_fsr_needs_the_files() {
        let root =
            std::env::temp_dir().join(format!("vilauncher-plus-needs-fsr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let larp = bin.join("larp.exe");
        std::fs::write(&larp, b"").unwrap();
        let other = bin.join("victory.exe");
        std::fs::write(&other, b"").unwrap();
        let shared = crate::fsr_files::ready().is_some();
        assert_eq!(larp_needs_fsr(&larp, ""), !shared);
        assert!(!larp_needs_fsr(&larp, "LARP_FSR_PATH=C:\\fsr"));
        assert!(!larp_needs_fsr(&other, ""));
        std::fs::create_dir_all(bin.join("fsr")).unwrap();
        assert!(
            !larp_needs_fsr(&larp, ""),
            "a package's own fsr folder is enough"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
