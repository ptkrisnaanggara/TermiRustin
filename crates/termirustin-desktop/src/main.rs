//! TermiRustin desktop: the same SSH workspace as the CLI, in a window.
//! The Rust side reuses `termirustin-core`; the window (in `ui/`) is plain
//! HTML and JavaScript with xterm.js for terminals.

// No console window next to the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod providers;
mod term;
mod tools;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(term::AppState::default())
        .setup(|app| {
            term::start_agent_link(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            about::about,
            about::open_link,
            term::answer_prompt,
            term::open_terminal,
            term::term_write,
            term::term_insert,
            term::term_resize,
            term::term_zmodem,
            term::term_close,
            term::term_record,
            term::agent_open_failed,
            tools::list_connections,
            tools::save_connection,
            tools::delete_connection,
            tools::set_flag,
            tools::set_quota,
            tools::import_ssh_config,
            tools::install_key,
            tools::keys_list,
            tools::key_generate,
            tools::key_public,
            tools::server_specs,
            tools::connected,
            tools::disconnect,
            tools::monitor_sample,
            tools::quota_status,
            tools::remote_list,
            tools::local_list,
            tools::download,
            tools::upload,
            tools::remote_read_text,
            tools::remote_write_text,
            tools::remote_mkdir,
            tools::remote_delete,
            tools::docker_overview,
            tools::docker_container,
            tools::docker_compose,
            tools::docker_logs,
            tools::security_audit,
            tools::net_check,
            tools::net_history,
            tools::history_list,
            tools::snippets_list,
            tools::snippet_save,
            tools::snippet_delete,
            tools::snippet_placeholders,
            tools::snippet_render,
            tools::ai_suggest,
            tools::ai_explain,
            tools::recordings,
            tools::vault_init,
            tools::recording_load,
            tools::recordings_search,
            tools::sync_export,
            tools::sync_import,
            tools::agents_overview,
            tools::agent_set,
            providers::providers_overview,
            providers::provider_use,
            providers::provider_logout,
            providers::provider_login_start,
            providers::provider_login_input,
            providers::provider_login_cancel,
            tools::skills_overview,
            tools::skill_install,
            tools::skill_remove,
            tools::skill_license,
        ])
        .run(tauri::generate_context!())
        .expect("error while running TermiRustin");
}
