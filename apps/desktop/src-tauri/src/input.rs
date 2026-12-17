// RDeX Personal — поток ввода мыши и клавиатуры (enigo).
//
// Отдельный поток владеет Enigo (не Send) и обрабатывает команды из канала.

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::mpsc;

#[derive(Debug, Clone)]
pub enum InputCmd {
    MouseMove { x: f64, y: f64 },
    MouseButton { button: String, down: bool },
    Wheel { delta: f64 },
    Key { code: String, down: bool },
    Unicode { ch: String, down: bool },
}

fn button_from(s: &str) -> Button {
    match s {
        "right" => Button::Right,
        "middle" => Button::Middle,
        _ => Button::Left,
    }
}

/// event.code (JS KeyboardEvent) -> enigo::Key.
///
/// Возвращает None для клавиш, которые enigo не умеет (ContextMenu,
/// медиа-клавиши и т.п.), и для неизвестных кодов: их безопаснее
/// игнорировать, чем «печатать» мусорный символ.
fn key_from_code(code: &str) -> Option<Key> {
    match code {
        "Enter" | "NumpadEnter" => Some(Key::Return),
        "Backspace" => Some(Key::Backspace),
        "Tab" => Some(Key::Tab),
        "Escape" => Some(Key::Escape),
        "Space" => Some(Key::Unicode(' ')),
        "Delete" => Some(Key::Delete),
        "Insert" => Some(Key::Insert),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "ArrowLeft" => Some(Key::LeftArrow),
        "ArrowRight" => Some(Key::RightArrow),
        "ArrowUp" => Some(Key::UpArrow),
        "ArrowDown" => Some(Key::DownArrow),
        "ControlLeft" | "ControlRight" => Some(Key::Control),
        "ShiftLeft" | "ShiftRight" => Some(Key::Shift),
        "AltLeft" | "AltRight" => Some(Key::Alt),
        "MetaLeft" | "MetaRight" => Some(Key::Meta),
        "CapsLock" => Some(Key::CapsLock),
        "ScrollLock" => Some(Key::ScrollLock),
        "NumLock" => Some(Key::Numlock),
        "PrintScreen" => Some(Key::F13),
        "Pause" => Some(Key::F15),

        // Печатируемые символы верхнего ряда (US-раскладка). Без модификаторов
        // обычные символы идут через Unicode-команду; этот путь важен для
        // сочетаний (например, Ctrl+S, Alt+T).
        "Backquote" => Some(Key::Unicode('`')),
        "Minus" => Some(Key::Unicode('-')),
        "Equal" => Some(Key::Unicode('=')),
        "BracketLeft" => Some(Key::Unicode('[')),
        "BracketRight" => Some(Key::Unicode(']')),
        "Backslash" => Some(Key::Unicode('\\')),
        "Semicolon" => Some(Key::Unicode(';')),
        "Quote" => Some(Key::Unicode('\'')),
        "Comma" => Some(Key::Unicode(',')),
        "Period" => Some(Key::Unicode('.')),
        "Slash" => Some(Key::Unicode('/')),
        "IntlBackslash" => Some(Key::Unicode('\\')),

        _ => {
            // F1..F19.
            if let Some(rest) = code.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u8>() {
                    return f_key(n);
                }
            }
            // Цифровой блок: Numpad0..9, NumpadAdd/Subtract/Multiply/Decimal.
            if code.starts_with("Numpad") {
                if let Some(d) = code.chars().last() {
                    if d.is_ascii_digit() {
                        return Some(Key::Unicode(d));
                    }
                }
                return match code {
                    "NumpadAdd" => Some(Key::Unicode('+')),
                    "NumpadSubtract" => Some(Key::Unicode('-')),
                    "NumpadMultiply" => Some(Key::Unicode('*')),
                    "NumpadDivide" => Some(Key::Unicode('/')),
                    "NumpadDecimal" => Some(Key::Unicode('.')),
                    _ => None,
                };
            }
            // "Digit7" -> '7', "KeyA" -> 'a'.
            if let Some(rest) = code.strip_prefix("Digit") {
                if let Some(c) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
                    return Some(Key::Unicode(c));
                }
            }
            if let Some(rest) = code.strip_prefix("Key") {
                if let Some(c) = rest.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                    return Some(Key::Unicode(c.to_ascii_lowercase()));
                }
            }
            // Неизвестный код (медиа-клавиши, ContextMenu, ...) — игнорируем.
            None
        }
    }
}

fn f_key(n: u8) -> Option<Key> {
    Some(match n {
        1 => Key::F1,
        2 => Key::F2,
        3 => Key::F3,
        4 => Key::F4,
        5 => Key::F5,
        6 => Key::F6,
        7 => Key::F7,
        8 => Key::F8,
        9 => Key::F9,
        10 => Key::F10,
        11 => Key::F11,
        12 => Key::F12,
        13 => Key::F13,
        14 => Key::F14,
        15 => Key::F15,
        16 => Key::F16,
        17 => Key::F17,
        18 => Key::F18,
        19 => Key::F19,
        _ => return None,
    })
}

/// Запустить поток ввода. Возвращает отправителя команд.
pub fn spawn_input_thread() -> mpsc::Sender<InputCmd> {
    let (tx, rx) = mpsc::channel::<InputCmd>();
    std::thread::spawn(move || {
        let mut enigo = match Enigo::new(&Settings::default()) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("Не удалось инициализировать ввод: {e}. Проверьте разрешения «Универсальный доступ» (macOS).");
                // Дренируем канал, чтобы отправители не блокировались.
                while rx.recv().is_ok() {}
                return;
            }
        };
        while let Ok(cmd) = rx.recv() {
            let r: Result<(), _> = match cmd {
                InputCmd::MouseMove { x, y } => enigo.move_mouse(x as i32, y as i32, Coordinate::Abs),
                InputCmd::MouseButton { button, down } => {
                    let dir = if down { Direction::Press } else { Direction::Release };
                    enigo.button(button_from(&button), dir)
                }
                InputCmd::Wheel { delta } => enigo.scroll(delta.round() as i32, Axis::Vertical),
                InputCmd::Key { code, down } => {
                    let dir = if down { Direction::Press } else { Direction::Release };
                    match key_from_code(&code) {
                        Some(k) => enigo.key(k, dir),
                        None => Ok(()), // неизвестная клавиша — пропускаем
                    }
                }
                InputCmd::Unicode { ch, down } => {
                    let dir = if down { Direction::Press } else { Direction::Release };
                    let Some(c) = ch.chars().next() else { continue };
                    enigo.key(Key::Unicode(c), dir)
                }
            };
            if let Err(e) = r {
                eprintln!("ошибка ввода: {e}");
            }
        }
    });
    tx
}
