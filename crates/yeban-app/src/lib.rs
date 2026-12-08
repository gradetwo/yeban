//! # yeban-app — Slint 桌面主程序
//!
//! Slint 声明式 GUI 宿主 + 后台调度。UI 文件清单以 UI/UX 规范 §8 为准，见
//! `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md` 的裁决 D2。
//!
//! ## 关键约束
//!
//! - `[UI-GRID-004]` / `[ARCH-TOP-002]`：UI 线程与实时音频线程**物理隔离**，
//!   UI 负载绝不阻塞音频回调。
//! - `[ARCH-UI-003]` / `[UI-TEST-003]`：必须支持 `--headless` 与 `SLINT_BACKEND=headless`
//!   无头启动，供 CI 在无显示器环境跑。**实测结论**：Slint 1.18.1 **没有**名为 `headless`
//!   的后端（`SLINT_BACKEND` 只接受 `qt` / `winit` / `linuxkms`，可选 `-software` / `-skia`
//!   之类的渲染器后缀 —— 出处 <https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backends_and_renderers/>）。
//!   因此 `headless` 在 yeban-app 里是**自研哨兵值**：见 [`main`](crate) 所在的 `src/main.rs`。
//! - `[UI-TEST-001]`：自动化寻址只允许语义 Element ID（`track-{i}-fader` / `note-{ulid}-rect`
//!   / `clip-{ulid}-header` / `tab-{name}-button`），严禁绝对像素坐标。
//!   Rust 侧事实源见 [`elements`]。
//! - `[UI-A11Y-001]` / `[UI-A11Y-002]`：物理扫描码绑定 + IME `is_composing` 防护。
//!   策略表见 [`input`]（纯 Rust、零 Slint 依赖，因此可在任何机器上测试）。
//!
//! ## 规范来源 (Normative)
//!
//! - `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md` §1 … §12
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §1 / §8
//!
//! ## 状态
//!
//! **由模型驱动（model-bound）**：界面数据来自 [`bridge`] 对 `YebanProjectV1` 的投影，
//! 经 [`host`] 单向注入 `.slint`。`.slint` 里不再有 `for … in 6` 这类把演示数据
//! 刻进界面的写法 —— 轨道数 / 剪辑数 / 段落数由工程决定。
//! `[elements]` 的语义注册表同样由投影构造，因此它总是与当前工程一致。
//! 卷帘音符的 x / y 由 tick / 音高整数派生，轨道色标由 [`bridge::parse_hex_color`]
//! 解析（非法 / 缺失显式回退）；真实的 `.yeban` 文件经 [`open`] 的容器入口打开，
//! 容器的拒绝原因**原样**上报，绝不退化成空工程。
//!
//! **混音台通道条**（app-mixer 工作线，`[ARCH-UI-002]`）：通道条数 = 工程轨道数，
//! 名字 / 音量 / 声相 / 静音 / 独奏 / 色标来自投影（推子位置 = `TrackV3::volume_db`），
//! 而**电平**来自引擎：实时线程每量子一次批量发布到 SPSC（`yeban-engine` 的生产侧），
//! UI 线程的 [`meters::MeterRuntime`] 用 `drain_latest` 抽干取最新 → [`host::apply_meters`]
//! 写 Slint 属性；`.slint` 侧 `track-{i}-meter` 的 `accessible-label` 携带 dBFS 文本，
//! 因此"界面真的消费了电平"可以被控件树机械验证。引擎的重建（快照 / 队列 / 量子驱动）
//! 由 [`engine_host`] 负责，`.yeban` 的原子落盘（`[ARCH-SEC-004]`）由 [`save`] 负责。
//!
//! **命令行面**（app-cli 工作线）：[`cli`] 是零 Slint 依赖的解析 / 用法 / 报告 / 退出码
//! 实现，`src/main.rs` 只做分发。`--open` 经 [`open`] 打开真工程文档 —— `.yeban` 容器
//! 是**唯一**工程格式（ADR-0001 D43，裸 `project.json` 兼容读路径已删除），
//! `--save-as` 经 [`save`] **原子**落盘，`--export-elements` 把
//! [`elements`] 的注册表原子写到文件；两条路径（GUI / 无窗口）共用同一份报告实现。
//!
//! **MIDI 导出**（app-export-midi 工作线，ADR-0001 D47 的裁决：唯一出口是 app CLI
//! `--export-midi`）：[`export_midi`] 把当前工程投影成 `yeban_render::midi::MidiExport`，
//! 由**那一个** SMF 编码器写成字节后原子落盘 —— 本 crate 里**没有**第二份编码器。
//! 映射表（轨道 → MIDI 轨/通道、`MidiNote` 字段 → 事件、PPQ 口径）写在
//! [`export_midi`] 的模块文档与 `docs/ledger/app-export-midi-notes.md`。
//!
//! **实验性 `.als` 导出**（ADR-0001 D47 的同一条出口，非默认 feature
//! `experimental-als-export`）：[`export_als`] 把当前工程交给 `yeban-render` 的 `als`
//! 模块，把返回值原子落盘并把**映射损失表**逐条打到 stdout —— 本 crate 里**没有**
//! 第二份 `.als` 编码器，也不直接依赖 `flate2`。默认构建里 `--export-als` 是一次
//! 点名 feature 的用法错误（退出码 2），绝不静默忽略。
//!
//! **实验性 Logic Pro `.logicx` 导出**（同一条 D47 出口，非默认 feature
//! `experimental-logic-export`）：[`export_logic`] 把当前工程交给 `yeban-render` 的
//! `logic` 模块，建出 `.logicx` **bundle 目录**，对每个文件走**同一份**原子落盘实现，
//! 并把**映射损失表**逐条打到 stdout —— 本 crate 里**没有**第二份 `ProjectData` 编码器，
//! 也不认识 bplist00。默认构建里 `--export-logic` 同样是一次点名 feature 的用法错误。
//! ⚠ 该 feature **没有可选依赖**，因此默认依赖图一位不变。
//!
//! 仍未接线的部分（走带 / Op 归约 / 设备链 / 自动化 / 声卡宿主 / UI→模型写入）
//! 逐条记在 `docs/ledger/app-mixer-notes.md` §7 与 `docs/ledger/app-binding-notes.md`
//! 的未实现项里；命令行的边界与未实现项记在 `docs/ledger/app-cli-notes.md`。
#![deny(missing_docs)]

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod audio_clip;
// ⭐ **发布装载的后台线程**（CODE_AUDIT_REPORT P0-7）：SFZ 摊平与音频解码
// 移出 UI 线程，结果经通道回主线程入缓存；每台宿主一条，懒启动。
pub mod arm_worker;
// ⭐ **控制侧音频片段注入**（任务单 `#136`）：`ClipContent::Audio` 的字节 ⇒ 引擎
// `AudioPcm` ⇒ `EngineSnapshot::with_audio_asset`，按 `AssetHash` 缓存解码结果。
pub mod audio_inject;
pub mod audition;
pub mod automation;
pub mod bridge;
// ⭐ 鼓机**步进网格**（`T-FIX-2005427`）：直接读写生成 loop 的 MIDI 片段，
// 开关步 / 改 pattern 长度都落成可撤销的模型 `Op`。
pub mod demo_download;
pub mod drum_pattern;
// ⭐ T-FIX-2005006：demo 工程打开前补齐缺失音源（计划层；下载走既有安装腿）。
pub mod demo_sounds;
pub mod vst3_catalog;
// ⭐ **内置音源清单**（音源管理的「内置音源」区）：读 `assets/samples/manifest.json`，
// 拼 GitHub 归档直链，交给 `sound_library` 的既有安装腿。⛔ 不手写第二份清单。
pub mod builtin_sounds;
// ⭐ **缺音源的友好引导**（打开工程时）：算出"哪条轨缺哪件、能不能一键装回来"。
pub mod clap_live;
pub mod cli;
pub mod debug_out;
pub mod vst3_live;
// ⭐ 工程脏标记的**纯逻辑层**（T-FIX-208）：saved_head 保存点 + 头指针脏判定。
// 零 Slint 依赖，因此判据能在本机真跑；Slint 属性 / 三选对话框接线都在 host / main。
pub mod autosave;
/// 草稿写盘的单通道后台线程（L-02 / T-FIX-2012209）。
pub mod autosave_worker;
pub mod dirty_guard;
pub mod elements;
pub mod engine_host;
/// Rust 侧用户可见错误的词表查询层（T-FIX-2003067）。
pub mod i18n;
// ⭐ 冻结烘焙（T-FIX-2005088，冻结 S2）：离线渲染入口住在 `yeban-mcp`，那条依赖边
// 只在 `in-process-mcp`（默认开）下存在 ⇒ 本模块同门；未编译该 feature 的构建里
// 冻结轨回退 live 声源（见 `engine_host::arm_frozen_tracks_into_snapshot` 的另一臂）。
#[cfg(feature = "in-process-mcp")]
pub mod freeze_bake;
pub mod missing_sounds;
pub mod smart_download;
// ⭐ **效果器参数契约（任务单 `#157`）—— 与 `yeban-mcp` **字面上同一份源码**。
//
// 设备机架要回答两件必须由契约回答的事：⭐ ① 某个参数名**引擎认不认**（"已识别 /
// 未识别"）；⭐ ② 低架增益的**值域**（滑块两端的物理范围）。这两件事的唯一事实源是
// `crates/yeban-mcp/src/effect_params.rs`（`#156` 首发 58 个拼写，现表 141 个拼写 + 钳制域），
// 而这里**不**直接依赖 `yeban-mcp` 这个包：那条边是
// `optional`／`in-process-mcp`（历史上是 `Cargo.toml` 的 MUST-GATE-009 第一道开关；
// 2026-11-12 裁决后为默认边，ADR-0072），`--no-default-features` 构建仍无此边，
// 故本模块不靠它。
//
// ⇒ 这里用 `#[path]` 把**那一份**源码装进来（与 `src/undo.rs` 装
// `yeban-mcp/src/undo_session.rs`、`src/project_lock.rs` 装 `yeban-mcp/src/domain/lock.rs`
// 是**同一条**既有手法），于是：
//
// * `cargo tree -p yeban-app -e normal --locked | grep -c yeban-mcp` 仍然 **0**
//   （没有新增包依赖边）；
// * 界面侧**没有**第二份参数名 / 范围表 —— 改契约时 UI 被动跟着变，不会漂移；
// * ⚠ 它今天的**家**还在 `yeban-mcp`；把这份契约上提到 `yeban-model` 一层、
//   让 MCP 与 UI 都从模型读，属 **S6**（本单登记，⛔ 不做）。
pub mod audio_slicer;
#[path = "../../yeban-mcp/src/effect_params.rs"]
pub mod effect_params;
pub mod export_als;
pub mod export_failure_code;
pub mod export_logic;
pub mod export_midi;
pub mod export_wav;
// ⭐ **原生文件对话框的唯一能力面**（任务单 `#86` 乙）：`FilePicker` trait ＋ `rfd` 实现。
// 判据靠替换它来测"对话框被调用了 / 选了路径 ⇒ 模型被提交"。
pub mod file_picker;
// T-FIX-1120：Windows 保存对话框的「完整路径」解析与校验（纯函数，跨平台可测）。
pub mod save_path;
// T-FIX-1120：Windows 保存对话框（只在 Windows 编译；其它平台仍走 `rfd`）。
pub mod headless_idle;
#[cfg(windows)]
mod win_save_dialog;
// 帮助系统（line/onboarding-help）：状态存储 / 手册 / 课程判定 / 宿主应用层。
pub mod audio_import_async;
pub mod help;
pub mod help_state;
pub mod host;
pub mod import_audio;
#[cfg(target_os = "macos")]
pub mod macos_drop;
pub mod silence_check;
// ⭐ **真导入 `.logicx`**（任务单 `#149`，刀 2）：读 `yeban-render` 的只读探针读数，
// 建 `YebanProjectV1`，原子落成 `.yeban`。非默认 feature `experimental-logic-import`；
// 默认构建里这个模块**不存在**（`yeban-render` 的 `logic_read` 也关着）。
// ⚠ 轨道归属：**实测**（摆放事件 `+0x14`；8 台 651/864 条可绑定），余下 213 条
// 仍 provisional；逐字读数见该模块头。
pub mod export_musicxml;
#[cfg(feature = "experimental-logic-import")]
pub mod import_logic;
pub mod import_midi;
pub mod import_musicxml;
pub mod input;
pub mod lessons;
pub mod lyrics_export;
pub mod manual;
pub mod meters;
pub mod metronome;
pub mod midi_in;
// ⭐ **旧 `.groove` ⇒ 新 `.yeban` 的最小迁移器**（任务单 `#146`，`HD-64` 裁决 A）。
// 旧格式是 **JSON**（`groove-project` v1/v2）⇒ 本模块把它映射成 `YebanProjectV1`
// 并走 `save::save_archive_file` 落成容器；⛔ 不改旧文件、⛔ 不碰历史清理。
pub mod migrate_groove;
// [ARCH-RT-001] Hardware events use the existing bounded control-side pump.
#[cfg(feature = "midi-input")]
pub mod midi_live;
pub mod midi_notes;
// ⭐ **MIDI learn 最小绑定面**（T-FIX-2012511，缺口 MIO-G04）：CC ⇒ 选中轨
// 音量 / 声相的绑定表 + 映射 + 持久化形状（纯逻辑，不依赖 midi-input
// feature，供 `settings.rs` 与 `midi_settings.rs` 共用）。
pub mod midi_learn;
/// Physical MIDI output settings (T-FIX-2012328, minimal outlet).
pub mod midi_output;
pub mod midi_settings;
pub mod open;
// ⭐ `[ARCH-REC-001]` 的最后一段：**真设备输入源** ＋ 可注入的工厂缝（任务单 `#88`）。
// 它把"按录音键录到的是静音"从"**没人喂**的偶然"变成"要么真设备源、要么**显式**选静音腿"。
pub mod record_device;
pub mod record_wav;
// ⭐ **录音落点**（任务单 `#132`，`#130` 分层分析的 L2 ＋ L3）：把停录后落盘的 WAV
// 变成 `Op::AddClip` ＋ 容器资产池的字节（`assets/{sha256}`）。纯函数
// `plan_recording` 让"WAV → 资产 ＋ clip"可以在无桌面会话下被判。
pub mod record_landing;
pub mod render_core;
// ⭐ **路径 ⇒ 已摊平 SFZ 的控制侧缓存**（任务单 `#80`：实时／GUI 发布点的读盘复用）。
pub mod sfz_cache;
pub mod sfz_load;
pub mod sfz_load_details;
// 工程文件的 `.yeban.lock` —— **与 `yeban-mcp` 字面上同一份源码**（`#[path]` 共享）。
// `ROAD-M4-008` 选项 (a) 第三片：GUI 的保存路径与领域 MCP 参与**同一把**建议锁。
// 它没有 feature 门：`--save-as` 在**默认构建**里也是写路径（见该模块的文档）。
pub mod project_lock;
// ⭐ **插件与 ARA 面板的纯 Rust 侧**（T-FIX-83）：扫描 / 验证加载 / ARA registry。
// 与 MCP 工具同一套 `yeban-plugin-host` 校验与错误原文；Slint 写属性在 host。
pub mod plugin_panel;
// ⭐ **活插件实例登记表 ＋ 保存前状态重抓钩子**（T-FIX-534）：编辑器持有活实例后的
// 登记入口与工程保存流程的 `save_state` 重抓线；登记表恒空 ⇒ 钩子空转（路径就绪）。
pub mod plugin_live;
// AI 提案抽屉的**读面**（`Domain.proposals` → 界面属性, ⛔ 不发明第二份权威）。
// 没有 feature 门：默认构建里它读不到来源, 于是恒给"没有来源"那句**真话**（见模块文档）。
pub mod proposals;
pub mod recovery;
pub mod save;
/// 最小设置存储：平台配置目录下 `yeban/settings.json`。存九项 ——
/// `language`、`theme`、`layout`、`recent_projects`、`help`、`debug_output`、
/// `audio_output_device`、`audio_input_device`、`scroll_in_play`（line/ui-window-state 在
/// version 1 内加键扩展，同一文件、同一模块，不另起设置文件）。
pub mod settings;
pub mod startup_chooser;
// **用户在界面上按的"保存工程"**（`ROAD-M4-008` 选项 (a) 剩下的"保存 UI"缺口）。
// 产品路径上的普通模块：它只拿 `save::save_project_file` 与（有 feature 时）
// `ProjectAuthorityHandle::save_to`，因此**不**把 dev-dependency 的测试装配拉进发行图。
// 见该模块文档的"为什么是一个函数而不是搬 `live_surface.rs`"。
pub mod sample_editor;
pub mod samples;
// ⭐ **音源管理**（line/sound-library-manager）：已安装音源库扫描、
// 可下载目录（yeban-extras `sounds/catalog.json`）拉取与解析、包下载
// （SHA-256 + 大小对账后才装）、解包安装与删除的纯逻辑层；界面在
// `ui/dialogs/sound_library_dialog.slint`，接线在 `host`。
pub mod save_action;
pub mod scene;
// ⭐ **SFZ Doctor**：非官方（无包标记）用户音源的体检 + 自动修复——
// 大小写采样路径建链接、越界操作码钳值、引擎探针回路；只在用户在
// 音源管理里确认后才跑，判据与记录口径见模块内文档。
pub mod sfz_doctor;
pub mod sound_library;
// ⭐ **整曲多层可视化总览图（Song Overview）Phase 1 UI 面板**：stub view-model +
// 4 项核心交互的接线（点击跳转 / 视口联动框 / 图层胶囊 / 悬停读数）。
// 数据是按设计稿 §8.2 列式形状造的固定假数据；dsp 分析线落地后换真实映射。
// 面板的 A/B 对比与 provider 复用 `yeban-mcp` 领域函数，依赖边只在
// `in-process-mcp` 下存在 ⇒ 与 `mcp_mount` 同一道 cfg 门。
#[cfg(feature = "in-process-mcp")]
pub mod song_overview;
// ⭐ Hub #711：OTCP 音高校正 / 自动相位对齐的 GUI 接线（复用 yeban-mcp 领域函数）。
#[cfg(feature = "in-process-mcp")]
pub mod otcp_gui;
#[cfg(feature = "in-process-mcp")]
pub mod phase_align_gui;
// 工程模板机制（照 Logic：模板 = 存进模板目录的工程文件；三级分类
// 曲风 / 子曲风 / 模板名；纯函数层，界面接线在 `host::wire_project_templates`）。
pub mod templates;
pub mod undo;
// 屏幕工作区读取与窗口尺寸收敛（T-FIX-224 / ISS-MWTUUI0U-3599DC）：
// `.slint` 的 preferred 1600×920 是常量，与屏幕无关 ⇒ 150% DPI 小屏上底部
// 动作行与状态栏落屏外。本模块只读工作区、只算尺寸，调用点在 `host`。
pub mod work_area;
// ⭐ ADR-0076 B1：音频片段波形峰值的会话缓存（后台解码 + 固定分辨率信封）。
pub mod waveform_cache;

// ---------------------------------------------------------------------------
// 形态 A 的运行态挂载 (默认 feature `in-process-mcp`, 2026-11-12 裁决起) [ROAD-M4-001, MUST-GATE-009]
// ---------------------------------------------------------------------------
// 单独一个 `cfg` 门而不是"模块里再判 feature": `--no-default-features` 构建**看不到**这个模块,
// 也就看不到 `yeban-mcp` 这个依赖 (依赖边由 `[features]` 的 `dep:yeban-mcp` 拉进来)。
// 这曾是「发行物默认关」在源码层面的落点; 裁决 (ADR-0072) 后默认构建看得到它,
// `cfg` 门保留给整组关闭的构建 —— 与 `ui-test-port` 是同一套做法。
#[cfg(feature = "in-process-mcp")]
pub mod mcp_mount;

// 整曲总览图 / 自动相位对齐的真实 provider（设计稿 §8，Phase 1）住在
// `yeban-mcp`（`yeban_mcp::song_overview_provider` /
// `yeban_mcp::phase_align_auto_provider`）：两种形态共用同一份实现，
// 本 crate 只在挂载时构造并注入（见 `mcp_mount::session_dispatcher`）。

/// `--export-song-overview`：总览图的**批处理**出口。
///
/// 与 `song_overview_provider` 同一个 `cfg` 门 —— 它产出的 JSON 就是
/// `get_song_overview` 的 `data`（§8.2 的 structs 与取整函数都住在 `yeban-mcp`，
/// 那个依赖边只在 `in-process-mcp` 下存在）。未编译该 feature 的构建里
/// （`--no-default-features`）这个开关**存在但会拒绝**（用法错误，见
/// `cli::ParseError::SongOverviewNotCompiled`）；默认构建自 2026-11-12 起
/// 已编译该 feature，开关直接可用。
#[cfg(feature = "in-process-mcp")]
pub mod song_overview_export;

/// `--apply-ops`：批量编辑（ops）的**批处理**出口。
///
/// 与 `song_overview_export` 同一个 `cfg` 门 —— 执行管线（`parse_ops` /
/// `compile` / `UndoPort` 提交）全住在 `yeban-mcp`，那个依赖边只在
/// `in-process-mcp` 下存在。未编译该 feature 的构建里（`--no-default-features`）
/// 这个开关**存在但会拒绝**（用法错误，见 `cli::ParseError::ApplyOpsNotCompiled`）；
/// 默认构建自 2026-11-12 起已编译该 feature，开关直接可用。
#[cfg(feature = "in-process-mcp")]
pub mod apply_ops;

/// `--export-stems`：分轨导出的**批处理**出口。
///
/// 与 `song_overview_export` 同一个 `cfg` 门 —— 渲染与落盘（`stems::export` /
/// `stems::write`）全住在 `yeban-mcp`，那个依赖边只在 `in-process-mcp`
/// 下存在。未编译该 feature 的构建里（`--no-default-features`）这个开关
/// **存在但会拒绝**（用法错误，见 `cli::ParseError::ExportStemsNotCompiled`）；
/// 默认构建自 2026-11-12 起已编译该 feature，开关直接可用。
#[cfg(feature = "in-process-mcp")]
pub mod export_stems;

// ---------------------------------------------------------------------------
// 生产窗口的运行期重投影钩子 (`ROAD-M4-008` 选项 (a) 第 (b) 项, 2026-10-06)
// ---------------------------------------------------------------------------
// 与 `mcp_mount` 同一个 `cfg` 门：没有控制面就没有"会话侧"，也就没有要重投影的权威。
// `--no-default-features` 构建里这个模块**不存在**；默认构建自 2026-11-12
// 负责人裁决起含它（ADR-0072），产品二进制的依赖图随之包含 `yeban-mcp`。
pub mod ui_latency;
pub mod ui_scheduler;
pub mod ui_timing;

#[cfg(feature = "in-process-mcp")]
pub mod reproject;

// ---------------------------------------------------------------------------
// UI 控制面的产品入口 (非默认 feature `ui-mcp-http`) [ARCH-UI-004, MUST-GATE-009]
// ---------------------------------------------------------------------------
// 与 `in-process-mcp` 是**两条**依赖边、**两个**方法命名空间 (`yeban_*` vs `ui/*`)、
// **两个**端点路径 (`/mcp` vs `/ui-mcp`)。共同的只有安全模型本身 (同一个
// `yeban_mcp::security` 的令牌 / 0600 文件 / 环回断言 / 报文层) —— 那是**复用**，
// 不是第二份实现。
//
// `live_surface.rs` 在这条 feature 下**同时**是产品模块：它此前只被测试目标用
// `#[path]` 装进去（`crates/yeban-app/tests/live_ui_mcp.rs`），文件头的"固有代价"一节
// 早就写明了升级路径 —— "加一个非默认 feature + 把依赖从 dev 段挪到 optional 段"。
// 现在两条路都在：测试目标走 `#[path]`，产品走这里。
#[cfg(feature = "ui-mcp-http")]
pub mod live_surface;

// `src/live_surface.rs` 里的每个跨模块引用都写成 `yeban_app::…` **绝对路径** —— 这不是风格，
// 是它同时被两处编译的必然结果：产品库（`crate::live_surface`）与测试目标
// （`tests/live_ui_mcp.rs` 的 `#[path] mod live;`，那里的 `yeban_app` 是一个**外部** crate）。
// 在库内编译时，这个别名让同一串路径继续解析到本 crate 根。
//
// 只在真用到它的 feature 下加：feature 关着时没有任何模块引用这个别名，
// 而 `rust_2018_idioms` 的 `unused_extern_crates` 会把一个用不上的别名报成警告
// （本仓库 `-D warnings` ⇒ 硬错误）。
#[cfg(feature = "ui-mcp-http")]
extern crate self as yeban_app;

/// `--enable-ui-mcp-http` 的执行体（挂载 + 服务 + 停机）。
///
/// 默认构建里这个模块**不存在**（`yeban-ui-mcp` 那条依赖边也关着），
/// 因此产品二进制的依赖图与监听循环一位没变。
#[cfg(feature = "ui-mcp-http")]
pub mod ui_mcp_serve;

/// `build.rs` 里 `slint_build::compile("ui/app.slint")` 生成的 Slint 组件类型。
///
/// 生成机制（已核验）：`slint-build` 把 `ui/app.slint` **及其 `import` 到的全部文件**
/// 编译进**一个**生成文件，写到 `$OUT_DIR/<根文件 stem>.rs`，并把绝对路径放进
/// `cargo:rustc-env=SLINT_INCLUDE_GENERATED`；`slint::include_modules!()` 就是
/// `include!(env!("SLINT_INCLUDE_GENERATED"))`。因此这里 `include!` 之后，`app.slint`
/// 导出的 `MainWindow` 就是 [`ui::MainWindow`]。
///
/// 出处：<https://docs.rs/slint-build/1.18.1/src/slint_build/lib.rs.html>（514-559 行）
/// 与 <https://docs.rs/slint/1.18.1/slint/macro.include_modules.html>。
///
/// ## 为什么包一层模块并挂一串 `allow`
///
/// 生成代码是**第三方产物**：它既不遵守本仓库的 `#![deny(missing_docs)]`，也不保证
/// 通过 `[workspace.lints] clippy::all = "deny"`。把这几个 `allow` 收在这一个模块里，
/// 好过在 crate 根放松全局 lint 策略 —— 后者会让本 crate 的**手写**代码也失去约束。
///
/// 边界：这些 `allow` 只覆盖 `slint::include_modules!()` 展开出来的那一棵子树。
#[allow(missing_docs, clippy::all, rust_2018_idioms)]
pub mod ui {
    #![allow(missing_docs, clippy::all, rust_2018_idioms)]

    slint::include_modules!();
}
