//! AMD's FidelityFX runtime for larp's FSR upscaling and FSR frame generation (VILauncher Plus).
//!
//! larp loads FSR from the folder `LARP_FSR_PATH` names, and says `FSR not there` when it is
//! unset. A larp package carries an `fsr` folder beside `larp.exe`
//! ([`crate::launch_profile`]'s `beside_program`), but a build made from a project's source has
//! none, so FSR, its frame generation and every AMD card's upscaler were off for those builds.
//!
//! These files are AMD's, under AMD's licence; no repository carries them. The launcher fetches
//! them once from AMD's own FidelityFX SDK on GitHub into one folder shared by every larp
//! project, checks each against the SHA-256 of the copy larp-amd was tested with, and saves
//! AMD's licence beside them. The game loads them only with AMD's valid signature.

use std::path::{Path, PathBuf};

/// The FidelityFX SDK release the files come from.
pub(crate) const TAG: &str = "v2.4.0";

/// What larp loads, and the SHA-256 of the copies larp-amd was tested with (FidelityFX SDK
/// v2.4.0, as `VIctory-AMD/scripts/get-amd-fsr.ps1` pins them).
pub(crate) const FILES: &[(&str, &str)] = &[
    (
        "amd_fidelityfx_loader_dx12.dll",
        "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb",
    ),
    (
        "amd_fidelityfx_framegeneration_dx12.dll",
        "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6",
    ),
    (
        "amd_fidelityfx_upscaler_dx12.dll",
        "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace",
    ),
];

/// AMD's licence text, saved beside the files.
const LICENCE: &str = "amd-fidelityfx-license.md";

fn base_url() -> String {
    format!(
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/{TAG}/Kits/FidelityFX"
    )
}

/// Where a file is fetched from.
pub(crate) fn url(name: &str) -> String {
    format!("{}/signedbin/{name}", base_url())
}

/// The shared folder: `<data folder>\<launcher>\fsr\<tag>`.
pub(crate) fn folder() -> PathBuf {
    crate::brand::local_base()
        .join(crate::brand::FOLDER)
        .join("fsr")
        .join(TAG)
}

/// Whether `dir` holds every file at its checked hash.
pub(crate) fn ready_in(dir: &Path) -> bool {
    FILES
        .iter()
        .all(|(name, sha)| crate::diagnose::sha256_of(&dir.join(name)).as_deref() == Some(*sha))
}

/// The shared folder when it is ready to be given to larp.
pub(crate) fn ready() -> Option<PathBuf> {
    let dir = folder();
    ready_in(&dir).then_some(dir)
}

/// Ports other than larp that read AMD's FidelityFX folder from a variable of their own, by
/// the start of their program's name: Vesper (`vesper.exe`, `VesperLauncher.exe`) reads
/// `VESPER_FIDELITYFX_DIR` and loads `amd_fidelityfx_upscaler_dx12.dll` (FSR 4.1.2, this SDK's).
const PORT_VARIABLES: &[(&str, &str)] = &[("vesper", "VESPER_FIDELITYFX_DIR")];

/// The FidelityFX variable of the port `program` belongs to, if it has one.
pub(crate) fn variable_for(program: &Path) -> Option<&'static str> {
    let stem = program.file_stem()?.to_str()?.to_ascii_lowercase();
    PORT_VARIABLES
        .iter()
        .find(|(name, _)| stem.starts_with(name))
        .map(|(_, var)| *var)
}

/// Whether the player's switches (`NAME=value` lines) set `var` themselves.
pub(crate) fn set_by_player(switches: &str, var: &str) -> bool {
    switches
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(name, _)| name.trim() == var)
}

/// Fetches whatever is missing or wrong into the shared folder, checks every file, and
/// returns the folder. Nothing that fails its check is kept.
pub(crate) fn ensure(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    ensure_in(&folder(), &|url| crate::diagnose::download(url), log)
}

/// [`ensure`] into `dir`, with `fetch` getting a URL's bytes.
pub(crate) fn ensure_in(
    dir: &Path,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    log: &dyn Fn(String),
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not make {}: {error}", dir.display()))?;
    for (name, sha) in FILES {
        let dest = dir.join(name);
        if crate::diagnose::sha256_of(&dest).as_deref() == Some(*sha) {
            continue;
        }
        let from = url(name);
        log(format!(
            "AMD FidelityFX {TAG}: fetching {name} from AMD's GitHub"
        ));
        let bytes = fetch(&from)?;
        crate::diagnose::write_verified(&dest, &bytes, sha, log)?;
    }
    let licence = dir.join(LICENCE);
    if !licence.is_file() {
        match fetch(&format!("{}/docs/license.md", base_url())) {
            Ok(text) => {
                if let Err(error) = std::fs::write(&licence, text) {
                    log(format!("Could not save AMD's licence text: {error}"));
                }
            }
            Err(error) => log(format!("AMD's licence text could not be fetched: {error}")),
        }
    }
    if !ready_in(dir) {
        return Err(format!(
            "The AMD FidelityFX files in {} did not pass their checks.",
            dir.display()
        ));
    }
    Ok(dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vilauncher-plus-fsr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn every_file_has_a_full_sha256_and_comes_from_amds_sdk() {
        for (name, sha) in FILES {
            assert_eq!(sha.len(), 64, "{name}");
            assert!(sha
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            assert!(url(name).starts_with(
                "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/"
            ));
            assert!(url(name).ends_with(name));
        }
        assert!(folder().ends_with(Path::new("fsr").join(TAG)));
    }

    #[test]
    fn a_file_that_fails_its_hash_is_not_kept() {
        let dir = temp_dir("bad");
        let fetched = RefCell::new(Vec::new());
        let result = ensure_in(
            &dir,
            &|url| {
                fetched.borrow_mut().push(url.to_owned());
                Ok(b"not AMD's file".to_vec())
            },
            &|_| {},
        );
        assert!(result.is_err());
        assert_eq!(fetched.borrow().len(), 1, "it stops at the first bad file");
        for (name, _) in FILES {
            assert!(!dir.join(name).exists(), "{name} must not be kept");
        }
        assert!(!ready_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Fetches AMD's real files (about 87 MB): `cargo test -- --ignored amds_own_files`.
    #[test]
    #[ignore = "downloads from AMD's GitHub"]
    fn amds_own_files_pass_their_checks() {
        let dir = temp_dir("real");
        let got = ensure_in(&dir, &|url| crate::diagnose::download(url), &|line| {
            println!("{line}")
        })
        .unwrap();
        assert!(ready_in(&got));
        assert!(got.join(LICENCE).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vespers_programs_get_its_variable() {
        assert_eq!(
            variable_for(Path::new("C:/x/vesper/vesper.exe")),
            Some("VESPER_FIDELITYFX_DIR")
        );
        assert_eq!(
            variable_for(Path::new("C:/x/VesperLauncher.exe")),
            Some("VESPER_FIDELITYFX_DIR")
        );
        assert_eq!(variable_for(Path::new("C:/x/larp.exe")), None);
        assert!(set_by_player(
            "A=1\nVESPER_FIDELITYFX_DIR = D:\\ffx",
            "VESPER_FIDELITYFX_DIR"
        ));
        assert!(!set_by_player("A=1", "VESPER_FIDELITYFX_DIR"));
    }

    #[test]
    fn a_failed_fetch_is_reported() {
        let dir = temp_dir("offline");
        let result = ensure_in(&dir, &|url| Err(format!("offline: {url}")), &|_| {});
        assert!(result.unwrap_err().contains("offline"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
