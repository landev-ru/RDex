// RDeX Personal — сторона ЗРИТЕЛЯ: подключается к удалённому компьютеру,
// принимает видео, отправляет ввод, файлы и чат.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::json;

use crate::net::{self, AppState, Role, SessionCtx, ViewerPending};
use crate::protocol::{MonitorInfo, PeerMsg};

/// Начать вызов (invoke connect_to).
pub fn start_call(
    state: &AppState,
    target: String,
    password: String,
    video_channel: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>,
) -> Result<(), String> {
    if target.len() != 11 || !target.starts_with("RD-") {
        return Err("ID должен иметь вид RD-XXXXXXXX".into());
    }
    if state.session.lock().is_some() {
        return Err("Сессия уже идёт — сначала завершите её".into());
    }
    if target == state.my_id() {
        return Err("Нельзя подключиться к самому себе".into());
    }

    // Есть ли уже сессия? Нет — создаем pending и шлём CallHello.
    *state.pending_connect.lock() = Some(ViewerPending {
        target: target.clone(),
        password,
        video_channel: Some(video_channel),
    });

    let relay = state.relay.lock().as_ref().map(|r| r.out.clone());
    let Some(relay) = relay else {
        *state.pending_connect.lock() = None;
        return Err("Нет связи с сервером".into());
    };
    let hello = json!({
        "t": "route",
        "to": target,
        "p": PeerMsg::CallHello
    });
    let _ = relay.send(net::OutMsg::Text(hello.to_string()));
    Ok(())
}

/// Отменить исходящий вызов (пока ждём ответа).
pub fn cancel_call(state: &AppState) {
    *state.pending_connect.lock() = None;
    state.end_session("вызов отменён", true);
}

/// Хост принял вызов (открытый CallAccept — сессия уже создана в CryptoSalt).
pub fn handle_call_accept(
    state: &AppState,
    from: &str,
    monitors: Vec<MonitorInfo>,
    active_monitor: u8,
    width: u32,
    height: u32,
) {
    {
        let mut guard = state.session.lock();
        let Some(s) = guard.as_mut() else { return };
        if s.peer_id != from {
            return;
        }
        s.monitors = monitors.clone();
        s.active_monitor = active_monitor;
    }

    let cookie = state.session.lock().as_ref().map(|s| s.cookie);
    if let Some(cookie) = cookie {
        state.start_clipboard(cookie);
        spawn_latency_pinger(state.clone(), cookie);
    }

    *state.pending_connect.lock() = None;
    state.emit(
        net::EV_CALL_RESULT,
        json!({ "ok": true, "peer_id": from, "width": width, "height": height }),
    );
    state.emit(
        net::EV_SESSION,
        json!({ "state": "connected", "role": "viewer", "peer_id": from, "monitors": monitors }),
    );
}

/// Пингер задержки: раз в 2 секунды отправляет Ping и считает RTT.
fn spawn_latency_pinger(state: AppState, cookie: u64) {
    tokio::spawn(async move {
        let mut seq: u64 = 1;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let send_ok = {
                let guard = state.session.lock();
                match guard.as_ref() {
                    Some(s) if s.cookie == cookie => {
                        s.ping_times
                            .lock()
                            .insert(seq, std::time::Instant::now());
                        s.send_json(&state, &PeerMsg::Ping { ts: seq });
                        true
                    }
                    _ => false,
                }
            };
            if !send_ok || state.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            seq += 1;
        }
    });
}

/// Обработка шифрованных сообщений в роли зрителя.
pub fn handle_viewer_msg(state: &AppState, ctx: &SessionCtx, msg: PeerMsg) {
    match msg {
        PeerMsg::VideoConfig { width, height, avcc, codec } => {
            state.emit(
                net::EV_VIDEO_CONFIG,
                json!({
                    "width": width,
                    "height": height,
                    "avcc": avcc,
                    "codec": codec,
                    "cookie": ctx.cookie
                }),
            );
        }
        PeerMsg::Pong { ts } => {
            // RTT: сравниваем время отправки пинга с текущим.
            let rtt_ms = {
                let sent_at = state
                    .session
                    .lock()
                    .as_ref()
                    .filter(|s| s.cookie == ctx.cookie)
                    .and_then(|s| s.ping_times.lock().remove(&ts));
                sent_at.map(|t| t.elapsed().as_millis() as u64)
            };
            if let Some(ms) = rtt_ms {
                state.emit(net::EV_LATENCY, json!({ "ms": ms }));
            }
        }
        PeerMsg::Chat { text } => {
            state.emit(net::EV_CHAT, json!({ "text": text, "outgoing": false }));
        }
        PeerMsg::Clipboard { text } => {
            let tx = {
                let guard = state.session.lock();
                guard
                    .as_ref()
                    .filter(|s| s.cookie == ctx.cookie)
                    .and_then(|s| s.clip_tx.clone())
            };
            if let Some(tx) = tx {
                let _ = tx.send(crate::clipboard::ClipCmd::SetText(text));
            }
        }
        PeerMsg::FileOffer { transfer_id, name, size } => {
            net::handle_file_offer(state, ctx, transfer_id, name, size);
        }
        PeerMsg::FileAccept { transfer_id } => {
            net::confirm_send(state, transfer_id);
        }
        PeerMsg::FileReject { transfer_id } => {
            {
                let mut guard = state.session.lock();
                if let Some(s) = guard.as_mut() {
                    if s.cookie == ctx.cookie {
                        s.sends.remove(&transfer_id);
                    }
                }
            }
            state.emit_error(format!("Передача файла отклонена получателем (#{transfer_id})"));
        }
        PeerMsg::FileDone { transfer_id } => {
            net::finish_incoming_file(state, ctx, transfer_id);
        }
        PeerMsg::FileAborted { transfer_id, reason } => {
            net::handle_file_aborted(state, ctx, transfer_id, reason);
        }
        PeerMsg::FsListResult { path, entries, error } => {
            state.emit(
                net::EV_FS,
                json!({
                    "path": path,
                    "entries": entries.iter().map(|e| json!({
                        "name": e.name, "is_dir": e.is_dir, "size": e.size
                    })).collect::<Vec<_>>(),
                    "error": error,
                }),
            );
        }
        PeerMsg::Ping { ts } => {
            // Зритель отвечает на пинг хоста (если хост пингует).
            let guard = state.session.lock();
            if let Some(s) = &*guard {
                if s.cookie == ctx.cookie {
                    s.send_json(state, &PeerMsg::Pong { ts });
                }
            }
        }
        PeerMsg::SessionEnd { reason } => {
            state.end_session(&format!("Удалённая сторона: {reason}"), false);
        }
        PeerMsg::Quality { .. } | PeerMsg::RequestKeyframe => {
            // Зритель только отправляет их.
        }
        PeerMsg::Mouse { .. } | PeerMsg::Key { .. } | PeerMsg::Unicode { .. } => {
            // Зритель только отправляет ввод.
        }
        PeerMsg::CallHello | PeerMsg::CryptoSalt { .. } | PeerMsg::CallRequest { .. }
        | PeerMsg::CallReject { .. } | PeerMsg::CallAccept { .. } => {
            // Управляющие сообщения вызова ходят только открытым текстом.
        }
    }
}

/// Отправить ввод (вызывается из commands.rs).
pub fn send_mouse(
    state: &AppState,
    action: String,
    x: f64,
    y: f64,
    button: String,
    delta: f64,
    monitor: u8,
) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        if s.role == Role::Viewer {
            s.send_json(
                state,
                &PeerMsg::Mouse { action, x, y, button, delta, monitor },
            );
        }
    }
}

pub fn send_key(state: &AppState, code: String, down: bool) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        if s.role == Role::Viewer {
            s.send_json(state, &PeerMsg::Key { code, down });
        }
    }
}

pub fn send_unicode(state: &AppState, ch: String, down: bool) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        if s.role == Role::Viewer {
            s.send_json(state, &PeerMsg::Unicode { ch, down });
        }
    }
}

pub fn send_quality(state: &AppState, monitor: u8, fps: u32, bitrate_bps: u32, scale_pct: u32) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        if s.role == Role::Viewer {
            s.send_json(
                state,
                &PeerMsg::Quality { monitor, fps, bitrate_bps, scale_pct },
            );
        }
    }
}

pub fn request_keyframe(state: &AppState) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        if s.role == Role::Viewer {
            s.send_json(state, &PeerMsg::RequestKeyframe);
        }
    }
}

pub fn send_chat(state: &AppState, text: String) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        s.send_json(state, &PeerMsg::Chat { text: text.clone() });
        state.emit(net::EV_CHAT, json!({ "text": text, "outgoing": true }));
    }
}

pub fn send_fs_list(state: &AppState, path: String) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        s.send_json(state, &PeerMsg::FsList { path });
    }
}

/// Скачать файл с удалённой машины (хост отправит его как FileOffer).
pub fn send_fs_download(state: &AppState, path: String) {
    let guard = state.session.lock();
    if let Some(s) = &*guard {
        s.send_json(state, &PeerMsg::FsDownload { path });
    }
}
