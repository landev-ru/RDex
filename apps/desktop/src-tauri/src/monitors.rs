// RDeX Personal — список мониторов с координатами и масштабом.
//
// Нужен для корректного преобразования координат мыши:
//   viewer (нормализованные 0..1 по кадру) -> глобальные координаты ОС.
// Windows: физические пиксели виртуального рабочего стола (SetCursorPos).
// macOS:   логические точки (CGEvent), масштаб retina учитывается отдельно.

use crate::protocol::MonitorInfo;

/// Список мониторов в том же порядке, что scrap::Display::all().
pub fn enumerate() -> Vec<MonitorInfo> {
    #[cfg(target_os = "windows")]
    {
        windows_enumerate()
    }
    #[cfg(target_os = "macos")]
    {
        macos_enumerate()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Vec::new()
    }
}

// ---------------- Windows ----------------

#[cfg(target_os = "windows")]
fn windows_enumerate() -> Vec<MonitorInfo> {
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };

    // Процесс должен быть Per-Monitor DPI aware, чтобы координаты были
    // физическими пикселями (wry/tauri обычно уже включает это; вызов идемпотентен).
    unsafe {
        windows_dpi_aware();
    }

    struct Ctx {
        monitors: Vec<RECT>, // rcMonitor в порядке перечисления
    }

    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> LRESULT {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo) != 0 {
            ctx.monitors.push(info.monitorInfo.rcMonitor);
        }
        1 // продолжать перечисление
    }

    let mut ctx = Ctx { monitors: Vec::new() };
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(callback),
            &mut ctx as *mut Ctx as LPARAM,
        );
    }

    ctx.monitors
        .iter()
        .enumerate()
        .map(|(i, rc)| MonitorInfo {
            index: i as u8,
            width_px: (rc.right - rc.left).max(1) as u32,
            height_px: (rc.bottom - rc.top).max(1) as u32,
            origin_x: rc.left,
            origin_y: rc.top,
            scale: 1.0,
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn windows_dpi_aware() {
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    // Идемпотентно: если контекст уже установлен, вернёт 0 — игнорируем.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

// ---------------- macOS ----------------

#[cfg(target_os = "macos")]
fn macos_enumerate() -> Vec<MonitorInfo> {
    use core_graphics::display::{
        CGDisplay, CGGetActiveDisplayList,
    };

    const MAX_DISPLAYS: usize = 8;
    let mut ids = [0u32; MAX_DISPLAYS];
    let mut count: u32 = 0;
    unsafe {
        CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count);
    }

    (0..count as usize)
        .map(|i| {
            let d = CGDisplay::new(ids[i]);
            let bounds = d.bounds(); // точки (логические)
            let w_px = d.pixels_wide().max(1) as u32;
            let h_px = d.pixels_high().max(1) as u32;
            let w_pt = bounds.size.width.max(1.0);
            let h_pt = bounds.size.height.max(1.0);
            let scale = (w_px as f64 / w_pt).round().max(1.0);
            MonitorInfo {
                index: i as u8,
                width_px: w_px,
                height_px: h_px,
                origin_x: bounds.origin.x as i32,
                origin_y: bounds.origin.y as i32,
                scale,
            }
        })
        .collect()
}

/// Глобальные координаты курсора (в единицах ОС) по нормализованным координатам кадра.
pub fn global_point(m: &MonitorInfo, nx: f64, ny: f64) -> (f64, f64) {
    #[cfg(target_os = "windows")]
    {
        // Физические пиксели виртуального рабочего стола.
        (
            m.origin_x as f64 + nx * m.width_px as f64,
            m.origin_y as f64 + ny * m.height_px as f64,
        )
    }
    #[cfg(target_os = "macos")]
    {
        // Логические точки.
        let w_pt = m.width_px as f64 / m.scale;
        let h_pt = m.height_px as f64 / m.scale;
        (
            m.origin_x as f64 + nx * w_pt,
            m.origin_y as f64 + ny * h_pt,
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (m, nx, ny);
        (0.0, 0.0)
    }
}
