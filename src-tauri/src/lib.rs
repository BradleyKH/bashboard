mod agents;
mod app_log;
mod appimage_entry;
mod atomic_file;
mod backdrop_image;
mod background_agents;
mod browser;
mod browser_files;
pub mod browser_policy;
mod browser_tls;
mod ci;
mod cli;
mod child_process;
mod clipboard;
#[cfg(target_os = "linux")]
mod clipboard_linux;
mod config_dir;
mod containers;
mod crash_recovery;
mod credential_store;
mod database;
mod db_route;
mod desktop_entry;
mod editor_bundles;
mod editor_desktop;
mod editors;
mod etc_shells;
mod file_ops;
mod files;
mod fonts;
mod fs_events;
mod forge;
mod git;
mod git_branch_size;
mod git_branches;
mod git_fetch;
mod git_install;
mod git_watch;
mod git_worktrees;
mod history;
mod hook_install;
mod hooks;
// The hook itself runs in `bb`; the app uses only the version marker and binary name.
#[allow(dead_code)]
mod hook_client;
mod keywords;
mod links;
mod media;
#[cfg(target_os = "linux")]
mod media_linux;
mod media_mpris;
mod lock;
mod login_path;
// Built on every OS so a Windows build type-checks it; only macOS installs it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod mac_menu;
mod model_servers;
mod mount_info;
mod pacman_update;
mod page_watchdog;
mod pane_registry;
mod pane_reply;
mod pane_resolve;
mod pane_route;
mod platform;
mod proc_name;
mod ports;
mod powershell_prompt;
mod profiles;
mod pty;
mod pty_tail;
mod roster;
mod search;
mod second_instance;
mod settings;
mod settings_edit;
mod setup;
mod shell_integration;
mod skill_install;
mod size_route;
mod sys_info;
mod system;
#[cfg(target_os = "linux")]
mod system_volume;
mod tls_provider;
mod toast;
#[cfg(target_os = "linux")]
mod toast_linux;
#[cfg(target_os = "macos")]
mod toast_mac;
mod transcript;
mod usage;
mod webkit_env;
#[cfg(target_os = "linux")]
mod window_raise;
mod window_fit;
mod workspace;
mod worktree_new;
mod worktree_route;
mod worktree_trust;

/// WebView2 claims browser shortcuts (Ctrl+F find, Ctrl+R reload, Ctrl+P print, zoom, ...)
/// before the page sees them; a terminal needs those keys delivered to the shell instead.
#[cfg(windows)]
fn disable_browser_accelerators(window: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
    use windows_core::Interface;

    let _ = window.with_webview(|webview| unsafe {
        let settings = webview
            .controller()
            .CoreWebView2()
            .and_then(|core| core.Settings())
            .and_then(|s| s.cast::<ICoreWebView2Settings3>());
        match settings {
            Ok(s) => {
                if let Err(e) = s.SetAreBrowserAcceleratorKeysEnabled(false) {
                    eprintln!("could not disable browser accelerator keys: {e}");
                }
            }
            Err(e) => eprintln!("WebView2 settings unavailable: {e}"),
        }
    });
    close_on_alt_f4(window);
}

/// With WebView2 focused, Alt+F4 never reaches the host window's default system-key handling,
/// so the window ignores it. Catch it as an accelerator and close the window ourselves; this
/// goes through CloseRequested, so the front end still saves the workspace first.
#[cfg(windows)]
fn close_on_alt_f4(window: &tauri::WebviewWindow) {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;

    const VK_F4: u32 = 0x73;
    let target = window.clone();
    let _ = window.with_webview(move |webview| unsafe {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = Default::default();
            let mut key = 0u32;
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            // A system key down for F4 means Alt is held.
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN && key == VK_F4 {
                args.SetHandled(true)?;
                // Close from another thread so the close never runs inside this WebView2 callback.
                let w = target.clone();
                std::thread::spawn(move || {
                    let _ = w.close();
                });
            }
            Ok(())
        }));
        let mut token = 0i64;
        if let Err(e) = webview.controller().add_AcceleratorKeyPressed(&handler, &mut token) {
            eprintln!("could not register the Alt+F4 handler: {e}");
        }
    });
}

/// Closes the invoking window, used when its last pane closes.
#[tauri::command]
fn close_window(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

/// The main window, from its `tauri.conf.json` entry (which has `create: false` so it is built
/// here), shrunk to fit a small screen (`window_fit`, docs/design/app.md section 3.34). Debug
/// builds give WebView2 its own data folder: the installed app shares the identifier, and
/// WebView2 refuses a second process on one folder with different browser arguments, which is
/// what `pnpm tauri:debug`'s remote debugging port adds.
fn create_main_window(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .cloned()
        .unwrap_or_default();
    let builder = tauri::WebviewWindowBuilder::from_config(app, &config)?;
    let builder = match window_fit::work_area(app) {
        Some(area) => match window_fit::fit((config.width, config.height), area, (640.0, 400.0)) {
            window_fit::Fit::Size(w, h) => builder.inner_size(w, h),
            window_fit::Fit::Maximized => builder.maximized(true),
        },
        None => builder,
    };
    #[cfg(debug_assertions)]
    let builder = match tauri::Manager::path(app).app_local_data_dir() {
        Ok(dir) => builder.data_directory(dir.join("dev")),
        Err(_) => builder,
    };
    builder.build()
}

/// What every main window needs once built, at startup and again when one replaces a window
/// whose WebView died (docs/design/app.md section 3.22).
fn setup_main_window(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    disable_browser_accelerators(window);
    #[cfg(windows)]
    browser::init(window);
    crash_recovery::watch(window);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    app_log::install_panic_hook();
    tls_provider::install();
    #[cfg(target_os = "linux")]
    webkit_env::apply();
    login_path::adopt();
    let builder = tauri::Builder::default();
    // Release builds only: the lock is keyed on the app identifier, which debug builds share,
    // and a dev run has to start beside the installed app. Registered first so a second
    // launch exits before any other plugin starts.
    #[cfg(not(debug_assertions))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
        second_instance::on_second_launch(app, args, cwd)
    }));
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(mac_menu::build)
        .on_menu_event(mac_menu::on_event)
        .on_web_content_process_terminate(crash_recovery::on_content_process_terminated);
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(pty::Ptys::default())
        .manage(settings::SettingsState::default())
        .manage(hooks::Hooks::default())
        .manage(roster::Roster::default())
        .manage(history::index::History::default())
        .manage(workspace::WorkspaceState::default())
        .manage(files::FilesState::default())
        .manage(git_watch::GitWatches::default())
        .manage(git_fetch::GitFetches::default())
        .manage(containers::ContainersState::default())
        .manage(search::SearchState::default())
        .manage(system::SystemState::default())
        .manage(media::Media::default())
        .manage(ports::PortsState::default())
        .manage(pane_registry::PaneRegistry::default())
        .manage(pane_reply::PaneReplies::default())
        .manage(transcript::Transcripts::default())
        .manage(usage::Usage::default())
        .manage(forge::ForgeState::default())
        .manage(browser::BrowserState::default())
        .manage(database::commands::DatabaseState::default())
        .manage(database::commands::Proposals::default())
        .manage(browser_files::FileServerState::default())
        .manage(second_instance::StartupFolder::from_args())
        .setup(|app| {
            app_log::init(app.handle());
            let window = create_main_window(app.handle())?;
            settings::init(app.handle());
            git_fetch::init(app.handle());
            transcript::init(app.handle());
            hooks::init(app.handle());
            page_watchdog::start(app.handle());
            roster::init(app.handle());
            history::index::init(app.handle());
            workspace::init(app.handle());
            database::commands::init(app.handle());
            pty::init_activity(app.handle());
            containers::init(app.handle());
            media::init(app.handle());
            #[cfg(target_os = "macos")]
            toast_mac::install(app.handle());
            setup_main_window(&window);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            agents::agents_detected,
            backdrop_image::backdrop_image_read,
            backdrop_image::backdrop_image_list,
            backdrop_image::backdrop_image_pick,
            browser::browser_attach,
            browser::browser_detach,
            browser::browser_history,
            browser::browser_reload,
            browser::browser_replace,
            browser::browser_response_body,
            browser::browser_focus,
            browser::browser_chords,
            browser_files::browser_serve_file,
            browser_files::browser_unwatch_file,
            browser_tls::browser_probe_tls,
            browser_tls::browser_prefer_tls,
            clipboard::clipboard_read_text,
            clipboard::clipboard_write_files,
            clipboard::clipboard_read_files,
            clipboard::clipboard_clear,
            platform::platform_info,
            pty::pty_attach,
            pty::pty_spawn,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            pty::pty_list,
            profiles::shell_profiles,
            close_window,
            second_instance::startup_folder_take,
            shell_integration::shell_integration_preview,
            shell_integration::shell_integration_install,
            appimage_entry::appimage_entry_status,
            appimage_entry::appimage_entry_install,
            pacman_update::update_target,
            pacman_update::update_install_pacman,
            git_install::git_install_status,
            git_install::git_install,
            links::open_url,
            links::open_folder,
            settings::settings_get,
            settings::settings_set,
            settings::settings_keybindings_edit,
            settings::settings_open_file,
            roster::sessions_get,
            history::index::session_history_list,
            history::index::session_history_watch,
            history::index::session_history_repo_root,
            hook_install::hooks_install_preview,
            hook_install::hooks_install,
            hook_install::skill_install_status,
            hook_install::skill_install,
            workspace::workspace_load,
            workspace::workspace_save,
            workspace::favorites_load,
            workspace::favorites_save,
            workspace::layouts_load,
            workspace::layouts_save,
            workspace::repos_load,
            workspace::repos_save,
            workspace::pins_load,
            workspace::pins_save,
            workspace::scratch_save,
            workspace::scratch_load,
            workspace::scratch_delete,
            workspace::scratch_save_as,
            workspace::scrollback_save_all,
            workspace::connections_load,
            workspace::connections_save,
            workspace::query_save,
            workspace::query_load,
            workspace::query_delete,
            database::commands::db_connect,
            database::commands::db_disconnect,
            database::commands::db_run,
            database::commands::db_cancel,
            database::commands::db_fetch_more,
            database::commands::db_cell,
            database::commands::db_set_password,
            database::commands::db_clear_password,
            database::commands::db_pick_file,
            database::commands::db_schema,
            database::commands::db_export,
            database::commands::db_export_all,
            database::commands::db_use_database,
            database::commands::db_proposal_settle,
            database::commands::db_proposal_attach,
            database::commands::db_proposals_pending,
            database::commands::db_import_scan,
            database::commands::db_propose_string,
            database::commands::db_history,
            database::commands::db_history_clear,
            workspace::scrollback_save,
            page_watchdog::page_pong,
            app_log::frontend_error,
            workspace::scrollback_load,
            toast::toast_show,
            files::repo_root,
            files::fs_list,
            files::fs_read_text,
            files::fs_read_bytes,
            files::fs_write_text,
            files::fs_move,
            files::fs_rename,
            files::fs_watch,
            files::fs_unwatch,
            file_ops::fs_paste,
            file_ops::fs_trash,
            editors::editors,
            editors::open_in_editor,
            editors::can_open_with_default_app,
            editors::open_with_default_app,
            fonts::fonts,
            git::git_status,
            git::git_stage,
            git::git_unstage,
            git::git_discard,
            git::git_diff,
            git::git_log,
            git::git_show,
            git::git_commit,
            git::git_undo_commit,
            git_branches::git_branches,
            git_branches::git_switch,
            git_branches::git_checkout_remote,
            git_branches::git_create_branch,
            git_branches::git_rename_branch,
            git_branches::git_delete_branch,
            git_branches::git_restore_branch,
            git_fetch::git_fetch,
            git_fetch::git_pull,
            git_fetch::git_push,
            git_fetch::git_last_fetch,
            git_fetch::git_fetch_roots,
            git_fetch::git_fetch_visible,
            git_watch::git_watch,
            git_watch::git_unwatch,
            git_worktrees::git_worktrees,
            git_worktrees::git_worktree_detail,
            git_worktrees::git_primary_branch,
            git_worktrees::git_worktree_remove,
            git_branch_size::git_branch_size,
            worktree_new::worktree_plan,
            worktree_new::worktree_create,
            worktree_new::worktree_setup_script,
            worktree_trust::worktree_trust_setup,
            containers::containers_list,
            containers::containers_action,
            containers::containers_engine_start,
            containers::containers_engine_stop,
            containers::containers_logs,
            containers::containers_logs_stop,
            containers::containers_stats,
            containers::containers_watch,
            containers::container_db_env,
            search::search_start,
            search::search_cancel,
            setup::setup_repo_candidates,
            system::system_sample,
            media::media_state,
            media::media_art,
            media::media_control,
            media::media_watch,
            system::system_top_processes,
            ports::ports_list,
            pane_registry::panes_set,
            pane_reply::pane_reply,
            model_servers::model_servers_poll,
            model_servers::model_servers_ollama_models,
            ports::ports_stop,
            transcript::agent_context,
            transcript::agent_context_stop,
            usage::usage_snapshot,
            forge::forge_repo,
            forge::forge_runs,
            forge::forge_jobs,
            forge::forge_log,
            forge::forge_fix_prompt,
            forge::forge_rerun,
            forge::forge_cancel,
            forge::forge_pulls,
            forge::forge_pull_checks,
            forge::forge_overview_repo,
            forge::forge_set_account,
            forge::accounts::forge_auth_status,
            forge::accounts::forge_auth_test,
            forge::accounts::forge_set_token,
            forge::accounts::forge_clear_token,
            forge::accounts::forge_move_tokens_to_keyring,
            forge::accounts::forge_gh_switch,
            forge::accounts::forge_gh_logout,
            forge::accounts::forge_glab_logout,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            crash_recovery::on_run_event(app, &event);
            if let tauri::RunEvent::Exit = event {
                containers::shutdown(app);
            }
        });
}
