//! Windows: console hiding, `taskkill`/`tasklist`, drive letters, `fsutil`.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}

/// A junction from `link` to the folder `target` (`mklink /J`, no administrator rights needed).
pub(super) fn create_junction(
    target: &std::path::Path,
    link: &std::path::Path,
) -> Result<(), String> {
    let mut c = Command::new("cmd");
    c.args(["/D", "/C", "mklink", "/J"]).arg(link).arg(target);
    hide_window(&mut c);
    let out = c.output().map_err(|error| error.to_string())?;
    if out.status.success() && link.is_dir() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Git for Windows' choice of Windows' own TLS (schannel), which trusts Windows' certificate
/// store, in place of its own OpenSSL list (see `git_system_certificates`).
pub(super) const GIT_SYSTEM_CERTIFICATES: [&str; 2] = ["-c", "http.sslBackend=schannel"];

/// Runs a program without its console window flashing up.
pub(super) fn hide_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    c.creation_flags(CREATE_NO_WINDOW);
}

/// Opens a web link in the default browser with ShellExecuteExW, the way the shell opens one.
/// `explorer.exe <link>` took a link it could not read as one (a long one, say) for a folder
/// and opened Documents (issue #104). The call runs on its own thread, set up for COM as
/// ShellExecute asks, and waits for the answer. `SEE_MASK_NOASYNC`: the thread ends (and
/// COM with it) right after the call, so a browser reached through DDE or a COM handler
/// (`ddeexec`, `DelegateExecute`) must be started before it returns, or the shell drops the
/// request and nothing opens. The browser may also come to the front: the launcher is the
/// foreground window when the player clicks.
pub(super) fn open_url(url: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, SW_SHOWNORMAL};
    const ASFW_ANY: u32 = u32::MAX;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    std::thread::spawn(move || {
        // SAFETY: both strings are NUL-terminated and outlive the call; the info struct is
        // zeroed and sized as the API asks; COM is set up and torn down on this thread alone.
        unsafe {
            let com = CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            );
            AllowSetForegroundWindow(ASFW_ANY);
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.nShow = SW_SHOWNORMAL;
            let opened = ShellExecuteExW(&mut info) != 0;
            let code = info.hInstApp as isize;
            if com >= 0 {
                CoUninitialize();
            }
            if opened {
                Ok(())
            } else {
                Err(format!(
                    "ShellExecuteEx error {code} ({})",
                    std::io::Error::last_os_error()
                ))
            }
        }
    })
    .join()
    .unwrap_or_else(|_| Err("ShellExecute stopped".to_string()))
}

/// The commit limit and the commit in use, from GetPerformanceInfo (psapi.dll).
pub(super) fn commit_charge() -> Option<super::CommitCharge> {
    use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    let mut info: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    info.cb = size;
    if unsafe { GetPerformanceInfo(&mut info, size) } == 0 {
        return None;
    }
    super::commit_from_pages(info.CommitLimit, info.CommitTotal, info.PageSize)
}

/// The main display's size in real pixels. Read from its display mode, which does not depend on
/// whether this process is DPI aware: the window is, but `--fix` runs without one, and there
/// `GetSystemMetrics` would give a scaled size (2560x1440 for a 4K screen at 150%).
pub(super) fn primary_screen() -> Option<(u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS,
    };
    // SAFETY: DEVMODEW is plain data; dmSize tells the call which version of it is passed, and a
    // null device name means the display the system calls primary.
    let mode = unsafe {
        let mut mode: DEVMODEW = std::mem::zeroed();
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        (EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0)
            .then_some(mode)
    }?;
    let (width, height) = (mode.dmPelsWidth, mode.dmPelsHeight);
    (width > 0 && height > 0).then_some((width, height))
}

/// Free bytes on the volume holding `dir`, read with `fsutil`.
pub(super) fn free_bytes(dir: &Path) -> Option<u64> {
    let drive: String = dir
        .components()
        .take(2)
        .collect::<PathBuf>()
        .display()
        .to_string();
    let mut c = Command::new("fsutil");
    c.args(["volume", "diskfree", &drive]);
    hide_window(&mut c);
    let output = c.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let after = text.lines().next()?.split(':').nth(1)?;
    let digits: String = after
        .split('(')
        .next()?
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// See `platform::run_setup`. ERROR_ELEVATION_REQUIRED (740) means the setup's manifest asks
/// for administrator rights, which CreateProcess cannot give: PowerShell's `Start-Process
/// -Verb RunAs` asks the player through the system's prompt and waits. The program and its
/// command line reach PowerShell as environment variables, never inside its script.
pub(super) fn run_setup(program: &Path, arguments: &str) -> Result<i32, String> {
    use std::os::windows::process::CommandExt;
    let mut direct = Command::new(program);
    direct.raw_arg(arguments);
    match direct.status() {
        Ok(status) => Ok(status.code().unwrap_or(-1)),
        Err(error) if error.raw_os_error() == Some(740) => {
            let mut shell = Command::new("powershell");
            shell.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$p = Start-Process -FilePath $env:VILAUNCHER_SETUP -ArgumentList $env:VILAUNCHER_SETUP_ARGS -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            ]);
            shell
                .env("VILAUNCHER_SETUP", program)
                .env("VILAUNCHER_SETUP_ARGS", arguments);
            hide_window(&mut shell);
            shell
                .status()
                .map(|status| status.code().unwrap_or(-1))
                .map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    }
}

/// See `platform::run_elevated`: ShellExecuteExW with the `runas` verb, which shows Windows'
/// administrator prompt, then a wait on the process it started.
pub(super) fn run_elevated(
    c: &Command,
    started: impl FnOnce(u32),
) -> Result<Option<std::process::ExitStatus>, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::ExitStatusExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessId, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let verb = wide(OsStr::new("runas"));
    let file = wide(c.get_program());
    let arguments: Vec<String> = c
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let parameters = wide(OsStr::new(&command_line(&arguments)));
    let directory = c.get_current_dir().map(|dir| wide(dir.as_os_str()));
    // SAFETY: SHELLEXECUTEINFOW is plain data; all-zero is its empty value.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.lpDirectory = directory
        .as_ref()
        .map_or(std::ptr::null(), |dir| dir.as_ptr());
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: every string is NUL-terminated and outlives the call; COM is set up for the
    // call as ShellExecuteEx asks, and torn down only if this call set it up.
    let (ok, error) = unsafe {
        let com = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let ok = ShellExecuteExW(&mut info) != 0;
        let error = GetLastError();
        if com >= 0 {
            CoUninitialize();
        }
        (ok, error)
    };
    if !ok {
        if error == ERROR_CANCELLED {
            return Ok(None);
        }
        return Err(std::io::Error::from_raw_os_error(error as i32).to_string());
    }
    let process = info.hProcess;
    if process.is_null() {
        return Err("Windows started the program but gave no handle to wait on.".into());
    }
    // SAFETY: `process` is the open handle ShellExecuteExW returned; it is closed once, here.
    let code = unsafe {
        started(GetProcessId(process));
        WaitForSingleObject(process, INFINITE);
        let mut code = 0u32;
        let read = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        read.then_some(code)
    };
    let code = code.ok_or("Could not read the program's exit code.")?;
    Ok(Some(std::process::ExitStatus::from_raw(code)))
}

/// A command line from `arguments` that a Windows program splits back into them (the
/// Microsoft C runtime's rules: quotes around an argument with a space, tab or quote; a quote
/// escaped with a backslash; backslashes doubled only before a quote).
pub(super) fn command_line(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|arg| {
            if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
                return arg.clone();
            }
            let mut quoted = String::from('"');
            let mut backslashes = 0;
            for ch in arg.chars() {
                match ch {
                    '\\' => backslashes += 1,
                    '"' => {
                        quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                        quoted.push('"');
                        backslashes = 0;
                    }
                    _ => {
                        quoted.push_str(&"\\".repeat(backslashes));
                        quoted.push(ch);
                        backslashes = 0;
                    }
                }
            }
            quoted.push_str(&"\\".repeat(backslashes * 2));
            quoted.push('"');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ends every process whose program lives under `dir` (the game and the runner).
pub(super) fn stop_programs_under(dir: &Path) {
    let folder = dir.display().to_string().replace('\'', "''");
    let script = format!(
        "Get-Process | Where-Object {{ $_.Path -and $_.Path.StartsWith('{folder}', [StringComparison]::OrdinalIgnoreCase) }} | Stop-Process -Force -ErrorAction SilentlyContinue"
    );
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    hide_window(&mut c);
    let _ = c.status();
}

/// Whether a process whose program lives under `dir` runs; `true` when that cannot be told.
pub(super) fn programs_running_under(dir: &Path) -> bool {
    // The trailing separator keeps `repos\a_b` from matching `repos\a_b2`.
    let folder =
        format!("{}\\", dir.display().to_string().trim_end_matches('\\')).replace('\'', "''");
    let script = format!(
        "@(Get-Process | Where-Object {{ $_.Path -and $_.Path.StartsWith('{folder}', [StringComparison]::OrdinalIgnoreCase) }}).Count"
    );
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    c.stdin(Stdio::null()).stderr(Stdio::null());
    hide_window(&mut c);
    match c.output() {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u32>()
            .map_or(true, |count| count > 0),
        _ => true,
    }
}

/// A window close first, so the game can save; forced only if it is still
/// running a few seconds later.
pub(super) fn stop_program(pid: u32) {
    std::thread::spawn(move || {
        let pid = pid.to_string();
        let mut close = Command::new("taskkill");
        close.args(["/PID", &pid, "/T"]);
        hide_window(&mut close);
        let _ = close.status();
        std::thread::sleep(std::time::Duration::from_secs(8));
        let mut force = Command::new("taskkill");
        force.args(["/PID", &pid, "/T", "/F"]);
        hide_window(&mut force);
        let _ = force.status();
    });
}

/// Whether a VILauncher other than `me` runs, from tasklist's CSV output. Only a launcher with
/// this program's own file name counts (VILauncher Plus: `VILauncher-Plus.exe`), so VILauncher
/// itself, which keeps its own folders, can stay open beside it.
pub(super) fn other_launcher_running(me: u32) -> Result<bool, String> {
    let image = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "VILauncher-Plus.exe".to_owned());
    let mut command = Command::new("tasklist");
    command.args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"]);
    hide_window(&mut command);
    let output = command.output().map_err(|_| {
        "could not check whether VILauncher is running (tasklist failed), so Fix was not started"
            .to_string()
    })?;
    if !output.status.success() {
        return Err("could not check whether VILauncher is running (tasklist failed), so Fix was not started".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| line.split(',').nth(1))
        .filter_map(|pid| pid.trim().trim_matches('"').parse::<u32>().ok())
        .any(|pid| pid != me))
}

/// The command line (cli.rs): the release build is a GUI-subsystem program, so a terminal that
/// starts it gives it no stdout. Attaches to the parent's console and points the missing
/// standard handles at it. Handles that go somewhere already (the agent tool's pipe, a file,
/// the debug build's own console) are left alone.
pub(super) fn attach_console() {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_HANDLE, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain Win32 calls on this process's own standard handles.
    let missing = |id: STD_HANDLE| unsafe {
        let handle = GetStdHandle(id);
        handle.is_null()
            || handle == INVALID_HANDLE_VALUE
            || GetFileType(handle) == FILE_TYPE_UNKNOWN
    };
    let ids = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    if !ids.iter().any(|&id| missing(id)) {
        return;
    }
    // SAFETY: as above; a process without a parent console just gets 0 back.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    let name: Vec<u16> = "CONOUT$".encode_utf16().chain([0]).collect();
    // SAFETY: `name` is a NUL-terminated wide string that outlives the call.
    let console = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if console == INVALID_HANDLE_VALUE {
        return;
    }
    for id in ids {
        if missing(id) {
            // SAFETY: `console` is a valid handle this process keeps open until it exits.
            unsafe { SetStdHandle(id, console) };
        }
    }
}

/// Every connected fixed or removable drive, C: to Z:. Not network drives or CDs, which would
/// make the walk slow.
pub(super) fn game_search_roots() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    (b'C'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
            searchable_drive(unsafe { GetDriveTypeW(wide.as_ptr()) })
        })
        .map(PathBuf::from)
        .filter(|root| root.is_dir())
        .collect()
}

/// Whether a drive of this `GetDriveTypeW` kind is searched for the game: 2 (removable),
/// 3 (fixed) or 6 (RAM disk). Not 4 (network), 5 (CD/DVD), 0 or 1 (unknown, no root).
fn searchable_drive(kind: u32) -> bool {
    matches!(kind, 2 | 3 | 6)
}

/// The same folder on another drive (an external SSD that came back as F:
/// instead of E:), for a folder whose drive letter changed.
pub(super) fn moved_folder_candidates(_saved: &Path, tail: &Path) -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
        .map(|root| root.join(tail))
        .collect()
}

/// Whether the drive a folder is on is connected. A folder without a drive
/// letter counts as connected.
pub(super) fn drive_connected(dir: &Path) -> bool {
    match dir.components().next() {
        Some(Component::Prefix(_)) => dir.components().take(2).collect::<PathBuf>().exists(),
        _ => true,
    }
}

/// Every Visual Studio install folder: the installer's own list, else the usual folders.
fn vs_roots() -> Vec<PathBuf> {
    fn env_path(var: &str) -> Option<PathBuf> {
        std::env::var_os(var).map(PathBuf::from)
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(pf86) = env_path("ProgramFiles(x86)") {
        let vswhere = pf86
            .join("Microsoft Visual Studio")
            .join("Installer")
            .join("vswhere.exe");
        if vswhere.is_file() {
            let mut c = Command::new(vswhere);
            // Preview installs too (`Insiders`), which vswhere leaves out unless asked.
            c.args([
                "-all",
                "-prerelease",
                "-products",
                "*",
                "-property",
                "installationPath",
            ]);
            hide_window(&mut c);
            if let Ok(o) = c.output() {
                roots.extend(
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(PathBuf::from),
                );
            }
        }
    }
    for base in [env_path("ProgramFiles"), env_path("ProgramFiles(x86)")]
        .into_iter()
        .flatten()
    {
        let vs = base.join("Microsoft Visual Studio");
        for year in std::fs::read_dir(&vs).into_iter().flatten().flatten() {
            for edition in std::fs::read_dir(year.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                roots.push(edition.path());
            }
        }
    }
    roots
}

/// Whether a Visual Studio install has the 64-bit C++ linker in it.
fn has_linker(root: &Path) -> bool {
    std::fs::read_dir(root.join("VC").join("Tools").join("MSVC"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|v| msvc_version_ready(&v.path(), false))
}

/// Whether one MSVC version folder (`VC\Tools\MSVC\<version>`) has the 64-bit linker and,
/// when `libraries`, the C runtime's 64-bit libraries (`lib\x64\msvcrt.lib`) beside it.
/// An install can have the linker without them, and then every Rust build fails with
/// LNK1104 "cannot open file 'msvcrt.lib'" (#268).
fn msvc_version_ready(version: &Path, libraries: bool) -> bool {
    let linker = version
        .join("bin")
        .join("Hostx64")
        .join("x64")
        .join("link.exe");
    linker.is_file() && (!libraries || version.join("lib").join("x64").join("msvcrt.lib").is_file())
}

/// Whether a Visual Studio install has the linker and the C runtime's libraries.
fn has_cpp_tools(root: &Path) -> bool {
    std::fs::read_dir(root.join("VC").join("Tools").join("MSVC"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|v| msvc_version_ready(&v.path(), true))
}

/// Whether the Windows SDK's 64-bit libraries are on this PC (`kernel32.lib` and `dbghelp.lib`
/// in `Windows Kits\10\Lib\<version>\um\x64`). Visual Studio can have the C++ linker without
/// them, and then every Rust build fails with LNK1181 "cannot open input file 'kernel32.lib'"
/// (or 'dbghelp.lib' from an incomplete SDK, #311).
fn windows_sdk_installed() -> bool {
    !sdk_versions_with_libs().is_empty()
}

/// The Windows SDK versions (`10.0.22621.0`) whose 64-bit libraries are on this PC
/// (`kernel32.lib` and `dbghelp.lib` in `Lib\<version>\um\x64`), newest first.
fn sdk_versions_with_libs() -> Vec<String> {
    // Where the SDK's installer says it put it (another drive, #303), and the usual folders.
    let registered = kits_root().map(|root| root.join("Lib"));
    let mut versions: Vec<String> = [
        std::env::var_os("ProgramFiles(x86)"),
        std::env::var_os("ProgramFiles"),
    ]
    .into_iter()
    .flatten()
    .map(|base| {
        PathBuf::from(base)
            .join("Windows Kits")
            .join("10")
            .join("Lib")
    })
    .chain(registered)
    .flat_map(|lib| std::fs::read_dir(lib).into_iter().flatten().flatten())
    .filter(|v| {
        let libs = v.path().join("um").join("x64");
        ["kernel32.lib", "dbghelp.lib"]
            .iter()
            .all(|lib| libs.join(lib).is_file())
    })
    .filter_map(|v| v.file_name().to_str().map(str::to_owned))
    .collect();
    newest_first(&mut versions);
    versions
}

/// Sorts SDK versions (`10.0.26100.0`) newest first, number by number, without repeats.
fn newest_first(versions: &mut Vec<String>) {
    let key = |v: &String| -> Vec<u64> { v.split('.').map(|n| n.parse().unwrap_or(0)).collect() };
    versions.sort_by_key(|v| std::cmp::Reverse(key(v)));
    versions.dedup();
}

/// The Windows 10/11 SDK's folder as its installer registered it (`KitsRoot10`).
fn kits_root() -> Option<PathBuf> {
    let mut c = Command::new("reg");
    c.args([
        "query",
        r"HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots",
        "/v",
        "KitsRoot10",
    ]);
    hide_window(&mut c);
    let output = c.output().ok()?;
    kits_root_from(&String::from_utf8_lossy(&output.stdout))
}

/// `KitsRoot10` from `reg query`'s output: `    KitsRoot10    REG_SZ    D:\Windows Kits\10\`.
fn kits_root_from(text: &str) -> Option<PathBuf> {
    text.lines().find_map(|line| {
        let (_, value) = line.trim().split_once("REG_SZ")?;
        line.trim()
            .starts_with("KitsRoot10")
            .then(|| PathBuf::from(value.trim()))
            .filter(|path| !path.as_os_str().is_empty())
    })
}

/// Whether a Visual Studio install (any edition, Build Tools too) has the
/// 64-bit C++ linker and the C runtime's libraries, and the Windows SDK it links against
/// is there.
pub(super) fn build_tools_installed() -> bool {
    build_tools_missing().is_empty()
}

/// What Rust still needs of the C++ build tools, by the names the Visual Studio Installer
/// shows them under (Individual components): empty when nothing is missing. A Visual Studio
/// can be installed with some of them (#303: "the MSVC component is installed").
pub(super) fn build_tools_missing() -> Vec<&'static str> {
    let roots = vs_roots();
    let mut missing = Vec::new();
    if !roots.iter().any(|root| has_linker(root)) {
        missing.push("MSVC C++ x64/x86 build tools");
    } else if !roots.iter().any(|root| has_cpp_tools(root)) {
        missing.push("the C runtime libraries of the MSVC C++ x64/x86 build tools (msvcrt.lib)");
    }
    if !windows_sdk_installed() {
        missing.push("a Windows 11 SDK");
    } else if !developer_lib_links() {
        // #208: the SDK version vcvars64.bat picks has no libraries (LNK1181 'kernel32.lib').
        missing.push("the libraries of a Windows 11 SDK (kernel32.lib)");
    }
    missing
}

/// The Visual Studio Installer and its command line that add the C++ tools (the 64-bit
/// compiler, linker and libraries) and a Windows SDK to a Visual Studio install already on
/// this PC. winget cannot: for an installed Build Tools it reports that nothing is to be
/// installed, and the missing parts stay missing (#268, #87). None when no install is there.
pub(super) fn build_tools_modify() -> Option<(PathBuf, String)> {
    let installer = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?)
        .join("Microsoft Visual Studio")
        .join("Installer");
    let setup = ["setup.exe", "vs_installer.exe"]
        .into_iter()
        .map(|name| installer.join(name))
        .find(|path| path.is_file())?;
    let root = vs_roots()
        .into_iter()
        .find(|root| root.join("VC").is_dir() || root.join("Common7").is_dir())?;
    let major = vs_major(&root);
    Some((setup, modify_arguments(&root, major)))
}

/// The major version of the Visual Studio install at `root` (16 is 2019, 17 is 2022, 18 is
/// 2026), as vswhere reports it. An install in a folder of the player's choosing
/// (`E:\c++studios`, #342) has no version in its path.
fn vs_major(root: &Path) -> Option<u32> {
    let vswhere = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let mut c = Command::new(vswhere);
    c.arg("-path")
        .arg(root)
        .args(["-property", "installationVersion"]);
    hide_window(&mut c);
    let output = c.output().ok()?;
    major_of(&String::from_utf8_lossy(&output.stdout))
}

/// The major version in vswhere's `installationVersion` (`17.14.36310.24` is 17).
fn major_of(text: &str) -> Option<u32> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// The Visual Studio Installer's `modify` command line for the install at `root`: the C++
/// tools for x64 and the Windows SDK of that Visual Studio version (the 2022 one has the
/// Windows 11 SDK, the 2019 one the Windows 10 SDK). `major` is the version vswhere gave;
/// without it the version is read from the folder's name.
fn modify_arguments(root: &Path, major: Option<u32>) -> String {
    let version = |name: &str| root.components().any(|c| c.as_os_str() == name);
    let major = major.or(if version("2019") {
        Some(16)
    } else if version("18") {
        Some(18)
    } else {
        None
    });
    // Visual Studio 2026 installs under `18` and offers the 26100 SDK, not 22621 (#303).
    let sdk = match major {
        Some(v) if v <= 16 => "Microsoft.VisualStudio.Component.Windows10SDK.19041",
        Some(v) if v >= 18 => "Microsoft.VisualStudio.Component.Windows11SDK.26100",
        _ => "Microsoft.VisualStudio.Component.Windows11SDK.22621",
    };
    format!(
        "modify --installPath \"{}\" --add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add {sdk} --passive --norestart",
        root.display()
    )
}

/// Whether the developer environment builds use (see [`msvc_env`]) finds `kernel32.lib` in
/// its LIB folders. vcvars64.bat can pick a Windows SDK version without its libraries while
/// another version has them, and then every build failed with LNK1181 although the tools
/// looked ready (#208). An environment that fails is read again at the next look, so an SDK
/// installed meanwhile counts. True when there is no such environment to check.
fn developer_lib_links() -> bool {
    let Some(vars) = msvc_env() else {
        return true;
    };
    let links = lib_has(lib_of(&vars), "kernel32.lib");
    if !links {
        forget_msvc_env();
    }
    links
}

/// Whether one of the `;`-separated folders in `lib` holds `file`.
pub(super) fn lib_has(lib: &str, file: &str) -> bool {
    lib.split(';')
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .any(|dir| Path::new(dir).join(file).is_file())
}

/// The `vcvars64.bat` of a Visual Studio install.
fn vcvars(root: &Path) -> PathBuf {
    root.join("VC")
        .join("Auxiliary")
        .join("Build")
        .join("vcvars64.bat")
}

/// The last [`msvc_env`] answer; `None` until read, and again after [`forget_msvc_env`].
type MsvcEnv = Option<Vec<(String, String)>>;
static MSVC_ENV: std::sync::Mutex<Option<MsvcEnv>> = std::sync::Mutex::new(None);

/// The environment of a developer prompt for the 64-bit C++ tools (`vcvars64.bat`),
/// read once until [`forget_msvc_env`]. Rust links through `link.exe` on the `PATH` and
/// needs the Windows SDK's library folders in `LIB`; a program started from a plain shell
/// has neither, so the build fails with "linker `link.exe` not found" even though Visual
/// Studio is there.
pub(super) fn msvc_env() -> Option<Vec<(String, String)>> {
    let mut cached = MSVC_ENV.lock().unwrap();
    if let Some(env) = cached.as_ref() {
        return env.clone();
    }
    // The first install whose vcvars64.bat runs: a broken one does not hide a working one.
    let roots: Vec<PathBuf> = vs_roots()
        .into_iter()
        .filter(|root| has_linker(root) && vcvars(root).is_file())
        .collect();
    let mut env = roots
        .iter()
        .find_map(|root| read_vcvars(&vcvars(root), None));
    // vcvars64.bat picks the newest Windows SDK folder, also one without its libraries, while
    // an older version has them (#208, #342: "everything is installed and it asks again").
    // Name the version that has them, so the build links.
    if env
        .as_ref()
        .is_some_and(|vars| !lib_has(lib_of(vars), "kernel32.lib"))
    {
        let versions = sdk_versions_with_libs();
        if let Some(linking) = roots.iter().find_map(|root| {
            versions.iter().find_map(|version| {
                read_vcvars(&vcvars(root), Some(version))
                    .filter(|vars| lib_has(lib_of(vars), "kernel32.lib"))
            })
        }) {
            env = Some(linking);
        }
    }
    *cached = Some(env.clone());
    env
}

/// The `LIB` of a developer environment.
fn lib_of(vars: &[(String, String)]) -> &str {
    vars.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("LIB"))
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

/// Reads [`msvc_env`] again next time: the C++ tools or the Windows SDK were installed
/// (or removed) since. Without it, tools installed while the launcher runs stay unseen
/// by every build until it restarts: no linker on the PATH (#61), or a LIB without the
/// SDK's folders, so LNK1181 'kernel32.lib' (#87, #208).
pub(super) fn forget_msvc_env() {
    *MSVC_ENV.lock().unwrap() = None;
}

/// The environment `bat` sets, with the Windows SDK `sdk` (`10.0.22621.0`) when given: vcvarsall's
/// `winsdk_version` argument. A version it does not know makes it fail, and then None.
fn read_vcvars(bat: &Path, sdk: Option<&str>) -> Option<Vec<(String, String)>> {
    use std::os::windows::process::CommandExt;
    // Only a version made of digits and dots reaches the command line.
    let sdk = match sdk {
        Some(v) if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.') => {
            format!(" {v}")
        }
        Some(_) => return None,
        None => String::new(),
    };
    let mut c = Command::new("cmd");
    c.raw_arg(format!(
        "/d /c \"call \"{}\"{sdk} >nul && set\"",
        bat.display()
    ))
    .stdin(Stdio::null())
    .stderr(Stdio::null());
    hide_window(&mut c);
    let output = c.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let vars: Vec<(String, String)> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| !key.is_empty() && !key.starts_with('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    (vars.iter().any(|(k, _)| k.eq_ignore_ascii_case("PATH"))).then_some(vars)
}

/// Unused on Windows but kept so both modules have the same helpers.
#[allow(dead_code)]
pub(super) fn silence(c: &mut Command) {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}

/// A game's memory, sampled: the peak working set of its process (kept open, so the peak can
/// still be read once it exited) and of the processes it started, and the dedicated video
/// memory Windows' `GPU Process Memory` counters give them.
pub(super) struct ProcessProbe {
    pid: u32,
    handle: windows_sys::Win32::Foundation::HANDLE,
    /// The PDH query and its counter; 0 when the counters cannot be read.
    query: isize,
    counter: isize,
}

impl ProcessProbe {
    pub(super) fn new(pid: u32) -> Self {
        use windows_sys::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCloseQuery, PdhOpenQueryW,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
        };
        // SAFETY: plain calls; a null handle or a 0 query is checked before every use.
        unsafe {
            let mut handle =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
            if handle.is_null() {
                handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            }
            let (mut query, mut counter) = (0isize, 0isize);
            let path: Vec<u16> = "\\GPU Process Memory(*)\\Dedicated Usage"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                query = 0;
            } else if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                query = 0;
            }
            Self {
                pid,
                handle,
                query,
                counter,
            }
        }
    }

    pub(super) fn sample(&mut self) -> super::ProcessPeak {
        let tree = super::process_tree(self.pid, &process_parents());
        let mut ram = peak_working_set(self.handle);
        for pid in tree.iter().skip(1) {
            ram = ram.max(peak_working_set_of(*pid));
        }
        super::ProcessPeak {
            ram_bytes: ram,
            vram_bytes: super::gpu_memory_of(&tree, &self.gpu_memory()),
        }
    }

    /// Every `GPU Process Memory` instance's dedicated usage now, in bytes.
    fn gpu_memory(&self) -> Vec<(String, u64)> {
        use windows_sys::Win32::System::Performance::{
            PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W,
            PDH_FMT_LARGE, PDH_MORE_DATA,
        };
        if self.query == 0 {
            return Vec::new();
        }
        // SAFETY: the buffer is sized as PDH asks, 8-byte aligned, and the items it fills
        // (names included) live inside it until it is dropped at the end of this call.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return Vec::new();
            }
            let (mut size, mut count) = (0u32, 0u32);
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_LARGE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            );
            if status != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_LARGE,
                &mut size,
                &mut count,
                items,
            ) != 0
            {
                return Vec::new();
            }
            (0..count as usize)
                .filter_map(|i| {
                    let item = &*items.add(i);
                    // PDH_CSTATUS_VALID_DATA (0) and PDH_CSTATUS_NEW_DATA (1).
                    if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                        return None;
                    }
                    let mut len = 0;
                    while *item.szName.add(len) != 0 {
                        len += 1;
                    }
                    let name =
                        String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                    let bytes = u64::try_from(item.FmtValue.Anonymous.largeValue).ok()?;
                    Some((name, bytes))
                })
                .collect()
        }
    }
}

impl Drop for ProcessProbe {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Performance::PdhCloseQuery;
        // SAFETY: both were opened by `new` and are closed once.
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
            if self.query != 0 {
                PdhCloseQuery(self.query);
            }
        }
    }
}

/// A process's peak working set, in bytes.
fn peak_working_set(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the counters are plain data, their size passed with them.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        counters.cb = size;
        (K32GetProcessMemoryInfo(handle, &mut counters, size) != 0)
            .then_some(counters.PeakWorkingSetSize as u64)
    }
}

fn peak_working_set_of(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };
    // SAFETY: the handle is checked, used and closed here.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return None;
        }
        let peak = peak_working_set(handle);
        CloseHandle(handle);
        peak
    }
}

/// Every process with its parent's id, from a Toolhelp snapshot.
pub(super) fn process_parents() -> Vec<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    // SAFETY: the snapshot is checked and closed; each entry is plain data with its size set.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            out.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    out
}

/// The program a process runs, by its id; None when it cannot be asked.
fn process_image(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked and closed; the buffer's length is passed and updated.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) != 0;
        CloseHandle(handle);
        ok.then(|| std::ffi::OsString::from_wide(&buffer[..size as usize]).into())
    }
}

/// The id of a running process whose program is `exe` (case aside), if one runs.
pub(super) fn pid_of_program(exe: &Path) -> Option<u32> {
    let want = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    process_parents()
        .into_iter()
        .map(|(pid, _)| pid)
        .filter(|pid| *pid != 0)
        .find(|pid| {
            process_image(*pid).is_some_and(|image| image.to_string_lossy().to_lowercase() == want)
        })
}

/// Whether process `pid` still runs.
pub(super) fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let read = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        read && code == STILL_ACTIVE as u32
    }
}

/// Windows' per-program graphics choice (Settings, System, Display, Graphics): one string
/// value per program path under this key.
const GPU_PREFERENCES: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";

/// Sets Windows' graphics choice for `exe` to High performance when it has none yet
/// (`super::gpu_preference_with_high_performance`). Whether it wrote one.
pub(super) fn prefer_high_performance_gpu(exe: &Path) -> Result<bool, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let subkey = wide(std::ffi::OsStr::new(GPU_PREFERENCES));
    let name = wide(exe.as_os_str());
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: every pointer is a live, NUL-terminated buffer or a valid out-pointer, and the
    // key opened here is closed before returning.
    unsafe {
        let opened = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        );
        if opened != 0 {
            return Err(format!(
                "the graphics settings key could not be opened (error {opened})"
            ));
        }
        let mut kind = 0u32;
        let mut buffer = vec![0u16; 512];
        let mut bytes = (buffer.len() * 2) as u32;
        let read = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        );
        let existing = (read == 0 && kind == REG_SZ).then(|| {
            let units = &buffer[..(bytes as usize / 2).min(buffer.len())];
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        });
        // A value of another type, or one too long to read, is the player's: left alone.
        const ERROR_MORE_DATA: u32 = 234;
        let leave = (read == 0 && existing.is_none()) || read == ERROR_MORE_DATA;
        let written = match (!leave)
            .then(|| super::gpu_preference_with_high_performance(existing.as_deref()))
            .flatten()
        {
            None => Ok(false),
            Some(value) => {
                let data = wide(std::ffi::OsStr::new(&value));
                let set = RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                );
                if set == 0 {
                    Ok(true)
                } else {
                    Err(format!(
                        "the graphics setting could not be written (error {set})"
                    ))
                }
            }
        };
        RegCloseKey(key);
        written
    }
}

#[cfg(test)]
mod tests {
    use super::command_line;

    #[test]
    fn a_command_line_quotes_what_windows_would_split() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(command_line(&args(&["--fast", "-x"])), "--fast -x");
        assert_eq!(
            command_line(&args(&[r"C:\Games\My Game\", "", r#"say "hi""#])),
            r#""C:\Games\My Game\\" "" "say \"hi\"""#
        );
        assert_eq!(command_line(&args(&[r"a\\b"])), r"a\\b");
    }
}

#[cfg(test)]
mod build_tools_tests {
    use super::*;

    #[test]
    fn the_linker_without_the_c_runtime_libraries_is_not_enough() {
        // #268: link.exe was there, msvcrt.lib was not.
        let root = std::env::temp_dir().join(format!("vil-msvc-{}", std::process::id()));
        let version = root.join("14.44.35207");
        let bin = version.join("bin").join("Hostx64").join("x64");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("link.exe"), b"").unwrap();
        assert!(msvc_version_ready(&version, false));
        assert!(!msvc_version_ready(&version, true));
        let lib = version.join("lib").join("x64");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("msvcrt.lib"), b"").unwrap();
        assert!(msvc_version_ready(&version, true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sdk_versions_sort_newest_first_by_number() {
        let mut versions = vec![
            "10.0.19041.0".to_string(),
            "10.0.26100.0".to_string(),
            "10.0.22621.0".to_string(),
            "10.0.22621.0".to_string(),
        ];
        newest_first(&mut versions);
        assert_eq!(versions, ["10.0.26100.0", "10.0.22621.0", "10.0.19041.0"]);
    }

    #[test]
    fn the_installer_adds_the_cpp_tools_and_the_sdk_of_that_version() {
        let args = modify_arguments(
            Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools"),
            None,
        );
        assert!(args.starts_with(
            r#"modify --installPath "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools""#
        ));
        assert!(args.contains("--add Microsoft.VisualStudio.Component.VC.Tools.x86.x64"));
        assert!(args.contains("Windows11SDK"));
        assert!(args.contains("--passive"));
        let old = modify_arguments(
            Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\2019\Community"),
            None,
        );
        assert!(old.contains("Windows10SDK"));
        // #303: Visual Studio 2026 installs under `18` and has the 26100 SDK.
        let vs2026 = modify_arguments(
            Path::new(r"C:\Program Files\Microsoft Visual Studio\18\Community"),
            None,
        );
        assert!(vs2026.contains("Windows11SDK.26100"));
        // #342: an install in a folder of the player's choosing; vswhere gives the version.
        let own = modify_arguments(Path::new(r"E:\c++studios"), Some(18));
        assert!(own.contains(r#"--installPath "E:\c++studios""#));
        assert!(own.contains("Windows11SDK.26100"));
        assert!(modify_arguments(Path::new(r"E:\c++studios"), Some(16)).contains("Windows10SDK"));
        assert!(modify_arguments(Path::new(r"E:\c++studios"), None).contains("Windows11SDK.22621"));
        assert_eq!(major_of("17.14.36310.24\r\n"), Some(17));
        assert_eq!(major_of(""), None);
    }

    #[test]
    fn the_sdk_folder_is_read_from_its_registry_entry() {
        let output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows Kits\\Installed Roots\r\n    KitsRoot10    REG_SZ    D:\\Windows Kits\\10\\\r\n\r\n";
        assert_eq!(
            kits_root_from(output),
            Some(PathBuf::from(r"D:\Windows Kits\10\"))
        );
        assert_eq!(
            kits_root_from(
                "ERROR: The system was unable to find the specified registry key or value."
            ),
            None
        );
        assert_eq!(
            kits_root_from("    KitsRoot81    REG_SZ    C:\\Kits\\8.1\\"),
            None
        );
    }

    #[test]
    fn this_pc_s_build_tools_answer_with_their_missing_parts() {
        // Whatever this PC has: installed exactly when nothing is missing.
        assert_eq!(build_tools_installed(), build_tools_missing().is_empty());
    }

    #[test]
    fn a_lib_path_without_kernel32_does_not_link() {
        let dir = std::env::temp_dir().join(format!("vil-lib-{}", std::process::id()));
        let um = dir.join("um");
        std::fs::create_dir_all(&um).unwrap();
        let lib = format!("{};{};", dir.join("ucrt").display(), um.display());
        assert!(!lib_has(&lib, "kernel32.lib"));
        std::fs::write(um.join("kernel32.lib"), b"").unwrap();
        assert!(lib_has(&lib, "kernel32.lib"));
        assert!(!lib_has("", "kernel32.lib"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod game_search_tests {
    use super::searchable_drive;

    #[test]
    fn only_local_drives_are_searched_for_the_game() {
        assert!(searchable_drive(3)); // fixed
        assert!(searchable_drive(2)); // removable (a USB disk)
        assert!(!searchable_drive(4)); // network
        assert!(!searchable_drive(5)); // CD/DVD
        assert!(!searchable_drive(1)); // no root
        assert!(!searchable_drive(0)); // unknown
    }
}

/// See `platform::registry_string`: RegGetValueW on the current user's hive or the machine's,
/// string values only (an expandable one comes back expanded).
pub(super) fn registry_string(machine: bool, key: &str, value: Option<&str>) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let hive = if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    };
    let subkey = wide(key);
    let name = value.map(wide);
    let name_ptr = name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr());
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: the key and value names are NUL-terminated and outlive the call; the buffer is
    // `bytes` long and RegGetValueW writes no more than that.
    let read = unsafe {
        RegGetValueW(
            hive,
            subkey.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if read != 0 {
        return None;
    }
    let units = &buffer[..(bytes as usize / 2).min(buffer.len())];
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// The Discord app's local IPC pipe `\\.\pipe\discord-ipc-<index>` (discord.rs). A read waits
/// at most `wait` for Discord's answer, so a Discord that stops answering cannot hold its thread.
pub(super) struct DiscordPipe {
    file: std::fs::File,
    wait: std::time::Duration,
}

pub(super) fn discord_pipe(index: u8, wait: std::time::Duration) -> Option<DiscordPipe> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!(r"\\.\pipe\discord-ipc-{index}"))
        .ok()
        .map(|file| DiscordPipe { file, wait })
}

impl std::io::Read for DiscordPipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let until = std::time::Instant::now() + self.wait;
        loop {
            let mut ready = 0u32;
            // SAFETY: the handle is the open pipe's; no buffer is read into, only the count.
            let ok = unsafe {
                PeekNamedPipe(
                    self.file.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut ready,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if ready > 0 {
                return std::io::Read::read(&mut self.file, buf);
            }
            if std::time::Instant::now() >= until {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
}

impl std::io::Write for DiscordPipe {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(&mut self.file, buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.file)
    }
}
