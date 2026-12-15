//! The desktop window: receives the calls of the interface and hands them to `baguette-app`,
//! which the terminal version uses too.

use baguette_app::AppState;
#[cfg(target_os = "macos")]
use baguette_core::claude::locate;
use baguette_core::secrets::KeyringStore;
use std::sync::Arc;
use tauri::ipc::{Invoke, InvokeBody, InvokeError};
use tauri::{AppHandle, Emitter, Manager, Wry};

/// Every command goes through the same list (`baguette_app::call`).
fn on_invoke(invoke: Invoke<Wry>) -> bool {
    let Invoke { message, resolver, .. } = invoke;
    let command = message.command().to_string();
    if !baguette_app::COMMANDS.contains(&command.as_str()) {
        return false;
    }
    let args = match message.payload() {
        InvokeBody::Json(v) => v.clone(),
        InvokeBody::Raw(_) => serde_json::Value::Null,
    };
    let app: AppHandle = message.webview_ref().app_handle().clone();
    resolver.respond_async(async move {
        let state = app.state::<AppState>();
        let r = baguette_app::call(&state, &command, args).await;
        if let Err(e) = &r {
            if e.code == "database" || e.code == "io" {
                state.store_note(&format!("{} {command}: {}", baguette_app::VERSION, e.message));
            }
        }
        r.map_err(InvokeError::from)
    });
    true
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    locate::adopt_login_shell_path();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let handle = app.handle().clone();
            let emit: baguette_app::Emit = Arc::new(move |event, payload| {
                let _ = handle.emit(event, payload);
            });
            let reveal: baguette_app::Reveal = Arc::new(|path| tauri_plugin_opener::reveal_item_in_dir(path).map_err(std::io::Error::other));
            app.manage(AppState::open(&dir, Arc::new(KeyringStore::default()), emit, reveal)?);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { handle.state::<AppState>().warm_up().await });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    baguette_app::waiting_tick(&handle.state::<AppState>()).await;
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                }
            });
            Ok(())
        })
        .invoke_handler(on_invoke)
        .run(tauri::generate_context!())
        .expect("error while running the application");
}
