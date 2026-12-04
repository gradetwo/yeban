//! 演示场景数据 —— 界面外壳的**夹具**，现在由 [`crate::bridge`] 的投影层产出。
//!
//! 规范来源 (Normative):
//! - `[UI-GRID-002]` UI/UX 规范 §1.2: 规范原文是 `≥ 1920×1080 全展开 / 1366–1919 折叠`
//!   (`docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md:99-100`)。⭐ 任务单 `#195`
//!   由**负责人裁决**把阈值移到 [`BREAKPOINT_FULL_HD`] = `1180` (规范本身 ⛔ 未改)。
//!   断点判定在 [`DemoScene::is_compact`] 里落成可测的纯函数。
//! - `[UI-TEST-001]` §12.2: `note-{ulid}` / `clip-{ulid}` 里的 ULID 必须真实合法
//!   (26 字符 Crockford Base32), 否则语义 ID 就成了编造的字符串。
//! - `[MODEL-AST-002]` `YebanProjectV1` 是唯一权威工程结构。
//! - `[MODEL-ISO-001]` 三层状态物理隔离: **走带位置**（`timecode`）与**当前分支**
//!   (`branch_name`) 属于会话运行态 / 提交图谱，**不在** `YebanProjectV1` 里。
//!   本模块因此**不从工程里编造它们**：时间码由投影的拍号网格在走带位置上算出，
//!   分支名由调用方传入的会话显示态给（T-FIX-2005299；没有会话时如实报"无分支"）。
//!
//! ## 这一版与上一版的区别（这是本工作线的核心变更）
//!
//! 上一版里 [`TRACK_NAMES`] / [`NOTE_ULIDS`] / [`CLIP_ULIDS`] / [`SECTION_NAMES`] 是
//! **界面的唯一数据源** —— 一组 `&'static str`。现在它们只是[**判据锚点**]：
//! 真正的数据源是 [`crate::bridge::demo_project`] 返回的一个 `YebanProjectV1`，
//! 由 [`ViewState::demo`] → [`DemoScene::from_view`] 投影出来（ISS-MX4FZU8N：
//! 中间的 `DemoScene::demo` 薄包装已删除，界面侧统一走 `from_view`）。
//!
//! `bridge::tests::demo_projection_reproduces_the_scene_constants` 逐字钉住
//! "常量的值 == 演示工程投影出来的值"；`elements.rs` 的注册表也改为由投影构造。
//! 于是"演示数据"与"真实工程数据"走的是**同一条代码路径** ——
//! 换成 `yeban_model::samples::filled_project()` 时没有任何分支切换。
//!
//! ## 与 `.slint` 的字面量重复：已消除（本线）
//!
//! 上一版 `ui/workspace/arrangement_view.slint` 与 `ui/piano_roll.slint` 里各自内联了
//! 一份同样的 ULID / 轨道名数组作为**属性默认值**（Slint 数组属性需要默认值才能独立渲染）。
//! 本线把 arrangement / session 两处的默认值改成**空数组**，由 Rust 侧经
//! `src/host.rs` 单向注入 —— 重复只剩 `piano_roll.slint` 一处（见 notes 的未实现项）。

use crate::bridge::ViewState;
use crate::undo::undo_session::NO_BRANCH_LABEL;

/// 演示轨道数。与演示工程 `demo_project()` 的非主总线轨道数一致（有判据钉住）。
pub const TRACK_COUNT: usize = 6;

/// 演示场景数 (Session View 的行数)。
pub const SCENE_COUNT: usize = 4;

/// 演示音符数。
pub const NOTE_COUNT: usize = 6;

/// 演示剪辑数。
pub const CLIP_COUNT: usize = 3;

/// `[UI-GRID-002]` 全展开断点: `>= 1180` 逻辑像素宽 → 左栏 240px + 右栏常驻 280px。
///
/// ⭐ `#195`：阈值由 `1920` 移到 `1180`（**负责人裁决选 B**）⇒ `1024` 仍折叠、
/// `1180` 本身即展开、`1440` / `1920` 都展开。规范原文 `≥ 1920` 见
/// `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md:99`（⛔ 本单未改 docs）。
pub const BREAKPOINT_FULL_HD: u32 = 1180;

/// ⚠ 这是**尺寸**，⛔ 不是断点：演示视口 / 基准帧的宽（规范 §1.2 的全展开档 `1920×1080`）。
///
/// 5 张基准帧与 `DPR` 换算都以它为准；断点降到 `1180` **不动**这个数
/// （否则 1920 基准帧会变成 1180 宽，`#195` 的第 315 条就破了）。
pub const DEMO_VIEWPORT_WIDTH: u32 = 1920;

/// `[UI-GRID-002]` 折叠区间下界: 1366–1919 逻辑像素宽 → 左栏 36px 图标导轨 + 右栏变抽屉。
///
/// ⚠ `#195` 之后**没有任何读者**：判定已统一由 [`BREAKPOINT_FULL_HD`] = `1180` 承担，
/// 本值（规范原文的下界 `1366`）高于现行阈值 ⇒ 保留为规范对齐的锚点，⛔ 不参与判定。
pub const BREAKPOINT_MIN: u32 = 1366;

/// 演示轨道名 —— **现在只是判据锚点**：值由 `bridge::demo_project()` 的投影复现。
pub const TRACK_NAMES: [&str; TRACK_COUNT] = ["鼓", "贝斯", "铺底", "主音", "弦乐", "打击"];

/// 场景名 —— 同上（判据锚点，事实源是演示工程的 `scenes`）。
pub const SCENE_NAMES: [&str; SCENE_COUNT] = ["Intro", "Verse", "Chorus", "Drop"];

/// 章节卡片名 —— 同上（事实源是演示工程的 `sections`）。
pub const SECTION_NAMES: [&str; SCENE_COUNT] = ["Intro", "Verse", "Chorus", "Outro"];

/// 音符实体的演示 ULID —— 事实源是演示工程 MIDI 片段里的 `MidiNote::id`。
///
/// [`crate::elements::ElementRegistry`] 用它们生成 `note-{ulid}-rect`，而注册表现在由
/// 投影构造，因此这组常量与工程里的音符身份**逐字对账**。
pub const NOTE_ULIDS: [&str; NOTE_COUNT] = [
    "01J8Z5Q0R7K3M9X2V4B6N8P1A2",
    "01J8Z5Q0R7K3M9X2V4B6N8P1A3",
    "01J8Z5Q0R7K3M9X2V4B6N8P1B0",
    "01J8Z5Q0R7K3M9X2V4B6N8P1C7",
    "01J8Z5Q0R7K3M9X2V4B6N8P1D4",
    "01J8Z5Q0R7K3M9X2V4B6N8P1E1",
];

/// 剪辑实体的演示 ULID —— 事实源是演示工程里 `ClipPlacement::id`（时间轴摆放身份）。
pub const CLIP_ULIDS: [&str; CLIP_COUNT] = [
    "01J8Z5Q0R7K3M9X2V4B6N8P1F9",
    "01J8Z5Q0R7K3M9X2V4B6N8P1G6",
    "01J8Z5Q0R7K3M9X2V4B6N8P1H3",
];

/// 底部控制台的四个标签。
///
/// `name` 就是语义 ID 里的 `{tab_name}` —— `[UI-TEST-001]` 要求它是稳定的小写连字符串,
/// 因此这里同时是「Rust 侧注册表」与「`.slint` 侧 `tab-names` 默认值」的事实源。
pub const CONSOLE_TABS: [ConsoleTab; 5] = [
    ConsoleTab {
        name: "piano-roll",
        label: "钢琴卷帘",
    },
    ConsoleTab {
        name: "mixer",
        label: "混音控制台",
    },
    ConsoleTab {
        name: "devices",
        label: "设备机架",
    },
    ConsoleTab {
        name: "stacked",
        label: "设备堆叠",
    },
    ConsoleTab {
        name: "routing",
        label: "路由图",
    },
];

/// 卷帘工具矩阵 (`[UI-NOTE-003]` 规范 §3.3): 1 选择 / 2 铅笔 / 3 剪刀 / 4 力度 / 5 橡皮擦。
pub const TOOL_NAMES: [&str; 5] = ["select", "pencil", "knife", "velocity", "eraser"];

// ⭐ **删除登记（任务单 `#157`，2026-10-17）**：这里原先有两条**编造的数据面**常量 ——
// 一条是三台设备的显示名（`DEVICE_NAMES`），另一条是四段 EQ 的频段名（`EQ_BANDS`）。
// 前者被 `elements.rs` 的注册表与 `device_rack.slint` 的 `device-names` 默认值共同消费，
// 后者只被四个**没有数据源**的静态旋钮消费（`band-gains` 无写者）。
// 设备机架改为由 `ViewState::devices`（`TrackV3::devices` 的投影）驱动之后，两者都没有
// 消费者 ⇒ 删除。⛔ 不在本文件复活任何设备 / 参数名表：参数名与值域的唯一事实源是
// `crate::effect_params`（`#[path]` 共享 `yeban-mcp` 的那一份，见 `src/lib.rs`）。
//
// ⚠ 规范 §5.1 的 4 段 EQ 频段语义（`low` / `low-mid` / `high-mid` / `high`）**仍然存在
// 于规范里**，但界面今天没有实现它（设备链只有一格真的 `eq_low_gain` 滑块）⇒ 本单
// 不保留一份"看起来像实现"的词表。

/// 演出用的推子位置 (0.0–1.0 归一化)。
///
/// **这是会话运行态而不是工程状态**：真实数值来自 `[ARCH-UI-002]` 的无锁 Meter SPSC
/// （由 `yeban-engine` 每 60Hz 推送），不落在 `YebanProjectV1` 里。演示期先用常量。
pub const FADER_LEVELS: [f32; TRACK_COUNT] = [0.72, 0.55, 0.48, 0.62, 0.35, 0.40];

/// 推子分贝显示值 —— 事实源是演示工程每轨的 `TrackV3::volume_db`（有判据逐字对账）。
pub const FADER_DB_LABELS: [&str; TRACK_COUNT] = ["-3.2", "-6.0", "-8.4", "-4.8", "-12.0", "-10.6"];

/// 一个控制台标签: `name` 进语义 ID, `label` 进可读标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleTab {
    /// 语义 ID 片段, 必须是小写连字符串 (`piano-roll` / `mixer` / `devices`)。
    pub name: &'static str,
    /// 人类可读标签 (进 `accessible-label`)。
    pub label: &'static str,
}

/// 界面外壳的场景参数（窗口标题 / 走带显示 / 视口尺寸）。
///
/// 字段拆成两类，**不混用**（`[MODEL-ISO-001]`）：
/// - **工程派生**：`title` / `bpm_display` —— 由 [`Self::from_view`] 从投影取；
/// - **会话运行态**：`timecode` / `branch_name` —— 走带位置与活跃分支的真实值
///   （T-FIX-2005299；没有会话时分支名如实报"无分支"）；
/// - **本机视口**：`viewport_*` —— 本机探测。
#[derive(Debug, Clone, PartialEq)]
pub struct DemoScene {
    /// 窗口标题（来自 `YebanProjectV1::title`）。
    pub title: String,
    /// 顶栏时间码显示值（会话运行态：走带位置按工程拍号网格格式化）。
    pub timecode: String,
    /// 顶栏 BPM 显示值（来自工程 `bpm`，格式化由投影层完成）。
    pub bpm_display: String,
    /// 顶栏分支名（会话运行态：活跃分支真名，无分支时为 [`NO_BRANCH_LABEL`]）。
    pub branch_name: String,
    /// 启动时是否直接进 Arrangement 视图 (规范的默认视图是线性编曲)。
    pub arrangement_by_default: bool,
    /// 演示视口宽度 (逻辑像素) —— 恒 [`DEMO_VIEWPORT_WIDTH`] = `1920`（规范 §1.2 的
    /// 全展开档 / 基准帧口径）。⚠ 它是**尺寸**，⛔ 不跟 [`BREAKPOINT_FULL_HD`] 走。
    pub viewport_width: u32,
    /// 演示视口高度 (逻辑像素)。
    pub viewport_height: u32,
}

impl DemoScene {
    /// 由一个**投影结果**构造外壳场景。这是界面侧唯一的取数口径。
    ///
    /// 演示场景由 [`ViewState::demo`] 投影、真实工程由 [`ViewState::from_project`]
    /// 投影，二者的错误口径都由投影层负责——本构造器只消费投影结果（ISS-MX4FZU8N）。
    ///
    /// 没有会话可读时（无头 / 测试装配）：时间码是走带位置 0 按工程拍号网格算出的
    /// 真值，分支名如实报"无分支"（[`NO_BRANCH_LABEL`]）——没有会话就没有分支。
    /// 有会话的装配点用 [`Self::from_view_with_session`]。
    #[must_use]
    pub fn from_view(view: &ViewState) -> Self {
        Self::from_view_with_session(view, 0, NO_BRANCH_LABEL)
    }

    /// 由投影 + **会话运行态**构造外壳场景（T-FIX-2005299）。
    ///
    /// `position_ticks` 是引擎走带此刻的位置（装配时为 0），按工程拍号网格格式化；
    /// `branch_label` 是活跃分支的真实名，或无分支时的响亮标记
    /// （[`UndoDisplay::branch_label`]，不要在这里自己拼字符串）。
    #[must_use]
    pub fn from_view_with_session(
        view: &ViewState,
        position_ticks: u64,
        branch_label: &str,
    ) -> Self {
        Self {
            title: view.title.clone(),
            timecode: view.timecode_at(position_ticks),
            bpm_display: view.bpm_display.clone(),
            branch_name: branch_label.to_owned(),
            arrangement_by_default: true,
            viewport_width: DEMO_VIEWPORT_WIDTH,
            viewport_height: 1080,
        }
    }

    /// `[UI-GRID-002]` 响应式断点判定: 视口宽度是否落在「折叠」档。
    ///
    /// 规范原文 (`docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md:99-100`):
    /// - `≥ 1920×1080`: 全展开 (左栏 240px, 右栏常驻 280px);
    /// - `1366×768 ～ 1919×1079`: 左栏默认收起为 36px 图标导轨, 右栏自动折叠为抽屉。
    ///
    /// ⭐ `#195`：实际阈值由**负责人裁决选 B** 移到 `1180`（见 [`BREAKPOINT_FULL_HD`]）：
    /// - `>= 1180`: 展开 —— `1180` 本身即展开（`1180 < 1180` 为假）、`1440` / `1920` 展开;
    /// - `< 1180`: 折叠 —— `1024` / `800` 都仍折叠。
    ///
    /// 规范没有规定 `< 1366` 时怎么办。本实现取**保守解**: 仍然折叠 (与更窄的档同一条),
    /// 因为"更窄的屏幕要求更多折叠"是唯一不会破坏可用性的方向。这一条属于规范缺口,
    /// 已登记在 `docs/ledger/ui-shell-notes.md` 的 needs 里等人类裁决。
    #[must_use]
    pub const fn is_compact(viewport_width: u32) -> bool {
        viewport_width < BREAKPOINT_FULL_HD
    }

    /// 演示场景自身的断点判定结果 (**模型侧口径**)。
    ///
    /// ⭐ `#191`：界面运行时**不再**由宿主在装配时写入这个值 —— `ui/app.slint` 的
    /// `MainWindow.compact` 是 `self.width < 1180px` 的表达式绑定，跟的是**真实窗口宽**。
    /// 本方法保留为纯函数判据（`scene.rs` 的单测与测试夹具用它推算"这个宽度应当是哪一档"），
    /// ⛔ 不是 `MainWindow.compact` 的唯一事实源。
    #[must_use]
    pub const fn compact(&self) -> bool {
        Self::is_compact(self.viewport_width)
    }
}

impl Default for DemoScene {
    fn default() -> Self {
        // 与删除前的 `demo()` 逐字同式（ISS-MX4FZU8N）：保留 `Default` 这一
        // 公开 API，但不再经过被移除的薄包装。
        Self::from_view(&ViewState::demo())
    }
}

/// 校验一个字符串是不是**真正的** ULID 文本形式。
///
/// 规则来自 `MODEL-AST-001`/ADR-0001 D6 的实测结论: 26 个字符, 字母表是 Crockford Base32
/// (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`, 大小写不敏感, 不含 `I`/`L`/`O`/`U`)。
///
/// 存在的意义: 语义 ID 里的 `{ulid}` 段来自**实体身份**（现在由投影给出），而身份是运行时
/// 生成的。把校验写成可测函数，而不是让编造的字符串混进语义 ID —— 那会让
/// `note-{ulid}-rect` 这个约定形同虚设。
#[must_use]
pub fn is_ulid_text(value: &str) -> bool {
    if value.len() != 26 {
        return false;
    }
    value.bytes().all(|byte| {
        let upper = byte.to_ascii_uppercase();
        upper.is_ascii_digit()
            || (upper.is_ascii_uppercase() && !matches!(upper, b'I' | b'L' | b'O' | b'U'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::BridgeError;

    #[test]
    fn demo_ulids_are_real_ulid_text() {
        for ulid in NOTE_ULIDS.iter().chain(CLIP_ULIDS.iter()) {
            assert!(
                is_ulid_text(ulid),
                "演示 ULID `{ulid}` 不是合法的 26 字符 Crockford Base32"
            );
        }
    }

    #[test]
    fn ulid_checker_rejects_the_obvious_wrong_shapes() {
        // 25 / 27 字符
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1A"));
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1A22"));
        // 含 Crockford 排除字符 I / L / O / U
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1AI"));
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1AL"));
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1AO"));
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1AU"));
        // 非 ASCII 数字 / 连字符
        assert!(!is_ulid_text("01J8Z5Q0R7K3M9X2V4B6N8P1-2"));
        // 小写是允许的 (规范要求大小写不敏感)
        assert!(is_ulid_text("01j8z5q0r7k3m9x2v4b6n8p1a2"));
    }

    #[test]
    fn ulids_are_distinct() {
        let mut all: Vec<&str> = NOTE_ULIDS
            .iter()
            .chain(CLIP_ULIDS.iter())
            .copied()
            .collect();
        all.sort_unstable();
        let before = all.len();
        all.dedup();
        assert_eq!(before, all.len(), "演示 ULID 有重复 —— 元素 ID 会因此撞车");
    }

    /// `[UI-GRID-002]` 断点判据。边界逐个钉死, 不靠"看起来对"。
    ///
    /// ⭐ `#195`：阈值 `1920 → 1180`，所以边界值也随之移。`1180` 这一档要**恰好**判：
    /// `width < 1180` ⇒ `1180` 本身是 `false`（展开），`1179` 才是 `true`（折叠）。
    #[test]
    fn compact_breakpoint_matches_the_spec_table() {
        assert_eq!(BREAKPOINT_FULL_HD, 1180, "断点常量必须就是 1180");
        // >=1180: 全展开（含 1180 本身、1440、1920）
        assert!(!DemoScene::is_compact(1180));
        assert!(!DemoScene::is_compact(1440));
        assert!(!DemoScene::is_compact(1920));
        assert!(!DemoScene::is_compact(2560));
        assert!(!DemoScene::is_compact(3840));
        // <1180: 折叠（原规范 1366–1919 折叠档在 1180 以上已被裁决为展开）
        assert!(DemoScene::is_compact(1179));
        assert!(DemoScene::is_compact(1168));
        assert!(DemoScene::is_compact(1024));
        assert!(DemoScene::is_compact(800));
    }

    #[test]
    fn demo_scene_starts_expanded() {
        let scene = DemoScene::from_view(&ViewState::demo());
        assert_eq!(
            scene.viewport_width, DEMO_VIEWPORT_WIDTH,
            "演示视口宽是**尺寸**（基准帧 1920），⛔ 不跟断点走"
        );
        assert!(scene.viewport_width >= BREAKPOINT_FULL_HD);
        assert!(!scene.compact(), "1920 宽的演示视口必须落在全展开档");
        assert!(scene.arrangement_by_default);
    }

    /// 判据: 外壳场景的**工程派生字段**确实来自投影（而不是另一份常量）。
    #[test]
    fn demo_scene_is_projected_from_the_demo_project() {
        let view = ViewState::demo();
        let scene = DemoScene::from_view(&view);
        assert_eq!(scene.title, view.title);
        assert_eq!(scene.bpm_display, view.bpm_display);
        assert_eq!(scene.title, "夜半 Yeban");
        assert_eq!(scene.bpm_display, "120.00");
        // 会话运行态字段**不是**工程字段（[MODEL-ISO-001]），但也不许是编造的占位：
        // 时间码是走带位置 0 按工程拍号网格算出的真值；没有会话时分支名如实报"无分支"。
        assert_eq!(scene.timecode, view.timecode_at(0));
        assert_eq!(scene.timecode, "001.01.000");
        assert_eq!(scene.branch_name, NO_BRANCH_LABEL);
        // `from_view` 是同一个口径：换一个工程 ⇒ 换一个标题 / BPM。
        let filled = yeban_model::samples::filled_project();
        let filled_view = ViewState::from_project(&filled).expect("投影");
        let filled_scene = DemoScene::from_view(&filled_view);
        assert_eq!(filled_scene.title, "Yeban Model Core Sample");
        assert_eq!(filled_scene.bpm_display, "128.00");
        assert_ne!(filled_scene.title, scene.title);
    }

    /// 判据（T-FIX-2005299）：有会话的装配把真实走带位置与真实分支名带进外壳场景。
    #[test]
    fn from_view_with_session_carries_real_transport_and_branch() {
        let view = ViewState::demo();
        let scene =
            DemoScene::from_view_with_session(&view, 3840, "anon-01J8Z5Q0R7K3M9X2V4B6N8P1A2");
        assert_eq!(scene.timecode, "002.01.000");
        assert_eq!(scene.branch_name, "anon-01J8Z5Q0R7K3M9X2V4B6N8P1A2");
        // 同一个口径：换一个工程 ⇒ 时间码按新工程的拍号网格算。
        let filled = yeban_model::samples::filled_project();
        let filled_view = ViewState::from_project(&filled).expect("投影");
        let filled_scene = DemoScene::from_view_with_session(&filled_view, 3840, "main");
        assert_eq!(filled_scene.timecode, filled_view.timecode_at(3840));
        assert_eq!(filled_scene.branch_name, "main");
    }

    /// 判据: 非法工程在投影层返回 `Err` 而不是 panic（ISS-MX4FZU8N：薄包装删除后，
    /// 这条错误口径由 [`ViewState::from_project`] 直接承担，`DemoScene::from_view`
    /// 只消费已投影的结果）。
    #[test]
    fn from_project_propagates_projection_errors() {
        let mut project = yeban_model::samples::default_project();
        project.time_signature.denominator = 0;
        assert_eq!(
            ViewState::from_project(&project).map(|_| ()),
            Err(BridgeError::ZeroTimeSignatureDenominator)
        );
    }

    #[test]
    fn console_tab_names_are_well_formed() {
        for tab in CONSOLE_TABS {
            assert!(!tab.name.is_empty());
            assert!(
                tab.name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "控制台标签名 `{}` 必须是小写连字符串",
                tab.name
            );
            assert!(!tab.label.is_empty());
        }
    }
}
