// RDeX Personal — релейный (сигнальный) сервер для личного VPS.
//
// Функции:
//  * Регистрация клиентов по ID ("RD-XXXXXXXX").
//  * Маршрутизация сообщений между клиентами:
//      - JSON (текстовые кадры WebSocket): {"t":"route","to":"RD-...","p":{...}}
//      - Бинарные кадры (видео/файлы): первые 11 байт — ASCII ID получателя.
//  * Присутствие: уведомления peer_on / peer_off всем зарегистрированным.
//  * Опциональный общий токен доступа (переменная окружения RD_RELAY_TOKEN).
//
// TLS терминируется снаружи (Caddy/nginx) — сервер слушает обычный ws:// на localhost.
// Запуск: RD_RELAY_TOKEN=секрет RD_RELAY_PORT=7333 ./rdex-relay

use std::env;
use std::net::SocketAddr;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use dashmap::DashMap;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;

/// Фиксированная длина ID: "RD-" + 8 символов.
const ID_LEN: usize = 11;
/// Максимальный размер одного кадра (видео-кадр P 1080p обычно < 300 КБ).
const MAX_MSG_SIZE: usize = 16 * 1024 * 1024;

#[derive(Clone)]
struct AppState {
    /// ID -> исходящий канал соединения.
    clients: std::sync::Arc<DashMap<String, mpsc::UnboundedSender<Message>>>,
    /// Общий токен (если задан).
    token: Option<String>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let port: u16 = env::var("RD_RELAY_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7333);
    let token = env::var("RD_RELAY_TOKEN").ok().filter(|t| !t.is_empty());

    let state = AppState {
        clients: std::sync::Arc::new(DashMap::new()),
        token,
    };

    let app = Router::new()
        .route("/", get(health))
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("не удалось занять порт");
    tracing::info!("rdex-relay слушает http://{addr}/ws");
    axum::serve(listener, app)
        .await
        .expect("ошибка сервера");
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "service": "rdex-relay", "ok": true }))
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_MSG_SIZE)
        .max_frame_size(MAX_MSG_SIZE)
        .on_upgrade(move |socket| client_loop(socket, state))
}

/// Один подключённый клиент.
async fn client_loop(socket: WebSocket, state: AppState) {
    let (mut tx, mut rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();

    // Задача-писатель: всё, что попало в канал, уходит в WebSocket.
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let mut my_id: Option<String> = None;

    while let Some(Ok(msg)) = rx.next().await {
        match msg {
            Message::Text(text) => {
                let v: serde_json::Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
                match t {
                    "ping" => {
                        let _ = out_tx.send(Message::Text(
                            serde_json::json!({ "t": "pong" }).to_string().into(),
                        ));
                    }
                    "hello" => {
                        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
                        let tok = v.get("token").and_then(|x| x.as_str()).unwrap_or("");
                        if id.len() != ID_LEN || !id.starts_with("RD-") {
                            let _ = out_tx.send(Message::Text(
                                serde_json::json!({
                                    "t": "reg_err",
                                    "reason": "bad_id"
                                })
                                .to_string()
                                .into(),
                            ));
                            continue;
                        }
                        if let Some(expected) = &state.token {
                            if tok != expected {
                                let _ = out_tx.send(Message::Text(
                                    serde_json::json!({
                                        "t": "reg_err",
                                        "reason": "bad_token"
                                    })
                                    .to_string()
                                    .into(),
                                ));
                                continue;
                            }
                        }
                        // Заменяем старое соединение с тем же ID (переподключение).
                        if let Some(prev) = state.clients.get(id) {
                            let _ = prev.send(Message::Close(None));
                        }
                        state.clients.insert(id.to_string(), out_tx.clone());
                        my_id = Some(id.to_string());

                        let online: Vec<String> = state
                            .clients
                            .iter()
                            .map(|e| e.key().clone())
                            .collect();
                        let _ = out_tx.send(Message::Text(
                            serde_json::json!({
                                "t": "reg_ok",
                                "id": id,
                                "online": online
                            })
                            .to_string()
                            .into(),
                        ));
                        // Уведомляем остальных о появлении нового устройства.
                        for e in state.clients.iter() {
                            if e.key() != id {
                                let _ = e.send(Message::Text(
                                    serde_json::json!({
                                        "t": "peer_on",
                                        "id": id
                                    })
                                    .to_string()
                                    .into(),
                                ));
                            }
                        }
                        tracing::info!("зарегистрирован {id}");
                    }
                    "route" => {
                        let Some(from) = &my_id else { continue };
                        let to = v.get("to").and_then(|x| x.as_str()).unwrap_or("");
                        if to.len() != ID_LEN {
                            continue;
                        }
                        let payload = v.get("p").cloned().unwrap_or(serde_json::Value::Null);
                        let forwarded = serde_json::json!({
                            "t": "peer",
                            "from": from,
                            "p": payload
                        })
                        .to_string();
                        route_to(&state, to, Message::Text(forwarded.into()), &out_tx, from);
                    }
                    "leave" => {
                        if let Some(id) = my_id.take() {
                            state.clients.remove(&id);
                        }
                    }
                    _ => {}
                }
            }
            Message::Binary(data) => {
                let Some(from) = &my_id else { continue };
                // Первые 11 байт бинарного кадра — ID получателя.
                if data.len() <= ID_LEN {
                    continue;
                }
                let to = String::from_utf8_lossy(&data[..ID_LEN]).to_string();
                let payload = data[ID_LEN..].to_vec();
                route_to(&state, &to, Message::Binary(payload.into()), &out_tx, from);
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => break,
        }
    }

    if let Some(id) = my_id {
        state.clients.remove(&id);
        tracing::info!("отключился {id}");
        for e in state.clients.iter() {
            let _ = e.send(Message::Text(
                serde_json::json!({ "t": "peer_off", "id": id })
                    .to_string()
                    .into(),
            ));
        }
    }
    writer.abort();
}

/// Доставить кадр получателю; если офлайн — сообщить отправителю.
fn route_to(
    state: &AppState,
    to: &str,
    msg: Message,
    reply: &mpsc::UnboundedSender<Message>,
    from: &str,
) {
    match state.clients.get(to) {
        Some(entry) => {
            if entry.send(msg).is_err() {
                state.clients.remove(to);
                let _ = reply.send(Message::Text(
                    serde_json::json!({ "t": "err", "code": "target_lost", "to": to })
                        .to_string()
                        .into(),
                ));
            }
        }
        None => {
            let _ = reply.send(Message::Text(
                serde_json::json!({
                    "t": "err",
                    "code": "target_offline",
                    "to": to,
                    "from": from
                })
                .to_string()
                .into(),
            ));
        }
    }
}
