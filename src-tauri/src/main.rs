//! VILauncher by the VIPortLive team: a community launcher for VIctory-based
//! projects that run an Xbox Series game on PC. Forked from Mandyhub by
//! Zettrox. This is the window: a Tauri shell around the web UI in ../src,
//! with the launcher (src/launcher.rs) behind three commands.
//!
//! No game files are included or downloaded: the player supplies their own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// First, so its `msg!` and `msg_str!` are there for every module below.
#[macro_use]
mod i18n;
mod activity_api;
mod addons;
mod agent_runner;
mod backgrounds;
mod bench;
mod brand;
mod build_activity;
mod build_zip;
mod cli;
mod controller_keys;
mod dev_kit;
mod dev_run;
mod dev_tools;
mod diagnose;
mod discord;
mod download;
mod env_preset;
mod find_builds;
mod found_update;
mod fsr_files;
mod fullscreen;
mod git_locks;
mod github;
mod harness;
mod ingame_bar;
mod job_log;
mod known_problems;
mod larp_settings;
mod launch_profile;
mod launcher;
mod mods;
mod notify;
mod own_launcher;
mod pad_bridge;
mod patches;
mod platform;
mod play_stats;
mod previous;
mod progress;
mod proton;
mod proxy;
mod quit_hotkey;
mod release;
mod report;
mod reshade;
mod runner;
mod runtime_deps;
mod rust_project;
mod save_transfer;
mod save_wgs;
mod save_zip;
mod saves;
mod script_preset;
mod session_record;
mod settings_store;
mod shader_cache;
mod splash;
mod storage;
mod streamline;
mod switch_guide;
mod system;
mod telemetry;
mod tools;
mod update_notes;
mod update_screen;
mod updater;
mod versions;
mod vice_mods;
mod vicemods_bridge;
mod vicemods_status;

pub(crate) use launcher::{default_workspace, hide_window};
use launcher::{Action, App};
use std::sync::Mutex;
use tauri::{Emitter, Manager};

struct Shared {
    app: Mutex<App>,
    /// The settings as last written, so unchanged ones are not written again.
    written: Mutex<String>,
}

impl Shared {
    fn persist(&self, app: &App) {
        settings_store::save(&app.saved, &mut self.written.lock().unwrap());
    }
}

/// Runs `work` on a worker thread, not the window's. A synchronous command runs on the window's
/// thread, and the launcher's work reads the disk: a drive that stops answering (an external one
/// dropping out mid-build) then froze the window as "Not Responding" until Windows gave up on it.
async fn off_window<T: Send + 'static>(
    handle: tauri::AppHandle,
    work: impl FnOnce(&Shared, &tauri::AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<Shared>();
        work(&state, &handle)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn snapshot(handle: tauri::AppHandle) -> Result<launcher::Snapshot, String> {
    off_window(handle, |state, _| {
        let mut app = state.app.lock().unwrap();
        let snapshot = app.snapshot();
        state.persist(&app);
        Ok(snapshot)
    })
    .await
}

#[tauri::command]
async fn act(action: Action, handle: tauri::AppHandle) -> Result<serde_json::Value, String> {
    off_window(handle, move |state, handle| act_now(action, state, handle)).await
}

fn act_now(
    action: Action,
    state: &Shared,
    handle: &tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let mut app = state.app.lock().unwrap();
    let outcome = app.act(action);
    state.persist(&app);
    // The launcher's messages are English; the window shows them in the player's language.
    match outcome.map_err(|error| i18n::localize(&error))? {
        launcher::Outcome::Value(value) => Ok(value),
        launcher::Outcome::Exit => {
            update_screen::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
            handle.exit(0);
            Ok(serde_json::Value::Null)
        }
        launcher::Outcome::OpenUpdateScreen => {
            update_screen::open(handle).map_err(|error| error.to_string())?;
            Ok(serde_json::Value::Null)
        }
        launcher::Outcome::CloseUpdateScreen => {
            update_screen::close(handle);
            Ok(serde_json::Value::Null)
        }
    }
}

#[tauri::command]
async fn log(
    from: usize,
    repo: Option<String>,
    handle: tauri::AppHandle,
) -> Result<launcher::LogView, String> {
    off_window(handle, move |state, _| {
        Ok(state
            .app
            .lock()
            .unwrap()
            .project_log_from(repo.as_deref(), from))
    })
    .await
}

/// The agent runner's events from number `from` on (agent_runner.rs), as `log` gives a job's lines.
#[tauri::command]
fn agent_events(from: usize) -> agent_runner::EventsView {
    agent_runner::events_from(from)
}

/// What a link in Add a build is (download.rs): a Git repository, or the files it offers and
/// which fits this PC. Asked off the window's thread; the launcher is not held meanwhile.
#[tauri::command]
async fn probe_link(
    link: String,
    state: tauri::State<'_, Shared>,
) -> Result<download::Probed, String> {
    let (vendor, os_build) = {
        let app = state.app.lock().unwrap();
        (
            download::Vendor::from_word(app.gpu_vendor()),
            app.hardware().os_build,
        )
    };
    tauri::async_runtime::spawn_blocking(move || download::probe(&link, vendor, os_build, true))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| i18n::localize(&error))
}

#[tauri::command]
async fn project_update_notes(
    repo: String,
    state: tauri::State<'_, Shared>,
) -> Result<update_notes::Notes, String> {
    let key = state
        .app
        .lock()
        .unwrap()
        .update_notes_key(&repo)
        .ok_or("unavailable")?;
    tauri::async_runtime::spawn_blocking(move || update_notes::get(key))
        .await
        .map_err(|_| "unavailable".to_string())?
}

/// A listed build's newest repository events on actiVIty (activity_api.rs), read when its page opens.
#[tauri::command]
async fn build_activity_feed(id: String) -> Result<activity_api::Feed, String> {
    tauri::async_runtime::spawn_blocking(move || activity_api::feed(&id))
        .await
        .map_err(|_| "unavailable".to_string())?
        .map_err(|error| i18n::localize(&error))
}

/// The Changes tab's versions of a project (versions.rs), read when the player asks.
#[tauri::command]
async fn project_versions(
    repo: String,
    state: tauri::State<'_, Shared>,
) -> Result<versions::Versions, String> {
    let source = state
        .app
        .lock()
        .unwrap()
        .versions_source(&repo)
        .ok_or("unavailable")?;
    tauri::async_runtime::spawn_blocking(move || versions::get(&source))
        .await
        .map_err(|_| "unavailable".to_string())?
}

/// What the in-game bar shows (ingame_bar.rs); none once the game has ended.
#[tauri::command]
async fn ingame_bar_info() -> Option<ingame_bar::Info> {
    ingame_bar::info()
}

/// The in-game bar's buttons: `launcher` brings the launcher's window back, `stop` closes the
/// game as the launcher's own Stop does (politely first, so it can save).
#[tauri::command]
async fn ingame_bar_do(what: String, handle: tauri::AppHandle) -> Result<(), String> {
    match what.as_str() {
        "launcher" => {
            ingame_bar::show_launcher(&handle);
            Ok(())
        }
        "stop" => {
            ingame_bar::mark_stopping();
            off_window(handle, |state, handle| {
                act_now(Action::Stop, state, handle).map(|_| ())
            })
            .await
        }
        _ => Err(format!("unknown: {what}")),
    }
}

fn main() {
    // Before anything else: Finder and the Dock give an app a bare PATH, and an
    // AppImage's libraries must not reach the programs the launcher starts.
    platform::init_environment();
    // Also before any thread: the saved proxy goes in the environment, where ureq,
    // Git and Cargo read it. A changed proxy applies at the next start.
    proxy::apply(settings_store::load().proxy_url());
    // The command line without a window (cli.rs): `cli <command>`, and the old flags
    // `--fix`, `--dev-run`, `--runtime-deps` and `--dump-snapshot`. Exits when it ran.
    cli::run_if_asked();
    launcher::migrate_old_folders();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_denylist(&[splash::LABEL, update_screen::LABEL, ingame_bar::LABEL])
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .register_uri_scheme_protocol(splash::SCHEME, |_, request| splash::serve(request))
        .setup(|tauri_app| {
            splash::init(tauri_app.handle().clone());
            ingame_bar::init(tauri_app.handle().clone());
            // WKWebView has no edit shortcuts of its own: Cmd+C/V/X/A/Z and
            // Cmd+Q/H/W only work through a native menu with these items.
            #[cfg(target_os = "macos")]
            install_macos_menu(&tauri_app.handle().clone())?;
            let handle = tauri_app.handle().clone();
            let ctx = notify::Ctx::new(move || {
                let _ = handle.emit("launcher://changed", ());
            });
            let mut app = App::new(ctx, settings_store::load());
            discord::configure(app.saved.discord_presence);
            // Play on open (#313), only when nothing else (the updater's restart) started it.
            app.arm_autoplay(launcher::plain_start(std::env::args()));
            tauri_app.manage(Shared {
                app: Mutex::new(app),
                written: Mutex::new(String::new()),
            });
            if let Some(window) = tauri_app.get_webview_window("main") {
                glass(&window);
            }
            // A queue of projects (bulk actions) goes on while the window is minimised and asks
            // for no snapshot.
            let handle = tauri_app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                handle.state::<Shared>().app.lock().unwrap().advance_bulk();
            });
            // The launcher looks for updates of installed projects on its own, every few minutes.
            let handle = tauri_app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let state = handle.state::<Shared>();
                let mut app = state.app.lock().unwrap();
                let ctx = app.ctx.clone();
                app.auto_check(&ctx);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            act,
            log,
            agent_events,
            project_update_notes,
            project_versions,
            build_activity_feed,
            probe_link,
            window_look,
            ingame_bar_info,
            ingame_bar_do
        ])
        .build(tauri::generate_context!())
        .expect("VILauncher could not start")
        .run(|_, event| {
            // A git still working for a job would go on alone and could leave its lock files.
            if let tauri::RunEvent::Exit = event {
                git_locks::stop_all();
            }
        });
}

/// The macOS application menu: App (about, services, hide, quit), Edit
/// (undo, redo, cut, copy, paste, select all) and Window (minimise, zoom,
/// close). Without it, the standard keyboard shortcuts do nothing.
#[cfg(target_os = "macos")]
fn install_macos_menu(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{AboutMetadata, Menu, PredefinedMenuItem, Submenu};

    let name = brand::NAME;
    let app_menu = Submenu::with_items(
        app,
        name,
        true,
        &[
            &PredefinedMenuItem::about(
                app,
                Some(&format!("About {name}")),
                Some(AboutMetadata::default()),
            )?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(&format!("Hide {name}")))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(&format!("Quit {name}")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, Some("Zoom"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let menu = Menu::with_items(app, &[&app_menu, &edit, &window])?;
    app.set_menu(menu)?;
    Ok(())
}

/// The system's own glass behind the window at start, dark until the window
/// says which theme is in use (window_look).
fn glass(window: &tauri::WebviewWindow) {
    apply_glass(window, true, true, [12, 10, 18]);
}

/// The window's glass and appearance as the player's theme asks: light or dark,
/// and glass on or off (a Flat theme). The window calls it whenever the theme
/// changes (src/lib/theme.ts).
#[tauri::command]
fn window_look(window: tauri::WebviewWindow, dark: bool, glass: bool, tint: [u8; 3]) {
    let _ = window.set_theme(Some(if dark {
        tauri::Theme::Dark
    } else {
        tauri::Theme::Light
    }));
    let target = window.clone();
    let _ = window.run_on_main_thread(move || apply_glass(&target, dark, glass, tint));
}

/// Mica on Windows 11 in the theme's appearance (Acrylic tinted with the
/// theme's background on Windows 10), the window material on macOS (the HUD
/// material when dark, the sidebar material when light). Nothing when Flat,
/// and nothing on Linux, which has no system glass: the UI keeps its own ground.
fn apply_glass(window: &tauri::WebviewWindow, dark: bool, glass: bool, tint: [u8; 3]) {
    #[cfg(windows)]
    {
        let _ = window_vibrancy::clear_mica(window);
        let _ = window_vibrancy::clear_acrylic(window);
        if glass && window_vibrancy::apply_mica(window, Some(dark)).is_err() {
            let _ = window_vibrancy::apply_acrylic(window, Some((tint[0], tint[1], tint[2], 200)));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window_vibrancy::clear_vibrancy(window);
        if glass {
            let material = if dark {
                window_vibrancy::NSVisualEffectMaterial::HudWindow
            } else {
                window_vibrancy::NSVisualEffectMaterial::Sidebar
            };
            let _ = window_vibrancy::apply_vibrancy(window, material, None, Some(12.0));
        }
    }
    let _ = (window, dark, glass, tint);
}
