// RDeX Personal — передача файлов и обзор удалённой ФС.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Каталог для принимаемых файлов по умолчанию.
pub fn default_receive_dir() -> PathBuf {
    let base = dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| std::env::temp_dir());
    base.join("RDeX-Files")
}

/// Каталог предлагаемый при отправке (домашняя папка).
pub fn default_send_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Debug)]
pub struct FsEntryOut {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Список содержимого каталога (для FsListResult).
pub fn list_dir(path: &str) -> Result<Vec<FsEntryOut>, String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err("путь не существует".into());
    }
    if p.is_file() {
        return Err("это файл, а не каталог".into());
    }
    let mut entries: Vec<FsEntryOut> = Vec::new();
    let rd = fs::read_dir(p).map_err(|e| format!("нет доступа: {e}"))?;
    for e in rd.flatten() {
        let meta = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let name = e.file_name().to_string_lossy().to_string();
        // Скрытые системные файлы пропускаем.
        if name.starts_with('.') {
            continue;
        }
        entries.push(FsEntryOut {
            name,
            is_dir: meta.is_dir(),
            size: meta.len(),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

/// Безопасное имя файла (без компонентов пути, без зарезервированных имён Windows).
pub fn sanitize_name(name: &str) -> String {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5",
        "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
        "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let bad = |c: char| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    let cleaned: String = name.chars().filter(|c| !bad(*c)).collect();
    let mut trimmed = cleaned.trim().to_string();
    // "CON", "report.txt" с базой "CON" и т.п. нельзя создавать на Windows.
    let stem = trimmed.split('.').next().unwrap_or("").to_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        trimmed = format!("_{trimmed}");
    }
    if trimmed.is_empty() || trimmed == ".." {
        "file.bin".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

/// Уникальный путь: если файл занят — добавляем (1), (2)...
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let base = dir.join(name);
    if !base.exists() {
        return base;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let ext = Path::new(name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..1000u32 {
        let candidate = dir.join(format!("{stem} ({i}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}{ext}", std::process::id()))
}

/// Приёмник файла: пишет .part, по завершении переименовывает.
pub struct FileReceiver {
    pub transfer_id: u32,
    pub name: String,
    pub size: u64,
    pub received: u64,
    path: PathBuf,
    part: PathBuf,
    file: Option<fs::File>,
}

impl FileReceiver {
    pub fn start(transfer_id: u32, name: &str, size: u64) -> Result<Self, String> {
        let dir = default_receive_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("не удалось создать каталог: {e}"))?;
        let path = unique_path(&dir, &sanitize_name(name));
        // Суффикс .part ДОБАВЛЯЕМ к имени (а не заменяем последний компонент):
        // иначе "a.tar.gz" и "a.tar.bz" обе превратились бы в один "a.tar.part".
        let part_name = format!(
            "{}.part",
            path.file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file.bin".into())
        );
        let part = dir.join(part_name);
        let file = fs::File::create(&part).map_err(|e| format!("не удалось создать файл: {e}"))?;
        Ok(FileReceiver {
            transfer_id,
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".into()),
            size,
            received: 0,
            path,
            part,
            file: Some(file),
        })
    }

    pub fn write_chunk(&mut self, offset: u64, data: &[u8]) -> Result<(), String> {
        use std::io::{Seek, SeekFrom, Write};
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| "приём файла уже завершён".to_string())?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek: {e}"))?;
        f.write_all(data).map_err(|e| format!("запись: {e}"))?;
        self.received += data.len() as u64;
        Ok(())
    }

    /// Завершить: закрыть файл, переименовать .part -> финальное имя.
    /// Возвращает путь к готовому файлу.
    pub fn finish(&mut self) -> Result<PathBuf, String> {
        use std::io::Write;
        if let Some(mut f) = self.file.take() {
            f.flush().map_err(|e| format!("flush: {e}"))?;
            f.sync_all().ok();
        }
        fs::rename(&self.part, &self.path).map_err(|e| format!("переименование: {e}"))?;
        Ok(self.path.clone())
    }

    pub fn abort(&mut self) {
        if let Some(f) = self.file.take() {
            drop(f);
        }
        let _ = fs::remove_file(&self.part);
    }
}

/// Ошибка-JSON для событий UI.
pub fn fs_error(path: &str, reason: String) -> serde_json::Value {
    json!({ "path": path, "error": reason })
}

/// Читатель локального файла для отправки.
pub fn open_send_file(path: &str) -> Result<(fs::File, u64, String), String> {
    let p = Path::new(path);
    if !p.is_file() {
        return Err("файл не найден".into());
    }
    let meta = fs::metadata(p).map_err(|e| e.to_string())?;
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file.bin".into());
    let f = fs::File::open(p).map_err(|e| format!("не удалось открыть: {e}"))?;
    Ok((f, meta.len(), name))
}
