//! 语义元素 ID 注册表 —— `[UI-TEST-001]` 与 `[UI-MCP-002]` 的 Rust 侧基础。

use std::collections::BTreeMap;

use crate::bridge::ViewState;
use crate::scene::{CONSOLE_TABS, TOOL_NAMES};

/// 一个语义元素在无障碍树里的角色。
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
    pub known_absent: bool,
}

/// 语义元素注册表: `BTreeMap<id, ElementMeta>`。
#[derive(Debug, Clone, Default)]
pub struct ElementRegistry {
    entries: BTreeMap<String, ElementMeta>,
}

impl ElementRegistry {
    /// 按 `ui/` 下 `.slint` 文件里**实际写着**的 `accessible-id` 构建演示注册表。
    #[must_use]
    pub fn demo() -> Self {
        Self::from_view(&ViewState::demo())
    }

    /// 由**投影结果**构造注册表：条目数、`{ulid}` 段与标签全部来自工程。
    #[must_use]
    pub fn from_view(view: &ViewState) -> Self {
        let mut registry = Self::default();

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
        registry.add(
            "transport-count-in-button",
            ElementKind::Button,
            "transport_bar.slint",
            "预备拍小节数（0 = 关）",
            false,
        );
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
        for (id, label) in [
            ("marker-add", "添加标记"),
            ("marker-jump-prev", "上一个标记"),
            ("marker-jump-next", "下一个标记"),
            ("marker-delete", "删除标记"),
            ("marker-rename", "重命名标记"),
        ] {
            registry.add(id, ElementKind::Button, "transport_bar.slint", label, false);
        }
        registry.add(
            "marker-list-button",
            ElementKind::Button,
            "transport_bar.slint",
            "标记列表",
            false,
        );
        registry.add(
            "transport-midi-entry-button",
            ElementKind::Button,
            "transport_bar.slint",
            "新建 MIDI 片段并打开钢琴卷帘",
            false,
        );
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
        registry.add(
            "transport-rewind-button",
            ElementKind::Button,
            "transport_bar.slint",
            "返回工程起点 / 归零 [Return]",
            false,
        );
        registry.add(
            "transport-loop-button",
            ElementKind::Button,
            "transport_bar.slint",
            "循环播放开关：开 / 关 (C)",
            false,
        );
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
        registry.add(
            "transport-bpm-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "速度 BPM",
            false,
        );
        registry.add(
            "transport-marker-rename-field",
            ElementKind::TextInput,
            "transport_bar.slint",
            "标记新名称",
            false,
        );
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
        registry.add(
            "transport-bpm-integer",
            ElementKind::Text,
            "transport_bar.slint",
            "走带 TEMPO 整数读数",
            false,
        );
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

        registry.add(
            "splitter-workspace-console",
            ElementKind::Slider,
            "app.slint",
            "主工作区与底部控制台的分割线 (200–480px)",
            false,
        );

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
            "音频配置与性能目标",
            true,
        );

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

        registry.add(
            "engine-error-banner",
            ElementKind::Banner,
            "app.slint",
            "引擎错误横幅",
            false,
        );

        registry.add(
            "toast-banner",
            ElementKind::Banner,
            "app.slint",
            "提示横幅",
            false,
        );
        registry.add(
            "toast-dismiss-button",
            ElementKind::Button,
            "app.slint",
            "关闭提示",
            false,
        );
        registry.add(
            "toast-locate-playhead-button",
            ElementKind::Button,
            "app.slint",
            "定位到片段起点",
            false,
        );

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

        registry.add(
            "module-export-midi-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            "导出 MIDI（把当前工程写成 SMF 1 文件）",
            false,
        );

        registry.add(
            "module-open-project-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            "打开工程（在文件对话框里选择 .yeban 工程文件，并替换当前工程）",
            false,
        );

        registry.add(
            "cancel-open-project-button",
            ElementKind::Button,
            "lower_dock.slint",
            "取消打开工程（当前工程一位不动）",
            false,
        );

        registry.add(
            "open-project-loading-row",
            ElementKind::Region,
            "lower_dock.slint",
            "正在打开工程",
            false,
        );

        registry.add(
            "module-new-project-button",
            ElementKind::Button,
            "console/mixer_console.slint",
            "新建工程（在文件对话框里选择保存位置，新建 0 条轨道、1 条主总线的空白工程并替换当前工程）",
            false,
        );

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
            registry.add(
                &format!("scene-{scene_index}-color-swatch"),
                ElementKind::Image,
                "workspace/session_view.slint",
                &format!("场景色标 {}", scene.color_hex),
                false,
            );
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
        registry.add(
            "session-track-truncation-note",
            ElementKind::Text,
            "workspace/session_view.slint",
            "Session 轨道列截断报数（还有几轨未显示）",
            false,
        );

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

        registry.add(
            "workspace-arrangement-canvas",
            ElementKind::Main,
            "arrangement.slint",
            "Arrangement 线性编曲时间轴",
            false,
        );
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
            registry.add(
                &format!("section-{section_index}-color-swatch"),
                ElementKind::Image,
                "arrangement.slint",
                &format!("段落色标 {}", section.color_hex),
                false,
            );
        }
        registry.add(
            "arrangement-ruler",
            ElementKind::Slider,
            "arrangement.slint",
            "小节与拍标尺",
            false,
        );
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
            if track.has_children {
                registry.add(
                    &format!("track-{track_index}-folder-toggle"),
                    ElementKind::Button,
                    "arrangement.slint",
                    &format!("轨道 {} 折叠或展开文件夹", track.name),
                    false,
                );
            }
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
            registry.add(
                &format!("clip-{}-body", clip.placement_id),
                ElementKind::Region,
                "arrangement.slint",
                &format!("片段拖动面 {}", clip.label),
                false,
            );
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
        registry.add(
            "arrangement-zoom-fit-button",
            ElementKind::Button,
            "arrangement.slint",
            "全曲总览 Fit Arrangement (Shift+Z)",
            false,
        );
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
        registry.add(
            "clip-drag-target-line",
            ElementKind::Image,
            "arrangement.slint",
            "片段目标轨道",
            true,
        );

        for lane in &view.automation_lanes {
            registry.add(
                &lane.element_id,
                ElementKind::Image,
                "arrangement.slint",
                &lane.label,
                false,
            );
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
            registry.add(
                &crate::automation::fold_toggle_element_id(lane.track_index, &lane.target_key),
                ElementKind::Button,
                "arrangement.slint",
                &format!("{} · {} 折叠泳道", lane.track_name, lane.target_label),
                false,
            );
        }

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
        registry.add(
            "song-overview-fullscreen-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "全屏 / 退出全屏总览面板",
            false,
        );
        registry.add(
            "song-overview-profile-button",
            ElementKind::Button,
            "workspace/song_overview_panel.slint",
            "曲风预设",
            false,
        );
        registry.add(
            "song-overview-band-solo-outline",
            ElementKind::Image,
            "workspace/song_overview_panel.slint",
            "独奏频段行",
            false,
        );
        registry.add(
            "song-overview-panel-analysis-status",
            ElementKind::Text,
            "workspace/song_overview_panel.slint",
            "总览分析状态（纯谱面回退 / 渲染失败原因）",
            false,
        );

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
        registry.add(
            "module-receipt-open-folder",
            ElementKind::Button,
            "app.slint",
            "打开最近一次分轨导出的输出目录",
            false,
        );
        registry.add(
            "engine-error-open-sound-library",
            ElementKind::Button,
            "app.slint",
            "去音源管理",
            false,
        );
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

        registry.add(
            "mixer-console",
            ElementKind::Region,
            "console/mixer_console.slint",
            "混音控制台",
            false,
        );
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
                "lower_dock.slint",
                &format!("轨道 {} 电平表", track.name),
                true,
            );
            registry.add(
                &format!("track-{track_index}-fader"),
                ElementKind::Slider,
                "console/mixer_console.slint",
                &format!("轨道 {} 推子", track.name),
                false,
            );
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
            registry.add(
                &format!("track-{track_index}-fader-text"),
                ElementKind::TextInput,
                "left_panel.slint",
                &format!("轨道 {} 推子数值（dB）", track.name),
                false,
            );
            registry.add(
                &format!("sfz-report-line-{track_index}"),
                ElementKind::Text,
                "left_panel.slint",
                &format!("轨道 {} SFZ 装载报告行", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-pan"),
                ElementKind::Slider,
                "console/mixer_console.slint",
                &format!("轨道 {} 声像", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-trim"),
                ElementKind::TextInput,
                "console/mixer_console.slint",
                &format!("轨道 {} 输入增益 (trim)", track.name),
                false,
            );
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
            registry.add(
                &format!("track-{track_index}-sampler-browse"),
                ElementKind::Button,
                "console/mixer_console.slint",
                &format!("轨道 {} 浏览 SFZ 文件", track.name),
                false,
            );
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
        registry.add(
            "dock-master-fader",
            ElementKind::Slider,
            "lower_dock.slint",
            "主控推子 (下坞)",
            false,
        );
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
        registry.add(
            "master-device-rack-empty",
            ElementKind::Text,
            "console/device_rack.slint",
            "无设备（点上方「装 EQ」或「装混响」）",
            false,
        );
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
            registry.add(
                &format!("master-device-{index}-bypass-switch"),
                ElementKind::Switch,
                "console/device_rack.slint",
                &format!("旁通主总线设备 {}", row.name),
                false,
            );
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
        registry.add(
            "instrument-install-status",
            ElementKind::Text,
            "console/device_rack.slint",
            "装乐器的运行期回执（点击后出现；投影不携带）",
            false,
        );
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
            registry.add(
                &format!("inspector-insert-remove-{device_index}"),
                ElementKind::Button,
                "left_panel.slint",
                &format!("移除设备 {}", row.name),
                false,
            );
            registry.add(
                &format!("device-{device_index}-bypass-switch"),
                ElementKind::Switch,
                "lower_dock.slint",
                &format!("旁通 {}", row.name),
                false,
            );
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
            registry.add(
                &format!("device-{device_index}-latency"),
                ElementKind::Text,
                "console/device_rack.slint",
                &format!("设备 {} 的延迟", row.name),
                false,
            );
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
            registry.add(
                &format!("mixer-send-gain-{send_index}"),
                ElementKind::Text,
                "lower_dock.slint",
                &row.gain_display,
                false,
            );
            registry.add(
                &format!("send-{send_index}-remove-button"),
                ElementKind::Button,
                "console/device_rack.slint",
                &format!("删除发送 → {}", row.destination_name),
                false,
            );
        }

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
        registry.add(
            "routing-status",
            ElementKind::Text,
            "console/routing_graph.slint",
            "路由图状态",
            false,
        );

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
            registry.add(
                &format!("macro-{macro_index}-mappings-edit"),
                ElementKind::Button,
                "dialogs/macro_panel.slint",
                "编辑映射",
                false,
            );
        }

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
        registry.add(
            "musical-pr-empty-state",
            ElementKind::Text,
            "dialogs/musical_pr_drawer.slint",
            crate::proposals::NO_SOURCE_REASON,
            false,
        );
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
        registry.add(
            "undo-tree-undo-button",
            ElementKind::Button,
            "dialogs/undo_tree_modal.slint",
            "撤销一步 (Cmd/Ctrl+Z)",
            false,
        );
        registry.add(
            "undo-tree-redo-button",
            ElementKind::Button,
            "dialogs/undo_tree_modal.slint",
            "重做一步 (Cmd/Ctrl+Shift+Z)",
            false,
        );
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
        registry.add(
            "audio-input-level-label",
            ElementKind::Text,
            "dialogs/audio_settings_dialog.slint",
            "输入电平标签（T-FIX-153：与读数分行，不再重叠）",
            false,
        );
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
        registry.add(
            "export-wav-limiter-switch",
            ElementKind::Switch,
            "dialogs/export_wav_dialog.slint",
            "母线限制器（仅本次导出，不进工程）",
            false,
        );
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
        for row_index in 0..crate::templates::TEMPLATE_CHOOSER_MAX_ROWS {
            registry.add(
                &format!("template-row-{row_index}"),
                ElementKind::ListItem,
                "dialogs/template_chooser.slint",
                &format!("模板选择器第 {row_index} 行"),
                false,
            );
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
        for row_index in 0..crate::startup_chooser::CHOOSER_MAX_ROWS {
            registry.add(
                &format!("startup-row-{row_index}"),
                ElementKind::ListItem,
                "dialogs/startup_chooser.slint",
                &format!("启动选择器第 {row_index} 行"),
                false,
            );
        }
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

        registry.add(
            "dock-master-mono",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出单声道监听切换 [MONO]",
            false,
        );
        registry.add(
            "dock-master-mute",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出静音 (导出不受影响)",
            false,
        );
        registry.add(
            "dock-master-solo",
            ElementKind::Button,
            "lower_dock.slint",
            "总输出独奏",
            false,
        );

        for (id, label) in [
            ("dock-tab-stacked", "设备堆叠"),
            ("dock-tab-devices", "设备机架"),
            ("dock-tab-mixer", "混音控制台"),
            ("dock-tab-pianoroll", "钢琴卷帘"),
            ("dock-tab-routing", "路由图"),
        ] {
            registry.add(id, ElementKind::Tab, "lower_dock.slint", label, false);
        }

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
        registry.add(
            "sound-library-download-cancel-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "取消下载音源",
            false,
        );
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
        registry.add(
            "sound-library-use-button",
            ElementKind::Button,
            "dialogs/sound_library_dialog.slint",
            "用这件音源到当前轨",
            false,
        );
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
#[must_use]
pub fn is_well_formed_id(id: &str) -> bool {
    if id.is_empty() || id.starts_with('-') || id.ends_with('-') || id.contains("--") {
        return false;
    }
    id.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// 已经由 [`crate::bridge`] 的投影驱动的语义 ID 族（前缀）。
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

/// ADR-0001 D2 的 UI 文件清单。多一个/少一个都必须在这里显式改, 否则测试变红 ——
pub const SLINT_MANIFEST: [&str; 56] = [
    "app.slint",
    "transport.slint",
    "status_bar.slint",
    "input_monitor_bar.slint",
    "tokens.slint",
    "workspace/session_view.slint",
    "workspace/song_overview_panel.slint",
    "console/console_tabs.slint",
    "console/piano_roll.slint",
    "console/send_destination_picker.slint",
    "console/mixer_console.slint",
    "console/device_rack.slint",
    "console/routing_graph.slint",
    "console/asset_pool_panel.slint",
    "dialogs/musical_pr_drawer.slint",
    "dialogs/undo_tree_modal.slint",
    "dialogs/export_wav_dialog.slint",
    "dialogs/help_manual.slint",
    "dialogs/help_shortcuts.slint",
    "dialogs/onboarding_overlay.slint",
    "dialogs/lessons_drawer.slint",
    "dialogs/humanize_dialog.slint",
    "dialogs/smart_download_dialog.slint",
    "dialogs/sound_library_dialog.slint",
    "dialogs/drum_gen_dialog.slint",
    "dialogs/drum_pattern_dialog.slint",
    "dialogs/audio_settings_dialog.slint",
    "dialogs/midi_output_settings_dialog.slint",
    "dialogs/confirm_dialog_button.slint",
    "dialogs/macro_panel.slint",
    "dialogs/mcp_status_panel.slint",
    "dialogs/save_as_template.slint",
    "dialogs/template_chooser.slint",
    "dialogs/startup_chooser.slint",
    "module_actions.slint",
    "controls/fader.slint",
    "controls/knob.slint",
    "controls/led_meter.slint",
    "controls/push_button.slint",
    "controls/toggle_switch.slint",
    "arrangement.slint",
    "clip_matrix.slint",
    "control_room.slint",
    "left_panel.slint",
    "lower_dock.slint",
    "modals.slint",
    "transport_bar.slint",
    "dialogs/missing_sounds_dialog.slint",
    "dialogs/silence_checklist.slint",
    "dialogs/preset_library.slint",
    "dialogs/project_info_dialog.slint",
    "dialogs/rename_project_dialog.slint",
    "dialogs/plugin_panel.slint",
    "dialogs/otcp_dialog.slint",
    "dialogs/phase_align_dialog.slint",
    "dialogs/midi_input_settings_dialog.slint",
];
