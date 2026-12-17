// RDeX Personal — сторона ХОСТА: принимает вызовы, транслирует экран,
// исполняет ввод, отвечает на запросы файлов и чата.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::capture::{bgra_to_i420, grab_frame, open_capturer, CaptureHandle};
use crate::config::QualityConfig;
use crate::crypto::{derive_key, generate_pin, new_salt, proof_matches, SessionCrypto};
use crate::encoder::{build_avcc, codec_string, extract_sps_pps, VideoEncoder};
use crate::input::{spawn_input_thread, InputCmd};
use crate::net::{self, AppState, PendingCall, Role, SessionCtx};
use crate::protocol::{MonitorInfo, PeerMsg};

/// Начало входящего вызова (открытое сообщение CallHello).
pub fn handle_call_hello(state: &AppState, from: &str) {
    // Уже идёт сессия — отклоняем.
    if state.session.lock().is_some() {
        reject_call(state, from, "На этом компьютере уже идёт сессия управления");
        return;
    }
    // Уже есть висящий вызов от этого зрителя (повтор CallHello) — шлём соль ещё раз.
    let existing = state.pending_call.lock().as_ref().map(|p| p.viewer_id.clone());
    if existing.as_deref() == Some(from) {
        let salt = state.pending_call.lock().as_ref().unwrap().salt.clone();
        send_open(state, from, &PeerMsg::CryptoSalt { salt });
        return;
    }

    let confirm_mode = state.config.lock().access_mode == "confirm";
    let pin = if confirm_mode { generate_pin() } else { String::new() };
    let salt = new_salt();
    *state.pending_call.lock() = Some(PendingCall {
        viewer_id: from.to_string(),
        salt: salt.clone(),
        pin: pin.clone(),
        approved: None,
        proof: None,
    });
    send_open(state, from, &PeerMsg::CryptoSalt { salt });

    if confirm_mode {
        state.emit(
            net::EV_INCOMING,
            json!({
                "viewer_id": from,
                "pin": pin,
                "message": format!("Входящий вызов от {from}. Сообщите PIN: {pin}")
            }),
        );
    } else {
        state.emit(
            net::EV_INCOMING,
            json!({
                "viewer_id": from,
                "pin": null,
                "message": format!("Входящий вызов от {from}…")
            }),
        );
    }
}

/// Обработка CallRequest (открытое сообщение с доказательством пароля).
pub fn handle_call_request(state: &AppState, from: &str, proof: String, viewer_id: String) {
    // Уже идёт сессия — отклоняем.
    if state.session.lock().is_some() {
        reject_call(state, from, "На этом компьютере уже идёт сессия управления");
        return;
    }
    let (salt, pin, approved) = {
        let pc = state.pending_call.lock();
        let Some(pending) = pc.as_ref() else {
            reject_call(state, from, "Нет входящего вызова");
            return;
        };
        if pending.viewer_id != from {
            return;
        }
        (pending.salt.clone(), pending.pin.clone(), pending.approved)
    };

    // Проверяем доказательство: постоянный пароль ИЛИ PIN этого вызова.
    let cfg = state.config.lock();
    let mode_password = match cfg.access_mode.as_str() {
        "confirm" => pin.clone(),
        _ => cfg.fixed_password.clone(),
    };
    let auto_accept = cfg.auto_accept;
    drop(cfg);

    let expected_key = derive_key(&mode_password, &salt);
    let ok = proof_matches(&crate::crypto::proof(&expected_key), &proof);

    if !ok {
        *state.pending_call.lock() = None;
        reject_call(state, from, "Неверный пароль доступа");
        state.emit_error("Отклонён вызов с неверным паролем");
        return;
    }

    let approved_now = approved == Some(true);
    if approved_now || auto_accept {
        accept_call(state, from, salt);
    } else {
        // Пароль верный, ждём кнопку «Разрешить».
        let mut pc = state.pending_call.lock();
        if let Some(pending) = pc.as_mut() {
            if pending.viewer_id == from {
                pending.proof = Some(proof);
            }
        }
        state.emit(
            net::EV_INCOMING,
            json!({
                "viewer_id": viewer_id,
                "pin": if pin.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(pin) },
                "waiting": true,
                "message": format!("{viewer_id} ввёл верный пароль — подтвердите доступ")
            }),
        );
    }
}

/// Пользователь нажал «Разрешить» в диалоге входящего вызова.
pub fn accept_pending_call(state: &AppState) {
    let pending = {
        let mut pc = state.pending_call.lock();
        let Some(p) = pc.as_ref() else { return };
        let viewer_id = p.viewer_id.clone();
        let proof = p.proof.clone();
        let salt = p.salt.clone();
        if let Some(p) = pc.as_mut() {
            p.approved = Some(true);
        }
        (viewer_id, proof, salt)
    };
    let (viewer_id, proof, salt) = pending;
    if let Some(proof) = proof {
        accept_call(state, &viewer_id, salt);
    }
}

/// Пользователь нажал «Запретить».
pub fn reject_pending_call(state: &AppState) {
    let pending = state.pending_call.lock().take();
    if let Some(p) = pending {
        reject_call(state, &p.viewer_id, "Доступ отклонён");
    }
}

fn reject_call(state: &AppState, to: &str, reason: &str) {
    send_open(state, to, &PeerMsg::CallReject { reason: reason.to_string() });
}

/// Отправить открытый (незашифрованный) JSON через релей.
fn send_open(state: &AppState, to: &str, msg: &PeerMsg) {
    let relay = state.relay.lock();
    if let Some(r) = &*relay {
        let data = json!({ "t": "route", "to": to, "p": msg }).to_string();
        let _ = r.out.send(net::OutMsg::Text(data));
    }
}

/// Полный акт подключения: создаём сессию, шлём CallAccept, запускаем поток.
fn accept_call(state: &AppState, from: &str, salt: String) {
    let pending = state.pending_call.lock().take();
    let Some(pending) = pending else { return };
    if pending.viewer_id != from {
        return;
    }

    // Ключ = derive(пароль_режима, salt) — совпадает с ключом зрителя.
    let cfg = state.config.lock();
    let mode_password = match cfg.access_mode.as_str() {
        "confirm" => pending.pin.clone(),
        _ => cfg.fixed_password.clone(),
    };
    drop(cfg);
    let crypto = Arc::new(SessionCrypto::new(derive_key(&mode_password, &salt)));

    let cookie = state.cookie_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let mut sess = net::make_session(state, from.to_string(), Role::Host, crypto, cookie);

    // Список мониторов и стартовые параметры видео.
    let monitors = crate::monitors::enumerate();
    let (width, height) = monitors
        .first()
        .map(|m| (m.width_px, m.height_px))
        .unwrap_or((1280, 720));
    sess.monitors = monitors.clone();
    sess.active_monitor = 0;

    // Поток ввода.
    sess.input_tx = Some(spawn_input_thread());

    // CallAccept — открытое сообщение установления вызова (см. protocol.rs);
    // список мониторов не является секретом, ключ ещё не подтверждён зрителем.
    send_open(
        state,
        from,
        &PeerMsg::CallAccept {
            monitors: monitors.clone(),
            active_monitor: 0,
            width,
            height,
        },
    );

    *state.session.lock() = Some(sess);
    state.start_clipboard(cookie);

    // Запускаем поток захвата+кодирования.
    let quality = state.session.lock().as_ref().unwrap().quality.clone();
    start_capture(state, cookie, quality, 0);

    state.emit(
        net::EV_SESSION,
        json!({ "state": "connected", "role": "host", "peer_id": from }),
    );
}

/// Запустить (перезапустить) поток захвата с новыми параметрами.
/// Эпоха в сессии растёт при каждом запуске: старый цикл замечает чужую
/// эпоху на первом же кадре и завершается, не дожидаясь завершения кадра.
pub fn start_capture(state: &AppState, cookie: u64, quality: QualityConfig, monitor: u8) {
    let epoch = {
        let guard = state.session.lock();
        match guard.as_ref() {
            Some(s) if s.cookie == cookie => s.capture_epoch.fetch_add(1, Ordering::SeqCst) + 1,
            _ => return,
        }
    };
    let st = state.clone();
    std::thread::spawn(move || {
        capture_loop(st, cookie, quality, monitor, epoch);
    });
}

/// Основной цикл захвата -> конвертация -> кодирование -> отправка.
fn capture_loop(
    state: AppState,
    cookie: u64,
    quality: QualityConfig,
    monitor: u8,
    epoch: u64,
) {
    let (stop, keyframe_req) = match state.session.lock().as_ref() {
        Some(s) if s.cookie == cookie => (s.stop.clone(), s.keyframe_req.clone()),
        _ => return,
    };

    let mut cap: Option<CaptureHandle> = None;
    let mut encoder: Option<VideoEncoder> = None;
    let mut avcc_sent = false;
    let frame_interval = Duration::from_millis((1000.0 / quality.fps.max(1) as f64).round() as u64);
    let mut last_frame = Instant::now();

    while !stop.load(Ordering::SeqCst) {
        // Актуальные параметры (могли измениться через Quality).
        let (cur_quality, cur_monitor, cur_epoch) = {
            let guard = state.session.lock();
            match guard.as_ref() {
                Some(s) if s.cookie == cookie => (
                    s.quality.clone(),
                    s.active_monitor,
                    s.capture_epoch.load(Ordering::SeqCst),
                ),
                _ => return,
            }
        };
        if cur_epoch != epoch {
            // Запущен новый цикл захвата — этот больше не нужен.
            return;
        }
        if cur_quality.fps != quality.fps
            || cur_quality.bitrate_bps != quality.bitrate_bps
            || cur_quality.scale_pct != quality.scale_pct
            || cur_monitor != monitor
        {
            // Параметры изменились — выходим; set_quality запустит новый поток.
            return;
        }

        if cap.is_none() {
            match open_capturer(cur_monitor as usize) {
                Ok(c) => cap = Some(c),
                Err(e) => {
                    state.emit_error(e);
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }
        let cap_ref = cap.as_mut().unwrap();
        let (w, h) = (cap_ref.width, cap_ref.height);

        let frame_data = match grab_frame(cap_ref) {
            Ok(f) => f,
            Err(_) => continue, // кадр ещё не готов — повторяем
        };

        let yuv = bgra_to_i420(&frame_data, w, h, cur_quality.scale_pct);
        drop(frame_data);

        if encoder.is_none() {
            match VideoEncoder::new(yuv.width, yuv.height, cur_quality.fps, cur_quality.bitrate_bps)
            {
                Ok(e) => encoder = Some(e),
                Err(e) => {
                    state.emit_error(e);
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }

        // Запрошен ключевой кадр?
        if keyframe_req.swap(false, Ordering::SeqCst) {
            encoder.as_mut().unwrap().force_keyframe();
        }

        let enc = encoder.as_mut().unwrap();
        match enc.encode(&yuv) {
            Ok((bitstream, keyframe)) => {
                // WebCodecs с avcc-description ожидает AVCC-формат (длины вместо
                // старт-кодов) — конвертируем Annex-B.
                let avcc_stream = crate::encoder::annexb_to_avcc(&bitstream);
                // pack_video уже содержит kind-байт BIN_VIDEO=1: на принимающей
                // стороне он же служит признаком «видео», лишний байт не нужен.
                let payload = crate::protocol::pack_video(cur_monitor, keyframe, &avcc_stream);
                {
                    let guard = state.session.lock();
                    if let Some(s) = &*guard {
                        if s.cookie == cookie {
                            s.send_bin(&state, &payload);
                        }
                    }
                }

                // Первый ключевой кадр: шлём VideoConfig (SPS/PPS/avcC).
                if keyframe && !avcc_sent {
                    if let Some((sps, pps)) = extract_sps_pps(&bitstream) {
                        let avcc = build_avcc(&sps, &pps);
                        let codec = codec_string(&sps);
                        let guard = state.session.lock();
                        if let Some(s) = &*guard {
                            if s.cookie == cookie {
                                s.send_json(
                                    &state,
                                    &PeerMsg::VideoConfig {
                                        width: yuv.width as u32,
                                        height: yuv.height as u32,
                                        avcc: base64_encode(&avcc),
                                        codec,
                                    },
                                );
                            }
                        }
                        avcc_sent = true;
                    }
                }
            }
            Err(e) => {
                state.emit_error(e);
            }
        }

        // Соблюдаем частоту кадров.
        let elapsed = last_frame.elapsed();
        if elapsed < frame_interval {
            std::thread::sleep(frame_interval - elapsed);
        }
        last_frame = Instant::now();
    }
}

fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Обработка шифрованных сообщений в роли хоста.
pub fn handle_host_msg(state: &AppState, ctx: &SessionCtx, msg: PeerMsg) {
    match msg {
        // ---- ввод ----
        PeerMsg::Mouse { action, x, y, button, delta, monitor } => {
            let tx = {
                let guard = state.session.lock();
                match guard.as_ref() {
                    Some(s) if s.cookie == ctx.cookie => {
                        let monitors = s.monitors.clone();
                        s.input_tx.clone().map(|tx| {
                            (
                                tx,
                                mouse_cmd(action, x, y, button, delta, monitor, &monitors),
                            )
                        })
                    }
                    _ => None,
                }
            };
            if let Some((tx, cmd)) = tx {
                let _ = tx.send(cmd);
            }
        }
        PeerMsg::Key { code, down } => {
            send_input(&state, ctx, InputCmd::Key { code, down });
        }
        PeerMsg::Unicode { ch, down } => {
            send_input(&state, ctx, InputCmd::Unicode { ch, down });
        }
        // ---- видео ----
        PeerMsg::Quality { monitor, fps, bitrate_bps, scale_pct } => {
            let cookie = ctx.cookie;
            let q = QualityConfig { fps, bitrate_bps, scale_pct };
            let changed = {
                let mut guard = state.session.lock();
                let Some(s) = guard.as_mut() else { return };
                if s.cookie != cookie {
                    return;
                }
                let changed = s.quality.fps != fps
                    || s.quality.bitrate_bps != bitrate_bps
                    || s.quality.scale_pct != scale_pct
                    || s.active_monitor != monitor;
                s.quality = q.clone();
                s.active_monitor = monitor;
                changed
            };
            if changed {
                start_capture(state, cookie, q, monitor);
            }
        }
        PeerMsg::RequestKeyframe => {
            if let Some(s) = state.session.lock().as_ref() {
                if s.cookie == ctx.cookie {
                    s.keyframe_req.store(true, Ordering::SeqCst);
                }
            }
        }
        // ---- буфер обмена ----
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
        // ---- чат ----
        PeerMsg::Chat { text } => {
            state.emit(net::EV_CHAT, json!({ "text": text, "outgoing": false }));
        }
        // ---- файлы ----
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
        // ---- ФС ----
        PeerMsg::FsList { path } => {
            net::serve_fs_list(state, ctx, path);
        }
        PeerMsg::FsDownload { path } => {
            // Хост отправляет запрошенный файл зрителю.
            if let Err(e) = net::start_file_send(state, path.clone()) {
                state.emit_error(format!("Не удалось отправить «{path}»: {e}"));
            }
        }
        // ---- служебные ----
        PeerMsg::Ping { ts } => {
            let guard = state.session.lock();
            if let Some(s) = &*guard {
                if s.cookie == ctx.cookie {
                    s.send_json(state, &PeerMsg::Pong { ts });
                }
            }
        }
        PeerMsg::Pong { .. } => {}
        PeerMsg::SessionEnd { reason } => {
            state.end_session(&format!("Удалённая сторона: {reason}"), false);
        }
        PeerMsg::VideoConfig { .. } => {
            // Хост не принимает видео.
        }
        PeerMsg::CallHello | PeerMsg::CryptoSalt { .. } | PeerMsg::CallRequest { .. }
        | PeerMsg::CallReject { .. } | PeerMsg::CallAccept { .. } => {
            // Управляющие сообщения вызова ходят только открытым текстом.
        }
    }
}

fn send_input(state: &AppState, ctx: &SessionCtx, cmd: InputCmd) {
    let tx = {
        let guard = state.session.lock();
        guard
            .as_ref()
            .filter(|s| s.cookie == ctx.cookie)
            .and_then(|s| s.input_tx.clone())
    };
    if let Some(tx) = tx {
        let _ = tx.send(cmd);
    }
}

/// Команда мыши: нормализованные координаты -> глобальные ОС.
fn mouse_cmd(
    action: String,
    x: f64,
    y: f64,
    button: String,
    delta: f64,
    monitor: u8,
    monitors: &[MonitorInfo],
) -> InputCmd {
    let info = monitors
        .iter()
        .find(|m| m.index == monitor)
        .or_else(|| monitors.first());
    match action.as_str() {
        "move" => {
            let (gx, gy) = info
                .map(|m| crate::monitors::global_point(m, x, y))
                .unwrap_or((x, y));
            InputCmd::MouseMove { x: gx, y: gy }
        }
        "down" | "up" => InputCmd::MouseButton { button, down: action == "down" },
        "wheel" => {
            // deltaY > 0 (JS) = прокрутка вниз.
            InputCmd::Wheel { delta: -delta }
        }
        _ => InputCmd::MouseMove { x, y },
    }
}
