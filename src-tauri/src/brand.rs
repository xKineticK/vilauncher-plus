//! Who VILauncher is and where it talks to: one place for the names, links
//! and folders, so a fork only has to change this file.

/// The launcher's name, in the title bar, the folders and the updater.
pub const NAME: &str = "VILauncher Plus";
/// Who makes it.
pub const TEAM: &str = msg_str!("VIPortLive team");
/// The site the launcher belongs to.
pub const SITE: &str = "https://viportlive.com";
pub const SITE_LABEL: &str = "viportlive.com";
/// Where players can support the launcher's maker: Settings › About and a rare, quiet notice.
pub const SUPPORT: &str = "https://buymeacoffee.com/vie4ever203";
pub const SUPPORT_LABEL: &str = "buymeacoffee.com";
/// The launcher's own code and releases on GitHub (`owner/name`).
pub const REPOSITORY: &str = "xKineticK/vilauncher-plus";
pub const SOURCE_URL: &str = "https://github.com/xKineticK/vilauncher-plus";
/// The release download the updater looks for, for this system. The macOS
/// bundle is a `.app.tar.gz` of a universal binary; Windows ships a portable exe.
#[cfg(windows)]
pub const RELEASE_ASSET: &str = "VILauncher-Plus.exe";
#[cfg(target_os = "macos")]
pub const RELEASE_ASSET: &str = "VILauncher-macos.app.tar.gz";
#[cfg(all(unix, not(target_os = "macos")))]
pub const RELEASE_ASSET: &str = "VILauncher.AppImage";

/// The ranked list of community builds the library shows: actiVIty's (activity.wtf), read when
/// the launcher has a key for it (`activity_key`). Without a key, or while actiVIty is down, the
/// library comes from `PROJECT_SOURCES` as before.
pub const ACTIVITY_BUILDS: &str = "https://activity.wtf/api/v1/builds";
/// A build's newest repository events (`?build=<id>`), read when its page opens.
pub const ACTIVITY_FEED: &str = "https://activity.wtf/api/v1/activity";
pub const ACTIVITY_NAME: &str = "actiVIty";

/// The actiVIty API key. It is never in the source: it is read from `VILAUNCHER_ACTIVITY_KEY`
/// when the launcher runs, else when it was built (a CI secret). None while neither is set.
pub fn activity_key() -> Option<String> {
    std::env::var("VILAUNCHER_ACTIVITY_KEY")
        .ok()
        .or_else(|| option_env!("VILAUNCHER_ACTIVITY_KEY").map(str::to_owned))
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

/// What is known about takedowns, mirrors, branches and picture accuracy, tried in order:
/// VIPortLive's launcher feed (PortWatch's tracker with VIPortLive's corrections and hidden
/// entries applied), then PortWatch's own file if VIPortLive is down. It is laid over
/// actiVIty's list, and is the whole list while actiVIty can't be read.
pub const PROJECT_SOURCES: &[(&str, &str)] = &[
    ("VIPortLive", "https://viportlive.com/api/launcher"),
    ("PortWatch", "https://portwatch-vi.xyz/data/tracker.json"),
];

/// A pinned port: name, `owner/name` on GitHub, branch, the cards it is made for, summary.
pub type Pinned = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static [&'static str],
    &'static str,
);

/// Ports this launcher always lists, after the feed's when the feed does not list them already.
/// VILauncher Plus lists its maker's own larp-amd branch here.
pub const PINNED_PROJECTS: &[Pinned] = &[(
    "larp-amd (VILauncher Plus)",
    "xKineticK/larp-amd",
    Some("amd/fgfix-4.6.1"),
    &["AMD", "NVIDIA"],
    "larp-amd 4.6.1 with fixes for AMD FSR frame generation (LARP_FG_FIX) and a display size setting (LARP_DISPLAY_SIZE). VILauncher Plus's own port.",
)];

/// The Discord application whose name shows as "Playing ..." on the player's profile, when they
/// turn on Settings > General > "Show what I'm playing on Discord" (discord.rs). Paste the
/// application ID from discord.com/developers/applications here. While it is empty the
/// feature does nothing and its setting is hidden.
pub const DISCORD_APP_ID: &str = "";

/// The folder under the system's data folder: projects, pictures and
/// settings. Windows: `%LOCALAPPDATA%` / `%APPDATA%`. macOS: both are
/// `~/Library/Application Support`, the app's own folder there.
pub const FOLDER: &str = "VILauncher Plus";
/// The launcher's earlier names: settings are carried over from these and
/// already installed projects are found there (see `migrate_old_folders`).
pub const LEGACY_FOLDERS: &[&str] = &["Mandyhub", "VI Launcher"];

/// The data folder (projects, pictures): `%LOCALAPPDATA%` on Windows, the
/// platform's own data folder elsewhere.
pub fn local_base() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(Into::into)
            .unwrap_or_else(data_base)
    }
    #[cfg(not(windows))]
    {
        data_base()
    }
}

/// The settings folder: `%APPDATA%` on Windows, the platform's own data
/// folder elsewhere.
pub fn roaming_base() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(Into::into)
            .unwrap_or_else(data_base)
    }
    #[cfg(not(windows))]
    {
        data_base()
    }
}

/// `~/Library/Application Support` on macOS, `$XDG_DATA_HOME` (else
/// `~/.local/share`) elsewhere.
fn data_base() -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if cfg!(target_os = "macos") {
        return home
            .map(|h| h.join("Library").join("Application Support"))
            .unwrap_or_else(|| ".".into());
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(Into::into)
        .or_else(|| home.map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| ".".into())
}

/// What the launcher calls itself to web servers.
pub const USER_AGENT: &str = concat!("VILauncher-Plus/", env!("CARGO_PKG_VERSION"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_and_projects_folders_are_under_one_data_folder() {
        if cfg!(windows) {
            return;
        }
        // On macOS the roaming and local folders are the same Application
        // Support folder, so settings and projects never split apart.
        assert_eq!(local_base(), roaming_base());
        if cfg!(target_os = "macos") {
            assert!(local_base().ends_with("Library/Application Support"));
        }
    }

    #[test]
    fn the_release_asset_matches_the_system() {
        if cfg!(windows) {
            assert_eq!(RELEASE_ASSET, "VILauncher-Plus.exe");
        }
        if cfg!(target_os = "macos") {
            assert!(RELEASE_ASSET.ends_with(".app.tar.gz"));
        }
    }
}
