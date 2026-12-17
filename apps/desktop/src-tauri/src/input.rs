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
fn key_from_code(code: &str) -> Key {
    let mut chars = code.chars();
    match code {
        "Enter" | "NumpadEnter" => Key::Return,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "Space" => Key::Unicode(' '),
        "Delete" => Key::Delete,
        "Insert" => Key::Insert,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        "ControlLeft" | "ControlRight" => Key::Control,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "AltLeft" | "AltRight" => Key::Alt,
        "MetaLeft" | "MetaRight" => Key::Meta,
        "CapsLock" => Key::CapsLock,
        "ScrollLock" => Key::ScrollLock,
        "NumLock" => Key::Numlock,
        "PrintScreen" => Key::F13,
        "Pause" => Key::F15,
        "ContextMenu" => Key::Unicode('b'), // редко используется; заменяется ниже
        _ => {
            if let Some(rest) = code.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u8>() {
                    return f_key(n);
                }
            }
            if code.starts_with("Numpad") {
                if let Some(d) = code.chars().last() {
                    if d.is_ascii_digit() {
                        return Key::Unicode(d);
                    }
                }
                if code == "NumpadAdd" {
                    return Key::Unicode('+');
                }
                if code == "NumpadSubtract" {
                    return Key::Unicode('-');
                }
                if code == "NumpadMultiply" {
                    return Key::Unicode('*');
                }
                if code == "NumpadDivide" {
                    return Key::Unicode('/');
                }
                if code == "NumpadDecimal" {
                    return Key::Unicode('.');
                }
            }
            // Печатируемые символы верхнего ряда: Minus, Equal, BracketLeft, ...
            if code.len() == 1 {
                if let Some(c) = chars.next() {
                    return Key::Unicode(c);
                }
            }
            match code.as_bytes().first() {
                Some(b) => {
                    // "Digit7" -> '7', "KeyA" -> 'a'
                    let c = code
                        .chars()
                        .last()
                        .filter(|_| code.starts_with("Digit") || code.starts_with("Key"))
                        .map(|c| {
                            if code.starts_with("Key") {
                                c.to_ascii_lowercase()
                            } else {
                                c
                            }
                        });
                    match c {
                        Some(ch) => Key::Unicode(ch),
                        None => Key::Unicode(*b as char),
                    }
                }
                None => Key::Unicode(' '),
            }
        }
    }
}

fn f_key(n: u8) -> Key {
    match n {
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
        _ => Key::F12,
    }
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
                    enigo.key(key_from_code(&code), dir)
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
