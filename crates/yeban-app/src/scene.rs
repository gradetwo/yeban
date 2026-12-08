//! 演示场景数据 —— 界面外壳的**夹具**，现在由 [`crate::bridge`] 的投影层产出。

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
pub const BREAKPOINT_FULL_HD: u32 = 1180;

/// ⚠ 这是**尺寸**，⛔ 不是断点：演示视口 / 基准帧的宽（规范 §1.2 的全展开档 `1920×1080`）。
pub const DEMO_VIEWPORT_WIDTH: u32 = 1920;

/// `[UI-GRID-002]` 折叠区间下界: 1366–1919 逻辑像素宽 → 左栏 36px 图标导轨 + 右栏变抽屉。
pub const BREAKPOINT_MIN: u32 = 1366;

/// 演示轨道名 —— **现在只是判据锚点**：值由 `bridge::demo_project()` 的投影复现。
pub const TRACK_NAMES: [&str; TRACK_COUNT] = ["鼓", "贝斯", "铺底", "主音", "弦乐", "打击"];

/// 场景名 —— 同上（判据锚点，事实源是演示工程的 `scenes`）。
pub const SCENE_NAMES: [&str; SCENE_COUNT] = ["Intro", "Verse", "Chorus", "Drop"];

/// 章节卡片名 —— 同上（事实源是演示工程的 `sections`）。
pub const SECTION_NAMES: [&str; SCENE_COUNT] = ["Intro", "Verse", "Chorus", "Outro"];

/// 音符实体的演示 ULID —— 事实源是演示工程 MIDI 片段里的 `MidiNote::id`。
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

/// 底部控制台的五个标签。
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

/// 演出用的推子位置 (0.0–1.0 归一化)。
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
    pub viewport_width: u32,
    /// 演示视口高度 (逻辑像素)。
    pub viewport_height: u32,
}

impl DemoScene {
    /// 由一个**投影结果**构造外壳场景。这是界面侧唯一的取数口径。
    #[must_use]
    pub fn from_view(view: &ViewState) -> Self {
        Self::from_view_with_session(view, 0, NO_BRANCH_LABEL)
    }

    /// 由投影 + **会话运行态**构造外壳场景（T-FIX-2005299）。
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
    #[must_use]
    pub const fn is_compact(viewport_width: u32) -> bool {
        viewport_width < BREAKPOINT_FULL_HD
    }

    /// 演示场景自身的断点判定结果 (**模型侧口径**)。
    #[must_use]
    pub const fn compact(&self) -> bool {
        Self::is_compact(self.viewport_width)
    }
}

impl Default for DemoScene {
    fn default() -> Self {
        Self::from_view(&ViewState::demo())
    }
}

/// 校验一个字符串是不是**真正的** ULID 文本形式。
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
