//! `yeban-app` 的**命令行面** —— 解析 / 用法 / 输出 / 批处理执行。

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use yeban_model::EntityId;
use yeban_model::container::ProjectArchive;
use yeban_model::project::{SampleRate, TrackV3, YebanProjectV1};
use yeban_render::dither::BitDepth;
use yeban_render::mastering::{ClipperParams, ExportPreset};
use yeban_render::midi::MidiFormat;

use crate::bridge::{BridgeError, ViewState};
use crate::elements::ElementRegistry;
use crate::export_als::AlsExportError;
use crate::export_logic::LogicExportError;
use crate::export_midi::{
    MidiExportError, MidiExportReport, cc_distribution_text, cc_skips_text,
    export_project_to_file_with_policy,
};
use crate::export_wav::{
    SUPPORTED_EXPORT_SUFFIXES, WAV_BIT_DEPTH_CHOICES, container_preset_for_export_path,
    parse_wav_bit_depth_token,
};
use crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS;
use crate::input::{
    Action, Focus, InputContext, LogicalKey, MixerParam, Modifiers, MsStep, NudgeStep, PhysicalKey,
    Resolution, Tool, View,
};
use crate::open::{
    DOCUMENT_FORMAT, OpenError, OpenedProject, ProjectOpenOptions, open_project_document_file,
};
use crate::save::{SaveError, SaveReport, save_archive_file, write_file_atomically};

/// 成功（含 `--help` / `--version` / 无头自检完成）。
pub const EXIT_OK: u8 = 0;
/// 界面路径失败（无法创建窗口 / 事件循环异常 / 工程无法投影成界面）。
pub const EXIT_UI: u8 = 1;
/// 命令行用法错误（未知开关 / 缺取值 / 重复 / 未知工程样本）。
pub const EXIT_USAGE: u8 = 2;
/// `--open` 失败（读文件 / 超上限 / 容器拒绝）。
pub const EXIT_OPEN: u8 = 3;
/// `--save-as` 失败（I/O 或容器写出被拒）。
pub const EXIT_SAVE: u8 = 4;
/// `--export-elements` / `--export-midi` / `--export-als` 失败（I/O、编码被拒、
pub const EXIT_EXPORT: u8 = 5;

/// CI 的握手行：它出现 = 进程真的没构造窗口、没进阻塞事件循环。
pub const HEADLESS_HANDSHAKE: &str = "headless ok";

/// 无头路径的边界声明行（**不许**让 `headless ok` 看着像"UI 已验证"）。
const HEADLESS_BOUNDARY: &str = "headless: 未构造 MainWindow, 未初始化 Slint 后端, 未渲染任何像素 —— 控件树断言需要 crates/yeban-ui-test-port 的 testing backend";

/// `--headless-idle` 的握手行 —— 与 [`HEADLESS_HANDSHAKE`] **刻意不同**。
pub const HEADLESS_IDLE_HANDSHAKE: &str = "headless-idle ok";

/// `--headless-idle` 的边界声明行（说清它**做**了什么、**没做**什么）。
pub const HEADLESS_IDLE_BOUNDARY: &str = "headless-idle: 已构造真 MainWindow + 逐行光栅化一帧; 未创建 OS 窗口 \
(平台 = MinimalSoftwareWindow/SoftwareRenderer)、未进阻塞事件循环、未连声卡/未建引擎; \
运行时控件树遍历仍属 yeban-ui-test-port 的 testing backend";

/// `--idle-seconds` 的上限（秒）。
pub const MAX_IDLE_SECONDS: u32 = 60;

/// `--enable-mcp-http` 的字面值（`[ROAD-M4-001]` 的**运行期**开关）。
pub const MCP_HTTP_SWITCH: &str = "--enable-mcp-http";

/// `YEBAN_MCP_HTTP` 的字面值（运行期开关的**环境变量**形态；判定见 `src/mcp_mount.rs`）。
pub const MCP_HTTP_ENV: &str = "YEBAN_MCP_HTTP";

/// `--enable-ui-mcp-http` 的字面值（**UI 控制面**的环回入口，`[ARCH-UI-004]` / `[MUST-GATE-009]`）。
pub const UI_MCP_HTTP_SWITCH: &str = "--enable-ui-mcp-http";

/// 让 `--enable-ui-mcp-http` 真的可执行的那个**非默认** feature 名。
pub const UI_MCP_HTTP_FEATURE: &str = "ui-mcp-http";

/// `--enable-ui-mcp-http` 在**本次构建**里的编译状态，供 `--help` 直接打印。
#[cfg(feature = "ui-mcp-http")]
pub fn ui_mcp_http_build_status() -> String {
    crate::tr!("已编译")
}
/// 默认 / nightly 构建：UI 控制面没有编译进来（`--help` 必须直说）。
#[cfg(not(feature = "ui-mcp-http"))]
pub fn ui_mcp_http_build_status() -> String {
    crate::tr!("未编译")
}

/// UI 控制面的端点路径（权威定义在 `yeban-ui-mcp` 的 `transport::UI_MCP_PATH`）。
pub const UI_MCP_PATH: &str = "/ui-mcp";

/// `--export-als` 的字面值（实验性 `.als` 导出的默认构建 CLI 出口，ADR-0001 **D47**；
pub const ALS_EXPORT_SWITCH: &str = "--export-als";

/// 让 `--export-als` 真的可执行的那个**非默认** feature 名。
pub const ALS_EXPORT_FEATURE: &str = "experimental-als-export";

/// `--export-song-overview` 的字面值（整曲总览图的**批处理**出口）。
pub const SONG_OVERVIEW_SWITCH: &str = "--export-song-overview";

/// `--export-song-overview-html` 的字面值（整曲总览图的 **HTML 报告**批处理出口）。
pub const SONG_OVERVIEW_HTML_SWITCH: &str = "--export-song-overview-html";

/// `--export-lyrics` 的字面值（歌词时间轴的**批处理**出口）。
pub const LYRICS_SWITCH: &str = "--export-lyrics";

/// 让 [`SONG_OVERVIEW_SWITCH`] 真的可执行的那个 feature 名。
pub const SONG_OVERVIEW_FEATURE: &str = "in-process-mcp";

/// `--apply-ops` 的字面值（批量编辑 ops 的**批处理**出口，B 级缺口）。
pub const APPLY_OPS_SWITCH: &str = "--apply-ops";

/// `--export-stems` 的字面值（分轨导出的**批处理**出口，B 级缺口）。
pub const EXPORT_STEMS_SWITCH: &str = "--export-stems";

/// `--stems-track-ids` 的字面值（`--export-stems` 的**修饰**开关：按 `trackIds` 选轨）。
pub const STEMS_TRACK_IDS_SWITCH: &str = "--stems-track-ids";

/// `--dry-run` 的字面值（只修饰 [`APPLY_OPS_SWITCH`] 的布尔开关：模拟，不写盘）。
pub const DRY_RUN_SWITCH: &str = "--dry-run";

/// 让 [`APPLY_OPS_SWITCH`] 真的可执行的那个 feature 名。
pub const APPLY_OPS_FEATURE: &str = "in-process-mcp";

/// 让 [`EXPORT_STEMS_SWITCH`] 真的可执行的那个 feature 名。
pub const EXPORT_STEMS_FEATURE: &str = "in-process-mcp";
/// `--edit-samples` 的字面值（采样库编辑的**批处理**出口）。
pub const SAMPLE_EDIT_SWITCH: &str = "--edit-samples";
/// `--slice-audio` 的字面值（音频切片的**批处理**出口）。
pub const SLICE_AUDIO_SWITCH: &str = "--slice-audio";

/// `--export-logic` 的字面值（实验性 Logic Pro `.logicx` bundle 导出的默认构建 CLI 出口；
pub const LOGIC_EXPORT_SWITCH: &str = "--export-logic";

/// `--loudness-target` 的字面值（`--export-wav` 的响度归一化目标，单位 LUFS）。
pub const LOUDNESS_TARGET_SWITCH: &str = "--loudness-target";

/// `--true-peak-ceiling` 的字面值（`--export-wav` 的真峰值上限，单位 dBTP）。
pub const TRUE_PEAK_CEILING_SWITCH: &str = "--true-peak-ceiling";

/// `--mastering-clipper` 的字面值（`--export-wav` 的母带削波段参数）。
pub const MASTERING_CLIPPER_SWITCH: &str = "--mastering-clipper";

/// 让 `--export-logic` 真的可执行的那个**非默认** feature 名。
pub const LOGIC_EXPORT_FEATURE: &str = "experimental-logic-export";

/// `--inspect-logic` 的字面值（Logic Pro `.logicx` bundle 的**只读探针**，`#143`）。
pub const LOGIC_INSPECT_SWITCH: &str = "--inspect-logic";

/// 让 `--inspect-logic` 真的可执行的那个**非默认** feature 名。
pub const LOGIC_INSPECT_FEATURE: &str = "experimental-logic-import";

/// `--import-logic` 的字面值（**真导入** Logic Pro `.logicx`，任务单 `#149` / 刀 2）。
pub const IMPORT_LOGIC_SWITCH: &str = "--import-logic";

/// 让 `--import-logic` 真的可执行的那个**非默认** feature 名。
pub const IMPORT_LOGIC_FEATURE: &str = "experimental-logic-import";

/// `--migrate-groove` 的字面值（旧 `.groove` ⇒ 新 `.yeban` 的**唯一**用户出口，任务单 `#146`）。
pub const MIGRATE_GROOVE_SWITCH: &str = "--migrate-groove";

/// ⭐ 任务单 `#211`：`--probe-instruments` 的字面值（"哪些能装"的**只读**读数）。
pub const PROBE_INSTRUMENTS_SWITCH: &str = "--probe-instruments";

/// `--theme` 的字面值（运行期调色板切换的**唯一**用户出口）。
pub const THEME_SWITCH: &str = "--theme";

/// `--lang` 的字面值（界面语言的**启动选择**；运行期切换在主菜单
pub const LANG_SWITCH: &str = "--lang";
/// `--texture` 的字面值（运行期**质感**切换的唯一开关出口；`line/ui-skeuo-theme` 一期）。
pub const TEXTURE_SWITCH: &str = "--texture";

/// `--print-theme` 的字面值（把"请求的主题 / 本二进制实际编译进来的风格"如实打出来）。
pub const PRINT_THEME_SWITCH: &str = "--print-theme";

/// ⭐ 任务单 `#287`：`--sampler-track` 单独给时的**逐字**用法错误。
pub const SAMPLER_TRACK_PAIRING_ERROR: &str =
    "`--sampler-track` 必须与 `--track-sampler` 一起给 (它只选目标轨; 单独给会被静默忽略)";

/// ⭐ 任务单 `#331`：一次 `--track-sampler` 装的**一份**乐器（路径 ＋ 可选目标轨）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SamplerInstall {
    /// 这份 SFZ 的路径（原样，未规范化）。
    pub path: PathBuf,
    /// 目标轨身份（`Some`）；`None` ⇒ 旧口径（身份序第一条非主总线轨）。
    pub track: Option<String>,
}

/// ⭐ 任务单 `#331`：`--track-sampler` 与 `--sampler-track` **数量对不上**时的
#[must_use]
pub fn sampler_pairing_count_error(samplers: usize, tracks: usize) -> String {
    format!(
        "`--track-sampler` 给了 {samplers} 份而 `--sampler-track` 给了 {tracks} 个: \
         两个开关**按出现位置一一配对**, 条数必须相等 (或者一个 `--sampler-track` 都不给, \
         仅限只有 1 份乐器时 —— 那时装到身份序第一条非主总线轨)"
    )
}

/// `SLINT_STYLE` 的字面值 —— Slint **自己**的编译期风格选择入口（本仓库不改它的语义）。
pub const SLINT_STYLE_ENV: &str = "SLINT_STYLE";

/// 这个二进制**实际**编译进来的 Slint 风格名。
#[must_use]
pub fn compiled_slint_style() -> &'static str {
    option_env!("YEBAN_SLINT_STYLE").unwrap_or("fluent")
}

/// 用法错误时的短提示（T-FIX-2019554 F-06）：只给相关段落 + `--help` 指路。
///
/// 以前用法错误会把整份用法（数百行）倾泻到 stderr，真正的错误被顶出屏幕；这里改成
/// 「错误里点名的开关 → 它的那几行用法」，其余一律指向 `--help`。
#[must_use]
pub fn usage_hint(error: &impl std::fmt::Display) -> String {
    const TAIL: &str = "用 `yeban-app --help` 查看全部开关。";
    let text = error.to_string();
    let flag = text
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '`' | '‘'
                        | '’'
                        | '“'
                        | '”'
                        | '「'
                        | '」'
                        | '，'
                        | ','
                        | '。'
                        | ':'
                        | '('
                        | ')'
                )
        })
        .find(|word| word.starts_with("--") && word.len() > 2);
    let Some(flag) = flag else {
        return TAIL.to_owned();
    };
    let usage = usage_text();
    let lines: Vec<&str> = usage
        .lines()
        .filter(|line| line.contains(flag))
        .take(6)
        .collect();
    if lines.is_empty() {
        return TAIL.to_owned();
    }
    format!("相关开关：\n{}\n{TAIL}", lines.join("\n"))
}

/// 命令行用法（`--help` / `-h` 的原样输出；用法错误时也会把它打到 stderr）。
#[must_use]
pub fn usage_text() -> String {
    format!(
        "\
夜半 Yeban — Slint 桌面主程序 (由 YebanProjectV1 驱动)

用法:
  yeban-app [选项]

打开 / 保存 / 导出:
  --open <path>            打开一个 `.yeban` 工程容器并把它作为**当前工程**驱动界面。
                           `.yeban` 容器是**唯一**工程格式 (ADR-0001 D43):
                           非容器文件 (例如散落的 project.json / 随机字节 / 空文件)
                           被**明确拒绝**: 界面照常打开并以红色横幅说明原因与
                           下一步, 当前工程一位不动, 绝不退化成空工程。
  <path>.yeban             裸路径等价 --open: 须指向已存在文件, 与 --open 同给会被拒绝。
  --save-as <path>         把当前工程**原子**落盘成 `.yeban` 容器 ([ARCH-SEC-004]:
                           同目录临时文件 → fsync → rename → 刷目录)。
                           没有 --open 时当前工程 = 内置启动底座样本
                           (默认 6 轨夹具, 不列入启动选择器的“演示工程”),
                           输出里 `saved: ... from=sample=...` 会明说这一点。
  --migrate-groove <old.groove>
                           把旧 Groove Web 的 **JSON** 工程包 (`.groove`,
                           `format=groove-project` v1/v2) **迁移**成新 `.yeban` 容器;
                           必须与 --save-as <new.yeban> 成对给出 (⛔ 不默认落点);
                           **只读**旧文件 (迁移前后逐字节比对), 输出行:
                           migrated-groove: / migrated-groove-counts: /
                           migrated-groove-loss: (有损字段逐条) / migrated: ;
                           `format=groove-package` 或坏 JSON ⇒ 响亮报错 (退出码 {open}),
                           ⛔ 不产半成品; 本开关不与别的动作组合 (组合 = 用法错误)
  --import-logic <demo>    把一台 Logic Pro `.logicx` bundle (或含 bundle 的目录 —— 取
                           字典序第一台) **真导入**成 `.yeban` 工程; 必须与
                           --save-as <out.yeban> 成对给出 (⛔ 不默认落点);
                           默认构建不可用 (需 `experimental-logic-import` 特性);
                           打印读数 (轨 / 区域 / 音符) + 损失表 (AuRg / GenM / 自动化 /
                           轨道归属: 实测绑定数 + 余下 provisional 数); 输入 demo **只读**;
                           路径不存在 ⇒ 打印「跳过」并成功退出 (不红),
                           路径在但读不懂 ⇒ 报错 (退出码 {open});
                           本开关不与别的动作组合 (组合 = 用法错误)
  --probe-instruments      【⭐ 任务单 #211】**只读**读数: 把库内 `manifest.json × 库根`
                           的每一条 SFZ 逐条跑**字节探针** (与点击装乐器**同一条**判据,
                           ⛔ 不是 `probe` 的内存正弦), 逐条打印可装 / 缺样本(逐字原因) /
                           SFZ 读不出来, 最后一行给 total=… installable=… missing=…;
                           ⚠ 慢: 真库全量一次约 10 分钟 (#210 实测 597,530 ms);
                           **不写**库根 / 工程, 不开窗口; 不与别的参数组合 (组合 = 用法错误)
  --dump-elements          把语义元素注册表打印到 stdout (每行一个元素, 稳定顺序) [UI-TEST-001]
  --export-elements <path> 把同一份元素注册表**原子**写到文件, 便于脚本 / AI 消费;
                           与 --dump-elements 同时给 = 既打印又落盘
  --record-wav <path>      把一段声音录成 24-bit WAV (音源由 --record-source 决定,
                           缺省 project = 工程离线渲染, 与 --export-wav 同核心逐位一致;
                           tone = 内存正弦 440Hz; ⛔ 不是声卡采集);
                           三段走 ARCH-REC-001: 构造期建环 -> 逐帧推 -> 抽干落盘;
                           输出行 recorded-wav: path=… frames=… dropped=… bytes=… source=…
  --record-seconds <n>     --record-wav 的秒数 (不给时取工程可闻末端, 空工程 2.0)
  --record-source <s>      project (默认) = 录**工程离线渲染的声音** (与 --export-wav 同一条
                           核心 ＋ 同一种子 ⇒ **逐位一致**); tone = 内存正弦测试音
                           与 --sfz 同时给 ⇒ 录的就是**该 SFZ 音色**的声音
  --sfz <path>             装载一份 SFZ 乐器: 报告区域数 + 一次音符探测(帧数与能量);
                           与 --export-wav 同时给 ⇒ **导出的声音来自这份 SFZ**;
                           `sample=<path>` 会被**真读** (只支持本仓 read_plain_wav 能读的
                           PCM WAV; 读不到 ⇒ 如实回退到内存正弦, 原因写进 source=,
                           并**在导出回执里**标 `fallback=sine(missing=N)` [T-FIX-2003195])
  --track-sampler <path>   把这份 SFZ **装到一条轨** (TrackV3::sampler), 走既有的
                           Op::SetTrackSampler ⇒ 一次提交、可撤销;
                           **可重复**: N 份乐器 = N 条轨, 整批**一次**提交 (一次撤销全撤);
                           目标轨 = --sampler-track 给的身份, 缺省 = 身份序第一条
                           非主总线轨 (旧行为, 逐字节不变; CLI 没有选中态);
                           样本字节缺失 ⇒ 响亮拒绝 (不把一条有声的轨装成静音);
                           与 --export-wav / --save-as 同给 ⇒ 它们看到的是装好之后的工程
  --sampler-track <trackId>
                           把 --track-sampler 装到**哪条**轨: <trackId> = 音轨身份
                           (26 字符 ULID, 大小写不敏感; 即 project.json `tracks` 的键,
                           yeban_query_project 的 tracks[].id);
                           身份形状不对 / 工程里没有 / 是主总线 ⇒ 响亮报错并列出可用身份
                           (不回落); 主总线被拒的理由: 它是唯一混音出口, 渲染的
                           renderable 排除它 ⇒ 装上去的 sampler 永远不会有消费点;
                           必须与 --track-sampler 一起给 (单独给 = 用法错误, 退出码 {usage});
                           **可重复**, 与 --track-sampler **按出现位置一一配对** ⇒ 条数必须相等
                           (同一个目标轨指定两次 = 用法错误: 后者会覆盖前者);
                           三种形状:
                             yeban-app --track-sampler p.sfz          # 旧 = 身份序第一条非主总线轨
                             yeban-app --sampler-track <trackId> --track-sampler p.sfz
                             yeban-app --sampler-track <idA> --track-sampler a.sfz \\
                                       --sampler-track <idB> --track-sampler b.sfz   # 一次装两份
  --midi-in <port>         打开一个**物理 MIDI 输入端口**并采集 (**需要** midi-input 特性;
                           默认构建会给出结构化错误并说明怎么开)
                           <port> = 端口序号 (全十进制) 或端口名**子串** (大小写敏感);
                           子串命中多于一个 ⇒ 报错并**列出候选** (不猜)
  --midi-in-seconds <n>    采集时长 (默认 3; 上限 600 秒) —— 到点**必然退出**
                           报告行的口径 (两个**累计条数**, 单位都是**条**):
                             unsupported=     收到的消息里**不承载**的条数
                                              (系统专用/可变长/长度不符; 不是环满)
                             dropped-events=  环满而**被丢弃的事件**条数
                                              (从建环那一刻累计到**采集结束时那一次读**)
                           ⇒ 采了 3 秒却少听到几条时, `dropped-events` 会**明说丢了几条**,
                             而不是悄悄少几条
  --midi-in-write-notes    把这次采到的音符**写进工程** (谱面有反应): 每个音符一次
                           Op::AddNote, 来源标记 `OpOrigin::MidiInput`, **一次**提交
                           (可撤销、进提交史); 同一命令里的导出 / --save-as 能看到它们
  --midi-in-render <path>  把**同一批事件**推进 `EngineEvent` 环并**离线渲染**成
                           24-bit WAV (声音有反应): 事件经既有的 UI→引擎 SPSC
                           (EngineHost::send_engine_events), 由**与设备回调同一个**
                           `process_quantum` 渲染 ⇒ 产物是「事件真的作用到合成器」的声音;
                           报告行 `poly-notes-triggered=` 是「事件到了器件」的见证;
                           **不需要**先写工程 (谱面与声音是两件事, 见下);
                           帧数/采样率/声道/种子取内置 WAV 导出默认 (8 秒 48 kHz 立体声);
                           与 --export-wav 共用同一个量化实现 ⇒ 产物可比
  --midi-in-track <序号|名字子串>
                           音符写进哪条 / 事件发往哪条音轨; 规则与 --midi-in 的**端口**选择
                           同一套 (全十进制 ⇒ 序号，从 0 起; 否则名字子串, 大小写敏感; 命中 0 个 ⇒
                           列出可用音轨; 命中 >1 个 ⇒ 列出候选, 不猜);
                           写音符 (--midi-in-write-notes) 缺省 = 第一条**带 MIDI 片段**的
                           非主总线轨, 没有则响亮拒绝; 仅渲染 (--midi-in-render) 缺省 =
                           第一条非 master 音轨, **不要求** MIDI 片段; 两路不同, 别混用
  --import-midi <path>     把标准 MIDI 文件里的音符导入目标: 当前选中的 MIDI 片段, 否则
                           第一条**带 MIDI 摆放**的非主轨及其第一个 MIDI 摆放(音频摆放跳过);
                           目标轨无摆放时先建空 MIDI 片段与摆放, 只有没有任何非主轨的空工程
                           才新建 MIDI 轨; 非主轨都有摆放却无 MIDI 时响亮拒绝; 每个音符的
                           来源标记是 `OpOrigin::MidiInput`; 在导出与 --save-as **之前**执行
                           (同一命令里的导出/保存都能看到导入的音符); 非法输入不改坏工程;
                           多轨拆分时新建音轨自动连 master (单位增益), 无需手动接线即可出声
  --import-musicxml <path> 把 MusicXML / .mxl 文件里的音符导入目标轨: 未指定目标时取第一条
                           **已有 MIDI 摆放**的非主轨并入已有 MIDI 片段, 没有则兜底取第一条
                           **空的**非主轨新建 “Imported MusicXML” 片段, 只有 master 轨时新建
                           “MIDI 1” 轨; 只有没有任何非主轨带 MIDI 摆放、且没有空非主轨时
                           才响亮拒绝; GUI 导入用当前选中轨;
                           来源标记是 `OpOrigin::Import`; 在导出与 --save-as **之前**执行
                           (同一命令里的导出/保存都能看到导入的音符); 非法输入不改坏工程;
                           速度**总是**采纳, 拍号只在**空工程**采纳 (非空工程保留原拍号,
                           并在回执 losses 里逐个记原因); 只在**无窗口路径**上执行
                           (与 --import-midi 同一条既存口径)
  --import-audio <path>    把一份音频文件导入工程的片段池 (clip_pool), 来源标记是
                           `OpOrigin::Import`; 字节按内容寻址 (源字节的 SHA-256) 落进
                           --save-as 容器的 `assets/{{sha256}}`; 与 --import-midi 同位置
                           (在导出与 --save-as **之前**执行); 非法/非音频输入不改坏工程;
                           ⚠ 接受后缀 {import_extensions} (与 GUI/MCP 共用
                           `import_audio_file` 解码; .mp3 等不在清单内的后缀被明确拒绝);
                           ⚠ 只**登记片段**、不摆放 (摆放见台账的下一片);
                           ⚠ 只在**无窗口路径**上执行: 只给本开关 (不给 --save-as /
                           --export-* / --headless 等) 会进 GUI 路径, 导入**不会发生**
                           (与 --import-midi 同一条既存口径)
  --export-wav <path>      把当前工程**离线渲染**成音频 (默认 24-bit 立体声 WAV, 时长取工程可闻末端):
                           输出后缀决定容器: {export_suffixes} (.mp3 CBR 192 kbps /
                           .ogg Vorbis q4.0 / .flac 无损 / .bw64 BS.2088; .rf64 过后缀门
                           但 GUI/CLI 无可选 RF64 容器, 落盘前响亮拒绝); 音源默认
                           是**引擎音源** (与实时同一条装配; 给 `--sfz` 时改用该 SFZ); 最小音源
                           (**方波 + 首尾包络**) 仅作回退/判据对照, 不是默认音源;
                           与 --export-midi 同族: 不给 --open 时导出演示工程;
                           位深 / 采样率 / 时长 / 帧数由下面四条选
  --wav-bit-depth <d>      --export-wav 的 WAV/FLAC 位深：16 | 24 | 32f (默认 24)；32f 配 FLAC 响亮拒绝
                           (不写文件、不降位深; WAV/BW64 的 16/24 走平直 TPDF 抖动,
                            FLAC 16 走 TPDF+一阶噪声整形、24 走平直 TPDF (固定种子); 32f 是浮点**透传**, 不抖动;
                            ⛔ 写 `32` 是用法错误 —— 本仓 32 位只有浮点一种容器)
  --wav-sample-rate <hz>   --export-wav 的输出采样率, 只接受工程采样率, 其余值会被拒收 (MP3 只接受九种 MPEG 采样率):
                           (工程率须是规范枚举之一: 44100 | 48000 | 88200 | 96000 | 192000;
                           默认**跟随工程** audio_config.sample_rate; 显式给工程率等价于默认)
  --wav-seconds <秒>       --export-wav 的**时长** (不给时按工程可闻末端推导,
                           与 GUI/MCP 同款; 帧数 = round(秒 × 采样率);
                           要旧口径就显式给 8)
  --limiter                --export-wav 在**主总线推子之后**跑母线限制器
                           (默认关; 开启时补偿 33 帧前瞻延迟, 输出长度不变)
  --wav-frames <n>         --export-wav 的**精确帧数** (与 MCP render_master.frames 同量纲):
                           原样使用, 不再做秒×采样率换算; 与 --wav-seconds **互斥**;
                           必须是**正**整数 (0 帧是空产物, 按用法错误拒绝)
  --render-threads <n>     --export-wav 的显式渲染线程数 (与 MCP render_master.threads 同量纲):
                           缺省 = 多线程默认路径 (可用并行度); 给了就透传给渲染器, 输出逐字节相同;
                           必须是**正**整数 (0 线程没有语义, 按用法错误拒绝)
  --loudness-target <lufs>  --export-wav 的响度归一化目标 (LUFS, -70 到 0):
                           渲染后施加增益达到目标响度, 增益写进样本再落盘;
                           达不到目标 (偏离超过 0.5 LU) 时响亮失败, 不写文件;
                           不给 = 不归一化 (suggestedTrimDb 照旧只报建议)
  --true-peak-ceiling <dbtp> --export-wav 的真峰值上限 (dBTP, 必须 ≤ 0):
                           上限赢时减小增益 (目标没达到是预期, 如实报告);
                           只给上限不给目标时只做上限 (超了就衰减, 不抬响度)
  --mastering-clipper <spec> --export-wav 的母带削波段 (与 MCP masteringClipper 同口径):
                           逗号分隔 子键=数值: driveDb (0..=24) / ceilingDb (-6..=0) /
                           kneeDb (0..=6) / mix (0..=1) / oversample (1|2|4|8);
                           缺省子键取缺省值 (drive 6 / ceiling -1 / knee 3 / mix 1 / x4);
                           ⚠ mix 不只是音质旋钮, 它是**响度可达性开关**: mix<1 时有
                           (1-mix) 的干声绕过削波器、真峰值回落, --loudness-target 可能
                           物理上到不了 (上限只放行这么多增益); 可达上限见 MCP
                           data.loudness.reachableIntegratedLufs (CLI 回执无此字段);
                           必须与 --loudness-target 同给 (削波段排在响度增益之前)
  --export-midi <path>     把当前工程导出成**标准 MIDI 文件** (SMF 1): conductor 轨
                           (tick 0 的 tempo + 拍号) + 每条可闻且实际有音符的轨道一条 MTrk
                           (通道按**携带 MIDI 的工程轨槽位** 0,1,2,… 分配; 不可闻轨
                           保留槽位但不产生 MTrk; 轨通道取首个音符的显式 channel,
                           无则用槽位); **PPQ 与工程一致 (960)**;
                           字节由 yeban-render 的**唯一** SMF 编码器产出 (ADR-0001 D47),
                           与 --export-elements / --save-as 共用同一份**原子**落盘实现
  --export-musicxml <path> 把当前工程导出成 **MusicXML** (.musicxml 文本): 每条实际有
                           音符的 MIDI 轨一个部件 (音符时间 = 摆放起点 + 音符起点, 960 PPQ;
                           仅跳过静音摆放, 轨级 mute/solo 不影响导出);
                           速度/拍号落在 tick 0, tempo_map / time_signature_map 逐 tick 输出;
                           静音摆放/音频轨/主总线轨跳过并计数; 循环摆放不展开 (只导出第一遍);
                           与 --export-midi 同族: 拒绝覆盖已存在目标, 落盘走**原子**实现
  --export-song-overview <path.json>
                           把当前工程的**整曲总览图**算出来落成 JSON (设计稿 §8.2 的 `data`):
                           内容与 `tools/call get_song_overview` 的响应 `data` 对应 —— 同一份
                           工程经 `jq -S` 之后两边逐字节相同 (取整走 yeban-mcp 的**同一个**
                           `rounded`); 落盘缩进 2 空格 + 末尾换行 (给人看 / 给 diff 看);
                           ⭐ 不开窗口、不建 MCP 会话、不占端口、不碰会话令牌 ⇒ **没有显示器
                           的机器上也能批量算** (旧办法要起 GUI + 挂 xvfb + 连 MCP, 一次一个
                           工程); 落盘走**原子**实现 (同目录临时文件 -> rename, 失败不留半成品);
                           采样器读不到 ⇒ **响亮失败** (`samplerUnreadable`, 退出码 {export}),
                           ⛔ 不悄悄降级成纯谱面 (要那一档请显式给 --overview-score-only);
                           回执一行: `exported-song-overview:` + 落点/字节/小节数/渲染口径/
                           响度范围/高潮小节/异常条数; **默认构建里存在** (`{overview_feature}`
                           自 2026-11-12 起为默认 feature); `--no-default-features`
                           构建给这个开关 = 用法错误 (退出码 {usage})
  --export-song-overview-html <path.html>
                           把当前工程的**整曲总览图**算出来落成单文件自包含 HTML 报告:
                           内容与 `--export-song-overview` 的 JSON **同一份数** (同一份
                           工程、同一份取整, 经 `yeban-mcp` 的转置 + `yeban-dsp` 的**唯一**
                           渲染器生成, 与 `tools/call get_song_overview {{\"format\": \"html\"}}`
                           的 `data` 逐字节一致); 内联 CSS + 内联 SVG, 零外部资源、
                           不写 `<script>`, 可打印; 采样器读不到 ⇒ **响亮失败**
                           (`samplerUnreadable`, 退出码 {export}), ⛔ 不悄悄降级成纯谱面
                           (要那一档请显式给 --overview-score-only);
                           回执一行: `exported-song-overview-html:` + 落点/字节/小节数/
                           渲染口径/响度范围/高潮小节/异常条数; **默认构建里存在** (`{overview_feature}`
                           自 2026-11-12 起为默认 feature); `--no-default-features`
                           构建给这个开关 = 用法错误 (退出码 {usage})
  --overview-score-only     `--export-song-overview` 与 `--export-song-overview-html` 的**口径修饰**: 跳过整曲渲染, 只出谱面
                           分析 (回执 `render=score-only`; JSON 与 MCP `scoreOnly` 同语义: `renderMode`/`scoreOnly`/
                           `audioUnavailable` 为真且音频派生字段被剥离, HTML 带「没有做音频分析」声明);
                           单独给 = 用法错误 (它只改那一份产物的口径, 没有东西可修饰)
  --apply-ops <ops.json>    按 ops JSON 文件对当前工程做一次**批量编辑** (B 级缺口: ops 形态以
                           `OP_KINDS` 为准, 以前只有 MCP `propose_section` / `yeban_edit_notes` 能执行,
                           都要 GUI + 会话); 文件格式就是 `yeban_edit_notes` 的实参对象
                           (`{{\"trackId\"?, \"clipId\"?, \"ops\": [...]}}`, 顶层必须是对象,
                           顶层数组不接受); 执行管线与它**同一条** (`parse_ops` → `compile` →
                           一次 `Op::Batch` 提交, 来源 `OpOrigin::Import`, 一步撤销);
                           真执行**必须**配 `--save-as <out.yeban>` (⛔ 不猜落点, 不原地改
                           `--open` 的文件); 先全部解析、再一次性提交, 任何一步失败都在
                           提交之前返回 ⇒ 不留半批; 回执一行: `applied-ops:` + 文件/条数/
                           kind 列表/提交数; **默认构建里存在** (`{apply_ops_feature}`
                           自 2026-11-12 起为默认 feature); `--no-default-features`
                           构建给这个开关 = 用法错误 (退出码 {usage})
  --dry-run                `--apply-ops` 的**口径修饰**: 模拟, 不写盘 (解析与编译照旧跑,
                           提交改成在克隆上模拟施加 + 校验; 前置不满足时模拟照样失败,
                           ⛔ 不伪造成功); 回执一行: `applied-ops-dryrun:` + 文件/条数/
                           kind 列表 + `written=no`; 单独给 = 用法错误; 与 `--save-as`
                           同给 = 用法错误 (保存的会是**没改过**的工程)
  --export-stems <dir>     把当前工程的每条非 master 源节点轨各弹成一个 32-bit Float WAV,
                           落到指定目录 (B 级缺口: 以前只有 MCP `yeban_export_stems` 能做,
                           取分轨要开 GUI 挂 xvfb 一条条拿); 后端与它**同一份**
                           (`stems::export` / `stems::write`, `N + 1` 次渲染);
                           文件名 `{{序号}}.{{清洗后的轨名}}.wav` (序号最小 4 位, 保留
                           Unicode 字母/数字与 `._-` (汉字原样保留), 其余逐个换 `_`,
                           总长封顶 255 字节; 序号按工程非 master 轨序占位, 被
                           `--stems-track-ids` 过滤或跳过的轨不重排, 所以可能缺号;
                           有可见缺号时回执打 `stem-index-gaps:`, 文件名不是稳定 ID,
                           脚本用 manifest 的 trackId); 主总线与非源节点轨**不出文件**
                           但在回执里各有一行 `stem-skipped:` (⛔ 不静默丢轨); 目录不存在时
                           写盘时创建, 目标文件已存在时整批拒绝 (⛔ 不覆盖); 落盘逐条原子,
                           第 k 条失败时前 k−1 条保留、回执带续跑起点 (D5 部分成功是一等状态);
                           回执: `exported-stems:` 汇总 + 每条 `stem:`; 成功时同时在
                           目录里落一份机器可读 manifest (`stems-manifest.json`:
                           每条 stem 的 trackId/轨名/文件名/sha256/字节数等, 供
                           进程退出后核对与续跑判定); **默认构建里
                           存在** (`{export_stems_feature}` 自 2026-11-12 起为默认
                           feature); `--no-default-features` 构建给这个开关 =
                           用法错误 (退出码 {usage})
  --stems-track-ids <list> `--export-stems` 的**选轨修饰**: 逗号分隔的 ULID 清单
                           (如 `01J...,01J...`), 只导这些轨 (与 MCP `trackIds`
                           同义, 顺序无关); 缺省 = 全部非 master 源节点轨;
                           空清单/空条目 = 用法错误 (退出码 {usage}); 非法 ULID
                           与工程中不存在的身份由后端响亮拒绝 (退出码 {export},
                           ⛔ 不静默忽略); 单独给 (没有 `--export-stems`) =
                           用法错误 (退出码 {usage})
  --edit-samples <input>   采样库编辑的**批处理**出口 (缺口报告 C-1): 输入是采样目录
                           (递归取 .wav / .wave / .flac / .ogg) 或 .sfz 文件
                           (按 region 的 sample 与 pitch_keycenter 定目标音高);
                           每采样测基频 → 校正到 ±0.5 cent → 用 >2.2 kHz 分量
                           合成 mf/f 力度层 → 全部输出按目标 RMS 归一;
                           产物: <stem>_tuned.wav + <stem>_mf.wav + <stem>_f.wav
                           (+ .sfz 输入时多一份 <stem>_edited.sfz);
                           必须配 --sample-edit-out <dir> (不给 = 用法错误, 退出码 {usage});
                           ⭐ 不开窗口、不建 MCP 会话 ⇒ **没有显示器的机器上也能批量编**;
                           落盘走**原子**实现 (同目录临时文件 -> rename, 失败不留半成品);
                           测不到基频 / 偏离超一个八度 ⇒ **该采样跳过并记入报告**
                           (不静默编一个数, 不中止整批); 回执一行: `edited-samples:` +
                           输入/输出/采样数/校正数/层数/跳过数/目标 RMS/报告落点
  --sample-edit-out <dir>  `--edit-samples` 的**输出目录** (报告与编辑后样本的落点;
                           不存在即创建); 单独给 = 用法错误 (退出码 {usage})
  --sample-edit-rms <dbfs> `--edit-samples` 的**口径修饰**: 目标 RMS (dBFS, 缺省 -18);
                           取值域 -60..=0, 域外 = 用法错误 (退出码 {usage});
                           单独给 = 用法错误
  --sample-edit-layers <list>
                           `--edit-samples` 的**口径修饰**: 合成哪些伪造力度层
                           (none|mf|f|mf,f, 缺省 mf,f); 单独给 = 用法错误 (退出码 {usage})
  --sample-edit-no-tune    `--edit-samples` 的**口径修饰**: 跳过音准校正 (只做层合成
                           与归一); 单独给 = 用法错误 (退出码 {usage})
  --sample-edit-report-only
                           `--edit-samples` 的**口径修饰**: 只测算、只写报告, 不写音频
                           (预览口径); 单独给 = 用法错误 (退出码 {usage})
  --slice-audio <input.wav>  把一段音频切成采样器 region (onset 检测切到字 →
                           tape（变速变调）/shift/stretch 三变形 → 4/10 ms
                           淡入淡出): 产物是 `<stem>_<nnn>.wav` (32 位浮点,
                           与输入同采样率同声道) ＋ `<stem>.sfz` (每片一个
                           `<region>`, 根音从 `--slice-base-key` 起逐片 +1),
                           落在 `--slice-out` 指定的目录 (会创建, 含父目录);
                           采样器可直接加载; ⭐ 不开窗口、不建 MCP 会话、
                           不碰工程 ⇒ 没有显示器的机器上也能批量切; 输入
                           超 256 MiB 门 (与 `--import-audio` 同门) ⇒ 拒绝不截断;
                           回执一行: `sliced-audio:` + 输入/输出目录/SFZ/片数/
                           变形/根音/丢弃首段帧数
  --slice-out <dir>         `--slice-audio` 的**输出目录** (必填); 单独给 = 用法错误
  --slice-transform <spec>  `--slice-audio` 的**变形**: none（缺省, 不变形）|
                           tape:<比值 0.25..=4>（变速变调）| shift:<音分 -1200..=1200>
                           （移调, 时长不变）| stretch:<比值 0.25..=4>（拉伸, 音高不变）;
                           单独给 = 用法错误
  --slice-base-key <0..127> `--slice-audio` 的**第 0 片根音** (MIDI, 缺省 60 = C4;
                           第 i 片根音 = base_key + i, 超出 127 ⇒ 失败); 单独给 = 用法错误
  --slice-cuts <csv秒>      `--slice-audio` 的**显式切点** (秒, 逗号分隔, 如 0.25,0.5):
                           给定时覆盖 onset 检测, 第 0 帧起切, 什么都不丢;
                           切点 0 = 文件起点 (合法, 与首边界去重不产生空片); 单独给 = 用法错误
  --slice-min-gap-ms <ms>   `--slice-audio` 的 onset 检测**最小切点间隔** (毫秒, 缺省 80);
                           单独给 = 用法错误
  --slice-threshold-db <db> `--slice-audio` 的 onset 检测**绝对底线** (dBFS, 缺省 -50);
                           单独给 = 用法错误
  --export-lyrics <path.lrc> 把当前工程的歌词时间轴与已摆放音符音节汇聚导出成 LRC (词 + 时间戳):
                           每行词一个 `[mm:ss.cc]行` 时间戳 (与 Wang 的参照 LRC
                           `winter.lrc` 同一口径: 厘秒四舍五入, `[ti:标题]` /
                           `[ar:作者]` (作者非空时) / `[by:Yeban]` /
                           `[offset:0]` 头标签, 无词的工程只出头标签);
                           ⭐ 不开窗口、不建 MCP 会话、不占端口、不碰会话令牌 ⇒ **没有显示器
                           的机器上也能批量导出**; 落盘走**原子**实现 (同目录临时文件 -> rename,
                           失败不留半成品); 回执一行: `exported-lyrics:` + 落点/字节/行数;
                           **任何**构建里都存在 (产物是纯模型数据, 不经过 MCP, 不需要 feature 门)
  --export-als <path>      把当前工程导出成**实验性** Ableton Live Set (`.als`, 即
                           Gzip 压缩的 LiveSet XML) [ARCH-FMT-002]; 与 --export-midi
                           并列, 同属 ADR-0001 D47 的\"导出唯一出口 = app CLI\";
                           **映射损失表逐条打到 stdout** (`als-losses:` / `als-loss:` 行),
                           因此\"哪些构造没被映射\"对用户可见 (太长时礼貌截断并写明还剩几条);
                           产物是\"Ableton 风格\"而**不**声称能被 Live 11/12 打开
                           (仓库内无参考 .als); **只在** `--features {als_feature}` 的
                           构建里存在 —— 默认构建给这个开关 = 用法错误 (退出码 {usage})
  --export-logic <dir>      把当前工程导出成**实验性** Logic Pro 工程 bundle (`.logicx`,
                             一个**目录**, 不是文件) [ARCH-FMT-002]; 与 --export-als 并列,
                             同属 ADR-0001 D47 的\"导出唯一出口 = app CLI\"; 目录**会被创建**
                             (含父目录), 里面写 `Alternatives/<NNN>/ProjectData` +
                             `MetaData.plist` + `DisplayState.plist` 与
                             `Resources/ProjectInformation.plist`;
                             **后缀**: 目标**必须**以 `.logicx` 结尾 —— 缺了会**自动补**
                             (`hello` ⇒ `hello.logicx`; macOS 的 `open -a` 靠扩展名认
                             bundle, `open -a \"Logic Pro\" hello` 会报错); 已带则**不**重复加
                             (`foo.logicx` 不变 `foo.logicx.logicx`), 回执的 `path=` 打印
                             **实际**路径 (见下面的用法示例);
                             **映射损失表逐条打到 stdout** (`logic-losses:` / `logic-loss:` 行),
                             因此\"哪些构造没被映射\"对用户可见 (太长时礼貌截断并写明还剩几条);
                             **打开结论（实测，勿外推）**: 本机 **Logic Pro 12.2** 能打开**供体拼接**
                             产物 (负责人实测, 2026-10-06); **3 轨**那份另有一次人类验收 ——
                             负责人 2026-10-18 在真机 Logic Pro 12.2 上报\"三条轨正常播放\",
                             且**三条轨各有自己的音色** (`Studio Grand` / `Studio Grand` /
                             `Epic Cloud Formation`); ⚠ 但那三个音色来自**供体**的通道条,
                             ⛔ **不是用户工程的设备链** —— 用户挂的 EQ / 混响 / 采样器**不会**
                             出现在 `.logicx` 里 (我们自己的设备链另按 `未映射:` 条目逐条点名);
                             仍**未验**: 第 3 槽 1 小节 region 长度 / 其它版本与机器 /
                             `b0`/`b1` 的 16 字节结构 (已证明**不是**音色路由的必要条件);
                             自研 (无供体) 写入器的产物被拒绝过两次
                             (账本第 403、405 轮), 结论不覆盖其它 Logic 版本与其它机器; **只在**
                             `--features {logic_feature}` 的构建里存在 —— 默认构建给这个开关
                             = 用法错误 (退出码 {usage})
  {logic_inspect_switch} <dir>
                            Logic Pro demo bundle 的**只读探针** (⛔ **不是导入器**) [ARCH-FMT-002]
                             / #143: 扫 <dir> 下的 Apple demo (`*.logicx` 目录), 逐台打印
                             MetaData 七键 / 轨道 / 区域 (**过滤前后两个读数都给**) / 音符 / AuRg,
                             最后一行是合计; 目录不存在 ⇒ 打印\"无 demo、跳过\"并退出 {ok}
                             (CI/其它机器不受影响); 目录存在但解析失败 ⇒ 失败 (退出码 {open})
                             —— ⛔ **不**静默跳过; ⛔ 不写 demo、不写工程、不产出可导入文档
                             (Apple 演示工程有版权); **只在** `--features {logic_import_feature}`
                             的构建里存在 —— 默认构建给这个开关 = 用法错误 (退出码 {usage})
  --print-shortcuts        打印快捷键策略表在本版本的判定结果 [UI-A11Y-001/002]
  --debug                  调试输出 (T-FIX-70): 多打印一批 [debug] 诊断行; T-FIX-1882 起
                           完整内部 `automation-engine:` 行也只在这一档（或 --log-file /
                           调试汇点）出现；默认成功路径不给它，unapplied>0 时只给一句
                           `automation:` 用户提示
                           (全部输出/输入设备枚举 / 设备协商每一步与最终结果 /
                           宿主打开结果 / 装载逐项明细 / 导出回执明细);
                           与主菜单「设置 → 调试输出」的已存开关、--log-file
                           任一开启即生效; 全关时输出与旧版逐字一致
  --log-file <path>        把调试行另写一份到该文件 (便于回传诊断); 给出即
                           视为开启调试输出; 启动时创建/截断, 打不开 = 响亮的
                           启动错误 (退出码 {usage}), 不静默继续
  --theme <{themes}>
                           选择界面主题; 重复给以最后一个为准 (默认 default = yeban 调色板)
  --lang <{langs}>
                           选择界面语言; 重复给以最后一个为准 (默认 zh-CN = 简体中文);
                             运行期可在主菜单「设置 → 语言」切换, 不必重启
                             default    水墨 + 颜料 (**2026-10-07 起是默认主题**): 背景/面板/线
                                        几乎零饱和, 颜色只留在内容上, 唯一强调色 (`accent`)
                                        整份界面只出现一次。取值**由负责人下发的具名调色板指定**
                                        (2026-10-07 HTML mock; 取代 2026-10-06 的采样推导),
                                        逐条映射见 ui/tokens.slint §6b。
                                        `yeban` 是它的**别名**, 解析到同一支调色板 (旧名继续可用)
                             brand      本仓品牌深色 —— **2026-10-07 之前的默认外观** (那时 CLI
                                        名是 `default`, 本次改名让给 yeban 调色板)。它是本仓
                                        自己的品牌色 (assets/brand/ 从母版 SVG 提取), 不读 Palette
                             inkmoor    负责人设计稿「墨泊 InkMoor · 枫桥夜泊」: 冷墨阶 +
                                        渔火唯一暖强调, 圆角偏柔。取值来自那份 mock 的
                                        `body.inkmoor` 变量块, 逐条映射见 ui/tokens.slint §6e
                             plume      负责人设计稿「孤烟 Plume · 使至塞上」: 与墨泊成对的
                                        暖沙阶 + 落日唯一暖强调, 几何偏锐。取值来自同一份 mock
                                        的 `body.plume` 变量块, 逐条映射见 ui/tokens.slint §6e。
                                        **本切片只换颜色**: 圆角 / 指针形态 / 录音光环 /
                                        长河一线 / 标题栏主题标签等几何·动画·结构差异
                                        **没有**实现 (见 ui/tokens.slint §6f)
                             material   Material Design 的 Slint `Palette` 角色
                             fluent     Fluent Design System 的 `Palette` 角色
                             cupertino  macOS 观感的 `Palette` 角色
                             native     平台原生风格别名 (macOS→cupertino / Windows→fluent /
                                        Android→material / Linux·BSD→有 Qt 则 qt 否则 fluent)
                           **边界 (实测, 别外推)**: 本仓界面 100% 自绘 (Rectangle x74,
                           Slint 内建控件 x0), 所以 Slint 内建风格本身改不动我们的像素;
                           `--theme` 改的是 ui/tokens.slint 的颜色令牌 —— 十三支品牌色在
                           default / brand / inkmoor / plume 之外的主题下改为读 `Palette.*`。而 Slint 1.18.1
                           **没有**运行时换风格的 API (风格只能编译期定, 见下面的
                           {slint_style_env}), 因此四个内建名字共享**本二进制编进来的那一个**
                           风格; `{print_theme}` 会把这件事如实打出来。
                           生效范围: 只有真的构造窗口的路径 (GUI / --headless-idle);
                           `--headless` 一个 Slint 对象都不构造, 因此接受本开关但不生效
  --texture <{textures}>
                           选择界面质感 (与 --theme 正交); 重复给以最后一个为准
                             flat       扁平 (**默认**): 现行观感, 一位不动
                             physical   实体: 精密仪器质感 (单一左上光源; 面板磨砂金属 /
                                        旋钮阳极氧化铝 / 屏面玻璃 / 按键软触), 参数表见
                                        ui/tokens.slint §10。**只对深色配色** (brand /
                                        default) 生效, 其余配色自动回落 flat
                           生效范围与 --theme 相同 (GUI / --headless-idle)
  {print_theme}          打印主题报告: 请求的主题 / 生效的调色板来源 / 本二进制实际
                           编译进来的 Slint 风格 (由 build.rs 注入, 不是从命令行推出来的)
  --project-sample <default|demo|filled|empty>
                           选择\"没有 --open 时\"用哪个工程 (默认 default; demo 为
                           default 的别名);
                           empty = 0 音轨 + 1 主总线的空工程 (规范 空工程空闲常驻内存
                           [BASELINE-002] 所指的那个对象); 重复给以最后一个为准
  --headless-idle          无窗口模式下**真的**构造 Slint 控件树: 自研软件平台
                           (MinimalSoftwareWindow + SoftwareRenderer, 不需要显示器),
                           逐行光栅化一帧当见证, 空闲 N 秒后退出 (N 由 --idle-seconds 给)。
                           这是 [BASELINE-002] 那句 空工程空闲常驻内存 要量的**对象**
                           (--headless 一个 Slint 对象都不构造); 与 --headless 同时给
                           = 只走本模式 (它是更强的形态), 握手行换成 {idle_handshake}。
  --idle-seconds <N>        --headless-idle 的空闲秒数 / UI 控制面的服务秒数
                            (整数 1..={max_idle});
                            只对 --headless-idle 与 {ui_mcp_switch} 有意义,
                            单独给 = 用法错误 (退出码 {usage}); 重复给以最后一个为准
  --enable-mcp-http        把**领域 MCP** 的环回 HTTP JSON-RPC 控制面挂进**本进程**
                           (形态 A, [ROAD-M4-001]): 只绑 127.0.0.1:0 (端口由系统分配,
                           绑后回读断言是环回)、强制 256-bit Bearer 令牌鉴权;
                           默认**关**, 且只在 `--features in-process-mcp` 的构建里存在;
                           令牌落 ~/.yeban/session.token (0600), 只报路径不报令牌。
                           等价入口: 环境变量 {mcp_env}=1
  {ui_mcp_switch} [构建状态: {ui_mcp_build_status}]
                           把 **UI 控制面** (14 条 `ui/*` 方法, [ARCH-UI-004]) 挂成一个
                           真的能 curl 的**环回**入口: 只绑 127.0.0.1:0 (端口由系统
                           分配, 绑后回读断言是环回)、强制 256-bit Bearer 令牌鉴权
                           (缺失 / 错误 ⇒ 401 + WWW-Authenticate)、**生产模式** ⇒
                           `ui:inject` 族硬禁 (403 `forbidden-in-production`, 判定
                           **先于**令牌校验); 默认**关**, 且只在
                           `--features {ui_mcp_feature}` 的构建里存在; 令牌落
                           ~/.yeban/session.token (0600), 只报路径不报令牌;
                           令牌写不进去 ⇒ **停机并释放监听口** (fail closed)。
                           端点路径 {ui_mcp_path} (与领域 MCP 的 /mcp 刻意不同)。
                           进程形态: 软件光栅化平台上的**活控件树** —— 不创建 OS 窗口、
                           不进阻塞事件循环, 因为 `slint::platform::set_platform`
                           每线程只能装一次, 而 GUI 路径已经把 winit 后端装上了。
                           配 --headless-idle + --idle-seconds <N> = 服务 N 秒后自动
                           停机并释放; 不配 = 服务到进程被终止 (Ctrl-C / kill)。
  --ui-test-mode           [PATCH] 把 {ui_mcp_switch} 从**生产模式**切成**测试模式**,
                           从而开放 `ui:inject` 族 (指针 / 键盘注入)。**必须**与
                           {ui_mcp_switch} 同时给, 且**必须**置环境变量
                           YEBAN_ALLOW_UI_INJECT=1 —— 两把锁少一把就是用法错误, 不静默降级。
                           只为本机自动化验收存在; 真实用户会话不应打开。
  --open-plugin-editor <path>
                           打开指定 VST3 插件 (.vst3 路径) 的原生 GUI 编辑器 (macOS 一期;
                           VST3 宿主随常规构建无条件编译，无需任何 Cargo 特性开关)。

运行形态:
  yeban-app                启动 GUI (需要显示器; 进入阻塞事件循环)
  yeban-app --open a.yeban 用打开的那个工程启动 GUI
  任一\"无窗口开关\"(--headless / --dump-elements / --print-shortcuts /
  --print-theme / --export-elements / --export-midi / --export-wav /
  --export-song-overview / --export-song-overview-html / --apply-ops / --export-stems / --edit-samples / --slice-audio / --export-lyrics / --export-musicxml / --export-als / --export-logic / --save-as /
  --record-wav / --sfz /
  --track-sampler / --midi-in / --midi-in-render / --midi-in-write-notes)
  都不构造窗口、不进事件循环, 并打印握手行 `{handshake}`。
  `--headless-idle` 是**另一档**: 它同样不创建 OS 窗口、不进阻塞事件循环, 但它**会**
  构造一个软件窗口 + 真控件树并光栅化一帧, 因此握手行是 `{idle_handshake}`
  (与 `{handshake}` 刻意不同 —— 后者的语义是\"一个 Slint 对象都没构造\")。
  `--help` / `--version` 是短路命令, 不打印握手行。

组合语义 (都是有意的, 不是碰巧):
  --headless 与 --open 同时给  不构造窗口, 但**真的**打开文件并打印它的读数
                               ⇒ 无显示器环境下的\"打开这个工程\"自检
  --headless 单独给            不打开任何文件, 用演示工程自检
                               (输出里 `project-source:` 会说明)
  --midi-in-write-notes / --midi-in-render / --midi-in-track
                               **必须**与 --midi-in 一起给 (单独给 = 用法错误, 退出码 {usage})
                               —— 否则它们会被静默忽略, 而**静默忽略**正是本仓最忌讳的形态
  --midi-in 两条落地路径        谱面: --midi-in-write-notes (音符进工程, 可撤销/可导出)
                               声音: --midi-in-render <path> (事件进环 ⇒ 离线渲染)
                               两者**互相独立**、可单给、可同给 (同给时都生效)
  两条同给时的顺序              **先声音 → 再谱面**: 先渲染的是**还没写进工程**的那一份
                               ⇒ 每条音符只被触发一次 (否则环与快照排程会各触发一次 = 双触发)
                               两者都不给时 --midi-in 仍是**只读**诊断 (⛔ 不建会话、⛔ 不写盘)
  --sampler-track 与 --track-sampler
                               --sampler-track 只**选目标轨**, 必须与 --track-sampler 一起给
                               (单独给 = 用法错误, 退出码 {usage}); 缺省 = 身份序第一条
                               非主总线轨 (旧行为, 逐字节不变); 指定不存在的身份 / 主总线
                               = 响亮报错 (退出码 {open}), ⛔ 不静默回落到第一条;
                               两个开关都可重复, **按出现位置一一配对** ⇒ 条数必须相等
                               (多份乐器不给目标轨 / 条数不等 / 同一目标轨两次 = 用法错误,
                               退出码 {usage}: 后者会静默覆盖前者)
  --save-as 不给 --open        保存的是演示工程, 输出 `saved: ... from=sample=default` 明说
  --save-as 与 --headless      两者都是无窗口路径, 可以一起给 (保存不需要窗口)
  --export-elements 与 --export-midi 与 --export-song-overview 与 --export-song-overview-html 与 --export-wav
  与 --export-stems 与 --export-als
  与 --export-logic 与 --save-as 任意组合
                               顺序固定: **先**导出元素, **再**导出 MIDI, **再**导出总览图,
                               **再**导出总览图 HTML, **再**导出 WAV, **再**导出分轨, **再**导出 .als, **再**导出
                               .logicx, **最后**保存工程;
  --export-elements 与 --export-midi 与 --export-song-overview 与 --export-song-overview-html 与 --export-lyrics
  与 --export-als 与 --export-logic 与 --save-as 任意组合
                               顺序固定: **先**导出元素, **再**导出 MIDI, **再**导出总览图,
                               **再**导出总览图 HTML, **再**导出 LRC, **再**导出 .als, **再**导出 .logicx, **最后**保存工程;
                               任一导出失败 ⇒ 不写工程 (退出码 {export})
  --apply-ops 与 --save-as    真执行**必须**配 --save-as (不给 = 用法错误, 退出码 {usage});
                               编辑发生在内存里, 不给落点就等于改完即丢 (⛔ 不猜落点,
                               不原地改 --open 的文件); `--dry-run` 时**不**配 --save-as
                               (干跑不写盘; 同给 = 用法错误)
  --apply-ops 不给 --open     编辑的是演示工程, 保存时输出 `saved: ... from=sample=...` 明说
  --export-stems 不给 --open  同上: 导出的是演示工程, 回执里没有 from= 字段 —— 工程来源仍由
                               `project-source:` 那一行给, 不再有第二个说法
  --export-midi 不给 --open    导出的是演示工程, 输出 `exported-midi: ... from=sample=...` 明说
  --export-wav 不给 --open    同上: 导出演示工程, 输出 `exported-wav: ... from=sample=...` 明说
  {overview_switch} 不给 --open
                               同上: 算的是演示工程 (回执里没有 from= 字段 —— 工程来源仍由
                               `project-source:` 那一行给, 不再有第二个说法)
  {lyrics_switch} 不给 --open
                               同上: 导出的是演示工程 (回执里没有 from= 字段 —— 工程来源仍由
                               `project-source:` 那一行给, 不再有第二个说法)
  --export-als 不给 --open    导出的是演示工程, 输出 `exported-als: ... from=sample=...` 明说
  --export-logic 不给 --open  导出的是演示工程, 输出 `exported-logic: ... from=sample=...` 明说
  --help / -h, --version / -V  短路: 出现即打印并退出 {ok}, 其余参数(含未知参数)不再检查
  --open / --save-as / --export-elements / --export-midi / {overview_switch} /
  --apply-ops / --export-stems / {sample_edit_switch} /
  --export-als / --export-logic
                               各只能给一次; 重复给 = 用法错误 (退出码 {usage})
  --headless-idle 与 --save-as / --export-elements / --export-midi /
  {overview_switch} / --apply-ops / --export-stems / {sample_edit_switch} /
  --export-als / --export-logic / --dump-elements / --print-shortcuts
                               不能组合 = 用法错误 (退出码 {usage}): 那会把写盘 / 导出
                               **静默**丢掉, 而本模式的输出契约只有一条 —— 建树 + 空闲 + 读数
  --headless-idle 与 --idle-seconds
                               必须成对; 缺一个 = 用法错误 (退出码 {usage}), 绝不默认空闲时长
  --enable-mcp-http 与任一\"无窗口开关\"
                               不能组合 = 用法错误 (退出码 {usage}): 控制面要挂在**正在跑的
                               GUI 进程**里 (形态 A), 批处理路径挂上去只会\"刚绑好就拆掉\"
  {ui_mcp_switch} 与 --headless / --dump-elements / --print-shortcuts /
  --export-* / --save-as / {mcp_switch} / {sample_edit_switch}
                               不能组合 = 用法错误 (退出码 {usage}): 前一组会被**静默丢掉**;
                               与领域 MCP 那条不在同一个进程形态里 —— 领域控制面要挂在
                               **正在跑的 GUI 事件循环**里, 而 ui/* 的 Tier-1 执行面只能装在
                               软件光栅化平台上 (set_platform 每线程一次且必须先于组件构造)
  {ui_mcp_switch} 与 --headless-idle 可以一起给
                               两个开关说的是同一档进程形态 (软件平台上的活控件树);
                               同时给 => 走 UI 控制面 (它更强: 真的应答 ui/*)
  {ui_mcp_switch} 与 --idle-seconds
                               --idle-seconds 可选: 给了就服务到点自动停机并释放监听口,
                               不给就一直服务到进程被终止 (Ctrl-C / kill)

环境变量:
  SLINT_BACKEND=headless   与 --headless 等价 (yeban 自研哨兵值; Slint 1.18.1 无此后端)
  {slint_style_env}=<style>       **编译期**选 Slint 内建风格 (Slint 自己的入口, 见 build.rs)。
                           这是本版本换**风格**的唯一办法 —— 运行时没有这个 API;
                           可用取值 = fluent | fluent-light | fluent-dark | material |
                           material-light | material-dark | cupertino | cupertino-light |
                           cupertino-dark | cosmic | cosmic-light | cosmic-dark | qt | native。
                           没设时 = fluent (Slint 自己的默认)。注意这是**风格**层的默认,
                            与 `--theme` 的默认 (`default` = yeban 调色板) 是两层, 互不代替。
                           非法的取值会让**构建**失败 (不由编译器给英文诊断), 因为一个
                           拼错的风格名静默回落到 fluent 正是本仓库最忌讳的假绿
  {mcp_env}=1              与 --enable-mcp-http 等价 (同样只在带 `in-process-mcp`
                           的构建里有效; 默认关)

退出码:
  {ok} 成功 (含 --help / --version / 无头自检完成)
  {ui} 界面路径失败 (无法创建窗口 / 事件循环异常 / 工程无法投影成界面)
  {usage} 命令行用法错误 (未知开关 / 缺取值 / 重复给只能给一次的开关 / 未知工程样本 /
      未知主题 ({theme_switch} 的取值不在 {themes} 里) /
      --idle-seconds 单独给或与 --headless-idle 组合不当 / 非法空闲秒数 / 不该组合的开关同给 /
      --enable-mcp-http 与无窗口开关同给或本次构建未编译 `in-process-mcp` /
      {ui_mcp_switch} 与不该组合的开关同给或本次构建未编译 `{ui_mcp_feature}` /
      {overview_switch} 在本次构建未编译 `{overview_feature}` /
      --overview-score-only 单独给 (它只修饰 {overview_switch}) /
      --apply-ops / --export-stems 在本次构建未编译 `in-process-mcp` /
      --dry-run 单独给 (它只修饰 --apply-ops) /
      --apply-ops 真执行没配 --save-as / --dry-run 与 --save-as 同给 /
      --export-als 在本次构建未编译 `{als_feature}` /
      --export-logic 在本次构建未编译 `{logic_feature}` /
      {logic_inspect_switch} 在本次构建未编译 `{logic_import_feature}`,
      或与其它参数组合 (它是独立只读探针) /
      {import_logic_switch} 在本次构建未编译 `{import_logic_feature}` /
      没配 --save-as / 与其它参数组合 (它是独立导入命令))
  {open} --import-midi 失败 (读文件 / 解析 SMF / 空文件 / 没有目标音轨或摆放 / 提交被拒)
  {open} --import-audio 失败 (读文件 / 超过 256 MiB 单文件上限 / 后缀不在接受清单或解码失败 / 提交被拒)
  {open} --import-logic 失败 (读 demo / ProjectData 记录流不合法 / 采样率不在规范枚举 /
     没有 karT 轨道 / 建出的工程未通过模型校验; 输入路径不存在是 skip, ⛔ 不算失败)
  {open} --sfz 失败 (读文件 / SFZ 文本非法)
  {open} --track-sampler 失败 (没有展示轨 / 路径不是 UTF-8 / 样本字节缺失 / 提交被拒 /
      --sampler-track 的身份形状不对 / 工程里没有该身份 / 该身份是主总线)
  {usage} --sampler-track 没和 --track-sampler 一起给,
      或两个开关的条数对不上 / 同一个目标轨被指定两次 (可重复, 按出现位置一一配对)
  {open} --midi-in 失败 (端口不存在或名字有歧义 / 宿主不可用 / 本次构建未编译 `midi-input` 特性)
  {open} --midi-in-write-notes / --midi-in-render 失败 (一条音符都没有 / 没有可写目标 /
     没有可发声的目标音轨 / 音轨选择器命中 0 或多条 / 提交被拒 / 引擎重建失败)
  {export} --midi-in-render 的 WAV 落盘失败 (与 --export-wav 同一档)
  {usage} --record-seconds 没和 --record-wav 一起给
  {usage} --wav-bit-depth / --wav-sample-rate / --wav-seconds / --wav-frames 没和
      --export-wav 一起给, 或取值非法 (位深只有 16|24|32f; 采样率只有规范枚举那五个;
      秒数必须为正; 帧数必须为正整数; --wav-frames 与 --wav-seconds 互斥)
  {open} --open 失败 (读文件失败 / 超过 4 GiB 上限 / 不是 `.yeban` 容器 /
     容器拒绝: 压缩法 / Zip-Slip / 解压炸弹 / 截断 / CRC 不匹配 / 缺件 / 非法 project.json …)
  {save} --save-as 失败 (临时文件 / 刷盘 / 原子重命名任一步失败, 或容器写出被拒)
  {open} --apply-ops 失败 (读文件 / ops JSON 非法 / 未知 kind / 缺顶层身份 /
      编译失败 / 提交被拒)
  {export} --export-stems 失败 (路径不是目录 / 目标文件已存在 /
      渲染失败 / 落盘失败; 错误行里带稳定码; 落盘失败时带 D5 部分成功回执)
  {export} --export-elements 失败 / --export-midi 失败 / --export-wav 失败 /
      {overview_switch} 失败 (采样器读不到 / 渲染失败 / 落盘失败; 错误行里带稳定码) /
      --export-als 失败 / --export-logic 失败
      (I/O; 或工程里没有可导出的 MIDI 音符 / 拍号分母不是 2 的幂 /
      工程 PPQ 与编码器默认 PPQ 不一致 / 编码器拒绝越界的音高或力度 /
      .als 的映射或 Gzip 封装失败 / .logicx 的 bundle 目录建不出来)

示例 (全部已在真二进制上跑过):
  yeban-app --headless
  yeban-app --headless --project-sample empty
  yeban-app --open song.yeban --headless
  yeban-app --headless-idle --idle-seconds 2 --project-sample empty
  yeban-app --enable-ui-mcp-http --headless-idle --idle-seconds 30
  YEBAN_ALLOW_UI_INJECT=1 yeban-app --enable-ui-mcp-http --ui-test-mode --headless-idle --idle-seconds 30
  yeban-app --open song.yeban --save-as copy.yeban
  yeban-app --open song.yeban --dump-elements
  yeban-app --open song.yeban --export-elements elements.txt
  yeban-app --open song.yeban --record-wav take.wav --record-seconds 8
  yeban-app --record-wav tone.wav --record-seconds 3 --record-source tone
  yeban-app --open p.yeban --sfz strings.sfz --record-wav take.wav --record-seconds 8
  yeban-app --sfz strings.sfz --export-wav out.wav   # 导出的音源 = 该 SFZ
  yeban-app --open song.yeban --track-sampler p.sfz --export-wav out.wav  # 轨上的乐器先装好再导出
  yeban-app --open song.yeban --sampler-track 01J8Z5Q0R7K3M9X2V4B6N8P0A0 --track-sampler p.sfz --save-as tuned.yeban  # 指定轨 (身份)
  yeban-app --import-midi take.mid --save-as song.yeban
  yeban-app --open song.yeban --import-audio kick.wav --save-as song.yeban
  yeban-app --open song.yeban --export-midi song.mid
  yeban-app --open song.yeban --export-wav song.wav
  yeban-app --open song.yeban --export-song-overview overview.json  # 无显示器也能算总览
  yeban-app --open song.yeban --export-song-overview score.json --overview-score-only
  yeban-app --open song.yeban --export-song-overview-html overview.html  # 总览报告（单文件 HTML）
  yeban-app --open song.yeban --export-song-overview overview.json --export-song-overview-html overview.html  # JSON 与 HTML 两份都出
  yeban-app --open song.yeban --apply-ops ops.json --save-as edited.yeban  # 无显示器也能批量改工程
  yeban-app --open song.yeban --apply-ops ops.json --dry-run  # 只模拟, 不写盘
  yeban-app --open song.yeban --export-stems stems/  # 无显示器也能取分轨 (目录不存在时写盘时创建)
  yeban-app --open song.yeban --export-lyrics song.lrc  # 歌词时间轴导出成 LRC
  yeban-app --open song.yeban --export-wav shaped.wav --wav-bit-depth 16 --wav-seconds 4  # --wav-sample-rate 只接受工程采样率
  yeban-app --open song.yeban --export-wav exact.wav --wav-frames 192000  # 与 MCP render_master.frames 对齐
  yeban-app --open song.yeban --export-logic out/Song.logicx
  yeban-app --open song.yeban --export-logic out/hello   # ⭐ 缺 `.logicx` 会补成 out/hello.logicx
  yeban-app --inspect-logic \"/Library/Application Support/Logic/Logic Pro X Demosongs\"
  yeban-app --probe-instruments   # ⭐ 逐条读库内 SFZ 的样本字节 (约 10 分钟), 末尾给 total=
  yeban-app --print-theme
  yeban-app --theme material
  yeban-app --theme default
  yeban-app --theme yeban
  yeban-app --theme brand
  {slint_style_env}=cupertino cargo build -p yeban-app
  yeban-app --version
",
        handshake = HEADLESS_HANDSHAKE,
        idle_handshake = HEADLESS_IDLE_HANDSHAKE,
        max_idle = MAX_IDLE_SECONDS,
        mcp_env = MCP_HTTP_ENV,
        ui_mcp_switch = UI_MCP_HTTP_SWITCH,
        ui_mcp_feature = UI_MCP_HTTP_FEATURE,
        ui_mcp_build_status = ui_mcp_http_build_status(),
        ui_mcp_path = UI_MCP_PATH,
        mcp_switch = MCP_HTTP_SWITCH,
        als_feature = ALS_EXPORT_FEATURE,
        overview_feature = SONG_OVERVIEW_FEATURE,
        overview_switch = SONG_OVERVIEW_SWITCH,
        apply_ops_feature = APPLY_OPS_FEATURE,
        export_stems_feature = EXPORT_STEMS_FEATURE,
        sample_edit_switch = SAMPLE_EDIT_SWITCH,
        lyrics_switch = LYRICS_SWITCH,
        logic_feature = LOGIC_EXPORT_FEATURE,
        logic_inspect_switch = LOGIC_INSPECT_SWITCH,
        logic_import_feature = LOGIC_INSPECT_FEATURE,
        import_logic_switch = IMPORT_LOGIC_SWITCH,
        import_logic_feature = IMPORT_LOGIC_FEATURE,
        print_theme = PRINT_THEME_SWITCH,
        slint_style_env = SLINT_STYLE_ENV,
        theme_switch = THEME_SWITCH,
        themes = Theme::accepted_names().join("|"),
        langs = Language::accepted_names().join("|"),
        textures = Texture::accepted_names().join("|"),
        ok = EXIT_OK,
        ui = EXIT_UI,
        usage = EXIT_USAGE,
        open = EXIT_OPEN,
        save = EXIT_SAVE,
        export = EXIT_EXPORT,
        import_extensions = SUPPORTED_AUDIO_IMPORT_EXTENSIONS
            .iter()
            .map(|extension| format!(".{extension}"))
            .collect::<Vec<_>>()
            .join(" / "),
        export_suffixes = SUPPORTED_EXPORT_SUFFIXES
            .iter()
            .map(|suffix| format!(".{suffix}"))
            .collect::<Vec<_>>()
            .join(" / "),
    )
}

/// 版本行（`--version` / `-V` 的原样输出）。
#[must_use]
pub fn version_text() -> String {
    format!("yeban-app {}", yeban_model::project::DEFAULT_WRITER_VERSION)
}

/// `--project-sample` 可选的内置工程样本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sample {
    /// 启动底座夹具（`bridge::demo_project()`，6 条普通轨 + 主总线；
    #[default]
    Default,
    /// `yeban-model` 的规范级丰富样本（`samples::filled_project()`）。
    Filled,
    /// `yeban-model` 的规范级**空**工程样本（`samples::default_project()`）。
    Empty,
}

impl Sample {
    /// 报告用的稳定短名（`--project-sample` 的取值）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Filled => "filled",
            Self::Empty => "empty",
        }
    }

    /// 报告行里对"这是哪种内置工程"的措辞。
    #[must_use]
    pub const fn origin_label(self) -> &'static str {
        match self {
            Self::Empty => "内置空工程 0 音轨 ＋ 1 主总线",
            Self::Default | Self::Filled => "内置演示工程",
        }
    }

    /// 构造样本工程。
    #[must_use]
    pub fn project(self) -> YebanProjectV1 {
        match self {
            Self::Default => crate::bridge::demo_project_for_playback(),
            Self::Filled => crate::bridge::filled_project_for_playback(),
            Self::Empty => yeban_model::samples::default_project(),
        }
    }

    /// 构造样本自带的**会话资产池字节**（任务单 `#142`）。
    #[must_use]
    pub fn assets(self) -> Vec<(yeban_model::AssetHash, Vec<u8>)> {
        match self {
            Self::Default => yeban_model::samples::demo_project_assets(),
            Self::Filled => yeban_model::samples::filled_project_assets(),
            Self::Empty => Vec::new(),
        }
    }
}

/// 界面语言（双语 i18n，line/ui-i18n；设计见 `docs/app-i18n-notes.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    /// 简体中文（默认；词表源语言，`select_bundled_translation("")` 回到这一支）。
    #[default]
    ZhCn,
    /// 英文（en-US bundled translation）。
    EnUs,
    /// 法文（fr-FR bundled translation）。
    FrFr,
    /// 西班牙文（es-ES bundled translation）。
    EsEs,
    /// 巴西葡萄牙文（pt-BR bundled translation）。
    PtBr,
    /// 日文（ja-JP bundled translation）。
    JaJp,
    /// 韩文（ko-KR bundled translation）。
    KoKr,
    /// 俄文（ru-RU bundled translation）。
    RuRu,
    /// 德文（de-DE bundled translation）。
    DeDe,
}

impl Language {
    /// 全部语言（默认在前）。
    pub const ALL: [Self; 9] = [
        Self::ZhCn,
        Self::EnUs,
        Self::FrFr,
        Self::EsEs,
        Self::PtBr,
        Self::JaJp,
        Self::KoKr,
        Self::RuRu,
        Self::DeDe,
    ];

    /// 语言在 [`Self::ALL`] 中的下标（`0..9`）。
    #[must_use]
    pub const fn index(self) -> usize {
        crate::l9!(self; 0; 1; 2; 3; 4; 5; 6; 7; 8)
    }

    /// 按 [`Self::ALL`] 顺序（`ZhCn, EnUs, FrFr, EsEs, PtBr, JaJp, KoKr, RuRu, DeDe`）从 9 语文案表中取对应项。
    #[must_use]
    pub const fn pick(self, table: [&str; 9]) -> &str {
        table[self.index()]
    }

    /// 命令行**规范名**（`--lang <name>`），同时也是 bundled 词表的目录名
    #[must_use]
    pub const fn name(self) -> &'static str {
        crate::l9!(self => "zh-CN"; "en-US"; "fr-FR"; "es-ES"; "pt-BR"; "ja-JP"; "ko-KR"; "ru-RU"; "de-DE")
    }

    /// 语言**自称名**（开关与菜单里显示的当前语言名；菜单九项各取本语言的这一串）。
    #[must_use]
    pub const fn self_name(self) -> &'static str {
        crate::l9!(self => "中文"; "English"; "Français"; "Español"; "Português"; "日本語"; "한국어"; "Русский"; "Deutsch")
    }

    /// 别名（解析到同一支语言）：`zh` / `en` / `fr` / `es` / `pt` / `ja` /
    #[must_use]
    pub const fn aliases(self) -> &'static [&'static str] {
        crate::l9!(self; &["zh"]; &["en"]; &["fr"]; &["es"]; &["pt"]; &["ja"]; &["ko"]; &["ru"]; &["de"])
    }

    /// **全部可接受的命令行取值**（规范名 + 别名）。用法文本、错误信息与判据共用。
    #[must_use]
    pub fn accepted_names() -> Vec<&'static str> {
        Self::ALL
            .into_iter()
            .flat_map(|lang| std::iter::once(lang.name()).chain(lang.aliases().iter().copied()))
            .collect()
    }

    /// 从命令行字面值解析（规范名或别名；未知取值返回 `None`）。
    #[must_use]
    pub fn from_name(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|lang| lang.name() == value || lang.aliases().contains(&value))
    }

    /// 传给 `slint::select_bundled_translation` 的参数：八个目标语言各是
    /// 其词表目录名，源语言 zh-CN 是 `""`（回到源语言）；首启从未选过
    /// 词表时不调 select（见 `bundled_source_language_is_noop`）。
    #[must_use]
    pub const fn bundled_selector(self) -> &'static str {
        crate::l9!(self => ""; "en-US"; "fr-FR"; "es-ES"; "pt-BR"; "ja-JP"; "ko-KR"; "ru-RU"; "de-DE")
    }
}

/// `--theme` 可选的主题（运行期调色板选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// 本仓品牌深色（`assets/brand/`，从母版 SVG 提取）—— **2026-10-07 之前的默认外观**。
    Brand,
    /// 水墨 + 颜料（2026-10-06 负责人批准的第二个**自绘**调色板）——
    #[default]
    Yeban,
    /// 墨泊 InkMoor（2026-10-07 负责人下发的**第三支自绘调色板**，第一支成对皮肤）。
    InkMoor,
    /// 孤烟 Plume（2026-10-07 负责人下发的**第四支自绘调色板**，与 [`Self::InkMoor`] 成对）。
    Plume,
    /// Material Design（<https://m3.material.io>）对应的 `Palette` 角色。
    Material,
    /// Fluent Design System 对应的 `Palette` 角色。
    Fluent,
    /// macOS 观感（Cupertino）对应的 `Palette` 角色。
    Cupertino,
    /// 平台原生风格别名：macOS → `cupertino`，Windows → `fluent`，Android → `material`，
    Native,
}

impl Theme {
    /// 全部主题（每支一个；别名不在这里，见 [`Self::aliases`]）。
    pub const ALL: [Self; 8] = [
        Self::Yeban,
        Self::Brand,
        Self::InkMoor,
        Self::Plume,
        Self::Material,
        Self::Fluent,
        Self::Cupertino,
        Self::Native,
    ];

    /// 命令行**规范名**（`--theme <name>`；每支主题恰好一个）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Brand => "brand",
            Self::Yeban => "default",
            Self::InkMoor => "inkmoor",
            Self::Plume => "plume",
            Self::Material => "material",
            Self::Fluent => "fluent",
            Self::Cupertino => "cupertino",
            Self::Native => "native",
        }
    }

    /// 这一支主题的**别名**（解析到同一支调色板；规范名见 [`Self::name`]）。
    #[must_use]
    pub const fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Yeban => &["yeban"],
            _ => &[],
        }
    }

    /// **全部可接受的命令行取值**（规范名 + 别名，顺序 = [`Self::ALL`] 的顺序）。
    #[must_use]
    pub fn accepted_names() -> Vec<&'static str> {
        Self::ALL
            .into_iter()
            .flat_map(|theme| std::iter::once(theme.name()).chain(theme.aliases().iter().copied()))
            .collect()
    }

    /// 从命令行字面值解析（规范名或别名；未知取值返回 `None`，由调用方转成用法错误）。
    #[must_use]
    pub fn from_name(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.name() == value || theme.aliases().contains(&value))
    }

    /// 是否请求"走设计系统"（而不是自绘的十六进制字面量）。
    #[must_use]
    pub const fn uses_design_system(self) -> bool {
        !matches!(
            self,
            Self::Brand | Self::Yeban | Self::InkMoor | Self::Plume
        )
    }

    /// 这一支主题的颜色**从哪来**（`--print-theme` 如实打出来的那个词）。
    #[must_use]
    pub const fn palette_source(self) -> &'static str {
        match self {
            Self::Brand => "brand",
            Self::Yeban => "yeban-measured-literals",
            Self::InkMoor => "inkmoor-owner-literals",
            Self::Plume => "plume-owner-literals",
            _ => "design-system-palette",
        }
    }

    /// 这个主题请求的 Slint 内建风格名（四支自绘调色板不请求任何内建风格 ⇒ `None`）。
    #[must_use]
    pub const fn requested_slint_style(self) -> Option<&'static str> {
        match self {
            Self::Brand | Self::Yeban | Self::InkMoor | Self::Plume => None,
            Self::Material => Some("material"),
            Self::Fluent => Some("fluent"),
            Self::Cupertino => Some("cupertino"),
            Self::Native => Some("native"),
        }
    }

    /// 这一支自绘调色板的**设计出处**（`--print-theme` 的 `theme-source:` 行）。
    #[must_use]
    pub const fn design_source(self) -> Option<&'static str> {
        match self {
            Self::Brand => Some("assets/brand/README.md (本仓品牌色, 从母版 SVG 提取)"),
            Self::Yeban => {
                Some("负责人 2026-10-07 下发的具名调色板 (HTML mock; 见 ui/tokens.slint §6b)")
            }
            Self::InkMoor => Some(
                "负责人设计稿「墨泊 InkMoor · 枫桥夜泊」(HTML mock 的 body.inkmoor 变量块; \
                 见 ui/tokens.slint §6e)",
            ),
            Self::Plume => Some(
                "负责人设计稿「孤烟 Plume · 使至塞上」(HTML mock 的 body.plume 变量块; \
                 见 ui/tokens.slint §6e)",
            ),
            _ => None,
        }
    }
}

/// 界面**质感**（`line/ui-skeuo-theme` 一期，2026-11-16）：与 [`Theme`]（配色）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Texture {
    /// 扁平：现行观感。**默认**（`#[default]`）—— 不给 `--texture` 时
    #[default]
    Flat,
    /// 实体：精密仪器质感（单一左上光源；面板磨砂金属 / 旋钮阳极氧化铝 /
    Physical,
}

impl Texture {
    /// 全部质感（每支一个；顺序 = 默认在前）。
    pub const ALL: [Self; 2] = [Self::Flat, Self::Physical];

    /// 命令行**规范名**（`--texture <name>`；每支恰好一个，无别名）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Physical => "physical",
        }
    }

    /// **全部可接受的命令行取值**（顺序 = [`Self::ALL`]）。与 [`Theme::accepted_names`]
    #[must_use]
    pub fn accepted_names() -> Vec<&'static str> {
        Self::ALL.into_iter().map(Self::name).collect()
    }

    /// 从命令行字面值解析（未知取值返回 `None`，由调用方转成用法错误）。
    #[must_use]
    pub fn from_name(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|texture| texture.name() == value)
    }
}

/// 解析后的命令行选项。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Options {
    /// `--help` / `-h`：短路命令。
    pub help: bool,
    /// `--version` / `-V`：短路命令。
    pub version: bool,
    /// `--headless`（或 `SLINT_BACKEND=headless` 哨兵，由 `main.rs` 折算进来）。
    pub headless: bool,
    /// `--dump-elements`：元素注册表打到 stdout。
    pub dump_elements: bool,
    /// `--print-shortcuts`：快捷键策略表打到 stdout。
    pub print_shortcuts: bool,
    /// `--export-elements <path>`：元素注册表原子写到文件。
    pub export_elements: Option<PathBuf>,
    /// `--import-midi <path>`：把一段标准 MIDI 文件（SMF）里的音符**导入**目标：
    pub import_midi: Option<PathBuf>,
    /// `--import-musicxml <path>`：把一份 MusicXML / `.mxl` 文件里的音符**导入**当前工程的
    pub import_musicxml: Option<PathBuf>,
    /// `--import-audio <path>`：把一份音频文件**导入**当前工程的 `clip_pool`（音频片段），
    pub import_audio: Option<PathBuf>,
    /// `--record-wav <path>`：把一段声音录成 24-bit WAV（音源由 `--record-source`
    /// 决定，缺省 `project` = 工程离线渲染、与 `--export-wav` 同核心逐位一致；
    /// `tone` = 内存正弦 440 Hz；不是声卡采集。`[ARCH-REC-001]` 三段：
    pub record_wav: Option<PathBuf>,
    /// `--record-seconds <n>`：`--record-wav` 的录制秒数。不给时与 `--export-wav`
    pub record_seconds: Option<f32>,
    /// `--record-source <project|tone>`：录什么（默认 **project** = 工程离线渲染的声音；
    pub record_source: Option<String>,
    /// `--sfz <path>`：**装载**一份 SFZ 乐器并报告区域数与一次音符探测读数。
    pub sfz: Option<PathBuf>,
    /// ⭐ 任务单 `#210`：`--track-sampler <path>`：把一份 SFZ **装到一条轨**
    pub track_sampler: Vec<PathBuf>,
    /// ⭐ 任务单 `#287`：`--sampler-track <trackId>`：`--track-sampler` 装到**哪条**轨。
    pub sampler_track: Vec<String>,
    /// `--midi-in <端口>`：⭐ **打开一个物理 MIDI 输入端口并采集**（⭐ 本仓第一条
    pub midi_in: Option<String>,
    /// `--midi-in-seconds <n>`：`--midi-in` 的采集时长（秒；默认 [`crate::midi_in::MIDI_IN_DEFAULT_SECONDS`]）。
    pub midi_in_seconds: Option<f32>,
    /// `--midi-in-write-notes`：⭐ 把这次采到的音符**写进工程**（谱面有反应）。
    pub midi_in_write_notes: bool,
    /// `--midi-in-render <path.wav>`：⭐ 把同一批事件推进 `EngineEvent` 环并**离线渲染**成
    pub midi_in_render: Option<PathBuf>,
    /// `--midi-in-track <序号|名字子串>`：显式选择要写音符 / 要渲染的音轨。
    pub midi_in_track: Option<String>,
    /// `--export-midi <path>`：当前工程导出成标准 MIDI 文件（SMF 1）[ADR-0001 **D47**]。
    pub export_midi: Option<PathBuf>,
    /// `--export-musicxml <path>`：当前工程导出成 MusicXML 文本（`.musicxml`）。
    pub export_musicxml: Option<PathBuf>,
    /// `--export-song-overview <path.json>`：把当前工程的**整曲总览图**算出来落成 JSON。
    pub export_song_overview: Option<PathBuf>,
    /// `--export-song-overview-html`：与 `--export-song-overview` 同一份总览的
    pub export_song_overview_html: Option<PathBuf>,
    /// `--overview-score-only`：`--export-song-overview` 与
    pub overview_score_only: bool,
    /// `--apply-ops <ops.json>`：按 ops JSON 文件对当前工程做一次**批量编辑**。
    pub apply_ops: Option<PathBuf>,
    /// `--export-stems <dir>`：把当前工程的每条非 master 源节点轨各弹成一个 32-bit
    pub export_stems: Option<PathBuf>,
    /// `--stems-track-ids <ULID,ULID,...>`：`--export-stems` 的**修饰** —— 只导这些轨。
    pub export_stems_track_ids: Option<Vec<String>>,
    /// `--dry-run`：`--apply-ops` 的**修饰** —— 模拟，不写盘。
    pub dry_run: bool,
    /// `--edit-samples <input>`：采样库编辑的批处理出口（缺口报告 C-1）。
    pub edit_samples: Option<PathBuf>,
    /// `--sample-edit-out <dir>`：`--edit-samples` 的**输出目录**（报告与编辑后样本
    pub sample_edit_out: Option<PathBuf>,
    /// `--sample-edit-rms <dbfs>`：`--edit-samples` 的**修饰** —— 目标 RMS（dBFS，
    pub sample_edit_rms_dbfs: Option<f32>,
    /// `--sample-edit-layers <list>`：`--edit-samples` 的**修饰** —— 合成哪些伪造
    pub sample_edit_layers: Option<String>,
    /// `--sample-edit-no-tune`：`--edit-samples` 的**修饰** —— 跳过音准校正（只做层
    pub sample_edit_no_tune: bool,
    /// `--sample-edit-report-only`：`--edit-samples` 的**修饰** —— 只测算、只写报告，
    pub sample_edit_report_only: bool,
    /// `--slice-audio <input.wav>`：把一段音频切成采样器 region（SFZ ＋ 每片一段 WAV）。
    pub slice_audio: Option<PathBuf>,
    /// `--slice-out <dir>`：`--slice-audio` 的输出目录（必填，会创建含父目录）。
    pub slice_out: Option<PathBuf>,
    /// `--slice-transform <spec>`：`--slice-audio` 的变形（缺省 `none`）。
    pub slice_transform: Option<crate::audio_slicer::SliceTransform>,
    /// `--slice-base-key <0..127>`：`--slice-audio` 的第 0 片根音（缺省 60）。
    pub slice_base_key: Option<u8>,
    /// `--slice-cuts <csv秒>`：`--slice-audio` 的显式切点（秒）；给定时覆盖 onset 检测。
    pub slice_cuts: Option<Vec<f64>>,
    /// `--slice-min-gap-ms <ms>`：`--slice-audio` 的 onset 检测最小切点间隔（缺省 80）。
    pub slice_min_gap_ms: Option<f32>,
    /// `--slice-threshold-db <db>`：`--slice-audio` 的 onset 检测绝对底线（缺省 −50）。
    pub slice_threshold_db: Option<f32>,
    /// `--export-lyrics <path.lrc>`：把当前工程的歌词时间轴导出成 LRC。
    pub export_lyrics: Option<PathBuf>,
    /// `--export-wav <path>`：把当前工程**离线渲染**成一段 WAV（导出族）。
    pub export_wav: Option<PathBuf>,
    /// `--wav-bit-depth <16|24|32f>`：`--export-wav` 的位深。
    pub wav_bit_depth: Option<BitDepth>,
    /// `--wav-sample-rate <Hz>`：`--export-wav` 的输出采样率。
    pub wav_sample_rate: Option<SampleRate>,
    /// `--wav-seconds <秒>`：`--export-wav` 的**时长**（帧数 = `round(秒 × 采样率)`）。
    pub wav_seconds: Option<f32>,
    /// `--wav-frames <n>`：`--export-wav` 的**精确帧数**（与 MCP `render_master.frames`
    pub wav_frames: Option<u64>,
    /// `--limiter`：`--export-wav` 是否在**主总线推子之后**跑母线限制器
    pub wav_limiter: bool,
    /// `--render-threads <n>`：`--export-wav` 的显式渲染线程数（审评 2026-10-31，P1-1）。
    pub wav_threads: Option<usize>,
    /// `--loudness-target <lufs>`：`--export-wav` 的响度归一化目标（LUFS）。
    pub loudness_target: Option<f32>,
    /// `--true-peak-ceiling <dbtp>`：`--export-wav` 的真峰值上限（dBTP）。
    pub true_peak_ceiling: Option<f32>,
    /// `--mastering-clipper <spec>`：`--export-wav` 的母带削波段参数。
    pub mastering_clipper: Option<ClipperParams>,
    /// `--export-als <path>`：当前工程导出成实验性 Ableton `.als`（Gzip XML）
    pub export_als: Option<PathBuf>,
    /// `--export-logic <dir>`：当前工程导出成实验性 Logic Pro 工程 bundle（`.logicx`，一个**目录**）
    pub export_logic: Option<PathBuf>,
    /// `--open <path>`：当前工程来自这个文件（否则来自 [`Self::sample`]）。
    pub open: Option<PathBuf>,
    /// `--open-plugin-editor <path>`（T-FIX-1943）：打开 VST3 插件 GUI 编辑器（macOS 一期）。
    pub open_plugin_editor: Option<PathBuf>,
    /// `--save-as <path>`：把当前工程原子落盘到这里。
    pub save_as: Option<PathBuf>,
    /// `--project-sample <default|filled|empty>`。
    pub sample: Sample,
    /// `--headless-idle`：无窗口模式下**真的构造 Slint 控件树**并空闲 N 秒。
    pub headless_idle: bool,
    /// `--idle-seconds <N>`：`--headless-idle` 的空闲秒数（整数 `1..=`[`MAX_IDLE_SECONDS`]）。
    pub idle_seconds: Option<u32>,
    /// `--enable-mcp-http`：把**领域 MCP 的环回 HTTP 控制面**挂进本进程（`[ROAD-M4-001]`）。
    pub enable_mcp_http: bool,
    /// `--enable-ui-mcp-http`：把 **UI 控制面**（14 条 `ui/*` 方法）挂成一个真的能 `curl` 的
    pub ui_mcp_http: bool,
    /// `--ui-test-mode`：把 UI 控制面从**生产模式**切成**测试模式**，从而打开
    pub ui_test_mode: bool,
    /// `--theme <default|yeban|brand|inkmoor|plume|material|fluent|cupertino|native>`：
    pub theme: Theme,
    /// `--theme` 是否在命令行里显式给过（与 `theme` 配对；解析时由
    pub theme_given: bool,
    /// 界面语言（`--lang <语言>`，取值见 [`Language::accepted_names`]：
    pub lang: Language,
    /// `--lang` 是否在命令行里显式给过（与 `lang` 配对；解析时由
    pub lang_given: bool,
    /// `--texture <flat|physical>`：界面质感（与 [`Options::theme`] 正交，见 [`Texture`]）。
    pub texture: Texture,
    /// `--print-theme`：把请求的主题与"本二进制实际编译进来的 Slint 风格"打到 stdout。
    pub print_theme: bool,
    /// `--debug`：调试输出开关（T-FIX-70）。**修饰开关**（与 `--lang` /
    pub debug: bool,
    /// `--log-file <path>`：把调试行**另写一份**到该文件（便于用户把
    pub log_file: Option<PathBuf>,
}

/// 一个动作开关在**进程形态**上的归属。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchPath {
    /// 给出这个开关 ⇒ 进程走**无窗口（批处理）路径**。
    Batch,
    /// 给出这个开关**自己**不选路径（进程仍走 GUI ⇒ 它的动作不会发生），
    WindowlessOnly,
}

/// [`ACTION_SWITCHES`] 表里的一项。
#[derive(Debug, Clone, Copy)]
pub struct ActionSwitch {
    /// 开关字面值（含前导 `--`），必须与 `--help` 里印的**逐字**相同
    pub name: &'static str,
    /// 这个开关在 [`Options`] 里"给了"吗。
    pub present: fn(&Options) -> bool,
    /// 判据用它把开关**设到**一份 `Options` 上：这样才能绕过 `parse()` 里的
    pub grant: fn(&mut Options),
    /// 给出这个开关时进程的路径归属。
    pub path: SwitchPath,
}

impl ActionSwitch {
    /// 给出本开关 ⇒ 是否走**无窗口（批处理）路径**。
    #[must_use]
    pub const fn selects_batch(&self) -> bool {
        matches!(self.path, SwitchPath::Batch)
    }
}

/// **动作开关**的唯一直表（名字 / 在场谓词 / 设置器 / 路径归属）。
pub const ACTION_SWITCHES: &[ActionSwitch] = &[
    ActionSwitch {
        name: "--help",
        present: |options| options.help,
        grant: |options| options.help = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--version",
        present: |options| options.version,
        grant: |options| options.version = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--headless",
        present: |options| options.headless,
        grant: |options| options.headless = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--dump-elements",
        present: |options| options.dump_elements,
        grant: |options| options.dump_elements = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--print-shortcuts",
        present: |options| options.print_shortcuts,
        grant: |options| options.print_shortcuts = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: PRINT_THEME_SWITCH,
        present: |options| options.print_theme,
        grant: |options| options.print_theme = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--export-elements",
        present: |options| options.export_elements.is_some(),
        grant: |options| options.export_elements = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--export-midi",
        present: |options| options.export_midi.is_some(),
        grant: |options| options.export_midi = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--export-musicxml",
        present: |options| options.export_musicxml.is_some(),
        grant: |options| options.export_musicxml = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: SONG_OVERVIEW_SWITCH,
        present: |options| options.export_song_overview.is_some(),
        grant: |options| options.export_song_overview = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: SONG_OVERVIEW_HTML_SWITCH,
        present: |options| options.export_song_overview_html.is_some(),
        grant: |options| options.export_song_overview_html = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: APPLY_OPS_SWITCH,
        present: |options| options.apply_ops.is_some(),
        grant: |options| options.apply_ops = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: EXPORT_STEMS_SWITCH,
        present: |options| options.export_stems.is_some(),
        grant: |options| options.export_stems = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: SAMPLE_EDIT_SWITCH,
        present: |options| options.edit_samples.is_some(),
        grant: |options| options.edit_samples = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: SLICE_AUDIO_SWITCH,
        present: |options| options.slice_audio.is_some(),
        grant: |options| options.slice_audio = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: LYRICS_SWITCH,
        present: |options| options.export_lyrics.is_some(),
        grant: |options| options.export_lyrics = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--export-wav",
        present: |options| options.export_wav.is_some(),
        grant: |options| options.export_wav = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: ALS_EXPORT_SWITCH,
        present: |options| options.export_als.is_some(),
        grant: |options| options.export_als = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: LOGIC_EXPORT_SWITCH,
        present: |options| options.export_logic.is_some(),
        grant: |options| options.export_logic = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--save-as",
        present: |options| options.save_as.is_some(),
        grant: |options| options.save_as = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--record-wav",
        present: |options| options.record_wav.is_some(),
        grant: |options| options.record_wav = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--sfz",
        present: |options| options.sfz.is_some(),
        grant: |options| options.sfz = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--track-sampler",
        present: |options| !options.track_sampler.is_empty(),
        grant: |options| options.track_sampler = vec![PathBuf::from("probe")],
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--midi-in",
        present: |options| options.midi_in.is_some(),
        grant: |options| options.midi_in = Some("probe".to_owned()),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--midi-in-render",
        present: |options| options.midi_in_render.is_some(),
        grant: |options| options.midi_in_render = Some(PathBuf::from("probe")),
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--midi-in-write-notes",
        present: |options| options.midi_in_write_notes,
        grant: |options| options.midi_in_write_notes = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--headless-idle",
        present: |options| options.headless_idle,
        grant: |options| options.headless_idle = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: UI_MCP_HTTP_SWITCH,
        present: |options| options.ui_mcp_http,
        grant: |options| options.ui_mcp_http = true,
        path: SwitchPath::Batch,
    },
    ActionSwitch {
        name: "--import-midi",
        present: |options| options.import_midi.is_some(),
        grant: |options| options.import_midi = Some(PathBuf::from("probe")),
        path: SwitchPath::WindowlessOnly,
    },
    ActionSwitch {
        name: "--import-musicxml",
        present: |options| options.import_musicxml.is_some(),
        grant: |options| options.import_musicxml = Some(PathBuf::from("probe")),
        path: SwitchPath::WindowlessOnly,
    },
    ActionSwitch {
        name: "--import-audio",
        present: |options| options.import_audio.is_some(),
        grant: |options| options.import_audio = Some(PathBuf::from("probe")),
        path: SwitchPath::WindowlessOnly,
    },
];

impl Options {
    /// 动作开关的唯一直表（见 [`ACTION_SWITCHES`] / [`ActionSwitch`]）。
    #[must_use]
    pub const fn action_switches() -> &'static [ActionSwitch] {
        ACTION_SWITCHES
    }

    /// 是否是**无窗口**路径（不创建 OS 窗口、不进事件循环）。
    #[must_use]
    pub fn batch(&self) -> bool {
        Self::action_switches()
            .iter()
            .any(|switch| switch.selects_batch() && (switch.present)(self))
    }

    /// 是否要真的开窗口。
    #[must_use]
    pub fn wants_gui(&self) -> bool {
        !self.batch()
    }

    /// 启动路由（line/startup-chooser）：开窗口且**没有**给
    #[must_use]
    pub fn startup_route(&self) -> StartupRoute {
        if self.wants_gui() && self.open.is_none() {
            StartupRoute::Chooser
        } else {
            StartupRoute::Direct
        }
    }

    /// 是否需要把工程**投影成界面状态**。
    #[must_use]
    pub fn needs_projection(&self) -> bool {
        self.headless
            || self.headless_idle
            || self.dump_elements
            || self.print_shortcuts
            || self.export_elements.is_some()
    }

    /// ⭐ 任务单 `#331`：把两个可重复开关**配成**一份安装清单（**唯一**配对实现）。
    pub fn sampler_installs(&self) -> Result<Vec<SamplerInstall>, String> {
        let samplers = self.track_sampler.len();
        let tracks = self.sampler_track.len();
        if samplers == 0 {
            if tracks > 0 {
                return Err(SAMPLER_TRACK_PAIRING_ERROR.to_owned());
            }
            return Ok(Vec::new());
        }
        if tracks == 0 {
            if samplers > 1 {
                return Err(sampler_pairing_count_error(samplers, 0));
            }
            return Ok(vec![SamplerInstall {
                path: self.track_sampler[0].clone(),
                track: None,
            }]);
        }
        if tracks != samplers {
            return Err(sampler_pairing_count_error(samplers, tracks));
        }
        let mut installs: Vec<SamplerInstall> = Vec::with_capacity(samplers);
        for (index, path) in self.track_sampler.iter().enumerate() {
            let wanted = self.sampler_track[index].clone();
            if let Some(previous) = installs.iter().position(|done| {
                done.track
                    .as_deref()
                    .is_some_and(|track| track.eq_ignore_ascii_case(&wanted))
            }) {
                return Err(format!(
                    "`--sampler-track` 把同一个目标轨指定了两次 (第 {} 个与第 {} 个都是 `{wanted}`): \
                     一份轨上只能装一份乐器 —— 后者会覆盖前者, 前一份 `--track-sampler` ({}) 将静默不生效",
                    previous + 1,
                    index + 1,
                    self.track_sampler[previous].display(),
                ));
            }
            installs.push(SamplerInstall {
                path: path.clone(),
                track: Some(wanted),
            });
        }
        Ok(installs)
    }
}

/// 参数解析失败（一律对应退出码 [`EXIT_USAGE`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// 不认识这个参数（**绝不静默忽略**）。
    UnknownArgument(String),
    /// 这个开关需要一个取值，但没给（或下一个 token 本身是另一个开关）。
    MissingValue(&'static str),
    /// 这个开关不接受取值（`--headless=1`）。
    UnexpectedValue(&'static str),
    /// 只能给一次的开关给了两次。
    DuplicateOption(&'static str),
    /// T-FIX-2019450（审计 198 D4）：裸 `.yeban` 路径与 `--open` 同给 ——
    /// 两者是同一个打开入口，互斥拒绝（旧文案「`--open` 不接受取值」不说明互斥）。
    ConflictingOpen,
    /// T-FIX-2002193：`--export-midi` 与 `--save-as` 指向同一文件。
    MidiExportSavePathConflict(PathBuf),
    /// `--project-sample` 的取值不在允许集合里。
    UnknownSample(String),
    /// `--theme` 的取值不在允许集合里。
    UnknownTheme(String),
    /// `--lang` 的取值不在允许集合里。
    UnknownLanguage(String),
    /// `--texture` 的取值不在允许集合里。与 [`Self::UnknownTheme`] 同款：
    UnknownTexture(String),
    /// `--midi-in-seconds` 的取值不是十进制数。
    MidiInSecondsInvalid(String),
    /// `--headless-idle` 没配 `--idle-seconds`。
    IdleSecondsMissing,
    /// `--idle-seconds` 给了，但没有 `--headless-idle`（它只对这一档有意义）。
    IdleSecondsWithoutHeadlessIdle,
    /// `--idle-seconds` 的取值不是 `1..=`[`MAX_IDLE_SECONDS`] 的整数。
    IdleSecondsInvalid(String),
    /// `--headless-idle` 与一个会写盘 / 导出的开关同时给。
    IdleConflict(&'static str),
    /// 给了 `--enable-mcp-http`，但这次构建**没有**编译 `in-process-mcp`
    McpHttpNotCompiled,
    /// `--enable-mcp-http` 与一个**无窗口**开关同时给。
    McpHttpNeedsGui(&'static str),
    /// 给了 `--enable-ui-mcp-http`，但这次构建**没有**编译 [`UI_MCP_HTTP_FEATURE`]。
    UiMcpHttpNotCompiled,
    /// `--enable-ui-mcp-http` 与一个它承载不了的开关同时给。
    UiMcpHttpConflict(&'static str),
    /// [PATCH ui-test-mode] 给了 `--ui-test-mode` 却没有给 `--enable-ui-mcp-http`。
    UiTestModeNeedsUiMcp,
    /// 给了 `--export-als`，但这次构建**没有**编译 [`ALS_EXPORT_FEATURE`]
    AlsNotCompiled,
    /// 给了 `--export-logic`，但这次构建**没有**编译 [`LOGIC_EXPORT_FEATURE`]
    LogicNotCompiled,
    /// 给了 `--export-song-overview`，但这次构建**没有**编译 `in-process-mcp`。
    SongOverviewNotCompiled,
    /// 给了 `--overview-score-only`，但没给 `--export-song-overview`。
    OverviewScoreOnlyWithoutExport,
    /// 给了 `--apply-ops`，但这次构建**没有**编译 `in-process-mcp`。
    ApplyOpsNotCompiled,
    /// 给了 `--export-stems`，但这次构建**没有**编译 `in-process-mcp`。
    ExportStemsNotCompiled,
    /// `--stems-track-ids` 的取值非法（空清单或含空条目）。
    StemsTrackIdsInvalid(String),
    /// 给了 `--stems-track-ids`，但没给 `--export-stems`。
    StemsTrackIdsWithoutExport,
    /// 给了 `--dry-run`，但没给 `--apply-ops`。
    DryRunWithoutApplyOps,
    /// 给了 `--apply-ops`（真执行），但没给 `--save-as`。
    ApplyOpsNeedsSaveAs,
    /// `--dry-run` 与 `--save-as` 同给。
    DryRunWithSaveAs,
    /// `--export-midi` 与 `--save-as` 指向同一个输出（ISS-MX3391V3-E96320）。
    ExportMidiSaveAsSamePath,
    /// `--export-musicxml` 与 `--save-as` 指向同一个输出（与
    ExportMusicxmlSaveAsSamePath,
    /// `--export-musicxml` 与 `--export-midi` 指向同一个输出（T-FIX-2016584）。
    ExportMusicxmlMidiSamePath,
    /// WAV and another output in this batch share the same destination.
    ExportWavOutputSamePath {
        /// The output flag that conflicts with `--export-wav`.
        other: &'static str,
    },
    /// 给了 `--inspect-logic`，但这次构建**没有**编译 [`LOGIC_INSPECT_FEATURE`]（`#143`）。
    InspectLogicNotCompiled,
    /// `--inspect-logic` 与别的参数组合了（`#143`）。
    InspectLogicConflict(String),
    /// 给了 `--import-logic`，但这次构建**没有**编译 [`IMPORT_LOGIC_FEATURE`]（`#149`）。
    ImportLogicNotCompiled,
    /// `--import-logic` 与别的参数组合了（`#149`）。
    ImportLogicConflict(String),
    /// `--import-logic` 没配 `--save-as <out.yeban>`（`#149`）。
    ImportLogicOutputMissing,
    /// `--migrate-groove` 没配 `--save-as <new.yeban>`（`#146`）。
    MigrateGrooveOutputMissing,
    /// `--migrate-groove` 与别的参数组合了（`#146`）。
    MigrateGrooveConflict(String),
    /// `--migrate-groove` 的输入与 `--save-as` 输出是同一个路径（`#146`）。
    MigrateGrooveSamePath,
    /// ⭐ 任务单 `#211`：`--probe-instruments` 与别的参数组合了。
    ProbeInstrumentsConflict(String),
    /// `--wav-bit-depth` 的取值不是 `16` / `24` / `32f`。
    WavBitDepthInvalid(String),
    /// `--wav-sample-rate` 的取值不在规范枚举 `{44100,48000,88200,96000,192000}` 里
    WavSampleRateInvalid(String),
    /// `--edit-samples` 没配 `--sample-edit-out <dir>`。
    SampleEditOutMissing,
    /// `--edit-samples` 的修饰开关（`--sample-edit-out` / `--sample-edit-rms` /
    SampleEditModifierWithoutEdit(String),
    /// `--sample-edit-rms` 的取值不是 −60..=0 内的有限 dBFS 数。
    SampleEditRmsInvalid(String),
    /// `--sample-edit-layers` 的取值不是 `none` / `mf` / `f` / `mf,f`。
    SampleEditLayersInvalid(String),
    /// `--wav-seconds` 的取值不是**正的有限**十进制秒数。
    WavSecondsInvalid(String),
    /// `--wav-frames` 的取值不是**正的**十进制整数帧数。
    WavFramesInvalid(String),
    /// `--render-threads` 的取值不是**正的**十进制整数线程数（审评 2026-10-31，P1-1）。
    RenderThreadsInvalid(String),
    /// `--loudness-target` 的取值不是 `[-70, 0]` 内的有限 LUFS 数。
    LoudnessTargetInvalid(String),
    /// `--true-peak-ceiling` 的取值不是 ≤ 0 的有限 dBTP 数。
    TruePeakCeilingInvalid(String),
    /// `--mastering-clipper` 的取值非法（未知子键 / 非数值 / 范围外 / 重复子键）。
    MasteringClipperInvalid(String),
    /// `--wav-frames` 与 `--wav-seconds` 同时给了。
    WavFramesConflict,
    /// `--slice-*` 修饰开关的取值非法（变形规格串 / 根音 / 切点 / 间隔 / 底线）。
    SliceValueInvalid(&'static str, String),
    /// `--slice-out` 或任一 `--slice-*` 修饰开关单独给了（没有 `--slice-audio`）。
    SliceOptionWithoutAudio(&'static str),
    /// `--slice-audio` 给了但没给 `--slice-out`（输出目录必填）。
    SliceOutMissing,
    /// ⭐ 任务单 `#287`：`--sampler-track` 单独给（没配 `--track-sampler`）。
    SamplerTrackWithoutTrackSampler,
    /// ⭐ 任务单 `#331`：`--track-sampler` 与 `--sampler-track` 的**条数对不上**，
    SamplerInstallMismatch(String),
    /// ⭐ T-FIX-2019269 F3：Windows 上 `--save-as` 的落点过不了与 GUI 同一套校验。
    InvalidSaveTarget {
        /// 出问题的开关（`--save-as`）。
        option: &'static str,
        /// 用户给的路径原文。
        path: String,
        /// 稳定 ASCII 类别（`reserved-device-name` 等）。
        category: &'static str,
        /// 面向用户的解释（已本地化）。
        reason: String,
    },
}

impl ParseError {
    /// 用法错误一律 [`EXIT_USAGE`]（把"哪一档退出码"写进类型，而不是散在 `main.rs` 里）。
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        EXIT_USAGE
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownArgument(argument) => write!(formatter, "无法识别的参数 `{argument}`"),
            Self::MidiInSecondsInvalid(value) => write!(
                formatter,
                "`--midi-in-seconds` 的取值 `{value}` 不是十进制秒数"
            ),
            Self::MissingValue(option) => write!(formatter, "`{option}` 需要一个取值"),
            Self::UnexpectedValue(option) => write!(formatter, "`{option}` 不接受取值"),
            Self::DuplicateOption(option) => {
                write!(formatter, "`{option}` 只能给一次 (给两次 = 目标不明确)")
            }
            Self::ConflictingOpen => write!(
                formatter,
                "裸 .yeban 路径与 --open 不能同时使用 (两者是同一个打开入口, 只给一个)"
            ),
            Self::InvalidSaveTarget {
                option,
                path,
                category,
                reason,
            } => write!(
                formatter,
                "`{option}` 的目标 `{path}` 在 Windows 上不能落盘（类别: {category}）：{reason}"
            ),
            Self::MidiExportSavePathConflict(path) => write!(
                formatter,
                "`--export-midi` 与 `--save-as` 指向同一文件 `{}` ⇒ 拒绝（MIDI 字节会被工程保存静默互覆）",
                path.display()
            ),
            Self::UnknownSample(sample) => write!(
                formatter,
                "未知的工程样本 `{sample}` (可用: default|demo|filled|empty)"
            ),
            Self::UnknownLanguage(lang) => write!(
                formatter,
                "未知的界面语言 `{lang}` (可用: {}; 默认 `zh-CN` = 简体中文, \
                 也是词表源语言; `en-US` = 英文 bundled 词表; 运行期切换在主菜单 \
                 「设置 → 语言」, 不必重启)",
                Language::accepted_names().join("|")
            ),
            Self::UnknownTheme(theme) => write!(
                formatter,
                "未知的主题 `{theme}` (可用: {}; 默认 `default` = yeban 调色板 \
                 (`yeban` 是它的别名, 同一个取值); `brand` = 本仓品牌深色, \
                 也就是 2026-10-07 之前的默认外观; `inkmoor` / `plume` 也各自带一串\
                 负责人下发的十六进制字面量, 不读 Palette; 只有剩下那四个内建名字走 Slint \
                 设计系统的 Palette 角色, 而 Slint 1.18.1 的风格只能**编译期**选 —— \
                 见 `{PRINT_THEME_SWITCH}` 与 `{SLINT_STYLE_ENV}`)",
                Theme::accepted_names().join("|")
            ),
            Self::UnknownTexture(texture) => write!(
                formatter,
                "未知的质感 `{texture}` (可用: {}; 默认 `flat` = 现行扁平观感; \
                 `physical` = 实体质感, 只对深色配色 `brand` / `default`(yeban) 生效, \
                 其余配色自动回落 `flat`)",
                Texture::accepted_names().join("|")
            ),
            Self::IdleSecondsMissing => write!(
                formatter,
                "`--headless-idle` 必须配 `--idle-seconds <N>` (不设默认: 否则 \
                 \"参数没生效\" 与 \"空闲 0 秒\" 无法区分)"
            ),
            Self::IdleSecondsWithoutHeadlessIdle => write!(
                formatter,
                "`--idle-seconds` 只对 `--headless-idle` 有意义 (本仓库不静默忽略参数)"
            ),
            Self::IdleSecondsInvalid(value) => write!(
                formatter,
                "`--idle-seconds` 的取值 `{value}` 非法 (需要 1..={MAX_IDLE_SECONDS} 的整数; \
                 上限是护栏: tests/cli_contract.rs 的子进程超时是 120 秒)"
            ),
            Self::IdleConflict(other) => write!(
                formatter,
                "`--headless-idle` 不能与 `{other}` 组合 —— 本模式的输出契约只有 \
                 \"建树 + 空闲 + 读数\", 接受它会把 {other} 静默丢掉"
            ),
            Self::McpHttpNotCompiled => write!(
                formatter,
                "`{MCP_HTTP_SWITCH}` 需要本次构建带 `--features in-process-mcp` \
                 (它就是 [MUST-GATE-009] 的第一道开关: 默认构建里没有网络控制面这段代码)"
            ),
            Self::McpHttpNeedsGui(other) => write!(
                formatter,
                "`{MCP_HTTP_SWITCH}` 不能与无窗口开关 `{other}` 组合 —— 控制面要挂在正在跑的 \
                 GUI 进程里 (形态 A), 批处理路径挂上去只会刚绑好就拆掉"
            ),
            Self::UiMcpHttpNotCompiled => write!(
                formatter,
                "`{UI_MCP_HTTP_SWITCH}` 需要本次构建带 `--features {UI_MCP_HTTP_FEATURE}` \
                 (它就是 [MUST-GATE-009] / AGENTS.md §2 红线 6 的第一道开关: \
                 默认构建里既没有 UI 控制面这段监听代码, 也没有 yeban-ui-mcp 这个依赖边)"
            ),
            Self::UiMcpHttpConflict(other) => write!(
                formatter,
                "`{UI_MCP_HTTP_SWITCH}` 不能与 `{other}` 组合 —— 本开关的进程形态是\
                 \"软件光栅化平台上的一棵活控件树\" (它承载 ui/* 的 Tier-1 执行面), \
                 接受这个组合只会让 `{other}` 被静默丢掉, 或者让人以为另一个控制面也起来了"
            ),
            Self::UiTestModeNeedsUiMcp => write!(
                formatter,
                "`--ui-test-mode` 只能修饰 `{UI_MCP_HTTP_SWITCH}` —— 注入是 UI 控制面的一条\
                 能力, 没有控制面时它无处落地 (本仓口径: 静默忽略是最坏的一种成功)"
            ),
            Self::AlsNotCompiled => write!(
                formatter,
                "`{ALS_EXPORT_SWITCH}` 需要本次构建带 `--features {ALS_EXPORT_FEATURE}` \
                 (实验性 .als 导出默认关: AGENTS.md §2 红线 6 与 [MUST-GATE-009] 同一条纪律; \
                 默认构建里它是那条导出的唯一 CLI 出口；带特性构建另有 GUI 菜单入口)"
            ),
            Self::LogicNotCompiled => write!(
                formatter,
                "`{LOGIC_EXPORT_SWITCH}` 需要本次构建带 `--features {LOGIC_EXPORT_FEATURE}` \
                 (实验性 .logicx 导出默认关: AGENTS.md §2 红线 6 与 [MUST-GATE-009] 同一条纪律; \
                 默认构建里它是那条导出的唯一 CLI 出口；带特性构建另有 GUI 菜单入口)"
            ),
            Self::SongOverviewNotCompiled => write!(
                formatter,
                "{SONG_OVERVIEW_SWITCH} 需要本次构建带 `--features {SONG_OVERVIEW_FEATURE}` \
                 (它的产物就是 `get_song_overview` 的 `data` —— §8.2 的 structs 与取整函数都住在 \
                 yeban-mcp, 默认构建里那条依赖边不在 ⇒ 产不出与工具逐字节相同的 JSON)"
            ),
            Self::OverviewScoreOnlyWithoutExport => write!(
                formatter,
                "`--overview-score-only` 只修饰 `{SONG_OVERVIEW_SWITCH}` —— 它只改那一份产物的\
                 口径 (跳过整曲渲染), 没有 {SONG_OVERVIEW_SWITCH} 时它无处落地"
            ),
            Self::ApplyOpsNotCompiled => write!(
                formatter,
                "{APPLY_OPS_SWITCH} 需要本次构建带 `--features {APPLY_OPS_FEATURE}` \
                 (执行管线 `parse_ops` / `compile` / `UndoPort` 提交都住在 yeban-mcp, \
                 默认构建里那条依赖边不在 ⇒ 产不出与 MCP 同一条语义的执行)"
            ),
            Self::ExportStemsNotCompiled => write!(
                formatter,
                "{EXPORT_STEMS_SWITCH} 需要本次构建带 `--features {EXPORT_STEMS_FEATURE}` \
                 (渲染与落盘 `stems::export` / `stems::write` 都住在 yeban-mcp, \
                 默认构建里那条依赖边不在 ⇒ 产不出与 `yeban_export_stems` 同一份的分轨)"
            ),
            Self::StemsTrackIdsInvalid(value) => write!(
                formatter,
                "`{STEMS_TRACK_IDS_SWITCH}` 的取值 `{value}` 非法 (需要逗号分隔的非空 ULID 清单; 空清单/空条目不接受, 导出全部轨请省略它)"
            ),
            Self::StemsTrackIdsWithoutExport => write!(
                formatter,
                "`{STEMS_TRACK_IDS_SWITCH}` 只修饰 `{EXPORT_STEMS_SWITCH}` —— 它只改那一次分轨导出的选轨, 单独给 = 没有任何东西可修饰"
            ),
            Self::DryRunWithoutApplyOps => write!(
                formatter,
                "`{DRY_RUN_SWITCH}` 只修饰 `{APPLY_OPS_SWITCH}` —— 它只改那一次编辑的口径 \
                 (模拟、不写盘), 没有 {APPLY_OPS_SWITCH} 时它无处落地"
            ),
            Self::ApplyOpsNeedsSaveAs => write!(
                formatter,
                "`{APPLY_OPS_SWITCH}` 把编辑做在内存里, 必须配 `--save-as <out.yeban>` \
                 (⛔ 不猜落点, 不原地改 `--open` 的文件); 干跑 (`{DRY_RUN_SWITCH}`) 不走这条"
            ),
            Self::DryRunWithSaveAs => write!(
                formatter,
                "`{DRY_RUN_SWITCH}` 不写盘, 与 `--save-as` 同给时保存的会是**没改过**的工程 —— \
                 静默的假交付, 必须二选一"
            ),
            Self::ExportWavOutputSamePath { other } => write!(
                formatter,
                "`--export-wav` 与 `{other}` 指向同一路径。请为两个输出指定不同的文件名或路径。"
            ),
            Self::ExportMidiSaveAsSamePath => write!(
                formatter,
                "`--export-midi` 与 `--save-as` 指向同一路径 ⇒ 拒绝: 批处理先写 MIDI、\
                 后写工程, 后者会覆盖前者; 两个输出路径必须不同"
            ),
            Self::ExportMusicxmlSaveAsSamePath => write!(
                formatter,
                "`--export-musicxml` 与 `--save-as` 指向同一路径 ⇒ 拒绝: 批处理先写 MusicXML、\
                 后写工程, 后者会覆盖前者; 两个输出路径必须不同"
            ),
            Self::ExportMusicxmlMidiSamePath => write!(
                formatter,
                "`--export-musicxml` 与 `--export-midi` 指向同一路径 ⇒ 拒绝: 批处理先写 MIDI、\
                 后写 MusicXML, 后者会覆盖前者; 两个输出路径必须不同"
            ),
            Self::InspectLogicNotCompiled => write!(
                formatter,
                "`{LOGIC_INSPECT_SWITCH}` 需要本次构建带 `--features {LOGIC_INSPECT_FEATURE}` \
                 (只读探针默认关: AGENTS.md §2 红线 6 同一条纪律; ⚠ 它**不是导入器** —— \
                 不写工程、不写 demo、不产出可导入文档, 只打印 demo 的实测读数)"
            ),
            Self::InspectLogicConflict(other) => write!(
                formatter,
                "`{LOGIC_INSPECT_SWITCH}` 是独立的只读探针, 不能与 `{other}` 组合 —— \
                 接受它只会把 `{other}` 静默丢掉"
            ),
            Self::ImportLogicNotCompiled => write!(
                formatter,
                "`{IMPORT_LOGIC_SWITCH}` 需要本次构建带 `--features {IMPORT_LOGIC_FEATURE}` \
                 (实验性 .logicx 导入默认关: AGENTS.md §2 红线 6 同一条纪律; 它读 demo 字节 \
                 建 `.yeban` 工程, 输出只写 `--save-as`)"
            ),
            Self::ImportLogicConflict(other) => write!(
                formatter,
                "`{IMPORT_LOGIC_SWITCH}` 是独立的导入命令, 不能与 `{other}` 组合 —— \
                 接受它只会把 `{other}` 静默丢掉"
            ),
            Self::ImportLogicOutputMissing => write!(
                formatter,
                "`{IMPORT_LOGIC_SWITCH}` 必须配 `--save-as <out.yeban>` 指定工程落点 \
                 (⛔ 不默认写到 demo 旁边: demo 只读, 落点必须由调用方给)"
            ),
            Self::MigrateGrooveOutputMissing => write!(
                formatter,
                "`{MIGRATE_GROOVE_SWITCH}` 必须配 `--save-as <new.yeban>` 指定新容器落点 \
                 (⛔ 不默认写回旧文件旁: 旧文件只读, 落点必须由调用方给)"
            ),
            Self::MigrateGrooveConflict(other) => write!(
                formatter,
                "`{MIGRATE_GROOVE_SWITCH}` 是独立的批处理命令, 不能与 `{other}` 组合 —— \
                 接受它只会把 `{other}` 静默丢掉"
            ),
            Self::MigrateGrooveSamePath => write!(
                formatter,
                "`{MIGRATE_GROOVE_SWITCH}` 的输入与 `--save-as` 输出是同一个路径 ⇒ 拒绝 \
                 (旧文件只读, 绝不原地改写)"
            ),
            Self::ProbeInstrumentsConflict(other) => write!(
                formatter,
                "`{PROBE_INSTRUMENTS_SWITCH}` 是独立的只读读数, 不能与 `{other}` 组合 —— \
                 接受它只会把 `{other}` 静默丢掉"
            ),
            Self::WavBitDepthInvalid(value) => write!(
                formatter,
                "`--wav-bit-depth` 的取值 `{value}` 非法 (可用: {WAV_BIT_DEPTH_CHOICES}; \
                 32 位在本仓只有**浮点**一种容器, 所以写 `32f`, `32` 是歧义的)"
            ),
            Self::WavSampleRateInvalid(value) => write!(
                formatter,
                "`--wav-sample-rate` 的取值 `{value}` 非法 (可用: {} ; 这是 [MODEL-AST-002] \
                 的采样率枚举 —— 工程侧写不回枚举外的值)",
                SampleRate::ALL
                    .iter()
                    .map(|rate| rate.hz().to_string())
                    .collect::<Vec<_>>()
                    .join("|")
            ),
            Self::SampleEditOutMissing => write!(
                formatter,
                "`{SAMPLE_EDIT_SWITCH}` 必须配 `--sample-edit-out <dir>` 指定编辑后样本的落点 \
                 (⛔ 不默认写到输入旁边: 输入目录只读, 落点必须由调用方给)"
            ),
            Self::SampleEditModifierWithoutEdit(switch) => write!(
                formatter,
                "`{switch}` 只是 `{SAMPLE_EDIT_SWITCH}` 的修饰, 不能单独给 —— \
                 接受它只会把 `{switch}` 静默丢掉"
            ),
            Self::SampleEditRmsInvalid(value) => write!(
                formatter,
                "`--sample-edit-rms` 的取值 `{value}` 非法 (需要 -60..=0 内的有限 dBFS 数)"
            ),
            Self::SampleEditLayersInvalid(value) => write!(
                formatter,
                "`--sample-edit-layers` 的取值 `{value}` 非法 (可用: none|mf|f|mf,f)"
            ),
            Self::WavSecondsInvalid(value) => write!(
                formatter,
                "`--wav-seconds` 的取值 `{value}` 非法 (需要正的有限秒数)"
            ),
            Self::WavFramesInvalid(value) => write!(
                formatter,
                "`--wav-frames` 的取值 `{value}` 非法 (需要正的十进制整数帧数; 0 帧是空产物)"
            ),
            Self::RenderThreadsInvalid(value) => write!(
                formatter,
                "`--render-threads` 的取值 `{value}` 非法 (需要正的十进制整数线程数; 0 线程没有语义)"
            ),
            Self::LoudnessTargetInvalid(value) => write!(
                formatter,
                "`--loudness-target` 的取值 `{value}` 非法 (需要 -70 到 0 之间的有限 LUFS 数)"
            ),
            Self::TruePeakCeilingInvalid(value) => write!(
                formatter,
                "`--true-peak-ceiling` 的取值 `{value}` 非法 (需要小于等于 0 的有限 dBTP 数)"
            ),
            Self::MasteringClipperInvalid(value) => write!(
                formatter,
                "`--mastering-clipper` 的取值 `{value}` 非法 (需要逗号分隔的 子键=数值: \
                 driveDb 0..=24 / ceilingDb -6..=0 / kneeDb 0..=6 / mix 0..=1 / \
                 oversample 1|2|4|8, 与 MCP masteringClipper 同口径)"
            ),
            Self::WavFramesConflict => write!(
                formatter,
                "`--wav-frames` 与 `--wav-seconds` 互斥 —— 一个给精确帧数、一个给秒数换算, \
                 同时给必然有一个被静默丢掉"
            ),
            Self::SliceValueInvalid(switch, reason) => {
                write!(formatter, "`{switch}` 的取值非法: {reason}")
            }
            Self::SliceOptionWithoutAudio(switch) => write!(
                formatter,
                "`{switch}` 只修饰 `--slice-audio` —— 它只改那一份产物的口径, 单独给 = 没有任何东西可修饰"
            ),
            Self::SliceOutMissing => write!(
                formatter,
                "`--slice-audio` 须配 `--slice-out <dir>`（输出目录必填）"
            ),
            Self::SamplerTrackWithoutTrackSampler => {
                formatter.write_str(SAMPLER_TRACK_PAIRING_ERROR)
            }
            Self::SamplerInstallMismatch(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for ParseError {}

/// 非 Unicode 路径参数的进程内占位符前后缀（只在 `normalize_os_args` 与
/// [`restore_raw_path`] 之间往返，绝不进用户可见文案）。
const RAW_PATH_TAG: char = '\u{1}';

/// 把 `std::env::args_os` 收来的原始参数折成可解析的文本参数（T-FIX-2019358 O3）。
///
/// `std::env::args()` 遇到非 Unicode 参数会 **panic**（Windows 上未配对的 UTF-16 代理项、
/// Unix 上的非法字节都算），双击打开这类工程文件时进程会直接崩。这里分三路处置：
/// 有效 UTF-8 原样保留；非 Unicode 且确实是磁盘上的 `.yeban` 工程（裸路径或 `--open` 的值）
/// 换成占位符并由 [`restore_raw_path`] 换回原 `OsString`，路径字节不损失；其余非 Unicode
/// 参数按 lossy 文本交给解析器，由既有「未知参数／取值非法」分支响亮报错。
#[must_use]
pub fn normalize_os_args(raw: &[std::ffi::OsString]) -> (Vec<String>, Vec<(String, PathBuf)>) {
    let mut args = Vec::with_capacity(raw.len());
    let mut raw_paths: Vec<(String, PathBuf)> = Vec::new();
    for (index, arg) in raw.iter().enumerate() {
        if let Some(text) = arg.to_str() {
            args.push(text.to_owned());
            continue;
        }
        let path = Path::new(arg);
        if looks_like_project_path_os(path) {
            let marker = format!("{RAW_PATH_TAG}{index}{RAW_PATH_TAG}.yeban");
            args.push(marker.clone());
            raw_paths.push((marker, path.to_path_buf()));
        } else {
            args.push(arg.to_string_lossy().into_owned());
        }
    }
    (args, raw_paths)
}

/// 把 [`normalize_os_args`] 的占位符换回原路径；普通文本参数原样返回。
#[must_use]
pub fn restore_raw_path(path: &Path, raw_paths: &[(String, PathBuf)]) -> PathBuf {
    match path.to_str() {
        Some(text) => raw_paths
            .iter()
            .find(|(marker, _)| marker == text)
            .map_or_else(|| path.to_path_buf(), |(_, raw)| raw.clone()),
        None => path.to_path_buf(),
    }
}

/// 非 Unicode 参数像不像工程路径：只看「不以 `-` 开头 + `.yeban` 后缀」，**不查磁盘**。
///
/// 故意不要求 `is_file`：路径读不到时交给工程装载器报「打开失败」，而不是被当成
/// 未知参数——两者都响亮，后者会误导用户（T-FIX-2019358 O3）。
fn looks_like_project_path_os(path: &Path) -> bool {
    let name_starts_like_switch = path.to_string_lossy().starts_with('-');
    !name_starts_like_switch
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yeban"))
}

/// 文件关联/裸路径入口：argv 里直接给 `.yeban` 工程路径（**平台无关**）。
///
/// macOS 由 LaunchServices 传入，Windows 由 MSI 注册的 `.yeban` 关联双击传入
/// （便携版不注册，手动关联后双击同样走这里），
/// Linux 由桌面文件关联传入；三条路都走这里，别按平台删退路（T-FIX-2019287 F3）。
fn is_launchable_project_path(raw: &str) -> bool {
    // 非 Unicode 工程路径此时是 [`normalize_os_args`] 放的占位符，磁盘上没有这个文件；
    // 它在 [`restore_raw_path`] 被换成原始 `OsString` 之前不会被打开（T-FIX-2019358 O3）。
    if is_raw_path_marker(raw) {
        return true;
    }
    !raw.starts_with('-')
        && raw.to_ascii_lowercase().ends_with(".yeban")
        && Path::new(raw).is_file()
}

fn is_raw_path_marker(raw: &str) -> bool {
    raw.starts_with(RAW_PATH_TAG) && raw.ends_with(".yeban")
}

/// 把路径变成绝对、消掉 `.` / `..` 的**词法**形式（不解析符号链接）。
fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(name)) if name != std::ffi::OsStr::new("..") => {
                    normalized.pop();
                }
                _ if normalized.has_root() => {}
                _ => normalized.push(".."),
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

/// 输出路径的**已存在部分**的真实身份：优先 `canonicalize(path)`；
fn canonical_output_target(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Some(canonical);
    }
    let absolute = absolute_lexical(path);
    let parent = absolute.parent()?;
    let name = absolute.file_name()?;
    std::fs::canonicalize(parent)
        .ok()
        .map(|canonical_parent| canonical_parent.join(name))
}

/// 两个输出是否指向同一目标（词法同路径，或已存在部分的真实路径相同）。
fn same_output_target(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    if absolute_lexical(left) == absolute_lexical(right) {
        return true;
    }
    matches!(
        (
            canonical_output_target(left),
            canonical_output_target(right)
        ),
        (Some(left), Some(right)) if left == right
    )
}

/// CLI 输出落点的 Windows 校验（T-FIX-2019269 F3）。
///
/// 与 GUI 的 `win_save_dialog::choose_save` 共用**同一份**规则
/// （`save_path::parse_save_path`）——不复制任何一条保留名/尾点/长度判断。
/// 非 Windows 平台保持历史直通语义：命令行路径原样交给系统。
fn validate_save_target(option: &'static str, raw: &str) -> Result<(), ParseError> {
    #[cfg(windows)]
    {
        crate::save_path::parse_save_path(raw)
            .map(|_| ())
            .map_err(|error| ParseError::InvalidSaveTarget {
                option,
                path: raw.to_owned(),
                category: error.category(),
                reason: error.to_string(),
            })
    }
    #[cfg(not(windows))]
    {
        let _ = (option, raw);
        Ok(())
    }
}

/// 解析 argv（**不含** `argv[0]`）。
pub fn parse(args: &[String]) -> Result<Options, ParseError> {
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        return Ok(Options {
            help: true,
            ..Options::default()
        });
    }
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--version" | "-V"))
    {
        return Ok(Options {
            version: true,
            ..Options::default()
        });
    }

    let mut options = Options::default();
    // T-FIX-2019450 D4：记打开入口是不是裸路径给的，好让两序同给都报互斥
    // （`--open` 给两次仍是 DuplicateOption，不冒充互斥）。
    let mut bare_open_given = false;
    let mut cursor = 0;
    while cursor < args.len() {
        let raw = args[cursor].as_str();
        // T-FIX-2019381：先认整串裸路径，再决定是否按 `=` 拆开关。裸路径本身可以含 `=`，
        // 例如 `C:\A=B\song.yeban` 或 `song=live.yeban`；先拆只剩 `=` 左边，既不以
        // `.yeban` 结尾也匹配不上任何开关，只能报 UnknownArgument。
        let (name, inline) = if is_launchable_project_path(raw) {
            (raw, None)
        } else {
            match raw.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (raw, None),
            }
        };
        match name {
            "--headless" => {
                reject_inline("--headless", inline)?;
                options.headless = true;
                cursor += 1;
            }
            "--dump-elements" => {
                reject_inline("--dump-elements", inline)?;
                options.dump_elements = true;
                cursor += 1;
            }
            "--print-shortcuts" => {
                reject_inline("--print-shortcuts", inline)?;
                options.print_shortcuts = true;
                cursor += 1;
            }
            "--debug" => {
                reject_inline("--debug", inline)?;
                options.debug = true;
                cursor += 1;
            }
            "--log-file" => {
                let value = take_value("--log-file", inline, args, &mut cursor)?;
                set_once(&mut options.log_file, "--log-file", PathBuf::from(value))?;
            }
            PRINT_THEME_SWITCH => {
                reject_inline(PRINT_THEME_SWITCH, inline)?;
                options.print_theme = true;
                cursor += 1;
            }
            "--open" => {
                let value = take_value("--open", inline, args, &mut cursor)?;
                if bare_open_given {
                    return Err(ParseError::ConflictingOpen);
                }
                set_once(&mut options.open, "--open", PathBuf::from(value))?;
            }
            "--open-plugin-editor" => {
                let value = take_value("--open-plugin-editor", inline, args, &mut cursor)?;
                set_once(
                    &mut options.open_plugin_editor,
                    "--open-plugin-editor",
                    PathBuf::from(value),
                )?;
            }
            "--save-as" => {
                let value = take_value("--save-as", inline, args, &mut cursor)?;
                validate_save_target("--save-as", &value)?;
                set_once(&mut options.save_as, "--save-as", PathBuf::from(value))?;
            }
            "--export-elements" => {
                let value = take_value("--export-elements", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_elements,
                    "--export-elements",
                    PathBuf::from(value),
                )?;
            }
            "--record-wav" => {
                let value = take_value("--record-wav", inline, args, &mut cursor)?;
                set_once(
                    &mut options.record_wav,
                    "--record-wav",
                    PathBuf::from(value),
                )?;
            }
            "--record-source" => {
                let value = take_value("--record-source", inline, args, &mut cursor)?;
                if value != "project" && value != "tone" {
                    return Err(ParseError::UnexpectedValue("--record-source"));
                }
                options.record_source = Some(value.to_owned());
            }
            "--record-seconds" => {
                let value = take_value("--record-seconds", inline, args, &mut cursor)?;
                let seconds: f32 = value
                    .parse()
                    .map_err(|_| ParseError::UnexpectedValue("--record-seconds"))?;
                options.record_seconds = Some(seconds);
            }
            "--sfz" => {
                let value = take_value("--sfz", inline, args, &mut cursor)?;
                set_once(&mut options.sfz, "--sfz", PathBuf::from(value))?;
            }
            "--track-sampler" => {
                let value = take_value("--track-sampler", inline, args, &mut cursor)?;
                options.track_sampler.push(PathBuf::from(value));
            }
            "--sampler-track" => {
                let value = take_value("--sampler-track", inline, args, &mut cursor)?;
                options.sampler_track.push(value);
            }
            "--midi-in" => {
                let value = take_value("--midi-in", inline, args, &mut cursor)?;
                set_once_string(&mut options.midi_in, "--midi-in", value)?;
            }
            "--midi-in-seconds" => {
                let value = take_value("--midi-in-seconds", inline, args, &mut cursor)?;
                let seconds = value
                    .parse::<f32>()
                    .map_err(|_| ParseError::MidiInSecondsInvalid(value.clone()))?;
                set_once_seconds(&mut options.midi_in_seconds, "--midi-in-seconds", seconds)?;
            }
            "--midi-in-write-notes" => {
                reject_inline("--midi-in-write-notes", inline)?;
                options.midi_in_write_notes = true;
                cursor += 1;
            }
            "--midi-in-render" => {
                let value = take_value("--midi-in-render", inline, args, &mut cursor)?;
                set_once(
                    &mut options.midi_in_render,
                    "--midi-in-render",
                    PathBuf::from(value),
                )?;
            }
            "--midi-in-track" => {
                let value = take_value("--midi-in-track", inline, args, &mut cursor)?;
                set_once_string(&mut options.midi_in_track, "--midi-in-track", value)?;
            }
            "--import-midi" => {
                let value = take_value("--import-midi", inline, args, &mut cursor)?;
                set_once(
                    &mut options.import_midi,
                    "--import-midi",
                    PathBuf::from(value),
                )?;
            }
            "--import-musicxml" => {
                let value = take_value("--import-musicxml", inline, args, &mut cursor)?;
                set_once(
                    &mut options.import_musicxml,
                    "--import-musicxml",
                    PathBuf::from(value),
                )?;
            }
            "--import-audio" => {
                let value = take_value("--import-audio", inline, args, &mut cursor)?;
                set_once(
                    &mut options.import_audio,
                    "--import-audio",
                    PathBuf::from(value),
                )?;
            }
            "--export-midi" => {
                let value = take_value("--export-midi", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_midi,
                    "--export-midi",
                    PathBuf::from(value),
                )?;
            }
            "--export-musicxml" => {
                let value = take_value("--export-musicxml", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_musicxml,
                    "--export-musicxml",
                    PathBuf::from(value),
                )?;
            }
            "--export-wav" => {
                let value = take_value("--export-wav", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_wav,
                    "--export-wav",
                    PathBuf::from(value),
                )?;
            }
            "--export-song-overview" => {
                let value = take_value("--export-song-overview", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_song_overview,
                    "--export-song-overview",
                    PathBuf::from(value),
                )?;
            }
            "--export-song-overview-html" => {
                let value = take_value("--export-song-overview-html", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_song_overview_html,
                    "--export-song-overview-html",
                    PathBuf::from(value),
                )?;
            }
            "--export-lyrics" => {
                let value = take_value("--export-lyrics", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_lyrics,
                    "--export-lyrics",
                    PathBuf::from(value),
                )?;
            }
            "--overview-score-only" => {
                if inline.is_some() {
                    return Err(ParseError::UnexpectedValue("--overview-score-only"));
                }
                if options.overview_score_only {
                    return Err(ParseError::DuplicateOption("--overview-score-only"));
                }
                options.overview_score_only = true;
                cursor += 1;
            }
            "--apply-ops" => {
                let value = take_value("--apply-ops", inline, args, &mut cursor)?;
                set_once(&mut options.apply_ops, "--apply-ops", PathBuf::from(value))?;
            }
            "--export-stems" => {
                let value = take_value("--export-stems", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_stems,
                    "--export-stems",
                    PathBuf::from(value),
                )?;
            }
            "--stems-track-ids" => {
                let value = take_value(STEMS_TRACK_IDS_SWITCH, inline, args, &mut cursor)?;
                if options.export_stems_track_ids.is_some() {
                    return Err(ParseError::DuplicateOption(STEMS_TRACK_IDS_SWITCH));
                }
                let mut ids = Vec::new();
                for part in value.split(',') {
                    let id = part.trim();
                    if id.is_empty() {
                        return Err(ParseError::StemsTrackIdsInvalid(value.clone()));
                    }
                    ids.push(id.to_owned());
                }
                if ids.is_empty() {
                    return Err(ParseError::StemsTrackIdsInvalid(value));
                }
                options.export_stems_track_ids = Some(ids);
            }
            "--dry-run" => {
                if inline.is_some() {
                    return Err(ParseError::UnexpectedValue("--dry-run"));
                }
                if options.dry_run {
                    return Err(ParseError::DuplicateOption("--dry-run"));
                }
                options.dry_run = true;
                cursor += 1;
            }
            "--edit-samples" => {
                let value = take_value("--edit-samples", inline, args, &mut cursor)?;
                set_once(
                    &mut options.edit_samples,
                    "--edit-samples",
                    PathBuf::from(value),
                )?;
            }
            "--sample-edit-out" => {
                let value = take_value("--sample-edit-out", inline, args, &mut cursor)?;
                set_once(
                    &mut options.sample_edit_out,
                    "--sample-edit-out",
                    PathBuf::from(value),
                )?;
            }
            "--sample-edit-rms" => {
                let value = take_value("--sample-edit-rms", inline, args, &mut cursor)?;
                let rms = value
                    .parse::<f32>()
                    .ok()
                    .filter(|db| db.is_finite() && (-60.0..=0.0).contains(db))
                    .ok_or_else(|| ParseError::SampleEditRmsInvalid(value.clone()))?;
                if options.sample_edit_rms_dbfs.is_some() {
                    return Err(ParseError::DuplicateOption("--sample-edit-rms"));
                }
                options.sample_edit_rms_dbfs = Some(rms);
            }
            "--sample-edit-layers" => {
                let value = take_value("--sample-edit-layers", inline, args, &mut cursor)?;
                if crate::sample_editor::LayerSet::parse(&value).is_err() {
                    return Err(ParseError::SampleEditLayersInvalid(value));
                }
                set_once_string(
                    &mut options.sample_edit_layers,
                    "--sample-edit-layers",
                    value,
                )?;
            }
            "--sample-edit-no-tune" => {
                if inline.is_some() {
                    return Err(ParseError::UnexpectedValue("--sample-edit-no-tune"));
                }
                if options.sample_edit_no_tune {
                    return Err(ParseError::DuplicateOption("--sample-edit-no-tune"));
                }
                options.sample_edit_no_tune = true;
                cursor += 1;
            }
            "--sample-edit-report-only" => {
                if inline.is_some() {
                    return Err(ParseError::UnexpectedValue("--sample-edit-report-only"));
                }
                if options.sample_edit_report_only {
                    return Err(ParseError::DuplicateOption("--sample-edit-report-only"));
                }
                options.sample_edit_report_only = true;
                cursor += 1;
            }
            "--slice-audio" => {
                let value = take_value("--slice-audio", inline, args, &mut cursor)?;
                set_once(
                    &mut options.slice_audio,
                    "--slice-audio",
                    PathBuf::from(value),
                )?;
            }
            "--slice-out" => {
                let value = take_value("--slice-out", inline, args, &mut cursor)?;
                set_once(&mut options.slice_out, "--slice-out", PathBuf::from(value))?;
            }
            "--slice-transform" => {
                let value = take_value("--slice-transform", inline, args, &mut cursor)?;
                if options.slice_transform.is_some() {
                    return Err(ParseError::DuplicateOption("--slice-transform"));
                }
                options.slice_transform = Some(
                    crate::audio_slicer::SliceTransform::parse(&value).map_err(|reason| {
                        ParseError::SliceValueInvalid("--slice-transform", reason)
                    })?,
                );
            }
            "--slice-base-key" => {
                let value = take_value("--slice-base-key", inline, args, &mut cursor)?;
                if options.slice_base_key.is_some() {
                    return Err(ParseError::DuplicateOption("--slice-base-key"));
                }
                let key: u8 = value.parse().map_err(|_| {
                    ParseError::SliceValueInvalid(
                        "--slice-base-key",
                        format!("`{value}` 不是 0..=127 的整数"),
                    )
                })?;
                options.slice_base_key = Some(key);
            }
            "--slice-cuts" => {
                let value = take_value("--slice-cuts", inline, args, &mut cursor)?;
                if options.slice_cuts.is_some() {
                    return Err(ParseError::DuplicateOption("--slice-cuts"));
                }
                let mut cuts = Vec::new();
                for part in value.split(',') {
                    let seconds: f64 = part.trim().parse().map_err(|_| {
                        ParseError::SliceValueInvalid("--slice-cuts", format!("`{part}` 不是秒数"))
                    })?;
                    cuts.push(seconds);
                }
                options.slice_cuts = Some(cuts);
            }
            "--slice-min-gap-ms" => {
                let value = take_value("--slice-min-gap-ms", inline, args, &mut cursor)?;
                if options.slice_min_gap_ms.is_some() {
                    return Err(ParseError::DuplicateOption("--slice-min-gap-ms"));
                }
                let ms: f32 = value.parse().map_err(|_| {
                    ParseError::SliceValueInvalid(
                        "--slice-min-gap-ms",
                        format!("`{value}` 不是毫秒数"),
                    )
                })?;
                if !ms.is_finite() || ms <= 0.0 {
                    return Err(ParseError::SliceValueInvalid(
                        "--slice-min-gap-ms",
                        format!("`{value}` 须是正的有限毫秒数"),
                    ));
                }
                options.slice_min_gap_ms = Some(ms);
            }
            "--slice-threshold-db" => {
                let value = take_value("--slice-threshold-db", inline, args, &mut cursor)?;
                if options.slice_threshold_db.is_some() {
                    return Err(ParseError::DuplicateOption("--slice-threshold-db"));
                }
                let db: f32 = value.parse().map_err(|_| {
                    ParseError::SliceValueInvalid(
                        "--slice-threshold-db",
                        format!("`{value}` 不是分贝数"),
                    )
                })?;
                if !db.is_finite() {
                    return Err(ParseError::SliceValueInvalid(
                        "--slice-threshold-db",
                        format!("`{value}` 不是有限数"),
                    ));
                }
                options.slice_threshold_db = Some(db);
            }
            "--wav-bit-depth" => {
                let value = take_value("--wav-bit-depth", inline, args, &mut cursor)?;
                let depth = parse_wav_bit_depth_token(&value)
                    .ok_or_else(|| ParseError::WavBitDepthInvalid(value.clone()))?;
                if options.wav_bit_depth.is_some() {
                    return Err(ParseError::DuplicateOption("--wav-bit-depth"));
                }
                options.wav_bit_depth = Some(depth);
            }
            "--wav-sample-rate" => {
                let value = take_value("--wav-sample-rate", inline, args, &mut cursor)?;
                let rate = value
                    .parse::<u32>()
                    .ok()
                    .and_then(|hz| SampleRate::from_hz(hz).ok())
                    .ok_or_else(|| ParseError::WavSampleRateInvalid(value.clone()))?;
                if options.wav_sample_rate.is_some() {
                    return Err(ParseError::DuplicateOption("--wav-sample-rate"));
                }
                options.wav_sample_rate = Some(rate);
            }
            "--wav-seconds" => {
                let value = take_value("--wav-seconds", inline, args, &mut cursor)?;
                let seconds = value
                    .parse::<f32>()
                    .map_err(|_| ParseError::WavSecondsInvalid(value.clone()))?;
                if !seconds.is_finite() || seconds <= 0.0 {
                    return Err(ParseError::WavSecondsInvalid(value));
                }
                if options.wav_seconds.is_some() {
                    return Err(ParseError::DuplicateOption("--wav-seconds"));
                }
                if options.wav_frames.is_some() {
                    return Err(ParseError::WavFramesConflict);
                }
                options.wav_seconds = Some(seconds);
            }
            "--wav-frames" => {
                let value = take_value("--wav-frames", inline, args, &mut cursor)?;
                let frames = value
                    .parse::<u64>()
                    .map_err(|_| ParseError::WavFramesInvalid(value.clone()))?;
                if frames == 0 {
                    return Err(ParseError::WavFramesInvalid(value));
                }
                if options.wav_frames.is_some() {
                    return Err(ParseError::DuplicateOption("--wav-frames"));
                }
                if options.wav_seconds.is_some() {
                    return Err(ParseError::WavFramesConflict);
                }
                options.wav_frames = Some(frames);
            }
            "--render-threads" => {
                let value = take_value("--render-threads", inline, args, &mut cursor)?;
                let threads = value
                    .parse::<usize>()
                    .map_err(|_| ParseError::RenderThreadsInvalid(value.clone()))?;
                if threads == 0 {
                    return Err(ParseError::RenderThreadsInvalid(value));
                }
                if options.wav_threads.is_some() {
                    return Err(ParseError::DuplicateOption("--render-threads"));
                }
                options.wav_threads = Some(threads);
            }
            "--loudness-target" => {
                let value = take_value(LOUDNESS_TARGET_SWITCH, inline, args, &mut cursor)?;
                let target = value
                    .parse::<f32>()
                    .map_err(|_| ParseError::LoudnessTargetInvalid(value.clone()))?;
                if !(target.is_finite() && (-70.0..=0.0).contains(&target)) {
                    return Err(ParseError::LoudnessTargetInvalid(value));
                }
                if options.loudness_target.is_some() {
                    return Err(ParseError::DuplicateOption(LOUDNESS_TARGET_SWITCH));
                }
                options.loudness_target = Some(target);
            }
            "--true-peak-ceiling" => {
                let value = take_value(TRUE_PEAK_CEILING_SWITCH, inline, args, &mut cursor)?;
                let ceiling = value
                    .parse::<f32>()
                    .map_err(|_| ParseError::TruePeakCeilingInvalid(value.clone()))?;
                if !(ceiling.is_finite() && ceiling <= 0.0) {
                    return Err(ParseError::TruePeakCeilingInvalid(value));
                }
                if options.true_peak_ceiling.is_some() {
                    return Err(ParseError::DuplicateOption(TRUE_PEAK_CEILING_SWITCH));
                }
                options.true_peak_ceiling = Some(ceiling);
            }
            "--mastering-clipper" => {
                let value = take_value(MASTERING_CLIPPER_SWITCH, inline, args, &mut cursor)?;
                let params = parse_mastering_clipper(&value)?;
                if options.mastering_clipper.is_some() {
                    return Err(ParseError::DuplicateOption(MASTERING_CLIPPER_SWITCH));
                }
                options.mastering_clipper = Some(params);
            }
            "--limiter" => {
                if options.wav_limiter {
                    return Err(ParseError::DuplicateOption("--limiter"));
                }
                options.wav_limiter = true;
                cursor += 1;
            }
            "--export-als" => {
                let value = take_value("--export-als", inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_als,
                    ALS_EXPORT_SWITCH,
                    PathBuf::from(value),
                )?;
            }
            "--export-logic" => {
                let value = take_value(LOGIC_EXPORT_SWITCH, inline, args, &mut cursor)?;
                set_once(
                    &mut options.export_logic,
                    LOGIC_EXPORT_SWITCH,
                    PathBuf::from(value),
                )?;
            }
            "--headless-idle" => {
                reject_inline("--headless-idle", inline)?;
                options.headless_idle = true;
                cursor += 1;
            }
            "--idle-seconds" => {
                let value = take_value("--idle-seconds", inline, args, &mut cursor)?;
                options.idle_seconds = Some(parse_idle_seconds(&value)?);
            }
            "--enable-mcp-http" => {
                reject_inline("--enable-mcp-http", inline)?;
                options.enable_mcp_http = true;
                cursor += 1;
            }
            "--enable-ui-mcp-http" => {
                reject_inline(UI_MCP_HTTP_SWITCH, inline)?;
                options.ui_mcp_http = true;
                cursor += 1;
            }
            "--ui-test-mode" => {
                reject_inline("--ui-test-mode", inline)?;
                options.ui_test_mode = true;
                cursor += 1;
            }
            "--project-sample" => {
                let value = take_value("--project-sample", inline, args, &mut cursor)?;
                options.sample = match value.as_str() {
                    "default" | "demo" => Sample::Default,
                    "filled" => Sample::Filled,
                    "empty" => Sample::Empty,
                    other => return Err(ParseError::UnknownSample(other.to_owned())),
                };
            }
            THEME_SWITCH => {
                let value = take_value(THEME_SWITCH, inline, args, &mut cursor)?;
                options.theme = Theme::from_name(&value)
                    .ok_or_else(|| ParseError::UnknownTheme(value.clone()))?;
                options.theme_given = true;
            }
            LANG_SWITCH => {
                let value = take_value(LANG_SWITCH, inline, args, &mut cursor)?;
                options.lang = Language::from_name(&value)
                    .ok_or_else(|| ParseError::UnknownLanguage(value.clone()))?;
                options.lang_given = true;
            }
            TEXTURE_SWITCH => {
                let value = take_value(TEXTURE_SWITCH, inline, args, &mut cursor)?;
                options.texture = Texture::from_name(&value)
                    .ok_or_else(|| ParseError::UnknownTexture(value.clone()))?;
            }
            other if is_launchable_project_path(other) => {
                if options.open.is_some() {
                    return Err(ParseError::ConflictingOpen);
                }
                options.open = Some(PathBuf::from(other));
                bare_open_given = true;
                cursor += 1;
            }
            other => return Err(ParseError::UnknownArgument(other.to_owned())),
        }
    }
    match (options.headless_idle, options.idle_seconds) {
        (true, None) => return Err(ParseError::IdleSecondsMissing),
        (false, Some(_)) if !options.ui_mcp_http => {
            return Err(ParseError::IdleSecondsWithoutHeadlessIdle);
        }
        _ => {}
    }
    if options.headless_idle {
        for (given, name) in [
            (options.dump_elements, "--dump-elements"),
            (options.print_shortcuts, "--print-shortcuts"),
            (options.export_elements.is_some(), "--export-elements"),
            (options.import_midi.is_some(), "--import-midi"),
            (options.import_musicxml.is_some(), "--import-musicxml"),
            (options.import_audio.is_some(), "--import-audio"),
            (options.midi_in.is_some(), "--midi-in"),
            (options.export_midi.is_some(), "--export-midi"),
            (options.export_musicxml.is_some(), "--export-musicxml"),
            (options.export_wav.is_some(), "--export-wav"),
            (options.export_song_overview.is_some(), SONG_OVERVIEW_SWITCH),
            (
                options.export_song_overview_html.is_some(),
                SONG_OVERVIEW_HTML_SWITCH,
            ),
            (options.apply_ops.is_some(), APPLY_OPS_SWITCH),
            (options.export_stems.is_some(), EXPORT_STEMS_SWITCH),
            (options.edit_samples.is_some(), SAMPLE_EDIT_SWITCH),
            (options.slice_audio.is_some(), SLICE_AUDIO_SWITCH),
            (options.export_lyrics.is_some(), LYRICS_SWITCH),
            (options.export_als.is_some(), ALS_EXPORT_SWITCH),
            (options.export_logic.is_some(), LOGIC_EXPORT_SWITCH),
            (options.save_as.is_some(), "--save-as"),
        ] {
            if given {
                return Err(ParseError::IdleConflict(name));
            }
        }
    }
    if options.ui_test_mode && !options.ui_mcp_http {
        return Err(ParseError::UiTestModeNeedsUiMcp);
    }
    if options.ui_mcp_http {
        if !cfg!(feature = "ui-mcp-http") {
            return Err(ParseError::UiMcpHttpNotCompiled);
        }
        for (given, name) in [
            (options.headless, "--headless"),
            (options.dump_elements, "--dump-elements"),
            (options.print_shortcuts, "--print-shortcuts"),
            (options.export_elements.is_some(), "--export-elements"),
            (options.import_midi.is_some(), "--import-midi"),
            (options.import_musicxml.is_some(), "--import-musicxml"),
            (options.import_audio.is_some(), "--import-audio"),
            (options.midi_in.is_some(), "--midi-in"),
            (options.export_midi.is_some(), "--export-midi"),
            (options.export_musicxml.is_some(), "--export-musicxml"),
            (options.export_wav.is_some(), "--export-wav"),
            (options.export_song_overview.is_some(), SONG_OVERVIEW_SWITCH),
            (
                options.export_song_overview_html.is_some(),
                SONG_OVERVIEW_HTML_SWITCH,
            ),
            (options.apply_ops.is_some(), APPLY_OPS_SWITCH),
            (options.export_stems.is_some(), EXPORT_STEMS_SWITCH),
            (options.edit_samples.is_some(), SAMPLE_EDIT_SWITCH),
            (options.slice_audio.is_some(), SLICE_AUDIO_SWITCH),
            (options.export_lyrics.is_some(), LYRICS_SWITCH),
            (options.export_als.is_some(), ALS_EXPORT_SWITCH),
            (options.export_logic.is_some(), LOGIC_EXPORT_SWITCH),
            (options.save_as.is_some(), "--save-as"),
            (options.enable_mcp_http, MCP_HTTP_SWITCH),
        ] {
            if given {
                return Err(ParseError::UiMcpHttpConflict(name));
            }
        }
    }
    if options.enable_mcp_http {
        if !cfg!(feature = "in-process-mcp") {
            return Err(ParseError::McpHttpNotCompiled);
        }
        for (given, name) in [
            (options.headless, "--headless"),
            (options.dump_elements, "--dump-elements"),
            (options.print_shortcuts, "--print-shortcuts"),
            (options.export_elements.is_some(), "--export-elements"),
            (options.import_midi.is_some(), "--import-midi"),
            (options.import_musicxml.is_some(), "--import-musicxml"),
            (options.import_audio.is_some(), "--import-audio"),
            (options.midi_in.is_some(), "--midi-in"),
            (options.export_midi.is_some(), "--export-midi"),
            (options.export_musicxml.is_some(), "--export-musicxml"),
            (options.export_wav.is_some(), "--export-wav"),
            (options.export_song_overview.is_some(), SONG_OVERVIEW_SWITCH),
            (
                options.export_song_overview_html.is_some(),
                SONG_OVERVIEW_HTML_SWITCH,
            ),
            (options.apply_ops.is_some(), APPLY_OPS_SWITCH),
            (options.export_stems.is_some(), EXPORT_STEMS_SWITCH),
            (options.edit_samples.is_some(), SAMPLE_EDIT_SWITCH),
            (options.slice_audio.is_some(), SLICE_AUDIO_SWITCH),
            (options.export_lyrics.is_some(), LYRICS_SWITCH),
            (options.export_als.is_some(), ALS_EXPORT_SWITCH),
            (options.export_logic.is_some(), LOGIC_EXPORT_SWITCH),
            (options.save_as.is_some(), "--save-as"),
            (options.headless_idle, "--headless-idle"),
        ] {
            if given {
                return Err(ParseError::McpHttpNeedsGui(name));
            }
        }
    }
    if options.export_als.is_some() && !cfg!(feature = "experimental-als-export") {
        return Err(ParseError::AlsNotCompiled);
    }
    if options.export_logic.is_some() && !cfg!(feature = "experimental-logic-export") {
        return Err(ParseError::LogicNotCompiled);
    }
    if (options.export_song_overview.is_some() || options.export_song_overview_html.is_some())
        && !cfg!(feature = "in-process-mcp")
    {
        return Err(ParseError::SongOverviewNotCompiled);
    }
    if options.overview_score_only
        && options.export_song_overview.is_none()
        && options.export_song_overview_html.is_none()
    {
        return Err(ParseError::OverviewScoreOnlyWithoutExport);
    }
    if options.apply_ops.is_some() && !cfg!(feature = "in-process-mcp") {
        return Err(ParseError::ApplyOpsNotCompiled);
    }
    if options.export_stems.is_some() && !cfg!(feature = "in-process-mcp") {
        return Err(ParseError::ExportStemsNotCompiled);
    }
    if options.export_stems_track_ids.is_some() && options.export_stems.is_none() {
        return Err(ParseError::StemsTrackIdsWithoutExport);
    }
    if options.dry_run && options.apply_ops.is_none() {
        return Err(ParseError::DryRunWithoutApplyOps);
    }
    if options.apply_ops.is_some() && !options.dry_run && options.save_as.is_none() {
        return Err(ParseError::ApplyOpsNeedsSaveAs);
    }
    if options.dry_run && options.save_as.is_some() {
        return Err(ParseError::DryRunWithSaveAs);
    }
    if let (Some(midi), Some(save_as)) = (&options.export_midi, &options.save_as)
        && same_output_target(midi, save_as)
    {
        return Err(ParseError::ExportMidiSaveAsSamePath);
    }
    if let (Some(musicxml), Some(save_as)) = (&options.export_musicxml, &options.save_as)
        && same_output_target(musicxml, save_as)
    {
        return Err(ParseError::ExportMusicxmlSaveAsSamePath);
    }
    if let (Some(musicxml), Some(midi)) = (&options.export_musicxml, &options.export_midi)
        && same_output_target(musicxml, midi)
    {
        return Err(ParseError::ExportMusicxmlMidiSamePath);
    }
    if let Some(wav) = &options.export_wav {
        for (other, destination) in [
            ("--save-as", &options.save_as),
            ("--export-midi", &options.export_midi),
            ("--export-musicxml", &options.export_musicxml),
        ] {
            if let Some(destination) = destination
                && same_output_target(wav, destination)
            {
                return Err(ParseError::ExportWavOutputSamePath { other });
            }
        }
    }
    if options.edit_samples.is_some() && options.sample_edit_out.is_none() {
        return Err(ParseError::SampleEditOutMissing);
    }
    if options.edit_samples.is_none() {
        if options.sample_edit_out.is_some() {
            return Err(ParseError::SampleEditModifierWithoutEdit(
                "--sample-edit-out".to_string(),
            ));
        }
        if options.sample_edit_rms_dbfs.is_some() {
            return Err(ParseError::SampleEditModifierWithoutEdit(
                "--sample-edit-rms".to_string(),
            ));
        }
        if options.sample_edit_layers.is_some() {
            return Err(ParseError::SampleEditModifierWithoutEdit(
                "--sample-edit-layers".to_string(),
            ));
        }
        if options.sample_edit_no_tune {
            return Err(ParseError::SampleEditModifierWithoutEdit(
                "--sample-edit-no-tune".to_string(),
            ));
        }
        if options.sample_edit_report_only {
            return Err(ParseError::SampleEditModifierWithoutEdit(
                "--sample-edit-report-only".to_string(),
            ));
        }
    }
    if options.slice_audio.is_none() {
        for (given, name) in [
            (options.slice_out.is_some(), "--slice-out"),
            (options.slice_transform.is_some(), "--slice-transform"),
            (options.slice_base_key.is_some(), "--slice-base-key"),
            (options.slice_cuts.is_some(), "--slice-cuts"),
            (options.slice_min_gap_ms.is_some(), "--slice-min-gap-ms"),
            (options.slice_threshold_db.is_some(), "--slice-threshold-db"),
        ] {
            if given {
                return Err(ParseError::SliceOptionWithoutAudio(name));
            }
        }
    } else if options.slice_out.is_none() {
        return Err(ParseError::SliceOutMissing);
    }
    match options.sampler_installs() {
        Ok(_) => {}
        Err(reason) if reason == SAMPLER_TRACK_PAIRING_ERROR => {
            return Err(ParseError::SamplerTrackWithoutTrackSampler);
        }
        Err(reason) => return Err(ParseError::SamplerInstallMismatch(reason)),
    }
    Ok(options)
}

/// 解析**独立**的 `--inspect-logic <dir>`（`#143`）。
#[must_use]
pub fn parse_inspect_logic(args: &[String]) -> Option<Result<PathBuf, ParseError>> {
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h" | "--version" | "-V"))
    {
        return None;
    }

    let mut consumed: Vec<usize> = Vec::new();
    let mut target: Option<PathBuf> = None;
    for (index, argument) in args.iter().enumerate() {
        let inline = argument
            .strip_prefix(LOGIC_INSPECT_SWITCH)
            .and_then(|rest| rest.strip_prefix('='));
        if argument != LOGIC_INSPECT_SWITCH && inline.is_none() {
            continue;
        }
        if !consumed.is_empty() {
            return Some(Err(ParseError::DuplicateOption(LOGIC_INSPECT_SWITCH)));
        }
        consumed.push(index);
        match inline {
            Some(value) if !value.is_empty() => target = Some(PathBuf::from(value)),
            Some(_) => return Some(Err(ParseError::MissingValue(LOGIC_INSPECT_SWITCH))),
            None => match args.get(index + 1) {
                Some(value) if !value.starts_with('-') => {
                    target = Some(PathBuf::from(value));
                    consumed.push(index + 1);
                }
                _ => return Some(Err(ParseError::MissingValue(LOGIC_INSPECT_SWITCH))),
            },
        }
    }

    if consumed.is_empty() {
        return None;
    }
    if let Some(extra) = args
        .iter()
        .enumerate()
        .find(|(index, _)| !consumed.contains(index))
        .map(|(_, argument)| argument.clone())
    {
        return Some(Err(ParseError::InspectLogicConflict(extra)));
    }
    let dir = some_or_return!(
        target,
        Some(Err(ParseError::MissingValue(LOGIC_INSPECT_SWITCH)))
    );
    if !cfg!(feature = "experimental-logic-import") {
        return Some(Err(ParseError::InspectLogicNotCompiled));
    }
    Some(Ok(dir))
}

/// 解析**独立**的 `--import-logic <demo> --save-as <out.yeban>`（`#149` / 刀 2）。
#[must_use]
pub fn parse_import_logic(args: &[String]) -> Option<Result<(PathBuf, PathBuf), ParseError>> {
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h" | "--version" | "-V"))
    {
        return None;
    }
    let present = args.iter().any(|argument| {
        argument == IMPORT_LOGIC_SWITCH
            || argument
                .strip_prefix(IMPORT_LOGIC_SWITCH)
                .is_some_and(|rest| rest.starts_with('='))
    });
    if !present {
        return None;
    }

    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut cursor = 0;
    while cursor < args.len() {
        let raw = args[cursor].as_str();
        let (name, inline) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (raw, None),
        };
        match name {
            IMPORT_LOGIC_SWITCH => {
                if input.is_some() {
                    return Some(Err(ParseError::DuplicateOption(IMPORT_LOGIC_SWITCH)));
                }
                let value = match inline {
                    Some(value) if !value.is_empty() => value,
                    Some(_) => return Some(Err(ParseError::MissingValue(IMPORT_LOGIC_SWITCH))),
                    None => {
                        cursor += 1;
                        match args.get(cursor) {
                            Some(value) if !value.starts_with('-') => value.clone(),
                            _ => {
                                return Some(Err(ParseError::MissingValue(IMPORT_LOGIC_SWITCH)));
                            }
                        }
                    }
                };
                input = Some(PathBuf::from(value));
                cursor += 1;
            }
            "--save-as" => {
                if output.is_some() {
                    return Some(Err(ParseError::DuplicateOption("--save-as")));
                }
                let value = match inline {
                    Some(value) if !value.is_empty() => value,
                    Some(_) => return Some(Err(ParseError::MissingValue("--save-as"))),
                    None => {
                        cursor += 1;
                        match args.get(cursor) {
                            Some(value) if !value.starts_with('-') => value.clone(),
                            _ => return Some(Err(ParseError::MissingValue("--save-as"))),
                        }
                    }
                };
                output = Some(PathBuf::from(value));
                cursor += 1;
            }
            "--headless" => {
                if inline.is_some() {
                    return Some(Err(ParseError::UnexpectedValue("--headless")));
                }
                cursor += 1;
            }
            other => return Some(Err(ParseError::ImportLogicConflict(other.to_owned()))),
        }
    }

    let input = some_or_return!(
        input,
        Some(Err(ParseError::MissingValue(IMPORT_LOGIC_SWITCH)))
    );
    let output = some_or_return!(output, Some(Err(ParseError::ImportLogicOutputMissing)));
    if !cfg!(feature = "experimental-logic-import") {
        return Some(Err(ParseError::ImportLogicNotCompiled));
    }
    Some(Ok((input, output)))
}

/// 解析**独立**的 `--migrate-groove <old.groove> --save-as <new.yeban>`（`#146`）。
#[must_use]
pub fn parse_migrate_groove(args: &[String]) -> Option<Result<(PathBuf, PathBuf), ParseError>> {
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h" | "--version" | "-V"))
    {
        return None;
    }
    let present = args.iter().any(|argument| {
        argument == MIGRATE_GROOVE_SWITCH
            || argument
                .strip_prefix(MIGRATE_GROOVE_SWITCH)
                .is_some_and(|rest| rest.starts_with('='))
    });
    if !present {
        return None;
    }

    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut cursor = 0;
    while cursor < args.len() {
        let raw = args[cursor].as_str();
        let (name, inline) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (raw, None),
        };
        match name {
            MIGRATE_GROOVE_SWITCH => {
                if input.is_some() {
                    return Some(Err(ParseError::DuplicateOption(MIGRATE_GROOVE_SWITCH)));
                }
                let value = match inline {
                    Some(value) if !value.is_empty() => value,
                    Some(_) => {
                        return Some(Err(ParseError::MissingValue(MIGRATE_GROOVE_SWITCH)));
                    }
                    None => {
                        cursor += 1;
                        match args.get(cursor) {
                            Some(value) if !value.starts_with('-') => value.clone(),
                            _ => {
                                return Some(Err(ParseError::MissingValue(MIGRATE_GROOVE_SWITCH)));
                            }
                        }
                    }
                };
                input = Some(PathBuf::from(value));
                cursor += 1;
            }
            "--save-as" => {
                if output.is_some() {
                    return Some(Err(ParseError::DuplicateOption("--save-as")));
                }
                let value = match inline {
                    Some(value) if !value.is_empty() => value,
                    Some(_) => return Some(Err(ParseError::MissingValue("--save-as"))),
                    None => {
                        cursor += 1;
                        match args.get(cursor) {
                            Some(value) if !value.starts_with('-') => value.clone(),
                            _ => return Some(Err(ParseError::MissingValue("--save-as"))),
                        }
                    }
                };
                output = Some(PathBuf::from(value));
                cursor += 1;
            }
            "--headless" => {
                if inline.is_some() {
                    return Some(Err(ParseError::UnexpectedValue("--headless")));
                }
                cursor += 1;
            }
            other => return Some(Err(ParseError::MigrateGrooveConflict(other.to_owned()))),
        }
    }

    let input = some_or_return!(
        input,
        Some(Err(ParseError::MissingValue(MIGRATE_GROOVE_SWITCH)))
    );
    let output = some_or_return!(output, Some(Err(ParseError::MigrateGrooveOutputMissing)));
    if input == output {
        return Some(Err(ParseError::MigrateGrooveSamePath));
    }
    Some(Ok((input, output)))
}

/// 解析**独立**的 `--probe-instruments`（⭐ 任务单 `#211`）。
#[must_use]
pub fn parse_probe_instruments(args: &[String]) -> Option<Result<(), ParseError>> {
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h" | "--version" | "-V"))
    {
        return None;
    }
    let (first, inline) = args.iter().enumerate().find_map(|(index, argument)| {
        if argument == PROBE_INSTRUMENTS_SWITCH {
            Some((index, false))
        } else {
            argument
                .strip_prefix(PROBE_INSTRUMENTS_SWITCH)
                .filter(|rest| rest.starts_with('='))
                .map(|_| (index, true))
        }
    })?;
    if inline {
        return Some(Err(ParseError::UnexpectedValue(PROBE_INSTRUMENTS_SWITCH)));
    }
    if args.len() != 1 {
        let extra = args
            .iter()
            .enumerate()
            .find(|(index, _)| *index != first)
            .map(|(_, argument)| argument.clone())
            .unwrap_or_default();
        return Some(Err(ParseError::ProbeInstrumentsConflict(extra)));
    }
    Some(Ok(()))
}

/// `--idle-seconds` 的取值：`1..=`[`MAX_IDLE_SECONDS`] 的**整数**秒。
fn parse_idle_seconds(value: &str) -> Result<u32, ParseError> {
    let seconds: u32 = value
        .parse()
        .map_err(|_| ParseError::IdleSecondsInvalid(value.to_owned()))?;
    if seconds == 0 || seconds > MAX_IDLE_SECONDS {
        return Err(ParseError::IdleSecondsInvalid(value.to_owned()));
    }
    Ok(seconds)
}

/// 不接受取值的开关若写成 `--flag=value` 就是用法错误。
fn reject_inline(name: &'static str, inline: Option<String>) -> Result<(), ParseError> {
    match inline {
        Some(_) => Err(ParseError::UnexpectedValue(name)),
        None => Ok(()),
    }
}

/// 取一个带取值开关的值（`--opt value` / `--opt=value`），并推进游标。
fn set_once_string(
    slot: &mut Option<String>,
    name: &'static str,
    value: String,
) -> Result<(), ParseError> {
    if slot.is_some() {
        return Err(ParseError::DuplicateOption(name));
    }
    *slot = Some(value);
    Ok(())
}

fn set_once_seconds(
    slot: &mut Option<f32>,
    name: &'static str,
    value: f32,
) -> Result<(), ParseError> {
    if slot.is_some() {
        return Err(ParseError::DuplicateOption(name));
    }
    *slot = Some(value);
    Ok(())
}

/// 解析 `--mastering-clipper` 的取值：逗号分隔的 `子键=数值` 对。
fn parse_mastering_clipper(value: &str) -> Result<ClipperParams, ParseError> {
    let invalid =
        |reason: String| ParseError::MasteringClipperInvalid(format!("{value}（{reason}）"));
    // masteringClipper 的契约缺省 drive 仍是 +6 dB（tools/schema 文档）；只有
    // 插入式设备参数契约的缺省 drive 改为 0 dB。
    let mut params = ClipperParams {
        drive_db: 6.0,
        ..ClipperParams::DEFAULT
    };
    let mut seen: Vec<&str> = Vec::new();
    for pair in value.split(',') {
        let pair = pair.trim();
        if pair.is_empty() {
            return Err(invalid("空的参数段".to_owned()));
        }
        let Some((key, raw)) = pair.split_once('=') else {
            return Err(invalid(format!("参数段 `{pair}` 不是 `子键=数值` 形式")));
        };
        let key = key.trim();
        let raw = raw.trim();
        if seen.contains(&key) {
            return Err(invalid(format!("子键 `{key}` 给了两次")));
        }
        seen.push(key);
        let number = |raw: &str| -> Result<f32, ParseError> {
            raw.parse::<f32>()
                .ok()
                .filter(|parsed: &f32| parsed.is_finite())
                .ok_or_else(|| invalid(format!("子键 `{key}` 的取值 `{raw}` 不是有限数")))
        };
        match key {
            "driveDb" => {
                let parsed = number(raw)?;
                if !(0.0..=24.0).contains(&parsed) {
                    return Err(invalid(format!(
                        "子键 `driveDb` 的取值 {parsed} 不在 0..=24 内"
                    )));
                }
                params.drive_db = parsed;
            }
            "ceilingDb" => {
                let parsed = number(raw)?;
                if !(-6.0..=0.0).contains(&parsed) {
                    return Err(invalid(format!(
                        "子键 `ceilingDb` 的取值 {parsed} 不在 -6..=0 内"
                    )));
                }
                params.ceiling_db = parsed;
            }
            "kneeDb" => {
                let parsed = number(raw)?;
                if !(0.0..=6.0).contains(&parsed) {
                    return Err(invalid(format!(
                        "子键 `kneeDb` 的取值 {parsed} 不在 0..=6 内"
                    )));
                }
                params.knee_db = parsed;
            }
            "mix" => {
                let parsed = number(raw)?;
                if !(0.0..=1.0).contains(&parsed) {
                    return Err(invalid(format!("子键 `mix` 的取值 {parsed} 不在 0..=1 内")));
                }
                params.mix = parsed;
            }
            "oversample" => {
                let parsed = number(raw)?;
                if ![1.0, 2.0, 4.0, 8.0].contains(&parsed) {
                    return Err(invalid(format!(
                        "子键 `oversample` 的取值 {parsed} 不在 {{1, 2, 4, 8}} 内"
                    )));
                }
                params.oversample = parsed;
            }
            _ => {
                return Err(invalid(format!(
                    "未知子键 `{key}`（只准 driveDb / ceilingDb / kneeDb / mix / oversample）"
                )));
            }
        }
    }
    Ok(params)
}

fn take_value(
    name: &'static str,
    inline: Option<String>,
    args: &[String],
    cursor: &mut usize,
) -> Result<String, ParseError> {
    if let Some(value) = inline {
        if value.is_empty() {
            return Err(ParseError::MissingValue(name));
        }
        *cursor += 1;
        return Ok(value);
    }
    let value = some_or_return!(args.get(*cursor + 1), Err(ParseError::MissingValue(name)));
    if value.starts_with("--") {
        return Err(ParseError::MissingValue(name));
    }
    *cursor += 2;
    Ok(value.clone())
}

/// 只能给一次的开关。
fn set_once(
    slot: &mut Option<PathBuf>,
    name: &'static str,
    value: PathBuf,
) -> Result<(), ParseError> {
    if slot.is_some() {
        return Err(ParseError::DuplicateOption(name));
    }
    *slot = Some(value);
    Ok(())
}

/// 启动路由（line/startup-chooser，见 [`Options::startup_route`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupRoute {
    /// 先出启动工程选择器（无 `--open` 的窗口启动）。
    Chooser,
    /// 直进工程（给了 `--open`，或根本不开窗口）。
    Direct,
}

/// 当前工程**从哪里来**（报告里必须能说清，见模块文档）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSource {
    /// 来自磁盘上的一个文档。
    File {
        /// 调用方给的路径（原样回显）。
        path: PathBuf,
        /// 实际读入的字节数。
        bytes: u64,
    },
    /// 来自内置样本（**没有**读任何文件）。
    Sample(Sample),
}

impl ProjectSource {
    /// 第一行报告：文件形态给 `opened: …`，样本形态给 `project-source: …`。
    #[must_use]
    pub fn report_line(&self) -> String {
        match self {
            Self::File { path, bytes } => format!(
                "opened: path={} bytes={bytes} format={DOCUMENT_FORMAT}",
                path.display()
            ),
            Self::Sample(sample) => format!(
                "project-source: sample={} ({}; 未给 --open ⇒ 未读任何文件)",
                sample.name(),
                sample.origin_label()
            ),
        }
    }

    /// `saved:` 行里的 `from=` 取值（自由文本，取到行尾）。
    #[must_use]
    pub fn save_origin(&self) -> String {
        match self {
            Self::File { path, .. } => {
                format!("{} (format={DOCUMENT_FORMAT})", path.display())
            }
            Self::Sample(sample) => {
                format!(
                    "sample={} ({}, 不是从文件打开的)",
                    sample.name(),
                    sample.origin_label()
                )
            }
        }
    }

    /// 界面上的"保存"该写回哪个文件（`ROAD-M4-008` 选项 (a) 的保存 UI 入口）。
    #[must_use]
    pub fn save_target(&self) -> Option<PathBuf> {
        match self {
            Self::File { path, .. } => Some(path.clone()),
            Self::Sample(_) => None,
        }
    }
}

/// 当前工程 + 它的来源。
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// 全保真的归档（`--save-as` 用它 ⇒ 资产池与 `history.dag` 不会静默丢失）。
    pub archive: ProjectArchive,
    /// 来源（文件 / 样本）。
    pub source: ProjectSource,
}

/// 从已装载归档开一条 CLI 撤销会话：沿用归档的 `history.dag`，让本次编辑成为新提交。
fn open_cli_undo_session(
    loaded: &mut Loaded,
    label: &str,
) -> Result<(crate::undo::SharedProject, crate::undo::UndoSession), String> {
    let now = crate::host::now_ms();
    let project = crate::undo::SharedProject::new(std::mem::take(&mut loaded.archive.project));
    let session = crate::undo::session_from_archive(
        label,
        project.clone(),
        &loaded.archive.history_dag,
        now,
    )?;
    Ok((project, session))
}

/// 把 CLI 编辑后的工程与提交图谱写回归档（保存前 `history.dag` 不再停留在旧字节）。
fn store_cli_undo_result(
    loaded: &mut Loaded,
    project: &crate::undo::SharedProject,
    graph: &yeban_model::CommitGraph,
) {
    loaded.archive.project = std::mem::take(&mut *project.borrow_mut());
    loaded.archive.history_dag = yeban_model::encode_history_dag(graph);
}

impl Loaded {
    /// ⭐ **相对 SFZ 路径的工程目录根**（任务单 `#168`）：`--open` 那个文件的父目录。
    #[must_use]
    pub fn project_dir(&self) -> Option<PathBuf> {
        match &self.source {
            ProjectSource::File { path, .. } => path.parent().map(Path::to_path_buf),
            ProjectSource::Sample(_) => None,
        }
    }

    /// 撤销会话的**来源标签**（进 `history.dag` 的提交出处，也是那句"谁的 `history.dag`
    #[must_use]
    pub fn undo_source(&self) -> String {
        match &self.source {
            ProjectSource::File { path, .. } => path.display().to_string(),
            ProjectSource::Sample(sample) => format!("sample:{}", sample.name()),
        }
    }
}

/// 命令行的失败（每一种都带**精确**原因与退出码）。
#[derive(Debug)]
pub enum CliError {
    /// `--open` 失败。
    Open {
        /// 调用方给的路径。
        path: PathBuf,
        /// 容器 / I/O 层的原样裁决。
        source: OpenError,
    },
    /// 工程无法投影成界面状态（只有需要投影的命令会撞上）。
    Projection {
        /// `bridge` 的裁决。
        source: BridgeError,
    },
    /// 界面路径失败：无法创建窗口 / 事件循环异常。
    Ui {
        /// 精确原因（原样带着 Slint 的错误文本）。
        detail: String,
    },
    /// `--save-as` 失败。
    Save {
        /// 目标路径。
        path: PathBuf,
        /// 落盘 / 容器层的原样裁决。
        source: SaveError,
    },
    /// `--save-as` 的目标已经存在（且不是当前打开的同一文件）⇒ 拒绝覆盖。
    SaveAsTargetExists {
        /// 已存在的目标路径。
        path: PathBuf,
    },
    /// `--save-as` **已提交**但目录项未确认持久化（T-FIX-324）。
    SaveCommittedNotDurable {
        /// 目标路径。
        path: PathBuf,
        /// 要上 stdout 的全部行（已算好的批处理行 + `saved:` 行 + 警告行）。
        lines: Vec<String>,
        /// 持久化警告文案（说清"文件已替换，但目录项未确认持久化"）。
        detail: String,
    },
    /// 任一**导出**已提交但目录项未确认持久化（T-FIX-691）。
    ExportCommittedNotDurable {
        /// 第一条带警告的导出的目标路径（`.mid` / `.als` / `.logicx` 目录 /
        path: PathBuf,
        /// 要上 stdout 的全部行（已算好的批处理行 + 各导出的回执行 + 警告行）。
        lines: Vec<String>,
        /// 第一条持久化警告文案（说清"文件已替换，但目录项未确认持久化"）。
        detail: String,
    },
    /// `--export-elements` 失败。
    Export {
        /// 目标路径。
        path: PathBuf,
        /// 落盘层的原样裁决。
        source: SaveError,
    },
    /// `--midi-in` 失败（无端口 / 歧义 / 宿主不可用 / 未启用 feature）。
    MidiIn {
        /// `midi-in` 层的原样裁决。
        source: crate::midi_in::MidiInError,
    },
    /// `--midi-in-write-notes` / `--midi-in-render` 失败（没有音符 / 没有目标音轨 /
    MidiNotes {
        /// `midi_notes` 层的原样裁决。
        source: crate::midi_notes::MidiNoteError,
    },
    /// `--record-wav` 失败（抽干 I/O / WAV 写出被拒 / 参数非法）。
    Record {
        /// 目标路径。
        path: PathBuf,
        /// 录音层的原样裁决。
        source: crate::record_wav::RecordError,
    },
    /// 用法错误（带说明）。
    Usage(String),
    /// `--sfz` 失败（读文件 / SFZ 文本非法）。
    Sfz {
        /// SFZ 文件路径。
        path: PathBuf,
        /// 装载层的原样裁决。
        source: crate::sfz_load::SfzLoadError,
    },
    /// ⭐ 任务单 `#210`：`--track-sampler` 失败（没有展示轨 / 路径不是 UTF-8 /
    TrackSampler {
        /// 调用方给的 SFZ 路径。
        path: PathBuf,
        /// 拒绝 / 失败原因（逐字）。
        reason: String,
    },
    /// `--import-midi` 失败（读文件 / 解析 / 没有目标 / 提交被拒）。
    ImportMidi {
        /// 源文件路径。
        path: PathBuf,
        /// 导入层的原样裁决（含 `yeban-midi` 解析器的拒绝原因）。
        source: crate::import_midi::MidiImportError,
    },
    /// `--import-musicxml` 失败（读文件 / 解析 / 没有目标 / 提交被拒）。
    ImportMusicxml {
        /// 源文件路径。
        path: PathBuf,
        /// 导入层的原样裁决（含 `yeban-midi` 解析器的拒绝原因）。
        source: crate::import_musicxml::MusicXmlImportError,
    },
    /// `--import-audio` 失败（读文件 / 超上限 / 解码 / 提交被拒）。
    ImportAudio {
        /// 源文件路径。
        path: PathBuf,
        /// 导入层的原样裁决（含 `yeban-render` WAV 读取器的拒绝原因）。
        source: crate::import_audio::AudioImportError,
    },
    /// `--export-midi` 失败（投影 / 编码 / 落盘）。
    ExportMidi {
        /// 目标路径。
        path: PathBuf,
        /// 导出层的原样裁决（含 `yeban-render` 编码器的拒绝原因）。
        source: MidiExportError,
    },
    /// `--export-musicxml` 失败（写出 / 落盘）。
    ExportMusicxml {
        /// 目标路径。
        path: PathBuf,
        /// 导出层的原样裁决。
        source: crate::export_musicxml::MusicXmlExportError,
    },
    /// `--export-wav` 失败（渲染 / 量化 / 落盘）。
    ExportWav {
        /// 目标路径。
        path: PathBuf,
        /// 导出层的原样裁决（含 `yeban-render` 渲染器与 WAV 写出器的拒绝原因）。
        source: crate::export_wav::WavExportError,
    },
    /// `--export-song-overview` 失败（采样器读不到 / 渲染失败 / 落盘失败）。
    SongOverviewExport {
        /// 目标路径。
        path: PathBuf,
        /// 稳定错误码（`RENDER_FAILED` / `IO_ERROR` 等）。
        code: &'static str,
        /// 人话原因（provider 的原文，逐字带出去）。
        reason: String,
    },
    /// `--edit-samples` 失败（输入读不到 / 没有可用采样 / 写入失败 / SFZ 解析失败）。
    SampleEdit {
        /// 输入路径（目录或 `.sfz` 文件）。
        path: PathBuf,
        /// 稳定错误码（`INPUT_UNREADABLE` / `NO_SAMPLES` / `OUTPUT_FAILED` /
        code: &'static str,
        /// 人话原因（逐字带出去）。
        reason: String,
    },
    /// `--slice-audio` 失败（输入不是音频 / 超门 / 切点非法 / 变形失败 / 落盘失败）。
    SliceAudio {
        /// 输入路径。
        path: PathBuf,
        /// 稳定错误码。
        code: &'static str,
        /// 人话原因（`AudioSlicerError` 的原文，逐字带出去）。
        reason: String,
    },
    /// `--export-lyrics` 失败（LRC 文本算不出来 / 落盘失败）。
    LyricsExport {
        /// 目标路径。
        path: PathBuf,
        /// 导出层的原样裁决。
        reason: String,
    },
    /// `--export-als` 失败（映射 / Gzip 封装 / 落盘）。
    ExportAls {
        /// 目标路径。
        path: PathBuf,
        /// 导出层的原样裁决（含 `yeban-render` 的 `als` 导出器的拒绝原因）。
        source: AlsExportError,
    },
    /// `--export-logic` 失败（bundle 目录 / 原子落盘）。
    ExportLogic {
        /// 目标 bundle 目录。
        path: PathBuf,
        /// 导出层的原样裁决。
        source: LogicExportError,
    },
    /// `--inspect-logic` 失败（读目录 / 读 demo / 解析 demo，`#143`）。
    InspectLogic {
        /// 被扫的 demo 目录。
        path: PathBuf,
        /// 读取/解析层的原样文案。
        source: String,
    },
    /// `--export-als` 被送进了**没有**编译 `experimental-als-export` 的 [`run_batch`]。
    AlsNotCompiled,
    /// `--export-logic` 被送进了**没有**编译 `experimental-logic-export` 的 [`run_batch`]。
    LogicNotCompiled,
    /// `--export-song-overview` 被送进了**没有**编译 `in-process-mcp` 的 [`run_batch`]。
    SongOverviewNotCompiled,
    /// `--apply-ops` 被送进了**没有**编译 `in-process-mcp` 的 [`run_batch`]。
    ApplyOpsNotCompiled,
    /// `--export-stems` 被送进了**没有**编译 `in-process-mcp` 的 [`run_batch`]。
    ExportStemsNotCompiled,
    /// `--apply-ops` 失败（读文件 / 解析 / 编译 / 提交被拒）。
    ApplyOps {
        /// ops 文件路径。
        path: PathBuf,
        /// 稳定错误码（`INVALID_PARAMETER_RANGE` / `CONFLICT` / `IO_ERROR` 等）。
        code: &'static str,
        /// 人话原因（领域 `Fault` 的原文，逐字带出去）。
        reason: String,
    },
    /// `--export-stems` 失败（路径不是目录 / 目标已存在 / 渲染失败 / 落盘失败）。
    ExportStems {
        /// 输出目录。
        path: PathBuf,
        /// 稳定错误码（`INVALID_PARAMETER_RANGE` / `RENDER_FAILED` / `IO_ERROR` 等）。
        code: &'static str,
        /// 人话原因（领域 `Fault` 的原文，逐字带出去）。
        reason: String,
    },
    /// `--headless-idle` 被送进了**零 Slint 依赖**的 [`run_batch`]。
    HeadlessIdleNotBatch,
    /// `--enable-mcp-http` 被送进了 [`run_batch`]（`[ROAD-M4-001]`）。
    McpHttpNotBatch,
    /// `--enable-ui-mcp-http` 被送进了 [`run_batch`]。
    UiMcpHttpNotBatch,
}

impl CliError {
    /// 这一档失败的退出码（`--help` 里对用户逐条写明）。
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Projection { .. }
            | Self::Ui { .. }
            | Self::HeadlessIdleNotBatch
            | Self::UiMcpHttpNotBatch
            | Self::McpHttpNotBatch => EXIT_UI,
            Self::AlsNotCompiled => EXIT_USAGE,
            Self::LogicNotCompiled => EXIT_USAGE,
            Self::SongOverviewNotCompiled => EXIT_USAGE,
            Self::ApplyOpsNotCompiled => EXIT_USAGE,
            Self::ExportStemsNotCompiled => EXIT_USAGE,
            Self::InspectLogic { .. } => EXIT_OPEN,
            Self::Open { .. }
            | Self::ImportMidi { .. }
            | Self::ImportMusicxml { .. }
            | Self::ImportAudio { .. }
            | Self::Sfz { .. }
            | Self::TrackSampler { .. }
            | Self::ApplyOps { .. }
            | Self::MidiIn { .. } => EXIT_OPEN,
            Self::MidiNotes { source } => source.exit_code(),
            Self::Usage(_) => EXIT_USAGE,
            Self::Save { .. }
            | Self::SaveAsTargetExists { .. }
            | Self::SaveCommittedNotDurable { .. } => EXIT_SAVE,
            Self::Record { .. } => EXIT_EXPORT,
            Self::Export { .. }
            | Self::ExportMidi { .. }
            | Self::ExportMusicxml { .. }
            | Self::ExportWav { .. }
            | Self::SongOverviewExport { .. }
            | Self::ExportStems { .. }
            | Self::SampleEdit { .. }
            | Self::SliceAudio { .. }
            | Self::LyricsExport { .. }
            | Self::ExportAls { .. }
            | Self::ExportCommittedNotDurable { .. }
            | Self::ExportLogic { .. } => EXIT_EXPORT,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // T-FIX-2020576：错误模板是中文源串 msgid，呈现随界面语言查词表，
        // 不再出现「导出 WAV 到 … 失败: <已本地化正文>」的中英混排。
        match self {
            Self::MidiIn { source } => {
                formatter.write_str(&crate::trf!("--midi-in 失败: {}", source))
            }
            Self::MidiNotes { source } => {
                formatter.write_str(&crate::trf!("--midi-in 音符路径失败: {}", source))
            }
            Self::Open { path, source } => formatter
                .write_str(&crate::trf!("打开 `{}` 失败: {}", path.display(), source)),
            Self::Projection { source } => formatter.write_str(&crate::trf!(
                "工程投影失败 ({}) —— 界面无法由此工程驱动",
                source
            )),
            Self::Ui { detail } => write!(formatter, "{detail}"),
            Self::Save { path, source } => formatter
                .write_str(&crate::trf!("保存到 `{}` 失败: {}", path.display(), source)),
            Self::SaveAsTargetExists { path } => formatter.write_str(&crate::trf!(
                "另存为的目标已存在 `{}` ⇒ 拒绝覆盖（与 MCP saveAs 同口径；换一个新路径，或先打开它再保存）",
                path.display()
            )),
            Self::SaveCommittedNotDurable { path, detail, .. } => formatter.write_str(
                &crate::trf!(
                    "保存到 `{}` 已提交，但目录项未确认持久化: {} (committed=true durability=warning)",
                    path.display(),
                    detail
                ),
            ),
            Self::ExportCommittedNotDurable { path, detail, .. } => formatter.write_str(
                &crate::trf!(
                    "导出到 `{}` 已提交，但目录项未确认持久化: {} (committed=true durability=warning)",
                    path.display(),
                    detail
                ),
            ),
            Self::Export { path, source } => formatter.write_str(&crate::trf!(
                "导出元素清单到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::Record { path, source } => formatter
                .write_str(&crate::trf!("录音到 `{}` 失败: {}", path.display(), source)),
            Self::Usage(reason) => {
                formatter.write_str(&crate::trf!("用法错误: {}", reason))
            }
            Self::Sfz { path, source } => formatter
                .write_str(&crate::trf!("装载 SFZ `{}` 失败: {}", path.display(), source)),
            Self::TrackSampler { path, reason } => formatter
                .write_str(&crate::trf!("把 `{}` 装到音轨失败: {}", path.display(), reason)),
            Self::ImportMidi { path, source } => formatter.write_str(&crate::trf!(
                "从 `{}` 导入 MIDI 失败: {} · 下一步：{}",
                path.display(),
                source,
                source.next_action()
            )),
            Self::ImportMusicxml { path, source } => formatter.write_str(&crate::trf!(
                "从 `{}` 导入 MusicXML 失败: {} · 下一步：{}",
                path.display(),
                source,
                source.next_action()
            )),
            Self::ImportAudio { path, source } => formatter.write_str(&crate::trf!(
                "从 `{}` 导入音频失败: {} · 下一步：{}",
                path.display(),
                source,
                source.next_action()
            )),
            Self::ExportMidi { path, source } => formatter.write_str(&crate::trf!(
                "导出 MIDI 到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::ExportMusicxml { path, source } => formatter.write_str(&crate::trf!(
                "导出 MusicXML 到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::ExportWav { path, source } => formatter.write_str(&crate::trf!(
                "导出 WAV 到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::ExportAls { path, source } => formatter.write_str(&crate::trf!(
                "导出 .als 到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::ExportLogic { path, source } => formatter.write_str(&crate::trf!(
                "导出 .logicx 到 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::SongOverviewExport { path, code, reason } => formatter.write_str(
                &crate::trf!("导出总览图到 `{}` 失败 [{}]: {}", path.display(), code, reason),
            ),
            Self::SampleEdit { path, code, reason } => formatter.write_str(&crate::trf!(
                "编辑采样 `{}` 失败 [{}]: {}",
                path.display(),
                code,
                reason
            )),
            Self::SliceAudio { path, code, reason } => formatter.write_str(&crate::trf!(
                "切片 `{}` 失败 [{}]: {}",
                path.display(),
                code,
                reason
            )),
            Self::LyricsExport { path, reason } => formatter
                .write_str(&crate::trf!("导出 LRC 到 `{}` 失败: {}", path.display(), reason)),
            Self::InspectLogic { path, source } => formatter.write_str(&crate::trf!(
                "只读扫描 demo 目录 `{}` 失败: {}",
                path.display(),
                source
            )),
            Self::AlsNotCompiled => formatter.write_str(&crate::trf!(
                "`{}` 需要本次构建带 `--features {}` (默认构建里那条导出路径不存在; parse() 与 run_batch() 都会拒绝, 绝不静默忽略)",
                ALS_EXPORT_SWITCH,
                ALS_EXPORT_FEATURE
            )),
            Self::LogicNotCompiled => formatter.write_str(&crate::trf!(
                "`{}` 需要本次构建带 `--features {}` (默认构建里那条导出路径不存在; parse() 与 run_batch() 都会拒绝, 绝不静默忽略)",
                LOGIC_EXPORT_SWITCH,
                LOGIC_EXPORT_FEATURE
            )),
            Self::SongOverviewNotCompiled => formatter.write_str(&crate::trf!(
                "{} 需要本次构建带 `--features {}` (§8.2 的 structs 与取整函数住在 yeban-mcp; 默认构建里那条依赖边不存在 ⇒ parse() 与 run_batch() 都会拒绝, 绝不静默忽略)",
                SONG_OVERVIEW_SWITCH,
                SONG_OVERVIEW_FEATURE
            )),
            Self::ApplyOpsNotCompiled => formatter.write_str(&crate::trf!(
                "{} 需要本次构建带 `--features {}` (执行管线 `parse_ops` / `compile` / `UndoPort` 提交住在 yeban-mcp; 默认构建里那条依赖边不存在 ⇒ parse() 与 run_batch() 都会拒绝, 绝不静默忽略)",
                APPLY_OPS_SWITCH,
                APPLY_OPS_FEATURE
            )),
            Self::ExportStemsNotCompiled => formatter.write_str(&crate::trf!(
                "{} 需要本次构建带 `--features {}` (渲染与落盘 `stems::export` / `stems::write` 住在 yeban-mcp; 默认构建里那条依赖边不存在 ⇒ parse() 与 run_batch() 都会拒绝, 绝不静默忽略)",
                EXPORT_STEMS_SWITCH,
                EXPORT_STEMS_FEATURE
            )),
            Self::ApplyOps { path, code, reason } => formatter.write_str(&crate::trf!(
                "批量编辑 `{}` 失败 [{}]: {}",
                path.display(),
                code,
                reason
            )),
            Self::ExportStems { path, code, reason } => formatter.write_str(&crate::trf!(
                "导出分轨到 `{}` 失败 [{}]: {}",
                path.display(),
                code,
                reason
            )),
            Self::HeadlessIdleNotBatch => formatter.write_str(&crate::tr!(
                "`--headless-idle` 不能走 run_batch: 那条路径零 Slint 依赖, 一个控件树对象都不构造 ⇒ 读数会假绿; 正确入口是 crate::headless_idle::run"
            )),
            Self::McpHttpNotBatch => formatter.write_str(&crate::trf!(
                "`{}` 不能走 run_batch: 那条路径是一次性命令 (跑完就退出), 而控制面要挂在**正在跑的** GUI 进程里 (形态 A) ⇒ 挂上去只会刚绑好就拆掉",
                MCP_HTTP_SWITCH
            )),
            Self::UiMcpHttpNotBatch => formatter.write_str(&crate::trf!(
                "`{}` 不能走 run_batch: 那条路径零 Slint 依赖, 一个控件树对象都不构造, 而 ui/* 的全部内容都长在那棵树上面 ⇒ 正确入口是 crate::ui_mcp_serve::run",
                UI_MCP_HTTP_SWITCH
            )),
        }
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open { source, .. } => Some(source),
            Self::ImportMidi { source, .. } => Some(source),
            Self::ImportMusicxml { source, .. } => Some(source),
            Self::ImportAudio { source, .. } => Some(source),
            Self::Sfz { source, .. } => Some(source),
            Self::MidiIn { source } => Some(source),
            Self::MidiNotes { source } => Some(source),
            Self::Record { source, .. } => Some(source),
            Self::Projection { source } => Some(source),
            Self::Save { source, .. } | Self::Export { source, .. } => Some(source),
            Self::ExportMidi { source, .. } => Some(source),
            Self::ExportMusicxml { source, .. } => Some(source),
            Self::ExportWav { source, .. } => Some(source),
            Self::ExportAls { source, .. } => Some(source),
            Self::ExportLogic { source, .. } => Some(source),
            Self::Usage(_)
            | Self::Ui { .. }
            | Self::SaveAsTargetExists { .. }
            | Self::SaveCommittedNotDurable { .. }
            | Self::ExportCommittedNotDurable { .. }
            | Self::HeadlessIdleNotBatch
            | Self::UiMcpHttpNotBatch
            | Self::McpHttpNotBatch
            | Self::AlsNotCompiled
            | Self::TrackSampler { .. }
            | Self::ApplyOps { .. }
            | Self::ExportStems { .. }
            | Self::ApplyOpsNotCompiled
            | Self::ExportStemsNotCompiled
            | Self::SongOverviewExport { .. }
            | Self::SampleEdit { .. }
            | Self::SliceAudio { .. }
            | Self::LyricsExport { .. }
            | Self::SongOverviewNotCompiled
            | Self::LogicNotCompiled
            | Self::InspectLogic { .. } => None,
        }
    }
}

/// 取出当前工程：`--open` 的文件，或 `--project-sample` 选中的内置样本。
pub fn load_project(options: &Options) -> Result<Loaded, CliError> {
    load_project_with_clock(options, yeban_model::project::now_unix_ms)
}

/// [`load_project`] 的**可注入时钟**形态（判据用）：样本分支把 `clock` 读**恰好一次**，
pub fn load_project_with_clock(
    options: &Options,
    clock: impl FnOnce() -> u64,
) -> Result<Loaded, CliError> {
    match options.open.as_ref() {
        Some(path) => {
            let opened: OpenedProject = open_project_document_file(
                path,
                &ProjectOpenOptions {
                    strict_missing_assets: true,
                    strict_preset_references: true,
                    ..ProjectOpenOptions::default()
                },
            )
            .map_err(|source| CliError::Open {
                path: path.clone(),
                source,
            })?;
            Ok(Loaded {
                archive: opened.archive,
                source: ProjectSource::File {
                    path: path.clone(),
                    bytes: opened.file_bytes,
                },
            })
        }
        None => {
            let mut project = options.sample.project();
            project.record_creation_time(clock());
            Ok(Loaded {
                archive: ProjectArchive {
                    project,
                    history_dag: Vec::new(),
                    proposals: None,
                    assets: options.sample.assets(),
                    embedded_presets: Vec::new(),
                    load_notes: Vec::new(),
                },
                source: ProjectSource::Sample(options.sample),
            })
        }
    }
}

/// 把工程投影成界面状态（**唯一**的投影入口，界面路径与判据共用）。
pub fn project_view(project: &YebanProjectV1) -> Result<ViewState, CliError> {
    ViewState::from_project(project).map_err(|source| CliError::Projection { source })
}

/// 工程侧的只读事实（**从模型结构直接数出来的**，不经过界面投影）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCounts {
    /// `project.tracks` 条目数（**含**主总线）。
    pub tracks: usize,
    /// 主总线轨道是否存在（0 / 1）。
    pub master_track: usize,
    /// 场景数。
    pub scenes: usize,
    /// 段落数。
    pub sections: usize,
    /// 片段池条目数。
    pub clips: usize,
    /// MIDI 音符数（按音符身份去重 —— 与界面投影**同一口径**）。
    pub midi_notes: usize,
    /// 工程资产索引条目数（`project.assets`）。
    pub assets_indexed: usize,
    /// 归档里实际存在的资产字节对象数（`assets/{sha256}`）。
    pub asset_blobs: usize,
    /// `history.dag` 的字节数。
    pub history_bytes: usize,
}

/// 数出工程侧的只读事实（见 [`ProjectCounts`]）。
#[must_use]
pub fn project_counts(loaded: &Loaded) -> ProjectCounts {
    let project = &loaded.archive.project;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in project.clip_pool.values() {
        let notes = some_or_continue!(entry.content.notes());
        for note in notes.values() {
            seen.insert(note.id.to_canonical_string());
        }
    }
    ProjectCounts {
        tracks: project.tracks.len(),
        master_track: usize::from(project.tracks.contains_key(&project.master_bus_track_id)),
        scenes: project.scenes.len(),
        sections: project.sections.len(),
        clips: project.clip_pool.len(),
        midi_notes: seen.len(),
        assets_indexed: project.assets.len(),
        asset_blobs: loaded.archive.assets.len(),
        history_bytes: loaded.archive.history_dag.len(),
    }
}

/// 当前工程的报告行（第一行说来源，后面两行说事实）。
#[must_use]
pub fn project_report(loaded: &Loaded) -> Vec<String> {
    let counts = project_counts(loaded);
    let project = &loaded.archive.project;
    vec![
        loaded.source.report_line(),
        format!(
            "project: id={} bpm={:.2} ts={}/{} title={} author={}",
            project.id.to_canonical_string(),
            project.bpm,
            project.time_signature.numerator,
            project.time_signature.denominator,
            quoted(&project.title),
            quoted(&project.author),
        ),
        format!(
            "project-counts: tracks-all={} master-track={} scenes={} sections={} clips-pool={} \
             midi-notes={} assets-indexed={} asset-blobs={} history-bytes={}",
            counts.tracks,
            counts.master_track,
            counts.scenes,
            counts.sections,
            counts.clips,
            counts.midi_notes,
            counts.assets_indexed,
            counts.asset_blobs,
            counts.history_bytes,
        ),
    ]
}

/// `--debug` 时的装载逐项明细（[`project_report`] 的细节档位，T-FIX-70）：
#[must_use]
pub fn project_debug_report(loaded: &Loaded) -> Vec<String> {
    let project = &loaded.archive.project;
    let mut lines = vec![format!(
        "[debug] 装载明细: 采样率={} Hz 块长={} 帧 轨数={}",
        project.audio_config.sample_rate.hz(),
        project.audio_config.block_size.frames(),
        project.tracks.len(),
    )];
    for (index, track) in project.tracks.values().enumerate() {
        lines.push(format!(
            "[debug] 轨[{index}]: id={} name={} kind={:?} volume_db={:.2} pan={:.2} \
             mute={} solo={} sampler={}",
            track.id.to_canonical_string(),
            quoted(&track.name),
            track.kind,
            track.volume_db,
            track.pan,
            track.mute,
            track.solo,
            match &track.sampler {
                Some(binding) => binding.path.as_str(),
                None => "none",
            },
        ));
    }
    lines
}

/// 界面投影侧的读数（`view-counts:` 一行）。
#[must_use]
pub fn view_report(view: &ViewState) -> Vec<String> {
    let registry = ElementRegistry::from_view(view);
    vec![format!(
        "view-counts: tracks={} master={} clips={} notes={} sections={} scenes={} \
         elements={} dynamic-regions={}",
        view.tracks.len(),
        usize::from(view.master.is_some()),
        view.clips.len(),
        view.notes.len(),
        view.sections.len(),
        view.scenes.len(),
        registry.len(),
        registry.dynamic_regions().count(),
    )]
}

/// `--headless-idle` 的**见证读数**（由 Slint 侧测出，格式留在这里 —— 与其它报告行同源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleWitness {
    /// 平台被要求创建窗口适配器的次数（应当恰好 1）。
    pub windows_created: usize,
    /// 窗口物理宽度。
    pub width: u32,
    /// 窗口物理高度。
    pub height: u32,
    /// 本次是否真的发生了重绘（`draw_if_needed` 的返回值）。
    pub rendered: bool,
    /// 逐行光栅化回调被调用的行数（应当等于 `height`）。
    pub lines: u64,
    /// 光栅化后非黑（RGB 非全零）的像素数。
    pub non_black_pixels: u64,
    /// 出现过的不同颜色数（> 1 ⇒ 不是一块纯色，说明真的画了多个图元）。
    pub distinct_colors: usize,
    /// 投影侧的元素数（与 `view-counts:` 的 `elements=` 同一份注册表）。
    pub elements: usize,
}

impl IdleWitness {
    /// 是否是**非平凡**的见证：窗口恰好一个、尺寸非零、真的光栅化出非黑像素。
    #[must_use]
    pub fn is_non_trivial(&self) -> bool {
        self.windows_created == 1
            && self.width > 0
            && self.height > 0
            && self.rendered
            && self.lines == u64::from(self.height)
            && self.non_black_pixels > 0
    }

    /// 非黑像素占全窗口的**千分比**（整数，避免浮点格式漂移）。
    #[must_use]
    pub fn non_black_permille(&self) -> u64 {
        let total = u64::from(self.width) * u64::from(self.height);
        if total == 0 {
            return 0;
        }
        self.non_black_pixels.saturating_mul(1000) / total
    }
}

/// 见证行（`headless-idle-witness:`）—— 一行 `key=value`，机器可读。
#[must_use]
pub fn idle_witness_line(witness: &IdleWitness) -> String {
    format!(
        "headless-idle-witness: windows-created={} size={}x{} rendered={} lines={} \
         non-black-pixels={} non-black-permille={} distinct-colors={} elements={}",
        witness.windows_created,
        witness.width,
        witness.height,
        witness.rendered,
        witness.lines,
        witness.non_black_pixels,
        witness.non_black_permille(),
        witness.distinct_colors,
        witness.elements,
    )
}

/// `--headless-idle` 的空闲读数（`headless-idle-idle:` 一行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleReport {
    /// 请求的空闲秒数。
    pub seconds: u32,
    /// 实测的空闲墙钟毫秒数。
    pub elapsed_ms: u128,
    /// 空闲期间睡过的 tick 数。
    pub ticks: u64,
}

/// 空闲行（`headless-idle-idle:`）。
#[must_use]
pub fn idle_report_line(report: &IdleReport) -> String {
    format!(
        "headless-idle-idle: seconds={} elapsed-ms={} ticks={}",
        report.seconds, report.elapsed_ms, report.ticks
    )
}

/// 把一行文本转成"引号包裹 + 最小转义"的形式（见 [`project_report`] 的格式说明）。
#[must_use]
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if other.is_control() => {
                out.push_str(&format!("\\u{{{:x}}}", u32::from(other)));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// 快捷键表里"这一行还没有可作用的实现"的标记。
pub const UNIMPLEMENTED_MARKER: &str = "(未实现)";

/// T-FIX-983：缩放键位的**唯一写法来源**。三处（Help 快捷键表、编排区缩放胶囊
pub const ZOOM_IN_KEYS: &str = "= / Cmd/Ctrl+=";
/// 缩小键（与 [`ZOOM_IN_KEYS`] 同口径）。
pub const ZOOM_OUT_KEYS: &str = "- / Cmd/Ctrl+-";
/// 全曲总览键（仅 Shift 组合）。
pub const ZOOM_FIT_KEYS: &str = "Shift+Z";

/// 快捷键表的一行：规范写法 + 领域动作 + 物理键 + 修饰位 + **本版本是否已有落地**。
pub struct ShortcutRow {
    /// 规范 §7.1 表格里的写法（**不含** [`UNIMPLEMENTED_MARKER`]）。
    pub label: &'static str,
    /// [`ShortcutRow::label`] 声称的那个领域动作。
    pub action: Action,
    /// 绑定用的物理键。
    pub key: PhysicalKey,
    /// 绑定用的修饰位。
    pub modifiers: Modifiers,
    /// 本版本是否已有可作用的实现（宿主会不会消费这一键）。
    pub implemented: bool,
}

/// 规范 §7.1 的核心快捷键表, 用于 `--print-shortcuts`。
macro_rules! sc {
    ($l:expr, $a:expr, $k:expr, $m:expr, $imp:expr) => {
        ShortcutRow {
            label: $l,
            action: $a,
            key: $k,
            modifiers: $m,
            implemented: $imp,
        }
    };
}

#[rustfmt::skip]
const SHORTCUTS: [ShortcutRow; 86] = [
    sc!("Space → 播放/暂停", Action::PlayPause, PhysicalKey::Space, Modifiers::none(), true),
    sc!("Shift+Space → 与 Space 相同（播放/暂停）", Action::ResumeFromCursor, PhysicalKey::Space, Modifiers::shift(), true),
    sc!("Tab → 视图切换 (仅画布聚焦)", Action::ToggleView, PhysicalKey::Tab, Modifiers::none(), true),
    sc!("Cmd/Ctrl+T → 在播放头处切分选中的片段", Action::SplitAtPlayhead, PhysicalKey::KeyT, Modifiers::command_key(), true),
    sc!("X → 混音控制台开/关", Action::ToggleMixer, PhysicalKey::KeyX, Modifiers::none(), true),
    sc!("Cmd/Ctrl+Shift+B → 打开/关闭统一浏览器（全部/音色/效果/采样）", Action::ToggleBrowser, PhysicalKey::KeyB, Modifiers::command_shift(), true),
    sc!("E → 编辑器视图切换", Action::ToggleEditor, PhysicalKey::KeyE, Modifiers::none(), true),
    sc!("P → 钢琴卷帘开/关", Action::ToggleEditor, PhysicalKey::KeyP, Modifiers::none(), true),
    sc!("C → 循环播放开关", Action::ToggleCycle, PhysicalKey::KeyC, Modifiers::none(), true),
    sc!("Enter → 回到起点", Action::GoToBeginning, PhysicalKey::Enter, Modifiers::none(), true),
    sc!("Escape → 取消", Action::Cancel, PhysicalKey::Escape, Modifiers::none(), true),
    sc!("Cmd/Ctrl+Shift+A → 自动化泳道显示/隐藏", Action::ToggleAutomation, PhysicalKey::KeyA, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+A → 全选当前卷帘作用域里的音符", Action::SelectAllNotes, PhysicalKey::KeyA, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+↑ → 音轨垂直缩小", Action::VerticalZoomOut, PhysicalKey::UpArrow, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+↓ → 音轨垂直放大", Action::VerticalZoomIn, PhysicalKey::DownArrow, Modifiers::command_key(), true),
    sc!("= / + / Cmd/Ctrl+= / Cmd/Ctrl++ → 时间轴水平放大", Action::ZoomIn, PhysicalKey::Equal, Modifiers::command_key(), true),
    sc!("- / Cmd/Ctrl+- → 时间轴水平缩小", Action::ZoomOut, PhysicalKey::Minus, Modifiers::command_key(), true),
    sc!("F5 → Session 视图", Action::ShowView(View::Session), PhysicalKey::F5, Modifiers::none(), true),
    sc!("F6 → Arrangement 视图", Action::ShowView(View::Arrangement), PhysicalKey::F6, Modifiers::none(), true),
    sc!("Alt+1 → Session 视图", Action::ShowView(View::Session), PhysicalKey::Digit(1), Modifiers::alt(), true),
    sc!("Alt+2 → Arrangement 视图", Action::ShowView(View::Arrangement), PhysicalKey::Digit(2), Modifiers::alt(), true),
    sc!("F2 → 重命名当前轨道", Action::BeginTrackRename, PhysicalKey::F2, Modifiers::none(), true),
    sc!("Shift+F10 → 轨道右键菜单", Action::OpenTrackContextMenu, PhysicalKey::F10, Modifiers::shift(), true),
    sc!("F3 → 控制台「设备堆叠」", Action::SelectConsoleTab { index: 3 }, PhysicalKey::F3, Modifiers::none(), true),
    sc!("Alt+S → 控制台「设备堆叠」", Action::SelectConsoleTab { index: 3 }, PhysicalKey::KeyS, Modifiers::alt(), true),
    sc!("F7 → 控制台「钢琴卷帘」", Action::SelectConsoleTab { index: 0 }, PhysicalKey::F7, Modifiers::none(), true),
    sc!("F8 → 控制台「混音控制台」", Action::SelectConsoleTab { index: 1 }, PhysicalKey::F8, Modifiers::none(), true),
    sc!("F9 → 控制台「设备机架」", Action::SelectConsoleTab { index: 2 }, PhysicalKey::F9, Modifiers::none(), true),
    sc!("Shift+Tab → 控制台「设备机架」", Action::SelectConsoleTab { index: 2 }, PhysicalKey::Tab, Modifiers::shift(), true),
    sc!("Cmd/Ctrl+Z → 撤销", Action::Undo, PhysicalKey::KeyZ, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+Shift+Z → 重做", Action::Redo, PhysicalKey::KeyZ, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Y → 重做", Action::Redo, PhysicalKey::KeyY, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+Shift+H → 时光机", Action::OpenTimeMachine, PhysicalKey::KeyH, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+K → 打开命令面板", Action::OpenCommandPalette, PhysicalKey::KeyK, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+D → 复制选区（音符右移一格；片段落在原片段结束处）", Action::Duplicate, PhysicalKey::KeyD, Modifiers::command_key(), true),
    sc!("Delete/Backspace → 删除", Action::DeleteSelection, PhysicalKey::Delete, Modifiers::none(), true),
    sc!("B → 箭头/铅笔切换", Action::TogglePencilTool, PhysicalKey::KeyB, Modifiers::none(), true),
    sc!("Cmd/Ctrl+F → 聚焦左栏搜索框", Action::FocusSidebarSearch, PhysicalKey::KeyF, Modifiers::command_key(), true),
    sc!("Z → 选区撑满视口", Action::ZoomToSelection, PhysicalKey::KeyZ, Modifiers::none(), true),
    sc!("Shift+Z → 全曲总览", Action::ZoomToFit, PhysicalKey::KeyZ, Modifiers::shift(), true),
    sc!("Cmd/Ctrl+Alt+M → 控制台最大化/还原", Action::ToggleConsoleMaximize, PhysicalKey::KeyM, Modifiers::command_alt(), true),
    sc!("Cmd/Ctrl+N → 新建空白工程", Action::NewProject, PhysicalKey::KeyN, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+Shift+N → 新建 MIDI 合成器轨", Action::NewTrack, PhysicalKey::KeyN, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Alt+N → 节拍器开关", Action::ToggleMetronome, PhysicalKey::KeyN, Modifiers::command_alt(), true),
    sc!("Cmd/Ctrl+Alt+D → 预备拍：关 / 1 小节 / 2 小节（点击循环）", Action::ToggleCountIn, PhysicalKey::KeyD, Modifiers::command_alt(), true),
    sc!("1 → 选择工具", Action::SelectTool(Tool::Select), PhysicalKey::Digit(1), Modifiers::none(), true),
    sc!("2 → 铅笔工具", Action::SelectTool(Tool::Pencil), PhysicalKey::Digit(2), Modifiers::none(), true),
    sc!("3 → 剪刀工具", Action::SelectTool(Tool::Knife), PhysicalKey::Digit(3), Modifiers::none(), true),
    sc!("4 → 力度工具", Action::SelectTool(Tool::Velocity), PhysicalKey::Digit(4), Modifiers::none(), true),
    sc!("5 → 橡皮擦工具", Action::SelectTool(Tool::Eraser), PhysicalKey::Digit(5), Modifiers::none(), true),
    sc!("← → 选区左移一个网格", Action::NudgeSelection { step: NudgeStep::Grid, direction: -1, }, PhysicalKey::LeftArrow, Modifiers::none(), true),
    sc!("→ → 选区右移一个网格", Action::NudgeSelection { step: NudgeStep::Grid, direction: 1, }, PhysicalKey::RightArrow, Modifiers::none(), true),
    sc!("Alt+← → 选区左移 1 tick", Action::NudgeSelection { step: NudgeStep::Tick, direction: -1, }, PhysicalKey::LeftArrow, Modifiers::alt(), true),
    sc!("Alt+→ → 选区右移 1 tick", Action::NudgeSelection { step: NudgeStep::Tick, direction: 1, }, PhysicalKey::RightArrow, Modifiers::alt(), true),
    sc!("↑ → 选区上移半音", Action::NudgeSelection { step: NudgeStep::Semitone, direction: 1, }, PhysicalKey::UpArrow, Modifiers::none(), true),
    sc!("↓ → 选区下移半音", Action::NudgeSelection { step: NudgeStep::Semitone, direction: -1, }, PhysicalKey::DownArrow, Modifiers::none(), true),
    sc!("Shift+↑ → 选区上移八度", Action::NudgeSelection { step: NudgeStep::Octave, direction: 1, }, PhysicalKey::UpArrow, Modifiers::shift(), true),
    sc!("Shift+↓ → 选区下移八度", Action::NudgeSelection { step: NudgeStep::Octave, direction: -1, }, PhysicalKey::DownArrow, Modifiers::shift(), true),
    sc!("Shift+← → 时值缩短一个网格（选区音符，选区空则选中片段）", Action::ResizeSelectionDuration { direction: -1 }, PhysicalKey::LeftArrow, Modifiers::shift(), true),
    sc!("Shift+→ → 时值延长一个网格（选区音符，选区空则选中片段）", Action::ResizeSelectionDuration { direction: 1 }, PhysicalKey::RightArrow, Modifiers::shift(), true),
    sc!("Cmd/Ctrl+Alt+↑ → 选中轨音量 +1.0 dB", Action::NudgeMixerChannel { param: MixerParam::Volume, direction: 1, }, PhysicalKey::UpArrow, Modifiers::command_alt(), true),
    sc!("Cmd/Ctrl+Alt+↓ → 选中轨音量 -1.0 dB", Action::NudgeMixerChannel { param: MixerParam::Volume, direction: -1, }, PhysicalKey::DownArrow, Modifiers::command_alt(), true),
    sc!("Cmd/Ctrl+Alt+→ → 选中轨声像右 0.1", Action::NudgeMixerChannel { param: MixerParam::Pan, direction: 1, }, PhysicalKey::RightArrow, Modifiers::command_alt(), true),
    sc!("Cmd/Ctrl+Alt+← → 选中轨声像左 0.1", Action::NudgeMixerChannel { param: MixerParam::Pan, direction: -1, }, PhysicalKey::LeftArrow, Modifiers::command_alt(), true),
    sc!("M → 选中轨静音", Action::ToggleTrackMute, PhysicalKey::KeyM, Modifiers::none(), true),
    sc!("S → 选中轨独奏", Action::ToggleTrackSolo, PhysicalKey::KeyS, Modifiers::none(), true),
    sc!("Cmd/Ctrl+M → 选中片段静音", Action::ToggleClipMute, PhysicalKey::KeyM, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+S → 保存工程", Action::SaveProject, PhysicalKey::KeyS, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+Shift+S → 另存为", Action::SaveProjectAs, PhysicalKey::KeyS, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+O → 打开工程", Action::OpenProject, PhysicalKey::KeyO, Modifiers::command_key(), true),
    sc!("R → 录制开/关", Action::ToggleRecord, PhysicalKey::KeyR, Modifiers::none(), true),
    sc!("Cmd/Ctrl+Alt+A → AI 抽屉开/关", Action::ToggleAiDrawer, PhysicalKey::KeyA, Modifiers::command_alt(), true),
    sc!("Alt+↑ → 选上一条轨", Action::SelectTrackBy(-1), PhysicalKey::UpArrow, Modifiers::alt(), true),
    sc!("Alt+↓ → 选下一条轨", Action::SelectTrackBy(1), PhysicalKey::DownArrow, Modifiers::alt(), true),
    sc!("Cmd/Ctrl+Shift+↑ → 选中轨上移一格", Action::MoveSelectedTrackBy(-1), PhysicalKey::UpArrow, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Shift+↓ → 选中轨下移一格", Action::MoveSelectedTrackBy(1), PhysicalKey::DownArrow, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Shift+← → 选中音频片段左移 1 ms", Action::NudgeClipMs { direction: -1, step_ms: MsStep::OneMs, }, PhysicalKey::LeftArrow, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Shift+→ → 选中音频片段右移 1 ms", Action::NudgeClipMs { direction: 1, step_ms: MsStep::OneMs, }, PhysicalKey::RightArrow, Modifiers::command_shift(), true),
    sc!("Cmd/Ctrl+Shift+Alt+← → 选中音频片段左移 0.1 ms", Action::NudgeClipMs { direction: -1, step_ms: MsStep::TenthMs, }, PhysicalKey::LeftArrow, Modifiers::command_shift_alt(), true),
    sc!("Cmd/Ctrl+Shift+Alt+→ → 选中音频片段右移 0.1 ms", Action::NudgeClipMs { direction: 1, step_ms: MsStep::TenthMs, }, PhysicalKey::RightArrow, Modifiers::command_shift_alt(), true),
    sc!("Shift+Enter → 采纳 AI 建议", Action::AcceptAiSuggestion, PhysicalKey::Enter, Modifiers::shift(), true),
    sc!("[ → 试听主线（定死该侧，重复按不变）", Action::AuditionMain, PhysicalKey::BracketLeft, Modifiers::none(), true),
    sc!("] → 试听 AI 提案分支（定死该侧，重复按不变）", Action::AuditionProposal, PhysicalKey::BracketRight, Modifiers::none(), true),
    sc!("Cmd/Ctrl+C → 复制音符、片段或自动化", Action::CopyClipboard, PhysicalKey::KeyC, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+V → 粘贴音符、片段或自动化", Action::PasteClipboard, PhysicalKey::KeyV, Modifiers::command_key(), true),
    sc!("Cmd/Ctrl+X → 剪切音符、片段或自动化", Action::CutClipboard, PhysicalKey::KeyX, Modifiers::command_key(), true),
];

/// [`SHORTCUTS`] 的只读视图。
#[must_use]
pub fn shortcut_rows() -> &'static [ShortcutRow] {
    &SHORTCUTS
}

/// 一处「同一行覆盖、但不单列」的键位。
pub struct ShortcutAlias {
    /// 键位（行的 `key` 字段装不下的那一个）。
    pub key: PhysicalKey,
    /// 修饰位。
    pub modifiers: Modifiers,
    /// 解析器给出的动作。
    pub action: Action,
    /// 键位在那一行标签里的写法（判据用它证明"标签真的写了"）。
    pub spelling: &'static str,
    /// 覆盖它的那一行的标签（逐字）。
    pub covered_by: &'static str,
}

/// [`ShortcutAlias`] 清单。**每一格都必须真的被解析器命中**，否则判据红。
const SHORTCUT_ROW_ALIASES: [ShortcutAlias; 5] = [
    ShortcutAlias {
        key: PhysicalKey::Equal,
        modifiers: Modifiers::none(),
        action: Action::ZoomIn,
        spelling: "=",
        covered_by: "= / + / Cmd/Ctrl+= / Cmd/Ctrl++ → 时间轴水平放大",
    },
    // T-FIX-2019226（审计 044 N2）：裸 `+` 与 `Cmd/Ctrl++`（美式布局即
    // Shift+=）同样放大，此前无任何登记。逻辑键入口按字符 `+` 命中，
    // 物理键仍是 Equal 格。
    ShortcutAlias {
        key: PhysicalKey::Equal,
        modifiers: Modifiers::shift(),
        action: Action::ZoomIn,
        spelling: "+",
        covered_by: "= / + / Cmd/Ctrl+= / Cmd/Ctrl++ → 时间轴水平放大",
    },
    ShortcutAlias {
        key: PhysicalKey::Equal,
        modifiers: Modifiers::command_shift(),
        action: Action::ZoomIn,
        spelling: "Cmd/Ctrl++",
        covered_by: "= / + / Cmd/Ctrl+= / Cmd/Ctrl++ → 时间轴水平放大",
    },
    ShortcutAlias {
        key: PhysicalKey::Minus,
        modifiers: Modifiers::none(),
        action: Action::ZoomOut,
        spelling: "-",
        covered_by: "- / Cmd/Ctrl+- → 时间轴水平缩小",
    },
    ShortcutAlias {
        key: PhysicalKey::Backspace,
        modifiers: Modifiers::none(),
        action: Action::DeleteSelection,
        spelling: "Backspace",
        covered_by: "Delete/Backspace → 删除",
    },
];

/// [`SHORTCUT_ROW_ALIASES`] 的只读视图（判据与 `--print-shortcuts` 的注释行共用）。
#[must_use]
pub fn shortcut_aliases() -> &'static [ShortcutAlias] {
    &SHORTCUT_ROW_ALIASES
}

/// 解析器**既有**的修饰位口径：同一格多吃掉一个 `Shift`。
pub struct ParserModifierLeak {
    /// 键位。
    pub key: PhysicalKey,
    /// 实际被吃掉的修饰组合（一律 `Alt+Shift`）。
    pub modifiers: Modifiers,
    /// 解析出来的动作。
    pub action: Action,
}

const PARSER_MODIFIER_LEAKS: [ParserModifierLeak; 5] = [
    ParserModifierLeak {
        key: PhysicalKey::KeyS,
        modifiers: Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
        action: Action::SelectConsoleTab { index: 3 },
    },
    ParserModifierLeak {
        key: PhysicalKey::Digit(1),
        modifiers: Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
        action: Action::ShowView(View::Session),
    },
    ParserModifierLeak {
        key: PhysicalKey::Digit(2),
        modifiers: Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
        action: Action::ShowView(View::Arrangement),
    },
    ParserModifierLeak {
        key: PhysicalKey::LeftArrow,
        modifiers: Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
        action: Action::NudgeSelection {
            step: NudgeStep::Tick,
            direction: -1,
        },
    },
    ParserModifierLeak {
        key: PhysicalKey::RightArrow,
        modifiers: Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
        action: Action::NudgeSelection {
            step: NudgeStep::Tick,
            direction: 1,
        },
    },
];

/// [`PARSER_MODIFIER_LEAKS`] 的只读视图。
#[must_use]
pub fn parser_modifier_leaks() -> &'static [ParserModifierLeak] {
    &PARSER_MODIFIER_LEAKS
}

/// 解析器**任意修饰组合都命中**的键（T-FIX-2019226，审计 044 N1）：
/// `resolve_logical` 在修饰分支之前只按 key 匹配 `F5`/`F6`，故
/// Cmd/Alt/Shift 任意组合都切视图；文本焦点下带 Cmd/Alt 的组合还会穿过
/// 文本门（`text_input_global_shortcut` 放行 command/alt）同样切视图。
/// 与 [`PARSER_MODIFIER_LEAKS`] 同为既有口径登记，收窄属另一单。
pub struct ParserAnyModifierKey {
    /// 键位。
    pub key: PhysicalKey,
    /// 解析出来的动作（与修饰组合无关）。
    pub action: Action,
}

const PARSER_ANY_MODIFIER_KEYS: [ParserAnyModifierKey; 2] = [
    ParserAnyModifierKey {
        key: PhysicalKey::F5,
        action: Action::ShowView(View::Session),
    },
    ParserAnyModifierKey {
        key: PhysicalKey::F6,
        action: Action::ShowView(View::Arrangement),
    },
];

/// [`PARSER_ANY_MODIFIER_KEYS`] 的只读视图。
#[must_use]
pub fn parser_any_modifier_keys() -> &'static [ParserAnyModifierKey] {
    &PARSER_ANY_MODIFIER_KEYS
}

/// **界面层直达键**的一行：解析表放行、`ui/app.slint` 的 `key-pressed` 分支执行。
pub struct UiShortcutRow {
    /// 与 [`ShortcutRow::label`] 同款的规范写法：`键 → 效果（上下文）`。
    pub label: &'static str,
    /// 界面层分支实际比较的那个 `KeyEvent.text` 取值（`app.slint` 里就是按它分支的）。
    pub text: &'static str,
    /// 修饰位：`app.slint` 的每一条界面层臂都先排除 Ctrl / Alt / Cmd ⇒ 一律裸键。
    pub modifiers: Modifiers,
    /// Shift 同按是否仍触发（T-FIX-2019226，审计 044 N4）：界面层臂不排除
    /// shift，且大写 text 被显式匹配 ⇒ Shift+I/H/Q/T/D（及 Shift+F4）同样触发。
    pub shift_also_fires: bool,
}

/// [`UiShortcutRow`] 清单：解析表**看不见**、但用户按键真的有反应的键。
const UI_SHORTCUTS: [UiShortcutRow; 6] = [
    UiShortcutRow {
        label: "I → 显隐左侧通道检查器（界面层直达，Shift+I 同样触发）",
        text: "i",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
    UiShortcutRow {
        label: "H → 显隐架构热区透视；钢琴卷帘页签内打开人性化（界面层直达，Shift+H 同样触发）",
        text: "h",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
    UiShortcutRow {
        label: "Q → 钢琴卷帘页签内打开量化（仅钢琴卷帘页签，Shift+Q 同样触发）",
        text: "q",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
    UiShortcutRow {
        label: "T → 显隐悬浮功能提示（界面层直达，Shift+T 同样触发）",
        text: "t",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
    UiShortcutRow {
        label: "D → 打开底部「设备机架」页签（界面层直达，Shift+D 同样触发）",
        text: "d",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
    UiShortcutRow {
        label: "F4 → 显隐监听控制室与响度计（界面层直达，Shift+F4 同样触发）",
        text: "\u{f707}",
        modifiers: Modifiers::none(),
        shift_also_fires: true,
    },
];

/// [`UI_SHORTCUTS`] 的只读视图。
#[must_use]
pub fn ui_shortcut_rows() -> &'static [UiShortcutRow] {
    &UI_SHORTCUTS
}

/// 把修饰位折算成**跨平台规范形**：命令键位按平台二选一
/// （T-FIX-2019468，`Modifiers::command` 单定义：macOS `Cmd`、其余 `Ctrl`）。
#[must_use]
pub fn canonical_modifiers(modifiers: Modifiers) -> (bool, bool, bool) {
    (modifiers.command(), modifiers.shift, modifiers.alt)
}

/// 打开 `cmd` 位的全部修饰组合（`cmd` × `shift` × `alt`，共 8 格）。
#[must_use]
pub fn modifier_combinations() -> [Modifiers; 8] {
    let mut out = [Modifiers::none(); 8];
    for (index, (cmd, shift, alt)) in [
        (false, false, false),
        (false, false, true),
        (false, true, false),
        (false, true, true),
        (true, false, false),
        (true, false, true),
        (true, true, false),
        (true, true, true),
    ]
    .into_iter()
    .enumerate()
    {
        // cmd 位用当前平台命令键的规范构造（T-FIX-2019468），
        // 不再以 meta 位冒充跨平台命令键。
        let base = if cmd {
            Modifiers::command_key()
        } else {
            Modifiers::none()
        };
        out[index] = Modifiers { shift, alt, ..base };
    }
    out
}

/// **解析表的键位普查**：把每一种「键 × 修饰位 × 焦点 × 合成态」都真的过一遍。
/// 判据 `t2019500_tests::every_shortcut_row_declared_action_matches_parser_census`
/// 以它为普查来源，锁住策略表每行声明动作与解析结果一致（T-FIX-2019938）。
#[must_use]
pub fn parser_census() -> Vec<(PhysicalKey, Modifiers, Resolution)> {
    let mut out: Vec<(PhysicalKey, Modifiers, Resolution)> = Vec::new();
    for focus in [Focus::MainCanvas, Focus::TextInput, Focus::Other] {
        for composing in [false, true] {
            let mut ctx = InputContext::new();
            ctx.set_focus(focus);
            if composing {
                ctx.begin_composition();
            }
            for &variant in PhysicalKey::ALL {
                let digits: Vec<PhysicalKey> = match variant {
                    PhysicalKey::Digit(_) => (0..=9).map(PhysicalKey::Digit).collect(),
                    other => vec![other],
                };
                for key in digits {
                    for modifiers in modifier_combinations() {
                        let resolution = ctx.resolve(key, modifiers);
                        if !matches!(resolution, Resolution::Action(_)) {
                            continue;
                        }
                        if out
                            .iter()
                            .any(|(k, m, r)| *k == key && *m == modifiers && *r == resolution)
                        {
                            continue;
                        }
                        out.push((key, modifiers, resolution));
                    }
                }
            }
        }
    }
    out
}

/// 平台快捷键修饰键的**唯一**口径（T-FIX-2019299）：macOS 用 `Cmd`，其余平台
/// 用 `Ctrl`。策略表/速查（[`shortcut_label_for_platform`]）与界面标签
/// （`ShortcutText.modifier`，由 `host::apply_platform_labels` 注入）共用本函数，
/// 所以「手册承诺 Windows 渲染 `Ctrl+`」与实际界面不会再各说各话。
#[must_use]
pub const fn shortcut_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// 把规范写法里的 `Cmd/Ctrl+` 按**当前平台**折叠成单写（控件体检 §2.5 / §8 P1、
fn shortcut_label_for_platform(label: &str) -> String {
    label.replace("Cmd/Ctrl+", &format!("{}+", shortcut_modifier()))
}

/// 打印 `[UI-A11Y-001]` / `[UI-A11Y-002]` 策略表在本版本下的判定结果。
#[must_use]
pub fn shortcut_lines() -> Vec<String> {
    let mut lines = vec![
        "# 快捷键策略表 (yeban-app scaffold)".to_owned(),
        "# 第三列是 [UI-A11Y-002] 的核心: 文本输入态（含 IME 合成）下的全局命令一律 ConsumedByIme".to_owned(),
        "#   例外只有打字键、方向键/退格/删除/回车/Tab、C/V/X/A/Z/Y 与 AltGr(文本编辑)，以及 Escape(落 Action::Cancel 关面板)".to_owned(),
        format!(
            "# {UNIMPLEMENTED_MARKER} = 键已绑定、解析得出动作, 但宿主尚无落地实现 (按下被 reject, 不是键坏了)"
        ),
        format!(
            "# {:<34} {:<28} {:<28}",
            "规范写法", "画布聚焦", "文本输入 + IME 合成态"
        ),
    ];

    let mut canvas = InputContext::new();
    canvas.set_focus(crate::input::Focus::MainCanvas);

    let mut composing = InputContext::new();
    composing.set_focus(crate::input::Focus::TextInput);
    composing.begin_composition();

    for row in SHORTCUTS {
        let rendered = shortcut_label_for_platform(row.label);
        let label = if row.implemented {
            rendered
        } else {
            format!("{} {}", rendered, UNIMPLEMENTED_MARKER)
        };
        lines.push(format!(
            "  {:<34} {:<28} {:<28}",
            label,
            format!("{:?}", canvas.resolve(row.key, row.modifiers)),
            format!("{:?}", composing.resolve(row.key, row.modifiers)),
        ));
    }

    if !SHORTCUT_ROW_ALIASES.is_empty() {
        lines.push(String::new());
        lines.push("# 同格写法（同一行覆盖，⛔ 不是漏行）".to_owned());
        for alias in &SHORTCUT_ROW_ALIASES {
            lines.push(format!(
                "#   {} 由「{}」一行覆盖（解析结果 {:?}）",
                alias.spelling,
                alias.covered_by,
                Resolution::Action(alias.action),
            ));
        }
    }

    if !PARSER_MODIFIER_LEAKS.is_empty() {
        lines.push(String::new());
        lines.push(
            "# ⚠ 既有口径（⛔ 不是上表登记的绑定；收窄属另一单，见 T-FIX-2003219 回执）".to_owned(),
        );
        for leak in &PARSER_MODIFIER_LEAKS {
            lines.push(format!(
                "#   {} 今天也会解析成 {:?}",
                chord_label(leak.key, leak.modifiers),
                Resolution::Action(leak.action),
            ));
        }
        for any in &PARSER_ANY_MODIFIER_KEYS {
            lines.push(format!(
                "#   {:?} 带任意修饰组合（Cmd/Alt/Shift 任一组合）今天也会解析成 {:?}",
                any.key,
                Resolution::Action(any.action),
            ));
        }
    }

    lines.push(format!(
        "# 界面直达键（ui/app.slint 的 key-pressed 分支执行；解析表对这一格放行 = {:?}）",
        Resolution::PassThrough
    ));
    lines.push(
        "#   两列印的是**解析表**的判定；界面层在合成态会先 return accept（ImeState.composing），\
         文本焦点下非编辑类命令键也解析成 ConsumedByIme ⇒ 按下没反应（T-FIX-2019625 F6）。"
            .to_owned(),
    );
    lines.push(
        "#   `F4` 在 LogicalKey 里没有变体 ⇒ 解析表连键名都拿不到，两列都印 PassThrough。"
            .to_owned(),
    );
    lines.push(format!(
        "# {:<34} {:<28} {:<28}",
        "规范写法", "画布聚焦", "文本输入 + IME 合成态"
    ));
    for row in &UI_SHORTCUTS {
        let (canvas_verdict, composing_verdict) = ui_shortcut_verdict(row);
        lines.push(format!(
            "  {:<34} {:<28} {:<28}",
            shortcut_label_for_platform(row.label),
            format!("{canvas_verdict:?}"),
            format!("{composing_verdict:?}"),
        ));
    }
    lines
}

/// 键位 + 修饰位的可读写法（`Alt+Shift+S`）—— 只给"既有口径"那几行注释用。
#[must_use]
pub fn chord_label(key: PhysicalKey, modifiers: Modifiers) -> String {
    let mut out = String::new();
    if modifiers.command() {
        out.push_str("Cmd/Ctrl+");
    }
    if modifiers.alt {
        out.push_str("Alt+");
    }
    if modifiers.shift {
        out.push_str("Shift+");
    }
    match key {
        PhysicalKey::Digit(digit) => out.push_str(&digit.to_string()),
        PhysicalKey::KeyS => out.push('S'),
        PhysicalKey::UpArrow => out.push('↑'),
        PhysicalKey::DownArrow => out.push('↓'),
        PhysicalKey::LeftArrow => out.push('←'),
        PhysicalKey::RightArrow => out.push('→'),
        other => out.push_str(&format!("{other:?}")),
    }
    out
}

/// 界面层直达键在**解析表**里的两面判定（画布聚焦 / 文本输入 + IME 合成态）。
#[must_use]
pub fn ui_shortcut_verdict(row: &UiShortcutRow) -> (Resolution, Resolution) {
    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    let mut composing = InputContext::new();
    composing.set_focus(Focus::TextInput);
    composing.begin_composition();
    match LogicalKey::from_text(row.text) {
        Some(key) => (
            canvas.resolve_logical(key, row.modifiers),
            composing.resolve_logical(key, row.modifiers),
        ),
        None => (Resolution::PassThrough, Resolution::PassThrough),
    }
}

/// `--print-theme` 的行（`--theme` 的**自述**报告）。
#[must_use]
pub fn theme_lines(theme: Theme) -> Vec<String> {
    let requested = theme.name();
    let palette = theme.palette_source();
    let compiled = compiled_slint_style();
    let mut lines = vec![
        "# 主题报告 (yeban-app)".to_owned(),
        format!("theme: requested={requested} palette={palette} compiled-style={compiled}"),
    ];
    match theme.requested_slint_style() {
        Some(style) if style == compiled => lines.push(format!(
            "theme-style: 请求的风格 `{style}` 与编译进来的风格**一致** —— \
             `Palette` 就是这个风格的调色板"
        )),
        Some(style) => lines.push(format!(
            "theme-style: 请求的风格 `{style}` **没有**编进这个二进制 (编进来的是 `{compiled}`) \
             —— Slint 1.18.1 换风格只能编译期做, 因此 `Palette` 现在给的是 `{compiled}` 的调色板; \
             要真的拿到 `{style}`, 重新构建时把环境变量 {SLINT_STYLE_ENV}={style} 交给 cargo"
        )),
        None => lines.push(format!(
            "theme-style: 没有请求任何内建风格 —— {} 不经过 Slint `Palette`, \
             因此与编进来的风格 (`{compiled}`) 无关",
            match theme {
                Theme::Yeban =>
                    "`default` (别名 `yeban`) 用的是负责人下发的那串十六进制字面量 \
                     (2026-10-07 HTML mock; 取代 2026-10-06 的采样推导) —— 它就是**默认主题**",
                Theme::InkMoor =>
                    "`inkmoor` 用的是负责人设计稿「墨泊 InkMoor」的那串十六进制字面量 \
                     (HTML mock 的 body.inkmoor 变量块; 见 ui/tokens.slint §6e)",
                Theme::Plume =>
                    "`plume` 用的是负责人设计稿「孤烟 Plume」的那串十六进制字面量 \
                     (HTML mock 的 body.plume 变量块; 见 ui/tokens.slint §6e)",
                _ => "`brand` 用的是本仓品牌深色的那串十六进制字面量 (2026-10-07 之前的默认外观)",
            }
        )),
    }
    if let Some(source) = theme.design_source() {
        lines.push(format!("theme-source: {source}"));
    }
    lines.push(format!(
        "theme-note: `{THEME_SWITCH}` 只换**调色板**; 本仓界面 100% 自绘 \
         (Rectangle x74 / 内建控件 x0), 所以 Slint 内建风格本身改不动我们的像素"
    ));
    lines
}

/// `--inspect-logic <dir>` 的执行（`#143`）：**只读**，不装载工程、不写任何文件。
#[cfg(feature = "experimental-logic-import")]
pub fn run_inspect_logic(dir: &std::path::Path) -> Result<Vec<String>, CliError> {
    let inspections =
        yeban_render::logic_read::inspect_demos(dir).map_err(|source| CliError::InspectLogic {
            path: dir.to_path_buf(),
            source,
        })?;
    let inspections = some_or_return!(
        inspections,
        Ok(vec![format!(
            "logic-inspect: 无 demo（{} 不存在），跳过（0 台）",
            dir.display()
        )])
    );
    let mut lines: Vec<String> = inspections
        .iter()
        .map(yeban_render::logic_read::LogicInspection::report_line)
        .collect();
    lines.push(yeban_render::logic_read::LogicTotals::of(&inspections).report_line());
    Ok(lines)
}

/// ⭐ 任务单 `#211`：`--probe-instruments` 的**执行** —— 逐条跑字节探针并**立即**交出一行。
pub fn run_probe_instruments(mut emit: impl FnMut(String)) -> (usize, usize, usize, usize) {
    emit(format!("lib: {}", crate::samples::library_root().display()));
    let (mut installable, mut missing, mut unreadable) = (0_usize, 0_usize, 0_usize);
    let instruments = crate::bridge::library_instruments();
    let total = instruments.len();
    for instrument in instruments {
        match crate::bridge::probe_instrument_samples(&instrument.path) {
            crate::bridge::InstrumentSampleProbe::Installable { decoded_samples } => {
                installable += 1;
                emit(format!(
                    "instrument-ok: {} | {} | decoded={decoded_samples}",
                    instrument.name, instrument.path
                ));
            }
            outcome @ crate::bridge::InstrumentSampleProbe::MissingSamples { .. } => {
                missing += 1;
                emit(format!(
                    "instrument-fail: {} | {} | {}",
                    instrument.name,
                    instrument.path,
                    crate::bridge::instrument_probe_failure_reason(&instrument.name, &outcome)
                ));
            }
            outcome @ crate::bridge::InstrumentSampleProbe::UnreadableSfz => {
                unreadable += 1;
                emit(format!(
                    "instrument-fail: {} | {} | {}",
                    instrument.name,
                    instrument.path,
                    crate::bridge::instrument_probe_failure_reason(&instrument.name, &outcome)
                ));
            }
        }
    }
    emit(format!(
        "instrument-total: total={total} installable={installable} missing={missing} \
         unreadable={unreadable}"
    ));
    (total, installable, missing, unreadable)
}

/// ⭐ 任务单 `#287`：`--sampler-track <trackId>` 的目标轨解析（**唯一**实现）。
fn resolve_sampler_track<'a>(
    project: &'a YebanProjectV1,
    wanted: &str,
) -> Result<&'a TrackV3, String> {
    let available = selectable_track_list(project);
    let id = wanted.parse::<EntityId>().map_err(|_| {
        format!(
            "`--sampler-track` 的取值 `{wanted}` 不是音轨身份 (26 字符 ULID, 大小写不敏感); \
             可用: {available}"
        )
    })?;
    let track = project
        .tracks
        .get(&id)
        .ok_or_else(|| format!("工程里没有身份 `{id}` 的音轨; 可用: {available}"))?;
    if id == project.master_bus_track_id {
        return Err(format!(
            "身份 `{id}` (`{}`) 是**主总线**: 主总线是整份工程的唯一混音出口, 不是乐器轨 —— \
             渲染的 `renderable` 明确把它排除在外, 装上去的 `TrackV3.sampler` 永远不会有\
             消费点 ⇒ 拒绝; 可用: {available}",
            track.name
        ));
    }
    Ok(track)
}

/// ⭐ 任务单 `#287`：可用（= **非主总线**）音轨身份的**人可读**清单。
fn selectable_track_list(project: &YebanProjectV1) -> String {
    let list: Vec<String> = project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id)
        .map(|track| format!("{}={}", track.id, track.name))
        .collect();
    if list.is_empty() {
        "工程里没有非主总线轨".to_owned()
    } else {
        list.join(" / ")
    }
}

/// ⭐ 任务单 `#210`／`#239`：`--track-sampler` 的**唯一**应用实现。
fn apply_track_samplers(
    project: &crate::undo::SharedProject,
    installs: &[SamplerInstall],
    history_dag: &[u8],
) -> Result<(YebanProjectV1, Vec<u8>, Vec<String>), CliError> {
    struct Planned {
        track_label: String,
        sfz_text: String,
        path: PathBuf,
        ops: Vec<yeban_model::Op>,
    }
    let mut planned: Vec<Planned> = Vec::with_capacity(installs.len());
    {
        let borrowed = project.borrow();
        for install in installs {
            let path = &install.path;
            let sfz_text = path.to_str().ok_or_else(|| CliError::TrackSampler {
                path: path.to_path_buf(),
                reason: "路径不是 UTF-8，无法逐字写进 `TrackV3::sampler.path`".to_owned(),
            })?;
            let track = match install.track.as_deref() {
                Some(wanted) => Some(
                    resolve_sampler_track(&borrowed, wanted)
                        .map_err(|reason| CliError::TrackSampler {
                            path: path.to_path_buf(),
                            reason,
                        })?
                        .clone(),
                ),
                None => crate::bridge::device_rack_track(&borrowed).cloned(),
            };
            let track_label = track
                .as_ref()
                .map_or_else(|| "<无>".to_owned(), |track| track.name.clone());
            let ops = crate::bridge::instrument_install_ops_on(track.as_ref(), sfz_text).map_err(
                |reason| CliError::TrackSampler {
                    path: path.to_path_buf(),
                    reason: reason.to_owned(),
                },
            )?;
            planned.push(Planned {
                track_label,
                sfz_text: sfz_text.to_owned(),
                path: path.clone(),
                ops,
            });
        }
    }
    let pending: usize = planned.iter().map(|plan| plan.ops.len()).sum();
    if pending == 0 {
        return Ok((
            std::mem::take(&mut *project.borrow_mut()),
            history_dag.to_vec(),
            planned
                .iter()
                .map(|plan| {
                    format!(
                        "track-sampler: track={} path={} ops=0 (已经是这份乐器, 工程未改)",
                        plan.track_label, plan.sfz_text
                    )
                })
                .collect(),
        ));
    }
    let now = crate::host::now_ms();
    let session =
        crate::undo::session_from_archive("<cli:track-sampler>", project.clone(), history_dag, now)
            .map_err(|error| CliError::TrackSampler {
                path: planned
                    .first()
                    .map_or_else(PathBuf::new, |plan| plan.path.clone()),
                reason: format!("建会话失败: {error}"),
            })?;
    let port = crate::undo::UndoPort::new(session);
    let mut batch: Vec<yeban_model::Op> = Vec::with_capacity(pending);
    for plan in &planned {
        batch.extend(plan.ops.iter().cloned());
    }
    port.commit_ops(now, "set track sampler", batch)
        .map_err(|error| CliError::TrackSampler {
            path: planned
                .first()
                .map_or_else(PathBuf::new, |plan| plan.path.clone()),
            reason: format!("提交被拒: {error}"),
        })?;
    let display = port.display();
    let lines = planned
        .iter()
        .map(|plan| {
            if plan.ops.is_empty() {
                return format!(
                    "track-sampler: track={} path={} ops=0 (已经是这份乐器, 工程未改)",
                    plan.track_label, plan.sfz_text
                );
            }
            format!(
                "track-sampler: track={} path={} ops=1 \
                 commit_count={} undoable={}",
                plan.track_label, plan.sfz_text, display.commit_count, display.undoable
            )
        })
        .collect();
    let graph = port.graph();
    drop(port);
    Ok((
        std::mem::take(&mut *project.borrow_mut()),
        yeban_model::encode_history_dag(&graph),
        lines,
    ))
}

/// T-FIX-2002193：路径比较用的轻量规范化 —— 能 canonicalize 就用（消掉 `./`/`..`/
fn canonical_or_self(path: &std::path::Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 无窗口路径的执行：返回**它应当打印的每一行**（打印由 [`emit`] / [`finish`] 做）。
pub fn run_batch(options: &Options) -> Result<Vec<String>, CliError> {
    if options.help {
        return Ok(usage_text().lines().map(str::to_owned).collect());
    }
    if options.version {
        return Ok(vec![version_text()]);
    }
    #[cfg(not(feature = "midi-input"))]
    if options.midi_in.is_some() {
        return Err(CliError::MidiIn {
            source: crate::midi_in::MidiInError::FeatureDisabled,
        });
    }
    let sampler_installs = options.sampler_installs().map_err(CliError::Usage)?;
    if options.export_stems_track_ids.is_some() && options.export_stems.is_none() {
        return Err(CliError::Usage(
            ParseError::StemsTrackIdsWithoutExport.to_string(),
        ));
    }
    if options.headless_idle {
        return Err(CliError::HeadlessIdleNotBatch);
    }
    if options.enable_mcp_http {
        return Err(CliError::McpHttpNotBatch);
    }
    if options.ui_mcp_http {
        return Err(CliError::UiMcpHttpNotBatch);
    }
    #[cfg(not(feature = "experimental-als-export"))]
    if options.export_als.is_some() {
        return Err(CliError::AlsNotCompiled);
    }
    #[cfg(not(feature = "experimental-logic-export"))]
    if options.export_logic.is_some() {
        return Err(CliError::LogicNotCompiled);
    }
    if let (Some(midi), Some(save)) = (options.export_midi.as_ref(), options.save_as.as_ref()) {
        let a = canonical_or_self(midi);
        let b = canonical_or_self(save);
        if a == b {
            return Err(CliError::Usage(
                ParseError::MidiExportSavePathConflict(midi.clone()).to_string(),
            ));
        }
    }

    let mut loaded = load_project(options)?;
    let mut lines: Vec<String> = Vec::new();
    let mut durability_warnings: Vec<(PathBuf, String)> = Vec::new();

    let view = if options.needs_projection() {
        Some(project_view(&loaded.archive.project)?)
    } else {
        None
    };

    if options.dump_elements {
        let view = view.as_ref().expect("needs_projection 保证视图已构造");
        lines.extend(ElementRegistry::from_view(view).dump_lines());
    }
    if options.print_shortcuts {
        lines.extend(shortcut_lines());
    }
    if options.print_theme {
        lines.extend(theme_lines(options.theme));
    }

    lines.push(HEADLESS_HANDSHAKE.to_owned());
    lines.extend(project_report(&loaded));
    let debug_detail = options.debug || options.log_file.is_some() || crate::debug_out::enabled();
    if debug_detail {
        let mut debug_lines = crate::debug_out::device_enumeration_lines();
        debug_lines.extend(project_debug_report(&loaded));
        crate::debug_out::append_to_log(&debug_lines);
        lines.extend(debug_lines);
    }
    let unapplied = crate::engine_host::unapplied_automation_lanes(&loaded.archive.project);
    if debug_detail {
        lines.push(crate::engine_host::automation_unapplied_line(unapplied));
    } else if unapplied.total() > 0 {
        lines.push(format!(
            "automation: {} 条自动化泳道在当前监听中不生效；加 --debug 查看明细",
            unapplied.total(),
        ));
    }
    if let Some(view) = view.as_ref() {
        lines.extend(view_report(view));
    }
    lines.push(HEADLESS_BOUNDARY.to_owned());

    let mut loaded_sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        std::path::PathBuf,
    )> = None;
    if let Some(path) = options.sfz.as_ref() {
        let (mut report, instrument) = crate::sfz_load::load_sfz_with_instrument(
            path,
            Some(crate::sfz_load::DEFAULT_PROBE_NOTE),
            48_000.0,
        )
        .map_err(|source| CliError::Sfz {
            path: path.clone(),
            source,
        })?;
        report.wired_to_export = options.export_wav.is_some() || options.record_wav.is_some();
        lines.push(report.summary());
        for issue in &report.include_issues {
            lines.push(format!("sfz-include-issue: {issue}"));
        }
        lines.extend(report.notation_lines());
        loaded_sfz = Some((std::sync::Arc::new(instrument), path.clone()));
    }

    let recorded_bound_project: Option<YebanProjectV1> =
        match (options.record_wav.as_ref(), sampler_installs.is_empty()) {
            (Some(_), false)
                if options.record_source.as_deref() != Some("tone") && options.sfz.is_none() =>
            {
                let snapshot = crate::undo::SharedProject::new(loaded.archive.project.clone());
                Some(apply_track_samplers(&snapshot, &sampler_installs, &[])?.0)
            }
            _ => None,
        };

    if let Some(path) = options.record_wav.as_ref() {
        let mut record_options = crate::record_wav::RecordOptions::default();
        let record_project = recorded_bound_project
            .as_ref()
            .unwrap_or(&loaded.archive.project);
        let project_end_seconds = crate::export_wav::project_audible_end_seconds(record_project);
        let duration_source = if let Some(seconds) = options.record_seconds {
            record_options.seconds = seconds;
            crate::export_wav::WavDurationSource::Explicit
        } else if let Some(end) = project_end_seconds {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let seconds = end as f32;
            record_options.seconds = seconds;
            crate::export_wav::WavDurationSource::ProjectEnd
        } else {
            crate::export_wav::WavDurationSource::Fallback
        };
        let project_dir = loaded.project_dir();
        let report = if options.record_source.as_deref() == Some("tone") {
            crate::record_wav::record_test_tone(path, &record_options)
        } else {
            crate::record_wav::record_project_with_assets_under(
                recorded_bound_project
                    .as_ref()
                    .unwrap_or(&loaded.archive.project),
                path,
                &record_options,
                loaded_sfz
                    .clone()
                    .map(|(instrument, sfz_path)| (instrument, Some(sfz_path))),
                &loaded.archive.assets,
                project_dir.as_deref(),
            )
        }
        .map_err(|source| CliError::Record {
            path: path.clone(),
            source,
        })?;
        let project_end =
            project_end_seconds.map_or_else(|| "0".to_owned(), |seconds| format!("{seconds:.3}"));
        lines.push(format!(
            "{} secondsSource={} projectEndSeconds={}",
            report.summary(),
            duration_source.as_str(),
            project_end,
        ));
        if let Some(summary) = report.audio_clip_skip_summary() {
            lines.push(format!("audio-clips-skipped: {summary}"));
        }
    }
    if options.record_seconds.is_some() && options.record_wav.is_none() {
        return Err(CliError::Usage(
            "`--record-seconds` 必须与 `--record-wav` 一起给".to_owned(),
        ));
    }
    if options.mastering_clipper.is_some() && options.loudness_target.is_none() {
        return Err(CliError::Usage(
            "`--mastering-clipper` 必须与 `--loudness-target` 一起给（削波段挂在响度预设上，\
             与 MCP masteringClipper 同口径）"
                .to_owned(),
        ));
    }
    for (given, name) in [
        (options.wav_bit_depth.is_some(), "--wav-bit-depth"),
        (options.wav_sample_rate.is_some(), "--wav-sample-rate"),
        (options.wav_seconds.is_some(), "--wav-seconds"),
        (options.wav_frames.is_some(), "--wav-frames"),
        (options.wav_limiter, "--limiter"),
        (options.wav_threads.is_some(), "--render-threads"),
        (options.loudness_target.is_some(), LOUDNESS_TARGET_SWITCH),
        (
            options.true_peak_ceiling.is_some(),
            TRUE_PEAK_CEILING_SWITCH,
        ),
        (
            options.mastering_clipper.is_some(),
            MASTERING_CLIPPER_SWITCH,
        ),
    ] {
        if given && options.export_wav.is_none() {
            return Err(CliError::Usage(format!(
                "`{name}` 必须与 `--export-wav` 一起给（⛔ 单独给会被静默忽略）"
            )));
        }
    }

    for (given, name) in [
        (options.midi_in_seconds.is_some(), "--midi-in-seconds"),
        (options.midi_in_write_notes, "--midi-in-write-notes"),
        (options.midi_in_render.is_some(), "--midi-in-render"),
        (options.midi_in_track.is_some(), "--midi-in-track"),
    ] {
        if given && options.midi_in.is_none() {
            return Err(CliError::Usage(format!(
                "`{name}` 必须与 `--midi-in` 一起给（⛔ 单独给会被静默忽略）"
            )));
        }
    }

    if let Some(wanted) = options.midi_in.as_ref() {
        let seconds = options
            .midi_in_seconds
            .unwrap_or(crate::midi_in::MIDI_IN_DEFAULT_SECONDS);
        let captured = crate::midi_in::capture_messages(wanted, seconds)
            .map_err(|source| CliError::MidiIn { source })?;
        lines.push(captured.report().summary());
        apply_captured_midi(&mut loaded, options, &captured, &mut lines)?;
    }

    if let Some(path) = options.import_midi.as_ref() {
        let (project, session) =
            open_cli_undo_session(&mut loaded, "<cli:import-midi>").map_err(|error| {
                CliError::ImportMidi {
                    path: path.clone(),
                    source: crate::import_midi::MidiImportError::Refused(error),
                }
            })?;
        let port = crate::undo::UndoPort::new(session);
        let report = crate::import_midi::import_midi_file(
            &port,
            path,
            &crate::import_midi::MidiImportOptions::default(),
            crate::host::now_ms(),
        )
        .map_err(|source| CliError::ImportMidi {
            path: path.clone(),
            source,
        })?;
        let graph = port.graph();
        drop(port);
        store_cli_undo_result(&mut loaded, &project, &graph);
        lines.push(report.summary());
    }

    if let Some(path) = options.import_audio.as_ref() {
        let (project, session) =
            open_cli_undo_session(&mut loaded, "<cli:import-audio>").map_err(|error| {
                CliError::ImportAudio {
                    path: path.clone(),
                    source: crate::import_audio::AudioImportError::Refused(error),
                }
            })?;
        let port = crate::undo::UndoPort::new(session);
        let report = crate::import_audio::import_audio_file(
            &port,
            path,
            &crate::import_audio::AudioImportOptions::default(),
            crate::host::now_ms(),
        )
        .map_err(|source| CliError::ImportAudio {
            path: path.clone(),
            source,
        })?;
        let graph = port.graph();
        drop(port);
        store_cli_undo_result(&mut loaded, &project, &graph);
        register_audio_asset(&mut loaded.archive, &report);
        lines.push(report.summary());
    }

    if let Some(path) = options.import_musicxml.as_ref() {
        let (project, session) = open_cli_undo_session(&mut loaded, "<cli:import-musicxml>")
            .map_err(|error| CliError::ImportMusicxml {
                path: path.clone(),
                source: crate::import_musicxml::MusicXmlImportError::Import(
                    crate::import_midi::MidiImportError::Refused(error),
                ),
            })?;
        let port = crate::undo::UndoPort::new(session);
        let report =
            crate::import_musicxml::import_musicxml_file(&port, path, crate::host::now_ms())
                .map_err(|source| CliError::ImportMusicxml {
                    path: path.clone(),
                    source,
                })?;
        let graph = port.graph();
        drop(port);
        store_cli_undo_result(&mut loaded, &project, &graph);
        lines.push(crate::import_musicxml::imported_musicxml_line(&report));
    }

    if !sampler_installs.is_empty() {
        let shared = crate::undo::SharedProject::new(std::mem::take(&mut loaded.archive.project));
        let (project, history_dag, install_lines) =
            apply_track_samplers(&shared, &sampler_installs, &loaded.archive.history_dag)?;
        loaded.archive.project = project;
        loaded.archive.history_dag = history_dag;
        lines.extend(install_lines);
    }

    #[cfg(feature = "in-process-mcp")]
    if let Some(path) = options.apply_ops.as_ref() {
        if options.dry_run {
            let report =
                crate::apply_ops::dry_run_ops(&loaded.archive.project, path).map_err(|error| {
                    CliError::ApplyOps {
                        path: path.clone(),
                        code: error.code(),
                        reason: error.reason(),
                    }
                })?;
            lines.push(report.line());
        } else {
            let shared =
                crate::undo::SharedProject::new(std::mem::take(&mut loaded.archive.project));
            let history_dag = loaded.archive.history_dag.clone();
            let (project, graph, report) = crate::apply_ops::apply_ops(&shared, path, &history_dag)
                .map_err(|error| CliError::ApplyOps {
                    path: path.clone(),
                    code: error.code(),
                    reason: error.reason(),
                })?;
            loaded.archive.project = project;
            if let Some(graph) = graph {
                loaded.archive.history_dag = yeban_model::encode_history_dag(&graph);
            }
            lines.push(report.line());
        }
    }
    #[cfg(not(feature = "in-process-mcp"))]
    if options.apply_ops.is_some() {
        return Err(CliError::ApplyOpsNotCompiled);
    }
    if options.dry_run && options.apply_ops.is_none() {
        return Err(CliError::Usage(
            "`--dry-run` 只修饰 `--apply-ops` —— \
             它只改那一次编辑的口径 (模拟、不写盘), 单独给 = 没有任何东西可修饰"
                .to_owned(),
        ));
    }

    if let Some(path) = options.export_elements.as_ref() {
        let view = view.as_ref().expect("needs_projection 保证视图已构造");
        let text = element_dump_text(view);
        let report =
            write_file_atomically(text.as_bytes(), path).map_err(|source| CliError::Export {
                path: path.clone(),
                source,
            })?;
        lines.push(format!(
            "exported: path={} lines={} bytes={} temp={}",
            report.path.display(),
            text.lines().count(),
            report.bytes,
            report.temp_name,
        ));
        if let Some(warning) = report.durability.warning() {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((path.clone(), warning.to_owned()));
        }
    }

    if let Some(path) = options.export_midi.as_ref() {
        let report = export_project_to_file_with_policy(&loaded.archive.project, path, false)
            .map_err(|source| CliError::ExportMidi {
                path: path.clone(),
                source,
            })?;
        lines.push(exported_midi_line(&report, &loaded));
        if let Some(warning) = report.durability_warning.as_deref() {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((path.clone(), warning.to_owned()));
        }
    }

    if let Some(path) = options.export_musicxml.as_ref() {
        let report = crate::export_musicxml::write_project_musicxml_with_policy(
            &loaded.archive.project,
            path,
            false,
        )
        .map_err(|source| CliError::ExportMusicxml {
            path: path.clone(),
            source,
        })?;
        lines.push(crate::export_musicxml::exported_musicxml_line(&report));
        if let Some(warning) = report.durability_warning.as_deref() {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((path.clone(), warning.to_owned()));
        }
    }

    #[cfg(feature = "in-process-mcp")]
    let mut overview_session = (options.export_song_overview.is_some()
        || options.export_song_overview_html.is_some())
    .then(|| {
        crate::song_overview_export::OverviewSession::new(
            loaded.project_dir().as_deref(),
            &loaded.archive.assets,
        )
    });
    #[cfg(feature = "in-process-mcp")]
    if let Some(path) = options.export_song_overview.as_ref() {
        let mode = if options.overview_score_only {
            crate::song_overview_export::RenderMode::ScoreOnly
        } else {
            crate::song_overview_export::RenderMode::Full
        };
        let report = crate::song_overview_export::export_song_overview_in(
            overview_session
                .as_mut()
                .expect("给了总览出口开关就必有共享会话"),
            &loaded.archive.project,
            path,
            mode,
        )
        .map_err(|error| match error {
            crate::song_overview_export::OverviewExportError::Render(fault) => {
                let (code, reason) = match fault.as_ref() {
                    yeban_mcp::domain::error::Fault::Domain { code, message, .. } => {
                        (code.as_str(), message.clone())
                    }
                    yeban_mcp::domain::error::Fault::Impl { error } => {
                        ("INTERNAL_ERROR", format!("{error:?}"))
                    }
                };
                CliError::SongOverviewExport {
                    path: path.clone(),
                    code,
                    reason,
                }
            }
            crate::song_overview_export::OverviewExportError::Save { path, source } => {
                CliError::SongOverviewExport {
                    path,
                    code: "IO_ERROR",
                    reason: source.to_string(),
                }
            }
        })?;
        lines.push(report.line());
        if let Some(note) = report.silent_note() {
            lines.push(note);
        }
    }
    #[cfg(feature = "in-process-mcp")]
    if let Some(path) = options.export_song_overview_html.as_ref() {
        let mode = if options.overview_score_only {
            crate::song_overview_export::RenderMode::ScoreOnly
        } else {
            crate::song_overview_export::RenderMode::Full
        };
        let report = crate::song_overview_export::export_song_overview_html_in(
            overview_session
                .as_mut()
                .expect("给了总览出口开关就必有共享会话"),
            &loaded.archive.project,
            path,
            mode,
        )
        .map_err(|error| match error {
            crate::song_overview_export::OverviewExportError::Render(fault) => {
                let (code, reason) = match fault.as_ref() {
                    yeban_mcp::domain::error::Fault::Domain { code, message, .. } => {
                        (code.as_str(), message.clone())
                    }
                    yeban_mcp::domain::error::Fault::Impl { error } => {
                        ("INTERNAL_ERROR", format!("{error:?}"))
                    }
                };
                CliError::SongOverviewExport {
                    path: path.clone(),
                    code,
                    reason,
                }
            }
            crate::song_overview_export::OverviewExportError::Save { path, source } => {
                CliError::SongOverviewExport {
                    path,
                    code: "IO_ERROR",
                    reason: source.to_string(),
                }
            }
        })?;
        lines.push(report.line());
        if let Some(note) = report.silent_note() {
            lines.push(note);
        }
    }
    #[cfg(not(feature = "in-process-mcp"))]
    if options.export_song_overview.is_some() {
        return Err(CliError::SongOverviewNotCompiled);
    }
    #[cfg(not(feature = "in-process-mcp"))]
    if options.export_song_overview_html.is_some() {
        return Err(CliError::SongOverviewNotCompiled);
    }
    if options.overview_score_only
        && options.export_song_overview.is_none()
        && options.export_song_overview_html.is_none()
    {
        return Err(CliError::Usage(
            "`--overview-score-only` 只修饰 `--export-song-overview` 与 \
             `--export-song-overview-html` —— 它只改那一份产物的口径 (跳过整曲渲染), \
             单独给 = 没有任何东西可修饰"
                .to_owned(),
        ));
    }

    if options.edit_samples.is_some() && options.sample_edit_out.is_none() {
        return Err(CliError::Usage(
            "`--edit-samples` 必须配 `--sample-edit-out <dir>` 指定编辑后样本的落点".to_owned(),
        ));
    }

    if let Some(input) = options.edit_samples.as_ref() {
        let out_dir = options
            .sample_edit_out
            .clone()
            .expect("parse 期已保证 --edit-samples 配 --sample-edit-out");
        let layers = options
            .sample_edit_layers
            .as_deref()
            .map(|text| {
                crate::sample_editor::LayerSet::parse(text)
                    .expect("parse 期已钉死 --sample-edit-layers 的取值域")
            })
            .unwrap_or_default();
        let cli_options = crate::sample_editor::SampleEditCliOptions {
            input: input.clone(),
            out_dir,
            target_rms_dbfs: options
                .sample_edit_rms_dbfs
                .unwrap_or(crate::sample_editor::DEFAULT_TARGET_RMS_DBFS),
            layers,
            no_tune: options.sample_edit_no_tune,
            report_only: options.sample_edit_report_only,
        };
        let report = crate::sample_editor::edit_samples(&cli_options).map_err(|error| {
            CliError::SampleEdit {
                path: input.clone(),
                code: error.code(),
                reason: error.to_string(),
            }
        })?;
        lines.push(report.line());
        if report.skipped > 0 {
            lines.push(format!(
                "sample-edit-skipped: {} of {} samples skipped (see report.json rows with status=skipped)",
                report.skipped, report.samples
            ));
        }
    }
    if options.edit_samples.is_none()
        && (options.sample_edit_out.is_some()
            || options.sample_edit_rms_dbfs.is_some()
            || options.sample_edit_layers.is_some()
            || options.sample_edit_no_tune
            || options.sample_edit_report_only)
    {
        return Err(CliError::Usage(
            "采样库编辑的修饰开关只修饰 `--edit-samples` —— \
             没有它就没有可修饰的编辑"
                .to_owned(),
        ));
    }
    if let Some(input) = options.slice_audio.as_ref() {
        let out_dir = options.slice_out.as_ref().expect(
            "`parse` 保证 `--slice-audio` 配 `--slice-out`；直接构造 `Options` 的第二道守卫在下面",
        );
        let slice_options = crate::audio_slicer::SliceOptions {
            transform: options.slice_transform.unwrap_or_default(),
            base_key: options
                .slice_base_key
                .unwrap_or(crate::audio_slicer::DEFAULT_BASE_KEY),
            cuts: options.slice_cuts.clone(),
            min_gap_ms: options
                .slice_min_gap_ms
                .unwrap_or(crate::audio_slicer::DEFAULT_MIN_GAP_MS),
            threshold_db: options
                .slice_threshold_db
                .unwrap_or(crate::audio_slicer::DEFAULT_THRESHOLD_DB),
            ..crate::audio_slicer::SliceOptions::default()
        };
        let report = crate::audio_slicer::slice_audio_file(input, out_dir, &slice_options)
            .map_err(|error| {
                let code = match error {
                    crate::audio_slicer::AudioSlicerError::NotAFile { .. } => "NOT_A_FILE",
                    crate::audio_slicer::AudioSlicerError::TooLarge { .. } => "TOO_LARGE",
                    crate::audio_slicer::AudioSlicerError::Read { .. } => "IO_ERROR",
                    crate::audio_slicer::AudioSlicerError::Decode { .. } => "DECODE",
                    crate::audio_slicer::AudioSlicerError::EmptyAudio { .. } => "EMPTY",
                    crate::audio_slicer::AudioSlicerError::Transform { .. } => "TRANSFORM",
                    crate::audio_slicer::AudioSlicerError::InvalidCut { .. } => "INVALID_CUT",
                    crate::audio_slicer::AudioSlicerError::BaseKeyOverflow { .. } => {
                        "BASE_KEY_OVERFLOW"
                    }
                    crate::audio_slicer::AudioSlicerError::Write { .. } => "IO_ERROR",
                };
                CliError::SliceAudio {
                    path: input.clone(),
                    code,
                    reason: error.to_string(),
                }
            })?;
        lines.push(report.line());
        if let Some(warning) = report.durability_warning.as_deref() {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((report.sfz_path.clone(), warning.to_owned()));
        }
    }
    if options.slice_audio.is_none() {
        for (given, name) in [
            (options.slice_out.is_some(), "--slice-out"),
            (options.slice_transform.is_some(), "--slice-transform"),
            (options.slice_base_key.is_some(), "--slice-base-key"),
            (options.slice_cuts.is_some(), "--slice-cuts"),
            (options.slice_min_gap_ms.is_some(), "--slice-min-gap-ms"),
            (options.slice_threshold_db.is_some(), "--slice-threshold-db"),
        ] {
            if given {
                return Err(CliError::Usage(format!(
                    "`{name}` 只修饰 `--slice-audio` —— 它只改那一份产物的口径, 单独给 = 没有任何东西可修饰"
                )));
            }
        }
    } else if options.slice_out.is_none() {
        return Err(CliError::Usage(
            "`--slice-audio` 须配 `--slice-out <dir>`（输出目录必填）".to_owned(),
        ));
    }
    if let Some(path) = options.export_lyrics.as_ref() {
        let report = crate::lyrics_export::export_lyrics(&loaded.archive.project, path).map_err(
            |error| CliError::LyricsExport {
                path: path.clone(),
                reason: error.to_string(),
            },
        )?;
        lines.push(report.line());
    }

    if let Some(path) = options.export_wav.as_ref() {
        let project_end_seconds =
            crate::export_wav::project_audible_end_seconds(&loaded.archive.project);
        let (wav_seconds, wav_frames, duration_source) =
            match (options.wav_seconds, options.wav_frames) {
                (None, None) => match project_end_seconds {
                    Some(end) => {
                        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                        let seconds = end as f32;
                        (
                            Some(seconds),
                            None,
                            crate::export_wav::WavDurationSource::ProjectEnd,
                        )
                    }
                    None => (
                        Some(crate::export_wav::DEFAULT_WAV_SECONDS),
                        None,
                        crate::export_wav::WavDurationSource::Fallback,
                    ),
                },
                (seconds, frames) => (
                    seconds,
                    frames,
                    crate::export_wav::WavDurationSource::Explicit,
                ),
            };
        let mut wav_options = crate::export_wav::WavExportOptions::resolve(
            &loaded.archive.project,
            options.wav_sample_rate,
            options.wav_bit_depth,
            wav_seconds,
            wav_frames,
        );
        // CLI 没有容器选择参数：容器由输出后缀预设（T-FIX-2019224），
        // 否则恒 Wav 会把 .flac/.mp3/.ogg/.bw64 全在后缀门拒绝。
        wav_options.container = container_preset_for_export_path(path);
        wav_options.limiter = options.wav_limiter;
        wav_options.threads = options.wav_threads;
        wav_options.loudness = match (options.loudness_target, options.true_peak_ceiling) {
            (None, None) => None,
            (target, ceiling) => {
                Some(ExportPreset::new(target, ceiling).with_clipper(options.mastering_clipper))
            }
        };
        let project_dir = loaded.project_dir();
        let report = crate::export_wav::export_wav_with_sfz_file_and_assets_to_target(
            &loaded.archive.project,
            yeban_render::wav::WavWriteTarget::CreateNew(path),
            wav_options,
            loaded_sfz
                .clone()
                .map(|(instrument, sfz_path)| (instrument, Some(sfz_path))),
            &loaded.archive.assets,
            project_dir.as_deref(),
            None,
        )
        .map_err(|source| CliError::ExportWav {
            path: path.clone(),
            source,
        })?;
        let actual_seconds = report.frames as f64 / f64::from(report.sample_rate);
        let explicit_tail =
            project_end_seconds.map_or(0.0, |project_end| (actual_seconds - project_end).max(0.0));
        let (effective_tail_seconds, effective_tail_source) = if matches!(
            duration_source,
            crate::export_wav::WavDurationSource::Explicit
        ) && explicit_tail > 0.000_5
        {
            (explicit_tail, "request.explicitDuration")
        } else {
            (0.0, "none")
        };
        lines.push(exported_wav_line(
            &report,
            &loaded,
            &WavDurationInfo {
                source: duration_source,
                project_end_seconds,
                effective_tail_seconds,
                effective_tail_source,
            },
        ));
        if options.debug || options.log_file.is_some() || crate::debug_out::enabled() {
            let detail = format!(
                "[debug] 导出明细: path={} frames={} rate={} Hz ch={} bits={} bytes={} \
                 digest={} source={} audio_clips={} spans={} skipped={} clipped_samples={} \
                 true_peak_dbtp={:?} headroom_db={:?} limiter_reductions={}",
                report.path.display(),
                report.frames,
                report.sample_rate,
                report.channels,
                report.bits,
                report.bytes,
                report.digest,
                report.source,
                report.audio_clips_rendered,
                report.audio_clip_spans,
                report.audio_clips_skipped.len(),
                report.clipped_samples,
                report.true_peak_dbtp,
                report.headroom_db,
                report.limiter_reductions,
            );
            crate::debug_out::append_to_log(std::slice::from_ref(&detail));
            lines.push(detail);
        }
        for (_track, decode_report) in &report.sfz_decoded {
            lines.extend(decode_report.notation_lines());
            if let Some(line) = decode_report.unmatched_notes_line() {
                lines.push(line);
            }
        }
        if let Some(note) = report.clipping_note() {
            lines.push(note);
        }
        if let Some(note) = report.loudness_note() {
            lines.push(note);
        }
        if let Some(note) = report.plugin_note() {
            lines.push(note);
        }
        if let Some(summary) = report.audio_clip_skip_summary() {
            lines.push(format!("audio-clips-skipped: {summary}"));
        }
        for skipped in &report.audio_clips_skipped {
            lines.push(format!("audio-clip-skipped: {skipped}"));
        }
    }

    #[cfg(feature = "in-process-mcp")]
    if let Some(dir) = options.export_stems.as_ref() {
        let project_path = match &loaded.source {
            ProjectSource::File { path, .. } => path.clone(),
            ProjectSource::Sample(_) => {
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
            }
        };
        let report = crate::export_stems::export_stems(
            options.lang,
            &loaded.archive.project,
            &project_path,
            dir,
            options.export_stems_track_ids.as_deref(),
            &loaded.archive.assets,
        )
        .map_err(|error| CliError::ExportStems {
            path: dir.clone(),
            code: error.code(),
            reason: error.reason(),
        })?;
        lines.extend(report.lines());
        for warning in &report.durability_warnings {
            durability_warnings.push((dir.clone(), warning.clone()));
        }
    }
    #[cfg(not(feature = "in-process-mcp"))]
    if options.export_stems.is_some() {
        return Err(CliError::ExportStemsNotCompiled);
    }

    #[cfg(feature = "experimental-als-export")]
    if let Some(path) = options.export_als.as_ref() {
        let bakes = als_bake_sidecars(
            options.lang,
            &loaded.archive.project,
            &loaded.archive.assets,
            path,
            &mut lines,
        )?;
        let report = crate::export_als::export_project_to_file_with_bakes(
            &loaded.archive.project,
            path,
            &bakes,
        )
        .map_err(|source| CliError::ExportAls {
            path: path.clone(),
            source,
        })?;
        lines.push(exported_als_line(&report, &loaded));
        if let Some(warning) = report.durability_warning.as_deref() {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((path.clone(), warning.to_owned()));
        }
        lines.extend(als_loss_lines(&report.losses));
    }

    #[cfg(feature = "experimental-logic-export")]
    if let Some(path) = options.export_logic.as_ref() {
        let path = crate::export_logic::logic_bundle_directory(path);
        let report = crate::export_logic::export_project_to_bundle(&loaded.archive.project, &path)
            .map_err(|source| CliError::ExportLogic {
                path: path.clone(),
                source,
            })?;
        lines.push(exported_logic_line(&report, &loaded));
        for warning in &report.durability_warnings {
            lines.push(format!("committed=true durability=warning {warning}"));
            durability_warnings.push((path.clone(), warning.clone()));
        }
        lines.extend(logic_loss_lines(&report.losses));
    }

    if let Some(path) = options.save_as.as_ref() {
        let same_as_open = matches!(
            &loaded.source,
            ProjectSource::File { path: source, .. } if same_output_target(source, path)
        );
        if !same_as_open && path.symlink_metadata().is_ok() {
            return Err(CliError::SaveAsTargetExists { path: path.clone() });
        }
        let missing_embedded =
            refresh_embedded_samples_before_save(&mut loaded, path).map_err(|source| {
                CliError::Save {
                    path: path.clone(),
                    source,
                }
            })?;
        if missing_embedded > 0 {
            lines.push(format!(
                "embedded-samples: missing={missing_embedded} (triggered samples missing, not added to CAS)"
            ));
        }
        let report = save_archive_file(&loaded.archive, path).map_err(|source| CliError::Save {
            path: path.clone(),
            source,
        })?;
        lines.push(saved_line(&report, &loaded));
        if let Some(warning) = report.durability.warning() {
            lines.push(format!("committed=true durability=warning {warning}"));
            return Err(CliError::SaveCommittedNotDurable {
                path: path.clone(),
                lines,
                detail: warning.to_owned(),
            });
        }
    }

    if let Some((path, detail)) = durability_warnings.into_iter().next() {
        return Err(CliError::ExportCommittedNotDurable {
            path,
            lines,
            detail,
        });
    }

    Ok(lines)
}

/// ⭐ **采集之后的落地步骤**（谱面 → 声音）。
pub fn apply_captured_midi(
    loaded: &mut Loaded,
    options: &Options,
    captured: &crate::midi_in::CapturedMessages,
    lines: &mut Vec<String>,
) -> Result<(), CliError> {
    if !options.midi_in_write_notes && options.midi_in_render.is_none() {
        return Ok(());
    }
    let pairing = crate::midi_notes::pair_notes(
        &captured.messages,
        captured.origin_us,
        crate::midi_notes::UNCLOSED_TAIL_TICKS,
        &loaded.archive.project.tempo(),
    );
    lines.push(pairing.summary());

    let selected = match options.midi_in_track.as_deref() {
        Some(selector) => Some(
            crate::midi_notes::resolve_track(&loaded.archive.project, selector)
                .map_err(|source| CliError::MidiNotes { source })?,
        ),
        None => None,
    };

    if let Some(path) = options.midi_in_render.as_ref() {
        let track_id = match selected {
            Some(explicit) => explicit,
            None => crate::midi_notes::default_track(&loaded.archive.project)
                .map_err(|source| CliError::MidiNotes { source })?,
        };
        let defaults = crate::export_wav::WavExportOptions::default();
        let mut host = crate::engine_host::EngineHost::new();
        host.set_project_dir(loaded.project_dir());
        host.reload(&loaded.archive.project, 0)
            .map_err(|error| CliError::MidiNotes {
                source: crate::midi_notes::MidiNoteError::Engine(error.to_string()),
            })?;
        let report = crate::midi_notes::render_notes_to_wav(
            &mut host,
            &pairing.notes,
            track_id,
            path,
            defaults.frames,
            u16::try_from(defaults.channels).unwrap_or(2),
            defaults.sample_rate,
            crate::midi_notes::bpm_millis(loaded.archive.project.bpm),
            defaults.seed,
        )
        .map_err(|source| CliError::MidiNotes { source })?;
        lines.push(report.summary(Some(path)));
    }

    if options.midi_in_write_notes {
        let (project, session) =
            open_cli_undo_session(loaded, "<cli:midi-in>").map_err(|error| {
                CliError::MidiNotes {
                    source: crate::midi_notes::MidiNoteError::Refused(error),
                }
            })?;
        let port = crate::undo::UndoPort::new(session);
        let report =
            crate::midi_notes::write_notes(&port, &pairing, selected, crate::host::now_ms())
                .map_err(|source| CliError::MidiNotes { source })?;
        let graph = port.graph();
        drop(port);
        store_cli_undo_result(loaded, &project, &graph);
        lines.push(report.summary());
    }

    Ok(())
}

/// `--export-elements` 的字节内容：与 `--dump-elements` 打到 stdout 的**同一份**行。
fn element_dump_text(view: &ViewState) -> String {
    let mut text = ElementRegistry::from_view(view).dump_lines().join("\n");
    text.push('\n');
    text
}

/// 保存前重收集内嵌采样（与 GUI/MCP/TUI 同一份 `embed_samples::collect`）。
/// 无 `in-process-mcp` 构建时无法调用该模块，保留归档原样。
#[cfg(feature = "in-process-mcp")]
fn refresh_embedded_samples_before_save(
    loaded: &mut Loaded,
    target: &Path,
) -> Result<usize, SaveError> {
    let project_path = loaded.project_dir().unwrap_or_else(|| {
        target
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    });
    let assets: std::collections::BTreeMap<yeban_model::AssetHash, Vec<u8>> =
        loaded.archive.assets.iter().cloned().collect();
    let collected =
        yeban_mcp::domain::embed_samples::collect(&loaded.archive.project, &project_path, &assets)
            .map_err(|fault| SaveError::Io {
                path: target.to_path_buf(),
                action: std::borrow::Cow::Borrowed("collect embedded samples"),
                source: std::io::Error::other(format!("{fault:?}")),
            })?;
    let mut assets = assets;
    for (hash, bytes) in collected.added {
        assets.insert(hash, bytes);
    }
    for hash in collected.pruned {
        assets.remove(&hash);
    }
    loaded.archive.project.embedded_samples = collected.map;
    loaded.archive.assets = assets.into_iter().collect();
    Ok(collected.missing.len())
}

#[cfg(not(feature = "in-process-mcp"))]
fn refresh_embedded_samples_before_save(
    _loaded: &mut Loaded,
    _target: &Path,
) -> Result<usize, SaveError> {
    eprintln!(
        "warning: this build lacks in-process-mcp; embedded samples were not re-collected before save"
    );
    Ok(0)
}

/// `saved:` 行（说清落点、字节数、用过的临时文件、以及**保住的两层**与**来源**）。
fn saved_line(report: &SaveReport, loaded: &Loaded) -> String {
    format!(
        "saved: path={} bytes={} history-bytes={} assets={} temp={} from={}",
        report.path.display(),
        report.bytes,
        loaded.archive.history_dag.len(),
        loaded.archive.assets.len(),
        report.temp_name,
        loaded.source.save_origin(),
    )
}

/// T-FIX-360：随 `exported-wav:` 行一起打印的时长来源读数。
#[derive(Clone, Copy, Debug)]
struct WavDurationInfo {
    source: crate::export_wav::WavDurationSource,
    /// `None` = 工程没有可闻末端（回执里打印 `projectEndSeconds=0`）。
    project_end_seconds: Option<f64>,
    effective_tail_seconds: f64,
    effective_tail_source: &'static str,
}

/// `exported-midi:` 行（说清落点、字节数、**写进 `MThd` 的 PPQ 与格式**、轨道 / 音符数、
fn exported_wav_durability_suffix(warning: Option<&str>) -> String {
    warning.map_or_else(String::new, |value| {
        format!(" durability_warning=\"{}\"", value.replace('"', "\\\""))
    })
}

fn exported_wav_line(
    report: &crate::export_wav::WavExportReport,
    loaded: &Loaded,
    duration: &WavDurationInfo,
) -> String {
    let sfz = if report.sfz_decoded.is_empty() {
        String::new()
    } else {
        let regions: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.regions)
            .sum();
        let samples: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.decoded_samples)
            .sum();
        let silent: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.silent_region_count)
            .sum();
        let missing: Vec<&str> = report
            .sfz_decoded
            .iter()
            .flat_map(|(_, entry)| entry.missing_sample_paths.iter().map(String::as_str))
            .collect();
        let not_loaded: Vec<&str> = report
            .sfz_decoded
            .iter()
            .flat_map(|(_, entry)| entry.not_loaded_sample_paths.iter().map(String::as_str))
            .collect();
        let escaped: Vec<&str> = report
            .sfz_decoded
            .iter()
            .flat_map(|(_, entry)| entry.escaped_sample_paths.iter().map(String::as_str))
            .collect();
        let not_found: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.unreadable_not_found_count())
            .sum();
        let unsupported: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.unreadable_unsupported_format_count())
            .sum();
        let other: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.unreadable_other_count())
            .sum();
        let escape: usize = report
            .sfz_decoded
            .iter()
            .map(|(_, entry)| entry.unreadable_escape_count())
            .sum();
        format!(
            " sfz(tracks={} regions={regions} samples={samples} silent={silent} missing={missing:?} \
             not_loaded={not_loaded:?} escaped={escaped:?} \
             unreadable(not_found={not_found},unsupported={unsupported},other={other},escape={escape}))",
            report.sfz_decoded.len()
        )
    };
    let silent = if report.render_empty {
        " silent=true"
    } else {
        ""
    };
    let fallback = if report.sfz_fallback_sine.is_empty() {
        String::new()
    } else {
        format!(" fallback=sine(missing={})", report.sfz_fallback_sine.len())
    };
    let project_end = duration
        .project_end_seconds
        .map_or_else(|| "0".to_owned(), |seconds| format!("{seconds:.3}"));
    let durability = exported_wav_durability_suffix(report.durability_warning.as_deref());
    let effective_tail = duration.effective_tail_seconds;
    let effective_tail_source = duration.effective_tail_source;
    // T-FIX-2019828 F-01：响度三项进主行（读数复用报告结构体单一定义；
    // 测不出写明确的 none，⛔ 不造零、不静默省略）。
    let true_peak = report
        .true_peak_dbtp
        .map_or_else(|| "none".to_owned(), |value| format!("{value:.6}"));
    let integrated = report
        .integrated_lufs
        .map_or_else(|| "none".to_owned(), |value| format!("{value:.3}"));
    let lra = report
        .loudness_range_lu
        .map_or_else(|| "none".to_owned(), |value| format!("{value:.2}"));
    format!(
        "exported-wav: path={} bytes={} frames={} sample_rate={} channels={} bits={} digest={} \
         source={}{sfz}{fallback}{silent} secondsSource={} projectEndSeconds={} effectiveTailSeconds={:.3} effectiveTailSource={} overwritten={} from={} \
         true_peak_dbtp={true_peak} integrated_lufs={integrated} lra_lu={lra}{durability}",
        report.path.display(),
        report.bytes,
        report.frames,
        report.sample_rate,
        report.channels,
        report.bits,
        report.digest,
        report.source,
        duration.source.as_str(),
        project_end,
        effective_tail,
        effective_tail_source,
        report.overwritten,
        loaded.source.save_origin(),
    )
}

fn exported_midi_line(report: &MidiExportReport, loaded: &Loaded) -> String {
    let format = match report.format {
        MidiFormat::SingleTrack => "single-track",
        MidiFormat::Parallel => "parallel",
    };
    format!(
        "exported-midi: path={} bytes={} ppq={} format={} tracks={} notes={} tempos={} \
         channelsReused={} maxTracksPerChannel={} temp={} overwritten={} \
         controlChanges={} controlChangesByController={} controlChangesSkipped={} \
         controlChangesSkippedByReason={} ccChannelConflicts={} from={}",
        report.path.display(),
        report.bytes,
        report.ppq,
        format,
        report.tracks,
        report.notes,
        report.tempos,
        report.channels_reused,
        report.max_tracks_per_channel,
        report.temp_name,
        report.overwritten,
        report.control_changes,
        cc_distribution_text(&report.control_changes_by_controller),
        report.control_changes_skipped,
        cc_skips_text(&report.control_changes_skipped_by_reason),
        report.cc_channel_conflicts,
        loaded.source.save_origin(),
    )
}

/// `--export-als` 打到 stdout 的损失条目**上限**（超过就截断并明写还剩几条）。
#[cfg(feature = "experimental-als-export")]
pub const MAX_ALS_LOSS_LINES: usize = 20;

/// `exported-als:` 行（说清落点、字节数、映射计数、**损失条数**、用过的临时文件与来源）。
#[cfg(feature = "experimental-als-export")]
/// T-FIX-2005091：把含原生合成器（无 Live 原生等价物）的音轨烘成 sidecar WAV。
#[cfg(feature = "experimental-als-export")]
/// T-FIX-2005472 F-05：烘焙助手对 CLI 与 GUI 同一份（⛔ 不另造第二条烘焙）。
#[cfg(feature = "experimental-als-export")]
pub(crate) fn als_bake_sidecars<B: AsRef<[u8]>>(
    lang: Language,
    project: &yeban_model::YebanProjectV1,
    assets: &[(yeban_model::AssetHash, B)],
    als_path: &Path,
    lines: &mut Vec<String>,
) -> Result<Vec<yeban_render::als::BakedTrackAudio>, CliError> {
    use yeban_model::TrackKind;
    let track_ids: Vec<String> = project
        .tracks
        .iter()
        .filter(|(_, track)| track.kind != TrackKind::Master && !track.devices.is_empty())
        .map(|(track_id, _)| track_id.to_canonical_string())
        .collect();
    if track_ids.is_empty() {
        return Ok(Vec::new());
    }
    let parent_exists = als_path.parent().is_none_or(Path::exists);
    if !parent_exists {
        return Ok(Vec::new());
    }
    let slug = project_name_slug(&project.title);
    let bake_root = als_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".yeban-baked")
        .join(&slug);
    let staging = als_path.with_file_name(format!(".yeban-baked-tmp-{}", std::process::id()));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|error| CliError::ExportAls {
            path: als_path.to_path_buf(),
            source: crate::export_als::AlsExportError::Bake(format!(
                "清理烘焙暂存目录失败: {error}"
            )),
        })?;
    }
    let project_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let report = crate::export_stems::export_stems_with_progress_cancellable(
        lang,
        project,
        &project_path,
        &staging,
        Some(track_ids.as_slice()),
        assets,
        None,
        &mut |_| {},
        None,
        None,
    )
    .map_err(|error| CliError::ExportAls {
        path: als_path.to_path_buf(),
        source: crate::export_als::AlsExportError::Bake(error.reason()),
    })?;
    std::fs::create_dir_all(&bake_root).map_err(|error| CliError::ExportAls {
        path: als_path.to_path_buf(),
        source: crate::export_als::AlsExportError::Bake(format!("创建烘焙目录失败: {error}")),
    })?;
    let duration_ticks = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| {
            placement
                .start_tick
                .saturating_add(placement.duration_ticks)
        })
        .max()
        .unwrap_or(0);
    let mut bakes = Vec::new();
    for stem in &report.stems {
        let source_file = staging.join(&stem.file_name);
        let target_file = bake_root.join(&stem.file_name);
        std::fs::copy(&source_file, &target_file).map_err(|error| CliError::ExportAls {
            path: als_path.to_path_buf(),
            source: crate::export_als::AlsExportError::Bake(format!(
                "落盘烘焙分轨 {} 失败: {error}",
                target_file.display()
            )),
        })?;
        bakes.push(yeban_render::als::BakedTrackAudio {
            track_id: stem.track_id.parse().map_err(|_| CliError::ExportAls {
                path: als_path.to_path_buf(),
                source: crate::export_als::AlsExportError::Bake(format!(
                    "分轨回执里的轨身份无法解析: {}",
                    stem.track_id
                )),
            })?,
            relative_path: format!(".yeban-baked/{slug}/{}", stem.file_name),
            duration_ticks,
        });
    }
    let _ = std::fs::remove_dir_all(&staging);
    lines.push(format!(
        "baked: {} 条（{}）",
        bakes.len(),
        bake_root.display()
    ));
    Ok(bakes)
}

/// 工程名 → sidecar 目录 slug（只留 ASCII 安全字符，其余折叠成 `-`）。
#[cfg(feature = "experimental-als-export")]
fn project_name_slug(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars().take(40) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "project".to_owned()
    } else {
        slug
    }
}

#[cfg(feature = "experimental-als-export")]
fn exported_als_line(report: &crate::export_als::AlsExportReport, loaded: &Loaded) -> String {
    format!(
        "exported-als: path={} bytes={} tracks={} clips={} notes={} losses={} temp={} from={}",
        report.path.display(),
        report.bytes,
        report.mapped_tracks,
        report.mapped_clips,
        report.mapped_notes,
        report.losses.len(),
        report.temp_name,
        loaded.source.save_origin(),
    )
}

/// 把 `--export-als` 的映射损失表变成**给用户看的行**（`D47` 的价值就在这里）。
#[cfg(feature = "experimental-als-export")]
fn als_loss_lines(losses: &[yeban_render::als::AlsLoss]) -> Vec<String> {
    let mut lines = vec![format!("als-losses: count={}", losses.len())];
    for loss in losses.iter().take(MAX_ALS_LOSS_LINES) {
        lines.push(format!(
            "als-loss: entity={} bounced-to-audio={} reason={}",
            loss.entity,
            loss.bounced_to_audio,
            quoted(&loss.reason),
        ));
    }
    if losses.len() > MAX_ALS_LOSS_LINES {
        lines.push(format!(
            "als-losses-truncated: ... and {} more (完整表也在文件的 \
             `<!-- yeban-loss ... -->` 注释里)",
            losses.len() - MAX_ALS_LOSS_LINES
        ));
    }
    lines
}

/// `--export-logic` 打到 stdout 的损失条目**上限**（与 `.als` 同一条纪律）。
#[cfg(feature = "experimental-logic-export")]
pub const MAX_LOGIC_LOSS_LINES: usize = 20;

/// `exported-logic:` 行（说清落点、文件数、映射计数、**损失条数**与来源）。
#[cfg(feature = "experimental-logic-export")]
fn exported_logic_line(report: &crate::export_logic::LogicExportReport, loaded: &Loaded) -> String {
    let bytes: usize = report.files.iter().map(|(_, size)| *size).sum();
    format!(
        "exported-logic: path={} files={} bytes={} regions={} notes={} losses={} from={}",
        report.directory.display(),
        report.files.len(),
        bytes,
        report.mapped_regions,
        report.mapped_notes,
        report.losses.len(),
        loaded.source.save_origin(),
    )
}

/// 把 `--export-logic` 的映射损失表变成**给用户看的行**。
#[cfg(feature = "experimental-logic-export")]
fn logic_loss_lines(losses: &[yeban_render::logic::LogicLoss]) -> Vec<String> {
    let mut lines = vec![format!("logic-losses: count={}", losses.len())];
    for loss in losses.iter().take(MAX_LOGIC_LOSS_LINES) {
        lines.push(format!(
            "logic-loss: entity={} reason={}",
            loss.entity,
            quoted(&loss.reason),
        ));
    }
    if losses.len() > MAX_LOGIC_LOSS_LINES {
        lines.push(format!(
            "logic-losses-truncated: ... and {} more (完整表也在 MetaData.plist 的 \
             `{}` 键里)",
            losses.len() - MAX_LOGIC_LOSS_LINES,
            yeban_render::logic::META_DATA_LOSS_KEY,
        ));
    }
    lines
}

/// 把 `--import-audio` 得到的**容器字节**登记进归档：**CAS 资产池**
fn register_audio_asset(
    archive: &mut ProjectArchive,
    report: &crate::import_audio::AudioImportReport,
) {
    if !archive.assets.iter().any(|(hash, _)| *hash == report.asset) {
        let index = match archive
            .assets
            .binary_search_by(|(hash, _)| hash.as_str().cmp(report.asset.as_str()))
        {
            Ok(index) | Err(index) => index,
        };
        archive
            .assets
            .insert(index, (report.asset.clone(), report.bytes.clone()));
    }

    // ⭐ 索引项与 GUI 导入共用同一定义（`import_audio::asset_metadata`：只留源
    // 文件名、`license` 为 `user-imported`、帧数/采样率填实测值），⛔ 不在此
    // 另拼一份。导入本身已在同一提交声明索引时这里是幂等空操作。
    archive
        .project
        .assets
        .entry(report.asset.clone())
        .or_insert_with(|| {
            crate::import_audio::asset_metadata(
                &report.path,
                &report.asset,
                &report.bytes,
                &report.facts,
            )
        });
}

/// 把行打到 stdout（唯一打印点，保证"返回的"与"打印的"逐行一致）。
pub fn emit(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}

/// 收尾：成功 ⇒ 打印并退出 [`EXIT_OK`]；失败 ⇒ stderr 一行原因 + 对应退出码。
pub fn finish(result: Result<Vec<String>, CliError>) -> ExitCode {
    match result {
        Ok(lines) => {
            emit(&lines);
            ExitCode::from(EXIT_OK)
        }
        Err(
            ref error @ (CliError::SaveCommittedNotDurable { ref lines, .. }
            | CliError::ExportCommittedNotDurable { ref lines, .. }),
        ) => {
            emit(lines);
            eprintln!("yeban-app: {error}");
            ExitCode::from(error.exit_code())
        }
        Err(error) => {
            eprintln!("yeban-app: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}

#[cfg(test)]
mod t2016584_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| (*value).to_string()).collect()
    }

    /// T-FIX-2017205 B2：帮助串必须与实现同口径 —— 速度总是采纳，
    /// 拍号只在空工程采纳（非空工程保留原拍号并记 losses 原因）。
    #[test]
    fn musicxml_help_states_tempo_and_meter_adoption_precisely() {
        let usage = usage_text();
        assert!(
            usage.contains("速度**总是**采纳") && usage.contains("拍号只在**空工程**采纳"),
            "帮助串须写清速度/拍号的采纳条件"
        );
        assert!(
            !usage.contains("速度/拍号随文件落进工程"),
            "旧的一揽子口径会误导非空工程的拍号行为"
        );
    }

    /// T-FIX-2018305（裁决 4776）+ T-FIX-2019771（裁决 5150）：`--wav-bit-depth`
    /// 帮助串须与实现同口径 —— 32f 配 FLAC 响亮拒绝（不降位深），WAV/BW64 平直
    /// TPDF，FLAC 16 位 TPDF+一阶噪声整形、24 位平直 TPDF（固定种子）。
    #[test]
    fn wav_bit_depth_help_states_flac_rejection_and_tpdf_scope() {
        let usage = usage_text();
        assert!(
            usage.contains("32f 配 FLAC 响亮拒绝")
                && usage.contains("WAV/BW64 的 16/24 走平直 TPDF 抖动")
                && usage.contains("FLAC 16 走 TPDF+一阶噪声整形、24 走平直 TPDF (固定种子)"),
            "帮助串须写清 32f/FLAC 拒绝与 TPDF 适用范围"
        );
        assert!(
            !usage.contains("32f 对 FLAC 降为 16 位")
                && !usage.contains("(16/24 走 TPDF 抖动")
                && !usage.contains("FLAC 16/24 确定性舍入不抖动"),
            "旧的降位深/全容器 TPDF/FLAC 无抖动口径不得残留"
        );
    }

    /// T-FIX-2019348（审计 088 F3）：帮助串须登记裸路径入口 —— 等价 --open、
    /// 须已存在文件、与 --open 同给拒绝，与解析器同口径。
    #[test]
    fn usage_states_bare_path_entry() {
        let usage = usage_text();
        assert!(
            usage.contains("裸路径等价 --open")
                && usage.contains("须指向已存在文件, 与 --open 同给会被拒绝"),
            "帮助串须写清裸路径等价 --open 与互斥拒绝"
        );
    }

    #[test]
    fn musicxml_and_midi_same_path_is_refused() {
        let parsed = parse(&args(&[
            "--open",
            "song.yeban",
            "--export-midi",
            "out/song.mid",
            "--export-musicxml",
            "out/./song.mid",
        ]));
        assert!(
            matches!(parsed, Err(ParseError::ExportMusicxmlMidiSamePath)),
            "{parsed:?}"
        );
    }

    #[test]
    fn musicxml_and_midi_different_paths_still_parse() {
        let parsed = parse(&args(&[
            "--open",
            "song.yeban",
            "--export-midi",
            "out/song.mid",
            "--export-musicxml",
            "out/song.musicxml",
        ]));
        assert!(parsed.is_ok(), "{parsed:?}");
    }

    #[test]
    fn usage_lists_import_and_export_format_surfaces_from_single_source() {
        let usage = usage_text();
        for extension in crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
            assert!(
                usage.contains(&format!(".{extension}")),
                "帮助串必须列导入后缀 .{extension}"
            );
        }
        for suffix in crate::export_wav::SUPPORTED_EXPORT_SUFFIXES {
            assert!(
                usage.contains(&format!(".{suffix}")),
                "帮助串必须列导出后缀 .{suffix}"
            );
        }
        assert!(!usage.contains("只吃 PCM/float"), "旧导入口径不得残留");
        assert!(
            !usage.contains("FLAC/OGG 在本入口被明确拒绝"),
            "旧导入拒绝口径不得残留"
        );
    }

    #[test]
    fn musicxml_midi_conflict_message_names_both_switches() {
        let text = ParseError::ExportMusicxmlMidiSamePath.to_string();
        assert!(text.contains("--export-musicxml"), "{text}");
        assert!(text.contains("--export-midi"), "{text}");
        assert!(text.contains("覆盖"), "{text}");
    }
}

#[cfg(test)]
mod t2019358_tests {
    //! T-FIX-2019358 O3：非 Unicode 参数不 panic；空格/中文路径照常打开。

    use super::*;
    use std::ffi::OsString;

    fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yeban-19358-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        let path = dir.join(name);
        std::fs::write(&path, b"fixture").expect("fixture file");
        path
    }

    #[test]
    fn space_and_cjk_bare_paths_open() {
        for name in ["my project.yeban", "我的 工程.yeban"] {
            let path = temp_project(name);
            let raw: Vec<OsString> = vec![path.clone().into_os_string()];
            let (args, raw_paths) = normalize_os_args(&raw);
            let options = parse(&args).expect("bare project path must parse");
            let open = restore_raw_path(&options.open.expect("open set"), &raw_paths);
            assert_eq!(open, path);
        }
    }

    // macOS 文件系统拒绝非法 UTF-8 文件名（Illegal byte sequence），
    // 该 fixture 只能在其它 Unix 上建；解析逻辑本身与平台无关。
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn non_unicode_project_path_is_kept_byte_exact() {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
        let dir = std::env::temp_dir().join(format!("yeban-19358-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        let mut name = b"bad-\xff-project-".to_vec();
        name.extend_from_slice(format!("{}.yeban", std::process::id()).as_bytes());
        let path = dir.join(std::ffi::OsStr::from_bytes(&name));
        std::fs::write(&path, b"fixture").expect("fixture file");

        let raw: Vec<OsString> = vec![path.clone().into_os_string()];
        let (args, raw_paths) = normalize_os_args(&raw);
        assert_eq!(args.len(), 1, "one argument in, one argument out");
        let options = parse(&args).expect("non-unicode project path must parse, not panic");
        let open = restore_raw_path(&options.open.expect("open set"), &raw_paths);
        let restored: Vec<u8> = open.as_os_str().to_os_string().into_vec();
        let expected: Vec<u8> = path.as_os_str().to_os_string().into_vec();
        assert_eq!(restored, expected, "path bytes must survive unchanged");
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_option_is_rejected_loudly() {
        use std::os::unix::ffi::OsStringExt as _;
        let raw: Vec<OsString> = vec![OsString::from_vec(b"--lang=\xff".to_vec())];
        let (args, raw_paths) = normalize_os_args(&raw);
        assert!(raw_paths.is_empty(), "an option is not a path");
        let error = parse(&args).expect_err("non-unicode option must fail loudly");
        assert!(
            matches!(
                error,
                ParseError::UnknownArgument(_) | ParseError::UnknownLanguage(_)
            ),
            "unexpected error variant: {error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_non_unicode_project_path_reaches_the_loader() {
        use std::os::unix::ffi::OsStringExt as _;
        let raw: Vec<OsString> = vec![OsString::from_vec(
            b"/tmp/does-not-exist-\xfe.yeban".to_vec(),
        )];
        let (args, raw_paths) = normalize_os_args(&raw);
        let options = parse(&args).expect("a .yeban path must reach the loader, not the parser");
        let open = restore_raw_path(&options.open.expect("open set"), &raw_paths);
        assert!(
            !open.to_string_lossy().contains(RAW_PATH_TAG),
            "placeholder must be replaced by the original path"
        );
    }

    #[test]
    fn ascii_arguments_pass_through_untouched() {
        let raw: Vec<OsString> = ["--headless", "--lang=en-US"]
            .iter()
            .map(OsString::from)
            .collect();
        let (args, raw_paths) = normalize_os_args(&raw);
        assert_eq!(
            args,
            vec!["--headless".to_owned(), "--lang=en-US".to_owned()]
        );
        assert!(raw_paths.is_empty());
        assert!(parse(&args).expect("plain args parse").headless);
    }
}

#[cfg(test)]
mod t2019226_tests {
    use super::*;
    use crate::input::{Focus, LogicalKey};

    /// 审计 044 N1：F5/F6 任意修饰组合都切视图（登记口径，非收窄）。
    #[test]
    fn f5_f6_resolve_under_every_modifier_combination() {
        let canvas = InputContext::new();
        for any in parser_any_modifier_keys() {
            for bits in 0..16u8 {
                let modifiers = Modifiers {
                    ctrl: bits & 1 != 0,
                    shift: bits & 2 != 0,
                    alt: bits & 4 != 0,
                    meta: bits & 8 != 0,
                };
                assert_eq!(
                    canvas.resolve(any.key, modifiers),
                    Resolution::Action(any.action),
                    "{:?} bits={bits:04b}",
                    any.key
                );
            }
        }
        // 文本焦点：裸 F5 透传给文本控件；命令键+F5 属全局命令，
        // T-FIX-2019625 F6 后一律 ConsumedByIme（不再穿门切视图）。
        let mut text = InputContext::new();
        text.set_focus(Focus::TextInput);
        assert_eq!(
            text.resolve(PhysicalKey::F5, Modifiers::none()),
            Resolution::PassThrough
        );
        assert_eq!(
            text.resolve(PhysicalKey::F5, Modifiers::command_key()),
            Resolution::ConsumedByIme
        );
    }

    /// 审计 044 N2：裸 `+` 与 Cmd/Ctrl++ 同样放大，且别名登记齐全。
    #[test]
    fn plus_spellings_zoom_in_and_are_registered() {
        let canvas = InputContext::new();
        assert_eq!(
            canvas.resolve_logical(LogicalKey::Character('+'), Modifiers::shift()),
            Resolution::Action(Action::ZoomIn)
        );
        assert_eq!(
            canvas.resolve_logical(LogicalKey::Character('+'), Modifiers::command_shift()),
            Resolution::Action(Action::ZoomIn)
        );
        let spellings: Vec<&str> = shortcut_aliases().iter().map(|a| a.spelling).collect();
        assert!(spellings.contains(&"+"), "{spellings:?}");
        assert!(spellings.contains(&"Cmd/Ctrl++"), "{spellings:?}");
        for alias in shortcut_aliases() {
            assert!(
                alias.covered_by.contains(alias.spelling),
                "别名 {} 须写在覆盖行标签里：{}",
                alias.spelling,
                alias.covered_by
            );
        }
    }

    /// 审计 044 N4/N7：直达键 Shift 同按登记、浏览器标签无「预设」。
    #[test]
    fn ui_direct_shift_and_browser_label_registered() {
        for row in ui_shortcut_rows() {
            assert!(row.shift_also_fires, "{}", row.label);
            assert!(row.label.contains("Shift+"), "{}", row.label);
        }
        let browser = shortcut_rows()
            .iter()
            .find(|row| row.action == Action::ToggleBrowser)
            .expect("ToggleBrowser 行");
        assert!(!browser.label.contains("预设"), "{}", browser.label);
        assert!(
            browser.label.contains("全部/音色/效果/采样"),
            "{}",
            browser.label
        );
        // 审计 280 D2：命令面板/菜单标题与策略表同一口径——四枚 chip
        // 全部/音色/效果/采样，不存在预设分类，标题不得再点名预设。
        for (name, slint) in [
            ("modals.slint", include_str!("../ui/modals.slint")),
            ("app.slint", include_str!("../ui/app.slint")),
        ] {
            let title = slint
                .lines()
                .find(|line| {
                    line.contains("toggle-browser") && line.contains("全部/音色/效果/采样")
                })
                .unwrap_or_else(|| panic!("{name}: 浏览器标题须含全部/音色/效果/采样"));
            assert!(!title.contains("预设"), "{name}: {title}");
        }
    }
}

#[cfg(test)]
mod t2019381_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| (*value).to_string()).collect()
    }

    /// T-FIX-2019381 O5：裸路径本身可以含 `=`，整串先按裸路径认，再谈拆开关。
    fn equal_sign_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-cli-19381-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"").unwrap();
        path
    }

    #[test]
    fn bare_path_containing_equal_sign_opens_instead_of_unknown_argument() {
        let path = equal_sign_project("song=live.yeban");
        let parsed = parse(&args(&[path.to_str().unwrap()])).expect("裸路径含 = 须被接受");
        assert_eq!(parsed.open.as_deref(), Some(path.as_path()));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn flag_value_with_equal_sign_still_splits_and_unknown_flags_still_shout() {
        let path = equal_sign_project("A=B.yeban");
        let parsed = parse(&args(&[
            "--open",
            path.to_str().unwrap(),
            "--log-file=/tmp/x.log",
        ]))
        .expect("--open 路径与 --flag=value 并存须解析");
        assert_eq!(parsed.open.as_deref(), Some(path.as_path()));
        assert_eq!(parsed.log_file.as_deref(), Some(Path::new("/tmp/x.log")));
        let error = parse(&args(&["--no-such-flag=1"])).expect_err("未知开关须响亮报错");
        assert_eq!(
            error,
            ParseError::UnknownArgument("--no-such-flag".to_owned())
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

#[cfg(test)]
mod t2019450_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| (*value).to_string()).collect()
    }

    fn project_file() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-cli-19450-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.yeban");
        std::fs::write(&path, b"").unwrap();
        path
    }

    /// T-FIX-2019450（审计 198 D4）：裸 `.yeban` 路径与 `--open` 同给（两序）
    /// 须报专门的互斥错误，文案写明不能同时使用，不再是「`--open` 不接受取值」；
    /// `--open` 给两次仍是 DuplicateOption，不冒充互斥。
    #[test]
    fn bare_path_and_open_conflict_names_the_conflict_in_both_orders() {
        let path = project_file();
        let bare = path.to_str().unwrap();
        for list in [
            args(&["--open", "other.yeban", bare]),
            args(&[bare, "--open", "other.yeban"]),
        ] {
            let error = parse(&list).expect_err("两入口同给须响亮拒绝");
            assert_eq!(error, ParseError::ConflictingOpen);
            let text = error.to_string();
            assert!(
                text.contains("裸 .yeban 路径与 --open 不能同时使用"),
                "文案须写明互斥: {text}"
            );
            assert!(!text.contains("不接受取值"), "旧文案不得残留: {text}");
        }
        let error = parse(&args(&["--open", "a.yeban", "--open", "b.yeban"]))
            .expect_err("--open 给两次须响亮拒绝");
        assert_eq!(error, ParseError::DuplicateOption("--open"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

#[cfg(test)]
mod t2019500_tests {
    //! 审计 252 / 裁决 5078：策略表的**冲突判据**（此前 `shortcut_aliases()` 与
    //! `canonical_modifiers()` 全仓零调用点，表改了无人发现）。
    use super::*;
    use crate::input::{InputContext, LogicalKey};

    /// 已知同格的显式豁免：`(键, 归一修饰, 理由)`。⛔ 只放**已登记**的同格，
    /// 新增一行必须写清为什么同格合法，不得静默放宽。
    const KNOWN_SAME_CELL: &[(PhysicalKey, (bool, bool, bool), &str)] = &[];

    #[test]
    fn every_shortcut_cell_is_unique_under_canonical_modifiers() {
        // 同格在**逻辑键**空间普查（T-FIX-2019938）：策略表行经
        // `PhysicalKey::logical`，界面层直达键经 `LogicalKey::from_text`
        // （`F4` 无逻辑变体 ⇒ `None` 格：解析表里没有这一格、与策略表不可能
        // 同格；第二个 `None` 界面键会在这里撞格响亮失败，逼人先给它
        // 逻辑变体再登记）。修饰位归一共用 `canonical_modifiers` 单定义。
        type Cell = (Option<LogicalKey>, (bool, bool, bool));
        fn claim_cell(
            seen: &mut Vec<(Cell, &'static str)>,
            cell: Cell,
            label: &'static str,
            exempt: bool,
        ) {
            if let Some((_, other)) = seen.iter().find(|(seen_cell, _)| *seen_cell == cell) {
                assert!(
                    exempt,
                    "同一格两种动作未登记：{cell:?} → 「{other}」与「{label}」"
                );
            } else {
                seen.push((cell, label));
            }
        }
        let mut seen: Vec<(Cell, &'static str)> = Vec::new();
        // 界面层直达键先占格（裸键 + Shift 同按格），策略表行不得撞上。
        for row in ui_shortcut_rows() {
            let key = LogicalKey::from_text(row.text);
            claim_cell(
                &mut seen,
                (key, canonical_modifiers(row.modifiers)),
                row.label,
                false,
            );
            if row.shift_also_fires {
                let shifted = Modifiers {
                    shift: true,
                    ..row.modifiers
                };
                claim_cell(
                    &mut seen,
                    (key, canonical_modifiers(shifted)),
                    row.label,
                    false,
                );
            }
        }
        for row in shortcut_rows() {
            let exempt = KNOWN_SAME_CELL.iter().any(|(key, canon, _)| {
                *key == row.key && *canon == canonical_modifiers(row.modifiers)
            });
            claim_cell(
                &mut seen,
                (Some(row.key.logical()), canonical_modifiers(row.modifiers)),
                row.label,
                exempt,
            );
        }
    }

    #[test]
    fn every_shortcut_row_declared_action_matches_parser_census() {
        // 声明⇄解析锁（T-FIX-2019938）：策略表每行声明的动作必须真的被
        // 解析器在该格给出。普查来源是 `parser_census` 单定义（全键 ×
        // 修饰 × 焦点 × 合成态真过一遍），不复制解析逻辑；行 `action`
        // 写错（哪怕宿主认那个动作）在这里红。
        let census = parser_census();
        assert!(!census.is_empty(), "解析普查不得为空");
        for row in shortcut_rows() {
            assert!(
                census.iter().any(|(key, modifiers, resolution)| {
                    *key == row.key
                        && *modifiers == row.modifiers
                        && *resolution == crate::input::Resolution::Action(row.action)
                }),
                "「{}」声明动作 {:?} 在解析普查里没有对应格（键 {:?} 修饰 {:?}）",
                row.label,
                row.action,
                row.key,
                row.modifiers
            );
        }
    }

    #[test]
    fn every_registered_alias_resolves_to_its_own_action() {
        let canvas = InputContext::new();
        assert!(!shortcut_aliases().is_empty(), "别名清单不得为空");
        for alias in shortcut_aliases() {
            assert!(
                !alias.spelling.trim().is_empty(),
                "别名须写明键位拼法：{:?}",
                alias.key
            );
            // 逻辑键入口：`+` / `Cmd/Ctrl++` 在物理键上仍是 Equal 格，靠字符区分。
            let logical = if alias.spelling.ends_with('+') {
                crate::input::LogicalKey::Character('+')
            } else if alias.spelling.chars().count() == 1 {
                crate::input::LogicalKey::Character(alias.spelling.chars().next().expect("单字符"))
            } else {
                alias.key.logical()
            };
            assert_eq!(
                canvas.resolve_logical(logical, alias.modifiers),
                crate::input::Resolution::Action(alias.action),
                "别名 {} 必须真的被解析器命中",
                alias.spelling
            );
        }
    }
}
