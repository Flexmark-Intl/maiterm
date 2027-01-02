mod accounts;
mod agent_bridge;
mod agent_defaults;
mod agent_files;
mod agent_requests;
mod browser_link;
mod claude_code;
mod commands;
mod comms;
mod credentials;
mod filetree;
mod host_guard;
mod hive;
mod instance;
mod instance_lock;
mod mail;
mod mailink;
mod mcp_proxy;
mod pty;
mod state;
mod share;
mod stack;
mod terminal;
mod util;
mod watch;
mod relocate;
mod reopen;
mod restart_resume;
mod windows_setup;

pub const APP_DISPLAY_NAME: &str = if cfg!(debug_assertions) { "maiTermDev" } else { "maiTerm" };
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

use state::{load_state, save_state, AppState, WindowData, Workspace};
use state::persistence::{arm_running_marker, load_memory_trend, log_previous_run_status, migrate_app_data, migrate_scrollback_to_db, reconcile_tab_liveness};
use std::sync::Arc;
use tauri::{Emitter, Manager};
use tauri::menu::{AboutMetadata, MenuBuilder, MenuItem, SubmenuBuilder};
use tauri::webview::WebviewWindowBuilder;
use tauri_plugin_log::{Target, TargetKind, RotationStrategy, TimezoneStrategy};
use log::LevelFilter;

fn build_log_plugin() -> tauri_plugin_log::Builder {
    let is_dev = cfg!(debug_assertions);
    let file_name = if is_dev { "aiterm-dev" } else { "aiterm" };
    let level = if is_dev { LevelFilter::Debug } else { LevelFilter::Info };

    let mut targets = vec![
        Target::new(TargetKind::Stdout),
        Target::new(TargetKind::LogDir { file_name: Some(file_name.into()) }),
    ];

    if is_dev {
        targets.push(Target::new(TargetKind::Webview));
    }

    tauri_plugin_log::Builder::new()
        .targets(targets)
        .level(level)
        .level_for("tao", LevelFilter::Warn)
        .level_for("hyper", LevelFilter::Warn)
        .rotation_strategy(RotationStrategy::KeepAll)
        .max_file_size(5_000_000)
        .timezone_strategy(TimezoneStrategy::UseLocal)
}

/// Raise the file-descriptor soft limit toward the hard limit. macOS GUI apps
/// start with a soft limit of 256; each open PTY costs 3 fds (master + cloned
/// reader + writer), so ~70 terminal tabs exhausts it and every subsequent
/// spawn fails with EMFILE ("Too many open files"). Returns (old, new) on a
/// successful raise so the caller can log it once the logger is up.
#[cfg(unix)]
fn raise_fd_limit() -> Option<(u64, u64)> {
    unsafe {
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
            return None;
        }
        let mut desired: libc::rlim_t = 65536;
        #[cfg(target_os = "macos")]
        {
            // macOS rejects rlim_cur above kern.maxfilesperproc even when the
            // hard limit reports RLIM_INFINITY.
            let mut maxfiles: libc::c_int = 0;
            let mut size = std::mem::size_of::<libc::c_int>();
            let name = std::ffi::CString::new("kern.maxfilesperproc").unwrap();
            if libc::sysctlbyname(
                name.as_ptr(),
                &mut maxfiles as *mut _ as *mut libc::c_void,
                &mut size,
                std::ptr::null_mut(),
                0,
            ) == 0
                && maxfiles > 0
            {
                desired = desired.min(maxfiles as libc::rlim_t);
            }
        }
        if lim.rlim_max != libc::RLIM_INFINITY {
            desired = desired.min(lim.rlim_max);
        }
        if desired <= lim.rlim_cur {
            return None;
        }
        let old = lim.rlim_cur;
        lim.rlim_cur = desired;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) == 0 {
            Some((old, desired))
        } else {
            None
        }
    }
}

#[cfg(not(unix))]
fn raise_fd_limit() -> Option<(u64, u64)> {
    None
}

/// The terminal window that held focus most recently, which outlives the focus
/// itself — see `emit_to_focused_window`. Preferences and Help never claim it:
/// they are where the user goes to *leave* a terminal window, not a window a
/// menu item like Reload Current Tab could ever have meant.
static LAST_FOCUSED_WINDOW: parking_lot::RwLock<Option<String>> = parking_lot::RwLock::new(None);

/// Deliver a menu-item event to the ONE window the click was meant for.
///
/// A menu click carries no window, so every one of these arms has to pick one,
/// and there are two silent traps in doing it. First, `WebviewWindow::emit`
/// reads as window-scoped and isn't: `impl Emitter for WebviewWindow` is empty,
/// so it takes the trait default, which hands off to the app manager and
/// reaches every webview — Reload Current Tab was reloading a tab in every
/// open window. Second, `emit_to` only closes half of that: a JS `listen()`
/// with no target registers as `EventTarget::Any`, and Any short-circuits every
/// `emit_to` filter, so each listener in +layout.svelte has to name its own
/// label as well. Both halves are required; either one alone still broadcasts.
///
/// "Focused" is not always available to answer with. The menu bar stays live
/// while Preferences or Help is key and while every window is minimized, and in
/// both cases no terminal window reports focus — so fall back to the one they
/// were last in, then to a lone window, and only then admit we don't know.
/// Returns whether a window was found.
pub(crate) fn emit_to_focused_window(app_handle: &tauri::AppHandle, event: &str) -> bool {
    match focused_app_window(app_handle) {
        Some(label) => {
            let _ = app_handle.emit_to(label.as_str(), event, ());
            true
        }
        None => {
            log::warn!("Menu event '{event}': no focused terminal window");
            false
        }
    }
}

/// Ask in one window whether the agents working now should carry on after this quit; its answer
/// is `quit_app`. False when there is nothing to ask: the preference is off, no agent would carry
/// on, or no window can show the question.
fn ask_to_resume_agents(app_handle: &tauri::AppHandle) -> bool {
    let Some(state) = app_handle.try_state::<Arc<AppState>>() else { return false };
    if !state.app_data.read().preferences.restart_resume_ask {
        return false;
    }
    let count = restart_resume::resume_count(&state);
    let Some(label) = focused_app_window(app_handle).filter(|_| count > 0) else { return false };
    let Some(window) = app_handle.get_webview_window(&label) else { return false };
    // It may be minimized, or behind Preferences: a question nobody sees is a Quit that does nothing.
    if window.unminimize().and_then(|_| window.show()).and_then(|_| window.set_focus()).is_err() {
        return false;
    }
    app_handle.emit_to(label.as_str(), "ask-resume-on-quit", count).is_ok()
}

/// The terminal window something with no window of its own (a menu click, Preferences) means:
/// the focused one, else the one last focused, else a lone one, else None. Never Preferences or
/// Help.
pub(crate) fn focused_app_window(app_handle: &tauri::AppHandle) -> Option<String> {
    let windows: Vec<_> = app_handle
        .webview_windows()
        .into_iter()
        .filter(|(label, _)| label != "preferences" && label != "help")
        .collect();
    let last_focused = LAST_FOCUSED_WINDOW.read().clone();
    windows
        .iter()
        .find(|(_, win)| win.is_focused().unwrap_or(false))
        .or_else(|| {
            last_focused
                .as_ref()
                .and_then(|label| windows.iter().find(|(l, _)| l == label))
        })
        .or_else(|| windows.first().filter(|_| windows.len() == 1))
        .map(|(label, _)| label.clone())
}

/// Chrome launched this binary as the browser link's native-messaging host
/// (docs/browser-link.md §2): answer it and return true, before anything of the app starts.
pub fn run_browser_link_host_if_requested() -> bool {
    if !browser_link::native_host::requested() {
        return false;
    }
    browser_link::native_host::main();
    true
}

/// An agent CLI (Antigravity `agy`) launched this binary as a stdio-to-HTTP MCP bridge
/// (`--mcp-stdio`, docs/agy-integration-review.md): run the bridge and return true before
/// starting Tauri.
pub fn run_mcp_stdio_if_requested() -> bool {
    if !claude_code::mcp_stdio::requested() {
        return false;
    }
    claude_code::mcp_stdio::run();
    true
}

/// Why this launch couldn't take the single-instance lock, for setup() to log.
static UNGUARDED_LAUNCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// Account env removed at startup (`accounts::scrub_inherited_account_env`), for setup() to log.
static SCRUBBED_ACCOUNT_ENV: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();

/// The one expansion of `generate_context!`: it embeds the whole frontend, so a second call
/// site would ship it twice.
fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Another maiTerm holds this data dir: leave without touching anything.
///
/// Windows/Linux hand a double-clicked share file to the running instance by launching a
/// second process with the path in argv. That handoff is the single-instance plugin's, so a
/// launch carrying one builds a bare, windowless app with that plugin alone: it forwards argv
/// and exits during plugin init. Reaching setup() means it found nobody to forward to: the
/// holder is still starting (pre-`build()`) or already past its exit. Dropping the file would
/// lose it, and a holder on its way out may be a relaunch that needs this process to BE the
/// next instance, so it launches itself afresh to go through the lock again (capped).
fn second_instance_exit(opens_files: bool) {
    use std::io::Write;
    // Not `eprintln!`: a relaunched child can outlive the stderr it inherited, and eprintln
    // panics on a closed pipe. Logging isn't up, and the log file is the other instance's.
    let _ = writeln!(
        std::io::stderr(),
        "maiTerm is already running for this data directory ({}); not starting a second instance.",
        instance_lock::lock_path().map(|p| p.display().to_string()).unwrap_or_default()
    );
    #[cfg(all(not(target_os = "macos"), not(debug_assertions)))]
    if opens_files {
        const TRIES: &str = instance_lock::HANDOFF_TRIES_ENV;
        let mut context = app_context();
        context.config_mut().app.windows.clear();
        let _ = tauri::Builder::default()
            .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
            .setup(|_| {
                let tries: u32 = std::env::var(TRIES).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
                if tries < 5 {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe)
                            .args(std::env::args_os().skip(1))
                            .env(TRIES, (tries + 1).to_string())
                            .spawn();
                    }
                }
                std::process::exit(0)
            })
            .run(context);
    }
    let _ = opens_files;
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // A bad MAITERM_INSTANCE or port override must not fall back to dev's folder or a port the
    // other maiTerms own (instance.rs). Before the lock, which is per data dir.
    if let Some(why) = instance::startup_refusal() {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "maiTerm not started: {why}");
        return;
    }
    // A config root inherited from the maiTerm tab this one was started in is that tab's account,
    // never ours (docs/login.md §6.1). Still single-threaded, which env mutation needs.
    SCRUBBED_ACCOUNT_ENV.get_or_init(accounts::scrub_inherited_account_env);
    // One instance per data dir, before ANYTHING reads or writes it (instance_lock.rs).
    // Bound for the whole of run(); the app's own exit releases it with the process.
    let argv: Vec<String> = std::env::args().collect();
    let opens_files = !share::open::paths_from_args(&argv, None).is_empty();
    let _instance = match instance_lock::acquire(instance_lock::launch_wait(opens_files)) {
        instance_lock::Outcome::Held(lock) => {
            // Still single-threaded here, which is what makes this safe.
            std::env::remove_var(instance_lock::HANDOFF_TRIES_ENV);
            Some(lock)
        }
        instance_lock::Outcome::Unguarded(why) => {
            // Logging isn't up yet; noted in setup() below.
            UNGUARDED_LAUNCH.get_or_init(|| why);
            None
        }
        instance_lock::Outcome::Taken => {
            second_instance_exit(opens_files);
            return;
        }
    };

    // Arm crash marker BEFORE any other init. arm_running_marker() captures
    // whether a marker file from the previous run still exists (= unclean
    // exit) and then re-writes it for this run. The captured PreviousRunInfo
    // is cached in the function's static so get_app_diagnostics can read it
    // back without us having to thread it through AppState.
    let _prev_run = arm_running_marker();

    // Raise the fd soft limit before anything can spawn PTYs or sockets.
    // Logged in setup() once the log plugin is active.
    let fd_limit_raise = raise_fd_limit();

    let app_state = Arc::new(AppState::new());

    // The label the first window had, when it wasn't "main": its agent requests name it.
    let mut renamed_window: Option<String> = None;

    // Load persisted state and run migration
    {
        let mut data = app_state.app_data.write();
        *data = load_state();
        migrate_app_data(&mut data);
        // The run queue starts empty, so no job row or job tab outlives the last run. Before the
        // scrollback prune below, which then drops the swept tabs' rows.
        hive::queue::sweep_jobs(&mut data);
        migrate_scrollback_to_db(&mut data, &app_state.scrollback_db);
        // One-time: clear the stale pty_id high-watermark so restore can trust
        // pty_id as "live at last shutdown" instead of inferring from timestamps.
        reconcile_tab_liveness(&mut data, &app_state.scrollback_db);
        // Flush the cleaned JSON (scrollback stripped + liveness reconciled) to disk
        let _ = save_state(&data);

        // Sweep scrollback DB for rows whose tab no longer exists in state —
        // backstop for any path that drops tabs without deleting their row.
        match app_state.scrollback_db.prune_orphans(&data.all_tab_ids()) {
            Ok(n) if n > 0 => log::info!("Pruned {} orphan scrollback rows at startup", n),
            Ok(_) => {}
            Err(e) => log::warn!("Startup scrollback prune failed: {}", e),
        }

        // Seed memory trend ring buffer from disk so post-mortem analysis
        // after a crash/restart still has the RSS history leading up to it.
        let persisted_trend = load_memory_trend();
        if !persisted_trend.is_empty() {
            log::info!("Loaded {} memory trend samples from disk", persisted_trend.len());
            *app_state.memory_samples.write() = persisted_trend;
        }

        // Ensure at least one window exists (fresh install)
        if data.windows.is_empty() {
            let mut win = WindowData::new("main".to_string());
            let ws = Workspace::new("Default".to_string());
            win.active_workspace_id = Some(ws.id.clone());
            win.workspaces.push(ws);
            data.windows.push(win);
        }

        // Ensure the first window has label "main" (Tauri creates this from tauri.conf.json)
        if let Some(first) = data.windows.first_mut() {
            if first.label != "main" {
                renamed_window = Some(std::mem::replace(&mut first.label, "main".to_string()));
            }
        }
    }

    let builder = tauri::Builder::default();

    // Windows/Linux open a file by launching a SECOND process with the path in argv; this
    // hands that argv to the running maiTerm and exits the newcomer (docs/workspace-share.md
    // §7). Registered first, as the plugin requires. Release only: dev and prod share the
    // bundle identifier, so in dev it would forward to — and quit in favour of — an installed
    // maiTerm. macOS delivers files as `RunEvent::Opened` instead. Keeping two processes off
    // one data dir is NOT this plugin's job any more: it runs too late for that, and not on
    // macOS. The lock at the top of run() is (instance_lock.rs).
    #[cfg(all(not(target_os = "macos"), not(debug_assertions)))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        share::open::second_launch(app, share::open::paths_from_args(&argv, Some(std::path::Path::new(&cwd))));
    }));

    let builder = builder
        .plugin(build_log_plugin().build())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin({
            let mut ws = tauri_plugin_window_state::Builder::new()
                .with_state_flags(tauri_plugin_window_state::StateFlags::all())
                // Only track the "main" window — dynamically created windows
                // (UUID labels) are managed by our own state system. The plugin
                // can cause WebView2 init issues on Windows for unknown labels.
                .with_filter(|label| label == "main");
            if cfg!(debug_assertions) {
                ws = ws.with_filename("window-state-dev.json");
            }
            ws.build()
        });

    #[cfg(all(feature = "mcp-bridge", debug_assertions))]
    let builder = builder.plugin(tauri_plugin_mcp_bridge::init());

    builder
        .manage(app_state.clone())
        // Files (docs/file-tree.md §13): root hubs and their webview subscriptions.
        .manage(filetree::FileTreeState::new())
        // A Hive's gallery files, read by asset id only (docs/hive.md §10.5).
        .register_asynchronous_uri_scheme_protocol(hive::gallery::serve::SCHEME, |ctx, req, responder| {
            hive::gallery::serve::handle(ctx.app_handle().clone(), ctx.webview_label().to_string(), req, responder)
        })
        // The files behind a decision card's options, read by asset id only (mailink/decision_serve.rs).
        .register_asynchronous_uri_scheme_protocol(mailink::decision_serve::SCHEME, |ctx, req, responder| {
            mailink::decision_serve::handle(ctx.app_handle().clone(), ctx.webview_label().to_string(), req, responder)
        })
        // A Channel to a page that reloaded still "sends" without an error, so a reload is the
        // only signal that the window's Files subscriptions are gone.
        .on_page_load(|webview, payload| {
            if let tauri::webview::PageLoadEvent::Started = payload.event() {
                if let Some(ft) = webview.try_state::<Arc<filetree::FileTreeState>>() {
                    ft.window_gone(webview.label());
                }
            }
        })
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::Focused(focused) => {
                    if let Some(ft) = window.try_state::<Arc<filetree::FileTreeState>>() {
                        ft.window_focus(window.label(), *focused);
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    if let Some(ft) = window.try_state::<Arc<filetree::FileTreeState>>() {
                        ft.window_destroyed(window.label());
                    }
                }
                _ => {}
            }
            // Remember which terminal window was last key, so a menu click made
            // while Preferences is focused (or while everything is minimized)
            // still has a window to act on.
            if let tauri::WindowEvent::Focused(true) = event {
                let label = window.label();
                if label != "preferences" && label != "help" {
                    *LAST_FOCUSED_WINDOW.write() = Some(label.to_string());
                    if let Some(state) = window.try_state::<Arc<AppState>>() {
                        browser_link::touch_window(&state, label);
                    }
                }
            }
        })
        .setup(move |app| {
            // PATH-only Git installations must be discoverable even when the setup wizard
            // has already run and the user never visits Preferences > Terminal.
            #[cfg(windows)]
            tauri::async_runtime::spawn_blocking(|| {
                if windows_setup::git_bash_for_spawn().is_none() {
                    windows_setup::git_bash();
                }
            });

            // A cold launch on Windows/Linux names the file in our own argv (macOS delivers
            // even a cold launch as `RunEvent::Opened`). Queued; the frontend drains it on mount.
            #[cfg(not(target_os = "macos"))]
            {
                let args: Vec<String> = std::env::args().collect();
                share::open::deliver(app.handle(), share::open::paths_from_args(&args, std::env::current_dir().ok().as_deref()));
            }

            // tauri-plugin-log is active by now — surface the warning that
            // arm_running_marker() captured before the logger was ready.
            log_previous_run_status();

            if let Some(why) = UNGUARDED_LAUNCH.get() {
                log::warn!("Single-instance lock unavailable, running unguarded: {why}");
            }
            if let Some(names) = SCRUBBED_ACCOUNT_ENV.get().filter(|n| !n.is_empty()) {
                log::info!("Removed inherited account env no maiTerm chose for this one: {}", names.join(", "));
            }
            if let Some(name) = instance::name() {
                log::info!(
                    "Isolated instance {name:?}: data in {:?}, no global writes, maiLink {}",
                    state::persistence::app_data_dir(),
                    if instance::mailink_refusal().is_none() { "on its own port" } else { "off" }
                );
            }

            match fd_limit_raise {
                Some((old, new)) => log::info!("Raised RLIMIT_NOFILE soft limit {} -> {}", old, new),
                None => log::warn!("RLIMIT_NOFILE soft limit not raised (already at max or setrlimit failed)"),
            }

            // Before anything opens a tunnel of its own: whatever still holds one of our
            // ControlPath sockets belongs to a run that did not exit cleanly, and would
            // otherwise squat its remote port for as long as the machine stays up.
            commands::ssh_tunnel::kill_orphaned_tunnels();

            // Default-on deshittification rules, once per user account. The "already
            // settled" marker lives beside ~/.claude, not in AppData, so it needs no
            // state-loaded gate.
            if instance::global_write_refusal().is_none() {
                commands::deshittify::seed_default_rules();
                // Agent Defaults' defaults of its own: Claude keeps transcripts 500 days, and
                // compacts at its whole window rather than ~400k.
                // No state-loaded gate: a first launch has no state file and must be seeded
                // too, and the seed is settled per FILE, so a launch that picks the wrong one
                // (state unreadable, accounts unknown) leaves the right one for the next.
                let paths = agent_defaults::Paths::real(&app_state.app_data.read().preferences);
                if let Some(p) = paths {
                    agent_defaults::seed_retention(&p);
                    agent_defaults::seed_compact_window(&p);
                    agent_defaults::seed_advisor(&p);
                }
            }

            // Account config roots no account claims (docs/login.md §10). Removing an account
            // deletes its root, but a runtime process launched under it holds CLAUDE_CONFIG_DIR
            // for its whole life and RECREATES the directory on its next write — by which point
            // maiTerm has forgotten the account, so no other path reaches it again.
            //
            // Startup is the right moment: the process that resurrected a root has exited, and
            // preferences are loaded. It sits in `setup` rather than beside the load, next to
            // the identical scrollback prune, because tauri-plugin-log is only active here and
            // a sweep that deletes directories has to leave a record.
            //
            // **Gated on the state file actually having loaded.** "Preferences are loaded by
            // now" was not the safety property this needed: `load_state()` returns
            // `AppData::default()` when the file is missing, unreadable or unparseable, and an
            // empty `managed_accounts` from THAT is not "no accounts" — it is "no idea". Without
            // this gate, one corrupt launch deleted every account root, permanently, in the same
            // second `preserve_corrupt` was saving the file so the user could recover. Same
            // reasoning as `save_state`'s backup guard, which uses the same flag; the difference
            // is that a clobbered backup is recoverable and a deleted config root is not.
            if !state::state_loaded_successfully() {
                log::warn!(
                    "Skipping account root prune: state did not load, so an empty account \
                     list would mean 'unknown', not 'none'"
                );
            } else {
                let data = app_state.app_data.read();
                for rt in accounts::ALL_RUNTIMES.iter().copied() {
                    let keep: Vec<String> = data
                        .preferences
                        .managed_accounts
                        .iter()
                        .filter(|a| a.runtime == rt.slug())
                        .map(|a| a.id.clone())
                        .collect();
                    match accounts::prune_orphan_roots(rt, &keep) {
                        Ok(ids) if !ids.is_empty() => log::info!(
                            "Pruned {} orphan {} account root(s) at startup: {}",
                            ids.len(),
                            rt.slug(),
                            ids.join(", ")
                        ),
                        Ok(_) => {}
                        Err(e) => {
                            log::warn!("Account root prune failed for {}: {}", rt.slug(), e)
                        }
                    }
                }
            }
            // A no-op unless a managed Claude account root exists on disk, so it runs even when the
            // state didn't load (the roots on disk are what it reads, not the preferences).
            accounts::sync_claude_project_trust_for_home();

            // Window title is set dynamically from the frontend (workspace name)

            // Restore additional windows beyond "main".
            //
            // The monitor count can be unknowable at launch — a deploy or a relaunch while
            // the displays are asleep or the lock screen is up reports no screens at all.
            // That is an absence, not a display configuration (see
            // commands::window::monitor_count): restoring geometry under a "0" key put
            // every window at a phantom rect, and because the frontend poller then adopted
            // the real count without re-placing anything, the next move saved that rect
            // back under the real key. With no count we restore nothing and let the
            // windows come up at their default size; the frontend places them the moment
            // the displays return.
            let monitor_count = commands::window::monitor_count(app.handle());
            if monitor_count.is_none() {
                log::info!("No monitors at startup (displays asleep or locked) — deferring window geometry until they return");
            }

            let extra_windows: Vec<String> = {
                let mut data = app_state.app_data.write();
                // Migrate legacy flat fields into geometry map — only under a real count,
                // so an old arrangement is never filed under a phantom layout.
                if let Some(count) = monitor_count {
                    for w in &mut data.windows {
                        w.migrate_legacy_geometry(count);
                    }
                }
                data.windows.iter()
                    .skip(1) // skip "main" — already created by Tauri
                    .map(|w| w.label.clone())
                    .collect()
            };

            for label in extra_windows {
                let url = if cfg!(debug_assertions) {
                    commands::window::dev_url(app.handle(), "")
                } else {
                    tauri::WebviewUrl::App("index.html".into())
                };
                // Title is set dynamically from the frontend (workspace name)
                let title = if cfg!(debug_assertions) { "maiTerm (Dev)" } else { "maiTerm" };

                let geometry = monitor_count.and_then(|count| {
                    let data = app_state.app_data.read();
                    data.window(&label).and_then(|w| w.geometry_for(count)).cloned()
                });

                // No count means no answer about WHERE the window goes — but its size is
                // not in question, and defaulting it would hand the placement that follows
                // the displays returning a width change to deliver to a live agent.
                let last_size = if monitor_count.is_none() {
                    let data = app_state.app_data.read();
                    data.window(&label).and_then(|w| w.last_geometry()).map(|g| (g.width, g.height))
                } else {
                    None
                };

                let (w, h) = geometry.as_ref()
                    .map(|g| (g.width, g.height))
                    .or(last_size)
                    .unwrap_or((1200.0, 800.0));

                let mut builder = WebviewWindowBuilder::new(app, &label, url)
                    .title(title)
                    .inner_size(w, h)
                    .min_inner_size(800.0, 600.0)
                    .resizable(true)
                    .fullscreen(false)
                    .background_color(commands::window::DEFAULT_WINDOW_BG);

                #[cfg(target_os = "macos")]
                {
                    builder = builder
                        .hidden_title(true)
                        .title_bar_style(tauri::TitleBarStyle::Overlay);
                }

                match builder.build() {
                    Ok(win) => {
                        if let Some(ref geom) = geometry {
                            if commands::window::apply_restored_position(&win, geom, &label) {
                                log::info!("Restoring window '{}' at ({}, {}) size {}x{} (monitors={})",
                                    label, geom.x, geom.y, w, h, monitor_count.unwrap_or(0));
                            }
                        }
                    }
                    Err(e) => {
                        log::error!("Failed to restore window '{}': {}", label, e);
                    }
                }
            }

            // Custom app menu
            let quit_item = MenuItem::with_id(app, "quit", "Quit maiTerm", true, Some("CmdOrCtrl+Q"))?;
            let preferences_item = MenuItem::with_id(app, "preferences", "Preferences…", true, Some("CmdOrCtrl+,"))?;
            let reload_all_item = MenuItem::with_id(app, "reload_all", "Reload All Windows", true, None::<&str>)?;
            let new_window_item = MenuItem::with_id(app, "new_window", "New Window", true, Some("CmdOrCtrl+N"))?;
            let duplicate_window_item = MenuItem::with_id(app, "duplicate_window", "Duplicate Window", true, Some("CmdOrCtrl+Shift+N"))?;
            let reload_tab_item = MenuItem::with_id(app, "reload_tab", "Reload Current Tab", true, None::<&str>)?;
            let reload_window_item = MenuItem::with_id(app, "reload_window", "Reload Current Window", true, None::<&str>)?;
            let clear_nav_history_item = MenuItem::with_id(app, "clear_nav_history", "Clear Back/Forward History", true, None::<&str>)?;
            let help_item = MenuItem::with_id(app, "help", "Help", true, Some("CmdOrCtrl+/"))?;
            let check_updates_item = MenuItem::with_id(app, "check_updates", "Check for Updates…", true, None::<&str>)?;
            let report_bug_item = MenuItem::with_id(app, "report_bug", "Report Bug…", true, None::<&str>)?;
            let feature_request_item = MenuItem::with_id(app, "feature_request", "Submit Feature Request…", true, None::<&str>)?;

            let about = AboutMetadata {
                name: Some("maiTerm".into()),
                version: Some(APP_VERSION.into()),
                copyright: Some("© 2026 Flexmark International LLC".into()),
                credits: Some("A modern terminal emulator with workspace organization, split panes, and Claude Code integration.\n\nhttps://maiterm.dev/".into()),
                ..Default::default()
            };

            let app_menu = SubmenuBuilder::new(app, "maiTerm")
                .about(Some(about))
                .separator()
                .item(&check_updates_item)
                .item(&preferences_item)
                .separator()
                .services()
                .separator()
                .hide()
                .hide_others()
                .show_all()
                .separator()
                .item(&quit_item)
                .build()?;

            let export_state_item = MenuItem::with_id(app, "export_state", "Export State…", true, None::<&str>)?;
            let import_state_item = MenuItem::with_id(app, "import_state", "Import State…", true, None::<&str>)?;
            let import_workspace_item = MenuItem::with_id(app, "import_workspace", "Import Shared Workspace…", true, None::<&str>)?;

            let file_menu = SubmenuBuilder::new(app, "File")
                .item(&new_window_item)
                .item(&duplicate_window_item)
                .separator()
                .item(&reload_tab_item)
                .item(&reload_all_item)
                .separator()
                .item(&export_state_item)
                .item(&import_state_item)
                .separator()
                .item(&import_workspace_item)
                .build()?;

            let edit_menu = SubmenuBuilder::new(app, "Edit")
                .undo()
                .redo()
                .separator()
                .cut()
                .copy()
                .paste()
                .select_all()
                .build()?;

            let window_menu = SubmenuBuilder::new(app, "Window")
                .minimize()
                .close_window()
                .separator()
                .item(&reload_window_item)
                .item(&clear_nav_history_item)
                .build()?;

            let help_menu = SubmenuBuilder::new(app, "Help")
                .item(&help_item)
                .item(&check_updates_item)
                .separator()
                .item(&report_bug_item)
                .item(&feature_request_item)
                .build()?;

            let menu = MenuBuilder::new(app)
                .items(&[&app_menu, &file_menu, &edit_menu, &window_menu, &help_menu])
                .build()?;

            app.set_menu(menu)?;

            // Prepare the Claude Code IDE MCP server synchronously: bind the
            // port, generate the auth token, and write ~/.claude.json + hooks
            // + skill BEFORE setup() returns. The frontend doesn't load (and
            // therefore no PTY can spawn or fire auto-resume) until we're
            // done here, which eliminates the race where `claude --resume`
            // read a stale MCP port from a prior maiTerm instance.
            // The maiterm-tab mod each tab's shell is pointed at; written before any PTY spawns.
            claude_code::claude_mod::install();

            if let Some(setup) = claude_code::server::prepare_server(&app_state) {
                // The registrar may just have created CODEX_HOME on first launch.
                if instance::global_write_refusal().is_none() {
                    let prefs = app_state.app_data.read().preferences.clone();
                    if prefs.codex_ide {
                        if let Some(paths) = agent_defaults::Paths::real(&prefs) {
                            agent_defaults::seed_codex_scrollback(&paths);
                        }
                    }
                }
                let server_state = app_state.clone();
                let server_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    claude_code::server::serve_server(server_handle, server_state, setup).await;
                });
            }

            // The Chrome extension's native-messaging host (docs/browser-link.md §2), rewritten
            // each launch so a moved or updated app heals itself.
            if app_state.app_data.read().preferences.browser_link_enabled && instance::global_write_refusal().is_none() {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    browser_link::install::sync(true);
                    if let Err(e) = browser_link::install::refresh_unpacked_copy(&handle) {
                        log::warn!("[browser-link] {e}");
                    }
                });
            }

            // Shadowed SSH transcripts outlive whichever feature wrote them, so pruning is
            // the app's job, not maiLink's. It used to run inside `mailink::start`, which
            // meant an Overlord-only user — who now populates the same directory — kept
            // every shadow file forever.
            mailink::mirror::prune_stale_shadows();

            // Files on an open decision card stay out of the asset store's eviction
            // (mailink/decision_files.rs). Files are stored whether or not maiLink runs.
            mailink::assets::register_pins(Arc::downgrade(&app_state));

            // The Hive run queue starts jobs through its windows from here on (docs/hive.md §6.8).
            hive::queue::install(app_state.clone(), app.handle().clone());

            // What the agents' mods' inbox settles alone (claude_code/mod_inbox.rs): a prompt
            // Claude dropped after its sender stopped waiting is typed through the hold queue; one
            // whose run can't be confirmed is put to the human. Weak: the inbox lives inside the
            // state it hands back to.
            {
                let state = Arc::downgrade(&app_state);
                let handle = app.handle().clone();
                app_state.mod_inbox.set_settle(move |tab_id, how, text| match how {
                    claude_code::mod_inbox::Settled::Dropped => {
                        if let Some(app) = state.upgrade() {
                            crate::mailink::draft_hold::hand_back(app, tab_id, text);
                        }
                    }
                    claude_code::mod_inbox::Settled::Unconfirmed => {
                        let preview: String = text.trim().chars().take(120).collect();
                        let _ = handle.emit("agent-prompt-unconfirmed", serde_json::json!({ "tab_id": tab_id, "preview": preview }));
                    }
                });
            }
            // A Hive suspended when maiTerm stopped stays parked until its resume (docs/hive.md §6.8).
            hive::queue::park_suspended(&app_state.app_data);
            // Runs open when maiTerm stopped are interrupted, and each worker hears so at its next
            // session start. Before any tab is up, so no session start can come first.
            hive::run::restart_notices(&app_state.app_data);
            // Each coordinator learns where its Hive stands at its next session start, since
            // notices sent while maiTerm was down reached nobody (docs/hive.md §11.2).
            hive::owed::owe_after_restart(&app_state.app_data);
            // Waiters a usage-limit breaker holds launch at its reset (docs/hive.md §7.8).
            if let Some(until) = hive::fuses::book().breaker_until(hive::fuses::now_ms()) {
                hive::waiters::poll_all_at(app_state.clone(), app.handle().clone(), until);
            }
            // Lands a stopped maiTerm left running are settled from the repos and held, so the
            // coordinator's next hiveLand resumes each (docs/hive.md §8.1). Git, before any tab.
            hive::land::reconcile(&app_state.app_data);
            if let Some(old) = &renamed_window {
                agent_requests::remap_id(app.handle(), old, "main");
            }
            // A land's card isn't saved with the other agent requests: every land waiting on the
            // human gets its card back, built from the land as it is, under its own id (docs/hive.md §8.1, §8.3). The windows read the list
            // when they load.
            hive::land::approval::refile_pending(&app_state, app.handle());
            // Each Hive's MEMORY.md rebuilt once (agents may have written while maiTerm was down),
            // then its memory folder watched (docs/hive.md §9). Off the setup thread.
            hive::memory::watch_all(&app_state, app.handle());
            // Each Hive's daily digest of what its coordinator decided alone, checked hourly
            // (docs/hive.md §7.6).
            hive::autonomy::start_digest_timer(app_state.clone(), app.handle().clone());
            hive::health::start_timer(app_state.clone(), app.handle().clone());
            // Gallery thumbnails are made from here on, each gallery's waiting ones as it opens.
            hive::gallery::thumbs::install(app.handle().clone());

            // Stack copies' branch checkouts whose branch is gone (docs/hive.md §6.9). Git, so off
            // the setup thread.
            {
                let state = app_state.clone();
                std::thread::spawn(move || {
                    let n = stack::prune_worktrees(&state);
                    if n > 0 {
                        log::info!("stack: pruned {n} branch checkout(s)");
                    }
                });
            }

            // maiLink mobile-companion LAN bridge (docs/mailink-protocol.md): a separate,
            // opt-in TLS listener — only started when the user has enabled it. Kept distinct
            // from the localhost-only Claude-Code server above.
            if app_state.app_data.read().preferences.mailink_enabled && instance::mailink_refusal().is_none() {
                if let Err(e) = mailink::start(&app_state, app.handle().clone()) {
                    log::error!("[maiLink] {e}");
                }
            }

            // Comms integration (/maiterm resolve): global thread-reply watcher.
            // Always spawned — it idles cheaply when no tab is bound, and bound
            // tabs persist on disk so this doubles as restart rehydration.
            tauri::async_runtime::spawn(comms::watcher_loop(app_state.clone(), app.handle().clone()));

            // Follow-up watch scripts (docs/follow-ups.md §5.1). Always spawned, like the comms
            // watcher: it idles when no script is waiting, and the scripts persist on their tabs.
            tauri::async_runtime::spawn(watch::watch_loop(app_state.clone(), app.handle().clone()));

            // MCP servers through maiTerm (docs/mcp-proxy.md): load them and keep their tool
            // lists current. Served on the Claude Code server's port under /mcp/x/<id>.
            mcp_proxy::start(app.handle().clone(), app_state.clone());

            // Background tasks owned by Rust (independent of any webview's
            // event loop). See commands/scheduler.rs for the rationale.
            commands::scheduler::spawn_backup_scheduler(app_state.clone());
            commands::scheduler::spawn_memory_sampler(app_state.clone());

            app.on_menu_event(|app_handle, event| {
                match event.id().as_ref() {
                    "quit" => {
                        // Emit event so each window can save scrollback before exit.
                        // Don't close windows directly — that triggers closeWindow()
                        // which removes window data from state.
                        if !ask_to_resume_agents(app_handle) {
                            let _ = app_handle.emit("quit-requested", ());
                        }
                    }
                    "preferences" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = commands::window::open_preferences_window(win, app_handle.clone(), None);
                        }
                    }
                    "reload_tab" => {
                        // Emit event so the focused window can reload the active tab's PTY
                        emit_to_focused_window(app_handle, "reload-tab");
                    }
                    "reload_all" => {
                        for (_, win) in app_handle.webview_windows() {
                            let _ = tauri::WebviewWindow::eval(&win, "window.location.reload()");
                        }
                    }
                    "reload_window" => {
                        // Reload the focused window (find it by checking is_focused)
                        for (_, win) in app_handle.webview_windows() {
                            if win.is_focused().unwrap_or(false) {
                                let _ = tauri::WebviewWindow::eval(&win, "window.location.reload()");
                                break;
                            }
                        }
                    }
                    "clear_nav_history" => {
                        // Each window has its own navHistoryStore; emit only to
                        // the focused window so we don't wipe history elsewhere.
                        emit_to_focused_window(app_handle, "clear-nav-history");
                    }
                    "export_state" | "import_state" | "import_workspace" => {
                        // Emit to the focused window so the frontend can show a file
                        // dialog — one dialog, not one per open window.
                        emit_to_focused_window(app_handle, event.id().as_ref());
                    }
                    // The accelerator and the menu item are two different events, and
                    // only one of them reaches the webview. macOS offers a Cmd-key to
                    // the key window's view hierarchy BEFORE the main menu, so the
                    // frontend keydown handler in +layout.svelte swallows Cmd+N /
                    // Cmd+Shift+N and this arm never runs for the shortcut. A CLICK on
                    // File ▸ New Window has no keydown at all, so if this arm does
                    // nothing the menu item is dead — which is what it was.
                    "new_window" => {
                        let state = app_handle.state::<Arc<AppState>>();
                        if let Err(e) = commands::window::create_window(app_handle.clone(), state) {
                            log::error!("Menu 'New Window' failed: {e}");
                        }
                    }
                    "duplicate_window" => {
                        // Duplication needs every tab's live scrollback and cwd, which
                        // only the webview holds — so one window has to do it for us.
                        emit_to_focused_window(app_handle, "duplicate-window");
                    }
                    "help" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = commands::window::open_help_window(win, app_handle.clone(), None);
                        }
                    }
                    "report_bug" => {
                        #[allow(deprecated)]
                        let _ = tauri_plugin_shell::ShellExt::shell(app_handle)
                            .open("https://github.com/Flexmark-Intl/maiterm/issues/new?labels=bug&type=bug", None);
                    }
                    "check_updates" => {
                        // The old comment here said "emit to all windows so the focused
                        // one can handle it" — but all of them handled it, so one click
                        // ran N update checks and popped N toasts.
                        emit_to_focused_window(app_handle, "check-for-updates");
                    }
                    "feature_request" => {
                        #[allow(deprecated)]
                        let _ = tauri_plugin_shell::ShellExt::shell(app_handle)
                            .open("https://github.com/Flexmark-Intl/maiterm/issues/new?type=feature", None);
                    }
                    _ => {}
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::terminal::spawn_terminal,
            commands::terminal::write_terminal,
            commands::terminal::probe_shell_line,
            commands::terminal::resize_terminal,
            commands::terminal::kill_terminal,
            commands::terminal::get_pty_info,
            commands::terminal::get_pty_foreground,
            commands::terminal::get_pty_foreground_job,
            commands::terminal::list_dropped_ssh,
            commands::terminal::get_live_program_statuses,
            commands::terminal::clear_program_status,
            commands::terminal::note_typed_ssh,
            commands::terminal::kill_pty_foreground_job,
            commands::terminal::list_live_ptys,
            commands::terminal::read_clipboard_file_paths,
            commands::terminal::detect_windows_shells,
            windows_setup::detect_claude_setup,
            windows_setup::claude_setup_add_to_path,
            windows_setup::open_claude_setup,
            commands::terminal::scroll_terminal,
            commands::terminal::scroll_terminal_to,
            commands::terminal::get_terminal_scrollback_info,
            commands::terminal::search_terminal,
            commands::terminal::terminal_bracketed_paste,
            commands::terminal::get_agent_liveness,
            commands::terminal::get_agent_liveness_batch,
            commands::terminal::serialize_terminal,
            commands::terminal::restore_terminal_scrollback,
            commands::terminal::clear_terminal_scrollback,
            commands::terminal::get_terminal_selection_text,
            commands::terminal::start_selection,
            commands::terminal::update_selection,
            commands::terminal::clear_selection,
            commands::terminal::copy_selection,
            commands::terminal::select_all,
            commands::terminal::scroll_selection,
            commands::terminal::set_terminal_visible,
            commands::terminal::refresh_terminal_frame,
            commands::terminal::get_terminal_recent_text,
            commands::terminal::save_terminal_scrollback,
            commands::terminal::save_all_scrollback,
            commands::terminal::restore_terminal_from_saved,
            commands::terminal::has_saved_scrollback,
            commands::terminal::get_saved_scrollback_text,
            commands::terminal::get_saved_terminal_size,
            commands::workspace::get_app_data,
            commands::workspace::count_session_id_claimants,
            commands::workspace::create_workspace,
            commands::workspace::delete_workspace,
            commands::workspace::rename_workspace,
            commands::workspace::split_pane,
            commands::workspace::delete_pane,
            commands::workspace::rename_pane,
            commands::workspace::create_tab,
            commands::workspace::delete_tab,
            commands::workspace::move_tab_to_workspace,
            commands::workspace::move_tab_to_pane,
            commands::workspace::move_tab_to_split,
            commands::workspace::rename_tab,
            commands::workspace::update_editor_tab_file,
            commands::workspace::set_active_workspace,
            commands::workspace::suspend_workspace,
            commands::workspace::resume_workspace,
            commands::workspace::set_active_pane,
            commands::workspace::set_active_tab,
            commands::workspace::heal_pane_active_tab,
            commands::workspace::set_tab_pty_id,
            commands::workspace::suspend_tab,
            commands::workspace::mark_tabs_suspended,
            commands::workspace::set_tab_pinned,
            commands::workspace::set_sidebar_width,
            commands::workspace::set_sidebar_collapsed,
            commands::workspace::set_file_tree_open,
            commands::workspace::set_file_tree_width,
            commands::workspace::set_workspace_file_tree_pin,
            filetree::commands::ft_resolve_place,
            filetree::commands::ft_open,
            filetree::commands::ft_close,
            filetree::commands::ft_pause,
            filetree::commands::ft_ack,
            filetree::commands::ft_expand,
            filetree::commands::ft_collapse,
            filetree::commands::ft_refresh,
            filetree::commands::ft_retry_host,
            filetree::commands::ft_local_hostname,
            filetree::commands::ft_locate,
            filetree::commands::ft_exists,
            filetree::commands::ft_stat,
            filetree::commands::ft_search,
            filetree::commands::ft_diff_base,
            filetree::commands::ft_op,
            filetree::commands::ft_prepare_delete,
            agent_files::commands::agent_files_activity,
            agent_files::commands::agent_files_marks,
            agent_files::commands::agent_files_turns,
            agent_files::commands::agent_files_remap_tab,
            agent_files::commands::agent_files_baseline,
            agent_files::commands::agent_files_baseline_stat,
            commands::workspace::set_split_ratio,
            commands::workspace::set_tab_scrollback,
            commands::workspace::set_tab_notes,
            commands::workspace::set_tab_notes_open,
            commands::workspace::set_tab_notes_mode,
            commands::workspace::set_tab_composer_open,
            commands::workspace::set_tab_composer_draft,
            commands::workspace::set_tab_mesh_purpose,
            commands::workspace::set_tab_runtime,
            commands::workspace::reorder_tabs,
            commands::workspace::reorder_workspaces,
            commands::workspace::duplicate_workspace,
            commands::workspace::exit_app,
            reopen::restart_app,
            commands::workspace::begin_shutdown,
            commands::workspace::quit_app,
            commands::workspace::sync_state,
            commands::workspace::get_preferences,
            commands::workspace::set_preferences,
            commands::workspace::copy_tab_history,
            commands::workspace::set_tab_restore_context,
            commands::workspace::set_tab_last_cwd,
            commands::workspace::set_tab_auto_resume_context,
            commands::workspace::set_tab_auto_resume_enabled,
            agent_bridge::bridge_connect,
            agent_bridge::bridge_disconnect,
            agent_bridge::bridge_note,
            agent_bridge::bridge_state,
            agent_bridge::bridge_candidates,
            agent_bridge::bridge_send,
            agent_bridge::bridge_claim,
            agent_bridge::bridge_fork_target,
            commands::workspace::set_tab_trigger_variables,
            commands::workspace::get_all_workspaces,
            commands::workspace::get_all_tabs,
            commands::workspace::list_system_sounds,
            commands::workspace::play_system_sound,
            commands::workspace::play_bell_sound,
            commands::workspace::add_workspace_note,
            commands::workspace::update_workspace_note,
            commands::workspace::delete_workspace_note,
            commands::workspace::set_workspace_bridge_all,
            commands::workspace::set_workspace_mesh_links,
            commands::workspace::set_workspace_mesh_topics,
            commands::workspace::set_workspace_stack,
            commands::workspace::set_tab_service_id,
            commands::workspace::add_tab_follow_up,
            commands::workspace::take_tab_follow_up,
            commands::workspace::meet_tab_follow_up,
            commands::workspace::approve_tab_follow_up_script,
            commands::workspace::decline_tab_follow_up_script,
            commands::workspace::follow_up_remote_home,
            commands::workspace::follow_up_watch_status,
            commands::workspace::publish_stack_runtime,
            commands::stack::suggest_stack,
            commands::stack::detect_repo_stack_file,
            commands::stack::default_stack_export_dir,
            commands::stack::preview_save_stack_file,
            commands::stack::save_stack_file,
            stack::stack_resolve_copy,
            stack::stack_release_copy,
            stack::stack_port_listener,
            stack::stack_pid_alive,
            stack::stack_stop_leftover,
            stack::stack_copy_targets,
            stack::stack_target_for,
            stack::stack_prune_worktrees,
            stack::get_stack_runtime_row,
            hive::queue::stack_job_arm,
            hive::queue::stack_lease_state,
            hive::queue::stack_lease_hold,
            hive::queue::stack_lease_done,
            hive::queue::hive_lease_override,
            hive::queue::hive_suspend_runs,
            hive::run::hive_set_run_queue,
            commands::accounts::list_account_runtimes,
            commands::accounts::reconcile_account,
            commands::accounts::read_account_identity,
            commands::accounts::account_spawn_env,
            commands::accounts::begin_account_login,
            commands::accounts::reauth_account_login,
            commands::accounts::cancel_account_login,
            commands::accounts::mint_account_token,
            commands::accounts::forget_account_token,
            commands::accounts::has_account_token,
            #[cfg(all(target_os = "macos", not(test)))]
            credentials::moves::list_keychain_moves,
            #[cfg(all(target_os = "macos", not(test)))]
            credentials::moves::move_keychain_item,
            commands::accounts::verify_account_local_token,
            commands::accounts::get_account_auth_failures,
            commands::accounts::submit_account_code,
            commands::accounts::reset_account_code,
            commands::accounts::prepare_remote_account_token,
            commands::accounts::discard_remote_account_token,
            commands::accounts::bind_remote_account,
            commands::accounts::discard_account_root,
            commands::accounts::list_private_browsers,
            commands::accounts::open_private_window,
            commands::accounts::account_reload_targets,
            commands::accounts::request_account_reload,
            commands::accounts::report_account_reload_done,
            commands::workspace::set_tab_mailink_native,
            commands::workspace::set_tab_mailink_excluded,
            commands::workspace::clear_tab_comms_binding,
            commands::workspace::set_workspace_mailink_native,
            commands::mailink::mailink_create_pairing,
            commands::mailink::mailink_set_enabled,
            commands::mailink::mailink_list_devices,
            commands::mailink::mailink_remove_device,
            commands::mailink::mailink_rename_device,
            commands::mailink::mailink_decision_files,
            commands::mailink::publish_queue_notes,
            commands::mailink::mailink_ring_queue_stopped,
            commands::overlord::get_overlord_tab_facts,
            commands::overlord::get_tabs_last_activity,
            commands::overlord::get_agent_reply_since,
            commands::overlord::get_tab_prompt,
            commands::overlord::get_tab_meta,
            commands::overlord::list_tab_models,
            commands::overlord::get_chat_image,
            commands::overlord::answer_tab_prompt,
            commands::overlord::answer_tab_prompt_as_human,
            commands::overlord::send_tab_message,
            commands::overlord::trust_dialog_open,
            commands::overlord::agent_input_box,
            commands::overlord::agent_announced,
            commands::overlord::agent_takes_prompt,
            commands::overlord::submit_prompt_to_agent,
            commands::overlord::deliver_to_agent,
            commands::overlord::run_shell_line_in_agent,
            commands::overlord::agent_dialog_open,
            commands::overlord::get_agent_reply_after_prompt,
            commands::overlord::agent_session_is_local,
            commands::overlord::get_tab_transcript,
            commands::overlord::append_overlord_ledger,
            commands::overlord::publish_overlord_snapshot,
            commands::overlord::get_overlord_ledger,
            commands::overlord::set_workspace_overlord,
            commands::overlord::set_workspace_overlord_exempt,
            commands::overlord::create_overlord_workspace,
            commands::workspace::set_tab_tasks_open,
            commands::workspace::set_tab_overlord_exempt,
            commands::workspace::set_tab_muted,
            commands::workspace::is_tab_muted,
            commands::workspace::set_tab_auto_continue,
            commands::workspace::set_workspace_muted,
            commands::workspace::set_workspace_parent,
            commands::tasks::set_workspace_tasks,
            commands::tasks::get_window_tasks,
            commands::tasks::get_workspace_tasks,
            commands::comms::comms_test_connection,
            commands::comms::comms_list_bot_channels,
            commands::workspace::set_tab_comms_monitor,
            commands::workspace::carry_tab_state_on_reload,
            commands::window::get_window_data,
            commands::window::create_window,
            commands::window::duplicate_window,
            commands::window::close_window,
            commands::window::list_move_targets,
            commands::window::move_workspace_to_window,
            agent_requests::file_agent_request,
            agent_requests::list_agent_requests,
            agent_requests::decide_agent_request,
            agent_requests::settle_agent_request,
            claude_code::server::comms_carry_out_request,
            browser_link::upload::browser_upload_carry_out,
            browser_link::find::browser_link_carry_out,
            browser_link::close::browser_close_carry_out,
            commands::browser_link::browser_link_status,
            commands::browser_link::browser_link_links,
            commands::browser_link::browser_link_reveal,
            commands::browser_link::browser_link_sync,
            commands::browser_link::browser_link_unlink,
            commands::browser_link::browser_link_prepare_unpacked,
            commands::browser_link::browser_link_open_extensions_page,
            mcp_proxy::mcp_servers_list,
            mcp_proxy::mcp_server_add,
            mcp_proxy::mcp_server_remove,
            mcp_proxy::mcp_server_set_token,
            mcp_proxy::mcp_server_set_enabled,
            mcp_proxy::mcp_server_set_workspaces,
            mcp_proxy::mcp_server_refresh,
            mcp_proxy::mcp_server_adopt_native,
            mcp_proxy::mcp_server_probe,
            mcp_proxy::mcp_server_sign_in,
            mcp_proxy::mcp_native_names,
            mcp_proxy::mcp_stdio_key_store,
            mcp_proxy::mcp_stdio_key_delete,
            mcp_proxy::mcp_stdio_server_add,
            mcp_proxy::mcp_stdio_server_set_route,
            commands::window::move_tab_to_window,
            commands::window::set_window_name,
            commands::window::save_window_geometry,
            commands::window::get_monitor_count,
            commands::window::restore_window_geometry,
            commands::window::set_window_background,
            commands::window::reset_window,
            commands::window::get_window_count,
            commands::window::reload_window,
            commands::window::open_preferences_window,
            commands::window::open_help_window,
            commands::editor::read_file,
            commands::editor::read_file_base64,
            commands::editor::write_file,
            commands::editor::scp_read_file,
            commands::editor::scp_read_file_base64,
            commands::editor::scp_write_file,
            commands::editor::save_clipboard_image,
            commands::editor::reveal_in_file_manager,
            commands::editor::open_with_default_app,
            commands::editor::download_remote_file,
            commands::editor::stage_remote_file_temp,
            commands::editor::scp_upload_files,
            commands::editor::cancel_scp_upload,
            commands::editor::create_editor_tab,
            commands::editor::watch_file,
            commands::editor::unwatch_file,
            commands::editor::canonical_editor_path,
            commands::editor::editor_file_identities,
            commands::editor::resolve_remote_editor_path,
            commands::editor::get_file_mtime,
            commands::editor::watch_remote_file,
            commands::editor::unwatch_remote_file,
            commands::editor::get_remote_file_mtime,
            commands::editor::git_show_file,
            commands::editor::is_directory,
            commands::editor::ssh_is_directory,
            commands::editor::list_files,
            commands::editor::ssh_list_files,
            commands::claude_code::claude_code_respond,
            commands::claude_code::claude_code_notify_selection,
            commands::claude_code::get_live_agent_sessions,
            commands::claude_code::refresh_agent_integrations,
            commands::agent_defaults::agent_defaults_status,
            commands::agent_defaults::agent_defaults_set,
            commands::agent_defaults::agent_defaults_manage,
            commands::agent_defaults::agent_defaults_enable,
            commands::agent_defaults::build_agent_defaults_setup_script,
            commands::deshittify::deshittify_status,
            commands::deshittify::deshittify_set_rule,
            commands::deshittify::deshittify_set_rules,
            commands::deshittify::build_deshittify_setup_script,
            commands::stale_agents::end_leftover_agent,
            commands::ssh_tunnel::start_ssh_tunnel,
            commands::ssh_tunnel::detach_ssh_tunnel,
            commands::ssh_tunnel::get_ssh_tunnel,
            commands::ssh_tunnel::get_mcp_port,
            commands::ssh_tunnel::get_mcp_auth,
            commands::ssh_tunnel::get_ssh_bridge_refusal,
            commands::ssh_tunnel::get_remote_bridge_env,
            commands::ssh_tunnel::get_maiterm_skill_scripts,
            commands::ssh_tunnel::build_codex_setup_script,
            commands::ssh_tunnel::build_agy_setup_script,
            commands::ssh_tunnel::build_agy_proxy_refresh_script,
            commands::ssh_tunnel::ssh_run_setup,
            commands::ssh_tunnel::probe_ssh_host,
            commands::workspace::create_diff_tab,
            commands::workspace::archive_tab,
            commands::workspace::restore_archived_tab,
            commands::workspace::delete_archived_tab,
            commands::workspace::export_state,
            commands::workspace::import_state,
            commands::relocate::find_missing_folders,
            commands::relocate::preview_relocation,
            commands::relocate::relocate_project,
            commands::relocate::pick_folder,
            commands::relocate::project_root_of,
            commands::relocate::folder_exists,
            commands::relocate::is_ephemeral_folder,
            commands::workspace::preview_import,
            commands::workspace::import_state_selective,
            commands::workspace::run_scheduled_backup,
            commands::workspace::trim_old_backups,
            commands::workspace::pick_backup_directory,
            commands::workspace::get_app_diagnostics,
            commands::workspace::read_app_logs,
            commands::system::check_full_disk_access,
            mail::mail_list_accounts,
            commands::system::open_full_disk_access_settings,
            share::commands::share_export_preview,
            share::commands::share_export_write,
            share::commands::share_read_file,
            share::commands::share_check_dirs,
            share::commands::share_probe,
            share::commands::share_clone_command,
            share::commands::share_import_build,
            share::open::take_pending_share_opens,
            hive::launch::hive_launch_command,
            hive::launch::hive_followed_advisor,
            hive::create::hive_preflight,
            hive::create::hive_detect_folder,
            hive::create::hive_trust_repo,
            hive::create::hive_commit_first,
            hive::create::hive_detect_tools,
            hive::media::status::hive_media_status,
            hive::media::verify::hive_media_verify,
            hive::media::view::hive_media_catalogue,
            hive::media::view::hive_media_check_requested,
            hive::media::install::hive_media_install,
            hive::media::install::hive_media_install_arm,
            hive::media::whisper::hive_media_whisper_model_path,
            hive::media::whisper::hive_media_whisper_model_download,
            hive::create::hive_create,
            hive::create::hive_check_brief_files,
            hive::create::hive_check_worker_grants,
            hive::fuses::hive_resume,
            hive::fuses::hive_pause,
            hive::finish::hive_finish_report,
            hive::tools::hive_live_worker_tabs,
            hive::tools::hive_workers,
            hive::retire::get_task_transcript,
            hive::gallery::view::gallery_list,
            hive::gallery::view::gallery_get,
            hive::gallery::view::gallery_collections,
            hive::gallery::view::gallery_add_files,
            hive::gallery::commands::gallery_tag,
            hive::gallery::commands::gallery_collect,
            hive::gallery::commands::gallery_rename_collection,
            hive::gallery::commands::gallery_delete_collection,
            hive::gallery::commands::gallery_trash,
            hive::gallery::commands::gallery_restore,
            hive::gallery::commands::gallery_empty_trash,
            hive::gallery::commands::gallery_trash_count,
            hive::gallery::commands::gallery_export,
            hive::gallery::commands::gallery_paths,
            hive::gallery::commands::gallery_recommendations,
            hive::gallery::budget::hive_set_gallery_settings,
            hive::change::hive_set_settings,
            hive::tool_change::hive_set_tools,
            hive::tool_change::hive_tools_change_preview,
            hive::create::hive_detect_generator_hosts,
            hive::delete::hive_delete_preview,
            hive::delete::hive_delete,
            hive::new_goal::hive_new_goal_preview,
            hive::new_goal::hive_new_goal,
            hive::new_goal::hive_ask_queen_to_land,
            hive::land::undo::hive_land_log,
            hive::land::undo::hive_undo_preview,
            hive::land::undo::hive_undo_land,
            hive::land::hive_retry_land,
            hive::diffstat::hive_diff_stats,
            hive::feed::hive_worker_metas,
            hive::memory::hive_memory_list,
            hive::memory::hive_memory_read,
            hive::memory::hive_memory_write,
            hive::memory::hive_memory_delete,
            hive::memory::hive_memory_kept,
            hive::memory::hive_memory_pin,
            hive::memory::hive_memory_unfiled,
            hive::checkpoints::hive_set_autonomy,
            hive::prompts::hive_take_over,
            hive::prompts::hive_prompt_routes,
            hive::decisions::hive_blocker_answered,
            hive::decisions::hive_decision_log,
            hive::decisions::hive_override_decision,
            hive::precedents::hive_precedents,
            hive::precedents::hive_precedent_edit,
            hive::precedents::hive_precedent_delete,
            hive::precedents::hive_precedent_promote,
            #[cfg(debug_assertions)]
            share::open::share_debug_open,
        ])
        .build(app_context())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // Native quit paths — Dock → Quit, `osascript … to quit`, logout/
            // restart — bypass the menu "Quit" → quit-requested → exit_app flow,
            // so historically the running marker was never cleared (making every
            // clean native quit look like a crash next launch) and MCP/PTY/tunnel
            // cleanup never ran. Converge them on the shared shutdown path here.
            // Idempotent with exit_app via the guard in run_shutdown_cleanup.
            // Both events: an AppleEvent quit (`osascript … to quit`, the deploy
            // script's path) tears the app down without ever raising ExitRequested,
            // so listening for that alone left the running marker behind — every
            // deploy looked like a crash next launch — and skipped the final state
            // flush, losing everything since the last command that happened to save.
            // Files opened from Finder — on a cold launch too, before any webview exists.
            // The variant only exists on macOS/iOS/Android, and it carries URLs, not paths.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let paths = urls
                    .iter()
                    .filter_map(|u| u.to_file_path().ok())
                    .filter(|p| share::open::is_share_path(p))
                    .collect();
                share::open::deliver(app_handle, paths);
            }
            if matches!(event, tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit) {
                if let Some(state) = app_handle.try_state::<Arc<AppState>>() {
                    commands::workspace::run_shutdown_cleanup(&state);
                } else {
                    state::persistence::clear_running_marker();
                }
            }
        });
}
