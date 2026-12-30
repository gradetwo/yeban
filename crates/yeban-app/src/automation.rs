//! 自动化泳道的**投影**（纯函数、**零 Slint 依赖**）：`TrackV3::automation_lanes` → 可注入的折线。

use std::collections::HashSet;
use std::fmt::Write as _;

use yeban_model::automation::first_tick_winner_index;
use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationUnit, AutomationValueDomain,
    AutomationWriteMode, TrackV3, YebanProjectV1,
};

use crate::bridge::{BridgeError, tick_to_px};
use crate::cli::Language;

/// 编排视图里第 0 行车道的顶沿 y（逻辑像素）。
pub const TRACK_LANE_TOP_PX: f32 = 42.0;

/// 编排视图一条车道行的**行槽高**（相邻两行顶沿之差，逻辑像素）。
pub const TRACK_LANE_HEIGHT_PX: f32 = 56.0;

/// 自动化曲线带在车道内的纵向内缩（上下各一份，逻辑像素）。
pub const AUTOMATION_BAND_INSET_PX: f32 = 2.0;

/// 折叠后泳道带的高度（逻辑像素，T-FIX-2014247）：只留标题行。
pub const AUTOMATION_LANE_FOLDED_HEIGHT_PX: f32 = 22.0;

/// 未折叠带在折叠分配里的保底带高（逻辑像素，T-FIX-2014247）。
pub const AUTOMATION_LANE_MIN_UNFOLDED_BAND_PX: f32 = 8.0;

/// 相邻两个采样点之间插入多少段**缓动细采样**（段的端点是采样点本身）。
pub const AUTOMATION_EASE_SAMPLES_PER_SEGMENT: u64 = 8;

/// 静态投影的求值 tick（"当前值"取哪一刻）。
pub const AUTOMATION_CURSOR_TICK: u64 = 0;

/// 纵向值域的状态（界面与判据都读这一个枚举，不各自猜 `adaptive` 布尔）。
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
pub const DEGENERATE_DOMAIN_HALF_WIDTH_RATIO: f32 = 0.01;

/// 退化值域 → 一个围绕常值的有限正跨度区间（中心保持为原值）。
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
    #[must_use]
    pub fn fraction(self, value: f32) -> f32 {
        let span = self.max - self.min;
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
#[derive(Debug, Clone, PartialEq)]
pub struct AutomationLaneView {
    /// 视图内泳道序号（轨道序 → `AutomationTarget::Ord` 序）。
    pub index: usize,
    /// 稳定的语义元素 ID：`track-{i}-automation-{target_key}-lane`（`[UI-TEST-001]` §12.2）。
    pub element_id: String,
    /// 模型的原始目标 —— 判据用它重新调用**唯一求值入口**（`automation_value_at`）。
    pub target: AutomationTarget,
    /// 目标短名的**结构化来源**（T-FIX-2005668）：各语取值由
    pub target_display: AutomationTargetDisplay,
    /// 目标键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` / `macro-{i}`）：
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
    pub domain_state: AutomationDomainState,
    /// 纵轴文本（如 `dB [-60.0, 12.0]` / `[200.0, 4000.0] 自适应`），界面直接画。
    pub axis_label: String,
    /// 读开关（`AutomationLane::read_enabled`）。
    pub read_enabled: bool,
    /// 写模式（`AutomationLane::write_mode`）。
    pub write_mode: AutomationWriteMode,
    /// 写模式的界面短名（`关` / `写入` / `触碰` / `锁存`）。
    pub write_label: &'static str,
    /// 读开关的界面短名（`读开` / `读关`；T-FIX-2015934）。
    pub read_label: &'static str,
    /// 角标文本（`读关` / `● 触碰` / `读关 · ● 触碰` / 空串），界面直接画。
    pub badge: String,
    /// 该泳道是否在实时侧没有落点（T-FIX-529）。
    pub unapplied: bool,
    /// 无障碍标签：`"{轨道} · {目标} 自动化 {值}{单位}"`（读关闭 / 空泳道有各自的分支）。
    pub label: String,
    /// 本投影的求值 tick（[`AUTOMATION_CURSOR_TICK`] 或注入值）。
    pub cursor_tick: u64,
    /// `automation_value_at(target, cursor_tick)` 的结果（`None` = 无可用自动化值）。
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
    pub points: Vec<AutomationVertex>,
    /// 画出来的折线顶点：含首点之前的**保持**顶点与相邻点之间的**缓动**细采样。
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

    /// 本泳道读开关短名在 `lang` 下的取值（T-FIX-2015934）。
    #[must_use]
    pub fn read_short_in(&self, lang: Language) -> &'static str {
        read_label_in(self.read_enabled, lang)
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

    /// 用外部预编译求值器给出的值拼完整标签（60Hz 心跳零线性扫描快路径）。
    #[must_use]
    pub fn label_with_value(&self, value: Option<f32>, lang: Language) -> String {
        self.label_with(value, lang)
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
        AutomationTarget::MidiCc { controller, .. } => format!("cc-{controller}"),
    }
}

/// 泳道的语义元素 ID（**唯一**的拼接口径）。
#[must_use]
pub fn lane_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-lane")
}

/// 泳道写模式按钮的语义元素 ID（与 [`lane_element_id`] 同一套字面段，后缀 `-write-mode`）。
#[must_use]
pub fn write_mode_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-write-mode")
}

/// 泳道折叠开关的语义元素 ID（与 [`lane_element_id`] 同一套字面段，后缀 `-fold-toggle`）。
#[must_use]
pub fn fold_toggle_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-fold-toggle")
}

/// 泳道读开关的语义元素 ID（与 [`lane_element_id`] 同一套字面段，后缀 `-read-toggle`；T-FIX-2015934）。
#[must_use]
pub fn read_toggle_element_id(track_index: usize, target_key: &str) -> String {
    format!("track-{track_index}-automation-{target_key}-read-toggle")
}

/// 值 → 文本（**唯一**的数值格式化口径）。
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
#[must_use]
pub fn write_label(mode: AutomationWriteMode) -> &'static str {
    write_label_in(mode, Language::ZhCn)
}

/// 写模式两态的**九语表**（顺序 = [`Language::ALL`]）。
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
/// 见 [`WRITE_OFF_IN`]：锁存（`Latch`）的独立短名（T-FIX-2016653）。
const WRITE_LATCH_IN: [&str; 9] = [
    "锁存",
    "Latch",
    "Verrou",
    "Enclav.",
    "Trava",
    "ラッチ",
    "래치",
    "Защёлка",
    "Latch",
];
/// 见 [`WRITE_OFF_IN`]：写入（`Write`）的独立短名（T-FIX-2016653）。
const WRITE_WRITE_IN: [&str; 9] = [
    "写入",
    "Write",
    "Écrire",
    "Escrit.",
    "Escrita",
    "ライト",
    "쓰기",
    "Запись",
    "Schreiben",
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
/// 角标/读开关按钮里的「读开」短标记（九语，顺序 = [`Language::ALL`]；T-FIX-2015934）。
const READ_ON_IN: [&str; 9] = [
    "读开",
    "Read on",
    "Lecture en cours",
    "Lectura enc.",
    "Leitura lig.",
    "読みON",
    "읽기켜짐",
    "Чтение вкл.",
    "Lesen ein",
];

/// 读开关短名的九语取值（[`read_label`] 是它的中文项，⛔ 不是第二份真相）。
#[must_use]
pub fn read_label_in(read_enabled: bool, lang: Language) -> &'static str {
    let index = lang_index(lang);
    if read_enabled {
        READ_ON_IN[index]
    } else {
        READ_OFF_IN[index]
    }
}

/// 读开关短名（中文）：「读开」/「读关」。
#[must_use]
pub fn read_label(read_enabled: bool) -> &'static str {
    read_label_in(read_enabled, Language::ZhCn)
}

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
        AutomationWriteMode::Touch => WRITE_TOUCH_IN[index],
        AutomationWriteMode::Latch => WRITE_LATCH_IN[index],
        AutomationWriteMode::Write => WRITE_WRITE_IN[index],
    }
}

/// 目标短名的**结构化来源**（T-FIX-2005668）：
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
pub(crate) fn fill(template: &str, args: &[&str]) -> String {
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

/// 标签主句与录制臂后缀的九语模板（顺序 = [`Language::ALL`]；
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

/// 拼泳道标签的语言化实现（唯一实现：中文项也走这里）。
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
        let (expanded_min, expanded_max) = degenerate_domain(min);
        return (
            expanded_min,
            expanded_max,
            true,
            AutomationDomainState::Degenerate,
        );
    }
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
fn sample_vertices(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    ordered: &[AutomationPoint],
    ticks_per_pixel: u64,
    axis: AutomationAxis,
) -> Result<Vec<AutomationVertex>, BridgeError> {
    let first = some_or_return!(ordered.first(), Ok(Vec::new()));
    let first_tick = first.tick;
    let first_winner = ordered[first_tick_winner_index(ordered)];
    let mut by_tick: std::collections::BTreeMap<u64, f32> = std::collections::BTreeMap::new();
    if first_tick > 0 {
        by_tick.insert(0, first_winner.value);
    }
    for point in ordered {
        by_tick.insert(point.tick, point.value);
    }
    let mut ease_ticks: Vec<u64> = Vec::new();
    for pair in ordered.windows(2) {
        let (low, high) = (&pair[0], &pair[1]);
        // Skip 7-point ease sub-sampling on linear segments (collinear straight lines).
        if matches!(low.curve, yeban_model::CurveType::Linear) {
            continue;
        }
        let span = some_or_continue!(high.tick.checked_sub(low.tick));
        if span <= 1 {
            continue;
        }
        for step in 1..AUTOMATION_EASE_SAMPLES_PER_SEGMENT {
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
    if !ease_ticks.is_empty()
        && let Ok(values) = project.automation_values_at(target, &ease_ticks)
    {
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
fn path_commands(samples: &[AutomationVertex]) -> String {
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
pub fn target_label(track: &TrackV3, target: &AutomationTarget) -> String {
    AutomationTargetDisplay::from_target(track, target).label_zh()
}

/// 目标短名的九语取值（T-FIX-2005668）。与 [`target_label`] 共用 [`AutomationTargetDisplay`]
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
    let lang = crate::host::current_language();
    let ordered = lane.points_in_tick_order();
    let (domain_min, domain_max, domain_adaptive, domain_state) = lane_domain(lane, &ordered);
    let axis = AutomationAxis::new(domain_min, domain_max, band_height);
    let (points, samples) = if folded {
        (Vec::new(), Vec::new())
    } else {
        (
            point_vertices(&ordered, ticks_per_pixel, axis)?,
            sample_vertices(project, target, &ordered, ticks_per_pixel, axis)?,
        )
    };
    let unit = lane.unit();
    let unit_symbol = unit.symbol().to_owned();
    let key = target_key(target);
    let reconciled = target.validate_against(project).is_ok();
    let value_at_cursor = project
        .automation_value_at(target, cursor_tick)
        .ok()
        .flatten();
    let static_value = target.static_value(project).ok();
    let target_display = AutomationTargetDisplay::from_target(track, target);
    let target_short = target_display.label_in(lang);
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
    let badge = badge_in(lane.read_enabled, lane.write_mode, lang);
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
        write_label: write_label_in(lane.write_mode, lang),
        read_label: read_label_in(lane.read_enabled, lang),
        badge,
        unapplied,
        label: lane_label_in(&parts, lang),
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
pub fn project_lanes(
    project: &YebanProjectV1,
    ticks_per_pixel: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    project_lanes_at_cursor(project, ticks_per_pixel, AUTOMATION_CURSOR_TICK)
}

/// 同 [`project_lanes`]，但显式指定"当前值"的求值 tick（走带位置的接线点）。
pub fn project_lanes_at_cursor(
    project: &YebanProjectV1,
    ticks_per_pixel: u64,
    cursor_tick: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    let rows = crate::bridge::track_rows(project);
    project_lanes_with_rows(project, &rows, ticks_per_pixel, cursor_tick)
}

/// 用投影**已经算好的行几何**投影全部泳道 —— `ViewState` 走的生产入口。
pub fn project_lanes_with_rows(
    project: &YebanProjectV1,
    rows: &[crate::bridge::RowGeometry],
    ticks_per_pixel: u64,
    cursor_tick: u64,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    project_lanes_with_rows_folded(project, rows, ticks_per_pixel, cursor_tick, &HashSet::new())
}

/// 折叠口径的带高分配（T-FIX-2014247 + #5）：返回 `(折叠带高, 未折叠带高)`。
#[allow(clippy::cast_precision_loss)]
fn fold_band_heights(available: f32, lane_count: usize, folded_count: usize) -> (f32, f32) {
    let unfolded_count = lane_count - folded_count;
    if available <= 0.0 || lane_count == 0 {
        return (0.0, 0.0);
    }
    if folded_count == 0 {
        let equal = available / lane_count as f32;
        return (equal, equal);
    }
    if unfolded_count == 0 {
        // #5：单条泳道或轨上全部泳道折叠时，带高真收缩为标题条高度（22px），
        // 让出下半片段区可点选拖动，不再仍占满整轨 52px 遮挡片段。
        let collapsed = AUTOMATION_LANE_FOLDED_HEIGHT_PX
            .min(available / lane_count as f32)
            .max(0.0);
        return (collapsed, 0.0);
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
/// 仅解析第 `lane_index` 条自动化泳道的 `(target, domain_min, domain_max)`，
/// 避免每次自动化点击/拖拽都重建整份 `ViewState::from_project`（与 `project_lanes_with_rows_folded` 严格同序）。
#[must_use]
pub fn nth_lane_domain(
    project: &YebanProjectV1,
    lane_index: usize,
) -> Option<(AutomationTarget, f32, f32)> {
    let mut remaining = lane_index;
    for track in project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id)
    {
        let count = track.automation_lanes.len();
        if remaining < count {
            let (&target, lane) = track.automation_lanes.iter().nth(remaining)?;
            let ordered = lane.points_in_tick_order();
            let (domain_min, domain_max, _, _) = lane_domain(lane, &ordered);
            return Some((target, domain_min, domain_max));
        }
        remaining -= count;
    }
    None
}

/// 投影自动化泳道视图，折叠集合内的行只保留摘要。
pub fn project_lanes_with_rows_folded(
    project: &YebanProjectV1,
    rows: &[crate::bridge::RowGeometry],
    ticks_per_pixel: u64,
    cursor_tick: u64,
    folded: &HashSet<String>,
) -> Result<Vec<AutomationLaneView>, BridgeError> {
    let mut lanes = Vec::new();
    for (track_index, track) in project
        .display_track_ids()
        .into_iter()
        .filter_map(|id| project.tracks.get(&id))
        .filter(|track| track.id != project.master_bus_track_id)
        .enumerate()
    {
        let lane_count = track.automation_lanes.len();
        if lane_count == 0 {
            continue;
        }
        let row = rows
            .get(track_index)
            .copied()
            .unwrap_or(crate::bridge::RowGeometry {
                y: TRACK_LANE_TOP_PX,
                stride: TRACK_LANE_HEIGHT_PX,
                height_px: crate::bridge::DEFAULT_TRACK_HEIGHT_PX,
            });
        #[allow(clippy::cast_precision_loss)]
        let available = row.stride - 2.0 * AUTOMATION_BAND_INSET_PX;
        let (folded_flags, folded_count) = if folded.is_empty() {
            (Vec::new(), 0usize)
        } else {
            let mut flags = Vec::with_capacity(lane_count);
            let mut count = 0usize;
            for target in track.automation_lanes.keys() {
                let is_folded = folded.contains(&lane_element_id(track_index, &target_key(target)));
                if is_folded {
                    count += 1;
                }
                flags.push(is_folded);
            }
            (flags, count)
        };
        let (folded_h, unfolded_h) = fold_band_heights(available, lane_count, folded_count);
        let mut band_y = row.y + AUTOMATION_BAND_INSET_PX;
        for (lane_idx, (target, lane)) in track.automation_lanes.iter().enumerate() {
            let is_folded = folded_flags.get(lane_idx).copied().unwrap_or(false);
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

#[cfg(test)]
mod display_order_tests {
    use super::{AUTOMATION_BAND_INSET_PX, project_lanes_with_rows_folded};
    use std::collections::HashSet;
    use yeban_model::{AutomationLane, AutomationTarget, EntityId, TrackKind, TrackV3};

    /// ISS-MY132LY7-B982E5: automation lanes must follow `display_track_ids()`
    /// rather than `BTreeMap` ULID order so reordered tracks never shift lanes.
    #[test]
    fn lanes_align_with_display_track_order_not_ulid_order() {
        let mut project = yeban_model::samples::default_project();
        project
            .tracks
            .retain(|id, _| *id == project.master_bus_track_id);
        let a = EntityId::new();
        let b = EntityId::new();
        let (low, high) = if a < b { (a, b) } else { (b, a) };
        for (id, name) in [(low, "Low"), (high, "High")] {
            let mut track = TrackV3 {
                id,
                name: name.to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            };
            let target = AutomationTarget::TrackVolume { track_id: id };
            track
                .automation_lanes
                .insert(target, AutomationLane::implicit(target));
            project.tracks.insert(id, track);
        }
        // Reverse display order relative to ULID order.
        project.track_order = vec![high, low];
        let rows = crate::bridge::track_rows(&project);
        let lanes = project_lanes_with_rows_folded(&project, &rows, 10, 0, &HashSet::new())
            .expect("lane projection succeeds");
        assert_eq!(lanes.len(), 2);
        assert_eq!(lanes[0].track_index, 0);
        assert_eq!(lanes[0].track_id, high.to_canonical_string());
        assert_eq!(lanes[0].band_y, rows[0].y + AUTOMATION_BAND_INSET_PX);
        assert_eq!(lanes[1].track_index, 1);
        assert_eq!(lanes[1].track_id, low.to_canonical_string());
        assert_eq!(lanes[1].band_y, rows[1].y + AUTOMATION_BAND_INSET_PX);
    }
}
