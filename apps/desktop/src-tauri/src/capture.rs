// RDeX Personal — захват экрана (scrap) и конвертация BGRA -> I420.
//
// Capturer из scrap не Send, поэтому создаётся и живёт в одном потоке захвата.

use std::time::Duration;

/// Кадр в YUV420 (планарный I420).
pub struct YuvFrame {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl YuvFrame {
    pub fn new(width: usize, height: usize) -> Self {
        let (w, h) = (width, height);
        YuvFrame {
            width: w,
            height: h,
            y: vec![16; w * h],
            u: vec![128; ((w + 1) / 2) * ((h + 1) / 2)],
            v: vec![128; ((w + 1) / 2) * ((h + 1) / 2)],
        }
    }
}

// Реализация YUVSource для прямого использования в openh264.
impl openh264::formats::YUVSource for YuvFrame {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (
            self.width,
            (self.width + 1) / 2,
            (self.width + 1) / 2,
        )
    }
    fn y(&self) -> &[u8] {
        &self.y
    }
    fn u(&self) -> &[u8] {
        &self.u
    }
    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// BGRA (scrap) -> I420 с масштабированием nearest-neighbor.
/// dst_scale: 100 = 1:1, 75, 50 ...
pub fn bgra_to_i420(bgra: &[u8], src_w: usize, src_h: usize, scale_pct: u32) -> YuvFrame {
    let denom = 100u64;
    let dst_w = (((src_w as u64) * scale_pct as u64 + denom - 1) / denom) as usize & !1;
    let dst_h = (((src_h as u64) * scale_pct as u64 + denom - 1) / denom) as usize & !1;
    let dst_w = dst_w.max(2);
    let dst_h = dst_h.max(2);

    let mut out = YuvFrame::new(dst_w, dst_h);
    let x_ratio = (src_w << 16) / dst_w;
    let y_ratio = (src_h << 16) / dst_h;

    // Плоскость Y — параллельно по строкам.
    let y_rows = out
        .y
        .chunks_mut(dst_w)
        .enumerate()
        .collect::<Vec<_>>();
    rayon::scope(|s| {
        for (sy, row) in y_rows {
            s.spawn(move |_| {
                let src_y = (sy * y_ratio) >> 16;
                let src_row = &bgra[src_y * src_w * 4..(src_y + 1) * src_w * 4];
                for dx in 0..dst_w {
                    let sx = ((dx * x_ratio) >> 16) as usize;
                    let b = src_row[sx * 4] as i32;
                    let g = src_row[sx * 4 + 1] as i32;
                    let r = src_row[sx * 4 + 2] as i32;
                    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                    row[dx] = y.clamp(0, 255) as u8;
                }
            });
        }
    });

    // Плоскости U/V (субдискретизация 2x2).
    let uv_w = (dst_w + 1) / 2;
    let uv_h = (dst_h + 1) / 2;
    for dy in 0..uv_h {
        let sy = (dy * 2 * y_ratio) >> 16;
        let sy2 = (((dy * 2 + 1) * y_ratio) >> 16).min(src_h - 1);
        for dx in 0..uv_w {
            let sx = ((dx * 2 * x_ratio) >> 16) as usize;
            let sx2 = (((dx * 2 + 1) * x_ratio) >> 16 as u32).min(src_w - 1) as usize;

            let px = |row: usize, col: usize| -> (i32, i32, i32) {
                let off = (row * src_w + col) * 4;
                (bgra[off] as i32, bgra[off + 1] as i32, bgra[off + 2] as i32)
            };
            let (b1, g1, r1) = px(sy, sx);
            let (b2, g2, r2) = px(sy, sx2);
            let (b3, g3, r3) = px(sy2, sx);
            let (b4, g4, r4) = px(sy2, sx2);
            let (b, g, r) = (
                (b1 + b2 + b3 + b4) / 4,
                (g1 + g2 + g3 + g4) / 4,
                (r1 + r2 + r3 + r4) / 4,
            );
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            let idx = dy * uv_w + dx;
            out.u[idx] = u.clamp(0, 255) as u8;
            out.v[idx] = v.clamp(0, 255) as u8;
        }
    }

    out
}

/// Создать захватчик для конкретного монитора (по индексу в scrap::Display::all()).
pub struct CaptureHandle {
    pub capturer: scrap::Capturer,
    pub width: usize,
    pub height: usize,
}

pub fn open_capturer(monitor_index: usize) -> Result<CaptureHandle, String> {
    let displays = scrap::Display::all()
        .map_err(|e| format!("не удалось получить список мониторов: {e} (проверьте разрешение «Запись экрана» на macOS)"))?;
    if displays.is_empty() {
        return Err("мониторы не найдены".into());
    }
    let idx = monitor_index.min(displays.len() - 1);
    let display = displays.into_iter().nth(idx).unwrap();
    let (w, h) = (display.width(), display.height());
    let capturer = scrap::Capturer::new(display)
        .map_err(|e| format!("не удалось начать захват: {e}"))?;
    Ok(CaptureHandle {
        capturer,
        width: w,
        height: h,
    })
}

/// Получить кадр (BGRA, derefs в &[u8]). Блокируется до появления нового кадра.
/// Возвращаемый Frame заимствует capturer до конца его использования.
pub fn grab_frame<'a>(cap: &'a mut CaptureHandle) -> Result<scrap::Frame<'a>, String> {
    match cap.capturer.frame() {
        Ok(frame) => Ok(frame),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            // Нет нового кадра — немного подождём.
            std::thread::sleep(Duration::from_millis(8));
            Err("кадр ещё не готов".into())
        }
        Err(e) => Err(format!("ошибка захвата: {e}")),
    }
}
