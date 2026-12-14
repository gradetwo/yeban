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
    let physical = client_area_physical(ui_scale)?;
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
///
/// `ui_scale` 是窗口当前缩放比（Slint `window.scale_factor()`）：非客户区
/// 按**窗口所在显示器**的 DPI 量，混合 DPI 下不会拿系统 DPI 去量别的屏
/// （T-FIX-2019215 F-02）。
#[must_use]
pub fn client_area_physical(ui_scale: f32) -> Option<PhysicalArea> {
    let work = primary_work_area_physical()?;
    let (frame_w, frame_h) = frame_physical_for(ui_scale);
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

/// 纯函数：[`PREFERRED`] 收进给定区域——装得下就原样 1600×920，装不下才按 [`MIN`] 收。
#[must_use]
pub fn fit_preferred_in(area: Area) -> (f64, f64) {
    if area.fits(PREFERRED) {
        return PREFERRED;
    }
    fit_size(PREFERRED, MIN, area)
}

/// [`PREFERRED`] 的便捷形态：装得下就原样返回 1600×920，装不下才收。
#[must_use]
pub fn fit_preferred(ui_scale: f32) -> Option<(f64, f64)> {
    Some(fit_preferred_in(primary_logical(ui_scale)?))
}

/// 「设置 → 恢复默认布局」的落点计划（T-FIX-2019329），**逻辑像素**。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResetPlacement {
    /// 逻辑宽高（与启动收拢同口径）。
    pub size: (f64, f64),
    /// 逻辑左上角：主屏工作区居中；`None` = 拿不到工作区，位置无从重置（调用方响亮告警）。
    pub pos: Option<(f64, f64)>,
    /// 是否读到了主屏工作区。
    pub area_found: bool,
}

/// 纯函数：给定主屏工作区（`None` = 拿不到）算重置后的落点。
#[must_use]
pub fn reset_placement_in(area: Option<Area>) -> ResetPlacement {
    let Some(area) = area else {
        return ResetPlacement {
            size: PREFERRED,
            pos: None,
            area_found: false,
        };
    };
    let size = fit_preferred_in(area);
    ResetPlacement {
        size,
        pos: Some(area.center_for(size)),
        area_found: true,
    }
}

/// 读主屏工作区后算重置落点。
#[must_use]
pub fn plan_reset_placement(ui_scale: f32) -> ResetPlacement {
    reset_placement_in(primary_logical(ui_scale))
}

/// 恢复布局的落点计划（T-FIX-2019200），**逻辑像素**，可直接喂给
/// `Window::set_size` / `Window::set_position`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestoredPlacement {
    /// 逻辑宽高。
    pub size: (f64, f64),
    /// 逻辑左上角。
    pub pos: (f64, f64),
    /// 是否找到了保存位置所在显示器的**可用内容区**（物理，已扣非客户区）。
    /// `false` = 该平台/该情形拿不到显示器信息 ⇒ 位置原样保留（不夹回主屏）。
    pub area_found: bool,
    /// 尺寸或位置是否被收过。
    pub clamped: bool,
}

/// 恢复几何时该拿哪块区域夹取（T-FIX-2019272 F3）—— 最大化与非最大化
/// **共用**这一处判定，不再各写一份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreArea {
    /// 拿去夹取的区域（物理，已扣非客户区）；`None` = 不夹。
    pub area: Option<PhysicalArea>,
    /// 保存矩形不落在**任何**显示器工作区（副屏拔除、换机、跨屏分辨率为负等）。
    pub off_screen: bool,
}

/// 纯函数：保存矩形所在显示器的可用区 `found` 缺失时怎么办。
///
/// - 找到 ⇒ 就用它（副屏的负坐标因此留在副屏）。
/// - 找不到且窗口是**最大化**态 ⇒ 回落到主屏可用区 `primary`：最大化几何
///   交给窗口管理器定，而 WM 会按落点挑屏，落点留在已拔除的副屏上就会把
///   窗口最大化到不存在的屏幕（肉眼无窗口、无任何提示），所以必须先回落。
/// - 找不到且窗口非最大化 ⇒ 不夹、原坐标恢复（T-FIX-2019200 的既定口径，
///   绝不把副屏坐标推回主屏），由调用方响亮记日志。
#[must_use]
pub fn resolve_restore_area(
    found: Option<PhysicalArea>,
    primary: Option<PhysicalArea>,
    maximized: bool,
) -> RestoreArea {
    match found {
        Some(area) => RestoreArea {
            area: Some(area),
            off_screen: false,
        },
        None => RestoreArea {
            area: if maximized { primary } else { None },
            off_screen: true,
        },
    }
}

/// 纯函数：把**保存的**物理几何折成恢复时的逻辑几何。
///
/// - 尺寸除以**保存时**的缩放比 ⇒ 显示器 DPI 变了，窗口的逻辑大小不变；
///   保存时没有缩放比（旧设置文件）才退回当前缩放比（调用方响亮记日志）。
/// - 位置除以**当前**缩放比：Slint 再乘回去，绝对物理落点不变（多显示器
///   时副屏的负坐标因此能原样恢复）。
/// - `area` 是保存位置所在显示器的可用内容区（物理）；给了才夹，且夹的
///   范围就是那块屏 ⇒ 副屏上的窗口不会被推回主屏。
/// - 有工作区时恢复尺寸不低于 [`MIN`]：保存几何折出的逻辑尺寸更小（例如
///   800×600 物理 @150% ⇒ 约 533×400 逻辑）就抬到 `MIN`；工作区本身装不下
///   `MIN` 时下限以工作区逻辑尺寸为准，绝不超界（T-FIX-2019591）。无工作区
///   时不抬、不夹，尺寸与位置原样保留。
#[must_use]
pub fn plan_restored_placement(
    saved_size: (u32, u32),
    saved_pos: (i32, i32),
    saved_scale: Option<f32>,
    current_scale: f64,
    area: Option<PhysicalArea>,
) -> RestoredPlacement {
    let current = sane_scale(current_scale);
    let saved = saved_scale.map(f64::from).map_or(current, sane_scale);
    let mut size = (
        f64::from(saved_size.0) / saved,
        f64::from(saved_size.1) / saved,
    );
    let mut pos = (
        f64::from(saved_pos.0) / current,
        f64::from(saved_pos.1) / current,
    );
    let Some(area) = area.filter(|area| area.width > 0 && area.height > 0) else {
        return RestoredPlacement {
            size,
            pos,
            area_found: false,
            clamped: false,
        };
    };
    let logical = Area {
        x: f64::from(area.x) / current,
        y: f64::from(area.y) / current,
        width: f64::from(area.width) / current,
        height: f64::from(area.height) / current,
    };
    let before = (size, pos);
    // 恢复尺寸下限：min(MIN, 工作区逻辑尺寸)——小尺寸抬到 MIN，工作区
    // 装不下 MIN 时以工作区为准不超界（T-FIX-2019591）。
    let floor = (MIN.0.min(logical.width), MIN.1.min(logical.height));
    size = (
        size.0.min(logical.width).max(floor.0),
        size.1.min(logical.height).max(floor.1),
    );
    pos = (
        pos.0.clamp(
            logical.x,
            (logical.x + logical.width - size.0).max(logical.x),
        ),
        pos.1.clamp(
            logical.y,
            (logical.y + logical.height - size.1).max(logical.y),
        ),
    );
    RestoredPlacement {
        size,
        pos,
        area_found: true,
        clamped: size != before.0 || pos != before.1,
    }
}

/// 把逻辑几何折回**物理**像素（写回设置时用，与 [`plan_restored_placement`]
/// 的除法互为逆运算）。
#[must_use]
pub fn physical_rect_from_logical(
    size: (f64, f64),
    pos: (f64, f64),
    scale: f64,
) -> ((u32, u32), (i32, i32)) {
    let scale = sane_scale(scale);
    let to_physical = |value: f64| (value * scale).round();
    let width = round_to_u32(to_physical(size.0));
    let height = round_to_u32(to_physical(size.1));
    let clamp_i32 = |value: f64| {
        value
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
            .round() as i32
    };
    (
        (width, height),
        (clamp_i32(to_physical(pos.0)), clamp_i32(to_physical(pos.1))),
    )
}

fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.05 {
        scale
    } else {
        1.0
    }
}

/// 保存位置所在显示器（Windows、macOS）/桌面（X11）的可用内容区（物理）。
///
/// `pos` / `size` 是**保存的**物理矩形：Windows 用 `MonitorFromRect` +
/// `MONITOR_DEFAULTTONEAREST`、macOS 枚举 `NSScreen::screens` 后取所在
/// （或最近）那块屏 —— 两条腿都按「所在屏优先、离屏退到最近屏」对齐；
/// X11 的 `_NET_WORKAREA` 是桌面级一整块，保存矩形与它**完全不相交**时
/// 返回 `None` ⇒ 调用方原样保留位置并响亮记日志，绝不把副屏坐标夹回主屏。
#[must_use]
pub fn client_area_for(pos: (i32, i32), size: (u32, u32), ui_scale: f32) -> Option<PhysicalArea> {
    let work = work_area_around(pos, size)?;
    let (frame_w, frame_h) = frame_physical_for(ui_scale);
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

/// 保存矩形与给定区域是否有交集（半开区间；零尺寸不算）。
#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
fn intersects(area: PhysicalArea, pos: (i32, i32), size: (u32, u32)) -> bool {
    if size.0 == 0 || size.1 == 0 || area.width == 0 || area.height == 0 {
        return false;
    }
    let area_right = i64::from(area.x) + i64::from(area.width);
    let area_bottom = i64::from(area.y) + i64::from(area.height);
    let right = i64::from(pos.0) + i64::from(size.0);
    let bottom = i64::from(pos.1) + i64::from(size.1);
    i64::from(pos.0) < area_right
        && i64::from(area.x) < right
        && i64::from(pos.1) < area_bottom
        && i64::from(area.y) < bottom
}

/// 单屏/桌面级平台（X11）：只在保存矩形与那块区域相交时认账。
#[cfg(target_os = "linux")]
fn single_area_around(
    area: Option<PhysicalArea>,
    pos: (i32, i32),
    size: (u32, u32),
) -> Option<PhysicalArea> {
    area.filter(|area| intersects(*area, pos, size))
}

/// 保存矩形与区域的重叠面积（半开区间，i64 防溢）。
#[cfg(any(target_os = "macos", test))]
fn overlap_area(area: PhysicalArea, pos: (i32, i32), size: (u32, u32)) -> i64 {
    let right = i64::from(pos.0) + i64::from(size.0);
    let bottom = i64::from(pos.1) + i64::from(size.1);
    let area_right = i64::from(area.x) + i64::from(area.width);
    let area_bottom = i64::from(area.y) + i64::from(area.height);
    let w = right.min(area_right) - i64::from(pos.0).max(i64::from(area.x));
    let h = bottom.min(area_bottom) - i64::from(pos.1).max(i64::from(area.y));
    if w <= 0 || h <= 0 { 0 } else { w * h }
}

/// 保存矩形到区域的距离平方（一维间隙的平方和；有重叠则 0）。
#[cfg(any(target_os = "macos", test))]
fn gap_squared(area: PhysicalArea, pos: (i32, i32), size: (u32, u32)) -> i128 {
    let gap = |start: i32, len: u32, area_start: i32, area_len: u32| -> i128 {
        let end = i128::from(start) + i128::from(len);
        let area_end = i128::from(area_start) + i128::from(area_len);
        let after = i128::from(area_start) - end;
        let before = i128::from(start) - area_end;
        after.max(before).max(0)
    };
    let dx = gap(pos.0, size.0, area.x, area.width);
    let dy = gap(pos.1, size.1, area.y, area.height);
    dx * dx + dy * dy
}

/// 多屏（macOS）：保存矩形**所在**的那块屏；完全离屏时退到**最近**的屏
/// （与 Windows `MONITOR_DEFAULTTONEAREST` 同口径）。相等时取靠前的屏，
/// 结果稳定。空列表 ⇒ `None`（调用方响亮记日志）。
#[cfg(any(target_os = "macos", test))]
fn screen_index_around(areas: &[PhysicalArea], pos: (i32, i32), size: (u32, u32)) -> Option<usize> {
    let mut best_inside: Option<(usize, i64)> = None;
    for (index, area) in areas.iter().enumerate() {
        let overlap = overlap_area(*area, pos, size);
        if overlap > 0 && best_inside.is_none_or(|(_, best)| overlap > best) {
            best_inside = Some((index, overlap));
        }
    }
    if let Some((index, _)) = best_inside {
        return Some(index);
    }
    let mut best_outside: Option<(usize, i128)> = None;
    for (index, area) in areas.iter().enumerate() {
        let gap = gap_squared(*area, pos, size);
        if best_outside.is_none_or(|(_, best)| gap < best) {
            best_outside = Some((index, gap));
        }
    }
    best_outside.map(|(index, _)| index)
}

/// Windows：保存矩形所在（或最近）显示器的整窗工作区。
#[cfg(windows)]
fn work_area_around(pos: (i32, i32), size: (u32, u32)) -> Option<PhysicalArea> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    };

    let right = i64::from(pos.0) + i64::from(size.0);
    let bottom = i64::from(pos.1) + i64::from(size.1);
    let clamp_i32 = |value: i64| value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let rect = RECT {
        left: pos.0,
        top: pos.1,
        right: clamp_i32(right),
        bottom: clamp_i32(bottom),
    };
    // SAFETY: `rect` 是本次调用独占的栈上 `RECT`，`MonitorFromRect` 只读它；
    // `info` 同样是栈上独占、`cbSize` 按结构体真实大小填好，`GetMonitorInfoW`
    // 只往里写，不持有指针、不跨线程。
    let (monitor, mut info) = unsafe {
        (
            MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST),
            MONITORINFO {
                cbSize: u32::try_from(core::mem::size_of::<MONITORINFO>()).ok()?,
                rcMonitor: rect,
                rcWork: rect,
                dwFlags: 0,
            },
        )
    };
    if monitor.is_null() {
        return None;
    }
    // SAFETY: 同上；句柄来自上一条调用，结构体由本函数独占。
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let width = info.rcWork.right - info.rcWork.left;
    let height = info.rcWork.bottom - info.rcWork.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    let area = PhysicalArea {
        x: info.rcWork.left,
        y: info.rcWork.top,
        width: width as u32,
        height: height as u32,
    };
    if !intersects(area, pos, size) {
        // 与 macOS 同口径：完全离屏退到最近屏夹取必须响亮，不能静默改落点
        // （T-FIX-2019591）。
        eprintln!(
            "yeban: 保存的窗口矩形 pos={pos:?} size={size:?} 不在任何显示器可用区内，按最近的显示器夹取：{:?}",
            area
        );
    }
    Some(area)
}

#[cfg(target_os = "macos")]
fn work_area_around(pos: (i32, i32), size: (u32, u32)) -> Option<PhysicalArea> {
    // 枚举所有屏：保存矩形落在哪块屏的可用区就用那块屏夹（副屏的负坐标因此
    // 留在副屏）；完全离屏退到最近那块屏，与 Windows `MONITOR_DEFAULTTONEAREST`
    // 同口径（T-FIX-2019435）。
    let areas = macos_screen_areas();
    let Some(index) = screen_index_around(&areas, pos, size) else {
        eprintln!(
            "yeban: macOS 读不到 NSScreen 的可用区（屏幕信息缺失），窗口位置按保存坐标恢复，不夹取"
        );
        return None;
    };
    let area = areas[index];
    if !intersects(area, pos, size) {
        eprintln!(
            "yeban: 保存的窗口矩形 pos={pos:?} size={size:?} 不在任何显示器可用区内，按最近的第 {index} 块屏夹取：{:?}",
            area
        );
    }
    Some(area)
}

#[cfg(target_os = "linux")]
fn work_area_around(pos: (i32, i32), size: (u32, u32)) -> Option<PhysicalArea> {
    // `_NET_WORKAREA` 是桌面级（单 X screen 覆盖所有显示器），整块就是可夹范围。
    single_area_around(primary_work_area_physical(), pos, size)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn work_area_around(_pos: (i32, i32), _size: (u32, u32)) -> Option<PhysicalArea> {
    None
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

/// Windows 的缩放比：**窗口当前所在显示器的 DPI** / 96。
///
/// `ui_scale` 就是 Slint 的 `window.scale_factor()`（每显示器 DPI 感知）；
/// 只有它不可用时才退回 `GetDpiForSystem`（T-FIX-2019200：混用不同 DPI 的
/// 显示器时，按系统 DPI 算非客户区会让夹取范围与实际窗口差一圈）。
#[cfg(windows)]
fn effective_scale(ui_scale: f32) -> f64 {
    scale_from_window_or_system(ui_scale, system_dpi())
}

/// 缩放比来源：**窗口当前缩放比优先**，只有它无效时才退回系统 DPI / 96。
///
/// `ui_scale` 是 Slint 的 `window.scale_factor()`，它跟着窗口所在显示器走；
/// `system_dpi` 是进程级 `GetDpiForSystem()`，在多显示器混合 DPI 下只代表
/// 主屏（T-FIX-2019215 F-02）。纯函数，便于跨平台回归。
#[must_use]
pub fn scale_from_window_or_system(ui_scale: f32, system_dpi: u32) -> f64 {
    let window = f64::from(ui_scale);
    if window.is_finite() && window > 0.05 {
        return window;
    }
    if system_dpi == 0 {
        1.0
    } else {
        f64::from(system_dpi) / 96.0
    }
}

#[cfg(windows)]
fn system_dpi() -> u32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

    // SAFETY: 无参、无副作用、不碰任何指针。
    unsafe { GetDpiForSystem() }
}

/// 按**窗口**缩放比取非客户区。
fn frame_physical_for(ui_scale: f32) -> (u32, u32) {
    #[cfg(windows)]
    {
        let dpi = (effective_scale(ui_scale) * 96.0).round();
        let dpi = if dpi.is_finite() && dpi >= 48.0 {
            dpi.min(f64::from(u32::MAX)) as u32
        } else {
            system_dpi()
        };
        frame_physical_at_dpi(dpi)
    }
    #[cfg(not(windows))]
    {
        let _ = ui_scale;
        frame_physical()
    }
}

/// Windows：按**给定 DPI** 量非客户区（窗口所在显示器口径）。
#[cfg(windows)]
fn frame_physical_at_dpi(dpi: u32) -> (u32, u32) {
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
    // 都是常量，不持有指针、不跨线程。菜单是窗内 Slint `MenuBar`，Windows
    // 没有原生菜单条，`bMenu` 必须为 0，否则会多扣一条菜单高度（T-FIX-2019283 F1）。
    let ok = unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0, dpi) };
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

/// macOS：主屏 `NSScreen.mainScreen.visibleFrame`（**保留原点**，T-FIX-2019200）。
///
/// Cocoa 的全局坐标原点在左下、y 向上；这里用主屏 `frame` 高度翻成
/// 「左上为原点、y 向下」的屏幕坐标（[`macos_physical_from_cocoa`]），与
/// Windows / X11 的口径一致；恢复布局那条路按屏枚举，见 [`work_area_around`]。
#[cfg(target_os = "macos")]
fn primary_work_area_physical() -> Option<PhysicalArea> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    macos_screen_area(&screen)
}

/// 纯函数：把 Cocoa 的可见区（**左下原点、点**）折成「左上原点、物理像素」矩形。
///
/// `primary_top` 是**主屏 `frame` 的顶部**（点）：翻转口径与 T-FIX-2019200 一致 ——
/// 顶部 = 主屏顶 − (visible 底边 + 高度)，**不退化成每屏自己的 frame 高度**
/// （副屏在主屏上方时那样会算错）。`backing` 是**这块屏**的 backing 比例。
#[cfg(any(target_os = "macos", test))]
fn macos_physical_from_cocoa(
    visible: (f64, f64, f64, f64),
    primary_top: f64,
    backing: f64,
) -> Option<PhysicalArea> {
    let (x, bottom, w, h) = visible;
    if !(backing.is_finite() && backing > 0.05)
        || !(x.is_finite() && bottom.is_finite() && w.is_finite() && h.is_finite())
        || !primary_top.is_finite()
    {
        return None;
    }
    let top = primary_top - (bottom + h);
    let (x, top, w, h) = (x * backing, top * backing, w * backing, h * backing);
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
        return None;
    }
    let clamp_i32 = |value: f64| {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    };
    Some(PhysicalArea {
        x: clamp_i32(x),
        y: clamp_i32(top),
        width: round_to_u32(w),
        height: round_to_u32(h),
    })
}

/// 主屏 `frame` 顶部（点）：所有屏共用这一条翻转基准。
#[cfg(target_os = "macos")]
fn macos_primary_top(primary: &objc2_app_kit::NSScreen) -> f64 {
    let frame = primary.frame();
    frame.origin.y + frame.size.height
}

/// 一块 `NSScreen` 的可用区（物理，左上原点）；`backing` 取该屏自己的比例。
#[cfg(target_os = "macos")]
fn macos_screen_area(screen: &objc2_app_kit::NSScreen) -> Option<PhysicalArea> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let mtm = MainThreadMarker::new()?;
    let primary = NSScreen::mainScreen(mtm)?;
    macos_area_with_primary(screen, &primary)
}

#[cfg(target_os = "macos")]
fn macos_area_with_primary(
    screen: &objc2_app_kit::NSScreen,
    primary: &objc2_app_kit::NSScreen,
) -> Option<PhysicalArea> {
    let visible = screen.visibleFrame();
    macos_physical_from_cocoa(
        (
            visible.origin.x,
            visible.origin.y,
            visible.size.width,
            visible.size.height,
        ),
        macos_primary_top(primary),
        screen.backingScaleFactor(),
    )
}

/// 所有屏的可用区（物理，左上原点），顺序同 `NSScreen.screens`（第 0 块是主屏）。
/// 读不到 `MainThreadMarker` / 屏列表 ⇒ 空表，由调用方响亮记日志。
#[cfg(target_os = "macos")]
fn macos_screen_areas() -> Vec<PhysicalArea> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let Some(primary) = NSScreen::mainScreen(mtm) else {
        return Vec::new();
    };
    // `to_vec` 不带 `NSEnumerator` 特性（`iter()` 要它），与 Cargo.toml 的特性面一致。
    NSScreen::screens(mtm)
        .to_vec()
        .iter()
        .filter_map(|screen| macos_area_with_primary(screen, &primary))
        .collect()
}

/// macOS 的缩放比 = 主屏 backing scale（Retina 为 2.0，普通屏 1.0）。
#[cfg(target_os = "macos")]
fn effective_scale(_ui_scale: f32) -> f64 {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    MainThreadMarker::new()
        .and_then(NSScreen::mainScreen)
        .map(|screen| screen.backingScaleFactor())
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

fn round_to_u32(value: f64) -> u32 {
    value.round().clamp(1.0, f64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT_SCREEN: PhysicalArea = PhysicalArea {
        x: -1920,
        y: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn negative_position_on_left_screen_survives_restore() {
        // 保存 1600×900 @150% ⇒ 逻辑约 1067×600，低于 MIN ⇒ 抬到 1200×700
        // （T-FIX-2019591）；左屏逻辑区 1280×720 装得下，负 x 照旧保留，
        // y 收进区内（720 − 700 = 20）。
        let placement =
            plan_restored_placement((1600, 900), (-1900, 40), Some(1.5), 1.5, Some(LEFT_SCREEN));
        assert!(placement.area_found);
        assert!(placement.clamped, "尺寸抬到 MIN 必须标 clamped 供写回");
        assert_eq!(placement.pos, (-1900.0 / 1.5, 20.0));
        assert_eq!(placement.size, MIN);
    }

    /// T-FIX-2019591 审计原例：保存 800×600 物理 @150% ⇒ 逻辑约 533×400，
    /// 有工作区时抬到 MIN，不再恢复出低于最小尺寸的窗口。
    #[test]
    fn restored_size_below_minimum_is_raised_to_min() {
        let placement = plan_restored_placement(
            (800, 600),
            (0, 0),
            Some(1.5),
            1.5,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }),
        );
        assert!(placement.area_found);
        assert!(placement.clamped);
        assert_eq!(placement.size, MIN);
        assert_eq!(placement.pos, (0.0, 0.0));
    }

    /// 工作区装不下 MIN：下限以工作区为准，尺寸抬满工作区但不超界，
    /// 落点随之收进区内。
    #[test]
    fn small_work_area_caps_the_minimum_floor() {
        let placement = plan_restored_placement(
            (800, 600),
            (10, 10),
            Some(1.0),
            1.0,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 1000,
                height: 600,
            }),
        );
        assert!(placement.clamped);
        assert_eq!(placement.size, (1000.0, 600.0));
        assert_eq!(placement.pos, (0.0, 0.0));
    }

    /// 正常尺寸（不低于 MIN、装得进工作区）原样恢复，clamped 为假。
    #[test]
    fn normal_restored_size_is_unchanged() {
        let placement = plan_restored_placement(
            (1600, 900),
            (100, 50),
            Some(1.0),
            1.0,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }),
        );
        assert!(placement.area_found);
        assert!(!placement.clamped);
        assert_eq!(placement.size, (1600.0, 900.0));
        assert_eq!(placement.pos, (100.0, 50.0));
    }

    /// 只有一维低于 MIN：只抬那一维，另一维不动。
    #[test]
    fn only_the_below_minimum_dimension_is_raised() {
        let placement = plan_restored_placement(
            (1600, 600),
            (0, 0),
            Some(1.0),
            1.0,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }),
        );
        assert!(placement.clamped);
        assert_eq!(placement.size, (1600.0, MIN.1));
    }

    /// 无工作区：不抬、不夹，小尺寸与负坐标原样保留（既定口径不变）。
    #[test]
    fn no_area_keeps_below_minimum_size_as_is() {
        let placement = plan_restored_placement((800, 600), (-1900, 40), Some(1.0), 1.0, None);
        assert!(!placement.area_found);
        assert!(!placement.clamped);
        assert_eq!(placement.size, (800.0, 600.0));
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    #[test]
    fn logical_size_is_kept_across_dpi_change() {
        // 保存时 150% ⇒ 2400×1350 物理 = 1600×900 逻辑；恢复到 100% 屏幕
        // 仍是 1600×900 逻辑（物理 1600×900）—— 逻辑尺寸不缩水。
        let placement =
            plan_restored_placement((2400, 1350), (0, 0), Some(1.5), 1.0, Some(LEFT_SCREEN));
        assert_eq!(placement.size, (1600.0, 900.0));
        // 反向：保存时 100%，恢复到 200% 屏幕（3840×2160 物理）⇒ 逻辑尺寸同样不变。
        let placement = plan_restored_placement(
            (1600, 900),
            (0, 0),
            Some(1.0),
            2.0,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
            }),
        );
        assert_eq!(placement.size, (1600.0, 900.0));
        assert_eq!(placement.pos, (0.0, 0.0));
    }

    #[test]
    fn missing_saved_scale_falls_back_to_current_scale() {
        // 无保存缩放比 ⇒ 按当前 2.0 折：1600×900 ⇒ 逻辑 800×450；工作区逻辑
        // 960×540 装不下 MIN，下限以工作区为准 ⇒ 抬满 960×540、落点收回原点
        // （T-FIX-2019591）。
        let placement = plan_restored_placement(
            (1600, 900),
            (100, 100),
            None,
            2.0,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }),
        );
        assert!(placement.clamped);
        assert_eq!(placement.size, (960.0, 540.0));
        assert_eq!(placement.pos, (0.0, 0.0));
    }

    #[test]
    fn no_area_keeps_position_instead_of_clamping_to_primary() {
        let placement = plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, None);
        assert!(!placement.area_found);
        assert!(!placement.clamped);
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    #[test]
    fn oversized_window_is_clamped_into_its_own_screen() {
        let placement = plan_restored_placement(
            (4000, 3000),
            (-4000, -100),
            Some(1.0),
            1.0,
            Some(LEFT_SCREEN),
        );
        assert!(placement.area_found);
        assert!(placement.clamped);
        assert_eq!(placement.size, (1920.0, 1080.0));
        assert_eq!(placement.pos, (-1920.0, 0.0));
    }

    #[test]
    fn physical_roundtrip_matches_saved_geometry() {
        let (size, pos) = physical_rect_from_logical(
            (1600.0 / 1.5, 900.0 / 1.5),
            (-1900.0 / 1.5, 40.0 / 1.5),
            1.5,
        );
        assert_eq!(size, (1600, 900));
        assert_eq!(pos, (-1900, 40));
    }

    #[test]
    fn intersect_needs_a_real_overlap() {
        assert!(intersects(LEFT_SCREEN, (-1900, 40), (1600, 900)));
        assert!(!intersects(LEFT_SCREEN, (0, 0), (1600, 900)));
        assert!(!intersects(LEFT_SCREEN, (-1920, 0), (0, 900)));
    }

    /// T-FIX-2019329：重置后位置回到主屏工作区内（装得下 ⇒ 居中、尺寸不变）。
    #[test]
    fn reset_placement_centers_default_size_in_primary_area() {
        let plan = reset_placement_in(Some(Area::new(0.0, 0.0, 1920.0, 1080.0)));
        assert!(plan.area_found);
        assert_eq!(plan.size, PREFERRED);
        assert_eq!(plan.pos, Some((160.0, 80.0)));
    }

    /// 工作区带原点（任务栏在顶部）时居中要算上原点，不能退化成 (0,0)。
    #[test]
    fn reset_placement_respects_area_origin() {
        let plan = reset_placement_in(Some(Area::new(0.0, 30.0, 1920.0, 1050.0)));
        assert_eq!(plan.size, PREFERRED);
        assert_eq!(plan.pos, Some((160.0, 95.0)));
    }

    /// 小屏：尺寸按 [`MIN`] 口径收进工作区，位置贴回区内左上。
    #[test]
    fn reset_placement_shrinks_and_stays_inside_small_area() {
        let area = Area::new(0.0, 0.0, 1280.0, 800.0);
        let plan = reset_placement_in(Some(area));
        assert_eq!(plan.size, (1280.0, 800.0));
        assert_eq!(plan.pos, Some((0.0, 0.0)));
        let (x, y) = plan.pos.unwrap();
        assert!(area.fits(plan.size));
        assert!(x >= area.x && y >= area.y);
        assert!(x + plan.size.0 <= area.x + area.width + 0.5);
        assert!(y + plan.size.1 <= area.y + area.height + 0.5);
    }

    /// 拿不到工作区：尺寸仍是默认值，位置交给调用方响亮告警（不静默假装已重置）。
    #[test]
    fn reset_placement_without_area_reports_missing_position() {
        let plan = reset_placement_in(None);
        assert!(!plan.area_found);
        assert_eq!(plan.size, PREFERRED);
        assert_eq!(plan.pos, None);
    }

    /// T-FIX-2019215 F-02：窗口所在显示器的缩放比必须赢过系统 DPI。
    #[test]
    fn window_scale_beats_system_dpi() {
        // 主屏 96 DPI，窗口在 150% 的副屏上 ⇒ 1.5，不是 1.0。
        assert_eq!(scale_from_window_or_system(1.5, 96), 1.5);
        // 主屏 144 DPI，窗口在 100% 的屏上 ⇒ 1.0，不是 1.5。
        assert_eq!(scale_from_window_or_system(1.0, 144), 1.0);
        assert_eq!(scale_from_window_or_system(1.75, 96), 1.75);
    }

    /// 窗口缩放比不可用时才退回系统 DPI（32 位无效值 / NaN / 0 都算不可用）。
    #[test]
    fn system_dpi_is_only_a_fallback() {
        assert_eq!(scale_from_window_or_system(f32::NAN, 144), 1.5);
        assert_eq!(scale_from_window_or_system(0.0, 120), 1.25);
        assert_eq!(scale_from_window_or_system(-1.0, 192), 2.0);
        assert_eq!(scale_from_window_or_system(f32::NAN, 0), 1.0);
    }

    /// T-FIX-2019283 F1：菜单是窗内 Slint `MenuBar`，Windows 没有原生菜单条，
    /// `AdjustWindowRectExForDpi` 的 `bMenu` 必须是 0（与无菜单的实测值完全相等，
    /// 且严格小于带原生菜单的预留值）。
    #[cfg(windows)]
    #[test]
    fn window_frame_does_not_reserve_native_menu() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
        use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

        fn frame_at(dpi: u32, menu: i32) -> (i32, i32) {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: 栈上独占 RECT，样式/DPI 是常量，不持有指针。
            let ok =
                unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, menu, 0, dpi) };
            assert_ne!(ok, 0, "AdjustWindowRectExForDpi failed at {dpi} DPI");
            (rect.right - rect.left, rect.bottom - rect.top)
        }

        let without_menu = frame_at(96, 0);
        let with_menu = frame_at(96, 1);
        assert!(
            with_menu.1 > without_menu.1,
            "test premise failed: native menu did not grow frame height: {with_menu:?} vs {without_menu:?}"
        );
        assert_eq!(
            frame_physical_at_dpi(96),
            (without_menu.0 as u32, without_menu.1 as u32),
            "window frame must use bMenu=0; got native-menu-sized frame"
        );
    }

    const MAIN_SCREEN: PhysicalArea = PhysicalArea {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };

    /// T-FIX-2019272 F3：最大化存档落在已拔除的副屏上 ⇒ 先回落到主屏可用区，
    /// 夹取后的落点必须完全在主屏工作区内（否则 WM 会把窗口最大化到不存在的屏）。
    #[test]
    fn maximized_off_screen_falls_back_to_primary_work_area() {
        let resolved = resolve_restore_area(None, Some(MAIN_SCREEN), true);
        assert!(resolved.off_screen, "离屏必须响亮，不能静默采用存档坐标");
        assert_eq!(resolved.area, Some(MAIN_SCREEN));
        let placement =
            plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, resolved.area);
        assert!(placement.clamped);
        assert!(placement.pos.0 >= 0.0 && placement.pos.0 + placement.size.0 <= 1920.0);
        assert!(placement.pos.1 >= 0.0 && placement.pos.1 + placement.size.1 <= 1040.0);
    }

    /// 最大化存档本来就在某台显示器上 ⇒ 用那台屏自己的可用区，不改写落点
    /// （副屏的负坐标照旧留在副屏）。
    #[test]
    fn maximized_on_screen_keeps_its_own_display() {
        let resolved = resolve_restore_area(Some(LEFT_SCREEN), Some(MAIN_SCREEN), true);
        assert!(!resolved.off_screen);
        assert_eq!(resolved.area, Some(LEFT_SCREEN));
        let placement =
            plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, resolved.area);
        assert!(!placement.clamped);
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    /// 连主屏可用区都读不到（无显示器信息）⇒ 没有可回落区域，但仍须响亮
    /// 记离屏，不能假装找到。
    #[test]
    fn maximized_without_any_area_is_still_reported() {
        let resolved = resolve_restore_area(None, None, true);
        assert!(resolved.off_screen);
        assert_eq!(resolved.area, None);
    }

    /// 非最大化沿用 T-FIX-2019200 口径：找不到显示器就**不夹**，位置原样
    /// 保留（副屏负坐标不推回主屏），只响亮记日志。
    #[test]
    fn windowed_off_screen_keeps_saved_position() {
        let resolved = resolve_restore_area(None, Some(MAIN_SCREEN), false);
        assert!(resolved.off_screen);
        assert_eq!(resolved.area, None);
        let placement =
            plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, resolved.area);
        assert!(!placement.clamped);
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    const SCREENS: [PhysicalArea; 2] = [MAIN_SCREEN, LEFT_SCREEN];

    /// T-FIX-2019435：保存矩形落在左副屏 ⇒ 选中副屏，夹取后负坐标不被拉回主屏。
    #[test]
    fn second_screen_negative_origin_is_kept() {
        assert_eq!(
            screen_index_around(&SCREENS, (-1900, 40), (1600, 900)),
            Some(1)
        );
        let area = SCREENS[1];
        let placement =
            plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, Some(area));
        assert!(placement.area_found);
        assert!(!placement.clamped, "副屏上的窗口不该被改写");
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    /// 跨两块屏的窗口：按**重叠面积最大**的那块屏算，不是按「谁先被枚举」。
    #[test]
    fn screen_with_the_largest_overlap_wins() {
        // 主屏 0..1920，左屏 -1920..0；矩形 -400..600 与主屏重叠 1000 宽、与左屏 400 宽。
        assert_eq!(
            screen_index_around(&SCREENS, (-400, 100), (1000, 600)),
            Some(0)
        );
        // 反向：-1600..-200 ⇒ 与左屏重叠 1400、与主屏重叠 200。
        assert_eq!(
            screen_index_around(&SCREENS, (-1600, 100), (1400, 600)),
            Some(1)
        );
    }

    /// 超大窗口：夹进它自己那块屏，尺寸与落点都收到那块屏内。
    #[test]
    fn oversized_window_clamps_into_its_own_screen() {
        assert_eq!(
            screen_index_around(&SCREENS, (-4000, -100), (4000, 3000)),
            Some(1)
        );
        let placement = plan_restored_placement(
            (4000, 3000),
            (-4000, -100),
            Some(1.0),
            1.0,
            Some(SCREENS[1]),
        );
        assert!(placement.clamped);
        assert_eq!(placement.size, (1920.0, 1080.0));
        assert_eq!(placement.pos, (-1920.0, 0.0));
    }

    /// 读不到任何屏信息 ⇒ 不夹（不假装找到了屏），位置原样保留。
    #[test]
    fn no_screen_info_does_not_clamp() {
        assert_eq!(screen_index_around(&[], (-1900, 40), (1600, 900)), None);
        let placement = plan_restored_placement((1600, 900), (-1900, 40), Some(1.0), 1.0, None);
        assert!(!placement.area_found);
        assert!(!placement.clamped);
        assert_eq!(placement.pos, (-1900.0, 40.0));
    }

    /// 完全离屏（屏已拔除/换机）⇒ 退到最近那块屏，与 Windows
    /// `MONITOR_DEFAULTTONEAREST` 同口径：右侧离屏选主屏，左侧离屏选左屏。
    #[test]
    fn offscreen_rect_goes_to_the_nearest_screen() {
        assert_eq!(
            screen_index_around(&SCREENS, (5000, 100), (800, 600)),
            Some(0)
        );
        assert_eq!(
            screen_index_around(&SCREENS, (-5000, 100), (800, 600)),
            Some(1)
        );
        // 上方离屏：主屏 y 从 0 起，两者对 y 的间隙相同 ⇒ 取靠前的屏（结果稳定）。
        assert_eq!(
            screen_index_around(&SCREENS, (100, -3000), (800, 600)),
            Some(0)
        );
    }

    /// T-FIX-2019200 的 Cocoa 翻转口径不得回归：顶部 = **主屏 frame 顶** −
    /// (visible 底边 + 高度)，再乘**这块屏**的 backing。
    #[test]
    fn macos_flip_uses_the_primary_frame_top() {
        // 主屏：frame 1080 点高、visible 1055 点（菜单栏 25 点）⇒ 顶部 25 点、x0。
        let primary = macos_physical_from_cocoa((0.0, 0.0, 1920.0, 1055.0), 1080.0, 2.0).unwrap();
        assert_eq!(
            primary,
            PhysicalArea {
                x: 0,
                y: 50,
                width: 3840,
                height: 2110
            }
        );
        // 主屏上方的副屏（Cocoa 底边 1080）：顶部 = 1080 − (1080 + 200) = −200 点。
        let above = macos_physical_from_cocoa((0.0, 1080.0, 1920.0, 200.0), 1080.0, 2.0).unwrap();
        assert_eq!(above.y, -400);
        // 左副屏：Cocoa 里是负 x，物理负坐标照样保留（不被夹回 0）。
        let left = macos_physical_from_cocoa((-2560.0, 0.0, 2560.0, 1415.0), 1080.0, 2.0).unwrap();
        assert_eq!(left.x, -5120);
        assert_eq!(left.y, -670);
    }

    /// backing 非法 / 尺寸退化 ⇒ 不产出区域（调用方据此响亮记「读不到屏」）。
    #[test]
    fn macos_flip_rejects_degenerate_screens() {
        assert!(macos_physical_from_cocoa((0.0, 0.0, 1920.0, 1055.0), 1080.0, f64::NAN).is_none());
        assert!(macos_physical_from_cocoa((0.0, 0.0, 0.0, 1055.0), 1080.0, 2.0).is_none());
        assert_eq!(
            macos_physical_from_cocoa((0.0, 0.0, 0.4, 0.4), 1080.0, 2.0),
            None
        );
    }
}
