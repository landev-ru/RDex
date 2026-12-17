// RDeX Personal — общие типы протокола между узлами.
//
// Всё, что ходит между двумя приложениями через релей:
//  * PeerJson — управляющие JSON-сообщения (внутри конверта relay "route").
//  * Бинарные кадры: [u8 тип][u8 монитор][полезная нагрузка].
//
// Управляющие JSON и бинарные кадры шифруются AES-256-GCM (см. crypto.rs),
// релей видит только шифротекст.

use serde::{Deserialize, Serialize};

/// Управляющее сообщение между пирами (шифруется, передаётся как JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerMsg {
    // --- установка сессии ---
    /// Зритель -> Хост: начало вызова (открытое, до шифрования).
    CallHello,
    /// Хост -> Зритель: соль для вывода ключа (открытое).
    CryptoSalt { salt: String },
    /// Зритель -> Хост: запрос вызова (открытое, с доказательством пароля).
    CallRequest { proof: String, viewer_id: String },
    /// Хост -> Зритель: вызов отклонён (открытое).
    CallReject { reason: String },
    /// Хост -> Зритель: вызов принят, параметры видео (открытое).
    CallAccept {
        monitors: Vec<MonitorInfo>,
        #[serde(default)]
        active_monitor: u8,
        width: u32,
        height: u32,
    },
    /// Хост -> Зритель: параметры видеодекодера (шифрованное, перед первым кадром).
    VideoConfig {
        width: u32,
        height: u32,
        /// base64(avcC) для WebCodecs (SPS/PPS).
        avcc: String,
        codec: String,
    },

    // --- видео ---
    /// Зритель -> Хост: выбрать монитор / качество.
    Quality {
        monitor: u8,
        fps: u32,
        bitrate_bps: u32,
        scale_pct: u32,
    },
    /// Зритель -> Хост: запросить ключевой кадр.
    RequestKeyframe,

    // --- ввод ---
    Mouse {
        action: String, // move | down | up | wheel
        x: f64,
        y: f64,
        #[serde(default)]
        button: String, // left | right | middle
        #[serde(default)]
        delta: f64,
        monitor: u8,
    },
    Key {
        code: String,
        down: bool,
    },
    Unicode {
        ch: String,
        down: bool,
    },

    // --- буфер обмена ---
    Clipboard { text: String },

    // --- чат ---
    Chat { text: String },

    // --- файлы ---
    FileOffer {
        transfer_id: u32,
        name: String,
        size: u64,
    },
    FileAccept { transfer_id: u32 },
    FileReject { transfer_id: u32 },
    FileDone { transfer_id: u32 },
    FileAborted { transfer_id: u32, reason: String },

    // --- удалённая файловая система ---
    FsList { path: String },
    FsListResult {
        path: String,
        entries: Vec<FsEntry>,
        /// Ошибка листинга (None — каталог прочитан успешно).
        #[serde(default)]
        error: Option<String>,
    },
    /// Зритель -> Хост: скачать файл (хост отправляет его как FileOffer).
    FsDownload { path: String },

    // --- служебные ---
    Ping { ts: u64 },
    Pong { ts: u64 },
    SessionEnd { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: u8,
    pub width_px: u32,
    pub height_px: u32,
    /// Глобальные координаты левого верхнего угла (в физических пикселях Windows / точках macOS).
    pub origin_x: i32,
    pub origin_y: i32,
    /// Масштаб (retina): физические пиксели / логические точки. На Windows = 1.
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Типы бинарных кадров (после расшифровки).
pub const BIN_VIDEO: u8 = 1;
pub const BIN_FILE_CHUNK: u8 = 2;

/// Видео-кадр: [тип=1][монитор][flags][u32 len][h264 annexb]
pub fn pack_video(monitor: u8, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 8);
    out.push(BIN_VIDEO);
    out.push(monitor);
    out.push(if keyframe { 1 } else { 0 });
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// Разбор бинарного видео-кадра.
pub fn unpack_video(bin: &[u8]) -> Option<(u8, bool, &[u8])> {
    if bin.len() < 7 || bin[0] != BIN_VIDEO {
        return None;
    }
    let monitor = bin[1];
    let keyframe = bin[2] == 1;
    let len = u32::from_be_bytes([bin[3], bin[4], bin[5], bin[6]]) as usize;
    if bin.len() < 7 + len {
        return None;
    }
    Some((monitor, keyframe, &bin[7..7 + len]))
}

/// Кусок файла: [тип=2][монитор=0][u32 transfer_id][u64 offset][данные]
pub fn pack_file_chunk(transfer_id: u32, offset: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    out.push(BIN_FILE_CHUNK);
    out.push(0);
    out.extend_from_slice(&transfer_id.to_be_bytes());
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// Разбор куска файла.
pub fn unpack_file_chunk(bin: &[u8]) -> Option<(u32, u64, &[u8])> {
    if bin.len() < 14 || bin[0] != BIN_FILE_CHUNK {
        return None;
    }
    let id = u32::from_be_bytes([bin[2], bin[3], bin[4], bin[5]]);
    let off = u64::from_be_bytes([
        bin[6], bin[7], bin[8], bin[9], bin[10], bin[11], bin[12], bin[13],
    ]);
    Some((id, off, &bin[14..]))
}
