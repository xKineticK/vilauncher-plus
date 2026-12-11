//! A report for a problem the launcher could not fix: a GitHub issue opened
//! with the log filled in, and the same text to copy. The launcher sends
//! nothing itself; the player reads the issue on GitHub and submits it there.

use serde::Serialize;

/// Where VILauncher's own problems are reported.
pub(crate) const LAUNCHER_REPO: &str = "xKineticK/vilauncher-plus";
/// The longest issue link, encoded. Windows does not take a much longer link as
/// a web address and opens the Documents folder instead (issue #104), so the
/// link holds the end of the log and the full report goes on the clipboard.
pub(crate) const LINK_LIMIT: usize = 2000;
/// The last lines of the log that go in the report.
const LOG_LINES: usize = 150;

#[derive(Serialize)]
pub(crate) struct Report {
    pub title: String,
    /// The whole report, for Copy (an AI agent can rewrite it from here).
    pub text: String,
    pub launcher_url: String,
    /// The project's own repo, when it is on GitHub.
    pub build_url: Option<String>,
}

pub(crate) struct Facts<'a> {
    pub project: &'a str,
    pub repo: &'a str,
    pub stage: &'a str,
    pub log: &'a [String],
    pub gpus: Vec<String>,
    pub cpu: Option<String>,
    pub ram_gb: Option<f64>,
    /// Text that must not leave the PC: the user's name, folders on this PC.
    pub private: Vec<String>,
}

/// Everything that must not leave the PC, for every scrub (saved job logs, problem
/// reports, the diagnostic summary): the system's names and folders
/// ([`private_paths`]) plus the folders the player chose (`chosen`: the install,
/// cache, saves and game folders, a local program's folder).
pub(crate) fn private_text(
    workspace: &std::path::Path,
    chosen: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut private = private_paths(workspace);
    private.extend(chosen);
    private.retain(|s| !s.trim().is_empty());
    private
}

/// Names and folders that must not leave the PC: the user's name, their home
/// folder, mounted volumes, the host name, a proxy and `workspace`, on Windows
/// (`C:\Users\alice`) and macOS (`/Users/alice`, `/Volumes/Backup`) alike.
fn private_paths(workspace: &std::path::Path) -> Vec<String> {
    let mut private: Vec<String> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = std::path::PathBuf::from(home);
        let names = |dir: &std::path::Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let cloud = names(&home.join("Library").join("CloudStorage"));
        private.extend(home_secrets(&home, &names(&home), &cloud));
        private.push(home.to_string_lossy().into_owned());
    }
    // OneDrive's folders, whose names carry an organisation's (`OneDrive - Contoso Ltd`).
    for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
        if let Some(value) = std::env::var_os(var) {
            let path = std::path::PathBuf::from(value);
            if let Some(name) = path.file_name() {
                private.extend(cloud_names(&name.to_string_lossy()));
            }
            private.push(path.to_string_lossy().into_owned());
        }
    }
    for var in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(value) = std::env::var(var) {
            private.push(value);
        }
    }
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(value) = std::env::var(var) {
            private.push(value);
        }
    }
    if cfg!(target_os = "macos") {
        if let Ok(output) = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            private.push(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
        if let Ok(entries) = std::fs::read_dir("/Volumes") {
            private.extend(
                entries
                    .flatten()
                    .map(|entry| entry.path().to_string_lossy().into_owned()),
            );
        }
    }
    private.push(workspace.to_string_lossy().into_owned());
    // A proxy in the environment, with any user name and password in it.
    private.extend(crate::proxy::private_values());
    private.retain(|s| !s.trim().is_empty());
    private
}

/// Folders a home folder holds on any PC (Windows, macOS, Linux), lower case: kept in
/// shared logs, since they say nothing about the player and help to read a path.
const STANDARD_HOME_FOLDERS: &[&str] = &[
    "3d objects",
    "appdata",
    "application data",
    "applications",
    "contacts",
    "cookies",
    "desktop",
    "documents",
    "downloads",
    "favorites",
    "library",
    "links",
    "local settings",
    "movies",
    "music",
    "my documents",
    "nethood",
    "pictures",
    "printhood",
    "public",
    "recent",
    "saved games",
    "searches",
    "sendto",
    "snap",
    "start menu",
    "templates",
    "videos",
];

/// What must not leave the PC among the entries right under `home` (`names`) and in
/// macOS's `~/Library/CloudStorage` (`cloud`): every entry that is not a standard folder
/// (or a dot folder such as `.cargo`) as a whole path, and a OneDrive or cloud folder's
/// name, with the organisation in it, on its own as well.
fn home_secrets(home: &std::path::Path, names: &[String], cloud: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("onedrive") {
            out.extend(cloud_names(name));
        } else if lower.starts_with('.')
            || lower.starts_with("ntuser")
            || STANDARD_HOME_FOLDERS.contains(&lower.as_str())
        {
            continue;
        }
        out.push(home.join(name).to_string_lossy().into_owned());
    }
    let storage = home.join("Library").join("CloudStorage");
    for name in cloud {
        out.extend(cloud_names(name));
        out.push(storage.join(name).to_string_lossy().into_owned());
    }
    out
}

/// A cloud folder's name (`OneDrive - Contoso Ltd`, `OneDrive-Contoso`,
/// `GoogleDrive-alice@example.com`) and the account or organisation after its provider,
/// when there is one.
fn cloud_names(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if let Some((_, rest)) = name.split_once('-') {
        let rest = rest.trim();
        if rest.len() >= 3 {
            out.push(rest.to_string());
        }
    }
    out
}

/// Removes every private string from `text`, longest first, in any letter case and
/// with any run of slashes standing for any other (`C:\Users\Alice`, `c:/users/alice`
/// and the escaped `C:\\Users\\Alice` a debug print writes), then the folder name
/// after any `Users\`, `/home/` or `Documents and Settings\` whatever its length, then
/// machine identifiers: MAC addresses and Steam IDs.
///
/// A name is cut only as a whole word, so the account `User` does not cut `Users`;
/// a one- or two-letter name only as a whole path segment (`\LQ\`), so it does not
/// cut every word.
pub(crate) fn scrub(text: &str, private: &[String]) -> String {
    let mut secrets: Vec<String> = private
        .iter()
        .map(|s| s.trim().trim_end_matches(['/', '\\']).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let mut out = text.to_string();
    for secret in &secrets {
        out = replace_secret(&out, secret);
    }
    scrub_identifiers(&scrub_home_folders(&out))
}

const PRIVATE: &str = "<private>";

fn is_separator(c: u8) -> bool {
    c == b'\\' || c == b'/'
}

/// `text` with every `secret` made `<private>`: ASCII letters in any case, any run of
/// slashes for any other, on word or (for a short name) path-segment boundaries.
fn replace_secret(text: &str, secret: &str) -> String {
    let (t, s) = (text.as_bytes(), secret.as_bytes());
    let short = secret.chars().count() < 3;
    let mut out = String::with_capacity(text.len());
    let (mut i, mut last) = (0, 0);
    while i < t.len() {
        // What an earlier, longer secret left is never cut again.
        if t[i..].starts_with(PRIVATE.as_bytes()) {
            i += PRIVATE.len();
            continue;
        }
        match secret_end(t, i, s) {
            Some(end) if on_boundaries(t, i, end, s, short) => {
                out.push_str(&text[last..i]);
                out.push_str(PRIVATE);
                i = end;
                last = end;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Where `secret` ends if it starts at `start` in `t`.
fn secret_end(t: &[u8], start: usize, s: &[u8]) -> Option<usize> {
    let (mut i, mut j) = (start, 0);
    while j < s.len() {
        if is_separator(s[j]) {
            while j < s.len() && is_separator(s[j]) {
                j += 1;
            }
            let from = i;
            while i < t.len() && is_separator(t[i]) {
                i += 1;
            }
            if i == from {
                return None;
            }
        } else {
            if i >= t.len() || !t[i].eq_ignore_ascii_case(&s[j]) {
                return None;
            }
            i += 1;
            j += 1;
        }
    }
    Some(i)
}

/// Whether a match of `s` at `start..end` stands on its own: not inside a longer word
/// (`User` in `Users`) and, for a short name, between path separators (`\LQ\`, `/LQ"`).
fn on_boundaries(t: &[u8], start: usize, end: usize, s: &[u8], short: bool) -> bool {
    let before = start.checked_sub(1).map(|k| t[k]);
    let after = t.get(end).copied();
    if short {
        return before.is_some_and(is_separator)
            && after.is_none_or(|c| {
                is_separator(c) || matches!(c, b'"' | b'\'' | b'`') || c.is_ascii_whitespace()
            });
    }
    let word = |c: u8| c.is_ascii_alphanumeric();
    let (first, last) = (s[0], s[s.len() - 1]);
    !(word(first) && before.is_some_and(word)) && !(word(last) && after.is_some_and(word))
}

/// `text` with the folder after `Users\`, `/home/` or `Documents and Settings\` made
/// `<private>`, with either slash, single or doubled (an escaped path), whatever the
/// name: the fallback for a home folder that is not this PC's own (another account's,
/// a build machine's). Shared names (`Public`, `Default`) stay, and so do web links.
fn scrub_home_folders(text: &str) -> String {
    use std::sync::OnceLock;
    static HOME: OnceLock<regex::Regex> = OnceLock::new();
    let home = HOME.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)((?:[A-Za-z]:)?[\\/]+(?:Users|home|Documents and Settings)[\\/]+)([^\\/\r\n"'`\t<>|:*?]+)"#,
        )
        .unwrap()
    });
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for c in home.captures_iter(text) {
        let (whole, name) = (c.get(0).unwrap(), c.get(2).unwrap());
        // A web link (`https://example.com/home/page`) is not a folder.
        let token_start = text[..whole.start()]
            .rfind(char::is_whitespace)
            .map_or(0, |k| k + 1);
        if text[token_start..whole.start()].contains("://") {
            continue;
        }
        // A name ends at a slash; at the path's end it ends at a space or a mark.
        let mut value = name.as_str();
        if !text[name.end()..].starts_with(['\\', '/']) {
            value = value.split(char::is_whitespace).next().unwrap_or("");
        }
        let value = value.trim_end_matches(|ch: char| ch.is_whitespace() || ".,;)]}".contains(ch));
        let lower = value.to_ascii_lowercase();
        if value.is_empty()
            || value.starts_with(['%', '$', '~', '*', '['])
            || matches!(
                lower.as_str(),
                "public" | "default" | "default user" | "all users" | "shared"
            )
        {
            continue;
        }
        out.push_str(&text[last..name.start()]);
        out.push_str(PRIVATE);
        last = name.start() + value.len();
    }
    out.push_str(&text[last..]);
    out
}

/// `text` with MAC addresses (`00:1A:2B:3C:4D:5E`, `00-1a-...`) and Steam IDs (the
/// 17-digit `7656119...` form and `[U:1:n]`) made `<private>`.
fn scrub_identifiers(text: &str) -> String {
    let b = text.as_bytes();
    let joined = |c: u8| c.is_ascii_alphanumeric() || c == b':' || c == b'-';
    let mut out = String::with_capacity(text.len());
    let (mut i, mut last) = (0, 0);
    while i < b.len() {
        let len = if i > 0 && joined(b[i - 1]) {
            None
        } else {
            identifier_at(b, i)
        };
        match len {
            Some(len) if b.get(i + len).is_none_or(|&c| !joined(c)) => {
                out.push_str(&text[last..i]);
                out.push_str("<private>");
                i += len;
                last = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[last..]);
    out
}

/// The length of a MAC address or Steam ID starting at `i`, if one does.
fn identifier_at(b: &[u8], i: usize) -> Option<usize> {
    let rest = &b[i..];
    if rest.starts_with(b"7656119") {
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        return (digits == 17).then_some(17);
    }
    if rest.starts_with(b"[U:1:") {
        let digits = rest[5..].iter().take_while(|c| c.is_ascii_digit()).count();
        return (digits > 0 && rest.get(5 + digits) == Some(&b']')).then_some(6 + digits);
    }
    let mac = rest.get(..17)?;
    let sep = mac[2];
    let ok = (sep == b':' || sep == b'-')
        && mac.iter().enumerate().all(|(k, &c)| {
            if k % 3 == 2 {
                c == sep
            } else {
                c.is_ascii_hexdigit()
            }
        });
    ok.then_some(17)
}

/// The GitHub issue link for `repo` (owner/name) with the title and body filled in.
fn issue_url(repo: &str, title: &str, body: &str) -> Option<String> {
    let mut url = url::Url::parse(&format!("https://github.com/{repo}/issues/new")).ok()?;
    url.query_pairs_mut()
        .append_pair("title", title)
        .append_pair("body", body);
    Some(url.into())
}

/// `owner/name` on GitHub, from a project's repo field (not a link to another site).
fn github_repo(repo: &str) -> Option<&str> {
    let mut parts = repo.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    (parts.next().is_none() && !repo.contains("://") && plain(owner) && plain(name)).then_some(repo)
}

/// The longest prefix of `text` within `limit` bytes, cut on a character boundary.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The report's name for a system (Rust's `std::env::consts::OS`).
fn system_name(os: &str) -> &str {
    match os {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

pub(crate) fn make(f: &Facts) -> Report {
    let scrubbed: Vec<String> = f
        .log
        .iter()
        .map(|line| scrub(&plain(line), &f.private))
        .collect();
    let tail = &scrubbed[scrubbed.len().saturating_sub(LOG_LINES)..];
    let stage = scrub(f.stage, &f.private);
    let title = format!("{}: {}", f.project, cut(stage.trim(), 120));

    let gpus = if f.gpus.is_empty() {
        "not found".to_string()
    } else {
        f.gpus.join(", ")
    };
    let cpu = f.cpu.clone().unwrap_or_else(|| "not found".to_string());
    let ram = f
        .ram_gb
        .map(|g| format!("{g} GB"))
        .unwrap_or_else(|| "not found".to_string());
    // The system, so a build error is read for the right one (#345 was taken for Windows).
    let system = system_name(std::env::consts::OS);
    let head = format!(
        "## What happened\n<!-- What did you do, and what did you expect? -->\n\n\
         ## Launcher\n- VILauncher {}\n- System: {system}\n- CPU: {cpu}\n- GPU: {gpus}\n- Memory: {ram}\n\n\
         ## Project\n- {} (`{}`)\n- Last stage: {stage}\n\n",
        env!("CARGO_PKG_VERSION"),
        scrub(f.project, &f.private),
        scrub(f.repo, &f.private),
    );
    let text = format!(
        "{head}## Log (last {} lines)\n```text\n{}\n```\n",
        tail.len(),
        tail.join("\n"),
    );
    let link_body = link_body(&head, tail, &title);
    Report {
        launcher_url: issue_url(LAUNCHER_REPO, &title, &link_body).unwrap_or_default(),
        build_url: github_repo(f.repo).and_then(|r| issue_url(r, &title, &link_body)),
        title,
        text,
    }
}

/// What the issue link says when the whole log does not fit in it.
const CUT_NOTE: &str =
    "_The full report, with the whole log, is on your clipboard: paste it here in place of this one._";

/// The body for the issue link: the facts and as many of the last log lines as keep the
/// link to either repo (up to the longest name GitHub allows) within `LINK_LIMIT`.
fn link_body(head: &str, tail: &[String], title: &str) -> String {
    let repo = format!("{}/{}", "o".repeat(39), "n".repeat(100));
    let fits = |body: &str| issue_url(&repo, title, body).is_some_and(|u| u.len() <= LINK_LIMIT);
    let whole = format!(
        "{head}## Log (last {} lines)\n```text\n{}\n```\n",
        tail.len(),
        tail.join("\n")
    );
    if fits(&whole) {
        return whole;
    }
    // Lines from the end while they fit: the stop is nearly always in the last lines.
    let body = |kept: usize| {
        format!(
            "{head}## Log (last {kept} of {} lines)\n```text\n{}\n```\n\n{CUT_NOTE}\n",
            tail.len(),
            tail[tail.len() - kept..].join("\n")
        )
    };
    let mut kept = 0;
    while kept < tail.len() && fits(&body(kept + 1)) {
        kept += 1;
    }
    let short = body(kept);
    if fits(&short) {
        short
    } else {
        // Facts too long for a link (a long GPU list, say): the note alone.
        CUT_NOTE.to_string()
    }
}

/// `line` without terminal colour codes (`ESC [ ... letter`), which read as noise on GitHub.
pub(crate) fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// The last lines of the project's job log that go in the diagnostic summary.
const SUMMARY_LOG_LINES: usize = 60;

/// What the diagnostic summary is made of. Everything here is already known to the
/// launcher; nothing is probed for the summary. The driver version and the OS build are
/// not recorded anywhere yet, so the summary says so.
pub(crate) struct SummaryFacts<'a> {
    pub launcher_version: &'a str,
    pub project: &'a str,
    /// The project's folder name under `repos\`, which names its log file.
    pub slug: &'a str,
    /// The commit the installed build was made from, when recorded.
    pub commit: Option<String>,
    /// The launch's `NAME=value` lines; only the `VICTORY_*` ones are shown.
    pub switches: &'a str,
    pub gpus: Vec<crate::system::Gpu>,
    pub ram_gb: Option<f64>,
    /// The project's last job log lines (the header is not included), when a log exists.
    pub log_tail: Option<Vec<String>>,
    /// Text that must not leave the PC (see `private_paths`).
    pub private: Vec<String>,
}

/// The `VICTORY_NAME=value` and `KLBF_NAME=value` lines of a launch, names and values only.
/// A value that is not a plain token (anything with a slash, a colon or a space) is replaced
/// by a note, so a path never reaches the summary.
fn switch_lines(extra: &str) -> Vec<String> {
    extra
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            let (name, value) = line.split_once('=').unwrap_or((line, ""));
            if !crate::script_preset::is_switch_name(name) {
                return None;
            }
            if value.is_empty() {
                return Some(name.to_string());
            }
            let plain = value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
            Some(if plain {
                format!("{name}={value}")
            } else {
                format!("{name}=(value not shown)")
            })
        })
        .collect()
}

/// The plain-text summary for a bug report, in a fixed order, English throughout.
pub(crate) fn diagnostic_summary(f: &SummaryFacts) -> String {
    let mut lines: Vec<String> = vec![
        "VILauncher diagnostic summary".to_string(),
        format!("Launcher: VILauncher {}", f.launcher_version),
        format!("Project: {}", f.project),
        format!("Project folder: {}", f.slug),
        format!("Commit: {}", f.commit.as_deref().unwrap_or("not recorded")),
        "Switches:".to_string(),
    ];
    let switches = switch_lines(f.switches);
    if switches.is_empty() {
        lines.push("  none set".to_string());
    }
    lines.extend(switches.into_iter().map(|s| format!("  {s}")));
    lines.push("Graphics:".to_string());
    if f.gpus.is_empty() {
        lines.push("  not found".to_string());
    }
    for gpu in &f.gpus {
        let vram = gpu
            .vram_gb
            .map(|gb| format!("{gb} GB"))
            .unwrap_or_else(|| "not found".to_string());
        lines.push(format!(
            "  {}; driver: not recorded; video memory: {vram}",
            gpu.name
        ));
    }
    lines.push(format!(
        "Memory: {}",
        f.ram_gb
            .map(|gb| format!("{gb} GB"))
            .unwrap_or_else(|| "not found".to_string())
    ));
    lines.push("OS build: not recorded".to_string());
    match &f.log_tail {
        Some(tail) => {
            let start = tail.len().saturating_sub(SUMMARY_LOG_LINES);
            lines.push(format!(
                "Log (last {} lines of {}.log):",
                tail.len() - start,
                f.slug
            ));
            lines.extend(tail[start..].iter().cloned());
        }
        None => lines.push("Log: no log yet".to_string()),
    }
    let text = lines.join("\n");
    scrub(&text, &f.private) + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts<'a>(log: &'a [String], repo: &'a str) -> Facts<'a> {
        Facts {
            project: "Victory",
            repo,
            stage: "Fix and verify failed: the game files are missing",
            log,
            gpus: vec!["NVIDIA GeForce RTX 4060".into()],
            cpu: Some("AMD Ryzen 7".into()),
            ram_gb: Some(16.0),
            private: vec!["alice".into(), "C:\\Users\\alice\\Games".into()],
        }
    }

    #[test]
    fn private_names_and_folders_never_reach_the_report() {
        let log = vec![
            "Looking in C:\\Users\\alice\\Games\\GTA".to_string(),
            "Looking in C:/Users/alice/Games/GTA".to_string(),
            "Hello alice".to_string(),
        ];
        let report = make(&facts(&log, "owner/victory"));
        assert!(!report.text.contains("alice"), "{}", report.text);
        assert!(!report.launcher_url.contains("alice"));
        assert!(report.text.contains("<private>"));
    }

    #[test]
    fn links_point_at_the_launcher_and_the_build_repo() {
        let log = vec!["ERROR: missing".to_string()];
        let report = make(&facts(&log, "owner/victory"));
        assert!(report
            .launcher_url
            .starts_with("https://github.com/xKineticK/vilauncher-plus/issues/new?"));
        assert!(report
            .build_url
            .as_deref()
            .unwrap()
            .starts_with("https://github.com/owner/victory/issues/new?"));
        // A repo given as a link is not on GitHub's issue form for this owner.
        let link = make(&facts(&log, "https://example.com/x.git"));
        assert!(link.build_url.is_none());
    }

    #[test]
    fn long_logs_are_cut_for_the_link_but_kept_in_the_text() {
        let log: Vec<String> = (0..2000).map(|i| format!("line {i} ünïcode")).collect();
        let report = make(&facts(&log, "owner/victory"));
        assert!(report.text.contains("line 1999"));
        assert!(report.launcher_url.len() <= LINK_LIMIT);
        // The link keeps the last lines, where the stop is, and says where the rest is.
        let body = body_of(&report.launcher_url);
        assert!(body.contains("line 1999"), "{body}");
        assert!(!body.contains("line 1849"), "{body}");
        assert!(body.contains("on your clipboard"));
        assert!(body.contains("- Memory: 16 GB"));
        let system = format!("- System: {}", system_name(std::env::consts::OS));
        assert!(body.contains(&system), "{body}");
    }

    #[test]
    fn the_report_names_the_system() {
        assert_eq!(system_name("windows"), "Windows");
        assert_eq!(system_name("macos"), "macOS");
        assert_eq!(system_name("linux"), "Linux");
        assert_eq!(system_name("freebsd"), "freebsd");
    }

    fn body_of(url: &str) -> String {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "body")
            .unwrap()
            .1
            .into_owned()
    }

    #[test]
    fn links_stay_short_and_encoded_for_a_log_full_of_colour_codes() {
        // Issue #104: a long link full of escaped colour codes opened Documents on Windows.
        let log: Vec<String> = (0..150)
            .map(|i| {
                format!("\x1b[2m2026-11-30T00:01:46Z\x1b[0m \x1b[32m INFO\x1b[0m line {i} & 50% #x ?a=b \"q\"")
            })
            .collect();
        let repo = format!("{}/{}", "o".repeat(39), "n".repeat(100));
        let report = make(&facts(&log, &repo));
        for url in [&report.launcher_url, report.build_url.as_ref().unwrap()] {
            assert!(url.len() <= LINK_LIMIT, "{}", url.len());
            assert!(url.is_ascii());
            assert!(
                !url.chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == '"'),
                "{url}"
            );
            let body = body_of(url);
            assert!(body.contains("line 149 & 50% #x ?a=b \"q\""), "{body}");
            assert!(!body.contains('\u{1b}'));
        }
        assert!(!report.text.contains('\u{1b}'));
        assert!(report
            .text
            .contains("\n2026-11-30T00:01:46Z  INFO line 0 &"));
    }

    #[test]
    fn a_short_log_goes_in_the_link_whole() {
        let log = vec!["ERROR: missing".to_string()];
        let report = make(&facts(&log, "owner/victory"));
        assert!(report.launcher_url.len() <= LINK_LIMIT);
        let body = body_of(&report.launcher_url);
        assert!(!body.contains("clipboard"));
        assert!(body.contains("## Log (last 1 lines)\n```text\nERROR: missing\n```"));
    }

    #[test]
    fn macos_paths_and_names_are_scrubbed() {
        let private = vec![
            "/Users/esperance".to_string(),
            "/Volumes/Backup".to_string(),
            "esperance".to_string(),
            "Esperances-MacBook-Pro".to_string(),
        ];
        let text = "warning in /Users/esperance/Library/Application Support/VILauncher (Esperances-MacBook-Pro)";
        let scrubbed = scrub(text, &private);
        assert!(!scrubbed.contains("esperance"), "{scrubbed}");
        assert!(!scrubbed.contains("/Volumes/Backup"));
        assert!(scrubbed.contains("<private>"));
        // The home folder is cut whole, before the bare name can split it.
        assert!(scrubbed.starts_with("warning in <private>/Library"));
    }

    #[test]
    fn an_organisation_in_a_onedrive_folder_never_reaches_a_shared_log() {
        let home = std::path::Path::new(r"C:\Users\alice");
        let names = [
            "OneDrive - Fabrikam Widgets",
            "Documents",
            "AppData",
            ".cargo",
            "NTUSER.DAT",
            "Fabrikam Projects",
        ]
        .map(String::from);
        let mut private = home_secrets(home, &names, &[]);
        private.push(home.to_string_lossy().into_owned());
        let text = [
            r"Reading C:\Users\alice\OneDrive - Fabrikam Widgets\Documents\GTA V\settings.xml",
            r"Built in C:\Users\alice\Fabrikam Projects\vil",
            r"Cache in C:\Users\alice\AppData\Local\VILauncher and C:\Users\alice\.cargo\bin",
            "synced by Fabrikam Widgets",
        ]
        .join("\n");
        let scrubbed = scrub(&text, &private);
        assert!(!scrubbed.contains("Fabrikam"), "{scrubbed}");
        assert!(!scrubbed.contains("alice"), "{scrubbed}");
        assert!(scrubbed.contains(r"Reading <private>\Documents\GTA V\settings.xml"));
        assert!(scrubbed.contains(r"Built in <private>\vil"));
        // Standard folders stay, so a path can still be read.
        assert!(scrubbed.contains(r"<private>\AppData\Local\VILauncher and <private>\.cargo\bin"));
    }

    #[test]
    fn a_macos_cloud_storage_folder_is_scrubbed() {
        let home = std::path::Path::new("/Users/alice");
        let names = ["Library", "Movies", "OneDrive - Fabrikam Widgets"].map(String::from);
        let cloud = ["OneDrive-Fabrikam", "GoogleDrive-alice@example.com"].map(String::from);
        let mut private = home_secrets(home, &names, &cloud);
        private.push("/Users/alice".into());
        let text = "open /Users/alice/Library/CloudStorage/OneDrive-Fabrikam/Saves/x.dat \
                    and /Users/alice/Library/CloudStorage/GoogleDrive-alice@example.com/y \
                    in /Users/alice/Movies (Fabrikam)";
        let scrubbed = scrub(text, &private);
        assert!(!scrubbed.contains("Fabrikam"), "{scrubbed}");
        assert!(!scrubbed.contains("alice"), "{scrubbed}");
        assert!(
            scrubbed.contains("open <private>/Saves/x.dat"),
            "{scrubbed}"
        );
        assert!(scrubbed.contains("in <private>/Movies"), "{scrubbed}");
    }

    #[test]
    fn a_three_letter_name_is_scrubbed_in_any_case_and_a_shorter_one_is_kept() {
        let private = vec![
            r"C:\Users\Bob".to_string(),
            "Bob".to_string(),
            "al".to_string(),
        ];
        let scrubbed = scrub(r"c:\users\bob\x by bob and BOB, also all", &private);
        assert!(!scrubbed.to_lowercase().contains("bob"), "{scrubbed}");
        assert_eq!(
            scrubbed,
            r"<private>\x by <private> and <private>, also all"
        );
    }

    #[test]
    fn a_two_letter_name_never_reaches_a_report_in_any_path_form() {
        // Issue #371: `LQ` was left in an escaped path a debug print wrote.
        let private = vec![r"C:\Users\LQ".to_string(), "LQ".to_string()];
        let cases = [
            (
                r#"ERROR: "C:\\Users\\LQ\\AppData\\Local\\VILauncher\\target\\victory.exe""#,
                r#"ERROR: "<private>\\AppData\\Local\\VILauncher\\target\\victory.exe""#,
            ),
            (r"open C:\\Users\\LQ", r"open <private>"),
            (r"C:\Users\LQ\AppData", r"<private>\AppData"),
            ("c:/users/lq/.cargo/bin", "<private>/.cargo/bin"),
            (
                r"D:\games\LQ\x and LQ said hi",
                r"D:\games\<private>\x and LQ said hi",
            ),
            ("SQL QUERY LQx", "SQL QUERY LQx"),
        ];
        for (text, want) in cases {
            assert_eq!(scrub(text, &private), want, "{text}");
        }
    }

    #[test]
    fn the_name_user_does_not_cut_users() {
        // Issue #379: the account `User` came out as `C:\\<private>s\\<private>`.
        let private = vec![r"C:\Users\User".to_string(), "User".to_string()];
        let cases = [
            (
                r#""C:\\Users\\User\\.cargo\\bin""#,
                r#""<private>\\.cargo\\bin""#,
            ),
            (r"C:\Users\User\.cargo", r"<private>\.cargo"),
            ("/c/Users/User/x", "/c/Users/<private>/x"),
            ("Users of User here", "Users of <private> here"),
        ];
        for (text, want) in cases {
            assert_eq!(scrub(text, &private), want, "{text}");
        }
    }

    #[test]
    fn the_last_error_line_with_an_escaped_exe_path_is_scrubbed() {
        // Issue #386: the line above was scrubbed, the final `ERROR:` line (a debug print of
        // the program's path, backslashes doubled) kept `Mirko`. Windows makes the profile
        // folder from the first letters of a Microsoft account, so USERNAME may not match it.
        let line = r#"ERROR: "C:\\Users\\Mirko\\AppData\\Local\\VILauncher\\target\\git-c53380173b060f151679f84280c4a5fe\\release\\larp.exe" ended with exit code: 1"#;
        let workspace = vec![
            r"C:\Users\Mirko\AppData\Local\VILauncher".to_string(),
            "Mirkos".to_string(),
        ];
        assert_eq!(
            scrub(line, &workspace),
            r#"ERROR: "<private>\\target\\git-c53380173b060f151679f84280c4a5fe\\release\\larp.exe" ended with exit code: 1"#
        );
        // Nothing known about this PC: the home folder's name still goes.
        let unknown = scrub(line, &[]);
        assert!(!unknown.contains("Mirko"), "{unknown}");
        assert!(
            unknown.starts_with(r#"ERROR: "C:\\Users\\<private>\\AppData"#),
            "{unknown}"
        );
        // Through the whole report too.
        let log = vec![
            r"Error: no replacement shaders: C:\Users\Mirko\AppData\Local\VILauncher\target\shader-replace".to_string(),
            line.to_string(),
        ];
        let mut f = facts(&log, "owner/larp");
        f.private = workspace;
        let report = make(&f);
        assert!(!report.text.contains("Mirko"), "{}", report.text);
        assert!(!report.launcher_url.contains("Mirko"));
    }

    #[test]
    fn any_home_folder_name_is_scrubbed_even_when_unknown() {
        let cases = [
            (
                r#"at "C:\\Users\\LQ\\x""#,
                r#"at "C:\\Users\\<private>\\x""#,
            ),
            (r#"at "C:\\Users\\LQ""#, r#"at "C:\\Users\\<private>""#),
            (r"C:\Users\Jo Ann\AppData", r"C:\Users\<private>\AppData"),
            (r"C:\Users\Q", r"C:\Users\<private>"),
            (
                "/home/runner/work and more",
                "/home/<private>/work and more",
            ),
            ("in /Users/zoe.", "in /Users/<private>."),
            ("/home/bo is here", "/home/<private> is here"),
            (r"C:/Users/Public/Documents", r"C:/Users/Public/Documents"),
            (
                "see https://example.com/home/page",
                "see https://example.com/home/page",
            ),
            (r"C:\Users\<private>\x", r"C:\Users\<private>\x"),
        ];
        for (text, want) in cases {
            assert_eq!(scrub(text, &[]), want, "{text}");
        }
    }

    #[test]
    fn mac_addresses_and_steam_ids_are_scrubbed() {
        let text = "mac 00-1A-2B-3C-4D-5E id 76561198012345678 [U:1:42] build 7656119 abcd:00:11:22:33:44:55";
        assert_eq!(
            scrub(text, &[]),
            "mac <private> id <private> <private> build 7656119 abcd:00:11:22:33:44:55"
        );
    }

    #[test]
    fn scrub_handles_both_slashes_and_longest_first() {
        let private = vec!["C:\\Users\\alice".to_string(), "alice".to_string()];
        assert_eq!(
            scrub("C:/Users/alice/x alice", &private),
            "<private>/x <private>"
        );
    }

    #[test]
    fn the_summary_has_its_fields_in_a_fixed_order() {
        let log = vec!["Playing".to_string(), "frame 1".to_string()];
        let text = diagnostic_summary(&SummaryFacts {
            launcher_version: "1.1.0",
            project: "Victory",
            slug: "owner_victory",
            commit: Some("abc1234".into()),
            switches: "VICTORY_A=1\nVICTORY_B=2",
            gpus: vec![crate::system::Gpu {
                name: "NVIDIA GeForce RTX 4060".into(),
                vendor: crate::system::Vendor::Nvidia,
                vram_gb: Some(8.0),
            }],
            ram_gb: Some(16.0),
            log_tail: Some(log),
            private: vec![],
        });
        let order = [
            "VILauncher diagnostic summary",
            "Launcher: VILauncher 1.1.0",
            "Project: Victory",
            "Project folder: owner_victory",
            "Commit: abc1234",
            "Switches:",
            "Graphics:",
            "Memory: 16 GB",
            "OS build: not recorded",
            "Log (last 2 lines of owner_victory.log):",
        ];
        let mut at = 0;
        for marker in order {
            let found = text[at..]
                .find(marker)
                .unwrap_or_else(|| panic!("{marker} out of order:\n{text}"));
            at += found + marker.len();
        }
        assert!(
            text.contains("driver: not recorded; video memory: 8 GB"),
            "{text}"
        );
        assert!(text.contains("  VICTORY_A=1\n  VICTORY_B=2"), "{text}");
        assert!(text.ends_with("frame 1\n"));
    }

    #[test]
    fn unknown_facts_say_not_recorded_or_not_found() {
        let text = diagnostic_summary(&SummaryFacts {
            launcher_version: "1.1.0",
            project: "Victory",
            slug: "owner_victory",
            commit: None,
            switches: "PATH=C:\\x\nVICTORY_ONLY",
            gpus: vec![],
            ram_gb: None,
            log_tail: None,
            private: vec![],
        });
        assert!(text.contains("Commit: not recorded"));
        assert!(text.contains("Graphics:\n  not found"));
        assert!(text.contains("Memory: not found"));
        assert!(text.contains("Log: no log yet"));
        // Only the VICTORY_ line is shown, and without a value it shows the name alone.
        assert!(
            text.contains("Switches:\n  VICTORY_ONLY\nGraphics:"),
            "{text}"
        );
        assert!(!text.contains("PATH"));
    }

    #[test]
    fn switch_values_that_are_paths_and_home_folders_are_never_shown() {
        let private = vec!["C:\\Users\\alice".to_string(), "alice".to_string()];
        let text = diagnostic_summary(&SummaryFacts {
            launcher_version: "1.1.0",
            project: "Victory",
            slug: "owner_victory",
            commit: None,
            switches: "VICTORY_DIR=C:\\Users\\alice\\Games\nVICTORY_X=1 2",
            gpus: vec![],
            ram_gb: None,
            log_tail: Some(vec!["Looking in C:/Users/alice/Games".to_string()]),
            private,
        });
        assert!(!text.contains("alice"), "{text}");
        assert!(text.contains("Looking in <private>/Games"), "{text}");
        assert!(text.contains("VICTORY_DIR=(value not shown)"));
        assert!(text.contains("VICTORY_X=(value not shown)"));
        assert!(text.contains("<private>"));
    }
}
