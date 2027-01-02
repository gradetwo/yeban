//! 语义元素 ID 注册表 —— `[UI-TEST-001]` 与 `[UI-MCP-002]` 的 Rust 侧基础。

use std::collections::BTreeMap;

use crate::bridge::ViewState;
use crate::scene::TOOL_NAMES;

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

fn register_static_elements(registry: &mut ElementRegistry) {
    use ElementKind::*;
    type Group = (
        &'static str,
        bool,
        &'static [(&'static str, ElementKind, &'static str)],
    );
    #[rustfmt::skip]
    const GROUPS: &[Group] = &[
        (
            "transport_bar.slint",
            false,
            &[
                ("transport-play-button", Button, "播放 / 暂停 (Space)"),
                ("transport-stop-button", Button, "停止 (回到起始点)"),
                ("transport-undo-button", Button, "撤销上一步 (Cmd/Ctrl+Z)"),
                ("transport-redo-button", Button, "重做 (Cmd/Ctrl+Shift+Z)"),
                ("transport-record-button", Button, "录音"),
                ("marker-list-button", Button, "标记列表"),
                ("transport-record-count-in-status", Text, "预备拍剩余"),
                ("transport-record-fixed-start-warning", Text, "走带停止 · 录音落点固定"),
                ("transport-record-gap-warning", Text, "录音缺口警告"),
                ("transport-record-risk-warning", Text, "录音风险警告"),
                (
                    "transport-record-risk-warning-dismiss",
                    Button,
                    "忽略录音风险提示（本会话）",
                ),
                ("transport-overflow-persona-default-row", Button, "默认工作区"),
                ("transport-overflow-persona-live-row", Button, "现场演出模式 (Clip 流)"),
                ("transport-overflow-persona-arrange-row", Button, "线性编曲模式 (时间轴流)"),
                ("transport-overflow-persona-mix-row", Button, "混音母带模式 (混音控制台流)"),
                ("transport-rewind-button", Button, "返回工程起点 / 归零 [Return]"),
                ("transport-loop-button", Button, "循环播放开关：开 / 关 (C)"),
                ("transport-launch-quantization-button", Button, "启动量化"),
                ("transport-metronome-button", Button, "节拍器开关：开 / 关 (Cmd/Ctrl+Alt+N)"),
                ("transport-metronome-volume", Slider, "节拍器音量步进器"),
                ("transport-metronome-volume-down", Button, "节拍器音量减小按钮"),
                ("transport-metronome-volume-readout", Text, "节拍器音量读数"),
                ("transport-metronome-volume-up", Button, "节拍器音量增大按钮"),
                ("transport-metronome-volume-overflow", Slider, "节拍器音量步进器（窄档弹层）"),
                ("transport-metronome-volume-overflow-down", Button, "节拍器音量减小按钮（窄档弹层）"),
                ("transport-metronome-volume-overflow-readout", Text, "节拍器音量读数（窄档弹层）"),
                ("transport-metronome-volume-overflow-up", Button, "节拍器音量增大按钮（窄档弹层）"),
                ("transport-open-project-button", Button, "打开工程（在文件对话框里选择 .yeban 工程文件，并替换当前工程）"),
                ("transport-save-button", Button, "保存工程 (Cmd/Ctrl+S)"),
                ("workspace-freeze-track-button", Button, "冻结/解冻当前轨"),
                ("workspace-export-wav-button", Button, "导出音频 (WAV)..."),
                ("workspace-export-midi-button", Button, "导出 MIDI 文件..."),
                ("workspace-export-stems-button", Button, "导出分轨 (Stems)..."),
                ("transport-bpm-field", TextInput, "速度 BPM"),
                ("transport-marker-rename-field", TextInput, "标记新名称"),
                ("cue-add", Button, "添加 Cue"),
                ("cue-rename", Button, "重命名当前 Cue"),
                ("transport-cue-rename-field", TextInput, "Cue 新名称"),
                ("cue-delete", Button, "删除当前 Cue"),
                ("transport-timecode-field", TextInput, "主时间码输入"),
                ("transport-branch-readout", Text, "当前分支（只读；分支切换未接线）"),
                ("transport-tempo-value", Text, "走带 TEMPO 读数（两位小数）"),
                ("transport-bpm-integer", Text, "走带 TEMPO 整数读数"),
                ("transport-inspector-button", Button, "检查器与音色库 [I]"),
                ("transport-clip-matrix-button", Button, "Clip 激发矩阵"),
                ("transport-lower-dock-button", Button, "统一底栏 (混音控制台/钢琴卷帘) [P / X]"),
                ("transport-control-room-button", Button, "监听控制室与响度计 [F4]"),
                ("transport-tool-pointer-button", Button, "指针选区工具: 选择与移动 [1]"),
                ("transport-tool-range-button", Button, "力度 / 范围工具 [4]"),
                ("transport-tool-split-button", Button, "剃刀切分工具 [3]"),
                ("transport-tool-draw-button", Button, "画笔工具: 绘制音符与自动化 [2 / B]"),
                ("transport-bpm-button", Button, "工程主速度: 点击编辑输入 (20-999, 支持小数)"),
                ("transport-scale-button", Button, "全局工程调式: 点击循环切换"),
                ("transport-overflow-button", Button, "顶栏溢出菜单 (⋯)"),
                ("transport-overflow-scale-row", Button, "溢出层调式行 (KEY / SCALE)"),
                ("transport-overflow-buffer-row", Button, "溢出层缓冲行 (BUFFER)"),
                ("transport-overflow-export-wav-row", Button, "溢出层导出 WAV 行"),
                ("transport-overflow-export-midi-row", Button, "溢出层导出 MIDI 行"),
                ("transport-overflow-export-stems-row", Button, "溢出层导出分轨行"),
                ("transport-overflow-freeze-row", Button, "溢出层冻结/解冻当前轨行"),
                ("transport-overflow-quantization-row", Button, "溢出层启动量化循环行"),
                ("transport-overflow-count-in-row", Button, "溢出层预备拍行"),
                ("transport-overflow-input-monitor-row", Button, "溢出层输入监听行"),
                ("transport-overflow-punch-in-row", Button, "溢出层 Punch-in 行"),
                ("transport-overflow-punch-out-row", Button, "溢出层 Punch-out 行"),
                ("transport-overflow-punch-clear-row", Button, "溢出层清除 Punch 行"),
                ("transport-overflow-midi-entry-row", Button, "溢出层 MIDI 入口行"),
                ("transport-overflow-set-loop-row", Button, "溢出层按选区设循环行"),
                ("transport-overflow-metronome-row", Button, "溢出层节拍器行"),
                ("transport-overflow-marker-add-row", Button, "溢出层添加标记行"),
                ("transport-overflow-marker-prev-row", Button, "溢出层上一个标记行"),
                ("transport-overflow-marker-next-row", Button, "溢出层下一个标记行"),
                ("transport-overflow-marker-delete-row", Button, "溢出层删除标记行"),
                ("transport-overflow-marker-list-row", Button, "溢出层标记列表行"),
                ("transport-overflow-marker-rename-row", Button, "溢出层标记改名行"),
                ("transport-overflow-marker-rename-field", TextInput, "溢出层标记新名称"),
                ("transport-overflow-command-palette-row", Button, "溢出层命令面板行"),
                ("transport-overflow-hotspots-row", Button, "溢出层架构透视行"),
                ("transport-overflow-tooltips-row", Button, "溢出层悬浮提示行"),
                ("transport-time-signature-button", Button, "拍号入口"),
                ("transport-time-signature-value", Text, "拍号读数"),
                ("transport-time-signature-field", TextInput, "拍号输入"),
            ],
        ),
        (
            "app.slint",
            false,
            &[
                ("export-stems-overwrite-dialog", Region, "分轨目标文件已存在，确认覆盖层"),
                ("export-stems-overwrite-confirm", Button, "确认覆盖分轨目标文件"),
                ("export-stems-overwrite-cancel", Button, "取消覆盖分轨目标文件"),
                ("ai-drawer", Complementary, "AI 提案抽屉"),
                ("ai-drawer-close-button", Button, "关闭 AI 提案抽屉"),
                ("ai-drawer-open-proposals-button", Button, "打开 AI 提案审核抽屉"),
                ("open-project-loading-overlay", Region, "正在打开工程的遮罩（覆盖整窗，点击穿透前可见）"),
                ("sfz-load-cancel", Button, "取消 SFZ 装载（装载进度页里的取消按钮）"),
                ("splitter-workspace-console", Slider, "主工作区与底部控制台的分割线 (200–480px)"),
                ("engine-error-banner", Banner, "引擎错误横幅"),
                ("toast-banner", Banner, "提示横幅"),
                ("toast-dismiss-button", Button, "关闭提示"),
                ("toast-locate-playhead-button", Button, "定位到片段起点"),
                ("toast-copy-details-button", Button, "复制提示详情"),
                ("ai-rail", Complementary, "AI 协作栏: 意图生成与声学诊断"),
                ("ai-rail-intent-button", Button, "用自然语言描述编曲意图"),
                ("ai-rail-diagnose-button", Button, "声学诊断"),
                ("diagnostics-export-action", Button, "导出工程诊断报告包"),
                ("ai-rail-musical-pr-button", Button, "打开 AI 编曲提案审核抽屉"),
                ("module-receipt-line", Banner, "上一步操作的结果"),
                ("module-receipt-text", Text, "上一步操作的结果文字"),
                ("module-receipt-dismiss", Button, "收起这条提示"),
                ("module-receipt-place-current", Button, "放到当前音频轨"),
                ("module-receipt-place-new-track", Button, "新建音频轨并放到播放头"),
                ("module-receipt-open-folder", Button, "打开最近一次分轨导出的输出目录"),
                ("module-stems-cancel", Button, "取消分轨导出"),
                ("module-save-cancel", Button, "取消保存工程（不写盘，改动仍未保存）"),
                ("engine-error-open-sound-library", Button, "去音源管理"),
                ("module-sfz-details-toggle", Button, "SFZ 装载详情展开开关"),
                ("module-sfz-details-close", Button, "SFZ 装载详情关闭按钮"),
            ],
        ),
        (
            "transport_bar.slint",
            true,
            &[
                ("transport-timecode", Button, "主时间码：点击编辑输入 (小节:拍 或 时:分:秒)"),
                ("transport-timecode-readout", Text, "主时间码读数"),
            ],
        ),
        (
            "left_panel.slint",
            false,
            &[
                ("preset-confirm-apply", Button, "确认应用预置"),
                ("inspector-scroll", List, "左栏检查器滚动区"),
                ("inspector-scroll-bar", Slider, "左栏检查器滚动条轨道"),
                ("inspector-scroll-thumb", Region, "左栏检查器滚动条滑块"),
                ("inspector-scroll-groove", Region, "左栏检查器滚动条拖动面"),
                ("inspector-inserts", List, "当前通道 INSERTS 插槽区"),
                ("sfz-load-report-panel", Text, "SFZ 装载报告面板（警告与缺口明细）"),
                ("browser-search-input", TextInput, "浏览器搜索输入框"),
            ],
        ),
        (
            "status_bar.slint",
            false,
            &[
                ("status-bar", ContentInfo, "状态栏"),
                ("status-bar-shortcut-tip", Text, "快捷键提示"),
                ("status-bar-marquee-hint", Text, "状态栏框选提示"),
            ],
        ),
        (
            "status_bar.slint",
            true,
            &[
                ("status-bar-selection", Text, "选区信息"),
                ("status-bar-chord", Text, "和弦识别（当前版本无读数）"),
                ("status-bar-save-status", Text, "最近一次保存工程的结果"),
                ("status-bar-autosave", Text, "自动保存状态"),
                ("status-bar-device", Text, "音频配置与性能目标"),
            ],
        ),
        (
            "dialogs/silence_checklist.slint",
            false,
            &[
                ("silence-checklist-dialog", Region, "静音排查清单"),
                ("silence-checklist-panel", Region, "静音排查清单面板"),
                ("silence-checklist-refresh-button", Button, "重新检测静音排查清单"),
                ("silence-checklist-close-button", Button, "关闭静音排查清单"),
            ],
        ),
        (
            "dialogs/mcp_status_panel.slint",
            false,
            &[
                ("mcp-status-panel", Region, "MCP 控制面状态面板"),
                ("mcp-status-close-button", Button, "关闭 MCP 状态面板"),
                ("mcp-status-connection-value", Text, "MCP 连接状态"),
                ("mcp-status-mode-value", Text, "MCP 当前模式"),
                ("mcp-status-listen-value", Text, "MCP 监听状态"),
                ("mcp-status-activity-value", Text, "MCP 在途请求数"),
            ],
        ),
        (
            "console/mixer_console.slint",
            false,
            &[
                ("module-export-midi-button", Button, "导出 MIDI（把当前工程写成 SMF 1 文件）"),
                ("module-open-project-button", Button, "打开工程（在文件对话框里选择 .yeban 工程文件，并替换当前工程）"),
                ("module-new-project-button", Button, "新建工程（在文件对话框里选择保存位置，新建 0 条轨道、1 条主总线的空白工程并替换当前工程）"),
                ("mixer-console", Region, "混音控制台"),
                ("mixer-master-strip", GroupBox, "主控通道条"),
                ("mixer-master-fader", Slider, "主控推子"),
                ("mixer-master-pan", Slider, "主控声像"),
                ("mixer-master-mute-button", Button, "主控静音"),
                ("mixer-master-solo-button", Button, "主控独奏"),
                ("mixer-master-color-swatch", Image, "主控色标"),
            ],
        ),
        (
            "lower_dock.slint",
            false,
            &[
                ("cancel-open-project-button", Button, "取消打开工程（当前工程一位不动）"),
                ("open-project-loading-row", Region, "正在打开工程"),
                ("timbre-menu", Region, "音色菜单（供 Tier-1 观测菜单是否真实消失的语义锚点）"),
                ("mixer-eq-panel", Region, "通道 EQ 六段编辑面"),
                ("mixer-eq-close", Button, "关闭通道 EQ 编辑面"),
                ("mixer-eq-enable", Button, "装入通道 EQ"),
                ("dock-master-fader", Slider, "主控推子 (下坞)"),
                ("device-bypass-all-button", Button, "全部旁通设备链"),
                ("device-rack-scroll", Region, "设备卡片横向滚动区"),
                ("device-rack-scroll-prev", Button, "向左滚动设备链"),
                ("device-rack-scroll-next", Button, "向右滚动设备链"),
                ("device-rack-scrollbar", Region, "设备链横向滚动条"),
                ("dock-master-mono", Button, "总输出单声道监听切换 [MONO]"),
                ("dock-master-mute", Button, "总输出静音 (导出不受影响)"),
                ("dock-master-solo", Button, "总输出独奏"),
                ("mixer-analytic-scope-button", Button, "打开主输出实时分析面板"),
                ("mixer-analytic-scope-panel", Region, "主输出实时分析面板"),
                ("mixer-analytic-scope-close", Button, "关闭主输出实时分析面板"),
                ("mixer-analytic-scope-status", Text, "主输出分析状态"),
                ("mixer-analytic-scope-peak", Text, "主输出峰值读数"),
                ("mixer-analytic-scope-rms", Text, "主输出 RMS 读数"),
                ("mixer-analytic-scope-lufs", Text, "主输出瞬时响度读数"),
                ("mixer-analytic-scope-integrated", Text, "主输出积分响度读数"),
                ("mixer-analytic-scope-short", Text, "主输出短期响度读数"),
                ("mixer-analytic-scope-truepeak", Text, "主输出真峰值读数"),
                ("mixer-analytic-scope-lr", Text, "主输出立体声 L/R 读数"),
                ("dock-insert-eq-button", Button, "给当前聚焦轨道插入 EQ"),
                ("dock-insert-reverb-button", Button, "给当前聚焦轨道插入混响"),
                ("dock-insert-delay-button", Button, "给当前聚焦轨道插入延迟"),
                ("dock-insert-gate-button", Button, "给当前聚焦轨道插入噪声门"),
                ("plugin-panel-open-button", Button, "插件与 ARA：扫描 / 装载 / 绑定 / 查询 / 渲染"),
                ("plugin-panel-empty-open-button", Button, "空设备链的 + 插件入口"),
            ],
        ),
        (
            "workspace/session_view.slint",
            false,
            &[
                ("workspace-session-canvas", Main, "Session 触发矩阵"),
                ("scene-launch-column-header", Text, "场景一键激发列"),
                ("session-back-to-arrangement-button", Button, "返回编曲 (Back to Arrangement)"),
                ("session-scene-launch-status", Text, "场景启动状态"),
                ("session-clip-launch-status", Text, "逐格激发状态"),
                ("session-track-truncation-note", Text, "Session 轨道列截断报数（还有几轨未显示）"),
            ],
        ),
        (
            "clip_matrix.slint",
            false,
            &[
                ("clip-matrix-scene-count", Text, "当前工程场景数"),
                ("clip-matrix-scene-status", Text, "场景启动状态"),
            ],
        ),
        (
            "arrangement.slint",
            false,
            &[
                ("workspace-arrangement-canvas", Main, "Arrangement 线性编曲时间轴"),
                ("arr-lanes-flickable", List, "编曲轨道列表滚动区"),
                ("arr-hscroll-bar", Slider, "编曲区横向滚动条轨道"),
                ("arr-hscroll-thumb", Region, "编曲区横向滚动条滑块"),
                ("arr-hscroll-groove", Region, "编曲区横向滚动条拖动面"),
                ("arr-vscroll-bar", Slider, "编曲区纵向滚动条轨道"),
                ("arr-scroll-thumb", Region, "编曲区纵向滚动条滑块"),
                ("arr-scroll-groove", Region, "编曲区纵向滚动条拖动面"),
                ("arrangement-ruler", Slider, "小节与拍标尺"),
                ("arrangement-add-track-top-button", Button, "添加新轨道（顶部）"),
                ("arrangement-add-track-bottom-button", Button, "添加新轨道（底部）"),
                ("arrangement-empty-drop-zone", Button, "双击以新增轨道"),
                ("arrangement-empty-banner", GroupBox, "空工程：添加音轨或导入 MIDI 开始创作"),
                ("arrangement-empty-add-track", Button, "添加音轨"),
                ("arrangement-empty-import-midi", Button, "导入 MIDI"),
                ("arrangement-zoom-h-out-button", Button, "横向缩小（- / Cmd/Ctrl+- 或 Shift+Alt+滚轮）"),
                ("arrangement-zoom-h-slider", Slider, "横向缩放"),
                ("arrangement-zoom-h-in-button", Button, "横向放大（= / Cmd/Ctrl+= 或 Shift+Alt+滚轮）"),
                ("arrangement-zoom-v-out-button", Button, "纵向缩小（Alt+滚轮）"),
                ("arrangement-zoom-v-slider", Slider, "纵向缩放"),
                ("arrangement-zoom-v-in-button", Button, "纵向放大（Alt+滚轮）"),
                ("arrangement-zoom-fit-button", Button, "全曲总览 Fit Arrangement (Shift+Z)"),
                ("arrangement-lane-marquee-area", Region, "编曲空车道框选面"),
                ("arrangement-grid-note-button", Button, "选择编排层网格音符值"),
                ("arrangement-chord-toggle", Button, "和弦展开/收起"),
                ("arrangement-snap-toggle", Button, "编排层吸附开关"),
                ("arrangement-track-rename-input", TextInput, "编曲轨道头内联重命名输入"),
                ("arrangement-clip-context-rename", Button, "编曲片段右键菜单：重命名片段"),
                ("arrangement-clip-context-waveform-editor", Button, "编曲片段右键菜单：打开波形/采样编辑器"),
                ("arrangement-clip-rename-input", TextInput, "编曲片段内联重命名输入"),
                ("arrangement-clip-gain-input", TextInput, "编曲片段右键菜单：片段增益（dB）输入"),
            ],
        ),
        (
            "dialogs/plugin_panel.slint",
            false,
            &[
                ("vst3-catalog-title", Text, "VST3 精选目录标题"),
                ("vst3-catalog-search", TextInput, "VST3 精选搜索框"),
                ("vst3-catalog-status", Text, "VST3 精选下载状态（含失败回执）"),
                ("plugin-panel-dialog", Region, "插件与 ARA 面板（隐藏模态）"),
                ("plugin-panel", Region, "插件与 ARA 面板主体"),
                ("plugin-panel-title", Text, "插件与 ARA 面板标题"),
                ("vst3-catalog-scrollbar", Slider, "VST3 精选列表垂直滚动条（内容超出时可见）"),
                ("plugin-list-scrollbar", Slider, "插件扫描结果列表垂直滚动条（内容超出时可见）"),
                ("ara-session-scrollbar", Slider, "ARA 会话列表垂直滚动条（内容超出时可见）"),
                ("plugin-panel-close", Button, "关闭插件与 ARA 面板"),
                ("plugin-scan-paths", TextInput, "插件扫描路径（每行一条）"),
                ("plugin-scan-button", Button, "扫描 VST3 / CLAP 插件"),
                ("plugin-scan-status", Text, "插件扫描状态与计数"),
                ("plugin-jsfx-path", TextInput, "ysfx JSFX 文件路径（可选，仅 GUI）"),
                ("plugin-jsfx-browse", Button, "选择 ysfx 的 JSFX 文件"),
                ("plugin-result-line", Text, "插件装载结果（失败时原文）"),
                ("plugin-selected-path", Text, "当前选中的插件路径"),
                ("plugin-load-button", Button, "装载选中插件到当前轨"),
                ("plugin-load-cancel-button", Button, "取消正在装载的插件"),
                ("plugin-load-status", Text, "插件装载中的进度文案"),
                ("ara-plugin-path", TextInput, "ARA 插件路径"),
                ("ara-wav-path", TextInput, "ARA 音频路径"),
                ("ara-tempo", TextInput, "ARA 速度 BPM"),
                ("ara-loop", TextInput, "ARA 循环次数"),
                ("ara-muted", Switch, "ARA 静音"),
                ("ara-bind-button", Button, "绑定 ARA 会话"),
                ("ara-bind-cancel-button", Button, "取消 ARA 绑定"),
                ("ara-query-button", Button, "查询选中 ARA 会话"),
                ("ara-status-line", Text, "ARA 绑定状态（失败时原文）"),
                ("ara-query-result", Text, "ARA 查询结果"),
                ("ara-out-path", TextInput, "ARA 渲染输出路径"),
                ("ara-block-frames", TextInput, "ARA 渲染块大小"),
                ("ara-render-button", Button, "渲染选中 ARA 会话"),
                ("ara-render-progress", ProgressIndicator, "ARA 渲染进度"),
                ("ara-render-result", Text, "ARA 渲染结果（失败时原文）"),
            ],
        ),
        (
            "arrangement.slint",
            true,
            &[
                ("arrangement-playhead", Slider, "走带光标"),
                ("arrangement-multi-track-bar", Region, "多轨批量操作栏"),
                ("batch-tracks-mute", Button, "批量静音选中轨道"),
                ("batch-tracks-solo", Button, "批量独奏选中轨道"),
                ("batch-tracks-delete", Button, "批量删除选中轨道"),
                ("track-reorder-insertion-line", Image, "轨道插入位置"),
                ("clip-drag-target-line", Image, "片段目标轨道"),
            ],
        ),
        (
            "workspace/song_overview_panel.slint",
            false,
            &[
                ("song-overview-capture-a-button", Button, "存 A"),
                ("song-overview-capture-b-button", Button, "存 B"),
                ("song-overview-compare-button", Button, "对比 A→B"),
                ("song-overview-ab-status", Text, "Songmap A/B 对比摘要"),
                ("song-overview-refresh-trigger", Button, "刷新总览分析"),
                ("song-overview-panel", Region, "整曲多层总览图"),
                ("song-overview-canvas", Image, "整曲总览图：频率热力图、能量面积与情绪曲线"),
                ("song-overview-viewport", Slider, "当前编排视口"),
                ("song-overview-viewport-resize", Slider, "拖动缩放编排视口"),
                ("song-overview-density-strip", Image, "疏密条码与小节标尺"),
                ("song-overview-layer-tension-pill", Button, "情绪层开关"),
                ("song-overview-layer-energy-pill", Button, "能量层开关"),
                ("song-overview-layer-bands-pill", Button, "频段层开关"),
                ("song-overview-layer-density-pill", Button, "疏密层开关"),
                ("song-overview-collapse-button", Button, "折叠 / 展开总览面板"),
                ("song-overview-fullscreen-button", Button, "全屏 / 退出全屏总览面板"),
                ("song-overview-profile-button", Button, "曲风预设"),
                ("song-overview-band-solo-outline", Image, "独奏频段行"),
                ("song-overview-panel-analysis-status", Text, "总览分析状态（纯谱面回退 / 渲染失败原因）"),
            ],
        ),
        (
            "workspace/song_overview_panel.slint",
            true,
            &[
                ("song-overview-playhead", Slider, "总览图走带光标"),
                ("song-overview-hover-readout", Text, "悬停小节读数"),
            ],
        ),
        (
            "lower_dock.slint",
            false,
            &[
                ("console-tab-rail", TabList, "底部控制台标签导轨"),
                ("console-maximize-button", Button, "最大化 / 还原底部控制台"),
                ("waveform-editor-panel", Region, "底部波形 / 采样编辑器面板"),
                ("waveform-editor-canvas", Region, "音频片段波形峰值画布"),
                ("waveform-editor-status", Text, "波形编辑器状态"),
            ],
        ),
        (
            "console/piano_roll.slint",
            false,
            &[
                ("piano-roll", Region, "虚拟化钢琴卷帘"),
                ("piano-roll-status", Text, "卷帘吸附与音域状态"),
                ("piano-roll-bar-ruler", Region, "钢琴卷帘小节与拍号标尺"),
                ("piano-roll-meter-label", Text, "卷帘拍号读数"),
                ("piano-roll-empty-quickstart", Button, "空钢琴卷帘一键切换铅笔工具开始画音符"),
                ("piano-roll-snap-toggle", Button, "卷帘吸附开关"),
                ("piano-roll-grid-note-button", Button, "选择网格音符值"),
                ("piano-roll-grid-mode-button", Button, "切换网格修饰"),
                ("piano-roll-keys", List, "钢琴键列"),
                ("piano-roll-grid", Region, "音符网格画布"),
                ("piano-roll-scroll-area", Region, "卷帘拖动手势面（按住并水平拖动 ⇒ 报告增量）"),
                ("piano-roll-velocity-lane", Region, "力度泳道"),
                ("piano-roll-velocity-number", TextInput, "力度数值输入"),
                ("pitch-range-down", Button, "音域下移一个八度"),
                ("piano-roll-transpose-down-oct", Button, "选中音符降八度"),
                ("piano-roll-transpose-down-semi", Button, "选中音符降半音"),
                ("piano-roll-transpose-up-semi", Button, "选中音符升半音"),
                ("piano-roll-transpose-up-oct", Button, "选中音符升八度"),
                ("pitch-range-up", Button, "音域上移一个八度"),
                ("piano-roll-context-menu-humanize", Button, "卷帘右键菜单：人性化…"),
                ("piano-roll-context-menu-quantize", Button, "卷帘右键菜单：量化…"),
                ("piano-roll-context-menu-channel-up", Button, "卷帘右键菜单：通道 +1"),
                ("piano-roll-context-menu-channel-down", Button, "卷帘右键菜单：通道 -1"),
            ],
        ),
        (
            "dialogs/missing_sounds_dialog.slint",
            false,
            &[
                ("missing-sounds-dialog", Region, "缺音源救援面板"),
                ("missing-sounds-panel", Region, "缺音源救援面板主体"),
                ("missing-sounds-close-button", Button, "先不管，关掉"),
                ("missing-sounds-later-button", Button, "先不管"),
                ("missing-sounds-ignore-button", Button, "忽略，不再提醒"),
                ("missing-sounds-candidate", Button, "换成或下载这件同类音源"),
                ("missing-sounds-download-original", Button, "下载原音源"),
                ("missing-sounds-pick-local", Button, "选择本地 SFZ（T-FIX-2016042）"),
                ("missing-sounds-retry", Button, "重试扫描这条轨（T-FIX-2016042）"),
                ("missing-sounds-copy-reasons", Button, "复制这条轨的完整缺样本原因"),
                ("missing-sounds-browse", Button, "去音源管理"),
            ],
        ),
        (
            "dialogs/smart_download_dialog.slint",
            false,
            &[
                ("smart-download-dialog", Region, "智能下载缺失音源对话框"),
                ("smart-download-confirm", Button, "确定（一次下完缺失音源）"),
                ("smart-download-cancel", Button, "取消（回手工救援页）/ 停止下载"),
                ("smart-download-enable", Switch, "启用智能下载"),
            ],
        ),
        (
            "dialogs/export_wav_dialog.slint",
            false,
            &[
                ("export-wav-measurement", Text, "导出实测：真峰值 / 积分响度 / LRA"),
                ("export-wav-dialog", Region, "音频导出对话框"),
                ("export-wav-panel", Region, "音频导出选项面板"),
                ("export-wav-format-lock-disclosure", Text, "导出在途时的格式锁定披露"),
                ("export-wav-close-button", Button, "关闭导出对话框"),
                ("export-wav-path-input", TextInput, "导出目标路径（留空用默认路径）"),
                ("export-wav-adm-dir-input", TextInput, "BW64 ADM 目录（留空不写 ADM 块）"),
                ("export-wav-browse-button", Button, "浏览输出路径（原生保存对话框，只填框不导出）"),
                ("export-wav-format-wav", Button, "WAV"),
                ("export-wav-format-bw64", Button, "BW64"),
                ("export-wav-format-flac", Button, "FLAC"),
                ("export-wav-format-mp3", Button, "MP3"),
                ("export-wav-format-ogg", Button, "OGG"),
                ("export-wav-sample-rate-input", Combobox, "采样率（auto / 44100 / 48000 / 88200 / 96000 / 192000）"),
                ("export-wav-sample-rate-option-auto", Button, "采样率选项 auto"),
                ("export-wav-sample-rate-option-44100", Button, "采样率选项 44100"),
                ("export-wav-sample-rate-option-48000", Button, "采样率选项 48000"),
                ("export-wav-sample-rate-option-88200", Button, "采样率选项 88200"),
                ("export-wav-sample-rate-option-96000", Button, "采样率选项 96000"),
                ("export-wav-sample-rate-option-192000", Button, "采样率选项 192000"),
                ("export-wav-bit-depth-input", Combobox, "位深（16 / 24 / 32f）"),
                ("export-wav-bit-depth-option-16", Button, "位深选项 16"),
                ("export-wav-bit-depth-option-24", Button, "位深选项 24"),
                ("export-wav-bit-depth-option-32f", Button, "位深选项 32f"),
                ("export-wav-seconds-input", TextInput, "导出时长（秒，留空用后端默认）"),
                ("export-wav-limiter-switch", Switch, "母线限制器（仅本次导出，不进工程）"),
                ("export-wav-range-readout", Text, "当前导出范围读数（宿主推导）"),
                ("export-wav-preflight", Text, "导出前真峰值预检 / 自动限制器读数"),
                ("export-wav-result", Text, "导出结果：路径 / 范围 / 真峰值 / LUFS / 参数（采样率 / 位深 / 声道 / 帧数）"),
                ("export-wav-open-folder-button", Button, "打开最近一次成功导出的输出目录"),
                ("export-wav-options-note", Text, "选项说明：留空或 auto 采用后端默认；非法值不落盘"),
                ("export-wav-progress", Text, "WAV 导出百分比（导出中且总量已知时显示 N%，否则不创建该节点）"),
                ("export-wav-run-button", Button, "按当前选项导出音频"),
                ("export-wav-cancel-button", Button, "取消导出"),
                ("export-wav-close-prompt", Region, "音频导出仍在后台进行"),
                (
                    "export-wav-cancel-and-close-button",
                    Button,
                    "取消导出并关闭",
                ),
                (
                    "export-wav-continue-background-button",
                    Button,
                    "继续后台，关闭设置",
                ),
                ("export-wav-overwrite-prompt", Region, "目标文件已存在"),
                ("export-wav-overwrite-confirm-button", Button, "覆盖并导出"),
                ("export-wav-overwrite-cancel-button", Button, "取消覆盖"),
            ],
        ),
        (
            "dialogs/otcp_dialog.slint",
            false,
            &[
                ("otcp-dialog", Region, "音高校正 (OTCP)"),
                ("otcp-close-button", Button, "关闭"),
                ("otcp-job-id-input", TextInput, "OTCP 任务号"),
                ("otcp-key-root-input", TextInput, "OTCP keyRoot"),
                ("otcp-scale-input", TextInput, "OTCP scale"),
                ("otcp-mode-input", TextInput, "OTCP mode"),
                ("otcp-tuning-hz-input", TextInput, "OTCP tuningHz"),
                ("otcp-submit-button", Button, "提交校正"),
                ("otcp-poll-button", Button, "查状态"),
                ("otcp-notes-button", Button, "读音符表"),
                ("otcp-deliver-button", Button, "取交付"),
                ("otcp-status", Text, "OTCP 状态"),
                ("otcp-notes-table", Region, "OTCP 音符表"),
            ],
        ),
        (
            "dialogs/phase_align_dialog.slint",
            false,
            &[
                ("phase-align-dialog", Region, "自动相位对齐"),
                ("phase-align-close-button", Button, "关闭"),
                ("phase-align-reference-input", TextInput, "基准轨"),
                ("phase-align-target-input", TextInput, "目标轨"),
                ("phase-align-max-lag-input", TextInput, "maxLagMs"),
                ("phase-align-apply-checkbox", Switch, "apply"),
                ("phase-align-run-button", Button, "测量并应用"),
                ("phase-align-cancel-button", Button, "取消"),
                ("phase-align-status", Text, "相位对齐状态"),
            ],
        ),
        (
            "console/piano_roll.slint",
            true,
            &[("piano-roll-playhead", Slider, "卷帘走带光标")],
        ),
        (
            "lower_dock.slint",
            true,
            &[("mixer-master-meter", ProgressIndicator, "主控电平表")],
        ),
        (
            "console/asset_pool_panel.slint",
            false,
            &[
                ("asset-pool-panel", Region, "素材池"),
                ("asset-pool-empty", Text, "尚无素材"),
                ("asset-pool-import-button", Button, "导入音频（用文件对话框挑一个 WAV 并作为片段导入）"),
                ("asset-pool-unreferenced", Text, "未引用资产读数"),
                ("asset-pool-cleanup-unused-button", Button, "清理未引用资产（先列清单，再确认删除）"),
            ],
        ),
        (
            "console/device_rack.slint",
            false,
            &[
                ("device-rack", Region, "设备机架"),
                ("device-eq-low-gain-panel", GroupBox, "EQ 低架增益 (eq_low_gain)"),
                ("device-eq-low-gain-slider", Slider, "EQ 低架增益"),
                ("device-rack-empty", Text, "无设备（点上方「装 EQ」或「装混响」）"),
                ("device-insert-actions", Region, "设备与片段操作"),
                ("device-insert-eq-button", Button, "装 EQ"),
                ("device-insert-reverb-button", Button, "装混响"),
                ("device-insert-delay-button", Button, "装延迟"),
                ("clip-create-button", Button, "新建空的 MIDI 片段"),
                ("master-device-rack", Region, "主总线设备链"),
                ("master-device-truncation-note", Text, "主总线设备链截断报数（还有几台未显示）"),
                ("master-device-insert-eq-button", Button, "给主总线装 EQ"),
                ("master-device-insert-reverb-button", Button, "给主总线装混响"),
                ("master-device-rack-empty", Text, "无设备（点上方「装 EQ」或「装混响」）"),
                ("master-device-eq-panel", GroupBox, "主总线 EQ 低架增益 (eq_low_gain)"),
                ("master-device-eq-slider", Slider, "主总线 EQ 低架增益"),
                ("instrument-install-status", Text, "装乐器的运行期回执（点击后出现；投影不携带）"),
                ("instrument-page-prev-button", Button, "上一页乐器"),
                ("instrument-page-next-button", Button, "下一页乐器"),
                ("device-plugin-host-placeholder-card", ListItem, "商业插件宿主卡片 (v2.0.0, 未实现)"),
                ("send-strip-rack", Region, "发送与轨路由"),
                ("send-empty-rack", Text, "无发送"),
                ("send-create-button-rack", Button, "新建发送"),
                ("track-routing-panel-rack", Region, "轨与路由"),
                ("track-create-midi-button-rack", Button, "新建 MIDI 轨"),
                ("track-create-audio-button-rack", Button, "新建音频轨"),
                ("track-create-aux-button-rack", Button, "新建辅助返回轨"),
                ("track-delete-button-rack", Button, "删除展示轨"),
            ],
        ),
        (
            "console/device_rack.slint",
            true,
            &[("device-rack-eq-curve", Image, "6 段 EQ 频响曲线")],
        ),
        (
            "console/routing_graph.slint",
            false,
            &[
                ("routing-graph", Region, "路由图"),
                ("routing-status", Text, "路由图状态"),
            ],
        ),
        (
            "dialogs/macro_panel.slint",
            false,
            &[
                ("macro-panel", Region, "宏面板"),
                ("macro-panel-close-button", Button, "关闭宏面板"),
                ("macro-panel-cascade-note", Text, "导出与实时监听都按级联求值"),
                ("macro-empty-state", Text, "这条轨没有宏"),
                ("macro-mapping-editor", Region, "映射编辑"),
                ("macro-mapping-editor-title", Text, "映射编辑"),
                ("macro-mapping-add", Button, "新增映射"),
                ("macro-mapping-close", Button, "关闭映射编辑"),
                ("macro-mapping-status", Text, "映射编辑状态"),
                ("macro-mapping-picker-title", Text, "选择映射目标"),
                ("macro-mapping-picker-empty", Text, "没有可映射的目标"),
            ],
        ),
        (
            "dialogs/mod_panel.slint",
            false,
            &[
                ("mod-panel", Region, "调制矩阵面板"),
                ("mod-panel-title", Text, "调制矩阵面板"),
                ("mod-panel-close", Button, "关闭调制矩阵面板"),
                ("mod-panel-source-cycle", Button, "切换调制源类型"),
                ("mod-panel-target-cycle", Button, "切换调制目标参数"),
                ("mod-panel-rate-down", Button, "降低调制速率"),
                ("mod-panel-rate-up", Button, "提高调制速率"),
                ("mod-panel-depth-down", Button, "减小调制深度"),
                ("mod-panel-depth-up", Button, "增大调制深度"),
                ("mod-panel-add-route", Button, "添加调制路由到当前轨道"),
            ],
        ),
        (
            "dialogs/chord_panel.slint",
            false,
            &[
                ("chord-panel", Region, "和弦轨道编辑器"),
                ("chord-panel-title", Text, "和弦轨道编辑器"),
                ("chord-panel-close", Button, "关闭和弦轨道编辑器"),
                ("chord-panel-symbol-input", TextInput, "和弦记号输入"),
                ("chord-panel-duration-cycle", Button, "切换和弦时值（拍数）"),
                ("chord-panel-add", Button, "在播放头添加和弦"),
                ("chord-panel-auto-detect", Button, "从 MIDI 音符自动识别和弦"),
                ("chord-panel-clear", Button, "清空全部和弦标记"),
                ("chord-panel-tab-chords", Tab, "和弦"),
                ("chord-panel-tab-lyrics", Tab, "歌词"),
                ("lyric-panel-input", TextInput, "歌词输入"),
                ("lyric-panel-add", Button, "在播放头添加歌词"),
                ("lyric-panel-clear", Button, "清空全部歌词"),
            ],
        ),
        (
            "dialogs/takes_panel.slint",
            false,
            &[
                ("takes-panel-dialog", Region, "多录音条与编排选段"),
                ("takes-panel", Region, "多录音条面板"),
                ("takes-panel-close", Button, "关闭多录音条面板"),
                ("takes-panel-add-copy", Button, "复制当前 Take 新增候选"),
                ("takes-panel-clear-comp", Button, "清除 Comp 选段区间"),
                ("takes-panel-dissolve", Button, "解散多录音条组"),
            ],
        ),
        (
            "dialogs/backup_restore_dialog.slint",
            false,
            &[
                ("backup-restore-dialog", Region, "从历史备份恢复"),
                ("backup-restore-panel", Region, "历史备份列表"),
                ("backup-restore-close", Button, "关闭历史备份对话框"),
            ],
        ),
        (
            "dialogs/musical_pr_drawer.slint",
            false,
            &[
                ("musical-pr-drawer", Region, "AI 编曲提案审核抽屉"),
                ("musical-pr-close-button", Button, "关闭提案抽屉"),
                ("musical-pr-diff-legend", Text, "视觉差异图例: 新增 / 删除 / 微调"),
                ("musical-pr-accept-button", Button, "采纳提案 (Shift+Enter)"),
                ("musical-pr-reject-button", Button, "放弃提案"),
            ],
        ),
        (
            "dialogs/undo_tree_modal.slint",
            false,
            &[
                ("undo-tree-modal", Region, "编曲线性撤销历史（提交、回滚、分支切换均未接线）"),
                ("undo-tree-panel", Region, "线性撤销历史面板"),
                ("undo-tree-commit-model-none-note", Text, "提交 / 回滚 / 分支切换未接线 · commitModel: none"),
                ("undo-tree-empty-state", Text, "还没有撤销记录。当前只有线性撤销；版本提交与分支切换未接线。"),
                ("undo-tree-truncation-note", Text, "更早的撤销记录未画出（截断报数）"),
                ("undo-tree-close-button", Button, "关闭时光机"),
                ("undo-tree-undo-button", Button, "撤销一步 (Cmd/Ctrl+Z)"),
                ("undo-tree-redo-button", Button, "重做一步 (Cmd/Ctrl+Shift+Z)"),
            ],
        ),
        (
            "dialogs/audio_settings_dialog.slint",
            false,
            &[
                ("audio-settings-dialog", Region, "音频设置弹窗（遮罩层）"),
                ("audio-settings-panel", Region, "音频设置面板（设备选择/状态/测试）"),
                ("audio-output-selector", Combobox, "输出设备选择（第一项 = 系统默认）"),
                ("audio-input-selector", Combobox, "输入设备选择（第一项 = 系统默认）"),
                ("audio-buffer-size-label", Text, "缓冲大小标签"),
                ("audio-buffer-size-selector", Combobox, "缓冲大小选择（档位 64/128/256/512/1024/2048 帧）"),
                ("audio-sample-rate-label", Text, "采样率标签"),
                ("audio-sample-rate-selector", Combobox, "采样率选择（首项 = 跟随工程，其后为设备支持的标准率）"),
                ("audio-sample-rate-text", Text, "工程/设备采样率读数（宿主供数）"),
                ("audio-sample-rate-notice", Text, "采样率不一致提示（一致时为空）"),
                ("audio-sample-rate-unsupported", Text, "设备不支持切换采样率文案（可切换时为空）"),
                ("audio-device-status", Text, "当前实际打开的输出设备状态行（宿主供数）"),
                ("audio-input-level-text", Text, "输入电平读数（dB，面板打开期间由临时输入流喂）"),
                ("audio-input-level-label", Text, "输入电平标签（T-FIX-153：与读数分行，不再重叠）"),
                ("audio-input-latency-label", Text, "输入延迟手填标签（毫秒）"),
                ("audio-input-latency-field", TextInput, "输入延迟手填框（毫秒；空串 = 未测量，录音时响亮提示未补偿）"),
                ("audio-settings-explainer", Text, "音频设置说明行（T-FIX-153：加高到 84px，长文案不再被裁）"),
                ("audio-test-tone-button", Button, "在所选输出设备上播放测试音（1 kHz / −12 dBFS / 约 1 秒）"),
                ("audio-refresh-devices-button", Button, "重新枚举音频设备"),
                ("audio-parallel-workers-button", Button, "切换音频多核并行工作线程档位（自动 / 单线程 / 1 / 2 / 4 / 8 核）"),
                ("audio-settings-close-button", Button, "关闭音频设置面板"),
            ],
        ),
        (
            "input_monitor_bar.slint",
            false,
            &[
                ("input-monitor-toggle", Button, "输入监听开关"),
                ("input-monitor-retry", Button, "输入设备失败后的重新探测入口"),
                ("input-monitor-level-text", Text, "常驻输入监听电平读数"),
                ("input-monitor-status", Text, "输入监听状态（开关/未 Arm/设备失败/引擎未接）"),
            ],
        ),
        (
            "dialogs/help_manual.slint",
            false,
            &[
                ("help-manual-dialog", Region, "用户手册对话框"),
                ("help-manual-panel", Region, "用户手册面板"),
                ("help-manual-close-button", Button, "关闭用户手册"),
                ("help-manual-scrollbar", Slider, "用户手册列表垂直滚动条（内容超出时可见）"),
            ],
        ),
        (
            "dialogs/help_shortcuts.slint",
            false,
            &[
                ("help-shortcuts-dialog", Region, "快捷键速查对话框"),
                ("help-shortcuts-panel", Region, "快捷键速查面板"),
                ("help-shortcuts-close-button", Button, "关闭快捷键速查"),
                ("help-shortcuts-scrollbar", Slider, "快捷键速查列表垂直滚动条（内容超出时可见）"),
            ],
        ),
        (
            "dialogs/onboarding_overlay.slint",
            false,
            &[
                ("onboarding-overlay", Region, "新手引导"),
                ("onboarding-card", Region, "新手引导卡片"),
                ("onboarding-next-button", Button, "引导下一步"),
                ("onboarding-back-button", Button, "引导上一步"),
                ("onboarding-skip-button", Button, "跳过引导"),
                ("onboarding-dismiss-button", Button, "不再显示引导"),
            ],
        ),
        (
            "dialogs/lessons_drawer.slint",
            false,
            &[
                ("lessons-drawer", Region, "教学课程抽屉"),
                ("lessons-close-button", Button, "关闭教学课程"),
                ("lessons-scrollbar", Slider, "教学课程列表垂直滚动条（内容超出时可见）"),
                ("lesson-step-progress", Text, "实测进度"),
                ("lesson-feedback", Text, "检查反馈"),
                ("lesson-check-step-button", Button, "完成本步（检查）"),
                ("lesson-exit-button", Button, "退出课程"),
            ],
        ),
        (
            "dialogs/humanize_dialog.slint",
            false,
            &[
                ("humanize-dialog", Region, "人性化 / 量化对话框"),
                ("humanize-panel", Region, "人性化 / 量化选项面板"),
                ("humanize-close-button", Button, "关闭人性化 / 量化对话框"),
                ("humanize-time-input", TextInput, "时值抖动量（ticks，非负整数）"),
                ("humanize-velocity-input", TextInput, "力度抖动量（0..=127）"),
                ("humanize-seed-input", TextInput, "基础种子（缺省工程种子，可显式改）"),
                ("quantize-grid-selector", Button, "量化网格音符值（1/1..1/64）"),
                ("quantize-grid-mode", Button, "量化网格修饰（均分 / 附点 / 三连音）"),
                ("quantize-swing-input", TextInput, "量化摇摆（0..=100%）"),
                ("quantize-strength-input", TextInput, "量化强度（0..=100%，100% = 完全贴格）"),
                ("humanize-apply-button", Button, "应用人性化"),
                ("quantize-apply-button", Button, "应用量化"),
                ("clear-micro-timing-button", Button, "清除微时值（T-FIX-675）"),
                ("humanize-error-line", Text, "人性化 / 量化失败原因（空 = 无失败）"),
                ("humanize-note-line", Text, "基础种子说明：同一基础种子在不同片段上产出相同的抖动序列；按轨派生由引擎接上"),
            ],
        ),
        (
            "dialogs/drum_gen_dialog.slint",
            false,
            &[
                ("drum-gen-dialog", Region, "鼓机生成对话框"),
                ("drum-gen-panel", Region, "鼓机生成面板"),
                ("drum-gen-close-button", Button, "关闭鼓机生成对话框"),
                ("drum-gen-open-pattern-button", Button, "打开步进网格"),
                ("drum-gen-complexity-knob", Slider, "复杂度大旋钮（0..=100，与 drum-gen-complexity-input 双向同步）"),
                ("drum-gen-intensity-knob", Slider, "强度大旋钮（0..=100，与 drum-gen-intensity-input 双向同步）"),
                ("drum-gen-swing-knob", Slider, "摇摆大旋钮（500..=700，与 drum-gen-swing-input 双向同步）"),
                ("drum-gen-bars-knob", Slider, "小节数大旋钮（1..=16，与 drum-gen-bars-input 双向同步）"),
                ("drum-gen-complexity-input", TextInput, "复杂度（0..=100，决定音符密度与鬼音）"),
                ("drum-gen-intensity-input", TextInput, "强度（0..=100，决定力度层级）"),
                ("drum-gen-swing-input", TextInput, "摇摆（千分比 500..=700，选风格时播种为该风格定值）"),
                ("drum-gen-bars-input", TextInput, "小节数（1..=16）"),
                ("drum-gen-seed-input", TextInput, "基础种子（缺省工程种子；同种子同参数逐字节可复现）"),
                ("drum-gen-note-line", Text, "可复现说明：同一种子与参数两次生成，片段逐字节一致"),
                ("drum-gen-fill-toggle", Button, "末小节填充开关（开 = 最后一小节换风格填充型）"),
                ("drum-gen-target-line", Text, "生成目标轨道（当前 MIDI 轨或新建鼓轨，宿主写明）"),
                ("drum-gen-selected-summary", Text, "已选鼓风格摘要"),
                ("drum-gen-apply-button", Button, "生成鼓型片段"),
                ("drum-gen-error-line", Text, "鼓机生成失败原因（空 = 无失败）"),
                ("drum-gen-kit-note", Text, "原声鼓组采样库提示（空 = 电子风格或采样已齐）"),
                ("drum-gen-receipt-line", Text, "鼓型生成成功回执（含所选风格与乐句角色；空 = 尚未生成）"),
            ],
        ),
        (
            "dialogs/template_chooser.slint",
            false,
            &[
                ("template-chooser-dialog", Region, "从模板新建选择器"),
                ("template-chooser-panel", Region, "模板列表面板"),
                ("template-chooser-close-button", Button, "关闭模板选择器"),
                ("template-chooser-list", List, "模板分组列表（工厂 / 我的 → 曲风 → 子曲风 → 模板名）"),
                ("template-chooser-search-field", TextInput, "模板选择器搜索框（按来源 / 曲风 / 子曲风 / 模板名过滤）"),
                ("template-chooser-scan-diagnostic", Text, "模板扫描诊断（根 / 目录 / 条目读取失败）"),
                ("template-chooser-empty-state", Text, "还没有任何模板（空态说明）"),
                ("template-chooser-truncation-note", Text, "未画出的模板行数（如实报数）"),
            ],
        ),
        (
            "dialogs/startup_chooser.slint",
            false,
            &[
                ("startup-chooser-dialog", Region, "启动工程选择器"),
                ("startup-chooser-panel", Region, "启动选择器面板"),
                ("startup-chooser-errors", Text, "演示读取失败"),
                ("startup-chooser-warnings", Text, "启动选择器警告"),
                ("startup-chooser-close-button", Button, "关闭选择器（保留占位工程）"),
                ("startup-open-notice", Text, "启动页：打开最近工程时的提示行"),
                ("startup-chooser-list", List, "启动选择器条目列表（最近 / 演示 / 模板分组）"),
                ("startup-chooser-search-field", TextInput, "启动选择器搜索框（按当前分类的字段过滤）"),
                ("startup-scan-status", Text, "启动选择器模板扫描状态文本"),
                ("startup-demo-view-shelf", Button, "演示分类视图切换：唱片架"),
                ("startup-demo-view-stack", Button, "演示分类视图切换：堆叠"),
                ("startup-chooser-empty-state", Text, "当前分类为空（空态说明）"),
                ("startup-chooser-truncation-note", Text, "未画出的选择器行数（如实报数）"),
                ("startup-empty-project", ListItem, "空工程入口（新建工程分类）"),
                ("startup-details-toggle", Button, "展开 / 收起新建工程详情"),
                ("startup-tempo-input", TextInput, "新工程速度（BPM）输入"),
                ("startup-tap-tempo-button", Button, "点按测速（Tap Tempo）"),
                ("startup-open-existing-button", Button, "打开已有工程…（文件选择器）"),
                ("startup-cancel-button", Button, "关闭选择器（保留占位工程）"),
                ("startup-confirm-button", Button, "确认打开 / 创建（主操作）"),
                ("startup-demo-download-bar", Text, "演示工程下载条（下什么 / 进度 / 取消 / 失败重试全程可见）"),
                ("startup-demo-download-progress", ProgressIndicator, "演示工程下载进度（进度文本与值）"),
                ("demo-download-fraction", ProgressIndicator, "演示工程下载进度条填充比例"),
                ("startup-open-progress-bar", ProgressIndicator, "打开工程进度（读盘 / 解码 / 核对）"),
                ("startup-open-cancel-button", Button, "取消打开工程"),
                ("startup-demo-confirm-panel", Text, "演示工程下载确认面板（下载并打开 / 取消）"),
                ("startup-demo-confirm-download-button", Button, "确认下载并打开演示工程"),
                ("startup-demo-confirm-cancel-button", Button, "取消演示工程下载确认"),
                ("startup-demo-download-button", Button, "下载 / 重试演示工程"),
                ("startup-demo-cancel-download-button", Button, "取消演示工程下载"),
                ("startup-demo-sound-panel", Text, "演示工程音源补装面板（进度 / 取消 / 失败重试）"),
                ("startup-demo-sound-progress", ProgressIndicator, "演示工程音源下载进度（第几件 / 包名 / 已下字节）"),
                ("startup-demo-sound-error", Text, "演示工程音源下载失败原因"),
                ("startup-demo-sound-cancel-button", Button, "取消演示工程音源下载"),
                ("startup-demo-sound-retry-button", Button, "重试演示工程音源下载"),
                ("startup-demo-sound-manual-button", Button, "手动选择音源（打开工程并进入救援页）"),
                ("startup-quick-builtin-demo", Button, "打开内置演示"),
                ("startup-quick-browse-demos", Button, "浏览演示包"),
                ("startup-demos-open-builtin", Button, "立即打开内置演示工程"),
            ],
        ),
        (
            "dialogs/save_as_template.slint",
            false,
            &[
                ("save-as-template-dialog", Region, "另存为模板对话框"),
                ("save-as-template-panel", Region, "另存为模板面板"),
                ("save-as-template-close-button", Button, "关闭另存为模板"),
                ("template-style-input", TextInput, "曲风（一级分类，可填新名新建分类）"),
                ("template-substyle-input", TextInput, "子曲风（二级分类，可填新名新建分类）"),
                ("template-name-input", TextInput, "模板名"),
                ("template-save-hint-line", Text, "已有模板分类提示"),
                ("template-save-exists-note", Text, "同名模板已存在提示（再点一次才覆盖）"),
                ("template-save-error-line", Text, "另存为模板失败原因（空 = 无失败）"),
                ("template-save-button", Button, "存为模板（同名时变覆盖确认）"),
            ],
        ),
        (
            "dialogs/rename_project_dialog.slint",
            false,
            &[
                ("rename-project-dialog", Region, "重命名工程对话框"),
                ("rename-project-panel", Region, "重命名工程面板"),
                ("rename-project-close-button", Button, "关闭重命名工程"),
                ("rename-project-input", TextInput, "工程标题输入框"),
                ("rename-project-error", Text, "重命名工程失败原因（空 = 无失败）"),
                ("rename-project-cancel-button", Button, "取消重命名工程"),
                ("rename-project-confirm-button", Button, "确认重命名工程"),
            ],
        ),
        (
            "dialogs/project_info_dialog.slint",
            false,
            &[
                ("project-info-dialog", Region, "工程信息对话框"),
                ("project-info-panel", Region, "工程信息面板"),
                ("project-info-close-button", Button, "关闭工程信息"),
                ("project-info-author-input", TextInput, "作者输入框"),
                ("project-info-description-input", TextInput, "工程描述输入框"),
                ("project-info-tags-input", TextInput, "工程标签输入框（每行一个）"),
                ("project-info-error", Text, "工程信息保存失败原因（空 = 无失败）"),
                ("project-info-cancel-button", Button, "取消工程信息编辑"),
                ("project-info-confirm-button", Button, "确认工程信息编辑"),
            ],
        ),
        (
            "dialogs/sound_library_dialog.slint",
            false,
            &[
                ("sound-library-dialog", Region, "音源管理对话框"),
                ("sound-library-panel", Region, "音源管理面板"),
                ("sound-library-close-button", Button, "关闭音源管理"),
                ("sound-library-status-line", Text, "音源管理状态行（空 = 无消息）"),
                ("sound-library-retry-button", Button, "重试获取下载目录"),
                ("sound-library-download-cancel-button", Button, "取消下载音源"),
                ("sound-library-scan-cancel-button", Button, "取消正在进行的音源库扫描"),
                ("sound-library-download-retry-button", Button, "下载失败后，再试一次这一件"),
                ("sound-library-delete-button", Button, "删除音源库"),
                ("sound-library-delete-confirm-button", Button, "确认删除音源库"),
                ("sound-library-delete-cancel-button", Button, "取消删除音源库"),
                ("sound-library-doctor-button", Button, "SFZ 体检（非官方库待检时出现）"),
                ("sound-library-doctor-confirm-button", Button, "确认开始 SFZ 体检"),
                ("sound-library-doctor-decline-button", Button, "不用了（拒绝 SFZ 体检，不再提示）"),
                ("sound-library-doctor-cancel-button", Button, "取消正在跑的 SFZ 体检（只在体检进行中出现）"),
                ("sound-library-download-button", Button, "下载音源包"),
                ("sound-library-pause-button", Button, "暂停下载（保留断点）"),
                ("sound-library-resume-button", Button, "继续下载（从断点续传）"),
                ("sound-library-cancel-button", Button, "取消下载（删除断点）"),
                ("sound-library-use-button", Button, "用这件音源到当前轨"),
                ("sound-library-use-installed-button", Button, "已装音源用到当前轨"),
                ("sound-library-search-input", TextInput, "搜索音源输入框"),
                ("sound-library-download-all-button", Button, "下载全部内置音源"),
                ("sound-library-audition-note", Text, "试听说明（当前构建未接入音频预览通道）"),
                ("sound-library-blocked", Text, "不可下载占位（登记信息不完整，含原因）"),
            ],
        ),
        (
            "dialogs/preset_library.slint",
            false,
            &[
                ("preset-library-dialog", Region, "原生预设库"),
                ("preset-library-panel", Region, "原生预设库面板"),
                ("preset-library-close-button", Button, "关闭原生预设库"),
                ("preset-library-bypass-toggle", Button, "旁通当前轨预设"),
                ("preset-library-search-input", TextInput, "预设搜索"),
                ("preset-library-search-clear", Button, "清除预设搜索"),
                ("preset-save-name-input", TextInput, "新预设名称"),
                ("preset-save-button", Button, "另存当前轨为预设"),
                ("preset-save-scope-track", Button, "整轨快照"),
                ("preset-save-scope-instrument", Button, "乐器调优"),
                ("preset-library-list", List, "预设列表"),
                ("preset-download-sample-library", Button, "下载采样库"),
            ],
        ),
    ];
    for &(component, dynamic_region, rows) in GROUPS {
        for &(id, kind, label) in rows {
            registry.add(id, kind, component, label, dynamic_region);
        }
    }
}

/// 泳道写模式开关标签里的“写入模式”九语词（顺序 = [`crate::cli::Language::ALL`]；
/// T-FIX-2016199 新撰）。
const WRITE_MODE_WORD_IN: [&str; 9] = [
    "写入模式",
    "Write mode",
    "Mode d'écriture",
    "Modo de escritura",
    "Modo de gravação",
    "書き込みモード",
    "쓰기 모드",
    "Режим записи",
    "Schreibmodus",
];
/// 见 [`WRITE_MODE_WORD_IN`]（读开关标签里的“读开关”）。
const READ_TOGGLE_WORD_IN: [&str; 9] = [
    "读开关",
    "Read toggle",
    "Bascule de lecture",
    "Conmutador de lectura",
    "Chave de leitura",
    "読み取り切替",
    "읽기 전환",
    "Переключатель чтения",
    "Lese-Schalter",
];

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
        register_static_elements(&mut registry);

        // T-FIX-2019737: 全量对账判据重建时发现的 26 个活 accessible-id
        // 此前未登记 (lower_dock 轨/发送区、startup 步进键等), 在此补齐;
        // 此后新增活 id 未登记会让
        // slint_accessible_ids_and_registry_cover_each_other 变红。
        for (id, kind, component, label) in [
            (
                "audio-output-silent-badge",
                ElementKind::Text,
                "app.slint",
                "没有可用的音频输出设备 · 播放将静音",
            ),
            (
                "toast-open-midi-settings-button",
                ElementKind::Button,
                "app.slint",
                "打开 MIDI 设置",
            ),
            (
                "macro-open-button",
                ElementKind::Button,
                "lower_dock.slint",
                "宏面板",
            ),
            (
                "mod-panel-open-button",
                ElementKind::Button,
                "lower_dock.slint",
                "调制矩阵面板",
            ),
            (
                "chord-panel-open-button",
                ElementKind::Button,
                "lower_dock.slint",
                "和弦轨道编辑器",
            ),
            (
                "control-room-solo-sip",
                ElementKind::Button,
                "control_room.slint",
                "独奏模式 SIP（原地独奏）",
            ),
            (
                "control-room-solo-pfl",
                ElementKind::Button,
                "control_room.slint",
                "独奏模式 PFL（推子前监听至 Cue）",
            ),
            (
                "control-room-solo-afl",
                ElementKind::Button,
                "control_room.slint",
                "独奏模式 AFL（推子后监听至 Cue）",
            ),
            (
                "control-room-cue-mute",
                ElementKind::Button,
                "control_room.slint",
                "Cue 耳机监听静音开关",
            ),
            (
                "control-room-cue-down",
                ElementKind::Button,
                "control_room.slint",
                "降低 Cue 耳机监听电平",
            ),
            (
                "control-room-cue-up",
                ElementKind::Button,
                "control_room.slint",
                "提高 Cue 耳机监听电平",
            ),
            (
                "control-room-talkback",
                ElementKind::Button,
                "control_room.slint",
                "对讲麦克风开关",
            ),
            (
                "control-room-talkback-dim",
                ElementKind::Button,
                "control_room.slint",
                "对讲时自动压低主监听",
            ),
            (
                "control-room-cue-on-main",
                ElementKind::Button,
                "control_room.slint",
                "Cue 试听路由至主输出（双声道声卡折返）",
            ),
            (
                "send-strip",
                ElementKind::Region,
                "lower_dock.slint",
                "发送与轨路由",
            ),
            (
                "track-routing-panel",
                ElementKind::Region,
                "lower_dock.slint",
                "轨与路由",
            ),
            (
                "track-routing-count",
                ElementKind::Text,
                "lower_dock.slint",
                "轨与路由计数",
            ),
            (
                "master-bus-label",
                ElementKind::Text,
                "lower_dock.slint",
                "主总线标签",
            ),
            (
                "track-create-midi-button",
                ElementKind::Button,
                "lower_dock.slint",
                "新建 MIDI 轨",
            ),
            (
                "track-create-audio-button",
                ElementKind::Button,
                "lower_dock.slint",
                "新建音频轨",
            ),
            (
                "track-create-aux-button",
                ElementKind::Button,
                "lower_dock.slint",
                "新建辅助返回轨",
            ),
            (
                "track-delete-button",
                ElementKind::Button,
                "lower_dock.slint",
                "删除展示轨",
            ),
            (
                "track-delete-reason",
                ElementKind::Text,
                "lower_dock.slint",
                "删除展示轨不可用原因",
            ),
            (
                "send-count",
                ElementKind::Text,
                "lower_dock.slint",
                "发送条数",
            ),
            (
                "send-empty",
                ElementKind::Text,
                "lower_dock.slint",
                "无发送",
            ),
            (
                "send-create-button",
                ElementKind::Button,
                "lower_dock.slint",
                "新建发送",
            ),
            (
                "send-create-reason",
                ElementKind::Text,
                "lower_dock.slint",
                "新建发送不可用原因",
            ),
            (
                "sample-library-status",
                ElementKind::Text,
                "lower_dock.slint",
                "采样库状态",
            ),
            (
                "sample-library-download-button",
                ElementKind::Button,
                "lower_dock.slint",
                "下载采样库",
            ),
            (
                "drum-gen-download-samples-button",
                ElementKind::Button,
                "dialogs/drum_gen_dialog.slint",
                "补装原声鼓采样库（约 443 MB）",
            ),
            (
                "export-wav-advanced-toggle",
                ElementKind::Switch,
                "dialogs/export_wav_dialog.slint",
                "高级：ADM 数据目录与测量",
            ),
            (
                "startup-key-prev-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "调号上一个",
            ),
            (
                "startup-key-next-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "调号下一个",
            ),
            (
                "startup-time-num-prev-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "拍号分子减小",
            ),
            (
                "startup-time-num-next-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "拍号分子增大",
            ),
            (
                "startup-time-den-prev-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "拍号分母减小",
            ),
            (
                "startup-time-den-next-button",
                ElementKind::Button,
                "dialogs/startup_chooser.slint",
                "拍号分母增大",
            ),
        ] {
            registry.add(id, kind, component, label, false);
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
        registry.add_known_absent(
            "transport-metronome-narrow-button",
            ElementKind::Button,
            "节拍器开关：开 / 关 (Cmd/Ctrl+Alt+N)",
            "窄档节拍器键只在已退役的 transport.slint 里，活顶栏入口是 transport-metronome-button",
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
        registry.add_known_absent(
            "transport-ai-drawer-button",
            ElementKind::Button,
            "AI 协作栏抽屉",
            "顶栏没有 AI 抽屉键",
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
        for (track_index, track) in view.tracks.iter().enumerate() {
            registry.add(
                &format!("track-{track_index}-header"),
                ElementKind::ListItem,
                "arrangement.slint",
                &format!("轨道包头 {}", track.name),
                false,
            );
            registry.add(
                &format!("track-{track_index}-frozen-badge"),
                ElementKind::Text,
                "arrangement.slint",
                &format!("轨道 {} 已冻结", track.name),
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

        let lang = crate::host::current_language();
        let lang_index = lang.index();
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
                    "{} · {} {} {}",
                    lane.track_name,
                    lane.target_label,
                    WRITE_MODE_WORD_IN[lang_index],
                    lane.write_short_in(lang)
                ),
                false,
            );
            registry.add(
                &crate::automation::read_toggle_element_id(lane.track_index, &lane.target_key),
                ElementKind::Button,
                "arrangement.slint",
                &format!(
                    "{} · {} {} {}",
                    lane.track_name,
                    lane.target_label,
                    READ_TOGGLE_WORD_IN[lang_index],
                    lane.read_label
                ),
                false,
            );
            registry.add(
                &crate::automation::fold_toggle_element_id(lane.track_index, &lane.target_key),
                ElementKind::Button,
                "arrangement.slint",
                &format!(
                    "{} · {} {}",
                    lane.track_name,
                    lane.target_label,
                    crate::tr!("折叠泳道")
                ),
                false,
            );
        }

        for (tool_index, name) in TOOL_NAMES.iter().enumerate() {
            registry.add(
                &format!("piano-roll-tool-{name}-button"),
                ElementKind::Button,
                "console/piano_roll.slint",
                &format!("卷帘工具 {name} ({})", tool_index + 1),
                false,
            );
        }
        for (id, label) in [
            ("piano-roll-zoom-h-out", "卷帘横向缩小"),
            ("piano-roll-zoom-h-in", "卷帘横向放大"),
            ("piano-roll-zoom-v-out", "卷帘纵向缩小"),
            ("piano-roll-zoom-v-in", "卷帘纵向放大"),
            ("piano-roll-zoom-reset", "卷帘缩放复位 1:1"),
            ("piano-roll-zoom-percent", "卷帘横向缩放百分比"),
        ] {
            registry.add(
                id,
                ElementKind::Button,
                "console/piano_roll.slint",
                label,
                false,
            );
        }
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

        for (note_index, note) in view.notes.iter().enumerate() {
            registry.add(
                &format!("note-{}-rect", note.id),
                ElementKind::ListItem,
                "console/piano_roll.slint",
                &format!("音符 {note_index}"),
                false,
            );
        }
        for velocity_index in 0..view.notes.len() {
            registry.add(
                &format!("velocity-{velocity_index}-bar"),
                ElementKind::Slider,
                "console/piano_roll.slint",
                &format!("力度条 {velocity_index}"),
                false,
            );
        }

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
                &format!("track-{track_index}-mixer-input-routing"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("轨道 {} 硬件输入通道 (调音台)", track.name),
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
            "asset-pool-count",
            ElementKind::Text,
            "console/asset_pool_panel.slint",
            &format!("素材 {} 条", view.asset_pool.len()),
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
            "sample-library-download-button-rack",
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
            "sample-library-status-rack",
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
            registry.add(
                &format!("device-{device_index}-open-editor"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("打开设备原生界面 {}", row.name),
                false,
            );
            registry.add(
                &format!("device-{device_index}-sidechain-cycle"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("侧链键源 {}", row.name),
                false,
            );
            registry.add(
                &format!("device-{device_index}-comp-ratio"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("压缩比 {}", row.name),
                false,
            );
        }

        registry.add(
            "send-count-rack",
            ElementKind::Text,
            "console/device_rack.slint",
            &format!("{} 条发送", view.sends.len()),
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
            "send-create-reason-rack",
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
            "macro-open-button-rack",
            ElementKind::Button,
            "console/device_rack.slint",
            &format!("打开宏面板（{} 个宏）", view.macros.len()),
            false,
        );
        registry.add(
            "macro-panel-title",
            ElementKind::Text,
            "dialogs/macro_panel.slint",
            &format!("宏面板，{}", view.device_track_label),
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
            "track-routing-count-rack",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.track_count_label,
            false,
        );
        registry.add(
            "master-bus-label-rack",
            ElementKind::Text,
            "console/device_rack.slint",
            &view.master_bus_label,
            false,
        );
        let track_delete_reason_label = if view.track_delete_reason.is_empty() {
            "删除展示轨可用（无不可用原因）".to_owned()
        } else {
            view.track_delete_reason.clone()
        };
        registry.add(
            "track-delete-reason-rack",
            ElementKind::Text,
            "console/device_rack.slint",
            &track_delete_reason_label,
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
            "musical-pr-resolve-unavailable",
            ElementKind::Text,
            "dialogs/musical_pr_drawer.slint",
            crate::proposals::NO_WRITE_SOURCE_REASON,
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
        for (id, kind, label) in [
            (
                "midi-input-settings-dialog",
                ElementKind::Region,
                "MIDI 输入设置",
            ),
            (
                "midi-input-settings-panel",
                ElementKind::Region,
                "MIDI 输入设置面板",
            ),
            (
                "midi-input-settings-status",
                ElementKind::Text,
                "MIDI 输入状态",
            ),
            ("midi-input-refresh", ElementKind::Button, "刷新 MIDI 设备"),
            ("midi-input-disable", ElementKind::Button, "停用 MIDI 输入"),
            (
                "midi-input-port-scrollbar",
                ElementKind::Slider,
                "MIDI 输入端口列表垂直滚动条（内容超出时可见）",
            ),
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
                "midi-output-settings-panel",
                ElementKind::Region,
                "MIDI 输出设置面板",
            ),
            (
                "midi-output-settings-status",
                ElementKind::Text,
                "MIDI 输出状态",
            ),
            (
                "midi-output-clock-host-hint",
                ElementKind::Text,
                "MIDI 时钟主机提示",
            ),
            ("midi-output-refresh", ElementKind::Button, "刷新 MIDI 设备"),
            ("midi-output-disable", ElementKind::Button, "停用 MIDI 输出"),
            (
                "midi-output-port-scrollbar",
                ElementKind::Slider,
                "MIDI 输出端口列表垂直滚动条（内容超出时可见）",
            ),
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
        for (id, kind, label) in [
            ("about-dialog", ElementKind::Region, "关于"),
            ("about-panel", ElementKind::Region, "关于面板"),
            ("about-close-button", ElementKind::Button, "关闭关于对话框"),
        ] {
            registry.add(id, kind, "dialogs/about_dialog.slint", label, false);
        }
        for param_index in 0..25 {
            registry.add(
                &format!("mixer-strip-param-{param_index}-value"),
                ElementKind::TextInput,
                "lower_dock.slint",
                &format!("通道条参数 {param_index} 的值"),
                false,
            );
            registry.add(
                &format!("mixer-strip-param-{param_index}-apply"),
                ElementKind::Button,
                "lower_dock.slint",
                &format!("写入通道条参数 {param_index}"),
                false,
            );
        }
        for (id, label) in [
            ("export-wav-range-all", "导出范围：全曲"),
            ("export-wav-range-cycle", "导出范围：当前循环区间"),
            ("export-wav-range-selection", "导出范围：当前选中片段"),
            ("export-wav-range-section", "导出范围：按章节区段"),
            ("export-wav-range-custom", "导出范围：自定义起止"),
            ("export-wav-range-cue", "导出范围：Cue 区间"),
            ("export-wav-section-button", "导出范围章节选择按钮"),
            ("export-wav-custom-start-input", "自定义导出起点输入框"),
            ("export-wav-custom-end-input", "自定义导出终点输入框"),
            ("browser-tag-all", "浏览器筛选：全部"),
            ("browser-tag-instrument", "浏览器筛选：乐器"),
            ("browser-tag-effect", "浏览器筛选：效果器"),
            ("browser-tag-sample", "浏览器筛选：采样"),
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
        for (index, chapter) in crate::manual::CHAPTERS.iter().enumerate() {
            registry.add(
                &format!("help-manual-chapter-{index}"),
                ElementKind::Button,
                "dialogs/help_manual.slint",
                chapter.title,
                false,
            );
        }
        for lesson in crate::lessons::catalog() {
            registry.add(
                &format!("lesson-row-{}", lesson.id),
                ElementKind::Button,
                "dialogs/lessons_drawer.slint",
                "教学课程行",
                false,
            );
        }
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
            "tab-waveform",
            "tab-routing",
            "file-open",
            "file-save",
            "file-save-as",
            "file-new-from-template",
            "open-export-wav",
            "export-stems",
            "export-midi",
            "import-audio",
            "import-midi",
            "edit-copy",
            "edit-cut",
            "edit-paste",
            "undo-step",
            "redo-step",
            "open-quantize",
            "open-humanize",
            "transport-play",
            "transport-stop",
            "transport-loop",
            "transport-metronome",
            "transport-rewind",
            "transport-count-in",
            "toggle-scroll-in-play",
            "track-add-audio",
            "track-add-aux",
            "track-duplicate",
            "track-delete",
            "transport-locate",
            "toggle-inspector",
            "toggle-browser",
            "toggle-automation",
            "toggle-clip-matrix",
            "toggle-control-room",
            "zoom-to-fit",
            "help-manual",
            "help-shortcuts",
            "help-lessons",
            "help-onboarding",
            "help-about",
            "open-sound-library",
        ] {
            registry.add(
                &format!("command-palette-{cmd_id}"),
                ElementKind::ListItem,
                "modals.slint",
                &format!("命令面板命令 {cmd_id}"),
                false,
            );
        }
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
        for row_index in 0..crate::startup_chooser::CHOOSER_MAX_ROWS {
            registry.add(
                &format!("startup-stack-info-{row_index}"),
                ElementKind::Text,
                "dialogs/startup_chooser.slint",
                &format!("堆叠模式第 {row_index} 行的选中信息块"),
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

        for (id, label) in [
            ("dock-tab-stacked", "设备堆叠"),
            ("dock-tab-devices", "设备机架"),
            ("dock-tab-mixer", "混音控制台"),
            ("dock-tab-pianoroll", "钢琴卷帘"),
            ("dock-tab-routing", "路由图"),
        ] {
            registry.add(id, ElementKind::Tab, "lower_dock.slint", label, false);
        }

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
                "arrangement-track-context-color",
                "编曲轨道头右键菜单：更换轨道颜色",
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
                "arrangement-track-context-duplicate",
                "编曲轨道头右键菜单：复制当前选中轨道",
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
            (
                "arrangement-track-context-instrument-delay",
                "编曲轨道头右键菜单：插入乒乓延迟 Delay",
            ),
            (
                "arrangement-track-context-instrument-gate",
                "编曲轨道头右键菜单：插入噪声门 Noise Gate",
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
                "arrangement-clip-context-takes",
                "编曲片段右键菜单：多录音条与编排选段",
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
                "arrangement-clip-context-mute",
                "编曲片段右键菜单：静音片段",
            ),
            (
                "arrangement-clip-context-solo",
                "编曲片段右键菜单：独奏片段",
            ),
            (
                "arrangement-clip-context-reverse",
                "编曲片段右键菜单：反转片段（音频）",
            ),
            (
                "arrangement-clip-context-normalize-peak",
                "编曲片段右键菜单：峰值归一化（-1 dB）",
            ),
            (
                "arrangement-clip-context-gain-apply",
                "编曲片段右键菜单：应用片段增益",
            ),
            (
                "arrangement-clip-context-spectral-denoise",
                "编曲片段右键菜单：频谱降噪",
            ),
            (
                "arrangement-clip-context-strip-silence",
                "编曲片段右键菜单：静音剪切（拆分有效片段）",
            ),
            (
                "arrangement-clip-context-trim-silence",
                "编曲片段右键菜单：首尾静音裁剪",
            ),
            (
                "arrangement-clip-context-separate-stems",
                "编曲片段右键菜单：分离 4 轨 Stem",
            ),
        ] {
            registry.add(id, ElementKind::Button, "arrangement.slint", label, false);
        }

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
pub const SLINT_MANIFEST: [&str; 61] = [
    "app.slint",
    "transport.slint",
    "status_bar.slint",
    "input_monitor_bar.slint",
    "tokens.slint",
    "workspace/session_view.slint",
    "workspace/song_overview_panel.slint",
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
    "dialogs/mod_panel.slint",
    "dialogs/chord_panel.slint",
    "dialogs/takes_panel.slint",
    "dialogs/backup_restore_dialog.slint",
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
    "dialogs/about_dialog.slint",
    "list_scroll_hint.slint",
];

#[cfg(test)]
mod tests {
    use super::{ElementKind, ElementMeta, ElementRegistry, is_well_formed_id};

    /// T-FIX-2019851: 控制室归零必须同步关闭引擎 DIM/MONO/SIDE ——
    /// 归零 clicked 处理块内, 每个开着的开关置 false 后须走既有
    /// toggle 回调 (host 读属性推引擎); 只置 UI 属性不调回调时
    /// MonitorControls 仍开, 本判据变红。
    #[test]
    fn control_room_reset_syncs_engine_monitor_switches_off() {
        let control_room = include_str!("../ui/control_room.slint");
        let reset = control_room
            .split("cr_reset_t := TouchArea {")
            .nth(1)
            .expect("control_room.slint 必须有归零 TouchArea cr_reset_t");
        let reset_block = reset
            .split("root.execute-action(\"master-reset-fader\");")
            .next()
            .expect("归零处理块必须以 master-reset-fader 收尾");
        for (prop, callback) in [
            ("is-dim", "toggle-dim"),
            ("is-mono", "toggle-mono"),
            ("is-side", "toggle-side"),
        ] {
            let guarded = format!("if root.{prop} {{");
            let cleared = format!("root.{prop} = false;");
            let synced = format!("root.{callback}();");
            let guard_at = reset_block
                .find(&guarded)
                .unwrap_or_else(|| panic!("归零块缺 {prop} 守卫: {guarded}"));
            let clear_at = reset_block
                .find(&cleared)
                .unwrap_or_else(|| panic!("归零块缺 {prop} 置 false: {cleared}"));
            let sync_at = reset_block
                .find(&synced)
                .unwrap_or_else(|| panic!("归零块缺 {prop} 引擎同步回调: {synced}"));
            assert!(
                guard_at < clear_at && clear_at < sync_at,
                "归零块 {prop} 顺序须为守卫 -> 置 false -> toggle 回调"
            );
        }
    }

    /// T-FIX-2016877 F-04: elements 清单里撤销/重做标签必须与
    /// transport_bar.slint 的 accessible-label 逐字一致 (单一事实源
    /// 是 UI 标签; 注册表标签漂移时本判据变红)。
    #[test]
    fn undo_redo_labels_match_transport_bar_accessible_labels() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        let registry = ElementRegistry::demo();
        for id in ["transport-undo-button", "transport-redo-button"] {
            let label = &registry
                .get(id)
                .unwrap_or_else(|| panic!("registry missing {id}"))
                .label;
            // UI 侧修饰键走 ShortcutText.modifier 参数化 ({0})，注册表
            // 标签写展开形 Cmd/Ctrl；比对前把展开形折回占位符。
            let templated = label.replace("Cmd/Ctrl", "{0}");
            let needle = format!("accessible-label: @tr(\"{templated}\",");
            assert!(
                transport_bar.contains(&needle),
                "{id} registry label {label:?} has no verbatim \
                 accessible-label in transport_bar.slint"
            );
        }
    }

    /// T-FIX-2019850: 工具栏撤销/重做（及顺扫同类的录音）按钮的
    /// accessible-enabled 必须与 TouchArea 的 enabled 条件同源接线，
    /// 否则无可撤/无可重做/录音启动中时 UIA IsEnabled 仍报 True，
    /// 与已置灰的菜单/TouchArea 不一致。去掉任一接线本判据变红。
    #[test]
    fn transport_conditional_buttons_pin_accessible_enabled_wiring() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        let lines: Vec<&str> = transport_bar.lines().collect();
        for (id, wiring) in [
            (
                "transport-undo-button",
                "accessible-enabled: root.undo-can-undo;",
            ),
            (
                "transport-redo-button",
                "accessible-enabled: root.undo-can-redo;",
            ),
            (
                "transport-record-button",
                "accessible-enabled: !root.record-starting;",
            ),
        ] {
            let id_line = lines
                .iter()
                .position(|line| line.contains(&format!("accessible-id: \"{id}\";")))
                .unwrap_or_else(|| panic!("transport_bar.slint missing {id}"));
            assert!(
                lines[id_line..lines.len().min(id_line + 8)]
                    .iter()
                    .any(|line| line.trim() == wiring),
                "{id} must pin `{wiring}` on its accessible Rectangle"
            );
        }
    }

    /// T-FIX-2021352: 标记改名两个输入框（内联与溢出层）的 Enter
    /// 提交都须无条件把草稿转发宿主，空名由宿主与纯空格同一口径
    /// 响亮拒绝；内联框此前以非空守卫吞掉空名提交、只关编辑框
    /// 零反馈。任一 accepted 块恢复非空守卫或宿主空名提示缺失，
    /// 本判据变红。
    #[test]
    fn marker_rename_enter_forwards_empty_draft_to_host_rejection() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        for field in [
            "transport-marker-rename-field",
            "transport-overflow-marker-rename-field",
        ] {
            let field_at = transport_bar
                .find(&format!("accessible-id: \"{field}\""))
                .unwrap_or_else(|| panic!("transport_bar.slint missing {field}"));
            let after_field = &transport_bar[field_at..];
            let accepted_at = after_field
                .find("accepted => {")
                .unwrap_or_else(|| panic!("{field} missing accepted handler"));
            let accepted = &after_field[accepted_at..];
            // accepted 块本体远短于此窗口；守卫若恢复必在块首出现。
            let accepted_block = &accepted[..accepted.len().min(600)];
            assert!(
                accepted_block.contains("root.marker-rename(root.marker-rename-draft);"),
                "{field} accepted must forward the draft to the host"
            );
            assert!(
                !accepted_block.contains("marker-rename-draft != \"\""),
                "{field} accepted must not guard on a non-empty draft: \
                 an empty submit would close silently with no feedback"
            );
        }
        let host = include_str!("host/devices_transport.rs");
        assert!(
            host.contains("new_label.trim().is_empty()") && host.contains("标记名称不能为空"),
            "host marker rename must loudly reject empty and blank names"
        );
    }

    /// T-FIX-2021354: 零宽名重命名与同 tick 新增标记此前只报
    /// 「被模型拒绝了」泛化黑话。宿主须在提交前按情形给具体原因
    /// 与可操作指引：零宽/不可见名、首尾空格名、同 tick 已有标记
    /// （新增与移动共用点名提示）。任一预检或文案缺失，本判据变红；
    /// 正常路径不受影响由模型层 marker 测试覆盖。
    #[test]
    fn marker_rejection_reasons_are_specific_not_generic() {
        let host = include_str!("host/devices_transport.rs");
        for needle in [
            "has_visible_base(&new_label)",
            "is_invisible_or_control",
            "标记名称须含可见文字，且不得含零宽或不可见字符，未改名。请改用可见文字。",
            "标记名称首尾不能有空格，未改名。请删掉首尾空格后重试。",
            "report_marker_tick_occupied",
            "{}未生效：此处已有标记「{}」（tick {}）。请换一个位置，或先重命名/删除已有标记。",
        ] {
            assert!(
                host.contains(needle),
                "host marker actions must give the specific rejection reason: {needle}"
            );
        }
        // 新增与移动两条路径都须走同 tick 点名提示，而非泛化回执。
        assert_eq!(
            host.matches("report_marker_tick_occupied(&ui").count(),
            2,
            "marker add and move must both name the occupying marker"
        );
    }

    /// T-FIX-2020935: 播放条必须提供可发现的 placement cue 新建/重命名/
    /// 删除入口与编辑框（确认提交、Esc 取消、超长粘贴/草稿回退），并转发
    /// 到宿主以 SetClipPlacementCue 真实写入工程；任一控件、转发、宿主回调
    /// 或写入操作缺失，本判据变红。
    #[test]
    fn placement_cue_gui_crud_wiring_pin() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        for id in [
            "cue-add",
            "cue-rename",
            "transport-cue-rename-field",
            "cue-delete",
        ] {
            assert!(
                transport_bar.contains(&format!("accessible-id: \"{id}\";")),
                "transport_bar.slint missing placement cue control {id}"
            );
        }
        for callback in [
            "callback cue-add();",
            "callback cue-delete();",
            "callback cue-rename-begin();",
            "callback cue-rename(string);",
            "callback cue-rename-paste-check() -> bool;",
            "callback cue-rename-validate(string) -> bool;",
        ] {
            assert!(
                transport_bar.contains(callback),
                "transport_bar.slint missing {callback}"
            );
        }
        let field_at = transport_bar
            .find("accessible-id: \"transport-cue-rename-field\";")
            .expect("transport_bar.slint missing cue rename field");
        let field = &transport_bar[field_at..transport_bar.len().min(field_at + 2200)];
        assert!(
            field.contains("root.cue-rename(root.cue-rename-draft);")
                && field.contains("root.cue-rename-paste-check() ? accept : reject;")
                && field.contains("event.text == Key.Escape"),
            "cue rename field must guard paste, submit, and cancel on Esc"
        );
        assert!(
            transport_bar.contains("root.cue-rename-validate(root.cue-rename-draft)"),
            "cue rename draft changes must validate through the host"
        );
        let app = include_str!("../ui/app.slint");
        for forward in [
            "cue-add => { root.cue-add(); }",
            "cue-delete => { root.cue-delete(); }",
            "cue-rename-begin => { root.cue-rename-begin(); }",
            "cue-rename(value) => { root.cue-rename(value); }",
            "cue-rename-paste-check() => { return root.cue-rename-paste-check(); }",
            "cue-rename-validate(value) => { return root.cue-rename-validate(value); }",
        ] {
            assert!(
                app.contains(forward),
                "app.slint missing forward: {forward}"
            );
        }
        let host = include_str!("host/devices_transport.rs");
        for wiring in [
            "ui.on_cue_add({",
            "ui.on_cue_rename_begin({",
            "ui.on_cue_rename_validate({",
            "ui.on_cue_rename_paste_check({",
            "ui.on_cue_rename({",
            "ui.on_cue_delete({",
            "Op::SetClipPlacementCue",
        ] {
            assert!(
                host.contains(wiring),
                "host placement cue wiring missing: {wiring}"
            );
        }
    }

    /// T-FIX-2021355: 打开标记重命名编辑（内联入口与溢出层输入框
    /// 获焦）都须通知宿主锁定目标标记身份，提交只消费锁定身份；
    /// 任一 begin 通知或宿主锁定消费缺失，播放中跨标记提交会漂移
    /// 改错标记，本判据变红。
    #[test]
    fn marker_begin_notification_wiring_pin() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        let enter_at = transport_bar
            .find("public function enter-marker-rename-edit()")
            .expect("transport_bar.slint missing enter-marker-rename-edit");
        let enter_block = &transport_bar[enter_at..transport_bar.len().min(enter_at + 600)];
        assert!(
            enter_block.contains("root.marker-rename-begin();"),
            "opening inline marker rename must lock the target identity"
        );
        let overflow_at = transport_bar
            .find("transport-overflow-marker-rename-field")
            .expect("transport_bar.slint missing overflow rename field");
        let overflow_block =
            &transport_bar[overflow_at..transport_bar.len().min(overflow_at + 900)];
        assert!(
            overflow_block.contains("focus-gained => {")
                && overflow_block.contains("root.marker-rename-begin();"),
            "focusing the overflow rename field must lock the target identity"
        );
        let app = include_str!("../ui/app.slint");
        assert!(
            app.contains("marker-rename-begin => { root.marker-rename-begin(); }"),
            "app.slint must forward marker-rename-begin to the host"
        );
        let host = include_str!("host/devices_transport.rs");
        assert!(
            host.contains("ui.on_marker_rename_begin({")
                && host.contains("rename_lock.borrow_mut().take()")
                && host.contains("marker_rename_submit_id(&project.markers, locked, from)"),
            "host must lock on begin and submit only the locked marker"
        );
    }

    /// T-FIX-2020875: 播放标记改名输入框收到 Ctrl/Cmd+V 时须先让宿主
    /// 预检剪贴板字符数（4000/5000 超长粘贴在进入 TextInput 前拦截并报
    /// 上限），草稿变更也须经宿主字符校验回退上一合法值，避免超长文本
    /// 触发 Slint TextInput/parley 光标坐标链的 euclid cast panic（exit 101）。
    #[test]
    fn marker_rename_long_paste_guard_wiring_pin() {
        let transport_bar = include_str!("../ui/transport_bar.slint");
        for needle in [
            "changed marker-rename-draft => {",
            "root.marker-rename-validate(root.marker-rename-draft)",
            "root.marker-rename-draft = root.marker-rename-last-valid;",
            "root.marker-rename-last-valid = \"\";",
        ] {
            assert!(
                transport_bar.contains(needle),
                "marker rename draft guard missing in transport_bar.slint: {needle}"
            );
        }
        for field in [
            "transport-marker-rename-field",
            "transport-overflow-marker-rename-field",
        ] {
            let field_at = transport_bar
                .find(&format!("accessible-id: \"{field}\""))
                .unwrap_or_else(|| panic!("transport_bar.slint missing {field}"));
            let after_field = &transport_bar[field_at..];
            let key_at = after_field
                .find("key-pressed(event) => {")
                .unwrap_or_else(|| panic!("{field} missing key-pressed handler"));
            let block = &after_field[key_at..after_field.len().min(key_at + 1600)];
            assert!(
                block.contains("root.marker-rename-paste-check() ? accept : reject;"),
                "{field} must block overlong clipboard paste before TextInput insertion"
            );
            assert!(
                block.contains("event.text == \"v\" || event.text == \"V\""),
                "{field} paste guard must match Ctrl/Cmd+V"
            );
        }
        let app = include_str!("../ui/app.slint");
        for needle in [
            "callback marker-rename-paste-check() -> bool;",
            "callback marker-rename-validate(string) -> bool;",
            "return root.marker-rename-paste-check();",
            "return root.marker-rename-validate(value);",
        ] {
            assert!(
                app.contains(needle),
                "app.slint must forward marker rename guard: {needle}"
            );
        }
        let host = include_str!("host/devices_transport.rs");
        for needle in [
            "ui.on_marker_rename_validate({",
            "ui.on_marker_rename_paste_check({",
            "marker_rename_overlong_chars(&text)",
            "arboard::Clipboard::new().ok()?.get_text().ok()",
            "marker_rename_paste_4000_and_5000_chars_rejected_with_limit",
        ] {
            assert!(
                host.contains(needle),
                "host marker rename guard missing: {needle}"
            );
        }
    }

    /// T-FIX-2019857: 自动化读开启时推子帽位置必须跟随 effective 值 ——
    /// lower_dock 须声明 track-volume-fractions 入参、帽 y 须读该列
    /// （与 dB 文本/无障碍值的 effective 口径同源），且 app.slint 的
    /// UnifiedLowerDock 挂载须把根列传进去；任一接线缺失时帽位回静态
    /// trk.volume_db，本判据变红。
    #[test]
    fn dock_fader_cap_follows_effective_volume_fraction() {
        let lower_dock = include_str!("../ui/lower_dock.slint");
        assert!(
            lower_dock.contains("in property <[float]> track-volume-fractions: [];"),
            "UnifiedLowerDock must declare the track-volume-fractions input"
        );
        let lines: Vec<&str> = lower_dock.lines().collect();
        let fader_line = lines
            .iter()
            .position(|line| {
                line.contains("accessible-id: \"track-\" + (trk.id - 1) + \"-dock-fader\";")
            })
            .expect("lower_dock.slint missing dock fader accessible-id");
        assert!(
            lines[fader_line..lines.len().min(fader_line + 80)]
                .iter()
                .any(|line| line.contains("root.track-volume-fractions[tidx]")),
            "dock fader cap y must read root.track-volume-fractions[tidx] (effective), \
             not only the static trk.volume_db"
        );
        let app = include_str!("../ui/app.slint");
        assert_eq!(
            app.matches("track-volume-fractions: root.track-volume-fractions;")
                .count(),
            1,
            "app.slint must pass track-volume-fractions to the live \
             UnifiedLowerDock mount"
        );
    }

    /// T-FIX-2016697 判据②：导出对话框的采样率组合框在元素注册表里的标签必须点满
    /// 对话框实际提供的六项（auto + 五档固定率），且与 `export_wav_dialog.slint`
    /// 的 `sample-rate-options` 同源 —— 漏一档即红。
    #[test]
    fn export_sample_rate_label_lists_every_dialog_option() {
        let dialog = include_str!("../ui/dialogs/export_wav_dialog.slint");
        let options_line = dialog
            .lines()
            .find(|line| line.contains("sample-rate-options"))
            .expect("导出对话框必须声明 sample-rate-options");
        let registry = ElementRegistry::demo();
        let entry = registry
            .get("export-wav-sample-rate-input")
            .expect("注册表必须登记导出采样率组合框");
        // batch128 起对话框不再写死六档，而是 auto + 当前工程采样率，由宿主注入。
        assert!(
            options_line.contains("\"auto\""),
            "对话框选项必须保留 auto: {options_line}"
        );
        let app = include_str!("../ui/app.slint");
        assert!(
            app.contains("sample-rate-options: root.export-wav-sample-rate-options;"),
            "app.slint 必须把 export-wav-sample-rate-options 挂进导出对话框"
        );
        let host = include_str!("host/exports_library.rs");
        assert!(
            host.contains("std::iter::once(\"auto\".to_owned())")
                && host.contains(".map(|(_, _, hz)| hz.to_string())"),
            "宿主必须按 auto + 当前工程采样率注入选项"
        );
        for option in ["auto", "44100", "48000", "88200", "96000", "192000"] {
            assert!(
                entry.label.contains(option),
                "注册表标签缺 {option}: {}",
                entry.label
            );
        }
    }

    /// T-FIX-2021303: the export cancel button was 76px wide, clipping
    /// localized labels (de "Export abbrechen", es "Cancelar
    /// exportación") at font-size-xs. It must stay wide enough for the
    /// longest locale label and keep its right-edge anchoring in sync.
    #[test]
    fn t20270102_export_cancel_button_fits_localized_labels() {
        let dialog = include_str!("../ui/dialogs/export_wav_dialog.slint");
        let at = dialog
            .find("export-wav-cancel-button")
            .expect("cancel button present");
        let before = &dialog[at.saturating_sub(600)..at];
        assert!(
            before.contains("width: 132px;"),
            "cancel button must be 132px wide for localized labels"
        );
        assert!(
            before.contains("- 140px - 8px - 132px;"),
            "cancel button x must anchor with the same 132px width"
        );
    }

    /// T-FIX-2020668：导出面板打开（空闲/导出中/确认弹层）时 Ctrl+S 与
    /// Ctrl+Shift+S 不得被模态静默吞掉——陷阱与五个文本输入都须转发到
    /// save-project 回调，app 须接到 save-project/save-project-as。
    #[test]
    fn t20261231_export_dialog_forwards_ctrl_s_to_save() {
        let dialog = include_str!("../ui/dialogs/export_wav_dialog.slint");
        assert!(
            dialog.contains("callback save-project(bool);"),
            "导出对话框必须声明 save-project(bool) 回调"
        );
        // 陷阱一处 + 五个文本输入各一处，共六处转发。
        assert_eq!(
            dialog
                .matches("root.save-project(event.modifiers.shift);")
                .count(),
            6,
            "陷阱与五个文本输入都必须转发 Ctrl+S"
        );
        for input in [
            "export-wav-path-input",
            "export-wav-adm-dir-input",
            "export-wav-custom-start-input",
            "export-wav-custom-end-input",
            "export-wav-seconds-input",
        ] {
            let at = dialog
                .find(&format!("{input} := ImeAwareTextInput"))
                .expect("文本输入应在场");
            let block = &dialog[at..dialog.len().min(at + 700)];
            assert!(
                block.contains("key-pressed(event)")
                    && block.contains("root.save-project(event.modifiers.shift);"),
                "{input} 必须在自身 key-pressed 转发 Ctrl+S（焦点在输入框时陷阱收不到）"
            );
        }
        // 陷阱转发必须排在 close-prompt 分支之前，确认弹层期间也不吞。
        let trap = dialog
            .find("export-trap := FocusScope")
            .expect("陷阱应在场");
        let forward = dialog[trap..]
            .find("root.save-project(event.modifiers.shift);")
            .expect("陷阱必须转发 Ctrl+S");
        let prompt = dialog[trap..]
            .find("if (root.close-prompt)")
            .expect("close-prompt 分支应在场");
        assert!(
            forward < prompt,
            "陷阱 Ctrl+S 转发必须先于 close-prompt 分支"
        );
        let app = include_str!("../ui/app.slint");
        assert!(
            app.contains(
                "save-project(save-as) => { if (save-as) { root.save-project-as(); } else { root.save-project(); } }"
            ),
            "app 必须把对话框 save-project 接到保存/另存为"
        );
    }

    /// T-20 行为判据：演示注册表必须能完整构造（任一静态 ID 重复都会在
    /// `add` 处 panic，T-16 的重复注册正是这样炸的），且查找/遍历/导出
    /// 三个读面互相一致：ID 严格升序无重复、每条都能按 ID 查回自身、
    /// `dump_lines` 行数与条目数相等。
    #[test]
    fn demo_registry_builds_with_unique_sorted_ids_and_consistent_views() {
        let registry = ElementRegistry::demo();
        assert!(!registry.is_empty(), "演示注册表不得为空");

        let ids: Vec<&str> = registry.ids().collect();
        assert_eq!(ids.len(), registry.len(), "ids() 条数须与 len() 一致");
        assert_eq!(
            registry.iter().count(),
            registry.len(),
            "iter() 条数须与 len() 一致"
        );
        for pair in ids.windows(2) {
            assert!(
                pair[0] < pair[1],
                "语义 ID 须严格升序且无重复: {} !< {}",
                pair[0],
                pair[1]
            );
        }
        for meta in registry.iter() {
            assert!(registry.contains(&meta.id), "contains 缺 {}", meta.id);
            let found = registry
                .get(&meta.id)
                .unwrap_or_else(|| panic!("get 查不回 {}", meta.id));
            assert_eq!(found, meta, "get({}) 须返回同一条目", meta.id);
            assert!(!meta.label.is_empty(), "{} 标签不得为空", meta.id);
        }
        assert!(registry.get("no-such-element-id").is_none());
        assert!(!registry.contains("no-such-element-id"));

        let dump = registry.dump_lines();
        assert_eq!(dump.len(), registry.len(), "dump_lines 行数须与条目数一致");
        for (line, meta) in dump.iter().zip(registry.iter()) {
            let prefix = format!("element {} role={} ", meta.id, meta.kind.accessible_role());
            assert!(
                line.starts_with(&prefix),
                "dump 行须以 ID 与 role 开头: {line}"
            );
        }

        for meta in registry.with_prefix("transport-") {
            assert!(
                meta.id.starts_with("transport-"),
                "with_prefix 混入非前缀条目 {}",
                meta.id
            );
        }
        assert!(
            registry.with_prefix("transport-").count() > 0,
            "transport- 前缀族不得为空"
        );
        for meta in registry.dynamic_regions() {
            assert!(
                meta.dynamic_region,
                "dynamic_regions 混入静态条目 {}",
                meta.id
            );
        }
    }

    /// T-20 行为判据：`add` 重复 ID 必须 panic（编程错误响亮失败，
    /// 不得静默顶替）；`insert` 则返回被顶掉的旧值并以新值生效。
    #[test]
    #[should_panic(expected = "语义元素 ID 重复")]
    fn add_with_duplicate_id_panics() {
        let mut registry = ElementRegistry::default();
        registry.add(
            "probe-button",
            ElementKind::Button,
            "probe.slint",
            "探针",
            false,
        );
        registry.add(
            "probe-button",
            ElementKind::Button,
            "probe.slint",
            "探针二",
            false,
        );
    }

    #[test]
    fn insert_replaces_and_returns_previous_and_known_absent_is_flagged() {
        let mut registry = ElementRegistry::default();
        assert!(registry.is_empty());
        registry.add(
            "probe-button",
            ElementKind::Button,
            "probe.slint",
            "旧标签",
            true,
        );
        assert_eq!(registry.len(), 1);
        let probe = registry.get("probe-button").expect("add 后须可查回");
        assert_eq!(probe.label, "旧标签");
        assert!(probe.dynamic_region);
        assert!(!probe.known_absent);

        let previous = registry.insert(ElementMeta {
            id: "probe-button".to_owned(),
            kind: ElementKind::Switch,
            component: "probe.slint",
            label: "新标签".to_owned(),
            dynamic_region: false,
            known_absent: false,
        });
        let previous = previous.expect("insert 同 ID 须返回被顶掉的旧值");
        assert_eq!(previous.label, "旧标签");
        assert_eq!(previous.kind, ElementKind::Button);
        assert_eq!(registry.len(), 1, "insert 顶替不得增加条目数");
        let probe = registry.get("probe-button").expect("顶替后须可查回");
        assert_eq!(probe.label, "新标签");
        assert_eq!(probe.kind, ElementKind::Switch);
        assert!(!probe.dynamic_region);

        registry.add_known_absent("ghost-button", ElementKind::Button, "幽灵", "无活控件");
        let ghost = registry.get("ghost-button").expect("known_absent 须可查回");
        assert!(ghost.known_absent, "add_known_absent 须置 known_absent");
        assert_eq!(ghost.component, "无活控件", "component 槽位承载缺席理由");
        assert_eq!(registry.len(), 2);
    }

    /// T-20 行为判据：ID 形状校验与 kind→accessible-role 映射是纯函数
    /// 契约，逐项钉住真值表（.slint 侧按这些字面量写 accessible-role）。
    #[test]
    fn id_shape_and_accessible_role_contracts() {
        for good in ["transport-play-button", "a", "note-01J8XYZ-rect", "tab-3"] {
            assert!(is_well_formed_id(good), "{good} 应为合法 ID");
        }
        for bad in [
            "",
            "-leading",
            "trailing-",
            "double--dash",
            "under_score",
            "dot.name",
            "sp ace",
        ] {
            assert!(!is_well_formed_id(bad), "{bad:?} 应为非法 ID");
        }

        let roles = [
            (ElementKind::Button, "button"),
            (ElementKind::Slider, "slider"),
            (ElementKind::TextInput, "text-input"),
            (ElementKind::Tab, "tab"),
            (ElementKind::TabList, "tab-list"),
            (ElementKind::List, "list"),
            (ElementKind::ListItem, "list-item"),
            (ElementKind::Region, "region"),
            (ElementKind::ProgressIndicator, "progress-indicator"),
            (ElementKind::Switch, "switch"),
            (ElementKind::Text, "text"),
            (ElementKind::Combobox, "combobox"),
            (ElementKind::GroupBox, "groupbox"),
            (ElementKind::Image, "image"),
            (ElementKind::Complementary, "complementary"),
            (ElementKind::ContentInfo, "content-info"),
            (ElementKind::Main, "main"),
            (ElementKind::Banner, "banner"),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (kind, role) in roles {
            assert_eq!(kind.accessible_role(), role, "{kind:?} role 漂移");
            assert!(seen.insert(role), "role 字面量重复: {role}");
        }
    }
}

#[cfg(test)]
mod t2019390_tests {
    use super::{ElementKind, ElementRegistry};

    /// T-FIX-2019390 F2：toast 动作按钮的鼠标路径与无障碍默认动作必须共用同一个分发函数，
    /// 且 copies-details 分支排在 locate-playhead 兜底之前（鼠标点「复制详情」不得再定位播放头）。
    #[test]
    fn toast_action_dispatch_is_shared_and_copies_details_wins_over_locate() {
        let ui = include_str!("../ui/app.slint");
        assert_eq!(
            ui.matches("public function run-toast-action()").count(),
            1,
            "分发函数只允许定义一次"
        );
        assert_eq!(
            ui.matches("root.run-toast-action()").count(),
            2,
            "鼠标与无障碍默认动作各调用一次同一分发函数"
        );
        let start = ui.find("public function run-toast-action()").unwrap();
        let end = start + ui[start..].find("\n    }").unwrap();
        let body = &ui[start..end];
        for call in [
            "root.toast-copy-details();",
            "root.open-stems-output-directory();",
            "root.open-midi-input-settings();",
            "root.toast-locate-playhead();",
        ] {
            assert_eq!(body.matches(call).count(), 1, "分发体内 {call} 只出现一次");
        }
        let copies = body.find("toast-action-copies-details").unwrap();
        let locate = body.find("toast-locate-playhead").unwrap();
        assert!(copies < locate, "copies-details 必须排在 locate 兜底之前");
    }

    // ---- T-FIX-2019737: accessible-id 与注册表全量对账判据重建 ----
    // 审计 R1741-3: 台账多处引用本判据名, 但活代码里不存在, 649 个
    // accessible-id 无全量双向对账。以下判据按名重建, 台账引用恢复为真。

    /// 死文件: 不参与对账 (登记见 docs/DEAD-SLINT-FILES.md, 其
    /// accessible-id 不计入覆盖, 该文件已明示)。
    const DEAD_SLINT_FILES: [&str; 2] = ["transport.slint", "module_actions.slint"];

    /// 静态重名豁免 (具名 + 理由, 封闭名单; 新增重名不在名单内即红):
    /// - cancel-open-project-button / mixer-master-meter:
    ///   mixer_console.slint 已无 import (console_tabs.slint 随
    ///   T-FIX-2019881 删除), 活实例在 lower_dock.slint,
    ///   两侧永不同时存在。
    /// - arrangement-track-rename-input: 左侧轨头
    ///   (if !track-headers-on-right) 与右侧轨头
    ///   (if track-headers-on-right) 互斥, 永不同时存在。
    const STATIC_DUPLICATE_EXEMPT: [&str; 3] = [
        "cancel-open-project-button",
        "mixer-master-meter",
        "arrangement-track-rename-input",
    ];

    /// 模板重名豁免 (具名 + 理由, 封闭名单):
    /// - device-{}-* / send-{}-* / track-{}-channel-strip 等调音台族:
    ///   device_rack.slint / mixer_console.slint 已无 import
    ///   (console_tabs.slint 随 T-FIX-2019881 删除),
    ///   活实例在 lower_dock.slint。
    /// - track-{}-header / mute / solo / arm / folder-toggle:
    ///   arrangement.slint 左/右轨头互斥 (同上)。
    /// - startup-row{} 族 / template-row-{}: 同一 rows 列表的互斥
    ///   分类视图与行形态 (category / 搜索态互斥), 永不同屏。
    const TEMPLATE_DUPLICATE_EXEMPT: [&str; 28] = [
        "{}",
        "device-{}-bypass-switch",
        "device-{}-card",
        "device-{}-move-down",
        "device-{}-move-up",
        "device-{}-recognised",
        "device-{}-remove-button",
        "device-{}-unrecognised",
        "send-{}-gain-slider",
        "send-{}-gain-value",
        "send-{}-remove-button",
        "send-{}-row",
        "track-{}-channel-strip",
        "track-{}-meter",
        "track-{}-mixer-mute-button",
        "track-{}-mixer-solo-button",
        "track-{}-pan",
        "track-{}-trim",
        "track-{}-header",
        "track-{}-mute-button",
        "track-{}-solo-button",
        "track-{}-arm-button",
        "track-{}-folder-toggle",
        "track-{}-frozen-badge",
        "startup-row-{}",
        "startup-row-details-{}",
        "startup-row-details-panel-{}",
        "template-row-{}",
    ];

    /// 活模板未登记豁免 (具名 + 理由, 封闭名单): 这些族的实例来自
    /// 运行时列表 (插件扫描 / 预设库 / MIDI 端口 / 提案队列等),
    /// 不在投影注册表 (ElementRegistry::from_view) 的分母内;
    /// 新增此类族必须在此具名登记理由, 否则判据变红。
    /// "{}" 是 row-id 转发属性本身 (调用点字面量另行对账);
    /// "{}piano-roll-velocity-number" / "{}velocity-{}-bar" 的前缀
    /// 是 velocity-a11y-prefix (活实例为空串, legacy- 只在死实例化)。
    const TEMPLATE_UNREGISTERED_EXEMPT: [&str; 44] = [
        "{}",
        "{}piano-roll-velocity-number",
        "{}velocity-{}-bar",
        "ara-session-row-{}",
        "chord-item-{}-delete",
        "chord-item-{}-jump",
        "chord-panel-preset-{}",
        "comp-region-{}-remove",
        "dock-insert-option-{}",
        "drum-pattern-step-number-{}",
        "drum-step-{}-{}",
        "browser-item-{}",
        "browser-sample-place-{}",
        "device-{}-extra-param-{}-knob",
        "device-{}-params-button",
        "device-{}-switch-button",
        "marker-list-row-{}",
        "midi-input-port-{}",
        "midi-learn-binding-{}",
        "midi-output-port-{}",
        "mod-route-{}-delete",
        "mod-route-{}-depth-down",
        "mod-route-{}-depth-up",
        "mod-route-{}-toggle",
        "lyric-item-{}-delete",
        "lyric-item-{}-jump",
        "take-item-{}-activate",
        "take-item-{}-comp",
        "backup-restore-row-{}",
        "musical-pr-proposal-{}-item",
        "musical-pr-proposal-{}-ops",
        "plugin-row-{}",
        "plugin-toggle-{}",
        "preset-apply-{}",
        "preset-delete-{}",
        "preset-library-preview-{}",
        "preset-pick-{}",
        "preset-preview-{}",
        "preset-rename-{}",
        "sfz-report-audition-{}",
        "sfz-report-bind-{}",
        "sfz-report-open-sample-folder-{}",
        "sfz-report-repair-sample-{}",
        "sound-library-doctor-result{}",
    ];

    fn pattern_matches(pattern: &str, value: &str) -> bool {
        let mut rest = value;
        let mut segments = pattern.split("{}").peekable();
        let first = segments.next().unwrap_or("");
        if !rest.starts_with(first) {
            return false;
        }
        rest = &rest[first.len()..];
        while let Some(segment) = segments.next() {
            if segments.peek().is_none() {
                return rest.ends_with(segment);
            }
            match rest.find(segment) {
                Some(at) => rest = &rest[at + segment.len()..],
                None => return false,
            }
        }
        true
    }

    fn normalize_pattern(pattern: &str) -> String {
        let mut out = pattern.to_string();
        while out.contains("{}{}") {
            out = out.replace("{}{}", "{}");
        }
        out
    }

    /// 解析 accessible-id 表达式: 字面段保留, 非字面段折成 {}。
    /// 纯字面返回静态 id; 含拼接返回模板。
    fn parse_id_expr(expr: &str) -> Option<String> {
        let mut out = String::new();
        let mut chars = expr.chars().peekable();
        let mut depth = 0i32;
        let mut token = String::new();
        let flush = |token: &mut String, out: &mut String| {
            let t = token.trim();
            if !t.is_empty() {
                out.push_str("{}");
            }
            token.clear();
        };
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    flush(&mut token, &mut out);
                    let mut lit = String::new();
                    for c2 in chars.by_ref() {
                        if c2 == '"' {
                            break;
                        }
                        lit.push(c2);
                    }
                    out.push_str(&lit);
                }
                '(' => {
                    depth += 1;
                    token.push(c);
                }
                ')' => {
                    depth -= 1;
                    token.push(c);
                }
                '+' if depth == 0 => flush(&mut token, &mut out),
                _ => token.push(c),
            }
        }
        flush(&mut token, &mut out);
        let out = normalize_pattern(out.trim());
        if out.is_empty() { None } else { Some(out) }
    }

    struct SlintIds {
        statics: std::collections::BTreeMap<String, Vec<String>>,
        templates: std::collections::BTreeMap<String, Vec<String>>,
    }

    fn collect_slint_ids() -> SlintIds {
        let ui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let mut ids = SlintIds {
            statics: Default::default(),
            templates: Default::default(),
        };
        for file in super::SLINT_MANIFEST {
            if DEAD_SLINT_FILES.contains(&file) {
                continue;
            }
            let path = ui_dir.join(file);
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            for (index, line) in text.lines().enumerate() {
                for key in ["accessible-id:", "a11y-id:", "row-id:"] {
                    let Some(at) = line.find(key) else { continue };
                    // 属性声明行 (in property <string> a11y-id: "") 不是实例。
                    if line.contains("property") {
                        continue;
                    }
                    let expr = line[at + key.len()..]
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim();
                    let location = format!("{file}:{}", index + 1);
                    if expr.contains('?') {
                        // 三元表达式: 按 '?' / ':' 拆开每个分支，走与普通表达式相同的 parse_id_expr
                        // （避免把 `"device-" + idx + "-switch-button"` 误拆成静态碎片）。
                        for branch in expr
                            .split(['?', ':'])
                            .skip(1)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if let Some(parsed) = parse_id_expr(branch) {
                                if parsed.contains("{}") {
                                    ids.templates
                                        .entry(parsed)
                                        .or_default()
                                        .push(location.clone());
                                } else {
                                    ids.statics
                                        .entry(parsed)
                                        .or_default()
                                        .push(location.clone());
                                }
                            }
                        }
                    } else if let Some(parsed) = parse_id_expr(expr) {
                        if parsed.contains("{}") {
                            ids.templates.entry(parsed).or_default().push(location);
                        } else {
                            ids.statics.entry(parsed).or_default().push(location);
                        }
                    }
                }
            }
        }
        ids
    }

    fn registry_templates() -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for source in [include_str!("elements.rs"), include_str!("automation.rs")] {
            for chunk in source.split("format!(\"").skip(1) {
                let Some(end) = chunk.find('"') else { continue };
                let raw = &chunk[..end];
                if !raw.contains('{') {
                    continue;
                }
                let mut pattern = String::new();
                let mut rest = raw;
                while let Some(open) = rest.find('{') {
                    pattern.push_str(&rest[..open]);
                    pattern.push_str("{}");
                    match rest[open..].find('}') {
                        Some(close) => rest = &rest[open + close + 1..],
                        None => {
                            rest = "";
                            break;
                        }
                    }
                }
                pattern.push_str(rest);
                let pattern = normalize_pattern(&pattern);
                // 只收 id 形状的模板: 小写开头、仅 [a-z0-9-{}]、
                // 至少两段 '-' (cc-{} / macro-{} / send-{} 是
                // automation target_key 片段, 不是元素 id 模板)。
                if pattern
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase())
                    && pattern
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-{}".contains(c))
                    && pattern.matches('-').count() >= 2
                {
                    out.insert(pattern);
                }
            }
        }
        out
    }

    /// 全量双向对账: 活 .slint 的 accessible-id (含 a11y-id / row-id
    /// 转发字面量) 与 ElementRegistry 互相覆盖; 活文件内静态与模板
    /// 重名必须在具名豁免名单内。新增未登记 id / 新增重名即红。
    #[test]
    fn slint_accessible_ids_and_registry_cover_each_other() {
        let slint = collect_slint_ids();
        let registry = ElementRegistry::demo();
        let reg_templates = registry_templates();
        let mut problems: Vec<String> = Vec::new();

        for (id, locations) in &slint.statics {
            if locations.len() > 1 && !STATIC_DUPLICATE_EXEMPT.contains(&id.as_str()) {
                problems.push(format!("duplicate static id {id} at {locations:?}"));
            }
            let covered =
                registry.contains(id) || reg_templates.iter().any(|p| pattern_matches(p, id));
            if !covered {
                problems.push(format!("unregistered static id {id} at {locations:?}"));
            }
        }
        for (pattern, locations) in &slint.templates {
            if locations.len() > 1 && !TEMPLATE_DUPLICATE_EXEMPT.contains(&pattern.as_str()) {
                problems.push(format!("duplicate template {pattern} at {locations:?}"));
            }
            let covered = reg_templates.contains(pattern)
                || registry.ids().any(|id| pattern_matches(pattern, id))
                || TEMPLATE_UNREGISTERED_EXEMPT.contains(&pattern.as_str());
            if !covered {
                problems.push(format!("unregistered template {pattern} at {locations:?}"));
            }
        }
        for meta in registry.iter() {
            if meta.known_absent {
                continue;
            }
            let covered = slint.statics.contains_key(&meta.id)
                || slint
                    .templates
                    .keys()
                    .any(|p| p != "{}" && pattern_matches(p, &meta.id));
            if !covered {
                problems.push(format!(
                    "registry id {} ({}) has no live accessible-id",
                    meta.id, meta.component
                ));
            }
        }
        for pattern in &reg_templates {
            // velocity-{}-bar: slint 侧带 velocity-a11y-prefix 前缀
            // (活实例为空串), 见 TEMPLATE_UNREGISTERED_EXEMPT 说明。
            if pattern == "velocity-{}-bar" {
                continue;
            }
            let covered = slint.templates.contains_key(pattern)
                || slint.statics.keys().any(|id| pattern_matches(pattern, id));
            if !covered {
                problems.push(format!(
                    "registry template {pattern} has no live accessible-id"
                ));
            }
        }
        assert!(
            problems.is_empty(),
            "accessible-id / registry reconciliation failed ({}):\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    #[test]
    fn iteration_order_is_sorted_and_stable() {
        let registry = ElementRegistry::demo();
        let ids: Vec<&str> = registry.ids().collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids, sorted, "registry ids must iterate sorted, unique");
        let again: Vec<String> = ElementRegistry::demo().ids().map(str::to_string).collect();
        assert_eq!(
            ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            again,
            "iteration order must be stable across builds"
        );
    }

    #[test]
    fn console_tab_buttons_cover_every_declared_tab() {
        let dock = include_str!("../ui/lower_dock.slint");
        let declared: Vec<&str> = dock
            .lines()
            .filter_map(|line| line.trim().strip_prefix("accessible-id: \"dock-tab-"))
            .filter_map(|rest| rest.split('"').next())
            .collect();
        assert_eq!(
            declared,
            ["stacked", "devices", "mixer", "pianoroll", "routing"],
            "lower dock must declare exactly the five console tabs"
        );
        let registry = ElementRegistry::demo();
        for tab in declared {
            let id = format!("dock-tab-{tab}");
            let meta = registry
                .get(&id)
                .unwrap_or_else(|| panic!("registry missing console tab {id}"));
            assert_eq!(meta.kind, ElementKind::Tab, "{id} must register as a tab");
            assert_eq!(meta.component, "lower_dock.slint");
        }
    }

    #[test]
    fn component_paths_point_at_real_slint_files() {
        let registry = ElementRegistry::demo();
        for meta in registry.iter() {
            if meta.known_absent {
                continue;
            }
            assert!(
                super::SLINT_MANIFEST.contains(&meta.component),
                "{} component {} not in SLINT_MANIFEST",
                meta.id,
                meta.component
            );
        }
    }

    #[test]
    fn slint_manifest_matches_adr_0001_d2() {
        let ui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let mut found: Vec<String> = Vec::new();
        let mut stack = vec![ui_dir.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read ui dir") {
                let path = entry.expect("ui entry").path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "slint") {
                    found.push(
                        path.strip_prefix(&ui_dir)
                            .expect("under ui")
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
        found.sort();
        let mut manifest: Vec<&str> = super::SLINT_MANIFEST.to_vec();
        manifest.sort_unstable();
        assert_eq!(found, manifest, "SLINT_MANIFEST must equal ui/ tree");
    }

    #[test]
    fn track_color_swatches_carry_the_projected_hex() {
        let view = crate::bridge::ViewState::demo();
        let registry = ElementRegistry::from_view(&view);
        for (index, track) in view.tracks.iter().enumerate() {
            let id = format!("track-{index}-color-swatch");
            let meta = registry
                .get(&id)
                .unwrap_or_else(|| panic!("registry missing {id}"));
            assert!(
                meta.label.contains(&track.color_hex),
                "{id} label {:?} must carry projected hex {}",
                meta.label,
                track.color_hex
            );
        }
    }

    #[test]
    fn per_track_semantic_families_are_complete() {
        let view = crate::bridge::ViewState::demo();
        let registry = ElementRegistry::from_view(&view);
        for index in 0..view.tracks.len() {
            for family in [
                "header",
                "mute-button",
                "solo-button",
                "arm-button",
                "color-swatch",
                "channel-strip",
                "mixer-color-swatch",
            ] {
                let id = format!("track-{index}-{family}");
                assert!(registry.contains(&id), "registry missing {id}");
            }
        }
    }

    #[test]
    fn model_driven_families_scope_is_exact() {
        let view = crate::bridge::ViewState::demo();
        let registry = ElementRegistry::from_view(&view);
        for id in registry.ids() {
            if let Some(rest) = id.strip_prefix("track-")
                && let Some((index, _)) = rest.split_once('-')
                && let Ok(index) = index.parse::<usize>()
            {
                assert!(
                    index < view.tracks.len(),
                    "{id} outside projected track scope {}",
                    view.tracks.len()
                );
            }
        }
    }

    #[test]
    fn registry_follows_the_projected_project() {
        let view = crate::bridge::ViewState::demo();
        let full = ElementRegistry::from_view(&view);
        let mut trimmed = view.clone();
        trimmed.tracks.pop();
        let smaller = ElementRegistry::from_view(&trimmed);
        assert!(
            smaller.len() < full.len(),
            "removing a projected track must shrink the registry"
        );
        let last = view.tracks.len() - 1;
        assert!(full.contains(&format!("track-{last}-header")));
        assert!(!smaller.contains(&format!("track-{last}-header")));
    }

    #[test]
    fn registry_carries_one_element_per_lane() {
        let view = crate::bridge::ViewState::demo();
        let registry = ElementRegistry::from_view(&view);
        let lanes = registry
            .ids()
            .filter(|id| id.contains("-automation-") && id.ends_with("-lane"))
            .count();
        assert_eq!(lanes, view.automation_lanes.len());
        for lane in &view.automation_lanes {
            assert!(
                registry.contains(&lane.element_id),
                "registry missing lane {}",
                lane.element_id
            );
        }
    }

    #[test]
    fn lane_count_follows_the_project() {
        let mut view = crate::bridge::ViewState::demo();
        let before = ElementRegistry::from_view(&view)
            .ids()
            .filter(|id| id.contains("-automation-") && id.ends_with("-lane"))
            .count();
        view.automation_lanes.clear();
        let after = ElementRegistry::from_view(&view)
            .ids()
            .filter(|id| id.contains("-automation-") && id.ends_with("-lane"))
            .count();
        assert_eq!(after, 0);
        assert!(before > 0, "demo view must carry automation lanes");
    }

    #[test]
    fn lane_element_ids_match_the_slint_template() {
        let arrangement = include_str!("../ui/arrangement.slint");
        assert!(
            arrangement.contains(
                "\"track-\" + root.automation-lane-track-indexes[lane_index] \
                 + \"-automation-\" + root.automation-lane-target-keys[lane_index] + \"-lane\""
            ),
            "arrangement.slint must build lane ids from the track/automation template"
        );
        let view = crate::bridge::ViewState::demo();
        for lane in &view.automation_lanes {
            assert_eq!(
                lane.element_id,
                format!(
                    "track-{}-automation-{}-lane",
                    lane.track_index, lane.target_key
                )
            );
        }
    }
}
