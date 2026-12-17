// RDeX Personal — логика интерфейса.
// Общение с Rust-бэкендом: window.__TAURI__.core.invoke + события.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

// ---------- состояние ----------
const $ = (id) => document.getElementById(id);

const state = {
  config: null,
  session: null,          // {peer_id, role, monitors, active_monitor, quality}
  relayConnected: false,
  knownDevices: [],       // {id}
  onlineIds: new Set(),
  decoder: null,
  decoderConfig: null,
  frameTs: 0,
  mousePending: null,
  mouseTimer: null,
  currentFsPath: "",
  pendingFileOffer: null,
  incomingCallVisible: false,
  qualityDebounce: null,
};

// ---------- утилиты ----------
function toast(msg, isError = true, ms = 4000) {
  const t = $("toast");
  t.textContent = msg;
  t.classList.toggle("info", !isError);
  t.classList.remove("hidden");
  clearTimeout(t._timer);
  t._timer = setTimeout(() => t.classList.add("hidden"), ms);
}

function fmtSize(bytes) {
  if (bytes < 1024) return `${bytes} Б`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} КБ`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1048576).toFixed(1)} МБ`;
  return `${(bytes / 1073741824).toFixed(2)} ГБ`;
}

function b64ToBytes(b64) {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function showView(name) {
  $("view-main").classList.toggle("hidden", name !== "main");
  $("view-session").classList.toggle("hidden", name !== "session");
}

// ---------- главный экран ----------
function renderMain() {
  const cfg = state.config;
  $("my-id").textContent = cfg.device_id;
  $("cfg-server").value = cfg.server_url;
  $("cfg-token").value = cfg.server_token;
  $("cfg-password").value = cfg.fixed_password;
  $("cfg-autoaccept").checked = cfg.auto_accept;
  $("cfg-clip").checked = cfg.clipboard_sync;
  $("cfg-autofiles").checked = cfg.auto_accept_files;
  document.querySelectorAll('input[name="access-mode"]').forEach((r) => {
    r.checked = r.value === cfg.access_mode;
  });
  renderAccessMode();
  renderDevices();
}

function renderAccessMode() {
  const mode = document.querySelector('input[name="access-mode"]:checked').value;
  $("field-password").style.display = mode === "password" ? "" : "none";
  $("field-autoaccept").style.display = mode === "password" ? "" : "none";
  $("access-hint").textContent =
    mode === "password"
      ? "Зритель вводит постоянный пароль. С включённым автоприёмом вы не видите запросов — доступ проверяется паролем."
      : "В режиме «Подтверждение + PIN» каждый вызов требует вашего клика «Разрешить», а зрителю нужно ввести одноразовый PIN, который вы увидите на экране.";
}

function loadDevices() {
  try {
    state.knownDevices = JSON.parse(localStorage.getItem("rd-devices") || "[]");
  } catch {
    state.knownDevices = [];
  }
}

function saveDevices() {
  localStorage.setItem("rd-devices", JSON.stringify(state.knownDevices.slice(0, 12)));
}

function rememberDevice(id) {
  if (!/^RD-/.test(id)) return;
  state.knownDevices = state.knownDevices.filter((d) => d !== id);
  state.knownDevices.unshift(id);
  saveDevices();
  renderDevices();
}

function renderDevices() {
  const wrap = $("known-devices");
  wrap.innerHTML = "";
  for (const id of state.knownDevices) {
    const row = document.createElement("div");
    row.className = "device-row";
    const dot = document.createElement("span");
    dot.className = "dot " + (state.onlineIds.has(id) ? "online" : "offline");
    const name = document.createElement("span");
    name.className = "dev-name";
    name.textContent = id;
    const del = document.createElement("span");
    del.className = "dev-del";
    del.textContent = "✕";
    del.title = "Удалить из списка";
    del.addEventListener("click", (e) => {
      e.stopPropagation();
      state.knownDevices = state.knownDevices.filter((d) => d !== id);
      saveDevices();
      renderDevices();
    });
    row.append(dot, name, del);
    row.addEventListener("click", () => {
      $("connect-id").value = id;
      $("connect-password").focus();
    });
    wrap.appendChild(row);
  }
}

async function refreshAutostart() {
  try {
    $("cfg-autostart").checked = await invoke("autostart_status");
  } catch {
    $("cfg-autostart").checked = false;
  }
}

async function refreshState() {
  try {
    const st = await invoke("get_state");
    state.config = st.config;
    state.session = st.session;
    state.relayConnected = st.relay_connected;
    renderMain();
    refreshAutostart();
    if (st.session) {
      enterSessionView(st.session);
    }
  } catch (e) {
    toast("Не удалось получить состояние: " + e);
  }
}

// ---------- события релея ----------
listen("relay_status", (e) => {
  const p = e.payload;
  if (p.status === "peers_changed") {
    if (p.event === "on") state.onlineIds.add(p.id);
    if (p.event === "off") state.onlineIds.delete(p.id);
    renderDevices();
    return;
  }
  const dot = $("relay-dot");
  const text = $("relay-text");
  dot.className = "dot " + (p.status === "online" ? "online" : p.status === "connecting" ? "connecting" : "offline");
  text.textContent = p.message || (p.status === "online" ? "Подключено к серверу" : "Не подключено");
  if (p.status === "online") {
    if (Array.isArray(p.online)) {
      state.onlineIds = new Set(p.online);
      renderDevices();
    }
    if (p.id && state.config && state.config.device_id !== p.id) {
      refreshState();
    }
  }
});





listen("error", (e) => {
  toast(e.payload.message || "Ошибка");
});


// ---------- входящий вызов (хост) ----------
listen("incoming_call", (e) => {
  const p = e.payload;
  $("incoming-msg").textContent = p.message || `Пользователь ${p.viewer_id} запрашивает доступ`;
  const pin = $("incoming-pin");
  if (p.pin) {
    pin.textContent = p.pin;
    pin.classList.remove("hidden");
  } else {
    pin.classList.add("hidden");
  }
  $("modal-incoming").classList.remove("hidden");
  state.incomingCallVisible = true;
});

$("btn-accept-call").addEventListener("click", async () => {
  $("modal-incoming").classList.add("hidden");
  state.incomingCallVisible = false;
  await invoke("accept_call");
});
$("btn-reject-call").addEventListener("click", async () => {
  $("modal-incoming").classList.add("hidden");
  state.incomingCallVisible = false;
  await invoke("reject_call");
});

// ---------- исходящий вызов (зритель) ----------
$("btn-connect").addEventListener("click", connectToPeer);
$("connect-id").addEventListener("keydown", (e) => { if (e.key === "Enter") connectToPeer(); });
$("connect-password").addEventListener("keydown", (e) => { if (e.key === "Enter") connectToPeer(); });

async function connectToPeer() {
  const id = $("connect-id").value.trim().toUpperCase();
  const password = $("connect-password").value;
  if (!/^RD-[A-Z0-9]{8}$/.test(id)) {
    toast("Введите ID в формате RD-XXXXXXXX");
    return;
  }
  if (!password) {
    toast("Введите пароль или PIN удалённого компьютера");
    return;
  }
  try {
    const channel = new window.__TAURI__.core.Channel();
    channel.onmessage = onVideoFrame;
    await invoke("connect_to", { id, password, onFrame: channel });
    rememberDevice(id);
    $("btn-connect").disabled = true;
    $("btn-connect").textContent = "Ожидание ответа…";
    setTimeout(() => {
      $("btn-connect").disabled = false;
      $("btn-connect").textContent = "Подключиться";
    }, 30000);
  } catch (e) {
    toast(String(e));
  }
}

listen("call_result", (e) => {
  const p = e.payload;
  $("btn-connect").disabled = false;
  $("btn-connect").textContent = "Подключиться";
  if (!p.ok) {
    toast("Подключение не удалось: " + (p.reason || "причина неизвестна"));
  }
});

listen("session_state", (e) => {
  const p = e.payload;
  if (p.state === "connected") {
    enterSessionView(p);
  } else if (p.state === "ended") {
    leaveSessionView();
    toast("Сессия завершена: " + (p.reason || ""), true, 5000);
  }
});

// ---------- сессия ----------
function enterSessionView(sess) {
  state.session = sess;
  showView("session");
  const isViewer = sess.role === "viewer";
  $("session-role").textContent = isViewer ? "Управление" : "Доступ";
  $("peer-id-label").textContent = sess.peer_id || "";
  $("viewer-controls").style.display = isViewer ? "" : "none";
  $("host-placeholder").classList.toggle("hidden", isViewer);
  $("screen").style.display = isViewer ? "" : "none";
  $("btn-fullscreen").style.display = isViewer ? "" : "none";

  // Мониторы.
  const sel = $("monitor-select");
  sel.innerHTML = "";
  const monitors = sess.monitors && sess.monitors.length ? sess.monitors : [{ index: 0, width_px: 0, height_px: 0 }];
  for (const m of monitors) {
    const opt = document.createElement("option");
    opt.value = m.index;
    opt.textContent = `Монитор ${m.index + 1} (${m.width_px}×${m.height_px})`;
    sel.appendChild(opt);
  }
  sel.value = String(sess.active_monitor || 0);

  // Качество.
  if (sess.quality) {
    $("quality-fps").value = String(sess.quality.fps);
    $("quality-bitrate").value = String(sess.quality.bitrate_bps);
    $("quality-scale").value = String(sess.quality.scale_pct);
  }

  $("files-hint").textContent = isViewer
    ? "Просмотр папок удалённого ПК + отправка файлов (сохранятся в «Загрузки/RDeX-Files» удалённой стороны)."
    : "Отправка файлов зрителю (сохранятся в «Загрузки/RDeX-Files»).";
  $("remote-fs").style.display = isViewer ? "" : "none";

  if (isViewer) {
    sendQuality(); // применяем выбранные настройки
  }
}

function leaveSessionView() {
  state.session = null;
  state.decoderConfig = null;
  if (state.decoder) {
    try { state.decoder.close(); } catch {}
    state.decoder = null;
  }
  const canvas = $("screen");
  canvas.getContext("2d").clearRect(0, 0, canvas.width, canvas.height);
  $("chat-log").innerHTML = "";
  $("transfers").innerHTML = "";
  $("chat-panel").classList.add("hidden");
  $("files-panel").classList.add("hidden");
  showView("main");
  refreshState();
}

$("btn-end").addEventListener("click", () => invoke("end_session"));

// Качество и монитор.
$("quality-fps").addEventListener("change", () => sendQuality());
$("quality-bitrate").addEventListener("change", () => sendQuality());
$("quality-scale").addEventListener("change", () => sendQuality());
$("monitor-select").addEventListener("change", () => sendQuality());
$("btn-keyframe").addEventListener("click", () => invoke("request_keyframe"));

function sendQuality() {
  if (!state.session || state.session.role !== "viewer") return;
  clearTimeout(state.qualityDebounce);
  state.qualityDebounce = setTimeout(() => {
    invoke("set_quality", {
      monitor: parseInt($("monitor-select").value, 10),
      fps: parseInt($("quality-fps").value, 10),
      bitrate_bps: parseInt($("quality-bitrate").value, 10),
      scale_pct: parseInt($("quality-scale").value, 10),
    }).catch((e) => toast(String(e)));
  }, 250);
}

// Видео-конфигурация декодера.
listen("video_config", (e) => {
  const p = e.payload;
  configureDecoder(p);
});

function configureDecoder(cfg) {
  const canvas = $("screen");
  canvas.width = cfg.width;
  canvas.height = cfg.height;
  if (state.decoder) {
    try { state.decoder.close(); } catch {}
    state.decoder = null;
  }
  if (!("VideoDecoder" in window)) {
    $("stream-msg").textContent =
      "Браузер в этой системе не поддерживает WebCodecs — обновите macOS/Windows.";
    $("stream-msg").classList.remove("hidden");
    return;
  }
  try {
    state.decoder = new VideoDecoder({
      output: (frame) => {
        const ctx = canvas.getContext("2d");
        ctx.drawImage(frame, 0, 0, canvas.width, canvas.height);
        frame.close();
      },
      error: (err) => {
        console.error("decoder:", err);
        $("stream-msg").textContent = "Ошибка декодера: " + err.message;
        $("stream-msg").classList.remove("hidden");
      },
    }, {
      codec: cfg.codec,
      description: b64ToBytes(cfg.avcc),
      optimizeForLatency: true,
    });
    state.frameTs = 0;
    $("stream-msg").classList.add("hidden");
  } catch (err) {
    $("stream-msg").textContent = "Не удалось создать декодер: " + err.message;
    $("stream-msg").classList.remove("hidden");
  }
}

// Бинарные кадры видео: [kind=1][monitor][flags][u32 len BE][data] — заголовок 7 байт.
let lastKeyframeReq = 0;
function maybeRequestKeyframe() {
  const now = Date.now();
  if (now - lastKeyframeReq > 2000) {
    lastKeyframeReq = now;
    invoke("request_keyframe").catch(() => {});
  }
}

function onVideoFrame(data) {
  if (!state.session || state.session.role !== "viewer") return;
  if (!(data instanceof ArrayBuffer) && !(data instanceof Uint8Array)) return;
  const buf = data instanceof Uint8Array ? data : new Uint8Array(data);
  if (buf.length < 8 || buf[0] !== 1) return;
  const keyframe = buf[2] === 1;
  const len = (buf[3] << 24) | (buf[4] << 16) | (buf[5] << 8) | buf[6];
  const chunk = buf.subarray(7, 7 + len);
  if (!state.decoder) return;
  if (state.decoder.state !== "configured") return;
  if (state.decoder.decodeQueueSize > 6 && !keyframe) {
    // Отстаём. Дельта-кадр без предыдущего испортит картинку до следующего
    // ключевого — пропускаем его и просим хост выдать ключевой быстрее.
    maybeRequestKeyframe();
    return;
  }
  try {
    state.decoder.decode(new EncodedVideoChunk({
      type: keyframe ? "key" : "delta",
      timestamp: state.frameTs++,
      data: chunk,
    }));
  } catch (err) {
    console.error("decode:", err);
  }
}

// ---------- ввод мыши/клавиатуры ----------
const canvas = $("screen");

function normalizedCoords(e) {
  const rect = canvas.getBoundingClientRect();
  const scale = Math.min(rect.width / canvas.width, rect.height / canvas.height);
  const drawW = canvas.width * scale;
  const drawH = canvas.height * scale;
  const offX = (rect.width - drawW) / 2;
  const offY = (rect.height - drawH) / 2;
  let x = (e.clientX - rect.left - offX) / drawW;
  let y = (e.clientY - rect.top - offY) / drawH;
  x = Math.max(0, Math.min(1, x));
  y = Math.max(0, Math.min(1, y));
  return { x, y };
}

function activeMonitor() {
  return parseInt($("monitor-select").value || "0", 10);
}

function queueMouseMove(x, y) {
  state.mousePending = { x, y };
  if (!state.mouseTimer) {
    state.mouseTimer = setTimeout(() => {
      state.mouseTimer = null;
      const p = state.mousePending;
      if (!p) return;
      invoke("send_mouse", {
        action: "move", x: p.x, y: p.y, button: "", delta: 0, monitor: activeMonitor(),
      }).catch(() => {});
    }, 25);
  }
}

canvas.addEventListener("mousemove", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  const { x, y } = normalizedCoords(e);
  queueMouseMove(x, y);
});

canvas.addEventListener("mousedown", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  e.preventDefault();
  const names = ["left", "middle", "right"];
  invoke("send_mouse", {
    action: "down", x: 0, y: 0, button: names[e.button] || "left", delta: 0, monitor: activeMonitor(),
  }).catch(() => {});
});

canvas.addEventListener("mouseup", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  const names = ["left", "middle", "right"];
  invoke("send_mouse", {
    action: "up", x: 0, y: 0, button: names[e.button] || "left", delta: 0, monitor: activeMonitor(),
  }).catch(() => {});
});

canvas.addEventListener("contextmenu", (e) => e.preventDefault());

canvas.addEventListener("wheel", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  e.preventDefault();
  invoke("send_mouse", {
    action: "wheel", x: 0, y: 0, button: "", delta: Math.max(-10, Math.min(10, e.deltaY / 100)), monitor: activeMonitor(),
  }).catch(() => {});
}, { passive: false });

// Клавиатура: перехватываем всё, кроме ввода в полях чата.
window.addEventListener("keydown", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  e.preventDefault();
  if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    invoke("send_unicode", { ch: e.key, down: true }).catch(() => {});
  } else {
    invoke("send_key", { code: e.code, down: true }).catch(() => {});
  }
});

window.addEventListener("keyup", (e) => {
  if (!state.session || state.session.role !== "viewer") return;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  e.preventDefault();
  if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    invoke("send_unicode", { ch: e.key, down: false }).catch(() => {});
  } else {
    invoke("send_key", { code: e.code, down: false }).catch(() => {});
  }
});

// ---------- полноэкранный режим ----------
$("btn-fullscreen").addEventListener("click", () => {
  const wrap = $("canvas-wrap");
  if (document.fullscreenElement) {
    document.exitFullscreen();
  } else {
    wrap.requestFullscreen().catch(() => {});
  }
});

// ---------- чат ----------
$("btn-chat").addEventListener("click", () => {
  $("chat-panel").classList.toggle("hidden");
  $("files-panel").classList.add("hidden");
  $("btn-chat").classList.remove("attention");
});
$("btn-files").addEventListener("click", () => {
  $("files-panel").classList.toggle("hidden");
  $("chat-panel").classList.add("hidden");
});
document.querySelectorAll("[data-close]").forEach((btn) => {
  btn.addEventListener("click", () => $(btn.dataset.close).classList.add("hidden"));
});

$("btn-chat-send").addEventListener("click", sendChatMessage);
$("chat-input").addEventListener("keydown", (e) => {
  if (e.key === "Enter") sendChatMessage();
});

async function sendChatMessage() {
  const input = $("chat-input");
  const text = input.value.trim();
  if (!text) return;
  input.value = "";
  try {
    await invoke("send_chat", { text });
  } catch (err) {
    toast(String(err));
  }
}

listen("chat_msg", (e) => {
  const p = e.payload;
  const log = $("chat-log");
  const bubble = document.createElement("div");
  bubble.className = "chat-bubble " + (p.outgoing ? "out" : "in");
  bubble.textContent = p.text;
  log.appendChild(bubble);
  log.scrollTop = log.scrollHeight;
  // Если панель чата закрыта — подсвечиваем кнопку, чтобы не пропустить
  // сообщение от удалённой стороны.
  if (p.outgoing === false && $("chat-panel").classList.contains("hidden")) {
    $("btn-chat").classList.add("attention");
  }
});

// ---------- задержка ----------
listen("latency", (e) => {
  const ms = e.payload.ms;
  $("latency").textContent = ms != null ? ` · ${ms} мс` : "";
});

// ---------- файлы ----------
$("btn-send-file").addEventListener("click", async () => {
  try {
    const id = await invoke("pick_and_send_file");
    if (id != null) toast("Файл отправляется…", false);
  } catch (e) {
    toast(String(e));
  }
});

listen("file_offer", (e) => {
  const p = e.payload;
  state.pendingFileOffer = p;
  $("file-offer-msg").textContent = `Пользователь ${p.peer_id} хочет отправить файл «${p.name}» (${fmtSize(p.size)}).`;
  $("modal-file").classList.remove("hidden");
});

$("btn-file-accept").addEventListener("click", async () => {
  $("modal-file").classList.add("hidden");
  const p = state.pendingFileOffer;
  if (!p) return;
  await invoke("answer_file", { transferId: p.transfer_id, accept: true });
  state.pendingFileOffer = null;
});
$("btn-file-reject").addEventListener("click", async () => {
  $("modal-file").classList.add("hidden");
  const p = state.pendingFileOffer;
  if (!p) return;
  await invoke("answer_file", { transferId: p.transfer_id, accept: false });
  state.pendingFileOffer = null;
});

listen("file_progress", (e) => {
  const p = e.payload;
  let row = document.getElementById(`tr-${p.transfer_id}-${p.direction}`);
  if (!row) {
    row = document.createElement("div");
    row.id = `tr-${p.transfer_id}-${p.direction}`;
    row.className = "transfer";
    const name = document.createElement("div");
    name.className = "t-name";
    const n1 = document.createElement("span");
    n1.textContent = `${p.direction === "send" ? "↑" : "↓"} ${p.name}`;
    const n2 = document.createElement("span");
    n2.className = "t-status muted";
    name.append(n1, n2);
    const bar = document.createElement("div");
    bar.className = "t-bar";
    const fill = document.createElement("div");
    fill.className = "t-fill";
    bar.appendChild(fill);
    row.append(name, bar);
    // Отмена для отправки.
    if (p.direction === "send") {
      const cancel = document.createElement("span");
      cancel.className = "t-cancel";
      cancel.textContent = "отменить";
      cancel.addEventListener("click", () => invoke("cancel_file", { transferId: p.transfer_id }));
      n1.appendChild(cancel);
    }
    $("transfers").appendChild(row);
    row._n2 = n2;
    row._fill = fill;
  }
  const pct = p.total ? Math.round((p.done / p.total) * 100) : 0;
  row._fill.style.width = pct + "%";
  row._n2.textContent = `${fmtSize(p.done)} / ${fmtSize(p.total)}`;
  if (p.finished) {
    row.classList.add("done");
    row._n2.textContent = p.direction === "recv" && p.path ? `готово: ${p.path}` : "готово";
  }
});

// ---------- удалённая файловая система ----------
$("btn-fs-open").addEventListener("click", () => fsOpen($("fs-path").value.trim()));
$("btn-fs-up").addEventListener("click", () => {
  const p = state.currentFsPath.replace(/\/+$/, "");
  const parent = p.split("/").slice(0, -1).join("/") || "/";
  fsOpen(parent);
});

function fsOpen(path) {
  if (!path) path = "/";
  invoke("fs_list_remote", { path }).catch((e) => toast(String(e)));
}

listen("fs_result", (e) => {
  const p = e.payload;
  if (p.error) {
    toast("ФС: " + p.error);
    return;
  }
  state.currentFsPath = p.path;
  $("fs-path").value = p.path;
  const list = $("fs-list");
  list.innerHTML = "";
  for (const entry of p.entries) {
    const row = document.createElement("div");
    row.className = "fs-row";
    const icon = document.createElement("span");
    icon.textContent = entry.is_dir ? "📁" : "📄";
    const name = document.createElement("span");
    name.className = "fs-name";
    name.textContent = entry.name;
    const size = document.createElement("span");
    size.className = "fs-size";
    size.textContent = entry.is_dir ? "" : fmtSize(entry.size);
    row.append(icon, name, size);
    if (!entry.is_dir) {
      const dl = document.createElement("span");
      dl.className = "fs-dl";
      dl.textContent = "скачать";
      dl.title = "Скачать на этот компьютер";
      dl.addEventListener("click", (ev) => {
        ev.stopPropagation();
        const full = (p.path.replace(/\/+$/, "") + "/" + entry.name);
        invoke("fs_download_remote", { path: full }).catch((err) => toast(String(err)));
        toast("Загрузка начата: " + entry.name, false);
      });
      row.appendChild(dl);
    }
    if (entry.is_dir) {
      row.addEventListener("click", () => fsOpen(p.path.replace(/\/+$/, "") + "/" + entry.name));
    }
    list.appendChild(row);
  }
});

// ---------- главный экран: кнопки ----------
$("btn-copy-id").addEventListener("click", async () => {
  const id = $("my-id").textContent;
  try {
    await navigator.clipboard.writeText(id);
    toast("ID скопирован: " + id, false);
  } catch {
    toast("Не удалось скопировать — скопируйте вручную");
  }
});
$("my-id").addEventListener("click", () => $("btn-copy-id").click());

// Двухшаговое подтверждение вместо window.confirm (в Tauri v2 confirm
// не показывает нативный диалог и молча возвращает false).
let regenArmed = false;
let regenTimer = null;
$("btn-regen-id").addEventListener("click", async () => {
  const btn = $("btn-regen-id");
  if (!regenArmed) {
    regenArmed = true;
    btn.textContent = "Точно? Кликните ещё раз";
    regenTimer = setTimeout(() => {
      regenArmed = false;
      btn.textContent = "Новый ID";
    }, 4000);
    return;
  }
  clearTimeout(regenTimer);
  regenArmed = false;
  btn.textContent = "Новый ID";
  try {
    const id = await invoke("regenerate_id");
    $("my-id").textContent = id;
    toast("Новый ID: " + id, false);
  } catch (e) {
    toast(String(e));
  }
});

document.querySelectorAll('input[name="access-mode"]').forEach((r) => {
  r.addEventListener("change", renderAccessMode);
});

$("btn-save").addEventListener("click", async () => {
  const mode = document.querySelector('input[name="access-mode"]:checked').value;
  const patch = {
    server_url: $("cfg-server").value.trim(),
    server_token: $("cfg-token").value,
    access_mode: mode,
    fixed_password: $("cfg-password").value,
    auto_accept: $("cfg-autoaccept").checked,
    clipboard_sync: $("cfg-clip").checked,
    auto_accept_files: $("cfg-autofiles").checked,
  };
  try {
    await invoke("save_config", { patch });
    const enable = $("cfg-autostart").checked;
    const current = await invoke("autostart_status");
    if (enable !== current) {
      await invoke("autostart_set", { enable });
    }
    await invoke("reconnect_relay");
    $("save-hint").textContent = "Сохранено. Переподключаемся к серверу…";
    setTimeout(() => ($("save-hint").textContent = ""), 3000);
    toast("Настройки сохранены", false);
    refreshState();
  } catch (e) {
    toast(String(e));
  }
});

// ---------- старт ----------
loadDevices();
refreshState();
