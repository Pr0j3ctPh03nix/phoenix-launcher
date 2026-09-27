#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Tauri desktop app. The window/UI is HTML/CSS/JS under ../frontend; the engine
//! (config/downloader/github/manifest/install/state/steaminf/verify/engine, plus
//! keep/trust/selfupdate/mirror/launch/autofind/fslock) is UI-agnostic pure Rust. This binary is
//! only wiring: the command layer (cmd/*) and the webview wire contract (views.rs).
//!
//! i18n note: user-facing labels are derived in the frontend (it owns the language); the shell
//! ships raw data + minimal hints (`primary_action`, `can_play`, …). Manifest labels pass through
//! as plain strings or `{lang: text}` objects for the frontend to resolve.

mod autofind;
mod cmd;
mod config;
mod downloader;
mod engine;
mod fslock;
mod github;
mod install;
mod instance;
mod keep;
mod launch;
mod manifest;
// The `.minisig` format, split out of trust.rs because `build.rs` includes this same file —
// see its own module doc.
mod minisig;
mod mirror;
mod relocate;
mod selfupdate;
// The download-source model: the ranking, the walk, and the wire a long download rides.
mod source;
mod state;
mod steaminf;
// Test-only shared HTTP/1.1 test server for github.rs/mirror.rs redirect-chain unit tests — see
// its own doc comment for why a real TCP round trip is what those tests need.
#[cfg(test)]
mod test_http;
mod transport;
mod trust;
mod verify;
mod views;

use std::sync::Arc;
use tauri::{Emitter, Manager};
use tauri_plugin_window_state::StateFlags;

fn run_gui() {
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    if !instance::acquire(&context.config().identifier) {
        return;
    }
    // Collect the previous binary if a self-update just restarted us. Detached and best-effort:
    // the outgoing process may still hold its image, so this retries in the background.
    selfupdate::cleanup_old();
    tauri::Builder::default()
        // remember where the window was: position + maximized (the plugin itself validates the
        // saved spot against the connected monitors and lets the OS decide if it's gone).
        // Never SIZE (every run starts at the config size unless maximized) and never VISIBLE
        // (hidden-until-first-paint is managed by the frontend).
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
        .manage(Arc::new(cmd::AppState::default()))
        // The source model comes up HERE, not from the frontend: a webview that fails to load must
        // not be what decides whether sources get resolved. The sink is installed first, so the
        // very first thing `start` does — adopting the last ranking — is already observable.
        .setup(|app| {
            if let Some(w) = app.get_webview_window("main") {
                if let Ok(h) = w.hwnd() {
                    instance::tag_window(&app.config().identifier, h.0 as isize);
                }
            }
            let handle = app.handle().clone();
            source::on_change(move || {
                let _ = handle.emit("sources-changed", cmd::sources::view());
            });
            source::start();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cmd::settings::get_settings,
            cmd::settings::save_settings,
            cmd::settings::set_game_dir,
            cmd::settings::set_language,
            cmd::settings::set_animations,
            cmd::settings::set_selection,
            cmd::settings::game_dir_status,
            cmd::sources::download_sources,
            cmd::update::check,
            cmd::update::local_check,
            cmd::update::replan,
            cmd::update::apply,
            cmd::update::uninstall,
            cmd::game::game_target,
            cmd::game::game_plan,
            cmd::game::game_install,
            cmd::game::game_repair,
            cmd::game::game_verify,
            cmd::game::your_files,
            cmd::game::game_delete_extras,
            cmd::game::phoenix_keep,
            cmd::game::game_cancel,
            cmd::relocate::move_source,
            cmd::relocate::move_target,
            cmd::relocate::move_plan,
            cmd::relocate::game_move,
            cmd::notes::release_notes,
            cmd::notes::launcher_notes,
            cmd::selfupdate::launcher_check,
            cmd::selfupdate::launcher_update,
            cmd::selfupdate::launcher_info,
            cmd::launch::play,
            cmd::launch::game_running,
            cmd::launch::read_autoexec,
            cmd::launch::save_autoexec,
            cmd::autofind::autofind_start,
            cmd::autofind::autofind_cancel,
            cmd::misc::open_url,
            cmd::misc::browse_folder
        ])
        .run(context)
        .expect("error while running the updater");
}

fn main() {
    run_gui();
}
