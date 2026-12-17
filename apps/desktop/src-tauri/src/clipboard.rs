// RDeX Personal — синхронизация буфера обмена (arboard).
//
// Поток владеет буфером, раз в 800 мс проверяет изменения и рассылает их;
// принимает команды установки текста (от удалённой стороны).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum ClipCmd {
    SetText(String),
    Stop,
}

/// Запустить воркер буфера обмена.
/// on_change — колбэк при локальном изменении (для отправки удалённой стороне).
pub fn spawn_clipboard_worker(on_change: impl Fn(String) + Send + 'static) -> mpsc::Sender<ClipCmd> {
    let (tx, rx) = mpsc::channel::<ClipCmd>();
    std::thread::spawn(move || {
        let mut clip = match arboard::Clipboard::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("буфер обмена недоступен: {e}");
                while rx.recv().is_ok() {}
                return;
            }
        };
        let mut last_hash: u64 = 0;
        loop {
            // 1) Команды без ожидания, затем короткий сон-опрос.
            let mut stop = false;
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    ClipCmd::SetText(t) => {
                        let h = text_hash(&t);
                        last_hash = h; // не ретранслируем обратно
                        let _ = clip.set_text(&t);
                    }
                    ClipCmd::Stop => {
                        stop = true;
                        break;
                    }
                }
            }
            if stop {
                return;
            }
            // 2) Опрос локального буфера.
            if let Ok(t) = clip.get_text() {
                if !t.is_empty() {
                    let h = text_hash(&t);
                    if h != last_hash {
                        last_hash = h;
                        on_change(t);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(800));
        }
    });
    tx
}

pub fn text_hash(t: &str) -> u64 {
    let mut h = DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}
