// RDeX Personal — ядро: состояние приложения, подключение к релею,
// шифрованные сессии, маршрутизация сообщений между пирами.
//
// Слои:
//   [UI] <--invoke/events--> [commands.rs] -> [net.rs (релей + сессии)] -> [host.rs/viewer.rs]
//
// Всё между пирами шифруется AES-256-GCM; релей видит только адресата.
// Открытый JSON ходит только на этапе установки вызова (CallHello →
// CallSalt → CallRequest → CallAccept/Reject), дальше — только шифротекст.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use crate::clipboard::{spawn_clipboard_worker, ClipCmd};
use crate::config::Config;
use crate::crypto::{derive_key, proof, proof_matches, SessionCrypto};
use crate::files::FileReceiver;
use crate::host;
use crate::input::InputCmd;
use crate::protocol::{pack_file_chunk, unpack_file_chunk, PeerMsg};
use crate::viewer;

/// События для UI.
pub const EV_RELAY: &str = "relay_status";
pub const EV_INCOMING: &str = "incoming_call";
pub const EV_CALL_RESULT: &str = "call_result";
pub const EV_SESSION: &str = "session_state";
pub const EV_CHAT: &str = "chat_msg";
pub const EV_FILE_OFFER: &str = "file_offer";
pub const EV_FILE_PROGRESS: &str = "file_progress";
pub const EV_FS: &str = "fs_result";
pub const EV_ERROR: &str = "error";
pub const EV_LATENCY: &str = "latency";
pub const EV_VIDEO_CONFIG: &str = "video_config";

/// Исходящее сообщение в релей.
#[derive(Debug)]
pub enum OutMsg {
    Text(String),
    /// Готовый бинарный кадр: [11 байт ID получателя][полезная нагрузка].
    Bin(Vec<u8>),
}

/// Подключение к релею (общее для роли хоста и зрителя).
#[derive(Clone)]
pub struct RelayConn {
    pub out: mpsc::UnboundedSender<OutMsg>,
    pub generation: u64,
}

/// Роль активной сессии.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role {
    Host,
    Viewer,
}

/// Лёгкий контекст сессии для обработчиков (без мутаций).
#[derive(Clone)]
pub struct SessionCtx {
    pub peer_id: String,
    pub role: Role,
    pub cookie: u64,
    pub crypto: Arc<SessionCrypto>,
}

/// Активная сессия управления.
pub struct Session {
    pub peer_id: String,
    pub role: Role,
    pub cookie: u64,
    pub crypto: Arc<SessionCrypto>,
    pub stop: Arc<AtomicBool>,
    /// Качество (на стороне хоста — параметры потока захвата).
    pub quality: crate::config::QualityConfig,
    /// Поток ввода (enigo) — хост.
    pub input_tx: Option<mpsc::Sender<InputCmd>>,
    /// Буфер обмена — обе стороны.
    pub clip_tx: Option<mpsc::Sender<ClipCmd>>,
    /// Канал видео в UI — зритель.
    pub video_channel: Option<tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>>,
    /// Приёмники файлов.
    pub receivers: HashMap<u32, FileReceiver>,
    /// Отправляемые файлы: transfer_id -> путь.
    pub sends: HashMap<u32, String>,
    /// Предложенные нам файлы, ожидающие решения: transfer_id -> (имя, размер).
    pub offers: HashMap<u32, (String, u64)>,
    pub next_transfer_id: u32,
    /// Мониторы хоста.
    pub monitors: Vec<crate::protocol::MonitorInfo>,
    /// Захватываемый монитор (хост).
    pub active_monitor: u8,
    /// Запрос ключевого кадра (хост).
    pub keyframe_req: Arc<AtomicBool>,
    /// Эпоха цикла захвата: при смене качества/монитора счётчик растёт,
    /// старый цикл видит чужую эпоху и останавливается сразу, а не через кадр.
    /// Это исключает наложение двух захватчиков (на Windows второй DXGI-дубликатор
    /// для того же монитора открыть нельзя, пока жив первый).
    pub capture_epoch: Arc<AtomicU64>,
    /// Время отправки пингов для измерения RTT (зритель).
    pub ping_times: Arc<Mutex<HashMap<u64, Instant>>>,
}

impl Session {
    /// Отправить шифрованный JSON-контрол удалённой стороне.
    pub fn send_json(&self, state: &AppState, msg: &PeerMsg) {
        let data = serde_json::to_vec(msg).expect("PeerMsg сериализуется");
        let mut payload = Vec::with_capacity(1 + data.len());
        payload.push(0u8);
        payload.extend_from_slice(&data);
        self.send_bin(state, &payload);
    }

    /// Отправить шифрованный бинарный кадр (payload с kind-байтом).
    pub fn send_bin(&self, state: &AppState, payload: &[u8]) {
        let enc = self.crypto.encrypt(payload);
        let mut frame = Vec::with_capacity(11 + enc.len());
        frame.extend_from_slice(self.peer_id.as_bytes());
        frame.extend_from_slice(&enc);
        if let Some(relay) = &*state.relay.lock() {
            let _ = relay.out.send(OutMsg::Bin(frame));
        }
    }

    pub fn ctx(&self) -> SessionCtx {
        SessionCtx {
            peer_id: self.peer_id.clone(),
            role: self.role,
            cookie: self.cookie,
            crypto: self.crypto.clone(),
        }
    }
}

/// Входящий вызов (на стороне хоста, до установления сессии).
pub struct PendingCall {
    pub viewer_id: String,
    pub salt: String,
    pub pin: String,
    /// None — пользователь ещё не решил; Some(true) — разрешил.
    pub approved: Option<bool>,
    pub proof: Option<String>,
}

/// Исходящий вызов (на стороне зрителя).
pub struct ViewerPending {
    pub target: String,
    pub password: String,
    /// Канал видео в UI (передаётся из invoke connect_to).
    pub video_channel: Option<tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>>,
}

/// Общее состояние приложения (управляется как Arc в tauri).
pub struct AppStateInner {
    pub app: AppHandle,
    pub app_dir: PathBuf,
    pub config: Mutex<Config>,
    pub relay: Mutex<Option<RelayConn>>,
    pub session: Mutex<Option<Session>>,
    pub pending_call: Mutex<Option<PendingCall>>,
    /// Ожидание ответа при исходящем вызове (зритель).
    pub pending_connect: Mutex<Option<ViewerPending>>,
    pub relay_generation: AtomicU64,
    pub cookie_seq: AtomicU64,
    /// Флаг завершения работы приложения.
    pub shutting_down: AtomicBool,
}

pub type AppState = Arc<AppStateInner>;

impl AppStateInner {
    pub fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }

    pub fn emit_error(&self, message: impl Into<String>) {
        self.emit(EV_ERROR, json!({ "message": message.into() }));
    }

    pub fn my_id(&self) -> String {
        self.config.lock().device_id.clone()
    }

    /// Контекст активной сессии (если есть).
    pub fn session_ctx(&self) -> Option<SessionCtx> {
        self.session.lock().as_ref().map(|s| s.ctx())
    }

    /// Завершить текущую сессию (обе роли).
    pub fn end_session(&self, reason: &str, notify_peer: bool) {
        let ended = {
            let mut guard = self.session.lock();
            match guard.take() {
                Some(s) => {
                    s.stop.store(true, Ordering::SeqCst);
                    if let Some(clip) = &s.clip_tx {
                        let _ = clip.send(ClipCmd::Stop);
                    }
                    if notify_peer {
                        s.send_json(self, &PeerMsg::SessionEnd { reason: reason.to_string() });
                    }
                    true
                }
                None => false,
            }
        };
        *self.pending_call.lock() = None;
        *self.pending_connect.lock() = None;
        if ended {
            self.emit(EV_SESSION, json!({ "state": "ended", "reason": reason }));
        }
    }

    /// Начать синхронизацию буфера обмена для сессии.
    pub fn start_clipboard(self: &AppState, cookie: u64) {
        let st = self.clone();
        let tx = spawn_clipboard_worker(move |text| {
            // Локальное изменение буфера — отправить удалённой стороне,
            // если сессия с этим cookie ещё активна.
            let guard = st.session.lock();
            if let Some(s) = &*guard {
                if s.cookie == cookie {
                    s.send_json(&st, &PeerMsg::Clipboard { text: text.clone() });
                }
            }
        });
        let mut guard = self.session.lock();
        if let Some(s) = &mut *guard {
            if s.cookie == cookie {
                s.clip_tx = Some(tx);
            }
        }
    }
}

// ---------------- Подключение к релею ----------------

/// Запустить (или перезапустить) фоновое подключение к релею.
pub fn spawn_relay_task(state: AppState) {
    let generation = state.relay_generation.fetch_add(1, Ordering::SeqCst) + 1;
    tokio::spawn(async move {
        relay_loop(state, generation).await;
    });
}

async fn relay_loop(state: AppState, generation: u64) {
    let mut last_error: Option<String> = None;
    loop {
        if state.relay_generation.load(Ordering::SeqCst) != generation
            || state.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        let (url, token, id) = {
            let cfg = state.config.lock();
            (
                cfg.server_url.clone(),
                cfg.server_token.clone(),
                cfg.device_id.clone(),
            )
        };
        if url.is_empty() {
            state.emit(
                EV_RELAY,
                json!({ "status": "offline", "message": "Не задан адрес сервера (укажите его в настройках)" }),
            );
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            continue;
        }

        state.emit(
            EV_RELAY,
            json!({ "status": "connecting", "message": format!("Подключение к {url}…") }),
        );

        match connect_once(&state, &url, &token, &id).await {
            Ok(()) => {}
            Err(e) => {
                state.emit(EV_RELAY, json!({ "status": "offline", "message": e.clone() }));
                last_error = Some(e);
            }
        }

        if state.relay_generation.load(Ordering::SeqCst) != generation
            || state.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }

        // Транспорт умер — активная сессия невозможна.
        state.end_session("соединение с сервером потеряно", false);
        // Ошибки конфигурации (например, неверный токен) — не штурмуем сервер,
        // ждём дольше, чем обычный обрыв связи.
        let backoff = match last_error.as_deref() {
            Some(e) if e.contains("Неверный токен") || e.contains("Некорректный ID") => 30,
            _ => 5,
        };
        last_error = None;
        tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
    }
}

async fn connect_once(state: &AppState, url: &str, token: &str, id: &str) -> Result<(), String> {
    let request = normalize_url(url)?
        .into_client_request()
        .map_err(|e| format!("неверный адрес сервера: {e}"))?;
    let (ws, _resp) = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .map_err(|_| format!("таймаут подключения к {url} (15 с): сервер не отвечает"))?
    .map_err(|e| format!("подключение не удалось: {e}"))?;
    let (mut sink, mut stream) = ws.split();

    let hello = json!({ "t": "hello", "id": id, "token": token });
    sink.send(Message::Text(hello.to_string().into()))
        .await
        .map_err(|e| format!("регистрация не удалась: {e}"))?;

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutMsg>();
    let generation = state.relay_generation.load(Ordering::SeqCst);
    *state.relay.lock() = Some(RelayConn {
        out: out_tx.clone(),
        generation,
    });

    // Писатель WebSocket.
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let wire = match msg {
                OutMsg::Text(t) => Message::Text(t.into()),
                OutMsg::Bin(b) => Message::Binary(b.into()),
            };
            if sink.send(wire).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    // Пинг каждые 25 секунд, чтобы соединение не рвалось.
    let ping_out = out_tx.clone();
    let ping_state = state.clone();
    let pinger = tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(25)).await;
            if ping_state.relay_generation.load(Ordering::SeqCst) != generation
                || ping_state.shutting_down.load(Ordering::SeqCst)
            {
                return;
            }
            if ping_out
                .send(OutMsg::Text(json!({ "t": "ping" }).to_string()))
                .is_err()
            {
                return;
            }
        }
    });

    // Читатель WebSocket.
    let result: Result<(), String> = loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => {
                if let Err(e) = handle_relay_json(state, &text) {
                    break Err(e);
                }
            }
            Some(Ok(Message::Binary(data))) => dispatch_peer_binary(state, &data),
            Some(Ok(_)) => {}
            Some(Err(e)) => break Err(format!("обрыв связи: {e}")),
            None => break Ok(()),
        }
    };

    {
        let mut relay = state.relay.lock();
        if let Some(r) = &*relay {
            if r.generation == generation {
                *relay = None;
            }
        }
    }
    drop(out_tx);
    pinger.abort();
    let _ = writer.await;
    result
}

/// Адрес -> URL: дополнить схемой wss:// и путём /ws при необходимости.
pub fn normalize_url(url: &str) -> Result<url::Url, String> {
    let trimmed = url.trim();
    let with_scheme = if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        trimmed.to_string()
    } else {
        format!("wss://{trimmed}")
    };
    let mut u: url::Url = with_scheme
        .parse()
        .map_err(|e| format!("неверный адрес: {e}"))?;
    if u.path().is_empty() || u.path() == "/" {
        u.set_path("/ws");
    }
    Ok(u)
}

fn handle_relay_json(state: &AppState, text: &str) -> Result<(), String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "некорректный JSON от релея".to_string())?;
    let kind = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
    match kind {
        "reg_ok" => {
            let online: Vec<&str> = v
                .get("online")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|i| i.as_str()).collect())
                .unwrap_or_default();
            state.emit(
                EV_RELAY,
                json!({ "status": "online", "id": state.my_id(), "online": online }),
            );
        }
        "reg_err" => {
            let reason = v.get("reason").and_then(|x| x.as_str()).unwrap_or("?");
            let msg = match reason {
                "bad_token" => "Неверный токен сервера",
                "bad_id" => "Некорректный ID устройства",
                _ => "Релей отклонил регистрацию",
            };
            state.emit(EV_RELAY, json!({ "status": "offline", "message": msg }));
            return Err(msg.to_string());
        }
        "peer_on" | "peer_off" => {
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            state.emit(
                EV_RELAY,
                json!({
                    "status": "peers_changed",
                    "event": if kind == "peer_on" { "on" } else { "off" },
                    "id": id
                }),
            );
        }
        "peer" => {
            let from = v.get("from").and_then(|x| x.as_str()).unwrap_or("");
            dispatch_peer_json(state, from, v.get("p").cloned().unwrap_or(json!(null)));
        }
        "err" => {
            let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("");
            if code == "target_offline" || code == "target_lost" {
                let to = v.get("to").and_then(|x| x.as_str()).unwrap_or("");
                let in_call = {
                    let pc = state.pending_connect.lock();
                    pc.as_ref().map(|p| p.target.as_str()) == Some(to)
                };
                if in_call {
                    state.emit(EV_CALL_RESULT, json!({ "ok": false, "reason": "Устройство офлайн" }));
                    *state.pending_connect.lock() = None;
                } else {
                    state.emit_error(format!("Устройство {to} офлайн"));
                }
            }
        }
        "pong" => {}
        _ => {}
    }
    Ok(())
}

// ---------------- Приём данных от пиров ----------------

/// Открытый JSON на этапе установки вызова.
fn dispatch_peer_json(state: &AppState, from: &str, p: serde_json::Value) {
    let msg: PeerMsg = match serde_json::from_value(p) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("не удалось разобрать сообщение вызова: {e}");
            return;
        }
    };
    match msg {
        PeerMsg::CallHello => {
            // Начало вызова (открытое). Хост готовит соль и PIN.
            host::handle_call_hello(state, from);
        }
        PeerMsg::CryptoSalt { salt } => {
            // Зритель: получили соль, выводим ключ и отправляем доказательство.
            // Сначала проверяем, что соль пришла именно от того, кому мы звоним;
            // чужую соль игнорируем, не теряя ожидание ответа (pending_connect).
            {
                let guard = state.pending_connect.lock();
                match guard.as_ref() {
                    Some(p) if p.target == from => {}
                    _ => return,
                }
            }
            let pending = state.pending_connect.lock().take();
            if let Some(p) = pending {
                let key = derive_key(&p.password, &salt);
                let pr = proof(&key);
                let crypto = Arc::new(SessionCrypto::new(key));
                let cookie = state.cookie_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let mut sess = make_session(state, from.to_string(), Role::Viewer, crypto, cookie);
                sess.video_channel = p.video_channel;
                // CallRequest — открытое сообщение установления вызова:
                // доказательство (HMAC) не раскрывает сам пароль.
                send_open_peer(
                    state,
                    from,
                    &PeerMsg::CallRequest { proof: pr, viewer_id: state.my_id() },
                );
                *state.session.lock() = Some(sess);
            }
        }
        PeerMsg::CallRequest { proof, viewer_id } => {
            host::handle_call_request(state, from, proof, viewer_id);
        }
        PeerMsg::CallReject { reason } => {
            *state.pending_connect.lock() = None;
            state.end_session(&reason, false);
            state.emit(EV_CALL_RESULT, json!({ "ok": false, "reason": reason }));
        }
        PeerMsg::CallAccept {
            monitors,
            active_monitor,
            width,
            height,
        } => {
            viewer::handle_call_accept(state, from, monitors, active_monitor, width, height);
        }
        _ => {
            state.emit_error("получено неожиданное открытое сообщение");
        }
    }
}

/// Зашифрованный бинарный кадр от пира: [nonce+tag+шифротекст].
/// Идентичность отправителя подтверждается самим AEAD: расшифровать кадр
/// может только владелец ключа сессии. Минимальная длина — nonce (12) + тег (16).
fn dispatch_peer_binary(state: &AppState, data: &[u8]) {
    if data.len() < 28 {
        return;
    }
    let payload = data;
    let Some(ctx) = state.session_ctx() else {
        return;
    };
    let plain = match ctx.crypto.decrypt(payload) {
        Ok(p) => p,
        Err(e) => {
            // Кадры от прежней сессии с иным ключом — просто игнорируем.
            eprintln!("расшифровка не удалась: {e}");
            return;
        }
    };
    match plain.first().copied().unwrap_or(255) {
        0 => {
            let v: serde_json::Value = match serde_json::from_slice(&plain[1..]) {
                Ok(v) => v,
                Err(_) => return,
            };
            let msg: PeerMsg = match serde_json::from_value(v) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("не удалось разобрать PeerMsg: {e}");
                    return;
                }
            };
            match ctx.role {
                Role::Host => host::handle_host_msg(state, &ctx, msg),
                Role::Viewer => viewer::handle_viewer_msg(state, &ctx, msg),
            }
        }
        1 => {
            // Видео — только зритель, прямиком в UI через Channel.
            if ctx.role == Role::Viewer {
                let ch = {
                    let guard = state.session.lock();
                    guard.as_ref().filter(|s| s.cookie == ctx.cookie).and_then(|s| s.video_channel.clone())
                };
                if let Some(ch) = ch {
                    let _ = ch.send(tauri::ipc::InvokeResponseBody::Raw(plain.to_vec()));
                }
            }
        }
        2 => handle_file_chunk(state, &ctx, &plain),
        _ => {}
    }
}

/// Приём куска файла (общая для обеих ролей логика получателя).
fn handle_file_chunk(state: &AppState, ctx: &SessionCtx, data: &[u8]) {
    let Some((transfer_id, offset, chunk)) = unpack_file_chunk(data) else {
        return;
    };
    let info = {
        let mut guard = state.session.lock();
        let Some(s) = guard.as_mut() else { return };
        if s.cookie != ctx.cookie {
            return;
        }
        match s.receivers.get_mut(&transfer_id) {
            Some(receiver) => match receiver.write_chunk(offset, chunk) {
                Ok(()) => Some((receiver.received, receiver.size, receiver.name.clone(), None)),
                Err(e) => Some((0, 0, String::new(), Some(e))),
            },
            None => None,
        }
    };
    match info {
        Some((_, _, _, Some(e))) => {
            state.emit_error(format!("Ошибка записи файла: {e}"));
        }
        Some((done, total, name, None)) => {
            if done == total || done % (1024 * 1024) < 64 * 1024 {
                state.emit(
                    EV_FILE_PROGRESS,
                    json!({ "transfer_id": transfer_id, "name": name, "done": done, "total": total, "direction": "recv" }),
                );
            }
        }
        None => {}
    }
}

pub fn make_session(
    state: &AppState,
    peer_id: String,
    role: Role,
    crypto: Arc<SessionCrypto>,
    cookie: u64,
) -> Session {
    let quality = state.config.lock().quality.clone();
    Session {
        peer_id,
        role,
        cookie,
        crypto,
        stop: Arc::new(AtomicBool::new(false)),
        quality,
        input_tx: None,
        clip_tx: None,
        video_channel: None,
        receivers: HashMap::new(),
        sends: HashMap::new(),
        offers: HashMap::new(),
        next_transfer_id: 1,
        monitors: Vec::new(),
        active_monitor: 0,
        keyframe_req: Arc::new(AtomicBool::new(false)),
        capture_epoch: Arc::new(AtomicU64::new(0)),
        ping_times: Arc::new(Mutex::new(HashMap::new())),
    }
}

// ---------------- Открытая сигнализация вызова ----------------

/// Открытый (незашифрованный) PeerMsg через релей. Используется только на
/// этапе установления вызова (CallHello / CryptoSalt / CallRequest /
/// CallAccept / CallReject), пока ключ сессии ещё не подтверждён обеими
/// сторонами. Всё остальное ходит шифрованным бинарным кадром.
pub fn send_open_peer(state: &AppState, to: &str, msg: &PeerMsg) {
    if let Some(r) = &*state.relay.lock() {
        let data = json!({ "t": "route", "to": to, "p": msg }).to_string();
        let _ = r.out.send(OutMsg::Text(data));
    }
}

// ---------------- Передача файлов (общая) ----------------

/// Обработать FileOffer на приёмнике (обе роли).
pub fn handle_file_offer(state: &AppState, ctx: &SessionCtx, transfer_id: u32, name: String, size: u64) {
    let auto = state.config.lock().auto_accept_files;
    if auto {
        accept_incoming_file(state, ctx.cookie, transfer_id, &name, size);
    } else {
        // Сохраняем оффер и показываем диалог.
        let mut guard = state.session.lock();
        if let Some(s) = guard.as_mut() {
            if s.cookie == ctx.cookie {
                s.offers.insert(transfer_id, (name.clone(), size));
            }
        }
        drop(guard);
        state.emit(
            EV_FILE_OFFER,
            json!({ "transfer_id": transfer_id, "name": name, "size": size, "peer_id": ctx.peer_id }),
        );
    }
}

/// Принять входящий файл (по кнопке или автоматически).
pub fn accept_incoming_file(state: &AppState, cookie: u64, transfer_id: u32, name: &str, size: u64) {
    let mut guard = state.session.lock();
    let Some(s) = guard.as_mut() else { return };
    if s.cookie != cookie {
        return;
    }
    match FileReceiver::start(transfer_id, name, size) {
        Ok(receiver) => {
            let saved_name = receiver.name.clone();
            s.receivers.insert(transfer_id, receiver);
            s.offers.remove(&transfer_id);
            s.send_json(state, &PeerMsg::FileAccept { transfer_id });
            state.emit(
                EV_FILE_PROGRESS,
                json!({ "transfer_id": transfer_id, "name": saved_name, "done": 0, "total": size, "direction": "recv" }),
            );
        }
        Err(e) => {
            s.send_json(state, &PeerMsg::FileReject { transfer_id });
            state.emit_error(format!("Не удалось принять файл «{name}»: {e}"));
        }
    }
}

/// Ответ на оффер из UI (кнопки Принять/Отклонить).
pub fn answer_file_offer(state: &AppState, transfer_id: u32, accept: bool) {
    let offer = {
        let guard = state.session.lock();
        guard
            .as_ref()
            .and_then(|s| s.offers.get(&transfer_id).cloned())
    };
    if let Some((name, size)) = offer {
        let cookie = state.session.lock().as_ref().map(|s| s.cookie);
        if let Some(cookie) = cookie {
            accept_incoming_file(state, cookie, transfer_id, &name, size);
        }
    } else {
        let mut guard = state.session.lock();
        if let Some(s) = guard.as_mut() {
            s.offers.remove(&transfer_id);
            s.send_json(state, &PeerMsg::FileReject { transfer_id });
        }
    }
}

/// Начать отправку файла: отправляем FileOffer; при FileAccept запустится поток.
pub fn start_file_send(state: &AppState, path: String) -> Result<u32, String> {
    use crate::files::open_send_file;
    let (_file, size, name) = open_send_file(&path)?;
    drop(_file); // повторно откроем в run_file_sender
    let mut guard = state.session.lock();
    let Some(s) = guard.as_mut() else {
        return Err("нет активной сессии".into());
    };
    let id = s.next_transfer_id;
    s.next_transfer_id += 1;
    s.sends.insert(id, path);
    s.send_json(state, &PeerMsg::FileOffer { transfer_id: id, name, size });
    Ok(id)
}

/// Отменить передачу (отправка).
pub fn cancel_send(state: &AppState, transfer_id: u32) {
    let mut guard = state.session.lock();
    if let Some(s) = guard.as_mut() {
        if s.sends.remove(&transfer_id).is_some() {
            s.send_json(state, &PeerMsg::FileAborted {
                transfer_id,
                reason: "отменено отправителем".into(),
            });
        }
    }
}

/// Фактическая потоковая отправка файла (вызывается при FileAccept).
pub fn run_file_sender(state: AppState, cookie: u64, transfer_id: u32, path: String) {
    tokio::spawn(async move {
        let ctx = {
            let guard = state.session.lock();
            match guard.as_ref() {
                Some(s) if s.cookie == cookie => {
                    let crypto = s.crypto.clone();
                    let peer = s.peer_id.clone();
                    let relay = state.relay.lock().as_ref().map(|c| c.out.clone());
                    Some((crypto, peer, relay))
                }
                _ => None,
            }
        };
        let Some((crypto, peer, relay)) = ctx else { return };
        let Some(relay) = relay else {
            state.emit_error("нет связи с сервером — передача прервана");
            return;
        };

        let (mut f, size, name) = match crate::files::open_send_file(&path) {
            Ok(v) => v,
            Err(e) => {
                state.emit_error(format!("Не удалось открыть файл: {e}"));
                return;
            }
        };
        const CHUNK: usize = 64 * 1024;
        let mut offset: u64 = 0;
        use std::io::Read;
        let mut buf = vec![0u8; CHUNK];
        loop {
            // Проверяем, что сессия жива и передача не отменена.
            let alive = {
                let guard = state.session.lock();
                guard
                    .as_ref()
                    .map(|s| s.cookie == cookie && s.sends.contains_key(&transfer_id))
                    .unwrap_or(false)
            };
            if !alive {
                return;
            }
            let n = match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    state.emit_error(format!("ошибка чтения файла: {e}"));
                    return;
                }
            };
            let payload = pack_file_chunk(transfer_id, offset, &buf[..n]);
            let enc = crypto.encrypt(&payload);
            let mut frame = Vec::with_capacity(11 + enc.len());
            frame.extend_from_slice(peer.as_bytes());
            frame.extend_from_slice(&enc);
            if relay.send(OutMsg::Bin(frame)).is_err() {
                return;
            }
            offset += n as u64;
            if offset == size || offset % (1024 * 1024) < CHUNK as u64 {
                state.emit(
                    EV_FILE_PROGRESS,
                    json!({ "transfer_id": transfer_id, "name": name, "done": offset, "total": size, "direction": "send" }),
                );
            }
            // ~64 МБ/с максимум и уступание планировщику.
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let _ = f;
        {
            let guard = state.session.lock();
            if let Some(s) = &*guard {
                if s.cookie == cookie {
                    s.send_json(&state, &PeerMsg::FileDone { transfer_id });
                }
            }
        }
        state.emit(
            EV_FILE_PROGRESS,
            json!({ "transfer_id": transfer_id, "name": name, "done": size, "total": size, "direction": "send", "finished": true }),
        );
    });
}

/// Запустить поток отправки, если передача подтверждена (FileAccept).
pub fn confirm_send(state: &AppState, transfer_id: u32) {
    let (cookie, path) = {
        let guard = state.session.lock();
        match guard.as_ref() {
            Some(s) => match s.sends.get(&transfer_id) {
                Some(p) => (s.cookie, Some(p.clone())),
                None => (0, None),
            },
            None => return,
        }
    };
    if let Some(path) = path {
        run_file_sender(state.clone(), cookie, transfer_id, path);
    }
}

/// Файл приёмником помечен завершённым отправителем (FileDone).
pub fn finish_incoming_file(state: &AppState, ctx: &SessionCtx, transfer_id: u32) {
    let mut guard = state.session.lock();
    let Some(s) = guard.as_mut() else { return };
    if s.cookie != ctx.cookie {
        return;
    }
    if let Some(mut receiver) = s.receivers.remove(&transfer_id) {
        match receiver.finish() {
            Ok(path) => {
                state.emit(
                    EV_FILE_PROGRESS,
                    json!({
                        "transfer_id": transfer_id,
                        "name": receiver.name,
                        "done": receiver.size,
                        "total": receiver.size,
                        "direction": "recv",
                        "finished": true,
                        "path": path.to_string_lossy()
                    }),
                );
            }
            Err(e) => {
                state.emit_error(format!("Не удалось завершить приём файла: {e}"));
            }
        }
    }
}

/// Уведомление об отмене передачи.
pub fn handle_file_aborted(state: &AppState, ctx: &SessionCtx, transfer_id: u32, reason: String) {
    let mut guard = state.session.lock();
    let Some(s) = guard.as_mut() else { return };
    if s.cookie != ctx.cookie {
        return;
    }
    if let Some(mut receiver) = s.receivers.remove(&transfer_id) {
        receiver.abort();
        state.emit_error(format!("Передача файла отменена: {reason}"));
    } else {
        s.sends.remove(&transfer_id);
    }
}

// ---------------- Обзор ФС удалённой машины ----------------

/// Ответить на FsList (эта машина — хост файлов).
/// Листинг выполняется в отдельном потоке (spawn_blocking): чтение больших
/// каталогов (или сетевых дисков) не должно останавливать чтение WebSocket
/// и задерживать видеопоток. Ошибка листинга уходит зрителю в FsListResult.
pub fn serve_fs_list(state: &AppState, ctx: &SessionCtx, path: String) {
    // Пустой путь и "/" на Windows заменяем домашним каталогом: read_dir("/")
    // на Windows ошибается, и зрителю не с чего начать обзор.
    let path = if path.trim().is_empty()
        || (path == "/" && cfg!(target_os = "windows"))
    {
        crate::files::default_send_dir().to_string_lossy().to_string()
    } else {
        path
    };
    let cookie = ctx.cookie;
    let st = state.clone();
    tokio::task::spawn_blocking(move || {
        let result = crate::files::list_dir(&path);
        let guard = st.session.lock();
        if let Some(s) = &*guard {
            if s.cookie != cookie {
                return;
            }
            match result {
                Ok(list) => {
                    let entries: Vec<crate::protocol::FsEntry> = list
                        .into_iter()
                        .map(|e| crate::protocol::FsEntry {
                            name: e.name,
                            is_dir: e.is_dir,
                            size: e.size,
                        })
                        .collect();
                    s.send_json(&st, &PeerMsg::FsListResult { path: path.clone(), entries, error: None });
                }
                Err(reason) => {
                    s.send_json(&st, &PeerMsg::FsListResult {
                        path: path.clone(),
                        entries: Vec::new(),
                        error: Some(reason),
                    });
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::unpack_video;

    #[test]
    fn url_normalize() {
        assert_eq!(
            normalize_url("my-vps.ru").unwrap().to_string(),
            "wss://my-vps.ru/ws"
        );
        assert_eq!(
            normalize_url("ws://192.168.1.5:7333").unwrap().to_string(),
            "ws://192.168.1.5:7333/ws"
        );
        assert_eq!(
            normalize_url("wss://host:8443/custom").unwrap().to_string(),
            "wss://host:8443/custom"
        );
    }

    #[test]
    fn pack_unpack_roundtrip() {
        let frame = crate::protocol::pack_video(2, true, &[1, 2, 3, 4, 5]);
        let (mon, kf, data) = unpack_video(&frame).unwrap();
        assert_eq!(mon, 2);
        assert!(kf);
        assert_eq!(data, &[1, 2, 3, 4, 5]);
    }
}
