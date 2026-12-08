//! 自动化泳道的**投影**（纯函数、**零 Slint 依赖**）：`TrackV3::automation_lanes` → 可注入的折线。
//!
//! 规范来源 (Normative) / 上游接入点：
//! - `[MODEL-AST-002]` 泳道挂在 `TrackV3::automation_lanes`（`BTreeMap<AutomationTarget,
//!   AutomationLane>`），界面只读它；
//! - `[MODEL-AST-003]` 迭代顺序由 `BTreeMap` 的键序（`AutomationTarget::Ord`）保证确定；
//! - `[MODEL-AST-001]` / `[ARCH-DET-001]` 位置**一律**由整数 tick 经 [`crate::bridge::tick_to_px`]
//!   导出（本模块**没有**第二套 tick → 像素换算，也**没有**任何浮点累加）；
//! - `[UI-NOTE-002]` 坐标映射的投影侧一半；`[UI-TEST-001]` §12.2 语义 ID；
//! - ADR-0001 **D28**：投影层零 Slint；唯一注入点在 [`crate::host`]。
//!
//! `docs/ledger/model-automation-notes.md` §5 给了界面侧**唯一**的接入口径，本模块逐条照做：
//!
//! | 该调什么 | 本模块的落点 |
//! | :--- | :--- |
//! | `lane.unit()` 画轴标签 | [`AutomationLaneView::unit`] / `unit_symbol` / `axis_label` |
//! | `lane.effective_domain()` 定纵轴（`None` ⇒ 用曲线最值自适应；退化时扩展 1%） | [`AutomationLaneView::domain_min`] / `domain_max` / `domain_adaptive` / `domain_state` |
//! | `lane.points_in_tick_order()` 画折线（相邻两点之间按左端点的 `curve` 采样 `ease`） | [`AutomationLaneView::points`]（每个采样点一个顶点）与 [`AutomationLaneView::samples`]（含缓动细采样） |
//! | `lane.read_enabled` / `lane.write_mode` 画开关与录制臂 | `read_enabled` / `write_mode` / `write_label` / `badge` |
//!
//! ## 为什么这里**没有**插值公式（本模块最重要的一条约束）
//!
//! 每一个顶点的值都来自模型层的那**一个**求值入口：
//!
//! - 采样点上的顶点：`lane.value_at(point.tick)` 逐位精确（模型文档 §2.2 的边界口径）；
//! - 采样点之间的缓动顶点：`project.automation_value_at(&target, tick)`。
//!
//! 本模块**不 import** `CurveType`、**不写** `ease`/`interpolate` 的任何形式 —— 因此
//! "app 里另写一份插值"这件事在**类型层面**就无法发生（不是靠注释承诺）。判据
//! `drawn_values_come_from_the_model_evaluation_entry` 把这条钉在数值上。
//!
//! ## 纵向映射的口径（值域 → 像素）
//!
//! [`AutomationAxis`] 把闭区间 `[min, max]` 线性映射到车道带的 `[0, height_px]`
//! （**y 向下**：值越大 y 越小）：
//!
//! ```text
//! fraction(value) = (value − min) / (max − min)        // 0.0 = 轴底, 1.0 = 轴顶
//! y_offset(value) = (1 − fraction) × height_px
//! ```
//!
//! 三个边界是**显式**的（都有判据）：
//!
//! | 情形 | fraction | 理由 |
//! | :--- | :--- | :--- |
//! | `min == max`（退化区间，例如自适应时曲线是常量） | `0.5` | 常量曲线画在带**正中**；除以 0 会得到 `NaN`/`±∞`，那是最难查的一类界面缺陷 |
//! | `value` 非有限 | `0.5` | 同上（投影不假设输入可信） |
//! | `value` 落在区间外 | 钳到 `0` / `1` | **只钳像素**：模型文档明确"`domain` 不是合法值钳位"（它只是显示域）⇒ 顶点里的 `value` 保留原始值，只有 `y` 被钉进车道带内 |
//!
//! ## 纵向布局（一条轨道上的多条泳道）
//!
//! 一条轨道可以有多个目标（音量 / 声相 / 发送 / 设备参数 / 宏），因此一条车道行里可能有
//! 多条泳道。本模块按 **`BTreeMap` 键序**把它们**等分**成多条带（`band_y` / `band_height`），
//! 于是"多泳道叠加"不是静默丢数据，而是"一条泳道一条带、顺序确定、几何可判据"。
//!
//! ## 带几何来自投影的**行几何**（`ADR-0004` S0，唯一事实源）
//!
//! 本模块**不再自己算**行偏移。行几何由 [`crate::bridge::track_rows`] 用**前缀和**
//! 算一次（`RowGeometry { y, stride }`），[`project_lanes_with_rows`] 直接消费它：
//!
//! ```text
//! usable      = row.stride − 2×INSET                        // 行槽高 − 自动化带上下内缩
//! band_height = usable / lane_count
//! band_y      = row.y + INSET + band_height × band_index
//! ```
//!
//! 旧版这里是 `TRACK_LANE_HEIGHT_PX * track_index`（乘法），与 `.slint` 的
//! `42px + 56px * track_index` 各算一份 —— `automation.rs:64` 自己把那份耦合记为
//! "已知的耦合"。S0 之后**只有一份**：包头 / 车道 / 剪辑（[`crate::bridge::TrackView`] /
//! [`crate::bridge::ClipView`]）与自动化带都从 `track_rows` 派生，`.slint` 侧零行算术。
//! 判据 `lane_element_ids_match_the_slint_template` 把"`.slint` 不做行算术、几何来自注入数组"
//! 钉在文本上；判据 `automation_bands_lie_inside_their_rows` 把带落在行内钉在数值上。
//!
//! 纵向**值域 → 像素**的映射仍在本模块（[`AutomationAxis`]），与行几何无关：行几何说
//! "这条带在屏幕上的哪一块"，[`AutomationAxis`] 说"曲线值在这块里画多高"。
//!
//! ## 没画的（如实登记，不是静默降级）
//!
//! - **末点之后的保持段不画**：画到哪里属于视口 / 工程长度的口径（`[UI-NOTE-001]`），
//!   本模块不发明工程结束 tick；
//! - **主总线轨道的泳道不画**：编排视图没有主总线的车道行（主总线是调音台的通道条），
//!   因此 `master_bus_track_id` 那条轨道上的泳道被**跳过**（判据断言跳过是有意的）；
//! - **写入方向（拖动编辑 / 录制落点）不做**：本模块只有"模型 → 视图"一个方向（D28）。

use std::collections::HashSet;
use std::fmt::Write as _;

use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationUnit, AutomationValueDomain,
    AutomationWriteMode, TrackV3, YebanProjectV1,
};

use crate::bridge::{BridgeError, tick_to_px};
use crate::cli::Language;

/// 编排视图里第 0 行车道的顶沿 y（逻辑像素）。
///
/// 它**不是**界面里的字面量：它喂给 [`crate::bridge::track_rows`] 的**前缀和**
/// （`.slint` 在 `ADR-0004` S0 之后读投影注入的 `track-ys`，自己不做行算术）。
pub const TRACK_LANE_TOP_PX: f32 = 42.0;

/// 编排视图一条车道行的**行槽高**（相邻两行顶沿之差，逻辑像素）。
///
/// 同一个数喂给 [`crate::bridge::track_rows`]；S0 里它逐行相同，S1（每轨高度）会
/// 让 `RowGeometry::stride` 逐行不同，而这一常量仍是**默认行高**。
pub const TRACK_LANE_HEIGHT_PX: f32 = 56.0;

/// 自动化曲线带在车道内的纵向内缩（上下各一份，逻辑像素）。
///
/// 存在的理由不只是好看：带高必须是**有限正数**，否则元素几何退化成 0 高 ——
/// 而 0 面积/亚像素的元素会被上游裁剪语义过滤掉，于是"语义 ID 登记了却查不到"
/// （`docs/ledger/app-binding-notes.md` §4.1 踩过同一类问题）。
pub const AUTOMATION_BAND_INSET_PX: f32 = 2.0;

/// 折叠后泳道带的高度（逻辑像素，T-FIX-2014247）：只留标题行。
///
/// 与总览面板折叠态的 22px 同款；标签层的写模式按钮高 `max(20px, 带高 - 4px)`，
/// 22px 带恰好放得下。`project_lanes_with_rows_folded` 在行可用高不足时会把它往下钳，
/// 因此它只是"想要"的标题高，不是无条件保证。
pub const AUTOMATION_LANE_FOLDED_HEIGHT_PX: f32 = 22.0;

/// 未折叠带在折叠分配里的保底带高（逻辑像素，T-FIX-2014247）。
///
/// 折叠带封顶 `(可用高 - 未折叠数 × 本常量) / 折叠数`：再多折叠带也不能把一条未折叠
/// 带压到本常量以下（0 面积元素会被上游裁剪语义过滤，见 `AUTOMATION_BAND_INSET_PX` 的注记）。
pub const AUTOMATION_LANE_MIN_UNFOLDED_BAND_PX: f32 = 8.0;

/// 相邻两个采样点之间插入多少段**缓动细采样**（段的端点是采样点本身）。
///
/// 为什么需要它：模型口径是"相邻两点之间按**左端点**的 `curve` 插值"（分段曲线，不是阶梯），
/// 而 Slint 的 `Path` 只画折线。用 `S` 段折线逼近一段曲线，误差随 `S` 下降；`S = 8` 时
/// 一条 3840 tick 的段每 480 tick 一个顶点（默认缩放下 16px 一段）。
///
/// 它**不是**插值实现：每个顶点的高度来自模型求值入口（见模块文档）。
pub const AUTOMATION_EASE_SAMPLES_PER_SEGMENT: u64 = 8;

/// 静态投影的求值 tick（"当前值"取哪一刻）。
///
/// **为什么默认是常量**：走带位置属**会话运行态**（`[MODEL-ISO-001]` 的第二层），
/// `YebanProjectV1` 里没有它，投影函数的默认值不发明。`0` = 工程起点，是一个确定且
/// 可判据的取值点。
///
/// ⭐ 生产的"当前值"已经跟着播放头走：`host::project_with_view_state` 把窗口的
/// `playhead-ticks` 交给投影（[`project_lanes_at_cursor`]），播放推进期间由
/// `host::ProductionLoop::tick` 用 [`labels_at_cursor`] 逐跳重算标签。
/// 装配态 `playhead-ticks = 0` ⇒ 与本常量逐位同值，默认帧不变。
pub const AUTOMATION_CURSOR_TICK: u64 = 0;

/// 纵向值域的状态（界面与判据都读这一个枚举，不各自猜 `adaptive` 布尔）。
///
/// `Fixed` / `Adaptive` 是**可逆映射**的两种来源；`Degenerate` 是曲线（或显式域）
/// 只有一个取值时的人为扩展区间 —— 不扩展就没有可点击的纵向范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationDomainState {
    /// 目标或泳道给出了正的显式取值域。
    Fixed,
    /// 没有固有 / 显式取值域，按曲线最值自适应，且最值有正跨度。
    Adaptive,
    /// 曲线只有一个值（单点或平线），或显式域 `min == max`；已围绕该值扩展。
    Degenerate,
}

impl AutomationDomainState {
    /// 轴标签后缀；`Fixed` 不写后缀（保持既有 `dB [-60.0, 12.0]` 形态）。
    ///
    /// 两种状态词都走 `i18n` 词表；前置空格留在拼接处，避免让译者在 msgid
    /// 里维护不可见字符。
    #[must_use]
    pub fn axis_suffix(self) -> String {
        match self {
            Self::Fixed => String::new(),
            Self::Adaptive => format!(" {}", crate::tr!("自适应")),
            Self::Degenerate => format!(" {}", crate::tr!("退化")),
        }
    }

    /// 指定语言的轴后缀（界面切语言时重标用；运行路径走 [`Self::axis_suffix`]）。
    #[must_use]
    pub(crate) fn axis_suffix_in(self, lang: Language) -> String {
        match self {
            Self::Fixed => String::new(),
            Self::Adaptive => format!(" {}", crate::i18n::tr_in(lang, "自适应")),
            Self::Degenerate => format!(" {}", crate::i18n::tr_in(lang, "退化")),
        }
    }
}

/// 退化值域的半宽比例：以常值为中心，取 `max(|值|, 1.0) × 1%`。
///
/// 1% 是**界面量程**，不是参数语义：它只让单点/平线泳道在带内可点出不同值，
/// 不伪装成模型给出的合法区间。参数真实范围仍由设备自己的契约负责。
pub const DEGENERATE_DOMAIN_HALF_WIDTH_RATIO: f32 = 0.01;

/// 退化值域 → 一个围绕常值的有限正跨度区间（中心保持为原值）。
///
/// 极端量级时单侧可能溢出：夹到有限端点后仍保证 `max > min`；若仍无法分开，
/// 退回原值两侧的 `f32::MIN_POSITIVE` 邻域（正常参数值不会走到这里）。
fn degenerate_domain(center: f32) -> (f32, f32) {
    let magnitude = center.abs().max(1.0);
    let half = magnitude * DEGENERATE_DOMAIN_HALF_WIDTH_RATIO;
    let mut min = center - half;
    let mut max = center + half;
    if !min.is_finite() {
        min = -f32::MAX;
    }
    if !max.is_finite() {
        max = f32::MAX;
    }
    if max <= min {
        min = center;
        max = center + f32::MIN_POSITIVE;
    }
    if max <= min {
        min = center - f32::MIN_POSITIVE;
        max = center;
    }
    (min, max)
}

/// 值域 → 车道带像素的**唯一**映射（纯计算，可判据）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationAxis {
    /// 取值域下界（`<= max`）。
    pub min: f32,
    /// 取值域上界（`>= min`）。
    pub max: f32,
    /// 车道带的高度（逻辑像素，`> 0` 时元素才可被语义寻址）。
    pub height_px: f32,
}

impl AutomationAxis {
    /// 由取值域与带高构造。
    #[must_use]
    pub const fn new(min: f32, max: f32, height_px: f32) -> Self {
        Self {
            min,
            max,
            height_px,
        }
    }

    /// 归一化位置：`0.0` = 轴底（`min`），`1.0` = 轴顶（`max`）。
    ///
    /// 退化区间（`max − min <= 0`，含 `NaN`）与非有限值一律给 `0.5`（带正中）——
    /// 见模块文档的三条边界。
    #[must_use]
    pub fn fraction(self, value: f32) -> f32 {
        let span = self.max - self.min;
        // `!span.is_finite()` 一并挡住 `NaN` 与 `±∞`：`NaN <= 0.0` 是假，
        // 只写比较会漏掉 `NaN`（而 `NaN` 会一路污染到像素）。
        if !span.is_finite() || span <= 0.0 || !value.is_finite() {
            return 0.5;
        }
        ((value - self.min) / span).clamp(0.0, 1.0)
    }

    /// 带内相对 y（逻辑像素，**y 向下**）：值越大越靠上。
    #[must_use]
    pub fn y_offset(self, value: f32) -> f32 {
        (1.0 - self.fraction(value)) * self.height_px
    }

    /// 带内相对 y（逻辑像素）反算数值：`y_offset` 越大越靠下（值越小）。
    #[must_use]
    pub fn value_at_y(self, y_offset: f32) -> f32 {
        let span = self.max - self.min;
        if !span.is_finite() || span <= 0.0 || self.height_px <= 0.0 || !y_offset.is_finite() {
            return self.min;
        }
        let fraction = (1.0 - (y_offset / self.height_px)).clamp(0.0, 1.0);
        self.min + fraction * span
    }
}

/// 折线上的一个顶点（**已经换算好的逻辑像素**，界面不做任何算术）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationVertex {
    /// 该顶点的 tick。
    pub tick: u64,
    /// 该 tick 处的自动化值（**原始值**，越出显示域时**不**被钳位）。
    pub value: f32,
    /// 时间轴相对 x（逻辑像素，`= tick_to_px(tick)`，与 clips / notes 同一套换算）。
    pub x: f32,
    /// 车道带内相对 y（逻辑像素，由 [`AutomationAxis::y_offset`] 得出）。
    pub y: f32,
}

/// 一条自动化泳道的投影结果。
///
/// 字段分四组：**身份**（哪些能在控件树里寻址）、**轴**（单位与值域）、
/// **开关**（读/写状态）、**几何**（折线顶点与 `Path` 指令）。
#[derive(Debug, Clone, PartialEq)]
pub struct AutomationLaneView {
    /// 视图内泳道序号（轨道序 → `AutomationTarget::Ord` 序）。
    pub index: usize,
    /// 稳定的语义元素 ID：`track-{i}-automation-{target_key}-lane`（`[UI-TEST-001]` §12.2）。
    pub element_id: String,
    /// 模型的原始目标 —— 判据用它重新调用**唯一求值入口**（`automation_value_at`）。
    pub target: AutomationTarget,
    /// 目标短名的**结构化来源**（T-FIX-2005668）：各语取值由
    /// [`AutomationTargetDisplay::label_in`] 派生，中文串仍见 `target_label`。
    pub target_display: AutomationTargetDisplay,
    /// 目标键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` / `macro-{i}`）：
    /// 元素 ID 的第三段，也是"同一轨道上多个目标不撞车"的保证。
    pub target_key: String,
    /// 目标的人类可读短名（`音量` / 声相 / 设备参数名 …）。
    pub target_label: String,
    /// 目标所属音轨在视图里的序号（= `track-{i}` 的 `i`；主总线不计入）。
    pub track_index: usize,
    /// 目标音轨的身份规范文本。
    pub track_id: String,
    /// 目标音轨的显示名。
    pub track_name: String,
    /// 单位（**由目标派生**：`AutomationLane::unit()`，不是第二份事实源）。
    pub unit: AutomationUnit,
    /// 单位符号（`dB` / 空串），进轴标签与无障碍标签。
    pub unit_symbol: String,
    /// 纵轴下界（`effective_domain().min()`，或自适应时曲线的最小值）。
    pub domain_min: f32,
    /// 纵轴上界。
    pub domain_max: f32,
    /// 是否**自适应**（`effective_domain()` 为 `None`，即按曲线最值定纵轴）。
    pub domain_adaptive: bool,
    /// 值域状态：固定 / 自适应 / 退化（退化时 `domain_min..domain_max` 是围绕
    /// 曲线常值扩展出的可点击区间，不是模型声明的合法参数范围）。
    pub domain_state: AutomationDomainState,
    /// 纵轴文本（如 `dB [-60.0, 12.0]` / `[200.0, 4000.0] 自适应`），界面直接画。
    pub axis_label: String,
    /// 读开关（`AutomationLane::read_enabled`）。
    pub read_enabled: bool,
    /// 写模式（`AutomationLane::write_mode`）。
    pub write_mode: AutomationWriteMode,
    /// 写模式的界面短名（`关` / `写入` / `触碰` / `锁存`）。
    pub write_label: &'static str,
    /// 角标文本（`读关` / `● 触碰` / `读关 · ● 触碰` / 空串），界面直接画。
    pub badge: String,
    /// 该泳道是否在实时侧没有落点（T-FIX-529）。
    ///
    /// 与 [`engine_host::unapplied_automation_lanes`] **同一个谓词**
    /// （[`engine_host::automation_lane_is_unapplied`]）⇒ 界面角标的"未落地
    /// （仅导出）"标记数与 breakdown 各列逐条相等；关掉的泳道不标。
    pub unapplied: bool,
    /// 无障碍标签：`"{轨道} · {目标} 自动化 {值}{单位}"`（读关闭 / 空泳道有各自的分支）。
    pub label: String,
    /// 本投影的求值 tick（[`AUTOMATION_CURSOR_TICK`] 或注入值）。
    pub cursor_tick: u64,
    /// `automation_value_at(target, cursor_tick)` 的结果（`None` = 无可用自动化值）。
    ///
    /// **它一定经过模型的那一个入口**，因此它已经遵守了 `read_enabled` 与"空泳道"的语义。
    pub value_at_cursor: Option<f32>,
    /// `target.static_value(&project)`（"没有自动化值"时的静态值），失败时 `None`。
    pub static_value: Option<f32>,
    /// 目标是否在文档里真的存在（`AutomationTarget::validate_against`）。
    pub target_reconciled: bool,
    /// 车道带顶沿（画布相对 y，逻辑像素）。
    pub band_y: f32,
    /// 车道带高度（逻辑像素）。
    pub band_height: f32,
    /// 该泳道是否已折叠（T-FIX-2014247）：只留标题行，曲线区隐藏；折叠不改自动化数据。
    pub folded: bool,
    /// **每个采样点一个**顶点，按 `(tick, point_id)` 序（`[MODEL-AST-003]` 的确定顺序）。
    ///
    /// 同一 tick 上可能有多个采样点（模型允许）⇒ `tick`/`x` 是**非递减**而不是严格递增。
    pub points: Vec<AutomationVertex>,
    /// 画出来的折线顶点：含首点之前的**保持**顶点与相邻点之间的**缓动**细采样。
    ///
    /// `tick` 严格递增（同一个 tick 上由 `(tick, point_id)` 的最大者胜出 —— 与模型
    /// 求值的同 tick 裁决完全一致）。
    pub samples: Vec<AutomationVertex>,
    /// Slint `Path` 的 `commands`（局部坐标，相对车道带左上角）。
    pub path_commands: String,
}

impl AutomationLaneView {
    /// 采样点数量（= `points.len()`，判据 ② 的分母）。
    #[must_use]
    pub fn point_count(&self) -> usize {
        self.points.len()
    }

    /// 画出折线的顶点数量（`samples.len()`）。
    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// 在**另一个**求值 tick 上重算这条泳道的无障碍标签（`cursor_tick` 随走带移动）。
    ///
    /// 格式只走 [`lane_label`] / [`label_state`] 这**一份**实现：投影期（[`project_lane`]）
    /// 与走带期（本方法）拼出的标签在同一个 tick 上逐字相同
    /// （判据 `label_at_cursor_agrees_with_the_projection_at_the_same_tick`）。
    ///
    /// 只重算**标签**：几何（`band_y` / 折线 / 轴）与求值 tick 无关，不因播放头移动而变。
    #[must_use]
    pub fn label_at_cursor(&self, project: &YebanProjectV1, cursor_tick: u64) -> String {
        self.label_at_cursor_in(project, cursor_tick, Language::ZhCn)
    }

    /// [`AutomationLaneView::label_at_cursor`] 的语言化版本（T-FIX-2005668）。
    #[must_use]
    pub fn label_at_cursor_in(
        &self,
        project: &YebanProjectV1,
        cursor_tick: u64,
        lang: Language,
    ) -> String {
        // 与 [`project_lane`] 同一个求值入口（它已遵守 `read_enabled` / 空泳道两语义）。
        let value = project
            .automation_value_at(&self.target, cursor_tick)
            .ok()
            .flatten();
        self.label_with(value, lang)
    }

    /// 本泳道目标短名在 `lang` 下的取值（有名字的设备参数 / 宏原样返回）。
    #[must_use]
    pub fn target_short_in(&self, lang: Language) -> String {
        self.target_display.label_in(lang)
    }

    /// 本泳道写模式短名在 `lang` 下的取值。
    #[must_use]
    pub fn write_short_in(&self, lang: Language) -> &'static str {
        write_label_in(self.write_mode, lang)
    }

    /// 本泳道角标在 `lang` 下的文本（`读关` / `● 触碰` / 组合 / 空串）。
    #[must_use]
    pub fn badge_text_in(&self, lang: Language) -> String {
        badge_in(self.read_enabled, self.write_mode, lang)
    }

    /// 本泳道在**投影期**求值点上的完整无障碍标签（`lang` 语）。
    #[must_use]
    pub fn label_in(&self, lang: Language) -> String {
        self.label_with(self.value_at_cursor, lang)
    }

    /// 用给定的求值值拼完整标签（`label_in` / `label_at_cursor_in` 共用的唯一实现）。
    fn label_with(&self, value: Option<f32>, lang: Language) -> String {
        lane_label_in(
            &LabelParts {
                track_name: &self.track_name,
                target_label: &self.target_short_in(lang),
                unit: self.unit,
                value,
                static_value: self.static_value,
                reconciled: self.target_reconciled,
                read_enabled: self.read_enabled,
                has_points: !self.points.is_empty(),
                write_mode: self.write_mode,
            },
            lang,
        )
    }
}

/// 全部泳道在某个求值 tick 上的标签（与 `lanes` 逐项对齐）。
///
/// 走带推进时宿主每一跳用它把 `automation-lane-labels` 跟到播放头
/// （`host::ProductionLoop::tick`）；投影期的标签由 [`project_lane`] 在**同一个**格式函数上拼出。
#[must_use]
pub fn labels_at_cursor(
    project: &YebanProjectV1,
    lanes: &[AutomationLaneView],
    cursor_tick: u64,
) -> Vec<String> {
    labels_at_cursor_in(project, lanes, cursor_tick, Language::ZhCn)
}

/// [`labels_at_cursor`] 的语言化版本（T-FIX-2005668）。
#[must_use]
pub fn labels_at_cursor_in(
    project: &YebanProjectV1,
    lanes: &[AutomationLaneView],
    cursor_tick: u64,
    lang: Language,
) -> Vec<String> {
    lanes
        .iter()
        .map(|lane| lane.label_at_cursor_in(project, cursor_tick, lang))
        .collect()
}

/// 目标 → 元素 ID 的第三段（**唯一**的目标命名口径）。
///
/// 口径（每个 `AutomationTarget` 变体都能唯一确定一个键）：
///
/// | 变体 | 键 | 例子 |
/// | :--- | :--- | :--- |
/// | `TrackVolume` | `volume` | `track-0-automation-volume-lane` |
/// | `TrackPan` | `pan` | `track-1-automation-pan-lane` |
/// | `SendGain { edge_id }` | `send-{edge_id}` | `track-0-automation-send-01J8…-lane` |
/// | `DeviceParam { slot, param }` | `device-{slot}-{param}` | `track-0-automation-device-0-0-lane` |
/// | `Macro { macro_index }` | `macro-{index}` | `track-2-automation-macro-0-lane` |
#[must_use]
pub fn target_key(target: &AutomationTarget) -> String {
    match target {
        AutomationTarget::TrackVolume { .. } => "volume".to_owned(),
        AutomationTarget::TrackPan { .. } => "pan".to_owned(),
        AutomationTarget::SendGain { edge_id, .. } => {
            format!("send-{}", edge_id.to_canonical_string())
        }
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => format!("device-{slot_index}-{param_index}"),
        AutomationTarget::Macro { macro_index, .. } => format!("macro-{macro_index}"),
        // ⭐ `#341`：`cc-{controller}`（控制器号本身唯一 ⇒ 段内不再加前缀）。
        AutomationTarget::MidiCc { controller, .. } => format!("cc-{controller}"),
    }
}

/// 泳道的语义元素 ID（**唯一**的拼接口径）。
///
/// `ui/arrangement.slint` 用同一组字面段拼出它
/// （`"track-" + 轨道序号 + "-automation-" + 目标键 + "-lane"`）；
/// 两侧一致性由 `elements::slint_accessible_ids_and_registry_cover_each_other` 与
/// 文本层判据 `lane_element_ids_match_the_slint_template` 共同钉住。
#[must_use]
pub fn lane_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-lane")
}

/// 泳道写模式按钮的语义元素 ID（与 [`lane_element_id`] 同一套字面段，后缀 `-write-mode`）。
///
/// `ui/arrangement.slint` 在每条泳道的标签层画一个按钮，ID 逐字由本函数拼出；
/// `elements.rs` 的注册表用同一个函数登记，因此控件树与无头注册表不会各说一套。
#[must_use]
pub fn write_mode_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-write-mode")
}

/// 泳道折叠开关的语义元素 ID（与 [`lane_element_id`] 同一套字面段，后缀 `-fold-toggle`）。
///
/// `ui/arrangement.slint` 在每条泳道的标签层画一个开关，ID 逐字由本函数拼出；
/// `elements.rs` 的注册表用同一个函数登记，因此控件树与无头注册表不会各说一套。
#[must_use]
pub fn fold_toggle_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-fold-toggle")
}

/// 值 → 文本（**唯一**的数值格式化口径）。
///
/// dB 用一位小数（与 `TrackView::volume_display` 的 `{:.1}` 同形态，界面上不会出现
/// 两种精度）；其余单位用三位小数（`-1.000` / `0.500` / `1200.000`）。
/// 非有限值 → `"-"`（诚实输出，不"修成 0"）。
#[must_use]
pub fn value_text(unit: AutomationUnit, value: f32) -> String {
    if !value.is_finite() {
        return "-".to_owned();
    }
    let number = match unit {
        AutomationUnit::Decibels => format!("{value:.1}"),
        AutomationUnit::Normalized | AutomationUnit::Bipolar | AutomationUnit::Native => {
            format!("{value:.3}")
        }
    };
    let symbol = unit.symbol();
    if symbol.is_empty() {
        number
    } else {
        format!("{number} {symbol}")
    }
}

/// `AutomationWriteMode` → 界面短名。
///
/// ⭐ T-FIX-531：本线只暴露 **Off / Touch** 两态。`Write` / `Latch` 仍可能从旧工程
/// 里读出来，但当前录制入口只有“手势松手写一点”，没有走带持续写入或锁存续写，
/// 所以它们在界面上统一按 **Touch** 显示、按 Touch 语义录制，⛔ 不再显示
/// “写入 / 锁存”这两个实际行为不存在的第三态。
#[must_use]
pub fn write_label(mode: AutomationWriteMode) -> &'static str {
    write_label_in(mode, Language::ZhCn)
}

/// 写模式两态的**九语表**（顺序 = [`Language::ALL`]）。
///
/// T-FIX-2005668（审计 236 F1/F2）：`关` / `触碰` 此前是裸中文字面量，界面角标与
/// 写模式按钮在八语下都显示中文。模型侧动态字符串不进 `.slint` 的 `@tr` 词表
/// （`docs/app-i18n-notes.md` §1.2 与 `COMMIT_REJECTION_LABELS` 前例），走本表。
const WRITE_OFF_IN: [&str; 9] = [
    "关",
    "Off",
    "Arrêt",
    "Apagado",
    "Desligado",
    "オフ",
    "꺼짐",
    "Выкл.",
    "Aus",
];
/// 见 [`WRITE_OFF_IN`]。
const WRITE_TOUCH_IN: [&str; 9] = [
    "触碰",
    "Touch",
    "Touche",
    "Toque",
    "Toque",
    "タッチ",
    "터치",
    "Касание",
    "Touch",
];
/// 角标里的「读关闭」短标记（九语，顺序 = [`Language::ALL`]）。
const READ_OFF_IN: [&str; 9] = [
    "读关",
    "Read off",
    "Lecture arrêt",
    "Lectura apag.",
    "Leitura deslig.",
    "読みOFF",
    "읽기꺼짐",
    "Чтение выкл.",
    "Lesen aus",
];

/// [`Language::ALL`] 里的下标（认不出的语言退回源语言，与 `current_language()` 同款）。
fn lang_index(lang: Language) -> usize {
    Language::ALL
        .iter()
        .position(|candidate| *candidate == lang)
        .unwrap_or(0)
}

/// 写模式短名的九语取值（[`write_label`] 是它的中文项，⛔ 不是第二份真相）。
#[must_use]
pub fn write_label_in(mode: AutomationWriteMode, lang: Language) -> &'static str {
    let index = lang_index(lang);
    match mode {
        AutomationWriteMode::Off => WRITE_OFF_IN[index],
        AutomationWriteMode::Touch | AutomationWriteMode::Latch | AutomationWriteMode::Write => {
            WRITE_TOUCH_IN[index]
        }
    }
}

/// 目标短名的**结构化来源**（T-FIX-2005668）：
/// [`target_label`] 的中文串与各语串都由它派生，⛔ 不许再各写一份"参数叫什么"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomationTargetDisplay {
    /// 轨道音量。
    Volume,
    /// 轨道声相。
    Pan,
    /// 发送增益：发送边的规范身份。
    Send {
        /// 发送边身份（`EntityId` 的规范文本）。
        edge_id: String,
    },
    /// 设备参数：槽位 / 参数下标 + 文档里的参数名（有名字就用名字，⛔ 不译用户数据）。
    DeviceParam {
        /// 设备槽位下标。
        slot: usize,
        /// 参数下标。
        param: usize,
        /// 参数名（文档里取，`None` = 该槽位/参数不在文档里）。
        name: Option<String>,
    },
    /// 轨内宏：下标 + 宏名（有名字就用名字，⛔ 不译用户数据）。
    Macro {
        /// 宏下标。
        index: usize,
        /// 宏名（`None` = 文档里没有该宏）。
        name: Option<String>,
    },
    /// MIDI CC：控制器号（规范只给编号 ⇒ 短名就是编号）。
    MidiCc {
        /// 控制器号。
        controller: u8,
    },
}

/// 把模板里的 `{1}` / `{2}` / `{3}` 换成实参（模板只有这三种占位）。
fn fill(template: &str, args: &[&str]) -> String {
    let mut text = template.to_owned();
    for (index, arg) in args.iter().enumerate() {
        text = text.replace(&format!("{{{}}}", index + 1), arg);
    }
    text
}

/// 目标短名的九语模板（顺序 = [`Language::ALL`]；`{}` 由 [`fill`] 填）。
const TARGET_VOLUME_IN: [&str; 9] = [
    "音量",
    "Volume",
    "Volume",
    "Volumen",
    "Volume",
    "音量",
    "음량",
    "Громкость",
    "Lautstärke",
];
/// 见 [`TARGET_VOLUME_IN`]。
const TARGET_PAN_IN: [&str; 9] = [
    "声相",
    "Pan",
    "Panoramique",
    "Panorámica",
    "Panorâmica",
    "パン",
    "팬",
    "Панорама",
    "Panorama",
];
/// 见 [`TARGET_VOLUME_IN`]。
const TARGET_SEND_IN: [&str; 9] = [
    "发送 {1}",
    "Send {1}",
    "Envoi {1}",
    "Envío {1}",
    "Envio {1}",
    "送信 {1}",
    "전송 {1}",
    "Отправка {1}",
    "Send {1}",
];
/// 见 [`TARGET_VOLUME_IN`]（`{1}` = 槽位，`{2}` = 参数下标）。
const TARGET_DEVICE_IN: [&str; 9] = [
    "设备 {1} 参数 {2}",
    "device {1} param {2}",
    "appareil {1} paramètre {2}",
    "dispositivo {1} parámetro {2}",
    "dispositivo {1} parâmetro {2}",
    "デバイス {1} パラメータ {2}",
    "장치 {1} 파라미터 {2}",
    "устройство {1} параметр {2}",
    "Gerät {1} Parameter {2}",
];
/// 见 [`TARGET_VOLUME_IN`]（`{1}` = 宏下标）。
const TARGET_MACRO_IN: [&str; 9] = [
    "宏 {1}",
    "macro {1}",
    "macro {1}",
    "macro {1}",
    "macro {1}",
    "マクロ {1}",
    "매크로 {1}",
    "макрос {1}",
    "Makro {1}",
];

impl AutomationTargetDisplay {
    /// 该目标的短名（`lang` 语）。
    #[must_use]
    pub fn label_in(&self, lang: Language) -> String {
        let index = lang_index(lang);
        match self {
            Self::Volume => TARGET_VOLUME_IN[index].to_owned(),
            Self::Pan => TARGET_PAN_IN[index].to_owned(),
            Self::Send { edge_id } => fill(TARGET_SEND_IN[index], &[edge_id]),
            Self::DeviceParam { slot, param, name } => name.clone().unwrap_or_else(|| {
                fill(
                    TARGET_DEVICE_IN[index],
                    &[&slot.to_string(), &param.to_string()],
                )
            }),
            Self::Macro {
                index: macro_index,
                name,
            } => name
                .clone()
                .unwrap_or_else(|| fill(TARGET_MACRO_IN[index], &[&macro_index.to_string()])),
            Self::MidiCc { controller } => format!("CC {controller}"),
        }
    }

    /// 与 [`AutomationLaneView::track_name`] 无关的那一段（中文项）——供 [`target_label`] 复用。
    #[must_use]
    fn label_zh(&self) -> String {
        self.label_in(Language::ZhCn)
    }
}

/// 拼一条泳道的无障碍标签（**唯一**的标签口径）。
///
/// 为什么用一个结构体而不是八个参数：`clippy::too_many_arguments` 的硬线是 7，
/// 而这条标签真的需要八个输入（少一个都会让某个分支说谎）。
struct LabelParts<'a> {
    track_name: &'a str,
    target_label: &'a str,
    unit: AutomationUnit,
    value: Option<f32>,
    static_value: Option<f32>,
    reconciled: bool,
    read_enabled: bool,
    has_points: bool,
    write_mode: AutomationWriteMode,
}

/// 标签的**状态段**（优先级：目标不存在 > 读关闭 > 有值 > 无采样点 > 无自动化值）。
///
/// `[UI-TEST-001]` 只允许语义 ID 寻址；`ui/property` 的属性名是 `value`（取自 Slint 的
/// `accessible-value`，`b37f6ad` 起进 `property_of` 清单），但**自动化泳道的元素没有声明
/// `accessible-value`** ⇒ 投影仍只用 `accessible-label` 传数值（与色标 / 电平文本同款做法）。
/// 因此"AI/判据能读到自动化"的载体就是这一段文本。
/// 状态段的九语表（[`label_state_in`]）（T-FIX-2005668：无障碍标签里的状态段此前一律中文）。
/// 顺序 = [`Language::ALL`]，`{1}` = 静态值文本。
const STATE_TARGET_MISSING_IN: [&str; 9] = [
    "目标不存在",
    "target missing",
    "cible absente",
    "destino inexistente",
    "destino inexistente",
    "対象が存在しません",
    "대상 없음",
    "цель не найдена",
    "Ziel fehlt",
];
/// 见 [`STATE_TARGET_MISSING_IN`]。
const STATE_READ_OFF_ONLY_IN: [&str; 9] = [
    "读关闭",
    "read off",
    "lecture désactivée",
    "lectura desactivada",
    "leitura desligada",
    "読み取りオフ",
    "읽기 꺼짐",
    "чтение выключено",
    "Lesen aus",
];
/// 见 [`STATE_TARGET_MISSING_IN`]。
const STATE_READ_OFF_STATIC_IN: [&str; 9] = [
    "读关闭（静态 {1}）",
    "read off (static {1})",
    "lecture désactivée (statique {1})",
    "lectura desactivada (estático {1})",
    "leitura desligada (estático {1})",
    "読み取りオフ（静的 {1}）",
    "읽기 꺼짐(정적 {1})",
    "чтение выключено (статическое {1})",
    "Lesen aus (statisch {1})",
];
/// 见 [`STATE_TARGET_MISSING_IN`]。
const STATE_NO_POINTS_IN: [&str; 9] = [
    "无采样点",
    "no points",
    "aucun point",
    "sin puntos",
    "sem pontos",
    "サンプル点なし",
    "샘플 없음",
    "нет точек",
    "keine Punkte",
];
/// 见 [`STATE_TARGET_MISSING_IN`]。
const STATE_NO_POINTS_STATIC_IN: [&str; 9] = [
    "无采样点（静态 {1}）",
    "no points (static {1})",
    "aucun point (statique {1})",
    "sin puntos (estático {1})",
    "sem pontos (estático {1})",
    "サンプル点なし（静的 {1}）",
    "샘플 없음(정적 {1})",
    "нет точек (статическое {1})",
    "keine Punkte (statisch {1})",
];
/// 见 [`STATE_TARGET_MISSING_IN`]。
const STATE_NO_VALUE_IN: [&str; 9] = [
    "无自动化值",
    "no automation value",
    "aucune valeur d'automatisation",
    "sin valor de automatización",
    "sem valor de automação",
    "オートメーション値なし",
    "오토메이션 값 없음",
    "нет значения автоматизации",
    "kein Automatisierungswert",
];

/// [`label_state`] 的语言化实现（唯一实现：中文项也走这里）。
fn label_state_in(parts: &LabelParts<'_>, lang: Language) -> String {
    let index = lang_index(lang);
    if !parts.reconciled {
        return STATE_TARGET_MISSING_IN[index].to_owned();
    }
    if !parts.read_enabled {
        return match parts.static_value {
            Some(value) => fill(
                STATE_READ_OFF_STATIC_IN[index],
                &[&value_text(parts.unit, value)],
            ),
            None => STATE_READ_OFF_ONLY_IN[index].to_owned(),
        };
    }
    if let Some(value) = parts.value {
        return value_text(parts.unit, value);
    }
    if !parts.has_points {
        return match parts.static_value {
            Some(value) => fill(
                STATE_NO_POINTS_STATIC_IN[index],
                &[&value_text(parts.unit, value)],
            ),
            None => STATE_NO_POINTS_IN[index].to_owned(),
        };
    }
    // 有点、读开 ⇒ 求值入口必然给出 `Some`；走到这里说明文档在两次读之间变了（不可能）。
    STATE_NO_VALUE_IN[index].to_owned()
}

/// 泳道角标的九语写法（T-FIX-2005668）：`读关` 标记 + `● {写模式}`，两段独立。
fn badge_in(read_enabled: bool, write_mode: AutomationWriteMode, lang: Language) -> String {
    let index = lang_index(lang);
    let mut badge = String::new();
    if !read_enabled {
        badge.push_str(READ_OFF_IN[index]);
    }
    if !write_mode.is_off() {
        if !badge.is_empty() {
            badge.push_str(" · ");
        }
        badge.push_str("● ");
        badge.push_str(write_label_in(write_mode, lang));
    }
    badge
}

/// 拼标签：`"{轨道} · {目标} 自动化 {状态}"`，录制臂另起一段。
///
/// 为什么会话态的**写模式**也进标签（而不仅是角标）：角标是画出来的像素，而读屏 / MCP
/// 的 `ReadOnly` 只能读控件树。把"录制臂开着"放进 `accessible-label`，于是
/// "AI 能读到自动化的读/写状态"不需要看截图 —— 与色标携带 `#RRGGBB` 是同一个理由。
fn lane_label(parts: &LabelParts<'_>) -> String {
    lane_label_in(parts, Language::ZhCn)
}

/// 标签主句与录制臂后缀的九语模板（顺序 = [`Language::ALL`]；
/// `{1}` = 轨道名、`{2}` = 目标短名、`{3}` = 状态段）。
const LABEL_TEMPLATE_IN: [&str; 9] = [
    "{1} · {2} 自动化 {3}",
    "{1} · {2} automation {3}",
    "{1} · {2} automatisation {3}",
    "{1} · {2} automatización {3}",
    "{1} · {2} automação {3}",
    "{1} · {2} オートメーション {3}",
    "{1} · {2} 오토메이션 {3}",
    "{1} · {2} автоматизация {3}",
    "{1} · {2} Automatisierung {3}",
];
/// 见 [`LABEL_TEMPLATE_IN`]（`{1}` = 写模式短名）。
const LABEL_ARMED_IN: [&str; 9] = [
    " · 录制臂 {1}",
    " · armed {1}",
    " · armé {1}",
    " · armado {1}",
    " · armado {1}",
    " · 録音アーム {1}",
    " · 녹음 암 {1}",
    " · запись включена {1}",
    " · Aufnahme scharf {1}",
];

/// [`lane_label`] 的语言化实现（唯一实现：中文项也走这里）。
fn lane_label_in(parts: &LabelParts<'_>, lang: Language) -> String {
    let index = lang_index(lang);
    let state = label_state_in(parts, lang);
    let mut text = fill(
        LABEL_TEMPLATE_IN[index],
        &[parts.track_name, parts.target_label, &state],
    );
    if !parts.write_mode.is_off() {
        text.push_str(&fill(
            LABEL_ARMED_IN[index],
            &[write_label_in(parts.write_mode, lang)],
        ));
    }
    text
}

/// 值域：泳道显式声明的覆盖优先；否则按**曲线最值**自适应；空泳道退回中性单位区间。
///
/// 返回 `(min, max, adaptive)`。自适应只用采样点自身的值 —— 四种植入曲线
/// （`ease` 单调不减）在区间端点之间是单调的，因此**最值必然出现在采样点上**，
/// 不需要再扫一遍曲线（也就不会引入第二处求值）。
fn lane_domain(
    lane: &AutomationLane,
    ordered: &[AutomationPoint],
) -> (f32, f32, bool, AutomationDomainState) {
    if let Some(domain) = lane.effective_domain() {
        let min = domain.min();
        let max = domain.max();
        if max > min {
            return (min, max, false, AutomationDomainState::Fixed);
        }
        // 显式域 `min == max` 同样不可点击；沿用与自适应退化相同的扩展口径。
        let (expanded_min, expanded_max) = degenerate_domain(min);
        return (
            expanded_min,
            expanded_max,
            false,
            AutomationDomainState::Degenerate,
        );
    }
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    let mut seen = false;
    for point in ordered {
        if !point.value.is_finite() {
            continue;
        }
        min = min.min(point.value);
        max = max.max(point.value);
        seen = true;
    }
    if seen {
        if max > min {
            return (min, max, true, AutomationDomainState::Adaptive);
        }
        // 单点或平线：把常值扩成可点击的有限正跨度；中心仍是曲线原值。
        let (expanded_min, expanded_max) = degenerate_domain(min);
        return (
            expanded_min,
            expanded_max,
            true,
            AutomationDomainState::Degenerate,
        );
    }
    // 空泳道（或全部值非有限）：没有曲线可以自适应。取单位区间是**显式**的显示兜底，
    // 不影响任何顶点（没有顶点），只影响轴文本 —— 判据钉住这个取值。
    let fallback = AutomationValueDomain::new(0.0, 1.0).expect("单位区间的端点必然有限");
    (
        fallback.min(),
        fallback.max(),
        true,
        AutomationDomainState::Adaptive,
    )
}

/// 轴文本（`dB [-60.0, 12.0]` / `[200.0, 4000.0] 自适应` / `[198.0, 202.0] 退化`）。
fn axis_label(unit_symbol: &str, min: f32, max: f32, state: AutomationDomainState) -> String {
    let prefix = if unit_symbol.is_empty() {
        ""
    } else {
        unit_symbol
    };
    format!("{prefix} [{min:.1}, {max:.1}]{}", state.axis_suffix())
}

/// 顶点：把 `(tick, value)` 换算成带内逻辑像素。
fn vertex(
    tick: u64,
    value: f32,
    ticks_per_pixel: u64,
    axis: AutomationAxis,
) -> Result<AutomationVertex, BridgeError> {
    #[allow(clippy::cast_precision_loss)]
    let x = tick_to_px(tick, ticks_per_pixel)? as f32;
    Ok(AutomationVertex {
        tick,
        value,
        x,
        y: axis.y_offset(value),
    })
}

/// 采样点上的顶点（一个采样点一个，顺序 = `(tick, point_id)`）。
fn point_vertices(
    ordered: &[AutomationPoint],
    ticks_per_pixel: u64,
    axis: AutomationAxis,
) -> Result<Vec<AutomationVertex>, BridgeError> {
    let mut out = Vec::with_capacity(ordered.len());
    for point in ordered {
        out.push(vertex(point.tick, point.value, ticks_per_pixel, axis)?);
    }
    Ok(out)
}

/// 画出来的折线顶点：首点之前的**保持**段 + 采样点 + 采样点之间的**缓动**细采样。
///
/// 用 `BTreeMap` 收敛同一个 tick 的多个来源（同一 tick 上的多个采样点、以及细采样与
/// 采样点撞车的情形）：键是 tick ⇒ `samples` 的 `tick` **必然**严格递增，插入顺序不影响
/// 结果（`[MODEL-AST-003]` 的确定性），并且"同 tick 由 `(tick, point_id)` 最大者胜出"
/// 与模型求值的裁决逐字一致。
fn sample_vertices(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    ordered: &[AutomationPoint],
    ticks_per_pixel: u64,
    axis: AutomationAxis,
) -> Result<Vec<AutomationVertex>, BridgeError> {
    let first = some_or_return!(ordered.first(), Ok(Vec::new()));
    let mut by_tick: std::collections::BTreeMap<u64, f32> = std::collections::BTreeMap::new();
    // ① 首点之前是**保持**（模型口径"不外推"）⇒ 从时间轴 0 起画一条平线。
    if first.tick > 0 {
        by_tick.insert(0, first.value);
    }
    // ② 采样点本身（同 tick 时后写者胜 = `point_id` 最大者胜）。
    for point in ordered {
        by_tick.insert(point.tick, point.value);
    }
    // ③ 相邻两点之间的缓动细采样；值来自**模型求值入口**（本模块没有插值实现）。
    //
    // ⭐ T-FIX-51：**先收集 tick、再一次批量求值**。逐点调用是 N × O(P)（N = 细采样
    // 点数、P = 采样点数），P 个点的泳道因此是 P² 量级；批量入口只排序一次、每点二分。
    // 返回值与逐点调用逐位相同（模型侧判据钉住），插值实现仍然只有模型那一份。
    let mut ease_ticks: Vec<u64> = Vec::new();
    for pair in ordered.windows(2) {
        let (low, high) = (&pair[0], &pair[1]);
        let span = some_or_continue!(high.tick.checked_sub(low.tick));
        if span <= 1 {
            continue;
        }
        for step in 1..AUTOMATION_EASE_SAMPLES_PER_SEGMENT {
            // 先乘后除的**整数**运算：不引入浮点漂移（位置一律整数派生）。
            // `checked_mul` 是必须的：`AutomationPoint::tick` 是 u64 且模型**不设**上界，
            // 因此 `span × step` 在 `[0, u64::MAX]` 这种合法（但荒谬）的文档上会溢出 ——
            // 溢出在 debug/`overflow-checks` 下是 **panic**，而"投影在合法文档上 panic"
            // 是红线（判据 ④ 的靶子）。溢出即跳过这个细采样点（采样点自身的顶点仍在）。
            let offset = some_or_continue!(
                span.checked_mul(step)
                    .map(|scaled| scaled / AUTOMATION_EASE_SAMPLES_PER_SEGMENT)
            );
            let tick = some_or_continue!(low.tick.checked_add(offset));
            if tick <= low.tick || tick >= high.tick {
                continue;
            }
            ease_ticks.push(tick);
        }
    }
    // 唯一的求值入口；`Err`（目标对账失败）与 `None`（无值）都不画这些顶点 ——
    // 采样点上的顶点仍然在，因此曲线不会因此消失。
    if let Ok(values) = project.automation_values_at(target, &ease_ticks) {
        for (tick, value) in ease_ticks.iter().zip(values) {
            if let Some(value) = value {
                by_tick.insert(*tick, value);
            }
        }
    }
    let mut out = Vec::with_capacity(by_tick.len());
    for (tick, value) in by_tick {
        out.push(vertex(tick, value, ticks_per_pixel, axis)?);
    }
    Ok(out)
}

/// 折线 → Slint `Path` 的 `commands`（`M x y L x y …`，**局部坐标**，`{:.2}` 定位）。
///
/// 定点格式化是刻意的：同一个投影两次必须给出**逐字节**相同的字符串（确定性判据），
/// 而 `{}` 的浮点最短表示依赖平台库。坐标不带单位 —— `Path` 的坐标就在逻辑像素里
/// （上游语言参考：SVG 命令的坐标"operate within the imaginary coordinate system"）。
fn path_commands(samples: &[AutomationVertex]) -> String {
    // 预分配容量，避免大量节点拖动/缩放时产生 O(N) 次的内存重分配。
    let mut text = String::with_capacity(samples.len() * 18);
    for (index, sample) in samples.iter().enumerate() {
        let command = if index == 0 { 'M' } else { 'L' };
        let _ = write!(text, "{command} {:.2} {:.2} ", sample.x, sample.y);
    }
    while text.ends_with(' ') {
        text.pop();
    }
    text
}

/// 目标的人类可读短名（设备参数 / 宏会去文档里取**名字** —— 只取名字，永不取值）。
///
/// 这是**唯一**命名口径：GUI 的泳道标签（[`project_lane`] 的 `target_label`）与
/// TUI 的泳道清单（`yeban-tui` 的 `App::target_display_name`）都调它，
/// ⛔ 任何一侧都不许再写一份"设备参数叫什么"的规则（两份必然漂移）。
pub fn target_label(track: &TrackV3, target: &AutomationTarget) -> String {
    AutomationTargetDisplay::from_target(track, target).label_zh()
}

/// 目标短名的九语取值（T-FIX-2005668）。与 [`target_label`] 共用 [`AutomationTargetDisplay`]
/// 这一份结构化来源；有名字的设备参数 / 宏**原样保留**（用户数据不译）。
#[must_use]
pub fn target_label_in(track: &TrackV3, target: &AutomationTarget, lang: Language) -> String {
    AutomationTargetDisplay::from_target(track, target).label_in(lang)
}

impl AutomationTargetDisplay {
    /// 从轨道文档解析目标的显示来源（设备参数 / 宏名字只取名字，永不取值）。
    #[must_use]
    pub fn from_target(track: &TrackV3, target: &AutomationTarget) -> Self {
        match target {
            AutomationTarget::TrackVolume { .. } => Self::Volume,
            AutomationTarget::TrackPan { .. } => Self::Pan,
            AutomationTarget::SendGain { edge_id, .. } => Self::Send {
                edge_id: edge_id.to_canonical_string(),
            },
            AutomationTarget::DeviceParam {
                slot_index,
                param_index,
                ..
            } => Self::DeviceParam {
                slot: *slot_index,
                param: *param_index,
                name: track
                    .devices
                    .get(*slot_index)
                    .and_then(|device| device.params.get(*param_index))
                    .map(|param| param.name.clone()),
            },
            AutomationTarget::Macro { macro_index, .. } => Self::Macro {
                index: *macro_index,
                name: track
                    .macros
                    .get(*macro_index)
                    .map(|macro_| macro_.name.clone()),
            },
            AutomationTarget::MidiCc { controller, .. } => Self::MidiCc {
                controller: *controller,
            },
        }
    }
}

/// 投影**一条**泳道。
///
/// 调用者保证 `band_y` / `band_height` 已经算好（见 [`project_lanes_with_rows`] 的
/// 「行几何 → 带几何」口径）。
///
/// # Errors
///
/// tick 超出像素可表示范围 → [`BridgeError`]（与 clips / notes 同一条政策：
/// **不**饱和、**不**回绕、**不** panic）。
#[allow(clippy::too_many_arguments)]
fn project_lane(
    project: &YebanProjectV1,
    track: &TrackV3,
    track_index: usize,
    index: usize,
    target: &AutomationTarget,
    lane: &AutomationLane,
    band_y: f32,
    band_height: f32,
    ticks_per_pixel: u64,
    cursor_tick: u64,
    folded: bool,
) -> Result<AutomationLaneView, BridgeError> {
    let ordered = lane.points_in_tick_order();
    let (domain_min, domain_max, domain_adaptive, domain_state) = lane_domain(lane, &ordered);
    let axis = AutomationAxis::new(domain_min, domain_max, band_height);
    let points = point_vertices(&ordered, ticks_per_pixel, axis)?;
    let samples = sample_vertices(project, target, &ordered, ticks_per_pixel, axis)?;
    let unit = lane.unit();
    let unit_symbol = unit.symbol().to_owned();
    let key = target_key(target);
    let reconciled = target.validate_against(project).is_ok();
    // **唯一求值入口**：它已经遵守 `read_enabled` / 空泳道 / 目标对账三条语义。
    let value_at_cursor = project
        .automation_value_at(target, cursor_tick)
        .ok()
        .flatten();
    let static_value = target.static_value(project).ok();
    let target_display = AutomationTargetDisplay::from_target(track, target);
    let target_short = target_display.label_zh();
    let parts = LabelParts {
        track_name: &track.name,
        target_label: &target_short,
        unit,
        value: value_at_cursor,
        static_value,
        reconciled,
        read_enabled: lane.read_enabled,
        has_points: !ordered.is_empty(),
        write_mode: lane.write_mode,
    };
    let badge = badge_in(lane.read_enabled, lane.write_mode, Language::ZhCn);
    // T-FIX-529：未落地标记与计数同一个谓词（`engine_host::automation_lane_is_unapplied`），
    // 关掉的泳道谓词恒 false ⇒ 不标。
    let unapplied = crate::engine_host::automation_lane_is_unapplied(project, lane);
    let commands = path_commands(&samples);
    Ok(AutomationLaneView {
        index,
        element_id: lane_element_id(track_index, &key),
        target: *target,
        target_key: key,
        target_display,
        target_label: target_short.clone(),
        track_index,
        track_id: track.id.to_canonical_string(),
        track_name: track.name.clone(),
        unit,
        unit_symbol: unit_symbol.clone(),
        domain_min,
        domain_max,
        domain_adaptive,
        domain_state,
        axis_label: axis_label(&unit_symbol, domain_min, domain_max, domain_state),
        read_enabled: lane.read_enabled,
        write_mode: lane.write_mode,
        write_label: write_label(lane.write_mode),
        badge,
        unapplied,
        label: lane_label(&parts),
        cursor_tick,
        value_at_cursor,
        static_value,
        target_reconciled: reconciled,
        band_y,
        band_height,
        folded,
        points,
        samples,
        path_commands: commands,
    })
}

/// 投影工程里**全部**非主总线轨道上的泳道（默认求值 tick）。
///
/// # Errors
///
/// 见 [`project_lane`]。
pub fn project_lanes(
    project: &YebanProjectV1,
    ticks_per_pixel: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    project_lanes_at_cursor(project, ticks_per_pixel, AUTOMATION_CURSOR_TICK)
}

/// 同 [`project_lanes`]，但显式指定"当前值"的求值 tick（走带位置的接线点）。
///
/// 生产路径：`host::project_with_view_state` 把窗口的 `playhead-ticks` 作为这个参数
/// 交给 [`ViewState::from_project_with_zoom_cursor_layout_and_selection`]。
///
/// 顺序（**确定**）：轨道按 `YebanProjectV1::tracks` 的键序遍历、跳过主总线，
/// 轨道内按 `automation_lanes` 的键序（`AutomationTarget::Ord`）遍历。
///
/// 行几何由 [`crate::bridge::track_rows`] 现算一份（= 生产路径 `ViewState` 用的同一函数）；
/// 生产路径请用 [`project_lanes_with_rows`] 传入**已经算好的**那一份，避免同一个前缀和算两遍。
///
/// # Errors
///
/// 见 [`project_lane`]。
pub fn project_lanes_at_cursor(
    project: &YebanProjectV1,
    ticks_per_pixel: u64,
    cursor_tick: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    let rows = crate::bridge::track_rows(project);
    project_lanes_with_rows(project, &rows, ticks_per_pixel, cursor_tick)
}

/// 用投影**已经算好的行几何**投影全部泳道 —— `ViewState` 走的生产入口。
///
/// `rows` 必须与 [`crate::bridge::track_rows`] 的输出**同序同长**（`ViewState` 就是这么传的）：
/// 于是自动化带与包头 / 车道 / 剪辑读的是同一份行几何，不再各算一遍
/// `TRACK_LANE_HEIGHT_PX * track_index`（`ADR-0004` S0，Q3「带必须同行」）。
///
/// # Errors
///
/// 见 [`project_lane`]。
pub fn project_lanes_with_rows(
    project: &YebanProjectV1,
    rows: &[crate::bridge::RowGeometry],
    ticks_per_pixel: u64,
    cursor_tick: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    project_lanes_with_rows_folded(project, rows, ticks_per_pixel, cursor_tick, &HashSet::new())
}

/// 折叠口径的带高分配（T-FIX-2014247）：返回 `(折叠带高, 未折叠带高)`。
///
/// 不变量（正常行）：`folded_count × 折叠带高 + unfolded_count × 未折叠带高 == available`。
/// 无折叠或退化行（`available <= 0`）时两带高均为等分，与旧口径逐位相同。
#[allow(clippy::cast_precision_loss)]
fn fold_band_heights(available: f32, lane_count: usize, folded_count: usize) -> (f32, f32) {
    let unfolded_count = lane_count - folded_count;
    if folded_count == 0 || unfolded_count == 0 || available <= 0.0 {
        // 无折叠 / 全折叠 / 退化行：等分可用高 —— 全折叠时各带仍只留标题行（曲线隐藏），
        // 但不溢出行槽；无折叠时与旧口径逐位相同。
        let equal = available / lane_count as f32;
        return (equal, equal);
    }
    let header = AUTOMATION_LANE_FOLDED_HEIGHT_PX
        .min(
            (available - unfolded_count as f32 * AUTOMATION_LANE_MIN_UNFOLDED_BAND_PX)
                / folded_count as f32,
        )
        .min(available / folded_count as f32)
        .max(0.0);
    let rest = (available - folded_count as f32 * header) / unfolded_count as f32;
    (header, rest.max(0.0))
}

/// 用投影**已经算好的行几何**投影全部泳道，并按 `folded`（元素 ID 集）折叠指定泳道。
///
/// 折叠口径（T-FIX-2014247）：同一轨道内，折叠带取标题高
/// [`AUTOMATION_LANE_FOLDED_HEIGHT_PX`]，其余带均分剩余；折叠带封顶保证未折叠带
/// 不低于 [`AUTOMATION_LANE_MIN_UNFOLDED_BAND_PX`] 且带高之和恒等于行可用高；
/// 全折叠时各带均分可用高（不溢出行槽，曲线仍隐藏）。折叠只改带几何，不改自动化数据
/// （目标 / 采样点 / 求值原样）；`AutomationLaneView::folded` 标出每条带的折叠态，供
/// 界面隐藏曲线与画折叠开关。
///
/// `folded` 里的未知元素 ID 直接忽略；空集时与 [`project_lanes_with_rows`] 逐位相同。
///
/// # Errors
///
/// 见 [`project_lane`]。
pub fn project_lanes_with_rows_folded(
    project: &YebanProjectV1,
    rows: &[crate::bridge::RowGeometry],
    ticks_per_pixel: u64,
    cursor_tick: u64,
    folded: &HashSet<String>,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    let mut lanes = Vec::new();
    for (track_index, track) in project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id)
        .enumerate()
    {
        let lane_count = track.automation_lanes.len();
        if lane_count == 0 {
            continue;
        }
        // 行几何来自投影的前缀和（唯一事实源）。缺行在构造上不会发生（`rows` 与这个循环
        // 同序同长），真缺时回退到常量几何 —— 这条纯函数仍然不 panic、不越界。
        let row = rows
            .get(track_index)
            .copied()
            .unwrap_or(crate::bridge::RowGeometry {
                y: TRACK_LANE_TOP_PX,
                stride: TRACK_LANE_HEIGHT_PX,
                // 回退几何就是**默认布局**的行：整数真相与 `stride` 必须是同一个数
                // （判据 `default_layout_geometry_is_bit_for_bit_the_s0_geometry` 钉住
                // `DEFAULT_TRACK_HEIGHT_PX as f32 == TRACK_LANE_HEIGHT_PX`，
                // 所以这里不会与 `stride` 分叉）。
                height_px: crate::bridge::DEFAULT_TRACK_HEIGHT_PX,
            });
        #[allow(clippy::cast_precision_loss)]
        let available = row.stride - 2.0 * AUTOMATION_BAND_INSET_PX;
        let folded_count = track
            .automation_lanes
            .keys()
            .filter(|target| folded.contains(&lane_element_id(track_index, &target_key(target))))
            .count();
        let (folded_h, unfolded_h) = fold_band_heights(available, lane_count, folded_count);
        let mut band_y = row.y + AUTOMATION_BAND_INSET_PX;
        for (target, lane) in track.automation_lanes.iter() {
            let is_folded = folded.contains(&lane_element_id(track_index, &target_key(target)));
            let band_height = if is_folded { folded_h } else { unfolded_h };
            lanes.push(project_lane(
                project,
                track,
                track_index,
                lanes.len(),
                target,
                lane,
                band_y,
                band_height,
                ticks_per_pixel,
                cursor_tick,
                is_folded,
            )?);
            band_y += band_height;
        }
    }
    Ok(lanes)
}
