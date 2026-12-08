//! 屏幕工作区（work area）读取，以及"把窗口收进工作区"的**唯一**判据 —— T-FIX-224。

/// 期望尺寸（逻辑像素）：与 `.slint` 的 `preferred-width/height` 同步维护。
pub const PREFERRED: (f64, f64) = (1600.0, 920.0);

/// 最小尺寸（逻辑像素）：与 `.slint` 的 `min-width/min-height` 同步维护。
pub const MIN: (f64, f64) = (1200.0, 700.0);

/// 可用区域，**逻辑像素**，带原点（主屏工作区原点通常是 `(0, 0)`，
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    /// 区域左上角的 x（屏幕坐标）。
    pub x: f64,
    /// 区域左上角的 y（屏幕坐标）。
    pub y: f64,
    /// 可用宽度。
    pub width: f64,
    /// 可用高度。
    pub height: f64,
}

impl Area {
    /// 以 `(x, y)` 为原点的可用区域。
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 区域是否装得下给定尺寸（两个方向都不超；容忍半像素的折算零头）。
    #[must_use]
    pub fn fits(&self, size: (f64, f64)) -> bool {
        size.0 <= self.width + 0.5 && size.1 <= self.height + 0.5
    }

    /// 把 `size` 居中放进本区域时的左上角（放不下就贴左上）。
    #[must_use]
    pub fn center_for(&self, size: (f64, f64)) -> (f64, f64) {
        let x = self.x + ((self.width - size.0) / 2.0).max(0.0);
        let y = self.y + ((self.height - size.1) / 2.0).max(0.0);
        (x.floor(), y.floor())
    }
}

/// 同一块区域的**物理**像素形态（给恢复布局那条路用 —— 存下来的几何是物理像素）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalArea {
    /// 左上角 x（屏幕坐标，物理像素）。
    pub x: i32,
    /// 左上角 y。
    pub y: i32,
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
}

/// 读主屏**可用内容区**（逻辑像素，已扣非客户区）。
#[must_use]
pub fn primary_logical(ui_scale: f32) -> Option<Area> {
    let physical = client_area_physical()?;
    let scale = effective_scale(ui_scale);
    if !(scale.is_finite() && scale > 0.05) {
        return None;
    }
    Some(Area {
        x: f64::from(physical.x) / scale,
        y: f64::from(physical.y) / scale,
        width: f64::from(physical.width) / scale,
        height: f64::from(physical.height) / scale,
    })
}

/// 当前生效的窗口缩放比（物理像素 → 逻辑像素）。
#[must_use]
pub fn effective_scale_factor(ui_scale: f32) -> f64 {
    let scale = effective_scale(ui_scale);
    if scale.is_finite() && scale > 0.05 {
        scale
    } else {
        1.0
    }
}

/// 把**物理**内尺寸折成 Slint 的逻辑尺寸（`window-min-*` / `set_size` 的口径）。
#[must_use]
pub fn logical_size_for_physical(size: (u32, u32), ui_scale: f32) -> (f64, f64) {
    logical_size_at_scale(size, effective_scale_factor(ui_scale))
}

/// 纯函数：按**给定**缩放比把物理内尺寸折成逻辑尺寸。
#[must_use]
pub fn logical_size_at_scale(size: (u32, u32), scale: f64) -> (f64, f64) {
    let scale = if scale.is_finite() && scale > 0.05 {
        scale
    } else {
        1.0
    };
    (f64::from(size.0) / scale, f64::from(size.1) / scale)
}

/// 主屏**可用内容区**的物理像素形态 = 工作区 − 非客户区（边框 + 标题栏）。
#[must_use]
pub fn client_area_physical() -> Option<PhysicalArea> {
    let work = primary_work_area_physical()?;
    let (frame_w, frame_h) = frame_physical();
    let width = work.width.saturating_sub(frame_w);
    let height = work.height.saturating_sub(frame_h);
    if width == 0 || height == 0 {
        return None;
    }
    Some(PhysicalArea {
        width,
        height,
        ..work
    })
}

/// 把期望尺寸收进可用区域。
#[must_use]
pub fn fit_size(wanted: (f64, f64), min: (f64, f64), area: Area) -> (f64, f64) {
    let w = wanted.0.min(area.width).max(min.0).min(area.width).max(1.0);
    let h = wanted
        .1
        .min(area.height)
        .max(min.1)
        .min(area.height)
        .max(1.0);
    (w.floor(), h.floor())
}

/// [`PREFERRED`] 的便捷形态：装得下就原样返回 1600×920，装不下才收。
#[must_use]
pub fn fit_preferred(ui_scale: f32) -> Option<(f64, f64)> {
    let area = primary_logical(ui_scale)?;
    if area.fits(PREFERRED) {
        return Some(PREFERRED);
    }
    Some(fit_size(PREFERRED, MIN, area))
}

/// 恢复布局的几何按**物理**口径夹：尺寸不超可用区，位置推回区内。
#[must_use]
pub fn fit_physical_rect(
    size: (u32, u32),
    pos: (i32, i32),
    area: PhysicalArea,
) -> ((u32, u32), (i32, i32)) {
    if area.width == 0 || area.height == 0 {
        return (size, pos);
    }
    let w = size.0.min(area.width);
    let h = size.1.min(area.height);
    let max_x = i64::from(area.x) + i64::from(area.width) - i64::from(w);
    let max_y = i64::from(area.y) + i64::from(area.height) - i64::from(h);
    let x = i64::from(pos.0).clamp(i64::from(area.x), max_x.max(i64::from(area.x)));
    let y = i64::from(pos.1).clamp(i64::from(area.y), max_y.max(i64::from(area.y)));
    ((w, h), (x as i32, y as i32))
}

/// 主屏**整窗**工作区的物理像素（未扣非客户区）。
#[cfg(windows)]
fn primary_work_area_physical() -> Option<PhysicalArea> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` 是本次调用独占的栈上 `RECT`，`SPI_GETWORKAREA` 只写它
    // （第三个参数在文档里就是 `RECT*`），不持有指针、不与别的线程共享。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut rect as *mut RECT).cast::<core::ffi::c_void>(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(PhysicalArea {
        x: rect.left,
        y: rect.top,
        width: width as u32,
        height: height as u32,
    })
}

/// Windows 的缩放比：系统 DPI / 96。
#[cfg(windows)]
fn effective_scale(_ui_scale: f32) -> f64 {
    let dpi = system_dpi();
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

#[cfg(windows)]
fn system_dpi() -> u32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

    // SAFETY: 无参、无副作用、不碰任何指针。
    unsafe { GetDpiForSystem() }
}

/// Windows：非客户区（左右边框 + 标题栏 + 下边框 + **原生菜单条**）的物理尺寸。
#[cfg(windows)]
fn frame_physical() -> (u32, u32) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` 是本次调用独占的栈上 `RECT`，函数只往里写；样式与扩展样式
    // 都是常量，不持有指针、不跨线程。
    let ok =
        unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 1, 0, system_dpi()) };
    if ok == 0 {
        return (0, 0);
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w < 0 || h < 0 {
        return (0, 0);
    }
    (w as u32, h as u32)
}

/// macOS：`NSScreen.mainScreen.visibleFrame`。
#[cfg(target_os = "macos")]
fn primary_work_area_physical() -> Option<PhysicalArea> {
    let (w, h, backing) = macos_visible_frame()?;
    if !(backing.is_finite() && backing > 0.05) {
        return None;
    }
    let (w, h) = (w * backing, h * backing);
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
        return None;
    }
    Some(PhysicalArea {
        x: 0,
        y: 0,
        width: round_to_u32(w),
        height: round_to_u32(h),
    })
}

#[cfg(target_os = "macos")]
fn macos_visible_frame() -> Option<(f64, f64, f64)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    let frame = screen.visibleFrame();
    Some((
        frame.size.width,
        frame.size.height,
        screen.backingScaleFactor(),
    ))
}

/// macOS 的缩放比 = 主屏 backing scale（Retina 为 2.0，普通屏 1.0）。
#[cfg(target_os = "macos")]
fn effective_scale(_ui_scale: f32) -> f64 {
    macos_visible_frame()
        .map(|(_, _, backing)| backing)
        .filter(|backing| backing.is_finite() && *backing > 0.05)
        .unwrap_or(1.0)
}

/// macOS：非客户区按 0 处理（见模块文档"已知边界"）。
#[cfg(target_os = "macos")]
fn frame_physical() -> (u32, u32) {
    (0, 0)
}

/// Linux/X11：根窗口属性 `_NET_WORKAREA`。
#[cfg(target_os = "linux")]
fn primary_work_area_physical() -> Option<PhysicalArea> {
    use std::ffi::c_void;
    use std::os::raw::{c_long, c_ulong};
    use std::ptr;
    use x11_dl::xlib;

    let xlib = xlib::Xlib::open().ok()?;
    // SAFETY: 下面每个 Xlib 调用都按 EWMH 的用法传参；本轮申请的两块内存
    // （`display`、`prop`）在同一个 `unsafe` 块里配对释放（`XCloseDisplay` /
    // `XFree`），中途任何一条早退都先释放再返回。
    unsafe {
        let display = (xlib.XOpenDisplay)(ptr::null());
        if display.is_null() {
            return None;
        }
        let root = (xlib.XDefaultRootWindow)(display);
        let atom = (xlib.XInternAtom)(display, c"_NET_WORKAREA".as_ptr(), 0);
        if atom == 0 {
            (xlib.XCloseDisplay)(display);
            return None;
        }
        let mut actual_type: c_ulong = 0;
        let mut actual_format: i32 = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut prop: *mut u8 = ptr::null_mut();
        let status = (xlib.XGetWindowProperty)(
            display,
            root,
            atom,
            0,
            4,
            0,
            xlib::XA_CARDINAL,
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut prop,
        );
        let ok = status == 0 && !prop.is_null() && nitems >= 4 && actual_format == 32;
        let values = if ok {
            let values = prop.cast::<c_long>();
            Some((*values, *values.add(1), *values.add(2), *values.add(3)))
        } else {
            None
        };
        if !prop.is_null() {
            (xlib.XFree)(prop.cast::<c_void>());
        }
        (xlib.XCloseDisplay)(display);

        let (x, y, w, h) = values?;
        if w <= 0 || h <= 0 {
            return None;
        }
        Some(PhysicalArea {
            x: i32::try_from(x).unwrap_or(0),
            y: i32::try_from(y).unwrap_or(0),
            width: u32::try_from(w).unwrap_or(0),
            height: u32::try_from(h).unwrap_or(0),
        })
    }
}

/// Linux：`_NET_WORKAREA` 是根窗口像素 ⇒ 除以窗口缩放比折成逻辑像素。
#[cfg(target_os = "linux")]
fn effective_scale(ui_scale: f32) -> f64 {
    if ui_scale.is_finite() && ui_scale > 0.05 {
        f64::from(ui_scale)
    } else {
        1.0
    }
}

/// Linux：非客户区按 0 处理（见模块文档"已知边界"）。
#[cfg(target_os = "linux")]
fn frame_physical() -> (u32, u32) {
    (0, 0)
}

/// 没有实现平台读取的其余目标（BSD 等）：不收敛。
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn primary_work_area_physical() -> Option<PhysicalArea> {
    None
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn effective_scale(_ui_scale: f32) -> f64 {
    1.0
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn frame_physical() -> (u32, u32) {
    (0, 0)
}

#[cfg(target_os = "macos")]
fn round_to_u32(value: f64) -> u32 {
    value.round().clamp(1.0, f64::from(u32::MAX)) as u32
}
