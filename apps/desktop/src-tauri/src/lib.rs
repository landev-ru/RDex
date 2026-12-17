// RDeX Personal — сборка приложения (окно, трей, плагины, состояние).

mod capture;
mod clipboard;
mod commands;
mod config;
mod crypto;
mod encoder;
mod files;
mod host;
mod input;
mod monitors;
mod net;
mod protocol;
mod viewer;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{
    menu::{Menu, MenuItem},
    tray::{TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};
use tauri_plugin_autostart::MacosLauncher;

use net::AppStateInner;

/// Запуск в скрытом режиме (аргумент --hidden при автозапуске).
fn start_hidden() -> bool {
    std::env::args().any(|a| a == "--hidden" || a == "-hidden")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Второй запуск: показать окно.
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
        }))
        .setup(|app| {
            // Каталог данных приложения.
            let app_dir = app
                .path()
                .app_data_dir()
                .expect("не удалось определить каталог данных приложения");
            std::fs::create_dir_all(&app_dir).ok();

            let mut cfg = config::Config::load(&app_dir);
            cfg.start_hidden = start_hidden();
            let state: net::AppState = Arc::new(AppStateInner {
                app: app.handle().clone(),
                app_dir: app_dir.clone(),
                config: Mutex::new(cfg),
                relay: Mutex::new(None),
                session: Mutex::new(None),
                pending_call: Mutex::new(None),
                pending_connect: Mutex::new(None),
                relay_generation: std::sync::atomic::AtomicU64::new(0),
                cookie_seq: std::sync::atomic::AtomicU64::new(0),
                shutting_down: AtomicBool::new(false),
            });
            app.manage(state.clone());

            // Подключение к релею в фоновом режиме.
            net::spawn_relay_task(state.clone());

            // Трей.
            build_tray(app.handle().clone(), state.clone())?;

            // Закрытие окна -> скрытие в трей (работаем в фоне).
            if let Some(win) = app.get_webview_window("main") {
                let st = state.clone();
                win.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        if let Some(win) = st.app.get_webview_window("main") {
                            let _ = win.hide();
                        }
                        st.emit(
                            net::EV_RELAY,
                            serde_json::json!({ "status": "hidden", "message": "Приложение свёрнуто в трей" }),
                        );
                    }
                });
            }

            // Скрытый запуск (автозапуск).
            if start_hidden() {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.hide();
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::save_config,
            commands::regenerate_id,
            commands::reconnect_relay,
            commands::connect_to,
            commands::cancel_call,
            commands::accept_call,
            commands::reject_call,
            commands::end_session,
            commands::send_mouse,
            commands::send_key,
            commands::send_unicode,
            commands::set_quality,
            commands::request_keyframe,
            commands::send_chat,
            commands::fs_list_remote,
            commands::fs_download_remote,
            commands::autostart_status,
            commands::autostart_set,
            commands::pick_and_send_file,
            commands::answer_file,
            commands::cancel_file,
            commands::receive_dir,
            commands::app_info,
            commands::b64encode,
        ])
        .run(tauri::generate_context!())
        .expect("ошибка запуска приложения");
}

/// Иконка приложения из встроенного PNG (для трея).
fn tray_icon_image() -> Option<tauri::image::Image<'static>> {
    let png = include_bytes!("../icons/32x32.png");
    tauri::image::Image::from_bytes(png).ok().map(|i| i.into_owned())
}

fn build_tray(app: AppHandle, state: net::AppState) -> Result<(), Box<dyn std::error::Error>> {
    let open = MenuItem::with_id(&app, "open", "Открыть", true, None::<&str>)?;
    let end_session = MenuItem::with_id(&app, "end", "Завершить сессию", true, None::<&str>)?;
    let autostart_toggle = MenuItem::with_id(&app, "autostart", "Автозапуск", true, None::<&str>)?;
    let quit = MenuItem::with_id(&app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(&app, &[&open, &end_session, &autostart_toggle, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("RDeX Personal")
        .on_menu_event(move |tray_app, event| {
            match event.id().as_ref() {
                "open" => {
                    if let Some(win) = tray_app.get_webview_window("main") {
                        let _ = win.show();
                        let _ = win.set_focus();
                    }
                }
                "end" => {
                    state.end_session("завершено из трея", true);
                }
                "autostart" => {
                    use tauri_plugin_autostart::ManagerExt;
                    match tray_app.autolaunch().is_enabled() {
                        Ok(true) => {
                            let _ = tray_app.autolaunch().disable();
                        }
                        _ => {
                            let _ = tray_app.autolaunch().enable();
                        }
                    }
                }
                "quit" => {
                    state.shutting_down.store(true, Ordering::SeqCst);
                    state.end_session("выход из приложения", true);
                    tray_app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { .. } = event {
                if let Some(win) = tray.app_handle().get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
        });

    if let Some(image) = tray_icon_image() {
        builder = builder.icon(image);
    }
    builder.build(&app)?;
    Ok(())
}
