// RDeX Personal — настройки приложения.
//
// Хранятся в JSON в каталоге данных приложения.
// Пароль доступа хранится локально на вашем компьютере (личное использование);
// по сети он никогда не передаётся — только доказательство (HMAC от ключа).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Адрес релей-сервера: wss://vpshost (порт 443) или ws://host:7333.
    pub server_url: String,
    /// Общий токен релея (если задан на сервере).
    pub server_token: String,
    /// ID этого устройства: "RD-" + 8 символов.
    pub device_id: String,
    /// Режим доступа: "password" — постоянный пароль, "confirm" — подтверждение с PIN.
    pub access_mode: String,
    /// Постоянный пароль (только для режима "password").
    pub fixed_password: String,
    /// Автоматически принимать вызовы с верным паролем (без окна подтверждения).
    pub auto_accept: bool,
    /// Качество по умолчанию при подключении К нам.
    pub quality: QualityConfig,
    /// Автоматически сохранять принимаемые файлы.
    pub auto_accept_files: bool,
    /// Синхронизировать буфер обмена в сессии.
    pub clipboard_sync: bool,
    /// Запускать свернуто (автозапуск).
    pub start_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QualityConfig {
    pub fps: u32,
    pub bitrate_bps: u32,
    /// Масштаб кадра в процентах: 100 / 75 / 50.
    pub scale_pct: u32,
}

impl Default for QualityConfig {
    fn default() -> Self {
        QualityConfig {
            fps: 30,
            bitrate_bps: 4_000_000,
            scale_pct: 100,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server_url: String::new(),
            server_token: String::new(),
            device_id: generate_device_id(),
            access_mode: "password".into(),
            fixed_password: String::new(),
            auto_accept: true,
            quality: QualityConfig::default(),
            auto_accept_files: true,
            clipboard_sync: true,
            start_hidden: false,
        }
    }
}

/// "RD-" + 8 случайных символов (без похожих 0/O, 1/I).
pub fn generate_device_id() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut id = String::from("RD-");
    let seed: [u8; 16] = rand::random();
    for i in 0..8 {
        id.push(ALPHABET[(seed[i] as usize) % ALPHABET.len()] as char);
    }
    id
}

impl Config {
    pub fn config_path(app_dir: &PathBuf) -> PathBuf {
        app_dir.join("config.json")
    }

    pub fn load(app_dir: &PathBuf) -> Config {
        let path = Self::config_path(app_dir);
        match fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self, app_dir: &PathBuf) -> Result<(), String> {
        let path = Self::config_path(app_dir);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let data = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, data).map_err(|e| e.to_string())?;
        // Файл содержит пароль доступа — ограничиваем права чтением
        // только для владельца (Unix; на Windows ACL по умолчанию уже
        // ограничивает файл профилем пользователя).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}
