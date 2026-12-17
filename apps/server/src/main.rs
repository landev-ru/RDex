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
// TLS терминируется снаружи (Caddy/nginx) — сервер по умолчанию слушает
// только localhost (RD_RELAY_HOST), наружу трафик выпускает reverse-proxy.
// Для прямого доступа из локальной сети задайте RD_RELAY_HOST=0.0.0.0.
//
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
/// Сколько секунд клиент может быть подключён, не зарегистрировавшись.
const HELLO_TIMEOUT_SECS: u64 = 30;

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
    // По умолчанию слушаем только localhost: TLS снаружи терминирует Caddy,
    // и открытый порт наружу не нужен (безопаснее по умолчанию).
    let host = env::var("RD_RELAY_HOST")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| "127.0.0.1".into())
        .trim()
        .to_string();
    let token = env::var("RD_RELAY_TOKEN").ok().filter(|t| !t.is_empty());

    let state = AppState {
        clients: std::sync::Arc::new(DashMap::new()),
        token,
    };

    let app = Router::new()
        .route("/", get(health))
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    let addr: SocketAddr = match format!("{host}:{port}").parse() {
        Ok(a) => a,
        Err(_) => {
            tracing::error!("неверный RD_RELAY_HOST «{host}», слушаем 127.0.0.1:{port}");
            SocketAddr::from(([127, 0, 0, 1], port))
        }
    };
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

/// Константное сравнение токена (без раннего выхода по первому различию).
fn tokens_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Удалить из карты клиентов запись, принадлежащую именно этому соединению.
///
/// При переподключении тот же ID вытесняет старое соединение; когда старое
/// закрывается, оно не должно тронуть запись нового — поэтому сверяем канал.
/// Атомарный remove_if вместо пары get()+remove(): держать Ref из get() во
/// время remove() того же ключа нельзя — оба метода блокируют один шард
/// DashMap, и это гарантированный дедлок (вешает поток воркера навсегда).
fn remove_if_mine(state: &AppState, id: &str, tx: &mpsc::UnboundedSender<Message>) -> bool {
    state
        .clients
        .remove_if(id, |_, v| v == tx)
        .is_some()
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

    // ID + собственный канал этого соединения (для безопасной очистки).
    let mut my_id: Option<(String, mpsc::UnboundedSender<Message>)> = None;

    loop {
        // Пока клиент не зарегистрирован — ограничиваем время ожидания hello.
        let next = if my_id.is_none() {
            match tokio::time::timeout(
                std::time::Duration::from_secs(HELLO_TIMEOUT_SECS),
                rx.next(),
            )
            .await
            {
                Ok(item) => item,
                Err(_) => break, // подключился, но не поздоровался за 30 с
            }
        } else {
            rx.next().await
        };

        let Some(Ok(msg)) = next else { break };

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
                            if !tokens_equal(tok, expected) {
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
                        my_id = Some((id.to_string(), out_tx.clone()));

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
                        let Some((from, _)) = &my_id else { continue };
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
                        if let Some((id, tx)) = my_id.take() {
                            if remove_if_mine(&state, &id, &tx) {
                                tracing::info!("отключился {id}");
                                for e in state.clients.iter() {
                                    let _ = e.send(Message::Text(
                                        serde_json::json!({ "t": "peer_off", "id": id })
                                            .to_string()
                                            .into(),
                                    ));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Message::Binary(data) => {
                let Some((from, _)) = &my_id else { continue };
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

    // Очистка: снимаем с карты только СВОЮ запись (не запись вытеснившего
    // нас нового соединения) и рассылаем peer_off только если сняли.
    if let Some((id, tx)) = my_id {
        if remove_if_mine(&state, &id, &tx) {
            tracing::info!("отключился {id}");
            for e in state.clients.iter() {
                let _ = e.send(Message::Text(
                    serde_json::json!({ "t": "peer_off", "id": id }).to_string().into(),
                ));
            }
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
    /// Итог доставки.
    enum Delivery {
        Delivered,
        /// Отправка не удалась: канал получателя мёртв (сохранён для remove_if).
        Dead(mpsc::UnboundedSender<Message>),
        Offline,
    }

    // ВАЖНО: нельзя держать Ref из get() до вызова remove() — оба метода
    // блокируют один шард DashMap, это гарантированный дедлок. Поэтому
    // сначала доставляем кадр (guard живёт только внутри этого оператора),
    // и лишь потом атомарно вычищаем запись, если канал получателя умер.
    let outcome = match state.clients.get(to) {
        Some(entry) => {
            if entry.send(msg).is_ok() {
                Delivery::Delivered
            } else {
                Delivery::Dead(entry.value().clone())
            }
        }
        None => Delivery::Offline,
    };

    match outcome {
        Delivery::Delivered => {}
        Delivery::Dead(dead_tx) => {
            // Удаляем, только если запись всё ещё принадлежит мёртвому каналу:
            // за это время мог подключиться новый клиент с тем же ID.
            state.clients.remove_if(to, |_, v| v == &dead_tx);
            let _ = reply.send(Message::Text(
                serde_json::json!({ "t": "err", "code": "target_lost", "to": to })
                    .to_string()
                    .into(),
            ));
        }
        Delivery::Offline => {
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
