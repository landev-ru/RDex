// RDeX Personal — Tauri-команды (API для UI).

use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::State;
use tauri_plugin_dialog::DialogExt;

use crate::net;

/// Получить полное состояние приложения.
#[tauri::command]
pub fn get_state(st: State<net::AppState>) -> serde_json::Value {
    let cfg = st.config.lock();
    let session = st.session.lock();
    let relay_live = st.relay.lock().is_some();
    json!({
        "config": cfg.clone(),
        "session": session.as_ref().map(|s| json!({
            "peer_id": s.peer_id,
            "role": if s.role == net::Role::Host { "host" } else { "viewer" },
            "monitors": s.monitors,
            "active_monitor": s.active_monitor,
            "quality": s.quality,
        })),
        "relay_connected": relay_live,
    })
}

/// Сохранить настройки.
#[tauri::command]
pub fn save_config(st: State<net::AppState>, patch: ConfigPatch) -> Result<(), String> {
    let mut reconnect_needed = false;
    {
        let mut cfg = st.config.lock();
        if let Some(url) = patch.server_url {
            cfg.server_url = url.trim().to_string();
            reconnect_needed = true;
        }
        if let Some(token) = patch.server_token {
            if cfg.server_token != token {
                cfg.server_token = token;
                reconnect_needed = true;
            }
        }
        if let Some(mode) = patch.access_mode {
            if mode != "password" && mode != "confirm" {
                return Err("Режим доступа: password или confirm".into());
            }
            cfg.access_mode = mode;
        }
        if let Some(p) = patch.fixed_password {
            cfg.fixed_password = p;
        }
        if let Some(a) = patch.auto_accept {
            cfg.auto_accept = a;
        }
        if let Some(a) = patch.auto_accept_files {
            cfg.auto_accept_files = a;
        }
        if let Some(a) = patch.clipboard_sync {
            cfg.clipboard_sync = a;
        }
        if let Some(q) = patch.quality {
            if !(10..=60).contains(&q.fps) {
                return Err("Частота кадров: 10..60".into());
            }
            if q.bitrate_bps < 100_000 || q.bitrate_bps > 50_000_000 {
                return Err("Битрейт: 100 Кбит/с .. 50 Мбит/с".into());
            }
            if ![50, 75, 100].contains(&q.scale_pct) {
                return Err("Масштаб: 50, 75 или 100".into());
            }
            cfg.quality = q;
        }
        if let Some(id) = patch.device_id {
            if id.len() == 11 && id.starts_with("RD-") {
                cfg.device_id = id;
            } else {
                return Err("ID должен иметь вид RD-XXXXXXXX".into());
            }
        }
        cfg.save(&st.app_dir)?;
    }
    if reconnect_needed {
        net::spawn_relay_task(st.inner().clone());
    }
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ConfigPatch {
    server_url: Option<String>,
    server_token: Option<String>,
    access_mode: Option<String>,
    fixed_password: Option<String>,
    auto_accept: Option<bool>,
    auto_accept_files: Option<bool>,
    clipboard_sync: Option<bool>,
    quality: Option<crate::config::QualityConfig>,
    device_id: Option<String>,
}

/// Сгенерировать новый ID устройства.
#[tauri::command]
pub fn regenerate_id(st: State<net::AppState>) -> Result<String, String> {
    if st.session.lock().is_some() {
        return Err("Нельзя менять ID во время сессии".into());
    }
    let new_id = crate::config::generate_device_id();
    {
        let mut cfg = st.config.lock();
        cfg.device_id = new_id.clone();
        cfg.save(&st.app_dir)?;
    }
    // Перезаходим на релей с новым ID.
    net::spawn_relay_task(st.inner().clone());
    Ok(new_id)
}

/// Принудительное переподключение к релею.
#[tauri::command]
pub fn reconnect_relay(st: State<net::AppState>) {
    net::spawn_relay_task(st.inner().clone());
}

/// Подключиться к удалённому компьютеру (зритель).
#[tauri::command]
pub fn connect_to(
    st: State<net::AppState>,
    id: String,
    password: String,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    crate::viewer::start_call(st.inner(), id, password, on_frame)
}

/// Отменить исходящий вызов.
#[tauri::command]
pub fn cancel_call(st: State<net::AppState>) {
    crate::viewer::cancel_call(st.inner());
}

/// Хост: разрешить входящий вызов.
#[tauri::command]
pub fn accept_call(st: State<net::AppState>) {
    crate::host::accept_pending_call(st.inner());
}

/// Хост: отклонить входящий вызов.
#[tauri::command]
pub fn reject_call(st: State<net::AppState>) {
    crate::host::reject_pending_call(st.inner());
}

/// Завершить текущую сессию.
#[tauri::command]
pub fn end_session(st: State<net::AppState>) {
    st.end_session("пользователь завершил сессию", true);
}

/// Отправить событие мыши.
#[tauri::command]
pub fn send_mouse(
    st: State<net::AppState>,
    action: String,
    x: f64,
    y: f64,
    button: String,
    delta: f64,
    monitor: u8,
) {
    crate::viewer::send_mouse(st.inner(), action, x, y, button, delta, monitor);
}

/// Отправить нажатие/отпускание клавиши.
#[tauri::command]
pub fn send_key(st: State<net::AppState>, code: String, down: bool) {
    crate::viewer::send_key(st.inner(), code, down);
}

/// Отправить юникод-символ (произвольная раскладка).
#[tauri::command]
pub fn send_unicode(st: State<net::AppState>, ch: String, down: bool) {
    crate::viewer::send_unicode(st.inner(), ch, down);
}

/// Изменить качество потока (зритель).
#[tauri::command]
pub fn set_quality(
    st: State<net::AppState>,
    monitor: u8,
    fps: u32,
    bitrate_bps: u32,
    scale_pct: u32,
) {
    crate::viewer::send_quality(st.inner(), monitor, fps, bitrate_bps, scale_pct);
}

/// Запросить ключевой кадр (при артефактах).
#[tauri::command]
pub fn request_keyframe(st: State<net::AppState>) {
    crate::viewer::request_keyframe(st.inner());
}

/// Отправить сообщение чата.
#[tauri::command]
pub fn send_chat(st: State<net::AppState>, text: String) {
    crate::viewer::send_chat(st.inner(), text);
}

/// Запросить содержимое каталога удалённой машины.
#[tauri::command]
pub fn fs_list_remote(st: State<net::AppState>, path: String) {
    crate::viewer::send_fs_list(st.inner(), path);
}

/// Скачать файл с удалённой машины.
#[tauri::command]
pub fn fs_download_remote(st: State<net::AppState>, path: String) {
    crate::viewer::send_fs_download(st.inner(), path);
}

/// Включён ли автозапуск.
#[tauri::command]
pub fn autostart_status(app: tauri::AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// Включить/выключить автозапуск.
#[tauri::command]
pub fn autostart_set(app: tauri::AppHandle, enable: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    if enable {
        app.autolaunch()
            .enable()
            .map_err(|e| format!("не удалось включить автозапуск: {e}"))
    } else {
        app.autolaunch()
            .disable()
            .map_err(|e| format!("не удалось выключить автозапуск: {e}"))
    }
}

/// Выбрать локальный файл и предложить его удалённой стороне.
/// async-команда: не блокирует главный поток, пока открыт диалог.
#[tauri::command]
pub async fn pick_and_send_file(st: State<'_, net::AppState>) -> Result<Option<u32>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
    let app = st.app.clone();
    let app_in_dialog = app.clone();
    app.run_on_main_thread(move || {
        app_in_dialog
            .dialog()
            .file()
            .add_filter("Все файлы", &["*"])
            .pick_file(move |file_path| {
                let p = file_path
                    .into_path()
                    .ok()
                    .map(|pb| pb.to_string_lossy().to_string());
                let _ = tx.send(p);
            });
    })
    .map_err(|e| e.to_string())?;
    let path = rx
        .await
        .map_err(|_| "диалог закрыт".to_string())?;
    let Some(path) = path else {
        return Ok(None);
    };
    net::start_file_send(st.inner(), path).map(Some)
}

/// Ответ на входящее предложение файла.
#[tauri::command]
pub fn answer_file(st: State<net::AppState>, transfer_id: u32, accept: bool) {
    net::answer_file_offer(st.inner(), transfer_id, accept);
}

/// Отменить отправку файла.
#[tauri::command]
pub fn cancel_file(st: State<net::AppState>, transfer_id: u32) {
    net::cancel_send(st.inner(), transfer_id);
}

/// Каталог по умолчанию для принятых файлов.
#[tauri::command]
pub fn receive_dir() -> String {
    crate::files::default_receive_dir().to_string_lossy().to_string()
}

/// Путь к изображению иконки (для траницы/отладки).
#[tauri::command]
pub fn app_info(st: State<net::AppState>) -> serde_json::Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "app_dir": st.app_dir.to_string_lossy(),
        "os": std::env::consts::OS,
    })
}

/// base64-кодирование строки (утилита для UI).
#[tauri::command]
pub fn b64encode(text: String) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}
