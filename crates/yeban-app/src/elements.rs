//! 语义元素 ID 注册表 —— `[UI-TEST-001]` 与 `[UI-MCP-002]` 的 Rust 侧基础。
//!
//! 规范来源 (Normative):
//! - `[UI-TEST-001]` UI/UX 规范 §12.2「稳定语义元素寻址」: 自动化**必须**基于语义
//!   Element ID, 严禁绝对像素坐标。约定族: `track-{i}-fader` / `note-{ulid}-rect` /
//!   `clip-{ulid}-header` / `tab-{name}-button`。
//! - `[UI-MCP-002]` §12.5「动态区域自动遮罩」: 走带光标 / VU 电平 / 时间码每帧跳变,
//!   截图比对前必须按元素包围盒置黑 —— 因此注册表要能**回答"哪些是动态区域"**。
//! - `[UI-MCP-001]` §12.3: 三级权限分层的第一层 `ReadOnly` 就是"检索控件树 + 读属性",
//!   它消费的正是这份注册表。
//!
//! ## 为什么 .slint 侧还需要一份注册表
//!
//! Slint 1.18.1 **确实**有原生元素标识机制, 但有两个, 且都不是我们要的那一个:
//!
//! 1. `accessible-id` —— `.slint` 里的字符串属性, 语义最接近 "DOM id"。核验出处:
//!    语言参考「Common Properties & Callbacks」的 Accessibility Properties 一节
//!    (<https://docs.slint.dev/latest/docs/slint/reference/common/>), 原文:
//!    "A unique identifier for the element, used to identify widgets for automation and
//!    testing purposes."。`ui/` 下每个关键节点都设了它。
//! 2. 元素 `id` (`foo := Rectangle {}`) —— 由 `i-slint-backend-testing` 的
//!    `ElementHandle::find_by_element_id` 查询, 但它的键是
//!    **`组件名::局部名`** 这种"限定 id", 不是我们想要的业务语义
//!    (出处: <https://docs.rs/i-slint-backend-testing/1.18.1/i_slint_backend_testing/struct.ElementHandle.html>)。
//!
//! 两者都**只在有窗口实例时才存在**。而 yeban-app 的无头路径 (`--headless`) 故意不构造
//! 窗口 (见 `src/main.rs` 的理由), 所以需要一份**纯 Rust、零 Slint 依赖**的注册表:
//! CI 可以在没有显示器、没有渲染后端的情况下断言"元素该在的都在, ID 都合法, 动态区域都登记了"。
//! 有窗口实例时, `yeban-ui-test-port` 用 `accessible_id()` / `find_by_element_id` 交叉核对
//! 这份注册表 (那是它的工作, 不在本文件范围)。
//!
//! ## 红线 4 的精神: 不用 HashMap
//!
//! `AGENTS.md` §2 红线 4 禁止在持久化 AST 里用 `HashMap`/`HashSet`。注册表不是持久化 AST,
//! 但同样是"跨进程、跨重启必须给出同一份迭代顺序"的集合 —— 截图回归与元素清单 diff 都要
//! 稳定的顺序。因此这里用 `BTreeMap`, 并用测试钉死"迭代顺序是排序后的"。

use std::collections::BTreeMap;

use crate::bridge::ViewState;
use crate::scene::{CONSOLE_TABS, TOOL_NAMES};

/// 一个语义元素在无障碍树里的角色。
///
/// 取值与 `.slint` 的 `accessible-role` 枚举**同名同义** —— 核验出处:
/// 语言参考「Built-in Enums → AccessibleRole」
/// (<https://docs.slint.dev/latest/docs/slint/reference/property-types/builtin-enums/>)。
/// 保留这层映射而不是直接暴露 `&'static str`, 是为了让"注册表说它是 slider, `.slint` 里
/// 却写了 button"这类漂移在类型层面就可疑。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ElementKind {
    /// `button`: 可按下并触发一个动作。
    Button,
    /// `slider`: 连续可调值 (推子 / 分割线 / 声像)。
    Slider,
    /// `text-input`: 可编辑文本 (BPM 敲入 / 搜索框)。
    TextInput,
    /// `tab`: 单个标签页。
    Tab,
    /// `tab-list`: 标签页容器。
    TabList,
    /// `list`: 列表容器。
    List,
    /// `list-item`: 列表 / 集合里的一个条目 (音符、剪辑、插槽、通道条)。
    ListItem,
    /// `region`: 有边界的语义区域 (面板、画布)。
    Region,
    /// `progress-indicator`: 进度 / 电平类指示器。
    ProgressIndicator,
    /// `switch`: 开关 (旁通)。
    Switch,
    /// `text`: 只读文本。
    Text,
    /// `combobox`: 下拉选择 (分支选择器)。
    Combobox,
    /// `groupbox`: 分组容器 (通道条)。
    GroupBox,
    /// `image`: 图形 (频响曲线占位)。
    Image,
    /// `complementary`: 地标 —— 补充主内容的分区 (侧栏、AI 协作栏)。
    Complementary,
    /// `content-info`: 地标 —— 应用或内容的信息条 (状态栏)。
    ContentInfo,
    /// `main`: 地标 —— 主内容区 (工作区画布)。每个视图恰好一个。
    Main,
    /// ⭐ `banner`: 地标 —— 横跨全宽、与主内容**并列**的一条通知 (任务单 `#86` 甲)。
    ///
    /// 取 Slint `AccessibleRole::Banner`（上游
    /// `i-slint-common-1.18.1/enums.rs` 的变体，kebab 名 `banner` 已登记在
    /// `yeban_ui_test_port::tree::KNOWN_ROLES`，本单之前**没有**任何元素用它）。
    ///
    /// ⚠ 为什么不用 `content-info`：那个角色已经被状态栏占着，而"一条错误横幅"
    /// 与"状态栏"是**两个**语义节点（判据要能分开寻址，屏读器要能分开念）。
    /// 上游的角色表里**没有** `alert` —— `banner` 是可用的最近似取值，如实登记这一点。
    Banner,
}

impl ElementKind {
    /// 返回 `.slint` `accessible-role` 的字面取值。
    #[must_use]
    pub const fn accessible_role(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Slider => "slider",
            Self::TextInput => "text-input",
            Self::Tab => "tab",
            Self::TabList => "tab-list",
            Self::List => "list",
            Self::ListItem => "list-item",
            Self::Region => "region",
            Self::ProgressIndicator => "progress-indicator",
            Self::Switch => "switch",
            Self::Text => "text",
            Self::Combobox => "combobox",
            Self::GroupBox => "groupbox",
            Self::Image => "image",
            Self::Complementary => "complementary",
            Self::ContentInfo => "content-info",
            Self::Main => "main",
            Self::Banner => "banner",
        }
    }
}

/// 一个语义元素的元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementMeta {
    /// 语义 ID, 形如 `track-0-fader` / `note-01J8…-rect`。
    pub id: String,
    /// 无障碍角色。
    pub kind: ElementKind,
    /// 定义它的 `.slint` 文件 (相对 `crates/yeban-app/ui/`), 用于把断言失败映射回源码。
    pub component: &'static str,
    /// 人类可读标签, 对应 `.slint` 的 `accessible-label`。
    pub label: String,
    /// `[UI-MCP-002]` 是否为每帧跳变的高频刷新区域 (截图比对前必须置黑)。
    pub dynamic_region: bool,
    /// T-FIX-155：该语义 ID 今天没有活控件（只存在于死文件 transport.slint 的登记）。
    /// component 此时存的是缺席原因，不是文件名；component_paths_point_at_real_slint_files 跳过它。
    pub known_absent: bool,
}

/// 语义元素注册表: `BTreeMap<id, ElementMeta>`。
///
/// 重复插入同一个 ID 是**编程错误** —— [`Self::insert`] 会返回被顶掉的旧值,
/// [`Self::demo`] 直接用 `expect` 炸掉, 测试会变红。
#[derive(Debug, Clone, Default)]
pub struct ElementRegistry {
    entries: BTreeMap<String, ElementMeta>,
}

impl ElementRegistry {
    /// 按 `ui/` 下 `.slint` 文件里**实际写着**的 `accessible-id` 构建演示注册表。
    ///
    /// 演示注册表 = [`crate::bridge::ViewState::demo`]（演示 `YebanProjectV1` 的投影）
    /// 的注册表。它不是"另一份常量"—— 与真实工程走的是**同一条**路径：
    /// [`Self::from_view`]。
    #[must_use]
    pub fn demo() -> Self {
        Self::from_view(&ViewState::demo())
    }

    /// 由**投影结果**构造注册表：条目数、`{ulid}` 段与标签全部来自工程。
    ///
    /// 覆盖面: 骨架里每一个带 `accessible-id` 的节点。`.slint` 里加了 ID 而这里没加,
    /// `console_tab_buttons_cover_every_declared_tab` 一类的判据抓不住 —— 那种漂移靠
    /// `yeban-ui-test-port` 的有窗实例对账 (见模块文档), 属于已登记的边界。
    ///
    /// 哪些族**不由**工程驱动（如实登记，见 `docs/ledger/app-binding-notes.md`）：
    /// 控制台标签 / 卷帘工具矩阵 / 两个对话框 —— 它们要么是规范级常量
    /// （工具矩阵），要么没有对应的模型实体。
    ///
    /// ⭐ **侧栏条目从这份"静态"清单里移出**（旧版在这里写死 8 条合成标签，而
    /// `.slint` 那边内联 8 个仓里不存在的乐器名）。现在它的条数、顺序、标签全部来自
    /// [`crate::bridge::sidebar_category_content`]：乐器 = 采样库清单，采样 =
    /// `ViewState::asset_pool_names()`（**工程数据**），预置 = 空（模型无载体）。
    /// ⚠ 它**没有**被加进 [`MODEL_DRIVEN_FAMILIES`]，理由与下面的 `device-` 同款。
    /// ⭐ **任务单 `#157` 移出了"设备机架"**：设备卡片现在**由** `ViewState::devices`
    /// 驱动（条目数 / 名字 / 旁通 / 参数读数）⇒ 它不再是静态部件。⚠ 它**没有**被加进
    /// [`MODEL_DRIVEN_FAMILIES`]：那份清单是**前缀**表，加 `"device-"` 会把
    /// `device-rack`（区域本身）与 `device-rack-eq-curve`（占位图）也算成工程驱动；
    /// 设备卡的"数据来自工程"由 `tests/device_rack_projection.rs` 直接钉住。
    #[must_use]
    pub fn from_view(view: &ViewState) -> Self {
        let mut registry = Self::default();

        // ------------------------------------------------------------ 外壳
        //
        // ⭐ T-FIX-218：旧侧栏（`ui/sidebar.slint` 的 `Sidebar` 组件）已删 ——
        // 它早已被 `ui/left_panel.slint` 的浏览器页取代、无人 `import`、不参与
        // 编译（见 `ui/tokens.slint` 的 `ImeAwareTextInput` 注释），`sidebar` /
        // `sidebar-collapse-button` / `sidebar-search-field` /
        // `sidebar-category-{i}-button` / `sidebar-empty` / `sidebar-item-{i}`
        // 这族语义 ID 在任何 `.slint` 里都不再存在 ⇒ 注册表里也不登记（覆盖判据
        // `slint_accessible_ids_and_registry_cover_each_other` 要求注册表与
        // `.slint` 双向覆盖，留着就是幽灵条目）。数据面不受影响：
        // [`crate::bridge::sidebar_category_content`] 的投影仍由宿主
        // `host::inject_sidebar` 注入 `MainWindow.sidebar-items`（左栏搜索框经
        // `sidebar-search` 双向绑定），那条链路由 `tests/sidebar_*.rs` 的契约面
        // 判据钉住。

        // ------------------------------------------------------------ 顶栏走带
        //
        // ⭐ T-FIX-122（2026-11-23）：`transport.slint` 是**死文件**（全仓没有任何
        // `.slint` import 它；`app.slint:8` 只 import `transport_bar.slint` 的
        // `TransportHeaderBar`）。本段 6 条已按"一个 id 一颗真键"落到活文件：
        //   `transport-play-button` / `transport-stop-button` /
        //   `transport-record-button` / `transport-loop-button` /
        //   `transport-metronome-button`（T-FIX-867 恢复的第五颗走带键）与
        //   `transport-timecode`：T-FIX-2006184 起为单击进入编辑态的可交互读数
        //   （`transport-timecode-readout` 朗读权威读数 / `transport-timecode-field` 真输入框）。
        //
        // ⚠ 剩下 9 条**没有可落的活控件**，因此**没有**改指向（改指 = 登记一个不存在
        // 的节点，比指向死文件更假）。第 10 条 `transport-save-button` 已由 T-FIX-676
        // 落到活顶栏（见下方在场登记）：
        //   * `transport-branch-button` / `transport-commit-button` / `transport-revert-button`：
        //     顶栏没有可见键，且 `the_remaining_transport_document_actions_are_not_wired_today`
        //     已登记"能力不存在 / 未接线"；
        //   * `transport-ai-proposal-badge` / `transport-ai-drawer-button`：顶栏没有 AI 徽章
        //     与抽屉入口（AI 侧入口在 `app.slint` 的 `ai-rail-*`）；
        //   * `transport-view-arrangement-button` / `transport-view-session-button` /
        //     `transport-view-toggle-button`：顶栏的 persona 键**不是**这三个视图开关
        //     （语义不同，⛔ 不硬套），视图切换今天只在命令层；
        //   * `transport-bpm-field`：T-FIX-2001986 已从 known-absent 升级为真实登记 ——
        //     活顶栏的 TEMPO 读数现在单击进入编辑态（`bpm-input` 真 TextInput，回车走
        //     `bpm-commit` → 宿主 `wire_bpm_commit` 提交 Op::SetTempo），因此类型对得上；
        //     循环预设 124/128/140 不再占用点击（输入它们天然可达）。
        registry.add(
            "transport-play-button",
            ElementKind::Button,
            "transport_bar.slint",
            "播放 / 暂停 (Space)",
            false,
        );
        registry.add(
            "transport-stop-button",
            ElementKind::Button,
            "transport_bar.slint",
            "停止 (回到起始点)",
            false,
        );
        registry.add(
            "transport-undo-button",
            ElementKind::Button,
            "transport_bar.slint",
            // T-FIX-2005568（d_ui_26 ⑤）：与菜单（app.slint:1958）及走廊钮
            // label/tooltip（transport_bar.slint:2179/2194）逐字一致的「撤销上一步」，
            // 注册表旧名「撤销」是唯一离群者；和弦本身不变。
            "撤销上一步 (Cmd/Ctrl+Z)",
            false,
        );
        registry.add(
            "transport-redo-button",
            ElementKind::Button,
            "transport_bar.slint",
            "重做 (Cmd/Ctrl+Shift+Z)",
            false,
        );
        registry.add(
            "transport-record-button",
            ElementKind::Button,
            "transport_bar.slint",
            "录音",
            false,
        );
        // ⭐ T-FIX-2005061（返工 T-FIX-2004686 ← T-FIX-557）：走带栏预备拍状态按钮
        //    （点击循环 0/1/2 小节，与菜单/快捷键同一分派点）。
        registry.add(
            "transport-count-in-button",
            ElementKind::Button,
            "transport_bar.slint",
            "预备拍小节数（0 = 关）",
            false,
        );
        // ⭐ T-FIX-2006051：走带栏输入监听开关（与菜单同一分派点）。
        registry.add(
            "transport-input-monitor-button",
            ElementKind::Button,
            "transport_bar.slint",
            "输入监听开关",
            false,
        );
        for (id, label) in [
            ("transport-punch-in-button", "设置 Punch-in 打点"),
            ("transport-punch-out-button", "设置 Punch-out 打点"),
            ("transport-punch-clear-button", "清除 Punch 打点"),
        ] {
            registry.add(id, ElementKind::Button, "transport_bar.slint", label, false);
        }
        // T-FIX-2005379：播放标记点四键（加 / 上一个 / 下一个 / 删）。
        // T-FIX-2006456：加第五键「重命名标记」。
        for (id, label) in [
            ("marker-add", "添加标记"),
            ("marker-jump-prev", "上一个标记"),
            ("marker-jump-next", "下一个标记"),
            ("marker-delete", "删除标记"),
            ("marker-rename", "重命名标记"),
        ] {
            registry.add(id, ElementKind::Button, "transport_bar.slint", label, false);
        }
        // T-FIX-2006457：播放标记跳转列表按钮（打开弹出列表；行是动态模板，见下）。
        registry.add(
            "marker-list-button",
            ElementKind::Button,
            "transport_bar.slint",
            "标记列表",
            false,
        );
        // T-FIX-918：顶栏独立 MIDI 录入入口（红色音频录音键之外的按钮；空工程可发现）。
        registry.add(
            "transport-midi-entry-button",
            ElementKind::Button,
            "transport_bar.slint",
            "新建 MIDI 片段并打开钢琴卷帘",
            false,
        );
        // T-FIX-1909：录音预备拍剩余与缺口警告是动态文本，注册表只作静态语义登记。
        registry.add(
            "transport-record-count-in-status",
            ElementKind::Text,
            "transport_bar.slint",
            "预备拍剩余",
            false,
        );
        registry.add(
            "transport-record-fixed-start-warning",
            ElementKind::Text,
            "transport_bar.slint",
            "走带停止 · 录音落点固定",
            false,
        );
        registry.add(
            "transport-record-gap-warning",
            ElementKind::Text,
            "transport_bar.slint",
            "录音缺口警告",
            false,
        );
        // T-FIX-1915：窄档溢出层里的四行工作区入口与栏内 persona 按钮同一落点。
        registry.add(
            "transport-overflow-persona-default-row",
            ElementKind::Button,
            "transport_bar.slint",
            "默认工作区",
            false,
        );
        registry.add(
            "transport-overflow-persona-live-row",
            ElementKind::Button,
            "transport_bar.slint",
            "现场演出模式 (Clip 流)",
            false,
        );
        registry.add(
            "transport-overflow-persona-arrange-row",
            ElementKind::Button,
            "transport_bar.slint",
            "线性编曲模式 (时间轴流)",
            false,
        );
        registry.add(
            "transport-overflow-persona-mix-row",
            ElementKind::Button,
            "transport_bar.slint",
            "混音母带模式 (混音控制台流)",
            false,
        );
        // ⭐ T-FIX-177：REWIND 键（`transport_bar.slint` 的 `btn_rewind`）。
        // 与 stop/play/record 同款三件套，动作落到同一个 `root.rewind()`。
        registry.add(
            "transport-rewind-button",
            ElementKind::Button,
            "transport_bar.slint",
            "返回工程起点 / 归零 [Return]",
            false,
        );
        // ⭐ T-FIX-181：LOOP 键（`transport_bar.slint` 的 `btn_loop`）。T-FIX-173
        // 只在 .slint 侧补了无障碍三件套，注册表漏了这一条 ⇒
        // `slint_accessible_ids_and_registry_cover_each_other` 在基线即红。
        // 标签是静态概括：.slint 侧的 `accessible-label` 是随 `is-looping` 变化的
        // 动态值（`@tr("循环播放开关：开 (C)")` / `@tr("循环播放开关：关 (C)")`），
        // 无法逐字相同 —— 取 play 键 "播放 / 暂停 (Space)" 的同款写法，把两态并成
        // 一条（toast-banner 的动态 label 同款处置，见 elements.rs 约 499 行）。
        registry.add(
            "transport-loop-button",
            ElementKind::Button,
            "transport_bar.slint",
            "循环播放开关：开 / 关 (C)",
            false,
        );
        // ⭐ T-FIX-889：「按选区设循环」键（`transport_bar.slint` 的
        // `btn_set_loop_from_selection`）与循环区间只读读数（同一栏的
        // `transport-loop-range-readout`，timecode 读数同款文本节点）。
        // 两条都必须登记：漏了任一条 ⇒ `elements` 的覆盖判据新红（T-FIX-714
        // 的 automation 泳道 TouchArea 未登记已在基线红，ISS-MWY9NIO4-BA87B6）。
        registry.add(
            "transport-set-loop-from-selection-button",
            ElementKind::Button,
            "transport_bar.slint",
            "按选区设循环",
            false,
        );
        registry.add(
            "transport-loop-range-readout",
            ElementKind::Text,
            "transport_bar.slint",
            "循环区间",
            false,
        );
        registry.add(
            "transport-launch-quantization-button",
            ElementKind::Button,
            "transport_bar.slint",
            "启动量化",
            false,
        );
        for (id, label) in [
            ("transport-launch-quantization-off-row", "不量化"),
            ("transport-launch-quantization-bar-row", "1 小节"),
            ("transport-launch-quantization-two-bars-row", "2 小节"),
            ("transport-launch-quantization-four-bars-row", "4 小节"),
            ("transport-launch-quantization-eight-bars-row", "8 小节"),
            ("transport-launch-quantization-half-beat-row", "1/2 拍"),
            ("transport-launch-quantization-quarter-beat-row", "1/4 拍"),
            ("transport-launch-quantization-eighth-beat-row", "1/8 拍"),
            (
                "transport-launch-quantization-sixteenth-beat-row",
                "1/16 拍",
            ),
        ] {
            registry.add(id, ElementKind::Button, "transport_bar.slint", label, false);
        }
        // ⭐ 节拍器开关（`[ARCH-RT-001]` 的界面侧）：`Cmd/Ctrl+Alt+N` 的可点等价物。
        // T-FIX-867：旧 `transport.slint` 的 `transport-metronome-button` 已落到
        // 新顶栏 `transport_bar.slint` 的 `btn_metronome`；`accessible-label` 随
        // `metronome-on` 两态变化，注册表按 loop 键同款取静态概括（两态并一条）。
        // `T-FIX-555` 未合入前，窄档服从本栏既有 `overflow` 口径；键位入口不受影响。
        registry.add(
            "transport-metronome-button",
            ElementKind::Button,
            "transport_bar.slint",
            "节拍器开关：开 / 关 (Cmd/Ctrl+Alt+N)",
            false,
        );
        registry.add(
            "transport-metronome-volume",
            ElementKind::Slider,
            "transport_bar.slint",
            "节拍器音量滑杆",
            false,
        );
        registry.add(
            "transport-metronome-volume-down",
            ElementKind::Button,
            "transport_bar.slint",
            "节拍器音量减小按钮",
            false,
        );
        registry.add(
            "transport-metronome-volume-readout",
            ElementKind::Text,
            "transport_bar.slint",
            "节拍器音量读数",
            false,
        );
        registry.add(
            "transport-metronome-volume-up",
            ElementKind::Button,
            "transport_bar.slint",
            "节拍器音量增大按钮",
            false,
        );
        registry.add(
            "transport-metronome-volume-overflow",
            ElementKind::Slider,
            "transport_bar.slint",
            "节拍器音量滑杆（窄档弹层）",
            false,
        );
        registry.add(
            "transport-metronome-volume-overflow-down",
            ElementKind::Button,
            "transport_bar.slint",
            "节拍器音量减小按钮（窄档弹层）",
            false,
        );
        registry.add(
            "transport-metronome-volume-overflow-readout",
            ElementKind::Text,
            "transport_bar.slint",
            "节拍器音量读数（窄档弹层）",
            false,
        );
        registry.add(
            "transport-metronome-volume-overflow-up",
            ElementKind::Button,
            "transport_bar.slint",
            "节拍器音量增大按钮（窄档弹层）",
            false,
        );
        registry.add_known_absent(
            "transport-metronome-narrow-button",
            ElementKind::Button,
            "节拍器开关：开 / 关 (Cmd/Ctrl+Alt+N)",
            "窄档节拍器键只在已退役的 transport.slint 里，活顶栏入口是 transport-metronome-button",
        );
        // `ROAD-M4-008` 选项 (a)：产品二进制里的**保存**入口（用户够得到的那个按钮）。
        // 它不改工程内容，只是把"保存"交给宿主（`host::wire_save` → `save_action`）。
        // T-FIX-676：入口已落到活顶栏 `TransportHeaderBar`（`transport_bar.slint`），
        // 由 `add_known_absent` 升级为在场登记（⛔ 不再"顶栏没有保存键"）。
        // T-FIX-1158：主工作区默认面的打开入口（活顶栏，常显；不依赖控制台 Tab）。
        // 旧 `module-open-project-button` 仍留在控制台/混音面，二者共用一个
        // `MainWindow.open-project` 落点；本 ID 是默认面可寻址的那一枚。
        registry.add(
            "transport-open-project-button",
            ElementKind::Button,
            "transport_bar.slint",
            "打开工程（在文件对话框里选择 .yeban 工程文件，并替换当前工程）",
            false,
        );
        registry.add(
            "transport-save-button",
            ElementKind::Button,
            "transport_bar.slint",
            "保存工程 (Cmd/Ctrl+S)",
            false,
        );
        // ⭐ T-FIX-1162：主工作区默认帧的导出三键。与原生菜单共用
        // `command-execute` 分派点；这里的 label 必须与 `transport_bar.slint`
        // 的 `accessible-label` 逐字相同（运行时对账判据会比对）。
        // msgid 复用菜单已有的三条 ⇒ 八语词表无需新增条目。
        // ⭐ T-FIX-2005472 F-01：一键冻结入口（与 transport_bar.slint 的
        // accessible-id / accessible-label 逐字同源；标签须在八语词表登记）。
        registry.add(
            "workspace-freeze-track-button",
            ElementKind::Button,
            "transport_bar.slint",
            "冻结/解冻当前轨",
            false,
        );
        registry.add(
            "workspace-export-wav-button",
            ElementKind::Button,
            "transport_bar.slint",
            "导出音频 (WAV)...",
            false,
        );
        registry.add(
            "workspace-export-midi-button",
            ElementKind::Button,
            "transport_bar.slint",
            "导出 MIDI 文件...",
            false,
        );
        registry.add(
            "workspace-export-stems-button",
            ElementKind::Button,
            "transport_bar.slint",
            "导出分轨 (Stems)...",
            false,
        );
        // ⭐ T-FIX-2005915：分轨同名覆盖确认层三个可寻址落点。
        registry.add(
            "export-stems-overwrite-dialog",
            ElementKind::Region,
            "app.slint",
            "分轨目标文件已存在，确认覆盖层",
            false,
        );
        registry.add(
            "export-stems-overwrite-confirm",
            ElementKind::Button,
            "app.slint",
            "确认覆盖分轨目标文件",
            false,
        );
        registry.add(
            "export-stems-overwrite-cancel",
            ElementKind::Button,
            "app.slint",
            "取消覆盖分轨目标文件",
            false,
        );
        // ⭐ T-FIX-2001986：从 known-absent 升级为在场登记。活顶栏 TEMPO 单击进入
        // 编辑态，`bpm-input` 是真 TextInput（`text <=> bpm-draft`，回车交宿主提交）。
        registry.add(
            "transport-bpm-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "速度 BPM",
            false,
        );
        // T-FIX-2006456：播放标记重命名输入框（走带栏标记组内联编辑态，真 TextInput，
        // `text <=> marker-rename-draft`，回车交宿主提交）。
        registry.add(
            "transport-marker-rename-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "标记新名称",
            false,
        );
        // ⭐ T-FIX-2006184：时间码点击输入。容器按钮承接单击 / 无障碍默认动作，
        // 读数态 Text 朗读权威读数（动态遮罩），编辑态 TextInput 收草稿。
        registry.add(
            "transport-timecode",
            ElementKind::Button,
            "transport_bar.slint",
            "主时间码：点击编辑输入 (小节:拍 或 时:分:秒)",
            true,
        );
        registry.add(
            "transport-timecode-readout",
            ElementKind::Text,
            "transport_bar.slint",
            "主时间码读数",
            true,
        );
        registry.add(
            "transport-timecode-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "主时间码输入",
            false,
        );
        // T-FIX-2005575：活顶栏只读分支读数。数据源是会话/提交图谱分支名
        // （宿主 apply_branch_name 写入）；不是 git 分支，也没有切换入口。
        registry.add(
            "transport-branch-readout",
            ElementKind::Text,
            "transport_bar.slint",
            "当前分支（只读；分支切换未接线）",
            false,
        );
        registry.add(
            "transport-tempo-value",
            ElementKind::Text,
            "transport_bar.slint",
            "走带 TEMPO 读数（两位小数）",
            false,
        );
        // T-FIX-2006460：同一 BPM 控件的整数读数（宿主 `bpm-val`，四舍五入）。
        registry.add(
            "transport-bpm-integer",
            ElementKind::Text,
            "transport_bar.slint",
            "走带 TEMPO 整数读数",
            false,
        );
        // ⭐ T-FIX-433：批 1 的 18 个 transport_bar 键（与 LOOP 同款三件套）。
        // .slint 侧已补 accessible-role + accessible-id + accessible-label +
        // accessible-action-default；这里登记 id 供
        // `slint_accessible_ids_and_registry_cover_each_other` 对账（方向 2）。
        // 标签取静态概括（动态 label 如 touch_tips 的两态并成一条，LOOP 同款）。
        registry.add(
            "transport-inspector-button",
            ElementKind::Button,
            "transport_bar.slint",
            "检查器与音色库 [I]",
            false,
        );
        registry.add(
            "transport-clip-matrix-button",
            ElementKind::Button,
            "transport_bar.slint",
            "Clip 激发矩阵",
            false,
        );
        registry.add(
            "ai-drawer",
            ElementKind::Complementary,
            "app.slint",
            "AI 提案抽屉",
            false,
        );
        registry.add(
            "ai-drawer-close-button",
            ElementKind::Button,
            "app.slint",
            "关闭 AI 提案抽屉",
            false,
        );
        registry.add(
            "preset-confirm-apply",
            ElementKind::Button,
            "left_panel.slint",
            "确认应用预置",
            false,
        );
        registry.add(
            "transport-lower-dock-button",
            ElementKind::Button,
            "transport_bar.slint",
            "统一底栏 (混音控制台/钢琴卷帘) [P / X]",
            false,
        );
        registry.add(
            "transport-control-room-button",
            ElementKind::Button,
            "transport_bar.slint",
            "监听控制室与响度计 [F4]",
            false,
        );
        registry.add(
            "transport-tool-pointer-button",
            ElementKind::Button,
            "transport_bar.slint",
            "指针选区工具: 选择与移动 [1]",
            false,
        );
        registry.add(
            "transport-tool-range-button",
            ElementKind::Button,
            "transport_bar.slint",
            "力度 / 范围工具 [4]",
            false,
        );
        registry.add(
            "transport-tool-split-button",
            ElementKind::Button,
            "transport_bar.slint",
            "剃刀切分工具 [3]",
            false,
        );
        registry.add(
            "transport-tool-draw-button",
            ElementKind::Button,
            "transport_bar.slint",
            "画笔工具: 绘制音符与自动化 [2 / B]",
            false,
        );
        // ⭐ T-FIX-2001986：按钮语义从"点击循环"改为"点击编辑输入"。循环预设不再是
        // 按钮的点击行为（输入 124/128/140 天然可达），标签/tooltip 明确区分编辑。
        registry.add(
            "transport-bpm-button",
            ElementKind::Button,
            "transport_bar.slint",
            "工程主速度: 点击编辑输入 (20-999, 支持小数)",
            false,
        );
        registry.add(
            "transport-scale-button",
            ElementKind::Button,
            "transport_bar.slint",
            "全局工程调式: 点击循环切换",
            false,
        );
        registry.add(
            "transport-buffer-button",
            ElementKind::Button,
            "transport_bar.slint",
            "音频缓冲区延迟: 点击热切换 (64/128/512/2048 smp)",
            false,
        );
        registry.add(
            "transport-persona-default-button",
            ElementKind::Button,
            "transport_bar.slint",
            "默认工作区",
            false,
        );
        registry.add(
            "transport-persona-live-button",
            ElementKind::Button,
            "transport_bar.slint",
            "现场演出模式 (Clip 流)",
            false,
        );
        registry.add(
            "transport-persona-arrange-button",
            ElementKind::Button,
            "transport_bar.slint",
            "线性编曲模式 (时间轴流)",
            false,
        );
        registry.add(
            "transport-persona-mix-button",
            ElementKind::Button,
            "transport_bar.slint",
            "混音母带模式 (混音控制台流)",
            false,
        );
        registry.add(
            "transport-command-palette-button",
            ElementKind::Button,
            "transport_bar.slint",
            "快捷命令面板",
            false,
        );
        registry.add(
            "transport-hotspots-button",
            ElementKind::Button,
            "transport_bar.slint",
            "架构透视与热区诊断 [H]",
            false,
        );
        registry.add(
            "transport-tooltips-toggle-button",
            ElementKind::Button,
            "transport_bar.slint",
            "悬浮提示: 已开启 / 已关闭 (点击切换) [T]",
            false,
        );
        registry.add_known_absent(
            "transport-branch-button",
            ElementKind::Text,
            "当前分支（只读；分支切换未接线）",
            "分支切换未接线：只读展示，不再伪装成 combobox",
        );
        registry.add_known_absent(
            "transport-commit-button",
            ElementKind::Text,
            "提交未接线（本版仅线性撤销）",
            "提交未接线：没有“待提交编辑”载体，只读展示",
        );
        registry.add_known_absent(
            "transport-revert-button",
            ElementKind::Button,
            "线性撤销一步（不是版本回滚）",
            "版本回滚未接线；同 ID 只接 UiAction::Undo",
        );
        registry.add_known_absent(
            "transport-ai-proposal-badge",
            ElementKind::Button,
            "打开 AI 编曲提案审核抽屉",
            "顶栏没有 AI 徽章（AI 侧入口在 app.slint 的 ai-rail-*）",
        );
        registry.add_known_absent(
            "transport-view-session-button",
            ElementKind::Tab,
            "Session 触发矩阵 (F5)",
            "顶栏没有视图切换键",
        );
        registry.add_known_absent(
            "transport-view-arrangement-button",
            ElementKind::Tab,
            "Arrangement 时间轴 (F6)",
            "顶栏没有视图切换键",
        );
        registry.add_known_absent(
            "transport-view-toggle-button",
            ElementKind::Button,
            "切换 Session / Arrangement (Tab, 仅画布聚焦时)",
            "顶栏没有视图切换键",
        );
        // T-FIX-1926：AI 抽屉里唯一能去提案审核的可点控件。它现在是宿主回调
        // `open-musical-pr` 的落点（旧实现直接写 `musical-pr-open`，绕过了现读权威）。
        registry.add(
            "ai-drawer-open-proposals-button",
            ElementKind::Button,
            "app.slint",
            "打开 AI 提案审核抽屉",
            false,
        );
        registry.add_known_absent(
            "transport-ai-drawer-button",
            ElementKind::Button,
            "AI 协作栏抽屉",
            "顶栏没有 AI 抽屉键",
        );
        // ⭐ 窄窗溢出（Wang 2026-11-17 裁决 F2）：`transport_bar.slint` 的 ⋯ 钮与
        // 弹出层三行。只在 `overflow` 档在场；注册表按"无条件声明"登记
        // （与 `session-track-truncation-note` 同一条纪律，缺失不算红）。
        registry.add(
            "transport-overflow-button",
            ElementKind::Button,
            "transport_bar.slint",
            "顶栏溢出菜单 (⋯)",
            false,
        );
        registry.add(
            "transport-overflow-scale-row",
            ElementKind::Button,
            "transport_bar.slint",
            "溢出层调式行 (KEY / SCALE)",
            false,
        );
        registry.add(
            "transport-overflow-buffer-row",
            ElementKind::Button,
            "transport_bar.slint",
            "溢出层缓冲行 (BUFFER)",
            false,
        );
        registry.add(
            "transport-overflow-dsp-row",
            ElementKind::Text,
            "transport_bar.slint",
            "溢出层 DSP 读数行",
            false,
        );

        // ------------------------------------------------------------ splitter
        registry.add(
            "splitter-workspace-console",
            ElementKind::Slider,
            "app.slint",
            "主工作区与底部控制台的分割线 (200–480px)",
            false,
        );

        // ------------------------------------------------------------ 状态栏
        registry.add(
            "status-bar",
            ElementKind::ContentInfo,
            "status_bar.slint",
            "状态栏",
            false,
        );
        registry.add(
            "status-bar-selection",
            ElementKind::Text,
            "status_bar.slint",
            "选区信息",
            true,
        );
        registry.add(
            "status-bar-chord",
            ElementKind::Text,
            "status_bar.slint",
            // ⭐ [PATCH UI-A11Y-003]：与 `ui/status_bar.slint` 的 `accessible-label`
            // **逐字相同**。原名"实时和弦识别"是假承诺：这一格没有宿主写者、永远停在
            // `(none)`（R9 登记；`yeban-theory` 边自鼓机线起存在，但只供鼓机生成，
            // 不接和弦识别）。改成如实描述。
            "和弦识别（当前版本无读数）",
            true,
        );
        registry.add(
            "status-bar-shortcut-tip",
            ElementKind::Text,
            "status_bar.slint",
            "快捷键提示",
            false,
        );
        // `ROAD-M4-008` 选项 (a)：最近一次保存的结果（宿主注入的**原话**，成功与失败都在）。
        // 与上一格共用同一块 480px（`.slint` 的 `visible` 二选一），是两个语义节点。
        registry.add(
            "status-bar-save-status",
            ElementKind::Text,
            "status_bar.slint",
            "最近一次保存工程的结果",
            true,
        );
        registry.add(
            "status-bar-device",
            ElementKind::Text,
            "status_bar.slint",
            // 台账 R9：标签必须与 `ui/status_bar.slint` 的 `accessible-label` **逐字相同**
            // （判据 `test_port_adapter` 断言运行时 label == 注册表 label）。
            // 原文写"硬件声卡采样率"，而这一格显示的是**工程音频配置**
            // （引擎据此向声卡协商），不是声卡协商回来的读数。
            "音频配置与性能目标",
            true,
        );

        // T-FIX-2005132：MCP 控制面状态面板（默认隐藏，开着时才有运行时节点）。
        // 四格读数的 `accessible-value` 与可见文本同源（同一个属性表达式）；
        // 注册表标签与 `.slint` 的 `accessible-label` 逐字一致。
        registry.add(
            "silence-checklist-dialog",
            ElementKind::Region,
            "dialogs/silence_checklist.slint",
            "静音排查清单",
            false,
        );
        registry.add(
            "silence-checklist-panel",
            ElementKind::Region,
            "dialogs/silence_checklist.slint",
            "静音排查清单面板",
            false,
        );
        registry.add(
            "silence-checklist-refresh-button",
            ElementKind::Button,
            "dialogs/silence_checklist.slint",
            "重新检测静音排查清单",
            false,
        );
        for row_index in 0..16 {
            registry.add(
                &format!("silence-check-row-{row_index}"),
                ElementKind::ListItem,
                "dialogs/silence_checklist.slint",
                &format!("静音排查清单第 {row_index} 行"),
                false,
            );
        }
        registry.add(
            "silence-checklist-close-button",
            ElementKind::Button,
            "dialogs/silence_checklist.slint",
            "关闭静音排查清单",
            false,
        );
        registry.add(
            "mcp-status-panel",
            ElementKind::Region,
            "dialogs/mcp_status_panel.slint",
            "MCP 控制面状态面板",
            false,
        );
        registry.add(
            "mcp-status-close-button",
            ElementKind::Button,
            "dialogs/mcp_status_panel.slint",
            "关闭 MCP 状态面板",
            false,
        );
        registry.add(
            "mcp-status-connection-value",
            ElementKind::Text,
            "dialogs/mcp_status_panel.slint",
            "MCP 连接状态",
            false,
        );
        registry.add(
            "mcp-status-mode-value",
            ElementKind::Text,
            "dialogs/mcp_status_panel.slint",
            "MCP 当前模式",
            false,
        );
        registry.add(
            "mcp-status-listen-value",
            ElementKind::Text,
            "dialogs/mcp_status_panel.slint",
            "MCP 监听状态",
            false,
        );
        registry.add(
            "mcp-status-activity-value",
            ElementKind::Text,
            "dialogs/mcp_status_panel.slint",
            "MCP 在途请求数",
            false,
        );

        // ⭐ ------------------------------------------------- 引擎错误横幅
        // 任务单 `#86` 甲：状态栏**上方**的一条覆盖层（`ui/engine_error_banner.slint`）。
        //
        // ⚠ 它**不进** `DEFAULT_VIEW_MUST_HAVE`：没有错误时 `.slint` 侧
        // `visible = text != ""` 为假 ⇒ 上游遍历**过滤掉**它 ⇒ 无头控件树里
        // 它根本不出现。它进的是 `test_port_adapter` 的 `DEFAULT_VIEW_MUST_NOT_HAVE`
        // （那条判据正是"默认帧里它不显示"的机械形态）。
        //
        // `dynamic_region = false`：它只在**错误变了**的那一跳重画（不是每帧跳变），
        // 因此金标比对**不**需要遮罩它 —— 与 VU 表 / 走带光标 / 时间码不同。
        registry.add(
            "engine-error-banner",
            ElementKind::Banner,
            // ⚠ 组件住在 `app.slint` 的**内联** `EngineErrorBanner` 里，⛔ 不是自己的
            // 一个 `.slint` 文件：`ADR-0001` **D2** 冻结了 `ui/` 的清单，且由判据
            // `elements::tests::slint_manifest_matches_adr_0001_d2` 机械看守。
            "app.slint",
            // ⚠ 必须与 `.slint` 的 `accessible-label` **逐字相同**
            // （`test_port_adapter` 断言运行时 label == 注册表 label）。
            "引擎错误横幅",
            false,
        );

        // ⭐ ------------------------------------------------- 提示横幅（toast）
        // UI 缺口补丁 v3：toast 由 `ToastBanner` 组件实例改为 `app.slint` 内的
        // 内联覆盖层（`if toast-message != ""`），并首次带上 `accessible-id`。
        // 与引擎错误横幅同族：默认帧无 toast ⇒ 它不进运行时树；
        // `dynamic_region = false`（只在文案变了的那一跳重画，不是每帧跳变）。
        //
        // ⚠ 注册表 label 是静态概括：`.slint` 侧的 `accessible-label` 是
        // `"提示：" + root.toast-message`（随文案变的动态值），无法逐字相同；
        // 读屏播报走运行时 label，注册表这一格只作语义登记。
        registry.add(
            "toast-banner",
            ElementKind::Banner,
            "app.slint",
            "提示横幅",
            false,
        );
        // ⭐ T-FIX-235：toast 收起键（`app.slint` 的 toast 横幅右上角 "×"）。
        // T-FIX-173 同型：有真实点击却没有无障碍节点，屏读器 / 键盘收不起提示。
        // label 是静态 @tr("关闭提示")，与注册表逐字相同（toast-banner 的动态
        // label 同款处置不适用 —— 这里没有动态值）。
        registry.add(
            "toast-dismiss-button",
            ElementKind::Button,
            "app.slint",
            "关闭提示",
            false,
        );
        // ⭐ T-FIX-970：越界粘贴失败横幅上的「定位到片段起点」入口（T-FIX-235
        // 同型）。`.slint` 的 accessible-label 是随宿主文案变的动态值，这一格
        // 只作静态语义登记；缺它会让方向 2 对账变红、读屏/自动化看不到入口。
        registry.add(
            "toast-locate-playhead-button",
            ElementKind::Button,
            "app.slint",
            "定位到片段起点",
            false,
        );

        // ------------------------------------------------------------ AI 协作栏
        registry.add(
            "ai-rail",
            ElementKind::Complementary,
            "app.slint",
            "AI 协作栏: 意图生成与声学诊断",
            false,
        );
        registry.add(
            "ai-rail-intent-button",
            ElementKind::Button,
            "app.slint",
            "用自然语言描述编曲意图",
            false,
        );
        registry.add(
            "ai-rail-diagnose-button",
            ElementKind::Button,
            "app.slint",
            "声学诊断",
            false,
        );
        registry.add(
            "diagnostics-export-action",
            ElementKind::Button,
            "app.slint",
            "导出工程诊断报告包",
            false,
        );
        registry.add(
            "ai-rail-musical-pr-button",
            ElementKind::Button,
            "app.slint",
            "打开 AI 编曲提案审核抽屉",
            false,
        );

        // ------------------------------------------------- **模块入口**（五个）—— T-FIX-402 已删
        //
        // `module-export-wav-button` / `module-import-midi-button` /
        // `module-load-sfz-button` / `module-record-wav-button` /
        // `module-midi-in-button` + `module-actions-title` /
        // `module-midi-in-status` / `module-last-status` /
        // `module-clipping-warning` / `module-import-losses` 这 10 条曾登记在
        // `ui/module_actions.slint` 上；该文件从未被任何活 `.slint` import
        // （`docs/DEAD-SLINT-FILES.md` §1，无活树对应文件），注册表里留着就是
        // 幽灵条目（覆盖判据方向 1 靠死文件的 accessible-id 模板才勉强对上）。
        // 活的模块入口另有其处：`module-export-midi-button` /
        // `module-open-project-button` / `module-new-project-button` 住在
        // `ui/console/mixer_console.slint`（见下），不在此删。

        // ⭐ **导出 MIDI**（任务单 `#90` 甲）—— 第六条模块入口。
        //
        // 它与上面五条**同一族**（ID 族 `module-{动作}-button`、同一行回执的
        // `action=export-midi`、同一个宿主写者 `host::wire_module_actions`），但**物理位置
        // 不同**：它住在 `ui/console/mixer_console.slint` 里（控制台 **Tab 1 = 调音台**），
        // 因为默认帧里多一个按钮会让 5 张 Linux 基准确定性过期（`ai-rail` 本身自
        // `5ff10bd2a` 起藏在 `if false` 里、不占默认帧像素，见 T-FIX-2013626），
        // 而本机是 macOS、`tests/golden/<platform>` 只有 `linux`
        // （⛔ 本机无法按 `[UI-MCP-003]` 重录）。`MixerConsole` 只在 `active-tab == 1` 时
        // 可见 ⇒ 默认帧逐位不变（同一纪律的既有先例：`#86` 乙的「浏览…」按钮）。
        //
        // ⛔ 它不是"第二个导出器"：落点是**已经存在**的
        // `crate::export_midi::export_project_to_file`（与 CLI 的 `--export-midi` 同一个函数）。
        registry.add(
            "module-export-midi-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            // 与 `.slint` 的 `accessible-label` **逐字相同**（运行时树对账会断言相等）。
            "导出 MIDI（把当前工程写成 SMF 1 文件）",
            false,
        );

        // ⭐ **打开工程**（任务单 `#93`）—— **运行期换工程**的可见入口。
        //
        // 与 `module-export-midi-button` **逐条同款**：同一族 ID（`module-{动作}-button`）、
        // 同一个面板行、同一条 `module-status` 回执通道、**同一个物理位置纪律**
        // （控制台 **Tab 1 = 调音台**；`MixerConsole` 只在 `active-tab == 1` 时可见
        // ⇒ **默认帧（Tab 0 卷帘）里没有它** ⇒ 5 张 Linux 基准逐位不变，而本机是 macOS
        // ⇒ 无法按 `[UI-MCP-003]` 重录）。
        //
        // 它补的是 `#86` 乙 如实登记过的那一格：原生对话框那时只接到**已有的**运行期入口
        // （`LiveUi::open_project` / 控制面 `ui/open_project`）上，产品 `run_gui` 里
        // **没有**可点的入口（`--open` 只在启动时读一次）。本条的唯一落点是
        // `host::wire_open_project`：读盘复用 `crate::open::open_project_file`、
        // 换会话复用 `UndoPort::open_project_session`（「打开一个工程 = **新会话**」），
        // ⛔ 没有第二份读盘 / 换工程实现。
        registry.add(
            "module-open-project-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            // 与 `.slint` 的 `accessible-label` **逐字相同**（运行时树对账会断言相等）。
            "打开工程（在文件对话框里选择 .yeban 工程文件，并替换当前工程）",
            false,
        );

        // ⭐ **取消打开工程**（T-FIX-428）—— 后台加载行的取消按钮。
        //
        // 与上面那条**逐条同款**：同一个「工程」面板（底边 `y: 84px` 那一行）、
        // 同一个物理位置纪律（控制台 **Tab 1 = 调音台** ⇒ 默认帧里没有它 ⇒
        // 5 张 Linux 基准逐位不变）。它只置取消标志（`host::wire_open_project`
        // 的 `on_cancel_open_project`），工作线程在阶段之间检查它；取消不是
        // 失败（当前工程一位不动），排空写 `outcome=cancelled` 回执。
        // ⚠ T-FIX-566：按钮的**活实例**已搬进 `lower_dock.slint` 的加载行
        // （下坞标签栏正下方，不分 Tab 常驻；`app.slint` 的活帧里实例化），
        // `mixer_console.slint` 里那一份仍在，但整棵控制台树只在 `app.slint`
        // 的 `if false` 分支里实例化 ⇒ 活树里只有一个实例。注册指针随活实例
        // 重指向 `lower_dock.slint`（T-FIX-402 同款口径）；死树那份声明不动，
        // 静态对账（id 模板双向覆盖）两边都认。
        registry.add(
            "cancel-open-project-button",
            ElementKind::Button,
            "lower_dock.slint",
            // 与 `.slint` 的 `accessible-label` **逐字相同**（运行时树对账会断言相等）。
            "取消打开工程（当前工程一位不动）",
            false,
        );

        // ⭐ **打开工程的加载行**（T-FIX-566）—— 后台加载时下坞标签栏正下方
        // 那一行（不分 Tab 常驻）。平时 `if` 不进树 ⇒ 默认帧逐像素不变；
        // 加载时行高 28px，进度文案走 `accessible-value`（= `open-project-status`
        // 同一个属性，⛔ 不是第二份真相源），取消按钮是上面那条。
        registry.add(
            "open-project-loading-row",
            ElementKind::Region,
            "lower_dock.slint",
            // 与 `.slint` 的 `accessible-label` **逐字相同**（运行时树对账会断言相等）。
            "正在打开工程",
            false,
        );

        // ⭐ **新建工程**（任务单 `#129`）—— **从零开始**的可见入口。
        //
        // 与上面那条**逐条同款**：同一族 ID（`module-{动作}-button`）、同一个「工程」面板
        // （就在「打开工程」正下方 `y: 56px`）、同一条 `module-status` 回执通道、同一个
        // 物理位置纪律（控制台 **Tab 1 = 调音台** ⇒ 默认帧里没有它 ⇒ 5 张 Linux 基准
        // 逐位不变）。它补的是人类实测被卡的那一格：GUI 只能"打开"已经存在的 `.yeban`，
        // 不能"新建"。唯一落点是 `host::wire_new_project`：落盘复用
        // `save::save_archive_file`（与 CLI `--save-as` 同一条）、换工程复用
        // `OpenProjectRuntime::open_runtime`（与「打开工程」同一条），⛔ 没有第二份实现。
        registry.add(
            "module-new-project-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            // 与 `.slint` 的 `accessible-label` **逐字相同**（运行时树对账会断言相等）。
            "新建工程（在文件对话框里选择保存位置，新建 0 条轨道、1 条主总线的空白工程并替换当前工程）",
            false,
        );

        // ------------------------------------------------------------ Session View
        registry.add(
            "workspace-session-canvas",
            ElementKind::Main,
            "workspace/session_view.slint",
            "Session 触发矩阵",
            false,
        );
        for (track_index, track) in view.tracks.iter().enumerate() {
            registry.add(
                &format!("session-track-{track_index}-header"),
                ElementKind::ListItem,
                "workspace/session_view.slint",
                &format!("Session 轨道 {}", track.name),
                false,
            );
            for (scene_index, scene) in view.scenes.iter().enumerate() {
                let label = view.session_slot_at(track_index, scene_index).map_or_else(
                    || "空插槽".to_owned(),
                    |slot| {
                        if slot.occupied {
                            slot.label.clone()
                        } else {
                            "空插槽".to_owned()
                        }
                    },
                );
                registry.add(
                    &format!("slot-{track_index}-{scene_index}-cell"),
                    ElementKind::Button,
                    "workspace/session_view.slint",
                    &format!("{} · {} · {label}", track.name, scene.name),
                    false,
                );
            }
        }
        registry.add(
            "scene-launch-column-header",
            ElementKind::Text,
            "workspace/session_view.slint",
            "场景一键激发列",
            false,
        );
        for (scene_index, scene) in view.scenes.iter().enumerate() {
            registry.add(
                &format!("scene-launch-{scene_index}-button"),
                ElementKind::Button,
                "workspace/session_view.slint",
                &format!("激发场景 {}", scene.name),
                false,
            );
            // 场景色标（`SceneV3::color` 的投影形态）：标签携带规范化 `#RRGGBB`，
            // 与轨道色标同一条纪律 —— 控件树里读到的就是投影字段。
            registry.add(
                &format!("scene-{scene_index}-color-swatch"),
                ElementKind::Image,
                "workspace/session_view.slint",
                &format!("场景色标 {}", scene.color_hex),
                false,
            );
            // Clip 矩阵场景按钮（`clip_matrix.slint`，下标从 1 起）：与
            // session 视图的场景激发同一落点 `trigger-scene`。
            registry.add(
                &format!("clip-matrix-scene-{}", scene_index + 1),
                ElementKind::Button,
                "clip_matrix.slint",
                &format!("激发场景 {}", scene.name),
                false,
            );
        }
        registry.add(
            "clip-matrix-scene-count",
            ElementKind::Text,
            "clip_matrix.slint",
            "当前工程场景数",
            false,
        );
        registry.add(
            "clip-matrix-scene-status",
            ElementKind::Text,
            "clip_matrix.slint",
            "场景启动状态",
            false,
        );
        registry.add(
            "session-back-to-arrangement-button",
            ElementKind::Button,
            "workspace/session_view.slint",
            "返回编曲 (Back to Arrangement)",
            false,
        );
        // ⭐ 任务单 `#283`：场景启动的**如实回执**（没有引擎 / 事件环满时非空）。
        // 它不是交互控件（`accessible-role: text`），但必须有登记 —— `ui/` 里每个
        // `accessible-id` 都要被注册表覆盖（判据 `slint_accessible_ids_and_registry_cover_each_other`）。
        registry.add(
            "session-scene-launch-status",
            ElementKind::Text,
            "workspace/session_view.slint",
            "场景启动状态",
            false,
        );
        registry.add(
            "session-clip-launch-status",
            ElementKind::Text,
            "workspace/session_view.slint",
            "逐格激发状态",
            false,
        );
        // ⭐ 任务单 `#190`：画布装不下的轨道列**如实报数**（场景列原先按 `tracks.length`
        // 定位 ⇒ 1440 档第 7 轨起 / 1024 展开态第 4 轨起被推出画布）。只在
        // `轨道数 > 容量` 时在场；注册表按"无条件声明"登记（缺失不算红）。
        registry.add(
            "session-track-truncation-note",
            ElementKind::Text,
            "workspace/session_view.slint",
            "Session 轨道列截断报数（还有几轨未显示）",
            false,
        );

        // ⭐ T-FIX-1922：左栏 Channel Strip / INSERTS 的可见滚动容器（1080 展开底栏时
        // 内容高于视口，必须能滚到 INSERTS 与下方推子）。
        registry.add(
            "inspector-scroll",
            ElementKind::List,
            "left_panel.slint",
            "左栏检查器滚动区",
            false,
        );
        registry.add(
            "inspector-scroll-bar",
            ElementKind::Slider,
            "left_panel.slint",
            "左栏检查器滚动条轨道",
            false,
        );
        registry.add(
            "inspector-scroll-thumb",
            ElementKind::Slider,
            "left_panel.slint",
            "左栏检查器滚动条滑块",
            false,
        );
        registry.add(
            "inspector-scroll-groove",
            ElementKind::Slider,
            "left_panel.slint",
            "左栏检查器滚动条拖动面",
            false,
        );
        registry.add(
            "inspector-inserts",
            ElementKind::List,
            "left_panel.slint",
            "当前通道 INSERTS 插槽区",
            false,
        );

        for (id, kind, label) in [
            ("region-loop-card", ElementKind::Region, "片段循环区间"),
            (
                "region-loop-status",
                ElementKind::Text,
                "当前循环状态与区间",
            ),
            (
                "region-loop-toggle",
                ElementKind::Button,
                "开启或关闭片段循环",
            ),
            ("region-loop-half", ElementKind::Button, "设为片段前一半"),
            (
                "region-audio-transform-card",
                ElementKind::Region,
                "弹性拉伸与音高移动",
            ),
        ] {
            registry.add(id, kind, "left_panel.slint", label, false);
        }

        // ------------------------------------------------------------ Arrangement View
        registry.add(
            "workspace-arrangement-canvas",
            ElementKind::Main,
            "arrangement.slint",
            "Arrangement 线性编曲时间轴",
            false,
        );
        // 出货面（`ui/arrangement.slint`）的轨道滚动面：`accessible-role: list`
        // ⇒ `ElementKind::List`。此条自 baf80ebe2 引入该 id 起漏登记，
        // `slint_accessible_ids_and_registry_cover_each_other` 在基线即红；
        // line/blank-drag-selection 触及同一登记表时一并补上（2026-11-18）。
        // ⭐ T-FIX-1001：VST3 精选目录（标题 / 搜索 / 状态）—— 入口只在 GUI。
        registry.add(
            "vst3-catalog-title",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "VST3 精选目录标题",
            false,
        );
        registry.add(
            "vst3-catalog-search",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "VST3 精选搜索框",
            false,
        );
        registry.add(
            "vst3-catalog-status",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "VST3 精选下载状态（含失败回执）",
            false,
        );
        registry.add(
            "arr-lanes-flickable",
            ElementKind::List,
            "arrangement.slint",
            "编曲轨道列表滚动区",
            false,
        );
        // ⭐ T-FIX-860：编排行区横向 / 纵向滚动条（真实可拖）。
        // 四个 id 都写在 ui/arrangement.slint 上，注册表与控件树逐字对账。
        registry.add(
            "arr-hscroll-bar",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区横向滚动条轨道",
            false,
        );
        registry.add(
            "arr-hscroll-thumb",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区横向滚动条滑块",
            false,
        );
        registry.add(
            "arr-hscroll-groove",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区横向滚动条拖动面",
            false,
        );
        // ⭐ T-FIX-1922：纵向滚动条轨道本身也登记（可见槽从 4px 加宽到 6px），
        // 判据可在 1080 展开底栏时直接量它的宽度。
        registry.add(
            "arr-vscroll-bar",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区纵向滚动条轨道",
            false,
        );
        registry.add(
            "arr-scroll-thumb",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区纵向滚动条滑块",
            false,
        );
        registry.add(
            "arr-scroll-groove",
            ElementKind::Slider,
            "arrangement.slint",
            "编曲区纵向滚动条拖动面",
            false,
        );
        for (section_index, section) in view.sections.iter().enumerate() {
            registry.add(
                &format!("section-{section_index}-card"),
                ElementKind::ListItem,
                "arrangement.slint",
                &format!("章节 {}", section.name),
                false,
            );
            // 段落色标（`SectionV3::color` 的投影形态）：标签携带规范化 `#RRGGBB`，
            // 与轨道 / 场景色标同一条纪律 —— 控件树里读到的就是投影字段。
            registry.add(
                &format!("section-{section_index}-color-swatch"),
                ElementKind::Image,
                "arrangement.slint",
                &format!("段落色标 {}", section.color_hex),
                false,
            );
        }
        // ⭐ `U-07 R2`：标尺是一个**可调定位器**（增减 / SetValue 都能定位），角色与
        // `.slint` 的 `accessible-role: slider` 保持一致 —— 注册表与运行时逐字对账
        // （`test_port_adapter::adapter_mirrors_the_registry_one_to_one`）。
        registry.add(
            "arrangement-ruler",
            ElementKind::Slider,
            "arrangement.slint",
            "小节与拍标尺",
            false,
        );
        // T-FIX-1487（T-FIX-2004908 在当前 main 重做）：空工程编曲区三个「新增轨道」
        // 入口此前没有 accessible-id ⇒ 运行时控件树里不可寻址（真人点击与指针注入都
        // 无法按身份命中）。这里把三条身份登记进语义注册表，与 `.slint` 逐字对账。
        registry.add(
            "arrangement-add-track-top-button",
            ElementKind::Button,
            "arrangement.slint",
            "添加新轨道（顶部）",
            false,
        );
        registry.add(
            "arrangement-add-track-bottom-button",
            ElementKind::Button,
            "arrangement.slint",
            "添加新轨道（底部）",
            false,
        );
        registry.add(
            "arrangement-empty-drop-zone",
            ElementKind::Button,
            "arrangement.slint",
            "双击以新增轨道",
            false,
        );
        for (track_index, track) in view.tracks.iter().enumerate() {
            registry.add(
                &format!("track-{track_index}-header"),
                ElementKind::ListItem,
                "arrangement.slint",
                &format!("轨道包头 {}", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-mute-button"),
                ElementKind::Button,
                "arrangement.slint",
                &format!("轨道 {} 静音", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-solo-button"),
                ElementKind::Button,
                "arrangement.slint",
                &format!("轨道 {} 独奏", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-solo-safe-button"),
                ElementKind::Button,
                "arrangement.slint",
                &format!("轨道 {} 独奏安全", track.name),
                false,
            );
            // T-FIX-2014338：包头有左右两个布局分支（`Theme.track-headers-on-right`），
            // 同一时刻只渲染一个。两分支曾共用 `track-{i}-solo-safe-button` ⇒ UIA 按 id
            // 取到非当前分支的节点（矩形错位、Toggle 落空）。右分支改挂分支限定 id，
            // 这里同步登记，`slint_accessible_ids_and_registry_cover_each_other` 两向都要对上。
            registry.add(
                &format!("track-{track_index}-solo-safe-button-r"),
                ElementKind::Button,
                "arrangement.slint",
                &format!("轨道 {} 独奏安全（右侧包头）", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-arm-button"),
                ElementKind::Button,
                "arrangement.slint",
                &format!("轨道 {} 录音准备", track.name),
                false,
            );
            // T-FIX-2006437：有子轨的文件夹行才有折叠/展开按钮。
            if track.has_children {
                registry.add(
                    &format!("track-{track_index}-folder-toggle"),
                    ElementKind::Button,
                    "arrangement.slint",
                    &format!("轨道 {} 折叠或展开文件夹", track.name),
                    false,
                );
            }
            // 轨道色标：标签携带**规范化**的 `#RRGGBB`（非法 / 缺失已在投影层回退）。
            // 它让"投影 ↔ 控件树"的色标一致性在纯 Rust 侧与 Tier-1 运行时树两侧都能断言
            // （`[UI-A11Y-004]` 的色标纪律；见 docs/ledger/app-completion-notes.md §2）。
            registry.add(
                &format!("track-{track_index}-color-swatch"),
                ElementKind::Image,
                "arrangement.slint",
                &format!("轨道色标 {}", track.color_hex),
                false,
            );
        }
        for (clip_index, clip) in view.clips.iter().enumerate() {
            registry.add(
                &format!("clip-{}-header", clip.placement_id),
                ElementKind::ListItem,
                "arrangement.slint",
                &format!("片段包头 {clip_index}"),
                false,
            );
            // 拖动面（`clip-{ulid}-body`）：与包头**同一取值域**的身份再登记一次。
            // 它是指针手势的输入面（`[UI-TEST-002]` 注入拖动用它寻址），角色 = `region`
            // （`.slint` 里 `accessible-role: region`，零视觉元素）。
            // 标签与 `.slint` 的 `"剪辑拖动面 " + clip-labels[i]` 同构：用剪辑标签而不是
            // 下标 —— 包头用下标是既有口径（本轮不改），拖动面按"身份 + 标签"写。
            registry.add(
                &format!("clip-{}-body", clip.placement_id),
                ElementKind::Region,
                "arrangement.slint",
                &format!("片段拖动面 {}", clip.label),
                false,
            );
            // 左右缘裁剪把手：拖动面的同级覆盖层（`arrangement.slint` 画在拖动面之上）。
            registry.add(
                &format!("clip-{}-trim-left", clip.placement_id),
                ElementKind::Button,
                "arrangement.slint",
                &format!("片段左缘裁剪 {}", clip.label),
                false,
            );
            registry.add(
                &format!("clip-{}-trim-right", clip.placement_id),
                ElementKind::Button,
                "arrangement.slint",
                &format!("片段右缘裁剪 {}", clip.label),
                false,
            );
            // ⭐ ISS-MX334N2G-6D50B5：音频片段的最小 fade 手柄（按片段逐个登记，
            // 静态同名 id 会在多片段活窗口里重复）。
            registry.add(
                &format!("clip-{}-fade-in-handle", clip.placement_id),
                ElementKind::Button,
                "arrangement.slint",
                &format!("片段淡入手柄 {clip_index}"),
                false,
            );
            registry.add(
                &format!("clip-{}-fade-out-handle", clip.placement_id),
                ElementKind::Button,
                "arrangement.slint",
                &format!("片段淡出手柄 {clip_index}"),
                false,
            );
        }
        registry.add(
            "arrangement-playhead",
            ElementKind::Slider,
            "arrangement.slint",
            "走带光标",
            true,
        );
        // ⭐ 2026-11-07（夜半 UI 轨道交互修复线）：缩放工具栏 / 横向滚动条 /
        // 空车道拖动面 / 移轨插入线。角色与 `.slint` 的 `accessible-role` 保持一致。
        // 插入线只在重排拖动时实例化（条件元素），注册表仍**无条件**登记 ——
        // 对账是静态文本比对（`slint_accessible_ids_and_registry_cover_each_other`），
        // 条件元素的 id 不登记会被判成"`.slint` 里有、注册表里无"。
        registry.add(
            "arrangement-zoom-h-out-button",
            ElementKind::Button,
            "arrangement.slint",
            "横向缩小（- / Cmd/Ctrl+- 或 Shift+Alt+滚轮）",
            false,
        );
        registry.add(
            "arrangement-zoom-h-slider",
            ElementKind::Slider,
            "arrangement.slint",
            "横向缩放",
            false,
        );
        registry.add(
            "arrangement-zoom-h-in-button",
            ElementKind::Button,
            "arrangement.slint",
            "横向放大（= / Cmd/Ctrl+= 或 Shift+Alt+滚轮）",
            false,
        );
        registry.add(
            "arrangement-zoom-v-out-button",
            ElementKind::Button,
            "arrangement.slint",
            "纵向缩小（Alt+滚轮）",
            false,
        );
        registry.add(
            "arrangement-zoom-v-slider",
            ElementKind::Slider,
            "arrangement.slint",
            "纵向缩放",
            false,
        );
        registry.add(
            "arrangement-zoom-v-in-button",
            ElementKind::Button,
            "arrangement.slint",
            "纵向放大（Alt+滚轮）",
            false,
        );
        // T-FIX-977：胶囊里的全曲总览 / Fit；与 View 菜单和 Shift+Z 同一动作。
        registry.add(
            "arrangement-zoom-fit-button",
            ElementKind::Button,
            "arrangement.slint",
            "全曲总览 Fit Arrangement (Shift+Z)",
            false,
        );
        // `arrangement-hscroll` 已删：横向滚动条由 T-FIX-860 的
        // `arr-hscroll-bar` / `-thumb` / `-groove` 三件登记，此条在
        // `ui/arrangement.slint` 里没有对应的 accessible-id（双向对账判据红）。
        registry.add(
            "arrangement-lane-marquee-area",
            ElementKind::Region,
            "arrangement.slint",
            "编曲空车道框选面",
            false,
        );
        registry.add(
            "track-reorder-insertion-line",
            ElementKind::Image,
            "arrangement.slint",
            "轨道插入位置",
            true,
        );
        // ⭐ T-FIX-209：剪辑跨轨拖动的落点线（与重排插入线同款：只在拖动中指针命中
        // 另一行时实例化，条件元素，注册表仍无条件登记）。
        registry.add(
            "clip-drag-target-line",
            ElementKind::Image,
            "arrangement.slint",
            "片段目标轨道",
            true,
        );

        // ---- 自动化泳道（`line/app-automation-ui`） ----
        //
        // 每条泳道一个元素：ID 与 `ui/arrangement.slint` 里拼出来的
        // `"track-" + i + "-automation-" + 目标键 + "-lane"` 逐字相同（由
        // `slint_accessible_ids_and_registry_cover_each_other` 双侧对账），标签携带
        // **单位与当前值** —— 于是"AI/判据能读到自动化"不是靠截图猜的。
        //
        // 角色是 `image`（它是曲线的图形载体，与 EQ 频响曲线 / 色标同款）。
        // **不是**动态遮罩区：曲线随工程变化，但不随每帧的走带 / 电平跳变。
        for lane in &view.automation_lanes {
            registry.add(
                &lane.element_id,
                ElementKind::Image,
                "arrangement.slint",
                &lane.label,
                false,
            );
            // T-FIX-2003633：每条泳道标签层的写模式按钮。
            // ID 与 `.slint` 的 `"track-" + i + "-automation-" + key + "-write-mode"`
            // 逐字同形；标签只陈述当前状态，不把旧工程的 Write/Latch 说成可选
            // （同一份 `write_label` 已把它们归一到 Touch）。
            registry.add(
                &crate::automation::write_mode_element_id(lane.track_index, &lane.target_key),
                ElementKind::Button,
                "arrangement.slint",
                &format!(
                    "{} · {} 写入模式 {}",
                    lane.track_name, lane.target_label, lane.write_label
                ),
                false,
            );
            // T-FIX-2014247：每条泳道标签层的折叠开关。
            // ID 与 `.slint` 的 `"track-" + i + "-automation-" + key + "-fold-toggle"`
            // 逐字同形；标签只陈述控件用途，不含折叠态（态在界面侧实时读）。
            registry.add(
                &crate::automation::fold_toggle_element_id(lane.track_index, &lane.target_key),
                ElementKind::Button,
                "arrangement.slint",
                &format!("{} · {} 折叠泳道", lane.track_name, lane.target_label),
                false,
            );
        }

        // ---- Hub #711：Songmap Phase 2 A/B 快照（会话态，隐藏于折叠态）----
        // ⭐ T-FIX-130：总览面板重新接回活树后，A/B 三键与整块面板的 20 个
        // accessible-id 都住在 `ui/workspace/song_overview_panel.slint`；
        // app.slint 里那条 30px 的替身 A/B 条已删，避免 DuplicateId。
        registry.add(
            "song-overview-capture-a-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "存 A",
            false,
        );
        registry.add(
            "song-overview-capture-b-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "存 B",
            false,
        );
        registry.add(
            "song-overview-compare-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "对比 A→B",
            false,
        );
        registry.add(
            "song-overview-ab-status",
            ElementKind::Text,
            "workspace/song_overview_panel.slint",
            "Songmap A/B 对比摘要",
            false,
        );
        registry.add(
            "song-overview-refresh-trigger",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "刷新总览分析",
            false,
        );

        // ------------------------------------------------- 整曲多层总览图（Song Overview Phase 1）
        //
        // 面板本体 `ui/workspace/song_overview_panel.slint`（底部、状态栏之上、可折叠
        // 104 px）。标签必须与 `.slint` 的 `accessible-label` **逐字相同**
        // （运行时树对账断言 label 相等）。
        // `song-overview-playhead` / `song-overview-hover-readout` 是动态区：
        // 走带光标与悬停读数每帧变 ⇒ 截图遮罩按包围盒置黑。
        registry.add(
            "song-overview-panel",
            ElementKind::Region,
            "workspace/song_overview_panel.slint",
            "整曲多层总览图",
            false,
        );
        registry.add(
            "song-overview-canvas",
            ElementKind::Image,
            "workspace/song_overview_panel.slint",
            "整曲总览图：频率热力图、能量面积与情绪曲线",
            false,
        );
        registry.add(
            "song-overview-playhead",
            ElementKind::Slider,
            "workspace/song_overview_panel.slint",
            "总览图走带光标",
            true,
        );
        registry.add(
            "song-overview-viewport",
            ElementKind::Slider,
            "workspace/song_overview_panel.slint",
            "当前编排视口",
            false,
        );
        registry.add(
            "song-overview-viewport-resize",
            ElementKind::Slider,
            "workspace/song_overview_panel.slint",
            "拖动缩放编排视口",
            false,
        );
        registry.add(
            "song-overview-hover-readout",
            ElementKind::Text,
            "workspace/song_overview_panel.slint",
            "悬停小节读数",
            true,
        );
        registry.add(
            "song-overview-density-strip",
            ElementKind::Image,
            "workspace/song_overview_panel.slint",
            "疏密条码与小节标尺",
            false,
        );
        registry.add(
            "song-overview-layer-tension-pill",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "情绪层开关",
            false,
        );
        registry.add(
            "song-overview-layer-energy-pill",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "能量层开关",
            false,
        );
        registry.add(
            "song-overview-layer-bands-pill",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "频段层开关",
            false,
        );
        registry.add(
            "song-overview-layer-density-pill",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "疏密层开关",
            false,
        );
        registry.add(
            "song-overview-collapse-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "折叠 / 展开总览面板",
            false,
        );
        // 全屏键标签必须与 `.slint` 的 `accessible-label` 逐字相同。
        registry.add(
            "song-overview-fullscreen-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "全屏 / 退出全屏总览面板",
            false,
        );
        // Phase 2 曲风预设键（设计稿 §3.6）：标签与 `.slint` 的
        // `accessible-label` 逐字相同（"曲风预设"）。
        registry.add(
            "song-overview-profile-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "曲风预设",
            false,
        );
        // Songmap follow-ons (a) 频段独奏金框：标签与 `.slint` 的
        // `accessible-label` 逐字相同（"独奏频段行"）；角色 image（图形载体）。
        registry.add(
            "song-overview-band-solo-outline",
            ElementKind::Image,
            "workspace/song_overview_panel.slint",
            "独奏频段行",
            false,
        );
        // T-FIX-301：刷新回执落点 —— 面板顶部那条纯谱面回退 / 渲染失败提示。
        registry.add(
            "song-overview-panel-analysis-status",
            ElementKind::Text,
            "workspace/song_overview_panel.slint",
            "总览分析状态（纯谱面回退 / 渲染失败原因）",
            false,
        );

        // ------------------------------------------------------------ 控制台导轨
        registry.add(
            "console-tab-rail",
            ElementKind::TabList,
            "console/console_tabs.slint",
            "底部控制台标签导轨",
            false,
        );
        for tab in CONSOLE_TABS {
            registry.add(
                &format!("tab-{}-button", tab.name),
                ElementKind::Tab,
                "console/console_tabs.slint",
                tab.label,
                false,
            );
        }
        registry.add(
            "console-maximize-button",
            ElementKind::Button,
            "console/console_tabs.slint",
            "最大化 / 还原底部控制台",
            false,
        );

        // ------------------------------------------------------------ 钢琴卷帘
        registry.add(
            "piano-roll",
            ElementKind::Region,
            "console/piano_roll.slint",
            "虚拟化钢琴卷帘",
            false,
        );
        for (tool_index, name) in TOOL_NAMES.iter().enumerate() {
            registry.add(
                &format!("piano-roll-tool-{name}-button"),
                ElementKind::Button,
                "console/piano_roll.slint",
                &format!("卷帘工具 {name} ({})", tool_index + 1),
                false,
            );
        }
        registry.add(
            "piano-roll-status",
            ElementKind::Text,
            "console/piano_roll.slint",
            "卷帘吸附与音域状态",
            false,
        );
        // T-FIX-1130：卷帘顶部小节/拍号标尺 + 卷帘专用缩放入口。
        registry.add(
            "piano-roll-bar-ruler",
            ElementKind::Region,
            "console/piano_roll.slint",
            "钢琴卷帘小节与拍号标尺",
            false,
        );
        registry.add(
            "piano-roll-meter-label",
            ElementKind::Text,
            "console/piano_roll.slint",
            "卷帘拍号读数",
            false,
        );
        for (id, label) in [
            ("piano-roll-zoom-h-out", "卷帘横向缩小"),
            ("piano-roll-zoom-h-in", "卷帘横向放大"),
            ("piano-roll-zoom-v-out", "卷帘纵向缩小"),
            ("piano-roll-zoom-v-in", "卷帘纵向放大"),
            ("piano-roll-zoom-reset", "卷帘缩放复位 1:1"),
        ] {
            registry.add(
                id,
                ElementKind::Button,
                "console/piano_roll.slint",
                label,
                false,
            );
        }
        registry.add(
            "transport-time-signature-button",
            ElementKind::Button,
            "transport_bar.slint",
            "拍号入口",
            false,
        );
        registry.add(
            "transport-time-signature-value",
            ElementKind::Text,
            "transport_bar.slint",
            "拍号读数",
            false,
        );
        registry.add(
            "transport-time-signature-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "拍号输入",
            false,
        );
        registry.add(
            "arrangement-grid-note-button",
            ElementKind::Button,
            "arrangement.slint",
            "选择编排层网格音符值",
            false,
        );
        registry.add(
            "arrangement-snap-toggle",
            ElementKind::Button,
            "arrangement.slint",
            "编排层吸附开关",
            false,
        );
        // T-FIX-579：网格音符值下拉 + 修饰循环（默认 1/16 · 均分）。
        registry.add(
            "piano-roll-snap-toggle",
            ElementKind::Button,
            "console/piano_roll.slint",
            "卷帘吸附开关",
            false,
        );
        registry.add(
            "piano-roll-grid-note-button",
            ElementKind::Button,
            "console/piano_roll.slint",
            "选择网格音符值",
            false,
        );
        registry.add(
            "piano-roll-grid-mode-button",
            ElementKind::Button,
            "console/piano_roll.slint",
            "切换网格修饰",
            false,
        );
        for (index, label) in ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"]
            .into_iter()
            .enumerate()
        {
            registry.add(
                &format!("piano-roll-grid-note-{index}"),
                ElementKind::Button,
                "console/piano_roll.slint",
                &format!("卷帘网格音符值 {label}"),
                false,
            );
        }
        registry.add(
            "piano-roll-keys",
            ElementKind::List,
            "console/piano_roll.slint",
            "钢琴键列",
            false,
        );
        // 缺音源救援面板（`dialogs/missing_sounds_dialog.slint`）：默认关着，
        // 打开工程发现有轨的音源没装好时由宿主写数据并弹出。
        registry.add(
            "missing-sounds-dialog",
            ElementKind::Region,
            "dialogs/missing_sounds_dialog.slint",
            "缺音源救援面板",
            false,
        );
        registry.add(
            "missing-sounds-panel",
            ElementKind::Region,
            "dialogs/missing_sounds_dialog.slint",
            "缺音源救援面板主体",
            false,
        );
        registry.add(
            "missing-sounds-close-button",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "先不管，关掉",
            false,
        );
        registry.add(
            "missing-sounds-later-button",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "先不管",
            false,
        );
        // 缺音源「智能下载」对话框（T-FIX-2005008）：默认关着，工程打开发现可
        // 整包补齐的缺失音源时由宿主写清单并弹出。
        registry.add(
            "smart-download-dialog",
            ElementKind::Region,
            "dialogs/smart_download_dialog.slint",
            "智能下载缺失音源对话框",
            false,
        );
        registry.add(
            "smart-download-confirm",
            ElementKind::Button,
            "dialogs/smart_download_dialog.slint",
            "确定（一次下完缺失音源）",
            false,
        );
        registry.add(
            "smart-download-cancel",
            ElementKind::Button,
            "dialogs/smart_download_dialog.slint",
            "取消（回手工救援页）/ 停止下载",
            false,
        );
        registry.add(
            "smart-download-enable",
            ElementKind::Switch,
            "dialogs/smart_download_dialog.slint",
            "启用智能下载",
            false,
        );
        registry.add(
            "export-wav-measurement",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "导出实测：真峰值 / 积分响度 / LRA",
            false,
        );
        // ---- Hub #711：OTCP 音高校正 / 自动相位对齐（隐藏模态，默认关闭）----
        registry.add(
            "otcp-dialog",
            ElementKind::Region,
            "dialogs/otcp_dialog.slint",
            "音高校正 (OTCP)",
            false,
        );
        registry.add(
            "otcp-close-button",
            ElementKind::Button,
            "dialogs/otcp_dialog.slint",
            "关闭",
            false,
        );
        registry.add(
            "otcp-job-id-input",
            ElementKind::TextInput,
            "dialogs/otcp_dialog.slint",
            "OTCP 任务号",
            false,
        );
        registry.add(
            "otcp-key-root-input",
            ElementKind::TextInput,
            "dialogs/otcp_dialog.slint",
            "OTCP keyRoot",
            false,
        );
        registry.add(
            "otcp-scale-input",
            ElementKind::TextInput,
            "dialogs/otcp_dialog.slint",
            "OTCP scale",
            false,
        );
        registry.add(
            "otcp-mode-input",
            ElementKind::TextInput,
            "dialogs/otcp_dialog.slint",
            "OTCP mode",
            false,
        );
        registry.add(
            "otcp-tuning-hz-input",
            ElementKind::TextInput,
            "dialogs/otcp_dialog.slint",
            "OTCP tuningHz",
            false,
        );
        registry.add(
            "otcp-submit-button",
            ElementKind::Button,
            "dialogs/otcp_dialog.slint",
            "提交校正",
            false,
        );
        registry.add(
            "otcp-poll-button",
            ElementKind::Button,
            "dialogs/otcp_dialog.slint",
            "查状态",
            false,
        );
        registry.add(
            "otcp-notes-button",
            ElementKind::Button,
            "dialogs/otcp_dialog.slint",
            "读音符表",
            false,
        );
        registry.add(
            "otcp-deliver-button",
            ElementKind::Button,
            "dialogs/otcp_dialog.slint",
            "取交付",
            false,
        );
        registry.add(
            "otcp-status",
            ElementKind::Text,
            "dialogs/otcp_dialog.slint",
            "OTCP 状态",
            false,
        );
        registry.add(
            "otcp-notes-table",
            ElementKind::Region,
            "dialogs/otcp_dialog.slint",
            "OTCP 音符表",
            false,
        );
        registry.add(
            "phase-align-dialog",
            ElementKind::Region,
            "dialogs/phase_align_dialog.slint",
            "自动相位对齐",
            false,
        );
        registry.add(
            "phase-align-close-button",
            ElementKind::Button,
            "dialogs/phase_align_dialog.slint",
            "关闭",
            false,
        );
        registry.add(
            "phase-align-reference-input",
            ElementKind::TextInput,
            "dialogs/phase_align_dialog.slint",
            "基准轨",
            false,
        );
        registry.add(
            "phase-align-target-input",
            ElementKind::TextInput,
            "dialogs/phase_align_dialog.slint",
            "目标轨",
            false,
        );
        registry.add(
            "phase-align-max-lag-input",
            ElementKind::TextInput,
            "dialogs/phase_align_dialog.slint",
            "maxLagMs",
            false,
        );
        registry.add(
            "phase-align-apply-checkbox",
            ElementKind::Switch,
            "dialogs/phase_align_dialog.slint",
            "apply",
            false,
        );
        registry.add(
            "phase-align-run-button",
            ElementKind::Button,
            "dialogs/phase_align_dialog.slint",
            "测量并应用",
            false,
        );
        // T-FIX-2014082：仅运行期可见的取消按钮。
        registry.add(
            "phase-align-cancel-button",
            ElementKind::Button,
            "dialogs/phase_align_dialog.slint",
            "取消",
            false,
        );
        registry.add(
            "phase-align-status",
            ElementKind::Text,
            "dialogs/phase_align_dialog.slint",
            "相位对齐状态",
            false,
        );

        // ⚠ 行内 id 必须带**行/槽下标**（`missing-sounds-candidate-{row}-{slot}`）：
        // 早先这里写的是"行内重复 id 是本仓既有的列表口径"，实测代价是运行时控件树在
        // "两条轨（2 行 × 3 候选）"的状态下**直接构造失败**（`DuplicateId`），
        // 无障碍树与树导出全废（用户看不见，但判据与读屏都起不来）。
        // 注册表这里只登记"一族"的描述；运行时 id 由 `.slint` 按行/槽拼接。
        registry.add(
            "missing-sounds-candidate",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "换成或下载这件同类音源",
            false,
        );
        registry.add(
            "missing-sounds-download-original",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "下载原音源",
            false,
        );
        registry.add(
            "missing-sounds-copy-reasons",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "复制这条轨的完整缺样本原因",
            false,
        );
        // ⭐ T-FIX-966：无候选的救援行「去音源管理」入口。与上面的
        // `missing-sounds-download-original` 同款行内模板族：运行时 id 为
        // `missing-sounds-browse-{row}`，注册表按族名登记（单段模板前缀不以
        // `-` 结尾 ⇒ id_matches_pattern 同时接受族名与带后缀的实例）。
        registry.add(
            "missing-sounds-browse",
            ElementKind::Button,
            "dialogs/missing_sounds_dialog.slint",
            "去音源管理",
            false,
        );
        registry.add(
            "piano-roll-grid",
            ElementKind::Region,
            "console/piano_roll.slint",
            "音符网格画布",
            false,
        );
        // 审计 P0-1 的回执行：只在有读数时出现（`if root.receipt-line != ""`），
        // 默认帧里不存在 ⇒ 不进控件树、不改金帧。
        registry.add(
            "module-receipt-line",
            ElementKind::Banner,
            "app.slint",
            "上一步操作的结果",
            false,
        );
        registry.add(
            "module-receipt-dismiss",
            ElementKind::Button,
            "app.slint",
            "收起这条提示",
            false,
        );
        // T-FIX-2005213：导入回执行上的两个动作（只在 `import-audio` 成功回执上出现）。
        registry.add(
            "module-receipt-place-current",
            ElementKind::Button,
            "app.slint",
            "放到当前音频轨",
            false,
        );
        registry.add(
            "module-receipt-place-new-track",
            ElementKind::Button,
            "app.slint",
            "新建音频轨并放到播放头",
            false,
        );
        // ⭐ T-FIX-2005214：分轨导出成功后回执行上的“打开输出目录”按钮。
        registry.add(
            "module-receipt-open-folder",
            ElementKind::Button,
            "app.slint",
            "打开最近一次分轨导出的输出目录",
            false,
        );
        // 引擎错误横幅上的「去音源管理」：只在横幅出现时存在（默认帧不存在）。
        registry.add(
            "engine-error-open-sound-library",
            ElementKind::Button,
            "app.slint",
            "去音源管理",
            false,
        );
        // `[ROAD-M3-002]` 拖动滚动手势的**输入面**（`[UI-TEST-001]` §12.2 语义 ID）：
        // 它是"Slint 发增量、宿主拥有偏移"那条链的**起点**，无头判据靠这个 ID 按语义寻址注入
        // （`crates/yeban-app/tests/piano_roll_drag_scroll.rs`）。
        registry.add(
            "piano-roll-scroll-area",
            ElementKind::Region,
            "console/piano_roll.slint",
            "卷帘拖动手势面（按住并水平拖动 ⇒ 报告增量）",
            false,
        );
        for (note_index, ulid) in view.note_ulids.iter().enumerate() {
            registry.add(
                &format!("note-{ulid}-rect"),
                ElementKind::ListItem,
                "console/piano_roll.slint",
                &format!("音符 {note_index}"),
                false,
            );
        }
        // ⛔ 没有 `note-suggestion-overlay-rect`：AI 建议层还没有提案数据源，
        // `.slint` 里不再画那块静态示意（与 `musical_pr_drawer_declares_no_demo_proposals`
        // 同一条纪律）。真落地时先有投影字段，再在两边同时登记。
        registry.add(
            "piano-roll-velocity-lane",
            ElementKind::Region,
            "console/piano_roll.slint",
            "力度泳道",
            false,
        );
        registry.add(
            "piano-roll-velocity-number",
            ElementKind::TextInput,
            "console/piano_roll.slint",
            "力度数值输入",
            false,
        );
        // 2026-11-19：0f626645a 给两颗八度按钮补了语义 ID（[UI-TEST-001] §12.2），
        // 注册表同步登记，否则 `slint_accessible_ids_and_registry_cover_each_other`
        // 的方向 2 会报「.slint 有 ID、注册表无成员」。
        registry.add(
            "pitch-range-down",
            ElementKind::Button,
            "console/piano_roll.slint",
            "音域下移一个八度",
            false,
        );
        registry.add(
            "pitch-range-up",
            ElementKind::Button,
            "console/piano_roll.slint",
            "音域上移一个八度",
            false,
        );
        for velocity_index in 0..view.note_ulids.len() {
            registry.add(
                &format!("velocity-{velocity_index}-bar"),
                ElementKind::Slider,
                "console/piano_roll.slint",
                &format!("力度条 {velocity_index}"),
                false,
            );
        }
        registry.add(
            "piano-roll-playhead",
            ElementKind::Slider,
            "console/piano_roll.slint",
            "卷帘走带光标",
            true,
        );

        // ------------------------------------------------------------ 调音台
        registry.add(
            "mixer-console",
            ElementKind::Region,
            "console/mixer_console.slint",
            "混音控制台",
            false,
        );
        // ⭐ T-FIX-2005121（EQ-B）：活下坞的通道 EQ 入口与四段编辑面。
        // 入口是**逐轨**模板（与 `track-{i}-mixer-mute-button` 同一命名口径）；
        // 编辑面只有一份（`eq-open-track` 指向当前轨），因此四个段的 ID 不带轨下标。
        registry.add(
            "mixer-eq-panel",
            ElementKind::Region,
            "lower_dock.slint",
            "通道 EQ 四段编辑面",
            false,
        );
        registry.add(
            "mixer-eq-close",
            ElementKind::Button,
            "lower_dock.slint",
            "关闭通道 EQ 编辑面",
            false,
        );
        registry.add(
            "mixer-eq-enable",
            ElementKind::Button,
            "lower_dock.slint",
            "装入通道 EQ",
            false,
        );
        for band in 0..crate::bridge::CHANNEL_EQ_BAND_PARAMS.len() {
            registry.add(
                &format!("mixer-eq-band-{band}-gain"),
                ElementKind::TextInput,
                "lower_dock.slint",
                &format!("通道 EQ 第 {} 段增益（dB）", band + 1),
                false,
            );
            registry.add(
                &format!("mixer-eq-band-{band}-freq"),
                ElementKind::TextInput,
                "lower_dock.slint",
                &format!("通道 EQ 第 {} 段频率（Hz）", band + 1),
                false,
            );
            if crate::bridge::CHANNEL_EQ_BAND_PARAMS[band].2.is_some() {
                registry.add(
                    &format!("mixer-eq-band-{band}-q"),
                    ElementKind::TextInput,
                    "lower_dock.slint",
                    &format!("通道 EQ 第 {} 段 Q", band + 1),
                    false,
                );
            }
            registry.add(
                &format!("mixer-eq-band-{band}-apply"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("应用通道 EQ 第 {} 段", band + 1),
                false,
            );
        }
        for (track_index, track) in view.tracks.iter().enumerate() {
            registry.add(
                &format!("track-{track_index}-mixer-eq-open"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("轨道 {} 通道 EQ 入口", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-channel-strip"),
                ElementKind::GroupBox,
                "console/mixer_console.slint",
                &format!("通道条 {}", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-automation-badge"),
                ElementKind::Text,
                "console/mixer_console.slint",
                &format!("轨道 {} 自动化角标", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-meter"),
                ElementKind::ProgressIndicator,
                // T-FIX-2012544：语义节点必须指向**生产下坞**。旧指针
                // `console/mixer_console.slint` 已随 `ConsoleTabs` 进入 `if false` 死路径，
                // 注册表再漂亮也不会进实时 UIA 树。
                "lower_dock.slint",
                &format!("轨道 {} 电平表", track.name),
                true,
            );
            // [UI-TEST-001] 明文点名的约定族之一
            registry.add(
                &format!("track-{track_index}-fader"),
                ElementKind::Slider,
                "console/mixer_console.slint",
                &format!("轨道 {} 推子", track.name),
                false,
            );
            // 左栏检查器推子（`left_panel.slint` 的
            // `"track-" + (root.selected-track-id - 1) + "-fader"` 模板，
            // T-FIX-2005024）与下坞通道推子（`lower_dock.slint` 的
            // `"track-" + (trk.id - 1) + "-fader"` 模板）在 tab-1 上会和混音台
            // 正主 `track-{i}-fader` **同时在树**：同名会让运行时控件树构建直接
            // 失败（`TreeError::DuplicateId { id: "track-0-fader" }`）。
            // ⇒ 沿用 `-mixer-mute-button` 的中缀避撞口径，各自改名。
            registry.add(
                &format!("track-{track_index}-inspector-fader"),
                ElementKind::Slider,
                "left_panel.slint",
                &format!("轨道 {} 推子 (检查器)", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-dock-fader"),
                ElementKind::Slider,
                "lower_dock.slint",
                &format!("轨道 {} 推子 (下坞)", track.name),
                false,
            );
            // 推子数值内联输入（`left_panel.slint` 的
            // `"track-" + (selected-track-id - 1) + "-fader-text"`，T-FIX-2004160）。
            registry.add(
                &format!("track-{track_index}-fader-text"),
                ElementKind::TextInput,
                "left_panel.slint",
                &format!("轨道 {} 推子数值（dB）", track.name),
                false,
            );
            // SFZ 装载报告行（`left_panel.slint` 的 `"sfz-report-line-" + i`，T-FIX-2004900）。
            registry.add(
                &format!("sfz-report-line-{track_index}"),
                ElementKind::Text,
                "left_panel.slint",
                &format!("轨道 {} SFZ 装载报告行", track.name),
                false,
            );
            // 声相读出 / 拖动面（`mixer_console.slint` 的 `"PAN " + root.track-pans[i]`）。
            //
            // 为什么它是一个**独立**的语义 ID 而不是复用推子的：`pan` 到 2026-10-07 为止
            // 只活在标签文本里（`docs/ledger/feature-alignment.md` 的"声相读不到"），
            // 而"拖得动 + 读得回"要求它有 `accessible-value`。本切片起它有。
            //
            // ⚠ 与 `track-{i}-fader` **同族但不同名**：两个元素可能同时出现在树上，
            // 重名会让运行时控件树构建失败（`TreeError::DuplicateId`）。
            registry.add(
                &format!("track-{track_index}-pan"),
                ElementKind::Slider,
                "console/mixer_console.slint",
                &format!("轨道 {} 声像", track.name),
                false,
            );
            // ⭐ T-FIX-2005675：通道条链首 trim（`input_gain_db`）数值入口。
            // 两个 .slint 都声明这一格：`console/mixer_console.slint`（判据块 /
            // 旧控制台）与 `lower_dock.slint`（活混音台页，把静态 `IN: 0.0 dB`
            // 占位换成真入口）；与 `track-{i}-channel-strip` 同口径，注册表只收一条。
            // ⚠ 与 `track-{i}-fader` 不同域：trim `[−60,+24] dB`，推子 `[−60,+6] dB`。
            registry.add(
                &format!("track-{track_index}-trim"),
                ElementKind::TextInput,
                "console/mixer_console.slint",
                &format!("轨道 {} 输入增益 (trim)", track.name),
                false,
            );
            // 混音台的静音 / 独奏 / 色标用**自己**的语义 ID（`-mixer-` 中缀），
            // 不复用 arrangement 的 `track-{i}-mute-button`：两个视图可能同时可见，
            // 重复 ID 会让运行时控件树构建直接失败（`TreeError::DuplicateId`）。
            registry.add(
                &format!("track-{track_index}-mixer-mute-button"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 静音 (调音台)", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-mixer-solo-button"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 独奏 (调音台)", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-mixer-arm-button"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("轨道 {} 录音准备 (调音台)", track.name),
                false,
            );
            // T-FIX-2012329：通道条 Ø 极性反转（只在 `lower_dock.slint` 活着，
            // 与 M/S 同族但**不同名**：`track-{i}-mixer-polarity-button`）。
            registry.add(
                &format!("track-{track_index}-mixer-polarity-button"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("轨道 {} 极性反转 (调音台)", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-mixer-color-swatch"),
                ElementKind::Image,
                "console/mixer_console.slint",
                &format!("轨道色标 {} (调音台)", track.color_hex),
                false,
            );
            // ⭐ **SFZ 采样器绑定**（任务单 `#82`）：路径输入框 ＋ SET / CLR。
            //
            // 三个 ID 是**独立**的语义节点（不是把输入框与按钮揉成一格）：控制面要能
            // ① 读当前绑定（`-sampler-path` 的 `value` = 路径原文）、② 写一段文本
            // （`ElementHandle::set_accessible_value` 落到 `TextInput.text`）、
            // ③ 触发提交 / 解绑（两个按钮的 `accessible-action-default`）。
            // 混起来的后果是"读"与"写"落到同一个节点而看不出是哪一步失败。
            //
            // `-sampler-path` 的**路径原文**进 `accessible-value` 是自动绑定的
            // （Slint 对 `TextInput` 的 `accessible-value` 默认指向 `text`；
            // 上游 `i-slint-compiler-1.18.1/passes/lower_accessibility.rs`）——
            // 因此它不是"我们声称有一个值"，而是这个控件**本来**的可读值。
            registry.add(
                &format!("track-{track_index}-sampler-path"),
                ElementKind::TextInput,
                "console/mixer_console.slint",
                &format!(
                    "轨道 {} SFZ 采样器路径: {}",
                    track.name,
                    track.sampler_path.as_deref().unwrap_or("(未绑定)")
                ),
                false,
            );
            registry.add(
                &format!("track-{track_index}-sampler-set"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 提交 SFZ 路径", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-sampler-clear"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 解绑 SFZ 采样器", track.name),
                false,
            );
            // ⭐ **③ 浏览…**（任务单 `#86` 乙）：开一次**原生**文件对话框，把选中的路径
            // **填进** `-sampler-path` 那个输入框（⛔ 不提交 —— 提交仍是 `-sampler-set`）。
            //
            // ⚠ 它是一个**独立**的语义节点而不是给输入框加个后缀：控制面要能分开寻址
            // "开对话框"与"提交"，否则判据分不清"按钮没接"与"对话框没弹"。
            registry.add(
                &format!("track-{track_index}-sampler-browse"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 浏览 SFZ 文件", track.name),
                false,
            );
            // ⭐ 阶段 2：八度覆盖步进的两个按钮（六档循环：自动/−2/−1/0/+1/+2）。
            // 与 SET/CLR 同款独立节点：控制面要能分开触发减小/增大，
            // 当前档位由通道条上的值文本与工程字段读回（⛔ 不在这两个节点上压状态）。
            registry.add(
                &format!("track-{track_index}-sampler-octave-down"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 八度覆盖减小", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-sampler-octave-up"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 八度覆盖增大", track.name),
                false,
            );
        }
        registry.add(
            "mixer-master-strip",
            ElementKind::GroupBox,
            "console/mixer_console.slint",
            "主控通道条",
            false,
        );
        registry.add(
            "mixer-master-meter",
            ElementKind::ProgressIndicator,
            // T-FIX-2012544：同 `track-{i}-meter`，指针必须是活的下坞。
            "lower_dock.slint",
            "主控电平表",
            true,
        );
        registry.add(
            "mixer-master-fader",
            ElementKind::Slider,
            "console/mixer_console.slint",
            "主控推子",
            false,
        );
        // 下坞的主控推子（`lower_dock.slint` 的 `accessible-id: "mixer-master-fader"`
        // 旧写法，T-FIX-2005024）：与混音台主控推子同时在树 ⇒ 必须不同名。
        registry.add(
            "dock-master-fader",
            ElementKind::Slider,
            "lower_dock.slint",
            "主控推子 (下坞)",
            false,
        );
        // 主控声相读出 / 拖动面（`mixer_console.slint` 的 `"PAN " + root.master-pan`）。
        //
        // 与 `track-{i}-pan` 同一个角色、同一个理由：`.slint` 的手势只报"哪一类面板 +
        // 本地坐标"，而"主控声相到底是多少"必须能从**控件树**读回来
        // （`ui/property {name:"value"}` 读 `accessible-value`）—— 否则"拖得动"这一半
        // 只能靠窗口属性证明，控制面看不见它。本切片起它有 `accessible-value`。
        registry.add(
            "mixer-master-pan",
            ElementKind::Slider,
            "console/mixer_console.slint",
            "主控声像",
            false,
        );
        registry.add(
            "mixer-master-mute-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            "主控静音",
            false,
        );
        registry.add(
            "mixer-master-solo-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            "主控独奏",
            false,
        );
        registry.add(
            "mixer-master-color-swatch",
            ElementKind::Image,
            "console/mixer_console.slint",
            "主控色标",
            false,
        );

        // ------------------------------------------------------------ 素材池（`#133`）
        // 面板 / 条目数 / 空态是**单例**；行是**投影驱动的动态族**
        // （`for asset_name[row_index] in root.asset-pool-names`）⇒ 条目数随
        // `clip_pool` 变化（本判据的"派生不是硬编码"那一半就在这份循环里）。
        registry.add(
            "asset-pool-panel",
            ElementKind::Region,
            "console/asset_pool_panel.slint",
            "素材池",
            false,
        );
        registry.add(
            "asset-pool-count",
            ElementKind::Text,
            "console/asset_pool_panel.slint",
            &format!("素材 {} 条", view.asset_pool.len()),
            false,
        );
        registry.add(
            "asset-pool-empty",
            ElementKind::Text,
            "console/asset_pool_panel.slint",
            "尚无素材",
            false,
        );
        registry.add(
            "asset-pool-import-button",
            ElementKind::Button,
            "console/asset_pool_panel.slint",
            "导入音频（用文件对话框挑一个 WAV 并作为片段导入）",
            false,
        );
        for (index, row) in view.asset_pool.iter().enumerate() {
            registry.add(
                &format!("asset-pool-row-{index}-row"),
                ElementKind::ListItem,
                "console/asset_pool_panel.slint",
                &row.label,
                false,
            );
        }

        // ------------------------------------------------------------ 设备机架
        //
        // ⭐ 任务单 `#157`：设备机架**不再是静态部件** —— 卡片数 / 标签 / 旁通位全部来自
        // `ViewState::devices`（`TrackV3::devices` 的投影），空链 ⇒ 一块卡片都不登记
        // （界面显示 `device-rack-empty` 的空态）。旧版这里遍历的 `scene::DEVICE_NAMES`
        // 是三条编造的数据，已删除。
        registry.add(
            "device-rack",
            ElementKind::Region,
            "console/device_rack.slint",
            "设备机架",
            false,
        );
        registry.add(
            "device-rack-track-label",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.device_track_label,
            false,
        );
        registry.add(
            "device-rack-count",
            ElementKind::Text,
            "console/device_rack.slint",
            &format!("{} 台设备", view.devices.len()),
            false,
        );
        registry.add(
            "device-rack-eq-curve",
            ElementKind::Image,
            "console/device_rack.slint",
            "4 段 EQ 频响曲线",
            true,
        );
        registry.add(
            "device-eq-low-gain-panel",
            ElementKind::GroupBox,
            "console/device_rack.slint",
            "EQ 低架增益 (eq_low_gain)",
            false,
        );
        // 注册表登记的是 `.slint` **声明过**的元素（不是"此刻可见"的元素）：滑块节点与
        // 空态节点在 `.slint` 里是**无条件声明**的（只有 `visible` 随投影变），因此这里
        // 也**无条件**登记 —— 否则 `slint_accessible_ids_and_registry_cover_each_other`
        // 的方向 2（`.slint` → 注册表）会红。
        registry.add(
            "device-eq-low-gain-slider",
            ElementKind::Slider,
            "console/device_rack.slint",
            "EQ 低架增益",
            false,
        );
        let eq_value_label = if view.device_eq_available() {
            format!("{} dB", view.device_eq_gain_db())
        } else {
            "本轨没有可编辑的 eq_low_gain".to_owned()
        };
        registry.add(
            "device-eq-value",
            ElementKind::Text,
            "console/device_rack.slint",
            &eq_value_label,
            false,
        );
        registry.add(
            "device-rack-empty",
            ElementKind::Text,
            "console/device_rack.slint",
            "无设备（点上方「装 EQ」或「装混响」）",
            false,
        );
        // ⭐ 任务单 `#163`：设备增删 ＋ 建空片段的三个按钮与两句逐字原因。
        // 三者都是**无条件声明**的（只有 `enabled` / `visible` 随投影变）⇒ 这里也
        // 无条件登记（与 `send-create-button` / `track-create-*` 同一条纪律）。
        registry.add(
            "device-insert-actions",
            ElementKind::Region,
            "console/device_rack.slint",
            "设备与片段操作",
            false,
        );
        registry.add(
            "device-insert-eq-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "装 EQ",
            false,
        );
        registry.add(
            "device-insert-reverb-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "装混响",
            false,
        );
        registry.add(
            "clip-create-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "新建空的 MIDI 片段",
            false,
        );
        // 原因格在**可用**时文本是空串（`.slint` 里 `visible: false`）；注册表要求每条都有
        // 非空无障碍名 ⇒ 可用时登记一句"可用"的说明，⛔ 不登记空串（与 `send-create-reason` 同款）。
        let insert_reason_label = if view.device_insert_reason.is_empty() {
            "装设备可用（无不可用原因）".to_owned()
        } else {
            view.device_insert_reason.clone()
        };
        registry.add(
            "device-insert-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &insert_reason_label,
            false,
        );
        let clip_reason_label = if view.clip_create_reason.is_empty() {
            "建片段可用（无不可用原因）".to_owned()
        } else {
            view.clip_create_reason.clone()
        };
        registry.add(
            "clip-create-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &clip_reason_label,
            false,
        );
        // ⭐ 任务单 `#180`：**主总线**设备链 —— 设备架面板的第二段（装 / 删）。
        // 三个标量元素（标题 / 条目数 / 原因）与两个按钮是**无条件声明**的 ⇒ 这里无条件
        // 登记；卡片 / 识别读数 / 删除按钮**按条目**登记（与 `.slint` 的 `for … in
        // root.master-device-names` 同索引集）—— 0 台时一个都不登记。
        registry.add(
            "master-device-rack",
            ElementKind::Region,
            "console/device_rack.slint",
            "主总线设备链",
            false,
        );
        registry.add(
            "master-device-track-label",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.master_device_label,
            false,
        );
        registry.add(
            "master-device-rack-count",
            ElementKind::Text,
            "console/device_rack.slint",
            &format!("{} 台设备", view.master_devices.len()),
            false,
        );
        // ⭐ 任务单 `#190`：装不下的主总线设备**如实报数**（段高 260、卡片 `72 + 46n`
        // ⇒ 第 5 张起越过段底被 `clip`）。与计数格互斥，只在 `设备数 > 容量` 时在场；
        // 注册表按"无条件声明"登记（与 `.slint` 的 `if` 同一条口径：运行时缺失不算红）。
        registry.add(
            "master-device-truncation-note",
            ElementKind::Text,
            "console/device_rack.slint",
            "主总线设备链截断报数（还有几台未显示）",
            false,
        );
        registry.add(
            "master-device-insert-eq-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "给主总线装 EQ",
            false,
        );
        registry.add(
            "master-device-insert-reverb-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "给主总线装混响",
            false,
        );
        let master_insert_reason_label = if view.master_device_insert_reason.is_empty() {
            "给主总线装设备可用（无不可用原因）".to_owned()
        } else {
            view.master_device_insert_reason.clone()
        };
        registry.add(
            "master-device-insert-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &master_insert_reason_label,
            false,
        );
        // 与第一段同一条口径：空态节点是**无条件声明**的（只有 `visible` 随投影变）⇒
        // 这里也无条件登记，否则 `.slint` → 注册表的方向会红。
        registry.add(
            "master-device-rack-empty",
            ElementKind::Text,
            "console/device_rack.slint",
            "无设备（点上方「装 EQ」或「装混响」）",
            false,
        );
        // ⭐ 任务单 `#181`：主总线设备的两个可编辑面 —— 那一格 EQ 面板 / 滑块 / 读数 /
        // 逐字原因都是**无条件声明**的（只有 `visible` 随投影变）⇒ 这里无条件登记。
        registry.add(
            "master-device-eq-panel",
            ElementKind::GroupBox,
            "console/device_rack.slint",
            "主总线 EQ 低架增益 (eq_low_gain)",
            false,
        );
        registry.add(
            "master-device-eq-slider",
            ElementKind::Slider,
            "console/device_rack.slint",
            "主总线 EQ 低架增益",
            false,
        );
        let master_eq_value_label = if view.master_device_eq_available() {
            format!("{} dB", view.master_device_eq_gain_db())
        } else {
            "主总线没有可编辑的 eq_low_gain".to_owned()
        };
        registry.add(
            "master-device-eq-value",
            ElementKind::Text,
            "console/device_rack.slint",
            &master_eq_value_label,
            false,
        );
        let master_eq_reason_label = if view.master_device_eq_reason.is_empty() {
            "主总线 EQ 可用（无不可用原因）".to_owned()
        } else {
            view.master_device_eq_reason.clone()
        };
        registry.add(
            "master-device-eq-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &master_eq_reason_label,
            false,
        );
        for (index, row) in view.master_devices.iter().enumerate() {
            registry.add(
                &format!("master-device-{index}-card"),
                ElementKind::ListItem,
                "console/device_rack.slint",
                &format!(
                    "主总线设备 {}{}",
                    row.name,
                    if row.bypassed {
                        "（已旁通）"
                    } else {
                        "（生效）"
                    }
                ),
                false,
            );
            // ⭐ 任务单 `#181`：每台一个旁通开关（与展示轨 `device-{i}-bypass-switch`
            // 同一副语义；`.slint` 里它只随 `master-device-names` 的条目数生成）。
            registry.add(
                &format!("master-device-{index}-bypass-switch"),
                ElementKind::Switch,
                "console/device_rack.slint",
                &format!("旁通主总线设备 {}", row.name),
                false,
            );
            // 识别读数在"没有"时 `.slint` 里是空串 + `visible: false`；注册表要求每条都有
            // 非空无障碍名 ⇒ 空串登记一句说明，⛔ 不登记空串（与 `send-create-reason` 同款）。
            let recognised_label = if row.recognised.is_empty() {
                "无已识别参数".to_owned()
            } else {
                row.recognised.clone()
            };
            registry.add(
                &format!("master-device-{index}-recognised"),
                ElementKind::Text,
                "console/device_rack.slint",
                &recognised_label,
                false,
            );
            let unrecognised_label = if row.unrecognised.is_empty() {
                "无未识别参数".to_owned()
            } else {
                row.unrecognised.clone()
            };
            registry.add(
                &format!("master-device-{index}-unrecognised"),
                ElementKind::Text,
                "console/device_rack.slint",
                &unrecognised_label,
                false,
            );
            registry.add(
                &format!("master-device-{index}-remove-button"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("移除主总线设备 {}", row.name),
                false,
            );
        }
        // ⭐ 任务单 `#164`：一键装乐器 —— 一格当前乐器读数 ＋ 不可用时的逐字原因 ＋
        // 每个内置乐器一个按钮（按钮名来自投影的 `instrument_names`，与 `.slint` 的
        // `for … in root.instrument-names` 同索引集）。
        registry.add(
            "instrument-label",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.instrument_label,
            false,
        );
        let instrument_reason_label = if view.instrument_install_reason.is_empty() {
            "装乐器可用（无不可用原因）".to_owned()
        } else {
            view.instrument_install_reason.clone()
        };
        registry.add(
            "instrument-install-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &instrument_reason_label,
            false,
        );
        // ⭐ 任务单 `#211`：点击之后的**运行期回执**（"检查中…" / "已装上" / "装不了：…"）。
        // ⚠ 它不是投影：`ViewState` 不携带它，初始态是空串 ⇒ 注册表给一句稳定的占位
        // （⛔ 不能是空字面量，见 `no_accessible_name_may_be_the_empty_literal`）；
        // 运行时树里的真实文本由控件树的 `label` 读。
        registry.add(
            "instrument-install-status",
            ElementKind::Text,
            "console/device_rack.slint",
            "装乐器的运行期回执（点击后出现；投影不携带）",
            false,
        );
        // ⭐ 任务单 `#196`：采样库的下载入口 ＋ 逐字提示（未安装 / 运行期回执）。
        registry.add(
            "sample-library-download-button",
            ElementKind::Button,
            "console/device_rack.slint",
            if view.sample_library_installed {
                "校验采样库"
            } else {
                "下载采样库"
            },
            false,
        );
        let sample_library_label = if view.sample_library_notice.is_empty() {
            "采样库已安装（无提示）".to_owned()
        } else {
            view.sample_library_notice.clone()
        };
        registry.add(
            "sample-library-status",
            ElementKind::Text,
            "console/device_rack.slint",
            &sample_library_label,
            false,
        );
        for (instrument_index, instrument_name) in view.instrument_names.iter().enumerate() {
            registry.add(
                &format!("instrument-install-{instrument_index}-button"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("装乐器 {instrument_name}"),
                false,
            );
        }
        // ⭐ 任务单 `#210`：按钮行**分页**（每页 2 条）⇒ 两个翻页键。
        // ⚠ 它们的**在场**是界面运行态（当前页 > 0 / 还有下一页），投影只能给出"清单有
        // 20+ 条"这件事 ⇒ 注册表无条件登记（与 `.slint` 的模板一一对应）；运行时树里
        // 只有真的在场的那一两个节点。`tools-domain` 的 `ui/coverage` 允许注册表 ⊇ 运行时。
        registry.add(
            "instrument-page-prev-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "上一页乐器",
            false,
        );
        registry.add(
            "instrument-page-next-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "下一页乐器",
            false,
        );
        registry.add(
            "device-bypass-all-button",
            ElementKind::Button,
            "lower_dock.slint",
            "全部旁通设备链",
            false,
        );
        for row in &view.devices {
            let device_index = row.slot_index;
            registry.add(
                &format!("device-{device_index}-card"),
                ElementKind::ListItem,
                "console/device_rack.slint",
                &format!("设备 {}", row.label()),
                false,
            );
            // T-FIX-2005343：左栏通道条插槽行的「移除」入口，与 `.slint` 的
            // `for ins[idx] in root.selected-track-inserts` 同索引集。
            registry.add(
                &format!("inspector-insert-remove-{device_index}"),
                ElementKind::Button,
                "left_panel.slint",
                &format!("移除设备 {}", row.name),
                false,
            );
            // T-FIX-2005113：活实例在活下坞（`lower_dock.slint`），注册指针随活实例
            // 重指向（T-FIX-402/566 同款口径）；死代码 `console/device_rack.slint`
            // 那份声明不动，静态对账两边都认。
            registry.add(
                &format!("device-{device_index}-bypass-switch"),
                ElementKind::Switch,
                "lower_dock.slint",
                &format!("旁通 {}", row.name),
                false,
            );
            // 两台参数行**无条件**登记（`.slint` 里每个设备都有这两个 `Text` 节点，
            // 只是 `visible` 绑在读数非空上）。读数本身仍然逐字来自投影。
            registry.add(
                &format!("device-{device_index}-recognised"),
                ElementKind::Text,
                "console/device_rack.slint",
                &format!("设备 {} 的已识别参数", row.name),
                false,
            );
            registry.add(
                &format!("device-{device_index}-unrecognised"),
                ElementKind::Text,
                "console/device_rack.slint",
                &format!("设备 {} 的未识别参数", row.name),
                false,
            );
            // 活下坞（`lower_dock.slint`）设备卡的**两枚真实旋钮**：每台第一 / 第二
            // 个可写且已识别参数。`.slint` 模板 `device-{idx}-param-knob` /
            // `device-{idx}-param-2-knob`；无对应参数时运行时无节点，注册表留超集
            // （`ui/coverage` 允许 注册表 ⊇ 运行时）。
            // ⛔ T-FIX-2005327 起没有全卡共用的 `device-{i}-pos-knob` 假读数。
            if row.first_writable.is_some() {
                registry.add(
                    &format!("device-{device_index}-param-knob"),
                    ElementKind::Slider,
                    "lower_dock.slint",
                    &format!("设备 {} 的可调参数旋钮", row.name),
                    false,
                );
            }
            if row.second_writable.is_some() {
                registry.add(
                    &format!("device-{device_index}-param-2-knob"),
                    ElementKind::Slider,
                    "lower_dock.slint",
                    &format!("设备 {} 的第二个可调参数旋钮", row.name),
                    false,
                );
            }
            // ⭐ T-FIX-2005134：外置插件的延迟读数行（`visible` 绑在读数非空上；
            // 读数逐字来自 `DeviceRowView::latency`，⛔ 注册表不另算）。
            registry.add(
                &format!("device-{device_index}-latency"),
                ElementKind::Text,
                "console/device_rack.slint",
                &format!("设备 {} 的延迟", row.name),
                false,
            );
            // 设备重排按钮（上移/下移一格，按身份寻址）：控制台设备架与活下坞
            // 两处各有一套模板（`device-{i}-move-up/down`），逐处登记。
            registry.add(
                &format!("device-{device_index}-move-up"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("上移设备 {}", row.name),
                false,
            );
            registry.add(
                &format!("device-{device_index}-move-down"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("下移设备 {}", row.name),
                false,
            );
            // ⭐ 任务单 `#163`：每台一个删除按钮（参数是**设备身份**，⛔ 不是行下标）。
            // T-FIX-2005113：同旁路——活实例在活下坞，注册指针重指向 `lower_dock.slint`。
            registry.add(
                &format!("device-{device_index}-remove-button"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("移除设备 {}", row.name),
                false,
            );
        }
        registry.add(
            "device-plugin-host-placeholder-card",
            ElementKind::ListItem,
            "console/device_rack.slint",
            "商业插件宿主卡片 (v2.0.0, 未实现)",
            false,
        );

        // ------------------------------------------------------------ 发送条
        //
        // ⭐ 任务单 `#159`：发送条与设备链**同住** Tab 3 的同一面板。行数 / 目的地 /
        // 增益文本全部来自 `ViewState::sends`（`RoutingGraph` 的 `SendToAux` 投影），
        // 空 ⇒ 只登记 `send-empty` 的空态（界面逐字写"无发送"）。
        registry.add(
            "send-strip",
            ElementKind::Region,
            "console/device_rack.slint",
            "发送与轨路由",
            false,
        );
        registry.add(
            "send-count",
            ElementKind::Text,
            "console/device_rack.slint",
            &format!("{} 条发送", view.sends.len()),
            false,
        );
        registry.add(
            "send-empty",
            ElementKind::Text,
            "console/device_rack.slint",
            "无发送",
            false,
        );
        registry.add(
            "send-create-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "新建发送",
            false,
        );
        // UI-TEST-001：活下坞和兼容设备架共用发送目的地控件。
        let dest_label = view.send_aux_names.first().map_or_else(
            || "发送目的地（无辅助返回轨）".to_owned(),
            |name| format!("发送目的地: {name}"),
        );
        registry.add(
            "send-destination-picker",
            ElementKind::Button,
            "console/send_destination_picker.slint",
            &dest_label,
            false,
        );
        // `send-create-reason` 在**可用**时文本是空串（`.slint` 里 `visible: false`）；
        // 注册表要求每条都有非空无障碍名 ⇒ 可用时登记一句"可用"的说明，⛔ 不登记空串。
        let reason_label = if view.send_create_reason.is_empty() {
            "新建发送可用（无不可用原因）".to_owned()
        } else {
            view.send_create_reason.clone()
        };
        registry.add(
            "send-create-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &reason_label,
            false,
        );
        for (send_index, row) in view.sends.iter().enumerate() {
            registry.add(
                &format!("send-{send_index}-row"),
                ElementKind::ListItem,
                "console/device_rack.slint",
                &row.label(),
                false,
            );
            registry.add(
                &format!("send-{send_index}-gain-slider"),
                ElementKind::Slider,
                "console/device_rack.slint",
                &format!("发送 {} 增益", row.destination_name),
                false,
            );
            registry.add(
                &format!("send-{send_index}-gain-value"),
                ElementKind::Text,
                "console/device_rack.slint",
                &row.gain_display,
                false,
            );
            // ⭐ T-FIX-998：混音台选中轨通道条的 SND 区逐条显示同一份发送增益
            // （`lower_dock.slint` 的 `mixer-send-gain-{i}`，i 与发送行同序）。
            registry.add(
                &format!("mixer-send-gain-{send_index}"),
                ElementKind::Text,
                "lower_dock.slint",
                &row.gain_display,
                false,
            );
            // ⭐ 任务单 `#160`：每一条发送一个删除按钮（参数是**路由边身份**）。
            registry.add(
                &format!("send-{send_index}-remove-button"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("删除发送 → {}", row.destination_name),
                false,
            );
        }

        // ------------------------------------------------------------ 路由图（T-FIX-2005296）
        //
        // 节点与连线逐条来自 `ViewState::routing_nodes` / `routing_edges`（与
        // `RoutingGraphView` 同一份投影）；索引与界面行同序。改线栏 / 新建连接的
        // 目标按钮与 `routing_destination_names` 同索引集。`routing-status` 是宿
        // 主只写的运行态（不在 `ViewState` 里），与 `roll-edit-status` 同口径 ——
        // 不在这里登记。
        registry.add(
            "routing-graph",
            ElementKind::Region,
            "console/routing_graph.slint",
            "路由图",
            false,
        );
        for (node_index, node) in view.routing_nodes.iter().enumerate() {
            registry.add(
                &format!("routing-node-{node_index}-row"),
                ElementKind::ListItem,
                "console/routing_graph.slint",
                &node.label(),
                false,
            );
        }
        for (edge_index, edge) in view.routing_edges.iter().enumerate() {
            registry.add(
                &format!("routing-{edge_index}-row"),
                ElementKind::ListItem,
                "console/routing_graph.slint",
                &edge.label(),
                false,
            );
            registry.add(
                &format!("routing-{edge_index}-disconnect-button"),
                ElementKind::Button,
                "console/routing_graph.slint",
                &format!("断开 {}", edge.label()),
                false,
            );
            // 侧链边不在路由图里改目标（界面不画按钮，桥 planner 也会拒）。
            if edge.kind_code() != "sidechain" {
                registry.add(
                    &format!("routing-{edge_index}-rewire-button"),
                    ElementKind::Button,
                    "console/routing_graph.slint",
                    &format!("改目标 {}", edge.label()),
                    false,
                );
            }
        }
        for (dest_index, dest_name) in view.routing_destination_names.iter().enumerate() {
            registry.add(
                &format!("routing-rewire-dest-{dest_index}-button"),
                ElementKind::Button,
                "console/routing_graph.slint",
                &format!("改到 {dest_name}"),
                false,
            );
            registry.add(
                &format!("routing-dest-{dest_index}-output-button"),
                ElementKind::Button,
                "console/routing_graph.slint",
                &format!("设为输出 {dest_name}"),
                false,
            );
            registry.add(
                &format!("routing-dest-{dest_index}-send-button"),
                ElementKind::Button,
                "console/routing_graph.slint",
                &format!("添加发送 {dest_name}"),
                false,
            );
        }
        // `routing-status` 是宿主只写的运行态（文本随每次手势变）；注册表只登记
        // 它的静态名（与 `send-create-reason` 同口径：空串不登记，取一句说明）。
        // 方向 2 要求 .slint 里的每个 accessible-id 都有注册表成员 ——
        // `roll-edit-status` 没有 accessible-id 所以不用登记，本条有，必须登记。
        registry.add(
            "routing-status",
            ElementKind::Text,
            "console/routing_graph.slint",
            "路由图状态",
            false,
        );

        // ------------------------------------------------------------ 宏面板
        //
        // 入口按钮与设备链**同住** Tab 3 的标题行（无条件声明，只有 `visible` 随
        // 第一段宽度变）⇒ 这里**无条件**登记。行数 / 名字 / 位置全部来自
        // `ViewState::macros`（`TrackV3::macros` 的投影）；零宏时画空态。
        registry.add(
            "macro-open-button",
            ElementKind::Button,
            "console/device_rack.slint",
            &format!("打开宏面板（{} 个宏）", view.macros.len()),
            false,
        );
        registry.add(
            "macro-panel",
            ElementKind::Region,
            "dialogs/macro_panel.slint",
            "宏面板",
            false,
        );
        registry.add(
            "macro-panel-title",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            &format!("宏面板，{}", view.device_track_label),
            false,
        );
        registry.add(
            "macro-panel-close-button",
            ElementKind::Button,
            "dialogs/macro_panel.slint",
            "关闭宏面板",
            false,
        );
        registry.add(
            "macro-panel-export-only",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "仅导出：实时监听尚未执行宏",
            false,
        );
        registry.add(
            "macro-empty-state",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "这条轨没有宏",
            false,
        );
        for (macro_index, row) in view.macros.iter().enumerate() {
            registry.add(
                &format!("macro-{macro_index}-row"),
                ElementKind::ListItem,
                "dialogs/macro_panel.slint",
                &row.label(),
                false,
            );
            registry.add(
                &format!("macro-{macro_index}-name"),
                ElementKind::Text,
                "dialogs/macro_panel.slint",
                &row.name,
                false,
            );
            registry.add(
                &format!("macro-{macro_index}-value"),
                ElementKind::Text,
                "dialogs/macro_panel.slint",
                &row.value_display,
                false,
            );
            registry.add(
                &format!("macro-{macro_index}-slider"),
                ElementKind::Slider,
                "dialogs/macro_panel.slint",
                &format!("{} 位置", row.name),
                false,
            );
            // ⭐ 审计 `T-FIX-88` 项 1：级联去向那一行（只读）。空映射时界面画
            // 「无映射」⇒ 注册表用**同一句**，两侧不会各说一句。
            let summary = row.mapping_summary();
            registry.add(
                &format!("macro-{macro_index}-mappings"),
                ElementKind::Text,
                "dialogs/macro_panel.slint",
                if summary.is_empty() {
                    "无映射"
                } else {
                    &summary
                },
                false,
            );
            // ⭐ T-FIX-257：每条宏的映射编辑入口（打开下面的编辑器）。
            registry.add(
                &format!("macro-{macro_index}-mappings-edit"),
                ElementKind::Button,
                "dialogs/macro_panel.slint",
                "编辑映射",
                false,
            );
        }

        // ⭐ T-FIX-257：映射编辑器（建立 / 改绑 / 删除）。
        //
        // 编辑器默认收起（`mapping-edit-macro = -1`），但 .slint 里的模板
        // **无条件**存在（`if` 与 `for ... in 8 / 12`）⇒ 注册表也**无条件**登记，
        // 与 `bridge::MACRO_MAPPING_EDITOR_ROWS` / `MACRO_MAPPING_CHOICE_ROWS` 同源。
        registry.add(
            "macro-mapping-editor",
            ElementKind::Region,
            "dialogs/macro_panel.slint",
            "映射编辑",
            false,
        );
        registry.add(
            "macro-mapping-editor-title",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "映射编辑",
            false,
        );
        registry.add(
            "macro-mapping-add",
            ElementKind::Button,
            "dialogs/macro_panel.slint",
            "新增映射",
            false,
        );
        registry.add(
            "macro-mapping-close",
            ElementKind::Button,
            "dialogs/macro_panel.slint",
            "关闭映射编辑",
            false,
        );
        registry.add(
            "macro-mapping-status",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "映射编辑状态",
            false,
        );
        registry.add(
            "macro-mapping-picker-title",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "选择映射目标",
            false,
        );
        registry.add(
            "macro-mapping-picker-empty",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            "没有可映射的目标",
            false,
        );
        for mapping_index in 0..crate::bridge::MACRO_MAPPING_EDITOR_ROWS {
            registry.add(
                &format!("macro-mapping-{mapping_index}-target"),
                ElementKind::Button,
                "dialogs/macro_panel.slint",
                "改绑映射目标",
                false,
            );
            registry.add(
                &format!("macro-mapping-{mapping_index}-depth"),
                ElementKind::Text,
                "dialogs/macro_panel.slint",
                "映射深度",
                false,
            );
            registry.add(
                &format!("macro-mapping-{mapping_index}-remove"),
                ElementKind::Button,
                "dialogs/macro_panel.slint",
                "删除映射",
                false,
            );
        }
        for target_index in 0..crate::bridge::MACRO_MAPPING_CHOICE_ROWS {
            registry.add(
                &format!("macro-mapping-target-{target_index}"),
                ElementKind::Button,
                "dialogs/macro_panel.slint",
                "选择映射目标",
                false,
            );
        }

        // ------------------------------------------------------------ 轨 / 路由（⭐ `#160`）
        //
        // 与发送段**同一面板**（`send-strip` 的上半段）。建轨三个按钮 ＋ 删除展示轨；
        // 四者都是**无条件声明**的（只有 `enabled` 随投影变）⇒ 这里**无条件**登记，
        // 否则 `.slint` → 注册表的方向会红（与 `send-create-button` 同一条纪律）。
        // 主总线说明那一行兼作"没有主总线 ⇒ 不能建轨"的逐字原因。
        registry.add(
            "track-routing-panel",
            ElementKind::Region,
            "console/device_rack.slint",
            "轨与路由",
            false,
        );
        registry.add(
            "track-routing-count",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.track_count_label,
            false,
        );
        registry.add(
            "master-bus-label",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.master_bus_label,
            false,
        );
        registry.add(
            "track-create-midi-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "新建 MIDI 轨",
            false,
        );
        registry.add(
            "track-create-audio-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "新建音频轨",
            false,
        );
        registry.add(
            "track-create-aux-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "新建辅助返回轨",
            false,
        );
        registry.add(
            "track-delete-button",
            ElementKind::Button,
            "console/device_rack.slint",
            "删除展示轨",
            false,
        );
        // 与 `send-create-reason` 同款：可用时 `.slint` 里 `visible: false`、文本是空串，
        // 而注册表要求每条都有非空无障碍名 ⇒ 可用时登记一句说明，⛔ 不登记空串。
        let track_delete_reason_label = if view.track_delete_reason.is_empty() {
            "删除展示轨可用（无不可用原因）".to_owned()
        } else {
            view.track_delete_reason.clone()
        };
        registry.add(
            "track-delete-reason",
            ElementKind::Text,
            "console/device_rack.slint",
            &track_delete_reason_label,
            false,
        );

        // ------------------------------------------------------------ 对话框
        registry.add(
            "musical-pr-drawer",
            ElementKind::Region,
            "dialogs/musical_pr_drawer.slint",
            "AI 编曲提案审核抽屉",
            false,
        );
        registry.add(
            "musical-pr-close-button",
            ElementKind::Button,
            "dialogs/musical_pr_drawer.slint",
            "关闭提案抽屉",
            false,
        );
        registry.add(
            "musical-pr-diff-legend",
            ElementKind::Text,
            "dialogs/musical_pr_drawer.slint",
            "视觉差异图例: 新增 / 删除 / 微调",
            false,
        );
        // 空态（零提案时**唯一**出现在抽屉内容区的图元）。注册表的标签就是界面上那句
        // 可见文案 —— 注册表与图元说的是同一句话（`[UI-TEST-001]`）。
        // ⭐ 文案**逐字取自** `crate::proposals` 的常量（⛔ 不手抄）：宿主在无来源的装配
        // 上注入的就是 `NO_SOURCE_REASON`，注册表抄一份就会与那句漂移。
        registry.add(
            "musical-pr-empty-state",
            ElementKind::Text,
            "dialogs/musical_pr_drawer.slint",
            crate::proposals::NO_SOURCE_REASON,
            false,
        );
        // ⛔ 这里**不再有** `for proposal_index in 0..3` 的提案行 —— 那是"注册表凭空发明
        // 三个元素"的实例：抽屉的行由 `for … in root.proposal-kinds` **按数据**画，而数据
        // 来自权威里的 `Domain.proposals`（⛔ 不在工程里，`ViewState` 没有这一族）⇒
        // 由工程投影驱动的注册表**今天**一个成员都造不出来。那两条模板改由
        // `EMPTY_DYNAMIC_TEMPLATES_ALLOWED` 逐条登记理由；"真有一条提案时树里出现
        // `musical-pr-proposal-0-item` 与 `-0-ops`"这件事由运行时探针
        // （`tests/live_ui_mcp.rs` 的 `[pr-rows]`）逐字点名。
        registry.add(
            "musical-pr-accept-button",
            ElementKind::Button,
            "dialogs/musical_pr_drawer.slint",
            "采纳提案 (Shift+Enter)",
            false,
        );
        registry.add(
            "musical-pr-reject-button",
            ElementKind::Button,
            "dialogs/musical_pr_drawer.slint",
            "放弃提案",
            false,
        );
        // 「有提案、但写面亮不起来」那句原因。它**逐字**来自 `src/proposals.rs`，而那里
        // 现在是**三**句（`resolve-reason` 是个读数，不是常数）：没有写来源 ⇒
        // `NO_WRITE_SOURCE_REASON`；有来源但没点选 ⇒ `NO_SELECTION_REASON`；被权威拒过 ⇒
        // 权威原文。注册表这一格填的是**发行形态实际会画的那一句** —— `in-process-mcp` 是
        // 非默认 feature（MUST-GATE-009 的第一道开关），因此默认装配永远落在第一句。
        // 运行时那一句到底是哪句，由 `tests/live_ui_mcp.rs` 的
        // `a_real_proposal_from_the_authority_is_visible_in_the_opened_drawer` 逐字点名
        // （⛔ 不在 `.slint` 里抄，也不在这里抄第二份）。
        registry.add(
            "musical-pr-resolve-unavailable",
            ElementKind::Text,
            "dialogs/musical_pr_drawer.slint",
            crate::proposals::NO_WRITE_SOURCE_REASON,
            false,
        );
        registry.add(
            "undo-tree-modal",
            ElementKind::Region,
            "dialogs/undo_tree_modal.slint",
            "编曲线性撤销历史（提交、回滚、分支切换均未接线）",
            false,
        );
        registry.add(
            "undo-tree-panel",
            ElementKind::Region,
            "dialogs/undo_tree_modal.slint",
            "线性撤销历史面板",
            false,
        );
        for node_index in 0..6 {
            registry.add(
                &format!("undo-tree-node-{node_index}"),
                ElementKind::ListItem,
                "dialogs/undo_tree_modal.slint",
                &format!("撤销历史节点 {node_index}"),
                false,
            );
        }
        // 2026-10-08（诚实性审计）：图谱节点现在是**真实提交链**的投影（宿主
        // `host::apply_undo` 从 `UndoPort::graph()` 写 `undo-node-labels` /
        // `-node-count` / `-node-hidden`）。链条为空时界面画**空态**、比画布长时画
        // **截断报数** —— 两个状态都各自有一个稳定的语义 ID（`[UI-TEST-001]`）。
        // 为什么注册的节点 ID 仍恰好是 `0..6`：画布只放得下 `host::UNDO_TREE_MAX_NODES`
        // （= 6）个节点，所以运行时**不可能**出现第 7 个 `undo-tree-node-*`
        // （`live_control_plane_coverage_matches_the_projected_registry` 的
        // `unknown_at_runtime` 因此仍然为空）。
        registry.add(
            "undo-tree-commit-model-none-note",
            ElementKind::Text,
            "dialogs/undo_tree_modal.slint",
            "提交 / 回滚 / 分支切换未接线 · commitModel: none",
            false,
        );
        registry.add(
            "undo-tree-empty-state",
            ElementKind::Text,
            "dialogs/undo_tree_modal.slint",
            "还没有撤销记录。当前只有线性撤销；版本提交与分支切换未接线。",
            false,
        );
        registry.add(
            "undo-tree-truncation-note",
            ElementKind::Text,
            "dialogs/undo_tree_modal.slint",
            "更早的撤销记录未画出（截断报数）",
            false,
        );
        registry.add(
            "undo-tree-close-button",
            ElementKind::Button,
            "dialogs/undo_tree_modal.slint",
            "关闭时光机",
            false,
        );
        // ADR-0001 D45: 弹窗里**真的执行撤销**的那个按钮。
        // 它的"能不能撤"由宿主从模型读数注入（`host::apply_undo`），因此它不是
        // 自成一体的演示部件 —— 但也不是 `track-*` 那类"每个实体一个 ID"的族。
        registry.add(
            "undo-tree-undo-button",
            ElementKind::Button,
            "dialogs/undo_tree_modal.slint",
            "撤销一步 (Cmd/Ctrl+Z)",
            false,
        );
        // ⭐ [PATCH UI-REDO-01]（2026-11-09）：与「撤销一步」对称的重做按钮。
        // T-FIX-2005492（F-02）：登记名原先刻意不带键位承诺；但按钮文案现已与
        // 菜单对齐、带上快捷键（见 `.slint` 侧），登记名须与文案逐字相同
        // （`d_ui_26` 判据 ⑤）⇒ 一并带上 `Cmd/Ctrl+Shift+Z`。
        registry.add(
            "undo-tree-redo-button",
            ElementKind::Button,
            "dialogs/undo_tree_modal.slint",
            "重做一步 (Cmd/Ctrl+Shift+Z)",
            false,
        );
        // 导出 WAV 选项框：默认关闭（`export-wav-open=false`），因此不进运行时控件树，
        // 也不改任何金帧。打开后宿主把 `module-export-wav-button` 的动作接到这里，
        // 真正的写出仍走 `MainWindow.export-wav` → `export_wav::export_wav_with_sfz_file`。
        // 四个输入框的文本**不在 UI 侧解析**：解析只发生在宿主 `parse_wav_export_options`，
        // 非法值回执 `error=invalid-options` 且不落盘（`[UI-TEST-001]`）。
        registry.add(
            "export-wav-dialog",
            ElementKind::Region,
            "dialogs/export_wav_dialog.slint",
            "导出 WAV 对话框",
            false,
        );
        registry.add(
            "export-wav-panel",
            ElementKind::Region,
            "dialogs/export_wav_dialog.slint",
            "导出 WAV 选项面板",
            false,
        );
        registry.add(
            "export-wav-close-button",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "关闭导出对话框",
            false,
        );
        registry.add(
            "export-wav-path-input",
            ElementKind::TextInput,
            "dialogs/export_wav_dialog.slint",
            "导出目标路径（留空用默认路径）",
            false,
        );
        // ⭐ `T-FIX-57`：可见的「浏览…」按钮 —— 补上 `[PATCH UI-WIRING-01]` 当年
        // 只有 `Ctrl/Cmd+O` 和弦的那条入口（鼠标用户实机找不到）。落点与和弦
        // 同一条 `browse-path` 回调：只填框、⛔ 不导出。
        registry.add(
            "export-wav-adm-dir-input",
            ElementKind::TextInput,
            "dialogs/export_wav_dialog.slint",
            "BW64 ADM 目录（留空不写 ADM 块）",
            false,
        );
        registry.add(
            "export-wav-browse-button",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "浏览输出路径（原生保存对话框，只填框不导出）",
            false,
        );
        // ⭐ `T-FIX-71`：音频设置面板（「设置 → 音频」）的全部静态控件。
        // 设备清单的行是模型生成的（无静态 ID），⛔ 不在此登记 —— 与鼓机
        // 风格行同款：行本身带 accessible-label（设备名）供读屏寻址。
        registry.add(
            "audio-settings-dialog",
            ElementKind::Region,
            "dialogs/audio_settings_dialog.slint",
            "音频设置弹窗（遮罩层）",
            false,
        );
        registry.add(
            "audio-settings-panel",
            ElementKind::Region,
            "dialogs/audio_settings_dialog.slint",
            "音频设置面板（设备选择/状态/测试）",
            false,
        );
        registry.add(
            "audio-output-selector",
            ElementKind::Combobox,
            "dialogs/audio_settings_dialog.slint",
            "输出设备选择（第一项 = 系统默认）",
            false,
        );
        registry.add(
            "audio-input-selector",
            ElementKind::Combobox,
            "dialogs/audio_settings_dialog.slint",
            "输入设备选择（第一项 = 系统默认）",
            false,
        );
        // ⭐ `T-FIX-2005100`：缓冲大小选择器（档位 64/128/256/512/1024/2048 帧）。
        registry.add(
            "audio-buffer-size-label",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "缓冲大小标签",
            false,
        );
        registry.add(
            "audio-buffer-size-selector",
            ElementKind::Combobox,
            "dialogs/audio_settings_dialog.slint",
            "缓冲大小选择（档位 64/128/256/512/1024/2048 帧）",
            false,
        );
        // ⭐ `T-FIX-2005424`：采样率读数 + 不一致提示 + 切换入口
        // （工程率/设备实际率并列；不一致时点名两侧数值；设备支持切换
        // 才给选择器，否则写明不支持）。
        registry.add(
            "audio-sample-rate-label",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "采样率标签",
            false,
        );
        registry.add(
            "audio-sample-rate-selector",
            ElementKind::Combobox,
            "dialogs/audio_settings_dialog.slint",
            "采样率选择（首项 = 跟随工程，其后为设备支持的标准率）",
            false,
        );
        registry.add(
            "audio-sample-rate-text",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "工程/设备采样率读数（宿主供数）",
            false,
        );
        registry.add(
            "audio-sample-rate-notice",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "采样率不一致提示（一致时为空）",
            false,
        );
        registry.add(
            "audio-sample-rate-unsupported",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "设备不支持切换采样率文案（可切换时为空）",
            false,
        );
        registry.add(
            "audio-device-status",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "当前实际打开的输出设备状态行（宿主供数）",
            false,
        );
        registry.add(
            "audio-input-level-text",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "输入电平读数（dB，面板打开期间由临时输入流喂）",
            false,
        );
        // ⭐ `T-FIX-2005371`（输入监听 A）：常驻监听条的四个可寻址节点。
        registry.add(
            "input-monitor-toggle",
            ElementKind::Button,
            "input_monitor_bar.slint",
            "输入监听开关",
            false,
        );
        registry.add(
            "input-monitor-retry",
            ElementKind::Button,
            "input_monitor_bar.slint",
            "输入设备失败后的重新探测入口",
            false,
        );
        registry.add(
            "input-monitor-level-text",
            ElementKind::Text,
            "input_monitor_bar.slint",
            "常驻输入监听电平读数",
            false,
        );
        registry.add(
            "input-monitor-status",
            ElementKind::Text,
            "input_monitor_bar.slint",
            "输入监听状态（开关/未 Arm/设备失败/引擎未接）",
            false,
        );
        // ⭐ `T-FIX-153`：标签与读数拆成两行（原来同一行长错误会重叠），
        // 标签与说明行各给语义 ID 供运行时几何判据寻址。
        registry.add(
            "audio-input-level-label",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "输入电平标签（T-FIX-153：与读数分行，不再重叠）",
            false,
        );
        // ⭐ T-FIX-2005295：输入延迟手填（毫秒；空串 = 未测量）。
        registry.add(
            "audio-input-latency-label",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "输入延迟手填标签（毫秒）",
            false,
        );
        registry.add(
            "audio-input-latency-field",
            ElementKind::TextInput,
            "dialogs/audio_settings_dialog.slint",
            "输入延迟手填框（毫秒；空串 = 未测量，录音时响亮提示未补偿）",
            false,
        );
        registry.add(
            "audio-settings-explainer",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "音频设置说明行（T-FIX-153：加高到 84px，长文案不再被裁）",
            false,
        );
        registry.add(
            "audio-test-tone-button",
            ElementKind::Button,
            "dialogs/audio_settings_dialog.slint",
            "在所选输出设备上播放测试音（1 kHz / −12 dBFS / 约 1 秒）",
            false,
        );
        registry.add(
            "audio-refresh-devices-button",
            ElementKind::Button,
            "dialogs/audio_settings_dialog.slint",
            "重新枚举音频设备",
            false,
        );
        registry.add(
            "audio-settings-close-button",
            ElementKind::Button,
            "dialogs/audio_settings_dialog.slint",
            "关闭音频设置面板",
            false,
        );
        for (id, kind, label) in [
            (
                "midi-input-settings-dialog",
                ElementKind::Region,
                "MIDI 输入设置",
            ),
            (
                "midi-input-settings-status",
                ElementKind::Text,
                "MIDI 输入状态",
            ),
            ("midi-input-refresh", ElementKind::Button, "刷新 MIDI 设备"),
            ("midi-input-disable", ElementKind::Button, "停用 MIDI 输入"),
            ("midi-learn-title", ElementKind::Text, "MIDI 学习"),
            ("midi-learn-volume", ElementKind::Button, "学习选中轨音量"),
            ("midi-learn-pan", ElementKind::Button, "学习选中轨声相"),
            (
                "midi-input-settings-close",
                ElementKind::Button,
                "关闭 MIDI 输入设置",
            ),
        ] {
            registry.add(
                id,
                kind,
                "dialogs/midi_input_settings_dialog.slint",
                label,
                false,
            );
        }
        // MIDI output settings (T-FIX-2012328): same five ids, own dialog file.
        for (id, kind, label) in [
            (
                "midi-output-settings-dialog",
                ElementKind::Region,
                "MIDI 输出设置",
            ),
            (
                "midi-output-settings-status",
                ElementKind::Text,
                "MIDI 输出状态",
            ),
            ("midi-output-refresh", ElementKind::Button, "刷新 MIDI 设备"),
            ("midi-output-disable", ElementKind::Button, "停用 MIDI 输出"),
            (
                "midi-output-settings-close",
                ElementKind::Button,
                "关闭 MIDI 输出设置",
            ),
        ] {
            registry.add(
                id,
                kind,
                "dialogs/midi_output_settings_dialog.slint",
                label,
                false,
            );
        }
        // ⭐ T-FIX-2005443：采样率 / 位深由自由文本改为选择器；格式选择注册为新按钮。
        registry.add(
            "export-wav-format-wav",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "WAV",
            false,
        );
        registry.add(
            "export-wav-format-bw64",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "BW64",
            false,
        );
        registry.add(
            "export-wav-sample-rate-input",
            ElementKind::Combobox,
            "dialogs/export_wav_dialog.slint",
            "采样率（auto / 44100 / 48000 / 96000）",
            false,
        );
        registry.add(
            "export-wav-bit-depth-input",
            ElementKind::Combobox,
            "dialogs/export_wav_dialog.slint",
            "位深（16 / 24 / 32f）",
            false,
        );
        registry.add(
            "export-wav-seconds-input",
            ElementKind::TextInput,
            "dialogs/export_wav_dialog.slint",
            "导出时长（秒，留空用后端默认）",
            false,
        );
        // ⭐ `D-EX-1`：母线限制器开关。能力（`WavExportOptions.limiter`）早就有，
        // CLI `--limiter` 与 MCP `yeban_render` 的 `limiter` 都能开，缺的是 GUI 这条路
        // 到不了它 ⇒ 本条登记补的就是这一个可寻址落点。它是**布尔量**，
        // ⛔ 不经上面那四个文本框的解析口径（宿主在 `resolve()` 之后直接赋值）。
        registry.add(
            "export-wav-limiter-switch",
            ElementKind::Switch,
            "dialogs/export_wav_dialog.slint",
            "母线限制器（仅本次导出，不进工程）",
            false,
        );
        // ⭐ `T-FIX-1138`：导出范围三钮（全曲 / 当前循环 / 当前选中片段）。
        // 范围事实源全部来自既有 view-state；无对应范围时按钮置灰，宿主仍会二次拒绝。
        for (id, label) in [
            ("export-wav-range-all", "导出范围：全曲"),
            ("export-wav-range-cycle", "导出范围：当前循环区间"),
            ("export-wav-range-selection", "导出范围：当前选中片段"),
        ] {
            registry.add(
                id,
                ElementKind::Button,
                "dialogs/export_wav_dialog.slint",
                label,
                false,
            );
        }
        // ⭐ `T-FIX-2006155`：声道二选一（单声道 / 立体声）。与范围三钮同款按钮
        // 形态；事实源是对话框的 `channels` 属性（"1" / "2"，缺省 "2" 立体声）。
        for (id, label) in [
            ("export-wav-channels-mono", "声道：单声道"),
            ("export-wav-channels-stereo", "声道：立体声"),
        ] {
            registry.add(
                id,
                ElementKind::Button,
                "dialogs/export_wav_dialog.slint",
                label,
                false,
            );
        }
        registry.add(
            "export-wav-range-readout",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "当前导出范围读数（宿主推导）",
            false,
        );
        registry.add(
            "export-wav-preflight",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "导出前真峰值预检 / 自动限制器读数",
            false,
        );
        registry.add(
            "export-wav-result",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "导出结果：路径 / 范围 / 真峰值 / LUFS / 参数（采样率 / 位深 / 声道 / 帧数）",
            false,
        );
        registry.add(
            "export-wav-open-folder-button",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "打开最近一次成功导出的输出目录",
            false,
        );
        registry.add(
            "export-wav-options-note",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "选项说明：留空或 auto 采用后端默认；非法值不落盘",
            false,
        );
        registry.add(
            "export-wav-progress",
            ElementKind::Text,
            "dialogs/export_wav_dialog.slint",
            "WAV 导出百分比（导出中且总量已知时显示 N%，否则不创建该节点）",
            false,
        );
        registry.add(
            "export-wav-run-button",
            ElementKind::Button,
            "dialogs/export_wav_dialog.slint",
            "按当前选项导出 WAV",
            false,
        );
        // 帮助系统（`line/onboarding-help`）：帮助菜单四入口的落点，全部默认关闭 ⇒
        // 不进运行时控件树，也不改任何金帧。章节按钮与课程开始按钮是**数据驱动**的
        // 动态 ID：章节以 `manual::CHAPTERS` 为准、课程以 `lessons::catalog()` 为准，
        // ⛔ 不在这里手抄第二份清单。
        registry.add(
            "help-manual-dialog",
            ElementKind::Region,
            "dialogs/help_manual.slint",
            "用户手册对话框",
            false,
        );
        registry.add(
            "help-manual-panel",
            ElementKind::Region,
            "dialogs/help_manual.slint",
            "用户手册面板",
            false,
        );
        for (index, chapter) in crate::manual::CHAPTERS.iter().enumerate() {
            registry.add(
                &format!("help-manual-chapter-{index}"),
                ElementKind::Button,
                "dialogs/help_manual.slint",
                chapter.title,
                false,
            );
        }
        registry.add(
            "help-manual-close-button",
            ElementKind::Button,
            "dialogs/help_manual.slint",
            "关闭用户手册",
            false,
        );
        registry.add(
            "help-shortcuts-dialog",
            ElementKind::Region,
            "dialogs/help_shortcuts.slint",
            "快捷键速查对话框",
            false,
        );
        registry.add(
            "help-shortcuts-panel",
            ElementKind::Region,
            "dialogs/help_shortcuts.slint",
            "快捷键速查面板",
            false,
        );
        registry.add(
            "help-shortcuts-close-button",
            ElementKind::Button,
            "dialogs/help_shortcuts.slint",
            "关闭快捷键速查",
            false,
        );
        registry.add(
            "onboarding-overlay",
            ElementKind::Region,
            "dialogs/onboarding_overlay.slint",
            "新手引导",
            false,
        );
        registry.add(
            "onboarding-card",
            ElementKind::Region,
            "dialogs/onboarding_overlay.slint",
            "新手引导卡片",
            false,
        );
        registry.add(
            "onboarding-next-button",
            ElementKind::Button,
            "dialogs/onboarding_overlay.slint",
            "引导下一步",
            false,
        );
        registry.add(
            "onboarding-back-button",
            ElementKind::Button,
            "dialogs/onboarding_overlay.slint",
            "引导上一步",
            false,
        );
        registry.add(
            "onboarding-skip-button",
            ElementKind::Button,
            "dialogs/onboarding_overlay.slint",
            "跳过引导",
            false,
        );
        registry.add(
            "onboarding-dismiss-button",
            ElementKind::Button,
            "dialogs/onboarding_overlay.slint",
            "不再显示引导",
            false,
        );
        registry.add(
            "lessons-drawer",
            ElementKind::Region,
            "dialogs/lessons_drawer.slint",
            "教学课程抽屉",
            false,
        );
        registry.add(
            "lessons-close-button",
            ElementKind::Button,
            "dialogs/lessons_drawer.slint",
            "关闭教学课程",
            false,
        );
        // 课程行登记名 ⛔ 不带课程标题：`registry_follows_the_projected_project` 判据
        // 禁止任何登记标签出现演示夹具的轨道名（`鼓`），而鼓轨课标题里正有这个字 ——
        // 标题是课程数据、不进注册表标签，行本身的语义由 ID 承载。
        for lesson in crate::lessons::catalog() {
            registry.add(
                &format!("lesson-row-{}", lesson.id),
                ElementKind::Button,
                "dialogs/lessons_drawer.slint",
                "教学课程行",
                false,
            );
        }
        registry.add(
            "lesson-step-progress",
            ElementKind::Text,
            "dialogs/lessons_drawer.slint",
            "实测进度",
            false,
        );
        registry.add(
            "lesson-feedback",
            ElementKind::Text,
            "dialogs/lessons_drawer.slint",
            "检查反馈",
            false,
        );
        registry.add(
            "lesson-check-step-button",
            ElementKind::Button,
            "dialogs/lessons_drawer.slint",
            "完成本步（检查）",
            false,
        );
        registry.add(
            "lesson-exit-button",
            ElementKind::Button,
            "dialogs/lessons_drawer.slint",
            "退出课程",
            false,
        );
        // 人性化 / 量化选项框：默认关闭（`humanize-open=false`），因此不进运行时控件树，
        // 也不改任何金帧。打开后宿主把卷帘右键菜单的两项接到这里，真正的提交仍走
        // `MainWindow.apply-humanize` / `apply-quantize` → `host::wire_humanize_dialog`。
        // 五个输入框的文本**不在 UI 侧解析**：解析只发生在宿主，非法值写进 `humanize-error`
        // 且不落盘、不提交。种子是**基础种子**（缺省 = 工程 `rng_seed`），⛔ 不加每轨种子输入。
        registry.add(
            "humanize-dialog",
            ElementKind::Region,
            "dialogs/humanize_dialog.slint",
            "人性化 / 量化对话框",
            false,
        );
        registry.add(
            "humanize-panel",
            ElementKind::Region,
            "dialogs/humanize_dialog.slint",
            "人性化 / 量化选项面板",
            false,
        );
        registry.add(
            "humanize-close-button",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "关闭人性化 / 量化对话框",
            false,
        );
        registry.add(
            "humanize-time-input",
            ElementKind::TextInput,
            "dialogs/humanize_dialog.slint",
            "时值抖动量（ticks，非负整数）",
            false,
        );
        registry.add(
            "humanize-velocity-input",
            ElementKind::TextInput,
            "dialogs/humanize_dialog.slint",
            "力度抖动量（0..=127）",
            false,
        );
        registry.add(
            "humanize-seed-input",
            ElementKind::TextInput,
            "dialogs/humanize_dialog.slint",
            "基础种子（缺省工程种子，可显式改）",
            false,
        );
        registry.add(
            "quantize-grid-selector",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "量化网格音符值（1/1..1/64）",
            false,
        );
        registry.add(
            "quantize-grid-mode",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "量化网格修饰（均分 / 附点 / 三连音）",
            false,
        );
        for (index, label) in ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"]
            .into_iter()
            .enumerate()
        {
            registry.add(
                &format!("quantize-grid-note-{index}"),
                ElementKind::Button,
                "dialogs/humanize_dialog.slint",
                &format!("量化网格音符值 {label}"),
                false,
            );
        }
        registry.add(
            "quantize-swing-input",
            ElementKind::TextInput,
            "dialogs/humanize_dialog.slint",
            "量化摇摆（0..=100%）",
            false,
        );
        registry.add(
            "quantize-strength-input",
            ElementKind::TextInput,
            "dialogs/humanize_dialog.slint",
            "量化强度（0..=100%，100% = 完全贴格）",
            false,
        );
        registry.add(
            "humanize-apply-button",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "应用人性化",
            false,
        );
        registry.add(
            "quantize-apply-button",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "应用量化",
            false,
        );
        registry.add(
            "clear-micro-timing-button",
            ElementKind::Button,
            "dialogs/humanize_dialog.slint",
            "清除微时值（T-FIX-675）",
            false,
        );
        registry.add(
            "humanize-error-line",
            ElementKind::Text,
            "dialogs/humanize_dialog.slint",
            "人性化 / 量化失败原因（空 = 无失败）",
            false,
        );
        registry.add(
            "humanize-note-line",
            ElementKind::Text,
            "dialogs/humanize_dialog.slint",
            "基础种子说明：同一基础种子在不同片段上产出相同的抖动序列；按轨派生由引擎接上",
            false,
        );
        // 鼓机生成对话框（line/drum-machine-p1）：默认关闭（`drum-gen-open=false`），
        // 因此不进运行时控件树、不改任何金帧。打开后宿主把「编辑」菜单的
        // 「鼓机生成 (Drums)...」接到这里，提交走 `MainWindow.apply-drum-gen`
        // → `host::wire_drum_gen_dialog` → `bridge::drum_gen_ops`。五格文本
        // **不在 UI 侧解析**：解析只发生在宿主，非法值写进 `drum-gen-error`
        // 且不提交半成品。
        registry.add(
            "drum-gen-dialog",
            ElementKind::Region,
            "dialogs/drum_gen_dialog.slint",
            "鼓机生成对话框",
            false,
        );
        registry.add(
            "drum-gen-panel",
            ElementKind::Region,
            "dialogs/drum_gen_dialog.slint",
            "鼓机生成面板",
            false,
        );
        registry.add(
            "drum-gen-close-button",
            ElementKind::Button,
            "dialogs/drum_gen_dialog.slint",
            "关闭鼓机生成对话框",
            false,
        );
        // 风格行族是**有界**的：行数 = 出厂预置数（宿主从
        // `yeban_theory::factory_drum_styles()` 投影，一行不多），注册范围
        // 与数据上限同源（与 `template-row-*` 同一条纪律）。
        for style_index in 0..yeban_theory::factory_drum_style_ids().len() {
            registry.add(
                &format!("drum-gen-style-{style_index}"),
                ElementKind::Button,
                "dialogs/drum_gen_dialog.slint",
                &format!("鼓机风格第 {style_index} 行（出厂预置顺序）"),
                false,
            );
        }
        for loop_index in 0..yeban_theory::DrumLoopRole::ALL.len() {
            registry.add(
                &format!("drum-gen-loop-{loop_index}"),
                ElementKind::Button,
                "dialogs/drum_gen_dialog.slint",
                &format!("鼓机风格第 {loop_index} 行（出厂预置顺序）"),
                false,
            );
        }
        // 鼓机步进网格（T-FIX-2005427）：隐藏模态，默认关闭 ⇒ 金帧不变。
        // 网格行/步格由宿主按生成 loop 的 MIDI 片段投影，行数随预置道数变化，
        // 具体 `drum-step-<key>-<step>` 只在打开面板后存在；静态 ID 如下。
        for (id, kind, label) in [
            (
                "drum-pattern-dialog",
                ElementKind::Region,
                "鼓机步进网格对话框",
            ),
            (
                "drum-pattern-panel",
                ElementKind::Region,
                "鼓机步进网格面板",
            ),
            (
                "drum-pattern-close-button",
                ElementKind::Button,
                "关闭鼓机步进网格",
            ),
            (
                "drum-pattern-summary",
                ElementKind::Text,
                "步进网格当前风格 / 乐句摘要",
            ),
            ("drum-pattern-bar-prev", ElementKind::Button, "上一小节"),
            ("drum-pattern-bar-next", ElementKind::Button, "下一小节"),
            (
                "drum-pattern-bar-label",
                ElementKind::Text,
                "当前小节 / 总小节",
            ),
            (
                "drum-pattern-length-dec",
                ElementKind::Button,
                "缩短 pattern 长度",
            ),
            (
                "drum-pattern-length-inc",
                ElementKind::Button,
                "延长 pattern 长度",
            ),
            (
                "drum-pattern-length-value",
                ElementKind::Text,
                "pattern 长度（小节）",
            ),
            (
                "drum-pattern-empty-line",
                ElementKind::Text,
                "尚未生成 loop 时的网格空态",
            ),
            (
                "drum-pattern-receipt-line",
                ElementKind::Text,
                "步进编辑回执",
            ),
            (
                "drum-pattern-error-line",
                ElementKind::Text,
                "步进编辑失败原因",
            ),
        ] {
            registry.add(id, kind, "dialogs/drum_pattern_dialog.slint", label, false);
        }
        // 打开按钮住在生成对话框文件，单独改正出处。
        registry.add(
            "drum-gen-open-pattern-button",
            ElementKind::Button,
            "dialogs/drum_gen_dialog.slint",
            "打开步进网格",
            false,
        );
        registry.add(
            "status-bar-marquee-hint",
            ElementKind::Text,
            "status_bar.slint",
            "状态栏框选提示",
            false,
        );
        registry.add(
            "sfz-load-report-panel",
            ElementKind::Text,
            "left_panel.slint",
            "SFZ 装载报告面板（警告与缺口明细）",
            false,
        );
        registry.add(
            "module-sfz-details-toggle",
            ElementKind::Button,
            "app.slint",
            "SFZ 装载详情展开开关",
            false,
        );
        registry.add(
            "module-sfz-details-close",
            ElementKind::Button,
            "app.slint",
            "SFZ 装载详情关闭按钮",
            false,
        );
        registry.add(
            "drum-gen-complexity-knob",
            ElementKind::Slider,
            "dialogs/drum_gen_dialog.slint",
            "复杂度大旋钮（0..=100，与 drum-gen-complexity-input 双向同步）",
            false,
        );
        registry.add(
            "drum-gen-intensity-knob",
            ElementKind::Slider,
            "dialogs/drum_gen_dialog.slint",
            "强度大旋钮（0..=100，与 drum-gen-intensity-input 双向同步）",
            false,
        );
        registry.add(
            "drum-gen-swing-knob",
            ElementKind::Slider,
            "dialogs/drum_gen_dialog.slint",
            "摇摆大旋钮（500..=700，与 drum-gen-swing-input 双向同步）",
            false,
        );
        registry.add(
            "drum-gen-bars-knob",
            ElementKind::Slider,
            "dialogs/drum_gen_dialog.slint",
            "小节数大旋钮（1..=16，与 drum-gen-bars-input 双向同步）",
            false,
        );
        registry.add(
            "drum-gen-complexity-input",
            ElementKind::TextInput,
            "dialogs/drum_gen_dialog.slint",
            "复杂度（0..=100，决定音符密度与鬼音）",
            false,
        );
        registry.add(
            "drum-gen-intensity-input",
            ElementKind::TextInput,
            "dialogs/drum_gen_dialog.slint",
            "强度（0..=100，决定力度层级）",
            false,
        );
        registry.add(
            "drum-gen-swing-input",
            ElementKind::TextInput,
            "dialogs/drum_gen_dialog.slint",
            "摇摆（千分比 500..=700，选风格时播种为该风格定值）",
            false,
        );
        registry.add(
            "drum-gen-bars-input",
            ElementKind::TextInput,
            "dialogs/drum_gen_dialog.slint",
            "小节数（1..=16）",
            false,
        );
        registry.add(
            "drum-gen-seed-input",
            ElementKind::TextInput,
            "dialogs/drum_gen_dialog.slint",
            "基础种子（缺省工程种子；同种子同参数逐字节可复现）",
            false,
        );
        registry.add(
            "drum-gen-note-line",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "可复现说明：同一种子与参数两次生成，片段逐字节一致",
            false,
        );
        registry.add(
            "drum-gen-fill-toggle",
            ElementKind::Button,
            "dialogs/drum_gen_dialog.slint",
            "末小节填充开关（开 = 最后一小节换风格填充型）",
            false,
        );
        registry.add(
            "drum-gen-target-line",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "生成目标轨道（当前 MIDI 轨或新建鼓轨，宿主写明）",
            false,
        );
        registry.add(
            "drum-gen-selected-summary",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "已选鼓风格摘要",
            false,
        );
        registry.add(
            "drum-gen-apply-button",
            ElementKind::Button,
            "dialogs/drum_gen_dialog.slint",
            "生成鼓型片段",
            false,
        );
        registry.add(
            "drum-gen-error-line",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "鼓机生成失败原因（空 = 无失败）",
            false,
        );
        registry.add(
            "drum-gen-kit-note",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "原声鼓组采样库提示（空 = 电子风格或采样已齐）",
            false,
        );
        registry.add(
            "drum-gen-receipt-line",
            ElementKind::Text,
            "dialogs/drum_gen_dialog.slint",
            "鼓型生成成功回执（含所选风格与乐句角色；空 = 尚未生成）",
            false,
        );
        // 工程模板选择器（从模板新建）：默认关闭（`template-chooser-open=false`），
        // 因此不进运行时控件树、不改任何金帧。行模型由宿主从
        // `templates::build_chooser_rows` 写入（分组标题 + 条目同列），界面不自己分组。
        registry.add(
            "template-chooser-dialog",
            ElementKind::Region,
            "dialogs/template_chooser.slint",
            "从模板新建选择器",
            false,
        );
        registry.add(
            "template-chooser-panel",
            ElementKind::Region,
            "dialogs/template_chooser.slint",
            "模板列表面板",
            false,
        );
        registry.add(
            "template-chooser-close-button",
            ElementKind::Button,
            "dialogs/template_chooser.slint",
            "关闭模板选择器",
            false,
        );
        registry.add(
            "template-chooser-list",
            ElementKind::List,
            "dialogs/template_chooser.slint",
            "模板分组列表（工厂 / 我的 → 曲风 → 子曲风 → 模板名）",
            false,
        );
        registry.add(
            "template-chooser-search-field",
            ElementKind::TextInput,
            "dialogs/template_chooser.slint",
            "模板选择器搜索框（按来源 / 曲风 / 子曲风 / 模板名过滤）",
            false,
        );
        // 行族**无界**（T-FIX-293）：宿主把全部行写进模型，界面用 `Flickable`
        // 纵向滚动到达任意一行，`hidden_rows` 恒为 0。注册表只枚举前
        // `TEMPLATE_CHOOSER_MAX_ROWS` 个行 id 作为该族的**代表窗口** ——
        // 覆盖判据按 `.slint` 的 `"template-row-" + row-index` 模板匹配，
        // 与窗口大小无关；运行时第 65 行起与前 64 行共享同一模板、同一
        // `kind` 与同一 `accessible-action-default` 落点。⛔ 残留缺口（登记在
        // T-FIX-293 回执）：若将来有判据对打开的、超过 64 行的选择器做运行
        // 时 `coverage_against` 断言，第 65 行起会报 `unknown_at_runtime` ——
        // 今天没有这样的判据。
        for row_index in 0..crate::templates::TEMPLATE_CHOOSER_MAX_ROWS {
            registry.add(
                &format!("template-row-{row_index}"),
                ElementKind::ListItem,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行"),
                false,
            );
            // T-FIX-2005644 / 审计 198 F3：用户模板行内的改名 / 删除入口。
            // 与行族同一条纪律：只枚举代表窗口；工厂模板行不渲染这组控件
            // （`manageable` 假 ⇒ 模板实例化时零成员），所以先登记成员、
            // 由运行时条件决定可见性。
            registry.add(
                &format!("template-row-rename-{row_index}"),
                ElementKind::Button,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行改名按钮（仅用户模板）"),
                false,
            );
            registry.add(
                &format!("template-row-rename-field-{row_index}"),
                ElementKind::TextInput,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行新名称输入（仅用户模板）"),
                false,
            );
            registry.add(
                &format!("template-row-rename-confirm-{row_index}"),
                ElementKind::Button,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行确认改名（仅用户模板）"),
                false,
            );
            registry.add(
                &format!("template-row-delete-{row_index}"),
                ElementKind::Button,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行删除按钮（仅用户模板，两次点击确认）"),
                false,
            );
        }
        // 命令面板行（`modals.slint` 的 `"command-palette-" + cmd.id`，命令表写死在该文件）。
        for cmd_id in [
            "file-new",
            "track-add-midi",
            "action-add-track",
            "persona-default",
            "persona-ableton",
            "persona-logic",
            "persona-cubase",
            "toggle-hotspots",
            "toggle-tooltips",
            "tab-stacked",
            "tab-devices",
            "tab-mixer",
            "tab-pianoroll",
            "tab-routing",
        ] {
            registry.add(
                &format!("command-palette-{cmd_id}"),
                ElementKind::ListItem,
                "modals.slint",
                &format!("命令面板命令 {cmd_id}"),
                false,
            );
        }
        registry.add(
            "template-chooser-scan-diagnostic",
            ElementKind::Text,
            "dialogs/template_chooser.slint",
            "模板扫描诊断（根 / 目录 / 条目读取失败）",
            false,
        );
        registry.add(
            "template-chooser-empty-state",
            ElementKind::Text,
            "dialogs/template_chooser.slint",
            "还没有任何模板（空态说明）",
            false,
        );
        registry.add(
            "template-chooser-truncation-note",
            ElementKind::Text,
            "dialogs/template_chooser.slint",
            "未画出的模板行数（如实报数）",
            false,
        );
        // 启动工程选择器（line/startup-chooser）：默认关闭
        // （`startup-chooser-open=false`，仅无 `--open` 的窗口启动由
        // 装配点打开），因此不进运行时控件树、不改任何金帧。行模型与
        // Details 初值由宿主从 `crate::startup_chooser` 写入。
        registry.add(
            "startup-chooser-dialog",
            ElementKind::Region,
            "dialogs/startup_chooser.slint",
            "启动工程选择器",
            false,
        );
        registry.add(
            "startup-chooser-panel",
            ElementKind::Region,
            "dialogs/startup_chooser.slint",
            "启动选择器面板",
            false,
        );
        registry.add(
            "startup-chooser-errors",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "演示读取失败",
            false,
        );
        registry.add(
            "startup-chooser-warnings",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "启动选择器警告",
            false,
        );
        registry.add(
            "startup-chooser-close-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "关闭选择器（保留占位工程）",
            false,
        );
        for (nav_id, nav_desc) in [
            ("startup-nav-new", "分类：新建工程"),
            ("startup-nav-recent", "分类：最近"),
            ("startup-nav-demos", "分类：演示工程"),
            ("startup-nav-factory", "分类：工程模板"),
            ("startup-nav-user", "分类：我的模板"),
        ] {
            registry.add(
                nav_id,
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                nav_desc,
                false,
            );
        }
        registry.add(
            "startup-chooser-list",
            ElementKind::List,
            "dialogs/startup_chooser.slint",
            "启动选择器条目列表（最近 / 演示 / 模板分组）",
            false,
        );
        registry.add(
            "startup-chooser-search-field",
            ElementKind::TextInput,
            "dialogs/startup_chooser.slint",
            "启动选择器搜索框（按当前分类的字段过滤）",
            false,
        );
        registry.add(
            "startup-scan-status",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "启动选择器模板扫描状态文本",
            false,
        );
        // 行族无界（T-FIX-293）：与模板行同口径 —— 注册表只枚举前
        // `CHOOSER_MAX_ROWS` 个行 id 作为该族的**代表窗口**，运行时第 65 行起
        // 与前 64 行共享同一 `.slint` 模板。残留缺口见模板行族的注释。
        for row_index in 0..crate::startup_chooser::CHOOSER_MAX_ROWS {
            registry.add(
                &format!("startup-row-{row_index}"),
                ElementKind::ListItem,
                "dialogs/startup_chooser.slint",
                &format!("启动选择器第 {row_index} 行"),
                false,
            );
        }
        // 演示卡「详情 / 收起」钮与卡内详情展开区（唱片架实验，
        // 只在演示分类的卡片里出现）：与行同界逐号登记。
        for row_index in 0..crate::startup_chooser::CHOOSER_MAX_ROWS {
            registry.add(
                &format!("startup-row-details-{row_index}"),
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                &format!("演示卡第 {row_index} 行的详情展开钮"),
                false,
            );
            registry.add(
                &format!("startup-row-details-panel-{row_index}"),
                ElementKind::Text,
                "dialogs/startup_chooser.slint",
                &format!("演示卡第 {row_index} 行的详情展开区"),
                false,
            );
        }
        // 演示分类视图切换（唱片架 / 堆叠）与堆叠模式的选中
        // 信息块（堆叠实验，只在演示分类里出现）。
        registry.add(
            "startup-demo-view-shelf",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "演示分类视图切换：唱片架",
            false,
        );
        registry.add(
            "startup-demo-view-stack",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "演示分类视图切换：堆叠",
            false,
        );
        for row_index in 0..crate::startup_chooser::CHOOSER_MAX_ROWS {
            registry.add(
                &format!("startup-stack-info-{row_index}"),
                ElementKind::Text,
                "dialogs/startup_chooser.slint",
                &format!("堆叠模式第 {row_index} 行的选中信息块"),
                false,
            );
        }
        registry.add(
            "startup-chooser-empty-state",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "当前分类为空（空态说明）",
            false,
        );
        registry.add(
            "startup-chooser-truncation-note",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "未画出的选择器行数（如实报数）",
            false,
        );
        registry.add(
            "startup-empty-project",
            ElementKind::ListItem,
            "dialogs/startup_chooser.slint",
            "空工程入口（新建工程分类）",
            false,
        );
        registry.add(
            "startup-details-toggle",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "展开 / 收起新建工程详情",
            false,
        );
        registry.add(
            "startup-tempo-input",
            ElementKind::TextInput,
            "dialogs/startup_chooser.slint",
            "新工程速度（BPM）输入",
            false,
        );
        registry.add(
            "startup-tap-tempo-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "点按测速（Tap Tempo）",
            false,
        );
        for step_id in [
            "startup-key-prev-button",
            "startup-key-next-button",
            "startup-time-num-prev-button",
            "startup-time-num-next-button",
            "startup-time-den-prev-button",
            "startup-time-den-next-button",
        ] {
            registry.add(
                step_id,
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "新建工程详情步进按钮",
                false,
            );
        }
        for rate_index in 0..5 {
            registry.add(
                &format!("startup-rate-chip-{rate_index}"),
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                &format!("新工程采样率档位 {rate_index}"),
                false,
            );
        }
        registry.add(
            "startup-open-existing-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "打开已有工程…（文件选择器）",
            false,
        );
        registry.add(
            "startup-cancel-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "关闭选择器（保留占位工程）",
            false,
        );
        registry.add(
            "startup-confirm-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "确认打开 / 创建（主操作）",
            false,
        );
        // ⭐ T-FIX-951：官方 demo 下载条（演示分类且有选中条目时出现）。
        // 四个 id 均由 startup_chooser.slint 的 accessible-id 直接落节点，
        // 类型与 slint 的 accessible-role 同义；不登记会让方向 2 对账变红、
        // 读屏/自动化看不到这条控件。
        registry.add(
            "startup-demo-download-bar",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "演示工程下载条（下什么 / 进度 / 取消 / 失败重试全程可见）",
            false,
        );
        registry.add(
            "startup-demo-download-progress",
            ElementKind::ProgressIndicator,
            "dialogs/startup_chooser.slint",
            "演示工程下载进度（进度文本与值）",
            false,
        );
        // T-ISS：启动器自己的「打开工程」后台加载条（进度 + 取消）。
        registry.add(
            "startup-open-progress-bar",
            ElementKind::ProgressIndicator,
            "dialogs/startup_chooser.slint",
            "打开工程进度（读盘 / 解码 / 核对）",
            false,
        );
        registry.add(
            "startup-open-cancel-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "取消打开工程",
            false,
        );
        // T-FIX-2004182：一键试听按钮已撤销（Wang 2026-12-01 裁决），换成双击未下载
        // 官方 demo 的「先问再下」确认面板；两个按钮与面板本身都要可寻址。
        registry.add(
            "startup-demo-confirm-panel",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "演示工程下载确认面板（下载并打开 / 取消）",
            false,
        );
        registry.add(
            "startup-demo-confirm-download-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "确认下载并打开演示工程",
            false,
        );
        registry.add(
            "startup-demo-confirm-cancel-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "取消演示工程下载确认",
            false,
        );
        registry.add(
            "startup-demo-download-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "下载 / 重试演示工程",
            false,
        );
        registry.add(
            "startup-demo-cancel-download-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "取消演示工程下载",
            false,
        );
        // ⭐ T-FIX-2005006：demo 打开前的音源补装面板。工程已在本机、只差它
        // 引用的内置音源包时出现；失败态多两个按钮（重试 / 手动选择音源）。
        registry.add(
            "startup-demo-sound-panel",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "演示工程音源补装面板（进度 / 取消 / 失败重试）",
            false,
        );
        registry.add(
            "startup-demo-sound-progress",
            ElementKind::ProgressIndicator,
            "dialogs/startup_chooser.slint",
            "演示工程音源下载进度（第几件 / 包名 / 已下字节）",
            false,
        );
        registry.add(
            "startup-demo-sound-error",
            ElementKind::Text,
            "dialogs/startup_chooser.slint",
            "演示工程音源下载失败原因",
            false,
        );
        registry.add(
            "startup-demo-sound-cancel-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "取消演示工程音源下载",
            false,
        );
        registry.add(
            "startup-demo-sound-retry-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "重试演示工程音源下载",
            false,
        );
        registry.add(
            "startup-demo-sound-manual-button",
            ElementKind::Button,
            "dialogs/startup_chooser.slint",
            "手动选择音源（打开工程并进入救援页）",
            false,
        );
        // 另存为模板对话框：默认关闭（`template-save-open=false`），不进默认帧。
        // 三格文本（曲风 / 子曲风 / 模板名）不在 UI 侧校验：校验、落盘、同名
        // 覆盖确认全在宿主（`host::wire_project_templates`）与 `crate::templates`。
        registry.add(
            "save-as-template-dialog",
            ElementKind::Region,
            "dialogs/save_as_template.slint",
            "另存为模板对话框",
            false,
        );
        registry.add(
            "save-as-template-panel",
            ElementKind::Region,
            "dialogs/save_as_template.slint",
            "另存为模板面板",
            false,
        );
        registry.add(
            "save-as-template-close-button",
            ElementKind::Button,
            "dialogs/save_as_template.slint",
            "关闭另存为模板",
            false,
        );
        registry.add(
            "template-style-input",
            ElementKind::TextInput,
            "dialogs/save_as_template.slint",
            "曲风（一级分类，可填新名新建分类）",
            false,
        );
        registry.add(
            "template-substyle-input",
            ElementKind::TextInput,
            "dialogs/save_as_template.slint",
            "子曲风（二级分类，可填新名新建分类）",
            false,
        );
        registry.add(
            "template-name-input",
            ElementKind::TextInput,
            "dialogs/save_as_template.slint",
            "模板名",
            false,
        );
        registry.add(
            "template-save-hint-line",
            ElementKind::Text,
            "dialogs/save_as_template.slint",
            "已有模板分类提示",
            false,
        );
        registry.add(
            "template-save-exists-note",
            ElementKind::Text,
            "dialogs/save_as_template.slint",
            "同名模板已存在提示（再点一次才覆盖）",
            false,
        );
        registry.add(
            "template-save-error-line",
            ElementKind::Text,
            "dialogs/save_as_template.slint",
            "另存为模板失败原因（空 = 无失败）",
            false,
        );
        // 重命名工程对话框（T-FIX-2002067 / 原 T-FIX-1504）：默认关闭（`rename-project-open=false`），
        // 不进默认帧。经 `host::wire_rename_project` 提交 `Op::SetTitle`，只改工程标题不改文件名。
        registry.add(
            "rename-project-dialog",
            ElementKind::Region,
            "dialogs/rename_project_dialog.slint",
            "重命名工程对话框",
            false,
        );
        registry.add(
            "rename-project-panel",
            ElementKind::Region,
            "dialogs/rename_project_dialog.slint",
            "重命名工程面板",
            false,
        );
        registry.add(
            "rename-project-close-button",
            ElementKind::Button,
            "dialogs/rename_project_dialog.slint",
            "关闭重命名工程",
            false,
        );
        registry.add(
            "rename-project-input",
            ElementKind::TextInput,
            "dialogs/rename_project_dialog.slint",
            "工程标题输入框",
            false,
        );
        registry.add(
            "rename-project-error",
            ElementKind::Text,
            "dialogs/rename_project_dialog.slint",
            "重命名工程失败原因（空 = 无失败）",
            false,
        );
        registry.add(
            "rename-project-cancel-button",
            ElementKind::Button,
            "dialogs/rename_project_dialog.slint",
            "取消重命名工程",
            false,
        );
        registry.add(
            "rename-project-confirm-button",
            ElementKind::Button,
            "dialogs/rename_project_dialog.slint",
            "确认重命名工程",
            false,
        );
        // 工程信息对话框（T-FIX-2005986）：默认关闭（`project-info-open=false`），
        // 不进默认帧。经 `host::wire_project_info` 提交 `SetAuthor` / `SetDescription` /
        // `SetTags`，一次 `commit_ops` 包成一个 `Batch` ⇒ 一次撤销回退整张表单。
        registry.add(
            "project-info-dialog",
            ElementKind::Region,
            "dialogs/project_info_dialog.slint",
            "工程信息对话框",
            false,
        );
        registry.add(
            "project-info-panel",
            ElementKind::Region,
            "dialogs/project_info_dialog.slint",
            "工程信息面板",
            false,
        );
        registry.add(
            "project-info-close-button",
            ElementKind::Button,
            "dialogs/project_info_dialog.slint",
            "关闭工程信息",
            false,
        );
        registry.add(
            "project-info-author-input",
            ElementKind::TextInput,
            "dialogs/project_info_dialog.slint",
            "作者输入框",
            false,
        );
        registry.add(
            "project-info-description-input",
            ElementKind::TextInput,
            "dialogs/project_info_dialog.slint",
            "工程描述输入框",
            false,
        );
        registry.add(
            "project-info-tags-input",
            ElementKind::TextInput,
            "dialogs/project_info_dialog.slint",
            "工程标签输入框（每行一个）",
            false,
        );
        registry.add(
            "project-info-error",
            ElementKind::Text,
            "dialogs/project_info_dialog.slint",
            "工程信息保存失败原因（空 = 无失败）",
            false,
        );
        registry.add(
            "project-info-cancel-button",
            ElementKind::Button,
            "dialogs/project_info_dialog.slint",
            "取消工程信息编辑",
            false,
        );
        registry.add(
            "project-info-confirm-button",
            ElementKind::Button,
            "dialogs/project_info_dialog.slint",
            "确认工程信息编辑",
            false,
        );
        registry.add(
            "template-save-button",
            ElementKind::Button,
            "dialogs/save_as_template.slint",
            "存为模板（同名时变覆盖确认）",
            false,
        );
        // 音源管理对话框（`line/sound-library-manager`）：默认关闭
        // （`sound-library-open=false`），因此不进运行时控件树、不改任何
        // 金帧。打开后宿主接线在 `host::wire_sound_library_dialog`：已安装
        // 列表来自采样库根扫描，可下载列表来自 yeban-extras 的目录文件；
        // 行内按钮（删除 / 确认 / 取消 / 下载）的 id 是字面量（⛔ 不带行号
        // 插值），故与静态条目同款登记。
        registry.add(
            "sound-library-dialog",
            ElementKind::Region,
            "dialogs/sound_library_dialog.slint",
            "音源管理对话框",
            false,
        );
        registry.add(
            "sound-library-panel",
            ElementKind::Region,
            "dialogs/sound_library_dialog.slint",
            "音源管理面板",
            false,
        );
        registry.add(
            "sound-library-close-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "关闭音源管理",
            false,
        );
        registry.add(
            "sound-library-status-line",
            ElementKind::Text,
            "dialogs/sound_library_dialog.slint",
            "音源管理状态行（空 = 无消息）",
            false,
        );

        // ------------------------------------------------------ 下坞主控 MONO（T-FIX-215）
        // 与**控制室**共用同一份监听状态：`.slint` 的 `master-mono` 绑到
        // `control-room-mono`，按钮的 `accessible-checked` 就是那个布尔。
        // 空 `.slint` 条件分支（混音台页未激活）时它不在控件树里 —— 这是页的事实，
        // ⛔ 不是"登记了却没实现"（同一注册表里 `plugin-panel-*` 也是同型入口）。
        registry.add(
            "dock-master-mono",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出单声道监听切换 [MONO]",
            false,
        );
        // T-FIX-2005429：主输出静音按钮（工程主总线 mute 的可撤销镜面）。
        registry.add(
            "dock-master-mute",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出静音 (导出不受影响)",
            false,
        );
        // T-FIX-2006362：主输出独奏按钮（工程主总线 solo 的可撤销镜面）。
        registry.add(
            "dock-master-solo",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出独奏",
            false,
        );

        // ------------------------------------------------------ 下坞主视图标签（T-FIX-177）
        // 五个标签是 `tab` 角色，选中态由 `accessible-item-selected` 朗读；
        // 与 `transport.slint` 的视图切换同一套 tab 口径，但这里是下坞五页。
        for (id, label) in [
            ("dock-tab-stacked", "设备堆叠"),
            ("dock-tab-devices", "设备机架"),
            ("dock-tab-mixer", "混音控制台"),
            ("dock-tab-pianoroll", "钢琴卷帘"),
            ("dock-tab-routing", "路由图"),
        ] {
            registry.add(id, ElementKind::Tab, "lower_dock.slint", label, false);
        }

        // ------------------------------------------------------ 插件与 ARA 面板（T-FIX-83）
        // 入口在既有设备机架的本地操作行（`lower_dock.slint`），面板住隐藏模态
        // `dialogs/plugin_panel.slint`；五个动作与 MCP 同语义、同错误原文。
        // 底栏 EQ / 混响同住这一行；它们一直是直连 `insert-eq` / `insert-reverb`，
        // 但没有可访问 id/role，UIA 只能看到一个 Text ⇒ T-FIX-922 补齐语义。
        registry.add(
            "dock-insert-eq-button",
            ElementKind::Button,
            "lower_dock.slint",
            "给当前聚焦轨道插入 EQ",
            false,
        );
        registry.add(
            "dock-insert-reverb-button",
            ElementKind::Button,
            "lower_dock.slint",
            "给当前聚焦轨道插入混响",
            false,
        );
        registry.add(
            "plugin-panel-open-button",
            ElementKind::Button,
            "lower_dock.slint",
            "插件与 ARA：扫描 / 装载 / 绑定 / 查询 / 渲染",
            false,
        );
        registry.add(
            "plugin-panel-empty-open-button",
            ElementKind::Button,
            "lower_dock.slint",
            "空设备链的 + 插件入口",
            false,
        );
        registry.add(
            "plugin-panel-dialog",
            ElementKind::Region,
            "dialogs/plugin_panel.slint",
            "插件与 ARA 面板（隐藏模态）",
            false,
        );
        registry.add(
            "plugin-panel",
            ElementKind::Region,
            "dialogs/plugin_panel.slint",
            "插件与 ARA 面板主体",
            false,
        );
        registry.add(
            "plugin-panel-title",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "插件与 ARA 面板标题",
            false,
        );
        registry.add(
            "plugin-panel-close",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "关闭插件与 ARA 面板",
            false,
        );
        registry.add(
            "plugin-scan-paths",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "插件扫描路径（每行一条）",
            false,
        );
        registry.add(
            "plugin-scan-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "扫描 VST3 插件",
            false,
        );
        registry.add(
            "plugin-scan-status",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "插件扫描状态与计数",
            false,
        );
        registry.add(
            "plugin-jsfx-path",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ysfx JSFX 文件路径（可选，仅 GUI）",
            false,
        );
        registry.add(
            "plugin-jsfx-browse",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "选择 ysfx 的 JSFX 文件",
            false,
        );
        registry.add(
            "plugin-result-line",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "插件装载结果（失败时原文）",
            false,
        );
        registry.add(
            "plugin-selected-path",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "当前选中的插件路径",
            false,
        );
        registry.add(
            "plugin-load-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "装载选中插件到当前轨",
            false,
        );
        registry.add(
            "plugin-load-cancel-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "取消正在装载的插件",
            false,
        );
        registry.add(
            "plugin-load-status",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "插件装载中的进度文案",
            false,
        );
        registry.add(
            "ara-plugin-path",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 插件路径",
            false,
        );
        registry.add(
            "ara-wav-path",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 音频路径",
            false,
        );
        registry.add(
            "ara-tempo",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 速度 BPM",
            false,
        );
        registry.add(
            "ara-loop",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 循环次数",
            false,
        );
        registry.add(
            "ara-muted",
            ElementKind::Switch,
            "dialogs/plugin_panel.slint",
            "ARA 静音",
            false,
        );
        registry.add(
            "ara-bind-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "绑定 ARA 会话",
            false,
        );
        registry.add(
            "ara-bind-cancel-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "取消 ARA 绑定",
            false,
        );
        registry.add(
            "ara-query-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "查询选中 ARA 会话",
            false,
        );
        registry.add(
            "ara-status-line",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "ARA 绑定状态（失败时原文）",
            false,
        );
        registry.add(
            "ara-query-result",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "ARA 查询结果",
            false,
        );
        registry.add(
            "ara-out-path",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 渲染输出路径",
            false,
        );
        registry.add(
            "ara-block-frames",
            ElementKind::TextInput,
            "dialogs/plugin_panel.slint",
            "ARA 渲染块大小",
            false,
        );
        registry.add(
            "ara-render-button",
            ElementKind::Button,
            "dialogs/plugin_panel.slint",
            "渲染选中 ARA 会话",
            false,
        );
        registry.add(
            "ara-render-progress",
            ElementKind::ProgressIndicator,
            "dialogs/plugin_panel.slint",
            "ARA 渲染进度",
            false,
        );
        registry.add(
            "ara-render-result",
            ElementKind::Text,
            "dialogs/plugin_panel.slint",
            "ARA 渲染结果（失败时原文）",
            false,
        );

        // ------------------------------------------------------ 原生预制库面板（T-FIX-117）
        // `ui/dialogs/preset_library.slint` 的 7 个字面量 id。行内「应用到当前轨」
        // （`"preset-apply-" + row-index`）是模板，今天的成员数取决于用户库里已有多少
        // 预制；干净工程上用户库为空 ⇒ 0 行 ⇒ 该模板进
        // `EMPTY_DYNAMIC_TEMPLATES_ALLOWED` 并逐条登记理由（见那张表）。
        registry.add(
            "preset-library-dialog",
            ElementKind::Region,
            "dialogs/preset_library.slint",
            "原生预制库",
            false,
        );
        registry.add(
            "preset-library-panel",
            ElementKind::Region,
            "dialogs/preset_library.slint",
            "原生预制库面板",
            false,
        );
        registry.add(
            "preset-library-close-button",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "关闭原生预制库",
            false,
        );
        registry.add(
            "preset-library-bypass-toggle",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "旁通当前轨预制",
            false,
        );
        registry.add(
            "preset-save-name-input",
            ElementKind::TextInput,
            "dialogs/preset_library.slint",
            "新预制名称",
            false,
        );
        registry.add(
            "preset-save-button",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "另存当前轨为预制",
            false,
        );
        registry.add(
            "preset-save-scope-track",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "整轨快照",
            false,
        );
        registry.add(
            "preset-save-scope-instrument",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "乐器调优",
            false,
        );
        registry.add(
            "preset-library-list",
            ElementKind::List,
            "dialogs/preset_library.slint",
            "预制列表",
            false,
        );
        registry.add(
            "preset-download-sample-library",
            ElementKind::Button,
            "dialogs/preset_library.slint",
            "下载采样库",
            false,
        );
        registry.add(
            "sound-library-retry-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "重试获取下载目录",
            false,
        );
        // ⚠ 与上面那枚**不是同一个控件**：上面重试的是"拉目录"，这枚重试的是
        // "下载某一件音源"（失败后出现，带包 id）。两者同屏可见 ⇒ id 必须分开，
        // 否则运行时控件树又回到 `DuplicateId`（见 docs §8.4.1）。
        registry.add(
            "sound-library-download-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消下载音源",
            false,
        );
        // ⭐ T-FIX-626：扫描在飞时状态行右侧的「取消」—— 与下载取消/重试同槽位、
        // 不同生命周期（scanning 期间出现，收尾即收起）。
        registry.add(
            "sound-library-scan-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消正在进行的音源库扫描",
            false,
        );
        registry.add(
            "sound-library-download-retry-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "下载失败后，再试一次这一件",
            false,
        );
        registry.add(
            "sound-library-delete-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "删除音源库",
            false,
        );
        registry.add(
            "sound-library-delete-confirm-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "确认删除音源库",
            false,
        );
        registry.add(
            "sound-library-delete-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消删除音源库",
            false,
        );
        // SFZ Doctor 三钮（非官方库那一行）：体检入口、确认开始检查、拒绝检查。
        registry.add(
            "sound-library-doctor-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "SFZ 体检（非官方库待检时出现）",
            false,
        );
        registry.add(
            "sound-library-doctor-confirm-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "确认开始 SFZ 体检",
            false,
        );
        registry.add(
            "sound-library-doctor-decline-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "不用了（拒绝 SFZ 体检，不再提示）",
            false,
        );
        // T-FIX-628：取消正在跑的体检（单飞：同一时刻只有一行在跑）。
        registry.add(
            "sound-library-doctor-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消正在跑的 SFZ 体检（只在体检进行中出现）",
            false,
        );
        registry.add(
            "sound-library-download-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "下载音源包",
            false,
        );
        // T-FIX-106：下载行的三个动作 —— 暂停（留断点）/ 继续（从断点续传）/ 取消（清断点）。
        // 只在该行有下载活动时存在 ⇒ `available_at_start = false`。
        registry.add(
            "sound-library-pause-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "暂停下载（保留断点）",
            false,
        );
        registry.add(
            "sound-library-resume-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "继续下载（从断点续传）",
            false,
        );
        registry.add(
            "sound-library-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消下载（删除断点）",
            false,
        );
        // 「用到当前轨」：装好的那一行给的一次点击（面板打开时存在；没有目标轨时仍存在、
        // 点了如实报"先在混音台选一条轨" ⇒ 注册表不按"可用"过滤它）。
        registry.add(
            "sound-library-use-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "用这件音源到当前轨",
            false,
        );
        // 本票新增的两个控件（搜索框 / 一键全下）：同样只在面板打开时存在。
        registry.add(
            "sound-library-search-input",
            ElementKind::TextInput,
            "dialogs/sound_library_dialog.slint",
            "搜索音源输入框",
            false,
        );
        registry.add(
            "sound-library-download-all-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "下载全部内置音源",
            false,
        );
        // 卷帘右键上下文菜单的两项：默认不显示（菜单只在右键按下那一刻弹出），
        // 因此不进运行时控件树、不改任何金帧。点击后只上抛 `humanize-requested` /
        // `quantize-requested`，播种与提交全在宿主。
        registry.add(
            "piano-roll-context-menu-humanize",
            ElementKind::Button,
            "console/piano_roll.slint",
            "卷帘右键菜单：人性化…",
            false,
        );
        registry.add(
            "piano-roll-context-menu-quantize",
            ElementKind::Button,
            "console/piano_roll.slint",
            "卷帘右键菜单：量化…",
            false,
        );
        registry.add(
            "piano-roll-context-menu-channel-up",
            ElementKind::Button,
            "console/piano_roll.slint",
            "卷帘右键菜单：通道 +1",
            false,
        );
        registry.add(
            "piano-roll-context-menu-channel-down",
            ElementKind::Button,
            "console/piano_roll.slint",
            "卷帘右键菜单：通道 -1",
            false,
        );
        // T-FIX-166：编曲区选定轨道头的右键菜单（Logic Pro 轨道头口径）。
        // 与卷帘两项同族：默认不显示（只在轨道头右键按下时弹出），因此不进默认帧；
        // 每一项都只落到**已存在**的操作（删轨 / 录音臂 / 建轨 / 效果槽）。
        for (id, label) in [
            (
                "arrangement-track-context-arm",
                "编曲轨道头右键菜单：录音准备开/关",
            ),
            (
                "arrangement-track-context-rename",
                "编曲轨道头右键菜单：重命名当前选中轨道",
            ),
            (
                "arrangement-track-context-folder-create",
                "编曲轨道头右键菜单：新建文件夹轨并收纳当前轨",
            ),
            (
                "arrangement-track-context-folder-move-in",
                "编曲轨道头右键菜单：移入上方文件夹轨",
            ),
            (
                "arrangement-track-context-folder-move-out",
                "编曲轨道头右键菜单：移出当前文件夹",
            ),
            (
                "arrangement-track-context-delete",
                "编曲轨道头右键菜单：删除当前选中轨道",
            ),
            (
                "arrangement-track-context-add-midi",
                "编曲轨道头右键菜单：新建 MIDI 乐器轨",
            ),
            (
                "arrangement-track-context-add-audio",
                "编曲轨道头右键菜单：新建音频轨",
            ),
            (
                "arrangement-track-context-add-aux",
                "编曲轨道头右键菜单：新建辅助发送轨",
            ),
            (
                "arrangement-track-context-instrument-eq",
                "编曲轨道头右键菜单：插入参量均衡 EQ",
            ),
            (
                "arrangement-track-context-instrument-reverb",
                "编曲轨道头右键菜单：插入空间混响 Reverb",
            ),
            (
                "arrangement-track-context-instrument-compressor",
                "编曲轨道头右键菜单：插入动态压缩 Compressor",
            ),
        ] {
            registry.add(id, ElementKind::Button, "arrangement.slint", label, false);
        }
        // T-FIX-636：编曲区片段右键菜单（split / trim / fade）。与轨道头右键菜单同族：
        // 默认不显示（只在片段右键按下时弹出）；每一项都落到**已存在**的 op 构造函数
        // （切分 / 修剪 / 淡值），拒绝理由逐条上 toast。
        // T-FIX-2006644：同一菜单补删除 / 复制 / 合并，分别落到既有删除构造点、
        // 进程内片段剪贴板与 `Op::MergeClipPlacements` 的 GUI 构造点。
        for (id, label) in [
            (
                "arrangement-clip-context-split",
                "编曲片段右键菜单：切分于播放头",
            ),
            (
                "arrangement-clip-context-delete",
                "编曲片段右键菜单：删除片段",
            ),
            (
                "arrangement-clip-context-copy",
                "编曲片段右键菜单：复制片段",
            ),
            (
                "arrangement-clip-context-merge",
                "编曲片段右键菜单：合并相邻片段",
            ),
            (
                "arrangement-clip-context-trim-start",
                "编曲片段右键菜单：修剪起点至播放头",
            ),
            (
                "arrangement-clip-context-trim-end",
                "编曲片段右键菜单：修剪终点至播放头",
            ),
            (
                "arrangement-clip-context-fade-in-beat",
                "编曲片段右键菜单：淡入 1 拍",
            ),
            (
                "arrangement-clip-context-fade-out-beat",
                "编曲片段右键菜单：淡出 1 拍",
            ),
            (
                "arrangement-clip-context-fade-in-bar",
                "编曲片段右键菜单：淡入 1 小节",
            ),
            (
                "arrangement-clip-context-fade-out-bar",
                "编曲片段右键菜单：淡出 1 小节",
            ),
            (
                "arrangement-clip-context-fade-clear",
                "编曲片段右键菜单：移除淡入淡出",
            ),
            (
                "arrangement-clip-context-normalize-peak",
                "编曲片段右键菜单：峰值归一化（-1 dB）",
            ),
            (
                "arrangement-clip-context-gain-apply",
                "编曲片段右键菜单：应用片段增益",
            ),
        ] {
            registry.add(id, ElementKind::Button, "arrangement.slint", label, false);
        }
        registry.add(
            "arrangement-track-rename-input",
            ElementKind::TextInput,
            "arrangement.slint",
            "编曲轨道头内联重命名输入",
            false,
        );
        // T-FIX-2004668（返工 T-FIX-451）：片段右键菜单与内联改名输入。默认不显示，
        // 只在片段上右键或进入改名态时出现；与轨道改名同族，静态注册供 a11y 对账。
        registry.add(
            "arrangement-clip-context-rename",
            ElementKind::Button,
            "arrangement.slint",
            "编曲片段右键菜单：重命名片段",
            false,
        );
        registry.add(
            "arrangement-clip-rename-input",
            ElementKind::TextInput,
            "arrangement.slint",
            "编曲片段内联重命名输入",
            false,
        );
        // T-FIX-2005576：片段右键菜单里的增益数值输入。
        registry.add(
            "arrangement-clip-gain-input",
            ElementKind::TextInput,
            "arrangement.slint",
            "编曲片段右键菜单：片段增益（dB）输入",
            false,
        );

        registry
    }

    /// 插入一条元数据; 返回被同一个 ID 顶掉的旧值 (正常情况下应为 `None`)。
    pub fn insert(&mut self, meta: ElementMeta) -> Option<ElementMeta> {
        self.entries.insert(meta.id.clone(), meta)
    }

    /// 便捷插入: 由字段直接构造。ID 重复时 panic —— 重复 ID 是编程错误, 不是运行时状况。
    ///
    /// # Panics
    ///
    /// 当 `id` 已存在时 panic。
    pub fn add(
        &mut self,
        id: &str,
        kind: ElementKind,
        component: &'static str,
        label: &str,
        dynamic_region: bool,
    ) {
        let previous = self.insert(ElementMeta {
            id: id.to_owned(),
            kind,
            component,
            label: label.to_owned(),
            dynamic_region,
            known_absent: false,
        });
        assert!(previous.is_none(), "语义元素 ID 重复: {id}");
    }

    /// T-FIX-155：登记一条今天没有活控件的语义 ID（原登记指向死文件）。
    pub fn add_known_absent(
        &mut self,
        id: &str,
        kind: ElementKind,
        label: &str,
        reason: &'static str,
    ) {
        let previous = self.insert(ElementMeta {
            id: id.to_owned(),
            kind,
            component: reason,
            label: label.to_owned(),
            dynamic_region: false,
            known_absent: true,
        });
        debug_assert!(previous.is_none(), "语义 ID 重复登记: {id}");
    }

    /// 按 ID 精确查找。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ElementMeta> {
        self.entries.get(id)
    }

    /// 是否登记了该 ID。
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// 元素总数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 注册表是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按 ID 升序遍历全部元素 (顺序稳定, 因为底层是 `BTreeMap`)。
    pub fn iter(&self) -> impl Iterator<Item = &ElementMeta> + '_ {
        self.entries.values()
    }

    /// 按 ID 升序返回全部语义 ID。
    pub fn ids(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.keys().map(String::as_str)
    }

    /// 返回 ID 以 `prefix` 开头的全部元素 (例如 `"tab-"` 取全部控制台标签)。
    pub fn with_prefix<'a>(
        &'a self,
        prefix: &'a str,
    ) -> impl Iterator<Item = &'a ElementMeta> + 'a {
        self.entries
            .values()
            .filter(move |meta| meta.id.starts_with(prefix))
    }

    /// `[UI-MCP-002]` 全部高频刷新区域 (截图比对前必须按包围盒置黑)。
    pub fn dynamic_regions(&self) -> impl Iterator<Item = &ElementMeta> + '_ {
        self.entries.values().filter(|meta| meta.dynamic_region)
    }

    /// 把注册表导出成稳定的行协议, 供 `--headless --dump-elements` 与 CI 断言消费。
    ///
    /// 格式 (每行一个元素, 字段用空格分隔, 顺序固定):
    /// `element <id> role=<accessible-role> kind=<ElementKind> component=<file> dynamic=<true|false> label=<label>`
    ///
    /// 用行协议而不是 JSON: 本 crate 没有 `serde_json` 依赖, 为了一个调试导出引入
    /// 序列化框架不划算。ID 与文件名保证不含空格, `label` 放在最后一段因此可以含空格。
    #[must_use]
    pub fn dump_lines(&self) -> Vec<String> {
        self.entries
            .values()
            .map(|meta| {
                format!(
                    "element {} role={} kind={:?} component={} dynamic={} label={}",
                    meta.id,
                    meta.kind.accessible_role(),
                    meta.kind,
                    meta.component,
                    meta.dynamic_region,
                    meta.label,
                )
            })
            .collect()
    }
}

/// 校验语义 ID 的**形状**: 由小写/大写字母与数字组成的分段, 用单个 `-` 连接。
///
/// 允许大写是因为 `note-{ulid}-rect` / `clip-{ulid}-header` 里的 ULID 是 Crockford Base32
/// (规范要求大小写不敏感, 我们统一写大写)。
///
/// 拒绝: 空串、前导/尾随 `-`、连续 `--`、空格、下划线、任何非 ASCII 字符。
/// 这条校验是"约定"能被机械检查的前提 —— 否则 `note_01J8…_rect` 这种手滑会静默通过。
#[must_use]
pub fn is_well_formed_id(id: &str) -> bool {
    if id.is_empty() || id.starts_with('-') || id.ends_with('-') || id.contains("--") {
        return false;
    }
    id.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// 已经由 [`crate::bridge`] 的投影驱动的语义 ID 族（前缀）。
///
/// 这份清单把"哪些部件的数据来自工程"从注释变成**可断言的事实**：
/// 判据只允许对这些族做"不得出现演示数据"的负向断言；其余部件
/// （侧栏资源库 / 两个对话框 / 状态栏 / 走带）的静态标签是**已知的未实现项**
/// （见 `docs/ledger/app-binding-notes.md`）—— 对它们做全局断言会假红，
/// 例如侧栏里有 `Sub Bass 低频`。
///
/// ⚠ **设备效果链（任务单 `#157`）为什么不在本表**：它的卡片已经由
/// `ViewState::devices` 驱动，但 `device-` 这个前缀还覆盖 `device-rack`（区域本身）与
/// `device-rack-eq-curve`（占位图）—— 把整个前缀判成"工程驱动"会把两件非数据部件也
/// 卷进负向断言。因此设备卡的"数据来自工程"由 `tests/device_rack_projection.rs` 直接钉住
/// （条目数 / 名字 / 旁通位 / 参数读数四项），而不是加一条过宽的前缀。
///
/// `mixer-` 是 app-mixer 工作线新加的一族：调音台的**通道条**（`track-{i}-*`）本来就在
/// `track-` 族里，但**主控通道条**（`mixer-master-*`）不共享那个前缀 —— 它的名字 / 音量 /
/// 声相 / 静音 / 独奏 / 色标同样来自工程，所以必须有自己的族，否则"主控显示的是不是工程"
/// 就没有机械检查（`ui/console/mixer_console.slint` 的 `mixer-master-strip` 子树）。
pub const MODEL_DRIVEN_FAMILIES: [&str; 10] = [
    "track-",
    "section-",
    "clip-",
    "note-",
    "velocity-",
    "session-track-",
    "scene-",
    "scene-launch-",
    "slot-",
    "mixer-",
];

/// 该语义 ID 是否属于 [`MODEL_DRIVEN_FAMILIES`]（即"应当携带工程数据"的部件）。
#[must_use]
pub fn is_model_driven_family(id: &str) -> bool {
    MODEL_DRIVEN_FAMILIES
        .iter()
        .any(|prefix| id.starts_with(prefix))
}

/// 从 `ui/dialogs/musical_pr_drawer.slint` **删掉的**全部假提案字面量（文案 + 置信度）。
///
/// 逐字抄自本票改动前的 HEAD（`git show <parent>:crates/yeban-app/ui/dialogs/
/// musical_pr_drawer.slint` 的 `:18-25`），当时它们是四条属性的**默认值**，而**没有任何
/// 宿主写者** ⇒ **用户看到的就是这些编造的数据**。
///
/// ⚠ 2026-10-30：数据面**现在有了宿主写者**（`host::apply_proposal_drawer`, 来源
/// `crate::proposals`）⇒ "默认值就是用户看到的"那句话不再成立；本批字面量仍然一条都不
/// 许出现在界面代码里（它们与领域里任何一条真实提案都没有关系）。同一天还删掉了第二
/// 类编造读数 —— `"轨道 i · 小节 i+1"` 那种从**下标**算出来的假数（见
/// `the_proposal_drawer_writes_its_readings_from_one_host_path` 的最后一节）。
///
/// 为什么放在 lib 里而不是测试模块里: 两个测试目标（本文件的单元测试与
/// `tests/live_ui_mcp.rs` 的集成测试）要探**同一批**字符串。写第二份就会漂移 ——
/// 补一条字面量却漏改另一份, 判据就有一半永远绿。
#[doc(hidden)]
pub const DEMO_PROPOSAL_LITERALS: [&str; 6] = [
    "Verse 第 3 小节加入上行贝斯线",
    "Chorus 第 2 拍删除重叠和弦音",
    "Drop 段微调铺底音高 -2 半音",
    "94%",
    "88%",
    "76%",
];

/// 从 `ui/dialogs/undo_tree_modal.slint` **删掉的**全部假历史节点名（逐字）。
///
/// 逐字抄自本次改动前的 HEAD（`git show <parent>:crates/yeban-app/ui/dialogs/
/// undo_tree_modal.slint` 的 `:30`），当时它们是 `node-labels` 属性的**默认值** ——
/// 而**没有任何宿主写者**（`git grep -n 'node-labels'` 只命中语义注册表与测试）
/// ⇒ 用户打开时光机看到的就是这六个不存在的版本，其中最后一个还声称有一条
/// "AI 提案"版本。
///
/// 为什么放在 lib 里而不是测试模块里：两个测试目标（`tests/undo_tree_honesty.rs`
/// 的文本层探针与 `tests/live_ui_mcp.rs` 的运行时树探针）要探**同一批**字符串。
/// 写第二份就会漂移。
#[doc(hidden)]
pub const DEMO_UNDO_TREE_LITERALS: [&str; 6] = [
    "c0 初始",
    "c1 鼓组",
    "c2 贝斯",
    "c3 铺底",
    "c4 主音",
    "c5 AI 提案",
];

/// 抽屉的**九个**数据面属性（`ui/dialogs/musical_pr_drawer.slint` 自己声明的那一侧）：
/// `.slint` 名 / Slint 生成的 Rust 名（snake_case）配对。
///
/// 判据要同时看两侧的**名称风格** —— 只查一侧会让"换个名字重新注入"漏过去。
///
/// ⭐ 顺序即事实源：下面这张表与 `PROPOSAL_HOST_PROPERTY_NAMES` 按序 **zip 配对**，
/// 因此两处必须同序（`proposal-ids` / `selected-proposal-id` 是 2026-10-31 为
/// 「点选一行 ⇒ 采纳 / 放弃才亮起」加的两格，插在各自相邻的读数旁边）。
#[doc(hidden)]
pub const MUSICAL_PR_PROPERTY_NAMES: [(&str, &str); 9] = [
    ("proposal-count", "proposal_count"),
    ("proposal-ids", "proposal_ids"),
    ("proposal-kinds", "proposal_kinds"),
    ("proposal-titles", "proposal_titles"),
    ("proposal-op-counts", "proposal_op_counts"),
    ("selected-proposal-id", "selected_proposal_id"),
    ("empty-reason", "empty_reason"),
    ("resolve-available", "resolve_available"),
    ("resolve-reason", "resolve_reason"),
];

/// 同一批读数的**宿主侧**形状：`MainWindow` 上那九个 `musical-pr-*` 属性
/// （`.slint` 名 / `host::apply_proposal_drawer` 要调的 setter 名）。
///
/// 为什么要两份而不是一个前缀规则：Slint 为 `MusicalPrDrawer` 与 `MainWindow` 生成的
/// setter 名字**只差前缀**，把注入面写在 `MainWindow` 上（宿主只能碰窗口属性）而判据只
/// 查抽屉那九个名字，就会漏掉"注入面整批改了名"这一类漂移。两侧的名字都在这里钉住。
#[doc(hidden)]
pub const PROPOSAL_HOST_PROPERTY_NAMES: [(&str, &str); 9] = [
    ("musical-pr-proposal-count", "musical_pr_proposal_count"),
    ("musical-pr-proposal-ids", "musical_pr_proposal_ids"),
    ("musical-pr-proposal-kinds", "musical_pr_proposal_kinds"),
    ("musical-pr-proposal-titles", "musical_pr_proposal_titles"),
    (
        "musical-pr-proposal-op-counts",
        "musical_pr_proposal_op_counts",
    ),
    ("musical-pr-selected-id", "musical_pr_selected_id"),
    ("musical-pr-empty-reason", "musical_pr_empty_reason"),
    (
        "musical-pr-resolve-available",
        "musical_pr_resolve_available",
    ),
    ("musical-pr-resolve-reason", "musical_pr_resolve_reason"),
];

// =====================================================================

/// ADR-0001 D2 的 UI 文件清单。多一个/少一个都必须在这里显式改, 否则测试变红 ——
///
/// ⭐ **T-FIX-327**：本清单是全仓 `.slint` 文件的**唯一登记**，已由测试模块
/// 提升为模块级 `pub` 常量。集成判据需要全仓语料时一律从这里**派生**
/// （`yeban_app::elements::SLINT_MANIFEST`），⛔ 不许再在判据文件里手写第二份名单
/// —— 那正是本单修掉的漂移源（五份 18 文件手抄名单 vs 本清单 44 文件）。
/// 这样"UI/UX §8 的 11 个文件"就不是一句注释, 而是一条会被机械检查的约定。
///
/// `module_actions.slint`（14 号）是**四个模块入口**那一票加的：导出 WAV / 导入 MIDI /
/// 装载 SFZ / 录音。它是**新增的独立组件**（不是往 `transport.slint` 里塞）——
/// 理由是顶栏那三个文档键与录音键的"无点击处理器"被本文件自己的两条判据钉着
/// （承载 `[ARCH-REC-001]` 的声卡录音缺口），本票不动它们。
///
/// `console/asset_pool_panel.slint`（15 号）是**任务单 `#133`** 加的素材池面板：
/// 独立组件（住在 `MixerConsole` 里，Tab 1 才可见）⇒ 默认帧像素不变。它与上面
/// 那一族同一条纪律：UI 加一个文件就必须在清单里显式改。
pub const SLINT_MANIFEST: [&str; 56] = [
    "app.slint",
    "transport.slint",
    "status_bar.slint",
    // ⭐ T-FIX-2005371：常驻输入监听条。
    "input_monitor_bar.slint",
    // ⭐ T-FIX-218：`sidebar.slint` 已删（旧侧栏组件，无人 import、不参与编译）。
    // 主题层: 规范缺口, 由本工作线登记 (不在 ADR-0001 D2 的 11 个之内)
    "tokens.slint",
    "workspace/session_view.slint",
    // `workspace/arrangement_view.slint` 已删（死文件，内容已全部迁入活视图 `arrangement.slint`）。
    // T-FIX-130：总览面板重新接回活树（T-FIX-670 曾按死文件删除；现由 app.slint
    // import 并实例化在底部坞上方）。
    "workspace/song_overview_panel.slint",
    "console/console_tabs.slint",
    "console/piano_roll.slint",
    "console/send_destination_picker.slint",
    "console/mixer_console.slint",
    "console/device_rack.slint",
    "console/routing_graph.slint",
    // 素材池面板（任务单 `#133`）。
    "console/asset_pool_panel.slint",
    "dialogs/musical_pr_drawer.slint",
    "dialogs/undo_tree_modal.slint",
    // 导出 WAV 选项框（`[UI-NOTE-004]`）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/export_wav_dialog.slint",
    // 帮助系统四件（`line/onboarding-help`）：用户手册 / 快捷键速查 / 新手引导 /
    // 教学课程，全部默认关闭 ⇒ 金帧不变。
    "dialogs/help_manual.slint",
    "dialogs/help_shortcuts.slint",
    "dialogs/onboarding_overlay.slint",
    "dialogs/lessons_drawer.slint",
    // 人性化 / 量化选项框（`line/humanize-ui-entry`）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/humanize_dialog.slint",
    // 缺音源「智能下载」对话框（T-FIX-2005008）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/smart_download_dialog.slint",
    // 音源管理对话框（`line/sound-library-manager`）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/sound_library_dialog.slint",
    // 鼓机生成对话框（`line/drum-machine-p1`）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/drum_gen_dialog.slint",
    // 鼓机步进网格（T-FIX-2005427）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/drum_pattern_dialog.slint",
    // 音频设置对话框（T-FIX-71）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/audio_settings_dialog.slint",
    // MIDI 输出设置对话框：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/midi_output_settings_dialog.slint",
    // 确认对话框共享按钮组件（对话框按钮统一线）。
    "dialogs/confirm_dialog_button.slint",
    // 宏面板（`[UI-NOTE-004]` 的宏轨那一格）：右侧抽屉，默认关闭 ⇒ 金帧不变。
    "dialogs/macro_panel.slint",
    "dialogs/mcp_status_panel.slint",
    // 工程模板两框（`line/project-templates`）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/save_as_template.slint",
    "dialogs/template_chooser.slint",
    // 启动工程选择器（`line/startup-chooser`）：全窗模态，默认关闭 ⇒ 金帧不变。
    "dialogs/startup_chooser.slint",
    // 四个模块入口（导出 WAV / 导入 MIDI / 装载 SFZ / 录音）。
    "module_actions.slint",
    // 共享控件库（`line/ui-skeuo-theme` 一期）：Knob / Fader / LedMeter /
    // PushButton / ToggleSwitch —— 试点迁移的定义真移到了这里，清单同步登记。
    "controls/fader.slint",
    "controls/knob.slint",
    "controls/led_meter.slint",
    "controls/push_button.slint",
    "controls/toggle_switch.slint",
    // 桌面 UI 重构组件清单
    "arrangement.slint",
    "clip_matrix.slint",
    "control_room.slint",
    "left_panel.slint",
    "lower_dock.slint",
    "modals.slint",
    "transport_bar.slint",
    // 缺音源救援面板（Wang 2026-11-19）：隐藏模态，默认关闭 ⇒ 金帧不变。
    // ⚠ 新增一个 .slint 就必须在这张清单里显式登记（同 `sound_library_dialog`）。
    "dialogs/missing_sounds_dialog.slint",
    "dialogs/silence_checklist.slint",
    // 原生预制库面板（T-FIX-95，commit ff2205116）：隐藏模态，默认关闭 ⇒ 金帧不变。
    // ⚠ T-FIX-117：文件落地时漏了这张清单与下面的 id 注册表 —— 两条
    // `elements::tests` 判据在尖端上正是这样红的（见 `slint_manifest_matches_adr_0001_d2`
    // 与 `slint_accessible_ids_and_registry_cover_each_other`）。
    "dialogs/preset_library.slint",
    "dialogs/project_info_dialog.slint",
    "dialogs/rename_project_dialog.slint",
    // 插件与 ARA 面板（T-FIX-83）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/plugin_panel.slint",
    // Hub #711：OTCP 音高校正 / 自动相位对齐两框（隐藏模态，默认关闭 ⇒ 金帧不变）。
    "dialogs/otcp_dialog.slint",
    "dialogs/phase_align_dialog.slint",
    // MIDI 输入设置对话框（T-FIX-2005101）：隐藏模态，默认关闭 ⇒ 金帧不变。
    "dialogs/midi_input_settings_dialog.slint",
];
