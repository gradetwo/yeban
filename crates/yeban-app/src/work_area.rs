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

/// 纯函数：从整块显示器工作区扣掉非客户区，得到可放置客户区的物理矩形。
#[must_use]
pub fn client_area_from_work(work: PhysicalArea, frame: (u32, u32)) -> Option<PhysicalArea> {
    let (frame_w, frame_h) = frame;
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

/// 纯函数：预测非客户区与真实 HWND 量测值取**较大者**，避免按偏小的预测值
/// 夹取后实际外框仍越工作区（T-FIX-2019966）。量测缺失/退化时只信预测值。
#[must_use]
pub fn effective_frame_physical(predicted: (u32, u32), measured: Option<(u32, u32)>) -> (u32, u32) {
    match measured {
        Some((w, h)) if w > 0 || h > 0 => (predicted.0.max(w), predicted.1.max(h)),
        _ => predicted,
    }
}

/// 用显式非客户区计算主屏可用内容区（物理）。
#[must_use]
pub fn primary_client_area_with_frame(frame: (u32, u32)) -> Option<PhysicalArea> {
    let work = primary_work_area_physical()?;
    client_area_from_work(work, frame)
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

/// 无保存窗口几何（全新默认布局）拟合时使用的非客户区：必须用保守预留，
/// 不能按 `bMenu=0` 的预测值少算 Windows 原生菜单帧高，否则 150% 下客户区
/// 高 686 逻辑 + 实测非客户区 86px = 1115px，越过 1086px 工作区 29px。
#[must_use]
pub fn startup_fit_frame_at_scale(scale: f64) -> (u32, u32) {
    frame_physical_conservative_at_scale(scale)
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

/// 纯函数：从给定主屏工作区按显式非客户区算默认窗口落点（物理→逻辑）。
#[must_use]
pub fn reset_placement_in_work(
    work: Option<PhysicalArea>,
    ui_scale: f32,
    frame: (u32, u32),
) -> ResetPlacement {
    let area = work
        .and_then(|work| client_area_from_work(work, frame))
        .and_then(|physical| {
            // 显式传入的缩放比优先（纯函数语义；macOS 上 effective_scale 读不到
            // 主屏时固定回 1.0，会让启动拟合忽略调用方的 1.5 倍缩放）。
            let scale = if ui_scale.is_finite() && ui_scale > 0.05 {
                f64::from(ui_scale)
            } else {
                effective_scale(ui_scale)
            };
            if !(scale.is_finite() && scale > 0.05) {
                return None;
            }
            Some(Area {
                x: f64::from(physical.x) / scale,
                y: f64::from(physical.y) / scale,
                width: f64::from(physical.width) / scale,
                height: f64::from(physical.height) / scale,
            })
        });
    reset_placement_in(area)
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
    // Slint 窗口尺寸以整逻辑像素落地：150% 下可用高度 1000/1.5=666.67
    // 逻辑会被按 667 逻辑换算成 1001 物理客户区，加非客户区 86 后越工作区
    // 1px（T-FIX-2020118）。可用逻辑宽高先向下取整到整逻辑像素，夹取出的
    // 尺寸在物理侧不会因取整冒头。
    let logical = Area {
        x: f64::from(area.x) / current,
        y: f64::from(area.y) / current,
        width: (f64::from(area.width) / current).floor(),
        height: (f64::from(area.height) / current).floor(),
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

/// 纯函数：按完整显示器工作区 + 预测/实测非客户区规划恢复几何。
///
/// 非客户区取预测与实测较大者，保证按预测偏小的旧口径夹取后实际外框仍
/// 不越工作区底边/右边（T-FIX-2019966）。
#[must_use]
pub fn plan_restored_placement_for_work_area(
    saved_size: (u32, u32),
    saved_pos: (i32, i32),
    saved_scale: Option<f32>,
    current_scale: f64,
    work: Option<PhysicalArea>,
    predicted_frame: (u32, u32),
    measured_frame: Option<(u32, u32)>,
) -> RestoredPlacement {
    let frame = effective_frame_physical(predicted_frame, measured_frame);
    let area = work.and_then(|work| client_area_from_work(work, frame));
    plan_restored_placement(saved_size, saved_pos, saved_scale, current_scale, area)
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
    client_area_from_work(work, frame_physical_for(ui_scale))
}

/// 与 [`client_area_for`] 相同，但使用显式非客户区（预测/实测校正后的口径）。
#[must_use]
pub fn client_area_for_with_frame(
    pos: (i32, i32),
    size: (u32, u32),
    frame: (u32, u32),
) -> Option<PhysicalArea> {
    let work = work_area_around(pos, size)?;
    client_area_from_work(work, frame)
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
///
/// 这是**运行期**（窗口已显示、`scale_factor` 真实）口径：窗口在 100% 副屏、
/// 系统 144 DPI 时 1.0 必须赢。启动期窗口未显示时 `scale_factor` 是 1.0
/// 占位值、不可信，走 [`startup_scale`]，不要拿本函数判启动几何
/// （T-FIX-2019567）。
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

/// 启动期缩放比的来源（T-FIX-2019567）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupScaleSource {
    /// 窗口所在显示器的 DPI（Windows `GetDpiForWindow`）—— 最可信。
    WindowDpi,
    /// Slint 已报出非 1.0 的 `scale_factor`（不是启动占位值）。
    WindowScale,
    /// 窗口 DPI 取不到、`scale_factor` 又是 1.0 占位 ⇒ 退回系统 DPI，
    /// 调用方必须响亮记日志（混合 DPI 副屏上可能与真实缩放不同，
    /// 显示后校核会按真实缩放重应用一次）。
    SystemDpiFallback,
    /// 什么都取不到 ⇒ 1.0。
    Default,
}

/// 启动期缩放解析结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StartupScale {
    /// 物理像素 → 逻辑像素的除数。
    pub scale: f64,
    /// 来源（回退时调用方响亮记日志）。
    pub source: StartupScaleSource,
}

/// 纯函数：启动期（窗口未显示）缩放解析（T-FIX-2019567）。
///
/// 窗口未显示时 Slint `scale_factor()` 报 1.0 占位，与「窗口真在 100%
/// 显示器上」无法区分；审计 R1564-1 实测 150% 单屏因此把物理工作区当逻辑区，
/// 首启超屏、恢复位置逐次漂移、缺 `scale_milli` 的旧设置尺寸放大。解析顺序：
/// 窗口 DPI（`GetDpiForWindow`）＞ 非 1.0 的 `scale_factor` ＞ 系统 DPI
/// （响亮回退）＞ 1.0。窗口真在 100% 副屏时窗口 DPI=96 给出 1.0，不被
/// 系统 144 顶掉；只有窗口 DPI 也取不到时才可能误用系统值，显示后校核兜底。
#[must_use]
pub fn startup_scale(ui_scale: f32, window_dpi: Option<u32>, system_dpi: u32) -> StartupScale {
    if let Some(dpi) = window_dpi.filter(|dpi| *dpi > 0) {
        return StartupScale {
            scale: f64::from(dpi) / 96.0,
            source: StartupScaleSource::WindowDpi,
        };
    }
    let window = f64::from(ui_scale);
    if window.is_finite() && window > 0.05 && window != 1.0 {
        return StartupScale {
            scale: window,
            source: StartupScaleSource::WindowScale,
        };
    }
    if system_dpi > 0 {
        return StartupScale {
            scale: f64::from(system_dpi) / 96.0,
            source: StartupScaleSource::SystemDpiFallback,
        };
    }
    StartupScale {
        scale: 1.0,
        source: StartupScaleSource::Default,
    }
}

#[cfg(windows)]
fn system_dpi() -> u32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

    // SAFETY: 无参、无副作用、不碰任何指针。
    unsafe { GetDpiForSystem() }
}

/// 系统 DPI（Windows `GetDpiForSystem`）；其余平台无此概念 ⇒ 0。
#[must_use]
pub fn system_dpi_value() -> u32 {
    #[cfg(windows)]
    {
        system_dpi()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Slint 窗口的原生 HWND（Windows）；窗口尚未创建/句柄不可用 ⇒ `None`。
///
/// Slint 文档注明句柄通常在 `show()` 后至少一轮事件循环才可用，启动期
/// 取不到是常态，调用方按 [`startup_scale`] 的回退顺序处理并响亮记日志。
#[cfg(windows)]
#[must_use]
pub fn window_hwnd(window: &slint::Window) -> Option<*mut core::ffi::c_void> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window.window_handle();
    let raw = handle.window_handle().ok()?;
    match raw.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as *mut core::ffi::c_void),
        _ => None,
    }
}

/// 窗口所在显示器的 DPI（Windows `GetDpiForWindow`）；取不到 ⇒ `None`。
#[cfg(windows)]
#[must_use]
pub fn window_dpi(window: &slint::Window) -> Option<u32> {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

    let hwnd = window_hwnd(window)?;
    // SAFETY: `hwnd` 来自 Slint 当前窗口的原生句柄，本次调用内窗口存活；
    // `GetDpiForWindow` 只读句柄、不持有指针。失败返回 0，下行过滤。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    (dpi > 0).then_some(dpi)
}

/// 非 Windows 无窗口 DPI 读取（缩放走各平台 `effective_scale`）。
#[cfg(not(windows))]
#[must_use]
pub fn window_dpi(_window: &slint::Window) -> Option<u32> {
    None
}

/// 从真实 HWND 量测非客户区总宽高（物理像素）：`GetWindowRect` 外框减
/// `GetClientRect` 客户区。取不到窗口/量测失败会响亮打日志并返回 `None`，
/// 调用方回退到 `AdjustWindowRectExForDpi` 预测值（T-FIX-2019966）。
#[cfg(windows)]
#[must_use]
pub fn measured_frame_physical(window: &slint::Window) -> Option<(u32, u32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, IsWindowVisible,
    };

    let Some(hwnd) = window_hwnd(window) else {
        eprintln!(
            "[yeban-app] window HWND unavailable for non-client frame measurement; falling back to AdjustWindowRectExForDpi prediction"
        );
        return None;
    };
    // SAFETY: 句柄来自当前窗口，本次只读可见性。
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        eprintln!(
            "[yeban-app] window is not visible yet for non-client frame measurement; falling back to AdjustWindowRectExForDpi prediction"
        );
        return None;
    }
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `hwnd` 来自当前窗口，本次调用内窗口存活；两个 RECT 为栈上独占。
    let ok =
        unsafe { GetWindowRect(hwnd, &mut outer) != 0 && GetClientRect(hwnd, &mut client) != 0 };
    if !ok {
        eprintln!(
            "[yeban-app] window non-client frame measurement failed (GetWindowRect/GetClientRect); falling back to AdjustWindowRectExForDpi prediction"
        );
        return None;
    }
    let outer_w = outer.right.saturating_sub(outer.left);
    let outer_h = outer.bottom.saturating_sub(outer.top);
    let client_w = client.right.saturating_sub(client.left);
    let client_h = client.bottom.saturating_sub(client.top);
    if outer_w <= 0
        || outer_h <= 0
        || client_w <= 0
        || client_h <= 0
        || client_w > outer_w
        || client_h > outer_h
    {
        eprintln!(
            "[yeban-app] window non-client frame measurement returned invalid rect (outer={outer_w}x{outer_h}, client={client_w}x{client_h}); falling back to AdjustWindowRectExForDpi prediction"
        );
        return None;
    }
    let frame = ((outer_w - client_w) as u32, (outer_h - client_h) as u32);
    if frame.0 == 0 && frame.1 == 0 {
        eprintln!(
            "[yeban-app] window non-client frame measurement returned zero non-client extent; falling back to AdjustWindowRectExForDpi prediction"
        );
        return None;
    }
    Some(frame)
}

/// 非 Windows 无 HWND 非客户区可量，返回 `None` 由调用方回退。
#[cfg(not(windows))]
#[must_use]
pub fn measured_frame_physical(_window: &slint::Window) -> Option<(u32, u32)> {
    None
}

/// 窗口当前是否真的处于最大化（Windows 以 `IsZoomed` 实机状态为准，防
/// Slint 属性与原生窗口脱节导致静默普通态；句柄不可用时才回退属性）。
#[cfg(windows)]
#[must_use]
pub fn window_is_maximized(window: &slint::Window) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;

    let Some(hwnd) = window_hwnd(window) else {
        eprintln!(
            "[yeban-app] window HWND unavailable for maximized-state check; falling back to Slint is_maximized()"
        );
        return window.is_maximized();
    };
    // SAFETY: 句柄来自当前窗口，本次只读查询。
    unsafe { IsZoomed(hwnd) != 0 }
}

/// 非 Windows 直接读 Slint 窗口属性。
#[cfg(not(windows))]
#[must_use]
pub fn window_is_maximized(window: &slint::Window) -> bool {
    window.is_maximized()
}

/// 最大化恢复校验的纯决策步骤：未最大化第一次 → 重试并响亮记日志；重试后
/// 仍未最大化 → 返回响亮失败日志（绝不静默停在普通态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaximizedVerifyStep {
    /// 已经实际最大化，无需补救。
    Done,
    /// 首次检查未最大化：补发一次最大化并响亮记日志。
    Retry,
    /// 重试后仍未最大化：携带响亮失败日志文案。
    GiveUp(&'static str),
}

/// 重试后仍未最大化时的响亮日志文案（可被单元测试断言）。
pub const MAXIMIZED_STILL_WINDOWED_LOG: &str = "window is still not maximized after the retry; leaving it windowed and the next save records the actual state";

/// 纯函数：决定最大化恢复下一步动作。
#[must_use]
pub fn maximized_verify_step(actual_maximized: bool, retried: bool) -> MaximizedVerifyStep {
    if actual_maximized {
        MaximizedVerifyStep::Done
    } else if retried {
        MaximizedVerifyStep::GiveUp(MAXIMIZED_STILL_WINDOWED_LOG)
    } else {
        MaximizedVerifyStep::Retry
    }
}

/// 纯函数：工作区外框矩形是否越界（任一边）。
#[must_use]
pub fn outer_rect_exceeds_work_area(pos: (i32, i32), size: (u32, u32), work: PhysicalArea) -> bool {
    let left = i64::from(pos.0);
    let top = i64::from(pos.1);
    let right = left + i64::from(size.0);
    let bottom = top + i64::from(size.1);
    left < i64::from(work.x)
        || top < i64::from(work.y)
        || right > i64::from(work.x) + i64::from(work.width)
        || bottom > i64::from(work.y) + i64::from(work.height)
}

/// 取当前窗口真实外框位置/尺寸（物理像素），供恢复后二次核验；失败返回 `None`。
#[cfg(windows)]
#[must_use]
pub fn measured_outer_rect(window: &slint::Window) -> Option<((i32, i32), (u32, u32))> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let hwnd = window_hwnd(window)?;
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: 句柄来自当前窗口，本次只读矩形。
    if unsafe { GetWindowRect(hwnd, &mut outer) } == 0 {
        return None;
    }
    let width = outer.right.saturating_sub(outer.left);
    let height = outer.bottom.saturating_sub(outer.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(((outer.left, outer.top), (width as u32, height as u32)))
}

/// 非 Windows 无 Win32 外框读取。
#[cfg(not(windows))]
#[must_use]
pub fn measured_outer_rect(_window: &slint::Window) -> Option<((i32, i32), (u32, u32))> {
    None
}

/// 恢复后核验真实外框是否仍在工作区内；越界或量测/工作区读取失败都响亮
/// 记日志（由 `schedule_outer_rect_verify` / 最大化重试失败路径调用）。
#[cfg(windows)]
pub fn warn_if_outer_exceeds_work_area(window: &slint::Window) {
    let Some((pos, size)) = measured_outer_rect(window) else {
        eprintln!(
            "[yeban-app] could not verify restored window outer rect against the work area \
             (HWND/GetWindowRect unavailable)"
        );
        return;
    };
    let Some(work) = work_area_around(pos, size) else {
        eprintln!(
            "[yeban-app] could not verify restored window outer rect against the work area \
             (monitor work area unavailable)"
        );
        return;
    };
    if outer_rect_exceeds_work_area(pos, size, work) {
        eprintln!(
            "[yeban-app] restored window outer rect (x={} y={} {}x{}) still exceeds the work area \
             (x={} y={} {}x{}) after restore clamping",
            pos.0, pos.1, size.0, size.1, work.x, work.y, work.width, work.height
        );
    }
}

/// 非 Windows 不做 Win32 外框核验。
#[cfg(not(windows))]
pub fn warn_if_outer_exceeds_work_area(_window: &slint::Window) {}

/// 显示后最大化补救（Windows `ShowWindow(SW_MAXIMIZE)`）；成功发出 ⇒ `true`。
#[cfg(windows)]
#[must_use]
pub fn show_window_maximized(window: &slint::Window) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, ShowWindow};

    let Some(hwnd) = window_hwnd(window) else {
        return false;
    };
    // SAFETY: 同 [`window_dpi`]，句柄来自当前窗口且调用内窗口存活。
    unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
    true
}

/// 非 Windows 无 `ShowWindow` 补救（调用方重发 `set_maximized`）。
#[cfg(not(windows))]
#[must_use]
pub fn show_window_maximized(_window: &slint::Window) -> bool {
    false
}

/// 取当前窗口所在（Windows）或主屏（其他平台）可用内容区（物理像素），供
/// 恢复布局时按目标显示器约束最小窗口尺寸（T-FIX-2020076）。
#[must_use]
pub fn work_area_for(pos: (i32, i32), size: (u32, u32)) -> Option<PhysicalArea> {
    work_area_around(pos, size)
}

/// 主屏工作区（物理像素）；读不到 ⇒ `None`。
#[must_use]
pub fn primary_work_area() -> Option<PhysicalArea> {
    primary_work_area_physical()
}

/// 纯函数：给定工作区与非客户区，算该显示器上**最大可用客户区**的逻辑尺寸
/// （向下取整；按最大化/普通窗口客户区都不超过的口径）。
///
/// 用于约束 Slint 根窗口的最小尺寸：最小尺寸一旦大于最大化后的客户区高度，
/// Slint 布局在最大化时会把根窗口高度夹回最小高度，随后窗口适配器把这一
/// 高度重新下发给 winit，Windows 便取消最大化（T-FIX-2020076）。返回的
/// 上限采用保守非客户区（见 [`frame_physical_conservative_at_scale`]），保证
/// 最小尺寸永远不超过最大化客户区。
#[must_use]
pub fn max_client_logical_in_work(work: PhysicalArea, frame: (u32, u32), scale: f64) -> (f64, f64) {
    let scale = sane_scale(scale);
    let client_w = work.width.saturating_sub(frame.0);
    let client_h = work.height.saturating_sub(frame.1);
    let w = (f64::from(client_w) / scale).floor().max(1.0);
    let h = (f64::from(client_h) / scale).floor().max(1.0);
    (w, h)
}

/// 纯函数：把期望的最小尺寸收进工作区客户区上限 `cap`（`None` = 不约束）。
#[must_use]
pub fn constrain_min_size(requested: (f64, f64), cap: Option<(f64, f64)>) -> (f64, f64) {
    match cap {
        Some((max_w, max_h))
            if max_w.is_finite() && max_h.is_finite() && max_w > 0.0 && max_h > 0.0 =>
        {
            (requested.0.min(max_w), requested.1.min(max_h))
        }
        _ => requested,
    }
}

/// 保守预测非客户区（物理像素）：在 [`frame_physical_at_scale`] 的基础上
/// 按 Windows 原生菜单条口径（`bMenu = 1`）取较大者，专供最小尺寸上限使用
/// （T-FIX-2020076）。窗口实际可能挂了原生菜单（实测有 HMENU，帧高比
/// `bMenu = 0` 预测多一条菜单），这里宁可多扣，绝不把最小尺寸放宽到
/// 最大化客户区之上；不用于普通窗口几何夹取，避免改动既有 restore 口径。
#[must_use]
pub fn frame_physical_conservative_at_scale(scale: f64) -> (u32, u32) {
    let predicted = frame_physical_at_scale(scale);
    #[cfg(windows)]
    {
        let dpi = (scale * 96.0).round();
        let dpi = if dpi.is_finite() && dpi >= 48.0 {
            dpi.min(f64::from(u32::MAX)) as u32
        } else {
            system_dpi()
        };
        let with_menu = frame_physical_at_dpi_menu(dpi, true);
        effective_frame_physical(predicted, Some(with_menu))
    }
    #[cfg(not(windows))]
    {
        predicted
    }
}

/// 按**给定缩放比**量非客户区（物理像素），供最小化快照把
/// `rcNormalPosition` 的外框矩形折回客户区尺寸。
#[must_use]
pub fn frame_physical_at_scale(scale: f64) -> (u32, u32) {
    frame_physical_for(scale as f32)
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
    frame_physical_at_dpi_menu(dpi, false)
}

/// Windows：按给定 DPI 量非客户区；`with_menu` 控制是否把菜单条算进高度。
#[cfg(windows)]
fn frame_physical_at_dpi_menu(dpi: u32, with_menu: bool) -> (u32, u32) {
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
    // 都是常量，不持有指针、不跨线程。普通几何预测用 `bMenu=0`（窗内 Slint
    // MenuBar 口径，T-FIX-2019283 F1）；最小尺寸保守上限传 `with_menu=true`。
    let ok = unsafe {
        AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, i32::from(with_menu), 0, dpi)
    };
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

    /// T-FIX-2019567：启动期 `scale_factor` 是 1.0 占位、不可信。窗口 DPI
    /// 优先；取不到窗口 DPI 时 1.0 占位不得再钉死为 1.0，响亮回退系统 DPI。
    #[test]
    fn startup_scale_distrusts_the_placeholder_one() {
        // 审计 R1564-1 单屏 150%：占位 1.0 + 系统 144 ⇒ 1.5（修复前误判 1.0）。
        let resolved = startup_scale(1.0, None, 144);
        assert_eq!(resolved.scale, 1.5);
        assert_eq!(resolved.source, StartupScaleSource::SystemDpiFallback);
        // 窗口 DPI 可用时以它为准：真在 100% 副屏不被系统 144 顶掉。
        let resolved = startup_scale(1.0, Some(96), 144);
        assert_eq!(resolved.scale, 1.0);
        assert_eq!(resolved.source, StartupScaleSource::WindowDpi);
        // 窗口 DPI 144、系统 96（副屏 150%）⇒ 1.5。
        assert_eq!(startup_scale(1.0, Some(144), 96).scale, 1.5);
        // Slint 已报非 1.0 ⇒ 不是占位，直接采信，不看系统 DPI。
        let resolved = startup_scale(1.5, None, 96);
        assert_eq!(resolved.scale, 1.5);
        assert_eq!(resolved.source, StartupScaleSource::WindowScale);
        // 全取不到 ⇒ 1.0 兜底；无效窗口 DPI（0）等同取不到。
        assert_eq!(startup_scale(1.0, None, 0).scale, 1.0);
        assert_eq!(startup_scale(1.0, Some(0), 144).scale, 1.5);
        assert_eq!(startup_scale(f32::NAN, None, 120).scale, 1.25);
    }

    /// T-FIX-2019567 审计数复演：2266×1086 物理工作区、150% 缩放。
    /// 修复前按 1.0 折算误判默认尺寸装得下，显示后 2400×1380 超屏；
    /// 启动解析给出 1.5 后默认尺寸必须收进工作区、恢复位置不漂移、
    /// 缺 `scale_milli` 的旧设置按真实当前缩放折算。
    #[test]
    fn startup_scale_keeps_first_start_inside_the_work_area() {
        let scale = startup_scale(1.0, None, 144).scale;
        let logical = Area::new(0.0, 0.0, 2266.0 / scale, 1086.0 / scale);
        let fitted = fit_preferred_in(logical);
        assert_ne!(fitted, PREFERRED, "默认尺寸装不进 150% 工作区，必须收小");
        assert!(
            logical.fits(fitted),
            "收小后的尺寸仍须在工作区内: {fitted:?}"
        );
        // 正常关闭重启：保存位置 (120, 30) 物理、尺寸不低于 MIN 且
        // 装得进工作区时，恢复后折回物理仍是 (120, 30)。
        let placement = plan_restored_placement(
            (2100, 1050),
            (120, 30),
            Some(1.5),
            scale,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 2266,
                height: 1086,
            }),
        );
        let (size, pos) = physical_rect_from_logical(placement.size, placement.pos, scale);
        assert_eq!(pos, (120, 30), "恢复位置不得逐次漂移");
        assert_eq!(size, (2100, 1050));
        // 保存尺寸本身超工作区（2400×1380）⇒ 夹进工作区，不再右下不可达。
        let oversized = plan_restored_placement(
            (2400, 1380),
            (120, 80),
            Some(1.5),
            scale,
            Some(PhysicalArea {
                x: 0,
                y: 0,
                width: 2266,
                height: 1086,
            }),
        );
        let (size, _pos) = physical_rect_from_logical(oversized.size, oversized.pos, scale);
        assert!(
            size.0 <= 2266 && size.1 <= 1086,
            "恢复尺寸不得超工作区: {size:?}"
        );
        // 旧设置缺 scale_milli：2400×1380 物理按真实当前缩放 1.5 折回 1600×920
        // 逻辑（修复前按 1.0 折、显示后变 3375×1541 一类放大）。
        let legacy = plan_restored_placement((2400, 1380), (0, 0), None, scale, None);
        assert_eq!(legacy.size, (1600.0, 920.0));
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

    /// T-FIX-2019966：预测非客户区偏小时按实测非客户区夹取，150% 审计数
    /// （工作区高 1086、客户区高 1029、预测非客户区高 58、实测高 88）
    /// 夹取后外框底边/右边不得越工作区；同时留红对照证明旧口径会越 30px。
    #[test]
    fn measured_frame_keeps_restored_geometry_inside_work_area() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let predicted = (24, 58);
        let measured = Some((24, 88));
        let placement = plan_restored_placement_for_work_area(
            (1800, 1029),
            (100, 0),
            Some(1.5),
            1.5,
            Some(work),
            predicted,
            measured,
        );
        assert!(placement.clamped);
        let frame = effective_frame_physical(predicted, measured);
        assert_eq!(frame, (24, 88));
        assert_eq!(effective_frame_physical((24, 58), Some((20, 88))), (24, 88));
        assert_eq!(effective_frame_physical((24, 58), None), (24, 58));
        let ((w, h), (x, y)) = physical_rect_from_logical(placement.size, placement.pos, 1.5);
        assert!(x >= 0 && y >= 0);
        assert!(
            i64::from(x) + i64::from(w) + i64::from(frame.0) <= i64::from(work.width),
            "outer right {} exceeds work width {}",
            i64::from(x) + i64::from(w) + i64::from(frame.0),
            work.width
        );
        assert!(
            i64::from(y) + i64::from(h) + i64::from(frame.1) <= i64::from(work.height),
            "outer bottom {} exceeds work height {}",
            i64::from(y) + i64::from(h) + i64::from(frame.1),
            work.height
        );
        assert!(
            h + frame.1 <= 1086,
            "150% scenario outer height {} > 1086",
            h + frame.1
        );
        // 红对照：只按预测 58 夹取时客户区高 1028，加实测非客户区 88 后
        // 外框高 1116，越过工作区 30px（修复前缺陷）。
        let predicted_only = plan_restored_placement(
            (1800, 1029),
            (100, 0),
            Some(1.5),
            1.5,
            client_area_from_work(work, predicted),
        );
        let ((old_w, old_h), (old_x, old_y)) =
            physical_rect_from_logical(predicted_only.size, predicted_only.pos, 1.5);
        assert!(old_x >= 0 && old_y >= 0 && old_w <= 1800);
        assert!(
            old_h + frame.1 > 1086,
            "red control must overflow: client {old_h} + frame 88"
        );
    }

    /// T-FIX-2019966：125% 对照（预测与实测非客户区一致）不得回退：
    /// 原本装得下的保存几何保持尺寸/位置不变且外框在工作区内。
    #[test]
    fn measured_frame_correction_does_not_regress_125_percent_control() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let frame = (20, 48);
        let placement = plan_restored_placement_for_work_area(
            (1500, 875),
            (100, 80),
            Some(1.25),
            1.25,
            Some(work),
            frame,
            Some(frame),
        );
        assert!(!placement.clamped);
        let ((w, h), (x, y)) = physical_rect_from_logical(placement.size, placement.pos, 1.25);
        assert_eq!((x, y), (100, 80));
        assert_eq!((w, h), (1500, 875));
        assert!(i64::from(x) + i64::from(w) + i64::from(frame.0) <= i64::from(work.width));
        assert!(i64::from(y) + i64::from(h) + i64::from(frame.1) <= i64::from(work.height));
    }

    /// T-FIX-2020118：150% 保存布局（scale_milli=null 旧设置）恢复路径，工作区
    /// 2266×1086、实测非客户区 22×86 时，原逻辑可用高度 1000/1.5=666.67；Slint
    /// 按整逻辑像素取整（实测客户区 1800×1001）+86=1087 越 1px。判据同时按
    /// Slint 整逻辑像素取整模型断言外框底边/右边不越工作区（旧口径红对照）。
    #[test]
    fn restored_150_percent_saved_layout_outer_rect_fits_work_area() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let predicted = (22, 56);
        let measured = Some((22, 86));
        let frame = effective_frame_physical(predicted, measured);
        assert_eq!(frame, (22, 86));
        let placement = plan_restored_placement_for_work_area(
            (1200, 700),
            (100, 80),
            None,
            1.5,
            Some(work),
            predicted,
            measured,
        );
        assert!(placement.clamped);
        let ((w, h), (x, y)) = physical_rect_from_logical(placement.size, placement.pos, 1.5);
        assert_eq!((x, y), (100, 0));
        assert!(!outer_rect_exceeds_work_area(
            (x, y),
            (w + frame.0, h + frame.1),
            work
        ));
        // 红对照：旧口径逻辑高度 666.6667 被 Slint 以整逻辑像素 667×1.5=1001
        // 落地（实机 client 1800×1001），+86=1087 > 1086。修复后逻辑高度取整为
        // 666（客户区 999），+86=1085 ≤ 1086。
        let rendered_w = ((placement.size.0 as f32).ceil() * 1.5_f32).round() as u32;
        let rendered_h = ((placement.size.1 as f32).ceil() * 1.5_f32).round() as u32;
        assert!(
            i64::from(x) + i64::from(rendered_w) + i64::from(frame.0) <= i64::from(work.width),
            "150% saved layout outer right {} exceeds work width {} (logical={}x{})",
            i64::from(x) + i64::from(rendered_w) + i64::from(frame.0),
            work.width,
            placement.size.0,
            placement.size.1
        );
        assert!(
            i64::from(y) + i64::from(rendered_h) + i64::from(frame.1) <= i64::from(work.height),
            "150% saved layout outer bottom {} exceeds work height {} (logical={}x{})",
            i64::from(y) + i64::from(rendered_h) + i64::from(frame.1),
            work.height,
            placement.size.0,
            placement.size.1
        );

        // 离屏同尺寸收口到 (0,0)，外框底边同样不得越 1px。
        let offscreen = plan_restored_placement_for_work_area(
            (1200, 700),
            (-5000, -5000),
            None,
            1.5,
            Some(work),
            predicted,
            measured,
        );
        let ((ow, oh), (ox, oy)) = physical_rect_from_logical(offscreen.size, offscreen.pos, 1.5);
        assert_eq!((ox, oy), (0, 0));
        assert!(!outer_rect_exceeds_work_area(
            (ox, oy),
            (ow + frame.0, oh + frame.1),
            work
        ));
        let off_rendered_h = ((offscreen.size.1 as f32).ceil() * 1.5_f32).round() as u32;
        assert!(
            i64::from(oy) + i64::from(off_rendered_h) + i64::from(frame.1)
                <= i64::from(work.height),
            "150% offscreen restored outer bottom {} exceeds work height {}",
            i64::from(oy) + i64::from(off_rendered_h) + i64::from(frame.1),
            work.height
        );
    }

    /// T-FIX-2019966：完全离屏矩形位置夹到 (0,0) 后，按实测非客户区
    /// 一并收口，外框右边/底边都不越工作区。
    #[test]
    fn offscreen_rect_with_measured_frame_clamps_fully_inside() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let predicted = (24, 58);
        let measured = Some((24, 88));
        let placement = plan_restored_placement_for_work_area(
            (2500, 1200),
            (-5000, -4000),
            Some(1.5),
            1.5,
            Some(work),
            predicted,
            measured,
        );
        assert!(placement.clamped);
        let frame = effective_frame_physical(predicted, measured);
        let ((w, h), (x, y)) = physical_rect_from_logical(placement.size, placement.pos, 1.5);
        assert_eq!((x, y), (0, 0));
        assert!(i64::from(x) + i64::from(w) + i64::from(frame.0) <= i64::from(work.width));
        assert!(i64::from(y) + i64::from(h) + i64::from(frame.1) <= i64::from(work.height));
        assert!(!outer_rect_exceeds_work_area(
            (x, y),
            (w + frame.0, h + frame.1),
            work
        ));
    }

    /// T-FIX-2019966：最大化恢复不得静默失败——第一次未最大化必须重试，
    /// 重试后仍未最大化必须产出响亮日志；且按实测非客户区夹取后最小窗口
    /// 外框装得进工作区，不会因客户区+非客户区超屏而阻塞最大化。
    #[test]
    fn maximized_restore_failure_is_loud_and_recoverable() {
        assert_eq!(
            maximized_verify_step(true, false),
            MaximizedVerifyStep::Done
        );
        assert_eq!(maximized_verify_step(true, true), MaximizedVerifyStep::Done);
        assert_eq!(
            maximized_verify_step(false, false),
            MaximizedVerifyStep::Retry
        );
        match maximized_verify_step(false, true) {
            MaximizedVerifyStep::GiveUp(reason) => {
                assert!(reason.contains("still not maximized"));
                assert!(reason.contains("actual state"));
            }
            other => panic!("expected loud failure log, got {other:?}"),
        }
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let predicted = (24, 58);
        let measured = Some((24, 88));
        assert!(
            1050 + 88 > work.height,
            "test premise: min-size client height 1050 + measured frame 88 exceeds work height"
        );
        let placement = plan_restored_placement_for_work_area(
            (1800, 1050),
            (0, 0),
            Some(1.5),
            1.5,
            Some(work),
            predicted,
            measured,
        );
        let frame = effective_frame_physical(predicted, measured);
        let ((w, h), (x, y)) = physical_rect_from_logical(placement.size, placement.pos, 1.5);
        assert!(x >= 0 && y >= 0);
        assert!(
            i64::from(x) + i64::from(w) + i64::from(frame.0) <= i64::from(work.width),
            "min-size window outer right exceeds work area"
        );
        assert!(
            i64::from(y) + i64::from(h) + i64::from(frame.1) <= i64::from(work.height),
            "min-size window outer bottom exceeds work area"
        );
    }

    /// T-FIX-2019966：恢复后真实外框核验能识别右边/底边越界。
    #[test]
    fn outer_rect_check_detects_right_and_bottom_overflow() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        assert!(!outer_rect_exceeds_work_area((0, 0), (2266, 1086), work));
        assert!(outer_rect_exceeds_work_area((1, 0), (2266, 1086), work));
        assert!(outer_rect_exceeds_work_area((0, 1), (2266, 1086), work));
        assert!(outer_rect_exceeds_work_area((-1, 0), (2266, 1086), work));
        assert!(!outer_rect_exceeds_work_area((24, 0), (2242, 1086), work));
    }

    /// T-FIX-2020076：150% 下工作区 2266×1086、实测非客户区 22×86；最大化客户区
    /// 高 1022 物理像素（681.33 逻辑）。布局拟合给出的最小高度 686 逻辑 (=1029
    /// 物理) 超过它，会被 Slint 根窗口最小高度夹回并触发约 600ms 自动还原；
    /// 最小尺寸上限必须收到 666 逻辑，使 666×1.5=999 ≤ 1022。
    #[test]
    fn min_size_cap_at_150_percent_prevents_maximized_client_conflict() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let frame = (22, 86);
        let cap = max_client_logical_in_work(work, frame, 1.5);
        assert_eq!(cap, (1496.0, 666.0));
        let constrained = constrain_min_size((1496.0, 686.0), Some(cap));
        assert_eq!(constrained, (1496.0, 666.0));
        let max_client_height_physical = work.height - (frame.1 - 22); // 最大化外框上下各溢 11px
        assert_eq!(max_client_height_physical, 1022);
        assert!(
            constrained.1 * 1.5 <= f64::from(max_client_height_physical),
            "min height {} logical must fit inside the maximized client height {max_client_height_physical}px",
            constrained.1
        );
        assert!(
            686.0 * 1.5 > f64::from(max_client_height_physical),
            "test premise: uncapped 686 logical exceeds maximized client height"
        );
        assert_eq!(constrain_min_size((1200.0, 700.0), None), (1200.0, 700.0));
    }

    /// T-FIX-2020076：125% 对照（工作区足够大、最小高度不冲突）不得误收。
    #[test]
    fn min_size_cap_at_125_percent_keeps_requested_min_when_roomy() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let frame = (20, 48);
        let cap = max_client_logical_in_work(work, frame, 1.25);
        assert!(cap.0 >= MIN.0 && cap.1 >= MIN.1);
        assert_eq!(
            constrain_min_size((1496.0, 686.0), Some(cap)),
            (1496.0, 686.0)
        );
    }

    /// T-FIX-2020076：保守非客户区至少不低估普通预测（Windows 原生菜单条口径）。
    #[cfg(windows)]
    #[test]
    fn conservative_frame_never_underestimates_prediction() {
        for scale in [1.0, 1.25, 1.5] {
            let predicted = frame_physical_at_scale(scale);
            let conservative = frame_physical_conservative_at_scale(scale);
            assert!(conservative.0 >= predicted.0);
            assert!(conservative.1 >= predicted.1);
        }
    }

    /// T-FIX-2020108：150% 全新默认布局（无 layout.window）启动必须按保守非客户区
    /// 拟合：工作区 2266×1086、保守帧 22×86 ⇒ 客户区 1496×666（物理 2244×999），
    /// 外框底边 999+86=1085 ≤ 1086；旧口径按预测帧 22×56 得客户区 686 逻辑
    /// （物理 1029），外框 1029+86=1115，越界 29px（红对照）。
    #[test]
    fn fresh_default_startup_placement_keeps_150_percent_outer_rect_inside_work_area() {
        let work = PhysicalArea {
            x: 0,
            y: 0,
            width: 2266,
            height: 1086,
        };
        let conservative = (22, 86);
        let plan = reset_placement_in_work(Some(work), 1.5, conservative);
        assert!(plan.area_found);
        assert_eq!(plan.size, (1496.0, 666.0));
        let pos = plan.pos.expect("work area available => centered position");
        let ((w, h), (x, y)) = physical_rect_from_logical(plan.size, pos, 1.5);
        assert_eq!((x, y), (0, 0));
        assert_eq!((w, h), (2244, 999));
        assert_eq!(
            y + h as i32 + conservative.1 as i32,
            1085,
            "new conservative plan outer bottom must fit 1086 work area"
        );
        assert!(!outer_rect_exceeds_work_area(
            (x, y),
            (w + conservative.0, h + conservative.1),
            work
        ));

        let cap = max_client_logical_in_work(work, conservative, 1.5);
        let min = constrain_min_size((plan.size.0.min(MIN.0), plan.size.1.min(MIN.1)), Some(cap));
        assert_eq!(min, (1200.0, 666.0));
        assert!(
            min.1 * 1.5 + f64::from(conservative.1) <= f64::from(work.height),
            "minimum height outer bottom must fit work area"
        );

        // 红对照：旧路径按 bMenu=0 预测帧 22×56 拟合，686 逻辑高（1029px）
        // 加实测帧 86px = 1115px > 1086px，越界 29px。
        let predicted_plan = reset_placement_in_work(Some(work), 1.5, (22, 56));
        assert_eq!(predicted_plan.size, (1496.0, 686.0));
        let ((old_w, old_h), (old_x, old_y)) =
            physical_rect_from_logical(predicted_plan.size, predicted_plan.pos.unwrap(), 1.5);
        assert_eq!((old_w, old_h), (2244, 1029));
        assert_eq!(old_y + old_h as i32 + 86, 1115);
        assert_eq!(1115 - i32::try_from(work.height).unwrap(), 29);
        assert!(outer_rect_exceeds_work_area(
            (old_x, old_y),
            (old_w + 22, old_h + 86),
            work
        ));
    }

    /// T-FIX-2020108：Windows 全新默认布局拟合帧必须取保守口径（含原生菜单帧），
    /// 不能取 bMenu=0 的预测值；旧实现取预测值在本判据下为红。
    #[cfg(windows)]
    #[test]
    fn fresh_default_startup_fit_reserves_conservative_frame() {
        let predicted = frame_physical_at_scale(1.5);
        let conservative = frame_physical_conservative_at_scale(1.5);
        assert!(
            conservative.1 > predicted.1,
            "test premise: 150% native menu must grow frame height: {conservative:?} vs {predicted:?}"
        );
        assert_eq!(
            startup_fit_frame_at_scale(1.5),
            conservative,
            "fresh default layout fitting must reserve the conservative non-client frame"
        );
    }
}
