//! TUI 应用状态与动作分发。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use yeban_app::bridge::{self, BuiltinEffect, NewTrackKind};
use yeban_app::engine_host::{
    EditMark, EngineHost, LoopPlan, PublishOutcome, SceneLaunchDisposition, SceneLaunchRequest,
};
use yeban_app::export_wav::{WavExportOptions, WavMeasurement, measure_master_samples};
use yeban_app::import_audio::{AudioImportOptions, AudioImportReport};
use yeban_app::import_midi::MidiImportOptions;
use yeban_app::input::{Action, InputContext, MixerParam, MsStep, Resolution, View};
use yeban_app::project_lock::lock::{LockError, LockGuard, LockMode, lock_path};
use yeban_app::record_device::InputSourceFactory;
use yeban_app::record_landing::{
    RecordTarget, armed_track_ids, land_recording_at, resolve_record_target,
};
use yeban_app::record_wav::{RecordOptions, RecordPlan, Recorder};
use yeban_app::undo::{ActionOutcome, UiAction, UndoPort};
use yeban_engine::meter::{MeterCollector, MeterFrame};
use yeban_engine::ring::TransportCommand;
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_mcp::undo_session::MAX_STEPS;
use yeban_model::AssetHash;
use yeban_model::builtin_instrument::{
    BUILTIN_INSTRUMENT_NAME, BUILTIN_INSTRUMENT_PARAMS, builtin_instrument_device,
};
use yeban_model::container::ProjectArchive;
use yeban_model::ids::EntityId;
use yeban_model::music::CurveType;
use yeban_model::music::MidiNote;
use yeban_model::ops::Op;
use yeban_model::project::{
    AutomationPoint, AutomationTarget, ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition,
    DeviceKind, MAX_BPM, MIN_BPM, SceneV3, TrackKind, YebanProjectV1,
};

use crate::alignment::{
    AiDrawerState, AuditionMode, AutosaveState, ConsoleTab, LoudnessSnapshot, WaveformCache,
    parse_tool, tool_label,
};
use crate::keymap::{Mode, Pane, ViMachine, ViMotion, ViOutcome, to_logical};
use crate::sound::{SoundPanel, SoundRow};

/// 一次导出 WAV 的证据读数（回执与测试用）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReceipt {
    /// 落盘字节数。
    pub bytes: u64,
    /// 渲染帧数。
    pub frames: u64,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 位深（bits per sample）。
    pub bits: u16,
    /// 写盘前浮点母带的只读测量；`None` = 采样率不受 BS.1770 支持或没有完整帧。
    pub measurement: Option<WavMeasurement>,
    /// 持久化警告（T-FIX-2008422）：落盘时 rename 成功、目录项刷盘失败的文案；
    pub durability_warning: Option<String>,
}

impl ExportReceipt {
    /// 底栏那条可读的实测行（真峰值 / 积分响度 / LRA ＋ 口径与不可测原因）。
    #[must_use]
    pub fn measurement_line(&self) -> String {
        measurement_line(self.sample_rate, 2, self.frames, self.measurement)
    }
}

/// 显示层使用的真峰值参考上限（dBTP）。
pub const PLATFORM_TRUE_PEAK_REFERENCE_DBTP: f32 = -1.0;

/// 把一次测量渲染成 TUI 底栏可读的一行。
#[must_use]
pub fn measurement_line(
    sample_rate: u32,
    channels: usize,
    frames: u64,
    measurement: Option<WavMeasurement>,
) -> String {
    let rate_khz = f64::from(sample_rate) / 1000.0;
    let seconds = if sample_rate == 0 {
        0.0
    } else {
        frames as f64 / f64::from(sample_rate)
    };
    let Some(measured) = measurement else {
        let reason = if frames == 0 {
            "无完整帧"
        } else {
            "采样率不在 BS.1770 K 加权支持集（44.1/48/88.2/96/192 kHz）"
        };
        return format!("实测 · 不可测：{reason} · 口径 {rate_khz:.1} kHz/{channels}ch");
    };
    let true_peak = measured.true_peak_dbtp.map_or_else(
        || {
            if frames == 0 {
                "不可测（无音频）".to_owned()
            } else {
                "不可测（全静音）".to_owned()
            }
        },
        |peak| {
            let delta = peak - PLATFORM_TRUE_PEAK_REFERENCE_DBTP;
            let judge = if delta > 0.0 {
                format!("超参考 {delta:.2} dB")
            } else if delta < 0.0 {
                format!("低于参考 {:.2} dB", -delta)
            } else {
                "正好等于参考".to_owned()
            };
            format!(
                "{peak:+.2} dBTP（参考上限 {PLATFORM_TRUE_PEAK_REFERENCE_DBTP:.1} dBTP，\
                 {judge}；仅判读）"
            )
        },
    );
    let integrated = measured.integrated_lufs.map_or_else(
        || {
            if seconds < 0.4 {
                "不可测（短于 400 ms 积分窗）".to_owned()
            } else if measured.true_peak_dbtp.is_none() {
                "不可测（全静音）".to_owned()
            } else {
                "不可测（未过绝对门限）".to_owned()
            }
        },
        |lufs| format!("{lufs:+.1} LUFS"),
    );
    let lra = measured.loudness_range_lu.map_or_else(
        || {
            if seconds < 3.0 {
                "不可测（短于 3 s）".to_owned()
            } else {
                "不可测（无过门限短时值）".to_owned()
            }
        },
        |lu| format!("{lu:.1} LU"),
    );
    format!(
        "实测 · 真峰值 {true_peak} · 积分 {integrated} · LRA {lra} · \
         口径 {rate_khz:.1} kHz/{channels}ch · 积分窗 400 ms/LRA 3 s"
    )
}

/// 一条语义行（T-FIX-86③）：角色 / 标签 / 序，**与 GUI 同一套角色词**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticRow {
    /// 稳定语义 ID（`tui-track-3` 这类；判据按它定位）。
    pub id: String,
    /// 无障碍角色（`list` / `list-item` / `groupbox` …）。
    pub role: &'static str,
    /// 人类可读标签（与界面上显示的文本同源）。
    pub label: String,
    /// 在同角色兄弟里的序（0 起）。
    pub index: usize,
}

/// 工程信息面读数（T-FIX-86①②）：契约版本 + 960 PPQ 时钟 + EntityId + 规模。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    /// 工程标题。
    pub title: String,
    /// 工程身份（`YebanProjectV1::id`，ULID 文本）。
    pub id: String,
    /// 文档 schema 版本。
    pub schema_version: u32,
    /// 最低读取器版本。
    pub min_reader_version: u32,
    /// 写入器版本串。
    pub writer_version: String,
    /// `check_readable` 的结论（`Err` 带原文；`:info` 照实写）。
    pub readable: Result<(), String>,
    /// 每四分音符 tick 数（模型常量 `yeban_model::ids::PPQ`）。
    pub ppq: u64,
    /// 每拍 tick 数（按拍号分母换算）。
    pub ticks_per_beat: u64,
    /// 每小节 tick 数。
    pub bar_ticks: u64,
    /// 拍号分子。
    pub numerator: u8,
    /// 拍号分母。
    pub denominator: u8,
    /// 工程总小节数。
    pub total_bars: usize,
    /// 工程总长（tick）。
    pub length_ticks: u64,
    /// 音轨数（含主总线）。
    pub tracks: usize,
    /// 片段数（池条目）。
    pub clips: usize,
    /// 容器路径（`None` = 内存里的演示工程）。
    pub source: Option<String>,
    /// 选中轨（身份 + 名）。
    pub selected_track: Option<(String, String)>,
    /// 小节光标（0 起）。
    pub cursor_bar: usize,
    /// 循环开关（TUI 镜像，与 GUI `cycle_enabled` 同口径）。
    pub loop_enabled: bool,
    /// 节拍器（工程 `TransportConfig` 当前值）。
    pub metronome_enabled: bool,
    /// 预备拍小节数（工程 `TransportConfig` 当前值）。
    pub count_in_bars: u8,
}

impl ProjectInfo {
    /// 工程信息面文本（`:info` 的四行；判据与界面共用这一份）。
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let contract = match &self.readable {
            Ok(()) => "可读（check_readable 通过）".to_owned(),
            Err(reason) => format!("不可读（{reason}）"),
        };
        let source = self
            .source
            .clone()
            .unwrap_or_else(|| "内存演示工程（尚未落盘）".to_owned());
        let selected = self.selected_track.as_ref().map_or_else(
            || "未选中轨".to_owned(),
            |(id, name)| format!("轨「{name}」 {id}"),
        );
        vec![
            format!("工程「{}」 · 身份 {} · 容器 {source}", self.title, self.id),
            format!(
                "契约 schema {} · minReader {} · writer {} · {contract}",
                self.schema_version, self.min_reader_version, self.writer_version
            ),
            format!(
                "时钟 {} PPQ · 每拍 {} tick · 每小节 {} tick · {}/{} · 长度 {} 小节 / {} tick",
                self.ppq,
                self.ticks_per_beat,
                self.bar_ticks,
                self.numerator,
                self.denominator,
                self.total_bars,
                self.length_ticks
            ),
            format!(
                "规模 {} 轨 · {} 片段 · 选中 {selected} · 光标第 {} 小节",
                self.tracks,
                self.clips,
                self.cursor_bar + 1
            ),
            format!(
                "走带 循环 {} · 节拍器 {} · 预备拍 {} 小节（与 GUI 同一份工程配置）",
                if self.loop_enabled { "开" } else { "关" },
                if self.metronome_enabled { "开" } else { "关" },
                self.count_in_bars
            ),
        ]
    }
}

/// 鼓机生成请求（`yeban_generate_drum_pattern` 的参数面；缺省与 GUI / MCP 同口径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrumRequest {
    /// 风格预置 id（`yeban_theory::factory_drum_style_ids()` 之一）。
    pub style: String,
    /// 生成小节数（1..=16）。
    pub bars: u32,
    /// 复杂度旋钮（0..=100，密度/鬼音）。
    pub complexity: u8,
    /// 强度旋钮（0..=100，力度层级）。
    pub intensity: u8,
    /// 摇摆千分比（500..=1000）；`None` = 用风格预置定值。
    pub swing_permille: Option<u16>,
    /// 种子（鬼音哈希的盐；同种子同参数逐字节可复现）。
    pub seed: u64,
    /// 是否在最后一小节落 fill。
    pub fill: bool,
}

impl Default for DrumRequest {
    fn default() -> Self {
        Self {
            style: String::new(),
            bars: 4,
            complexity: 50,
            intensity: 80,
            swing_permille: None,
            seed: 0,
            fill: true,
        }
    }
}

impl DrumRequest {
    /// 范围校验（与 MCP `plan_generate_drum_pattern` 同一批判据与同一批文案）。
    fn validate(&self) -> Result<(), String> {
        if !(1..=16).contains(&self.bars) {
            return Err(format!(
                "`bars` 必须是 1..=16 的整数, 实际收到 {}",
                self.bars
            ));
        }
        if self.complexity > 100 {
            return Err(format!(
                "`complexity` 必须是 0..=100 的整数, 实际收到 {}",
                self.complexity
            ));
        }
        if self.intensity > 100 {
            return Err(format!(
                "`intensity` 必须是 0..=100 的整数, 实际收到 {}",
                self.intensity
            ));
        }
        if let Some(swing) = self.swing_permille
            && !(500..=1000).contains(&swing)
        {
            return Err(format!(
                "`swingPermille` 必须是 500..=1000 的整数, 实际收到 {swing}"
            ));
        }
        Ok(())
    }
}

/// 一次诊断包导出的读数（命令回执与测试用；字段与 `yeban_diagnostics::BundleReport` 同名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsReceipt {
    /// 落盘的 `.zip` 路径。
    pub path: PathBuf,
    /// 压缩包字节数。
    pub bytes: u64,
    /// 压缩包自身的 `sha256`。
    pub sha256: String,
    /// 包内条目名（含 `MANIFEST.txt` 自身；顺序即写出顺序）。
    pub entries: Vec<String>,
}

/// GUI 电平心跳周期（`crates/yeban-app/src/main.rs` 的 `HEARTBEAT_PERIOD_MS = 16`
pub const METER_HEARTBEAT_MS: u64 = 16;

/// GUI 侧那个常量的**引用副本**（`crates/yeban-app/src/main.rs` 的
pub const HEARTBEAT_PERIOD_MS_REFERENCE: u64 = 16;

/// 电平保持的每跳衰减系数（主总线底栏与逐轨电平共用同一个数）。
const METER_DECAY: f32 = 0.92;

/// 低于这个线性幅度就当作静音（≈ -80 dBFS），不保留无意义的尾巴。
const METER_FLOOR: f32 = 1.0e-4;

/// 引擎状态读数（`yeban_query_engine_state` 对应的 TUI 面）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineStatus {
    /// 工程声明的采样率（Hz）。
    pub project_sample_rate: u32,
    /// 引擎快照的采样率（Hz）；没有引擎时 `None`。
    pub engine_sample_rate: Option<u32>,
    /// 引擎快照的每块帧数；没有引擎时 `None`。
    pub block_frames: Option<u32>,
    /// 引擎快照的通道数；没有引擎时 `None`。
    pub channels: Option<u16>,
    /// 设备腿的显示名（TUI 默认不开设备腿 ⇒ `None`）。
    pub device_name: Option<String>,
    /// 设备腿的采样率（Hz，协商结果）；没有设备腿时 `None`。
    pub device_sample_rate: Option<u32>,
    /// 设备腿是否活跃。
    pub device_active: bool,
    /// 采样率转换的**如实**说明（转换中带「工程 X Hz → 设备 Y Hz」两侧数值，
    pub conversion: String,
    /// 走带状态。
    pub transport_state: TransportState,
    /// 走带位置（tick）。
    pub position_ticks: u64,
}

/// 设备状态行读数（T-FIX-82④）：设备名 / 设备采样率 / 工程采样率 / 转换状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatus {
    /// 设备腿的显示名（没有设备腿 ⇒ `None`）。
    pub device_name: Option<String>,
    /// 协商时的工程采样率（Hz，引擎此刻正在转换的源率；没有设备腿 ⇒ `None`）。
    pub source_rate: Option<u32>,
    /// 设备采样率（Hz，协商结果；没有设备腿 ⇒ `None`）。
    pub device_sample_rate: Option<u32>,
    /// 当前工程声明的采样率（Hz）。
    pub project_sample_rate: u32,
}

impl DeviceStatus {
    /// 状态行文本：`设备 <名> · 设备采样率 N Hz · 工程采样率 M Hz · 转换状态 …`。
    #[must_use]
    pub fn line(&self) -> String {
        let project = self.project_sample_rate;
        match (&self.device_name, self.device_sample_rate) {
            (Some(name), Some(device)) => {
                let conversion = match self.source_rate {
                    Some(source) if source != device => {
                        format!("采样率转换: 工程 {source} Hz → 设备 {device} Hz")
                    }
                    Some(source) => {
                        format!("无采样率转换（工程 {source} Hz 与设备率一致）")
                    }
                    None => "无采样率转换（协商未报告源率）".to_owned(),
                };
                format!(
                    "设备 {name} · 设备采样率 {device} Hz · 工程采样率 {project} Hz · 转换状态 {conversion}"
                )
            }
            _ => format!(
                "设备 未开设备腿（TUI 走墙钟泵送） · 设备采样率 — · 工程采样率 {project} Hz · \
                 转换状态 无（未开设备腿）"
            ),
        }
    }
}

/// 片段网格窗格的列表视图（三期）：普通网格之外的两种内容变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListView {
    /// 音符列表：对象在打开时捕获（轨道 / 摆放 / 池条目），视图内编辑
    Notes {
        /// 音符所属轨道（op 寻址用）。
        track_id: EntityId,
        /// 打开视图的摆放（加音符时换算片段内相对起点用）。
        placement_id: EntityId,
        /// 池条目身份（音符住在条目的 content 里）。
        clip_id: EntityId,
        /// 选中音符的锚点下标（按 (起点, 音高, 身份) 排序后的行号；多选时用于
        anchor: usize,
    },
    /// 片段池列表：`selected` 是按 (名, 身份) 排序后的下标。
    Pool {
        /// 选中条目的下标。
        selected: usize,
    },
    /// 自动化泳道（T-FIX-76 第 4 项）：`selected` 是按 `(tick, 点身份)` 排序后的下标。
    Automation {
        /// 泳道所属音轨（与 `target.track_id()` 恒相等，冗余一份供渲染免解析）。
        track_id: EntityId,
        /// 泳道目标（唯一寻址）。
        target: AutomationTarget,
        /// 选中点的下标。
        selected: usize,
    },
    /// 统一浏览器（T-FIX-2002052）：音色 / 设备 / 效果三区合在一张单列清单里，
    Browser {
        /// 选中行的下标（含分区标题行）。
        selected: usize,
    },
    /// 音源库 / 缺音源引导（T-FIX-1531）：选中下标与模式住在 [`SoundPanel`]，
    Sounds,
}

/// 浏览器的一行（T-FIX-2002052）。
#[derive(Debug, Clone)]
pub enum BrowserRow {
    /// 分区标题行（不可应用；`Enter` 只报一句提示）。
    Section(&'static str),
    /// 音色行：可换到选中轨的乐器。
    Timbre(BrowserTimbre),
    /// 设备行：选中轨设备链里的一台设备（`Delete` 删它）。
    Device {
        /// 设备身份（`Op::RemoveDevice` 寻址用，⛔ 不是行下标）。
        id: EntityId,
        /// 显示名。
        name: String,
        /// 设备种类（显示用）。
        kind: DeviceKind,
        /// 是否旁通（显示用）。
        bypassed: bool,
    },
    /// 效果行：可装到选中轨链尾的一台内置效果器。
    Effect(bridge::BuiltinEffect),
}

impl BrowserRow {
    /// 过滤词是否命中该行（分类/显示名/说明/设备名/效果名，大小写不敏感）。
    fn matches(&self, query: &str) -> bool {
        let text = match self {
            Self::Section(name) => (*name).to_owned(),
            Self::Timbre(timbre) => {
                let kind = match &timbre.kind {
                    TimbreKind::Synth => "synth 合成器".to_owned(),
                    TimbreKind::SynthPreset(key) => key.clone(),
                    TimbreKind::Sfz(path) => path.to_string_lossy().into_owned(),
                    TimbreKind::Unavailable(reason) => reason.clone(),
                };
                format!("{} {} {}", timbre.label, timbre.detail, kind)
            }
            Self::Device { name, .. } => name.clone(),
            Self::Effect(effect) => effect.display_name().to_owned(),
        };
        text.to_lowercase().contains(query)
    }
}

/// 浏览器「音色」区的一条（T-FIX-2002052）。
#[derive(Debug, Clone)]
pub struct BrowserTimbre {
    /// 显示名（内置合成器 / 已安装包名）。
    pub label: String,
    /// 第二列说明（分类 / 大小 / 状态）。
    pub detail: String,
    /// 装载方式。
    pub kind: TimbreKind,
}

/// 音色行的装载方式（T-FIX-2002052）。
#[derive(Debug, Clone)]
pub enum TimbreKind {
    /// 内置合成器（9 参数默认乐器）。
    Synth,
    /// 内置合成器的一个具名音色预设（`synth:hollow` 这类，走共享 table）。
    SynthPreset(String),
    /// 已安装音色包的 SFZ（绝对路径；装载走 `bridge::instrument_install_ops_on`，
    Sfz(PathBuf),
    /// 找得到包、定位不到 SFZ：列出来、但 `Enter` 响亮拒绝。
    Unavailable(String),
}

/// 设备种类的 TUI 显示名（与 GUI 设备架同一口径）。
#[must_use]
pub fn device_kind_label(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::InternalInstrument => "乐器",
        DeviceKind::InternalEffect => "效果",
        DeviceKind::ExternalInstrument => "插件乐器",
        DeviceKind::ExternalEffect => "插件效果",
    }
}

/// 一台设备是不是**未改动过的默认内置合成器**（T-FIX-2002052）。
#[must_use]
pub fn is_default_synth_device(device: &DeviceDefinition) -> bool {
    if device.kind != DeviceKind::InternalInstrument || device.name != BUILTIN_INSTRUMENT_NAME {
        return false;
    }
    if device.params.len() != BUILTIN_INSTRUMENT_PARAMS.len() {
        return false;
    }
    device
        .params
        .iter()
        .zip(BUILTIN_INSTRUMENT_PARAMS)
        .all(|(param, (name, value, unit))| {
            param.name == name && param.value == value && param.unit.as_deref() == unit
        })
}

/// 拍浏览器「音色」区的快照（T-FIX-2002052）：首行恒为内置合成器，其后是
fn snapshot_browser_timbres() -> (Vec<BrowserTimbre>, Option<String>) {
    let mut rows = vec![BrowserTimbre {
        label: BUILTIN_INSTRUMENT_NAME.to_owned(),
        detail: "默认 9 参数合成器".to_owned(),
        kind: TimbreKind::Synth,
    }];
    rows.extend(
        yeban_app::bridge::INSTRUMENT_PRESET_CHOICES
            .iter()
            .map(|(key, name)| BrowserTimbre {
                label: (*name).to_owned(),
                detail: "内置合成器预设".to_owned(),
                kind: TimbreKind::SynthPreset((*key).to_owned()),
            }),
    );
    let roots = yeban_app::sound_library::SoundRoots::production();
    let installed = yeban_app::sound_library::scan_installed(&roots);
    let (catalog, warning) = match yeban_app::builtin_sounds::load_builtin_sounds() {
        Ok(catalog) => (catalog, None),
        Err(reason) => (
            Vec::new(),
            Some(format!(
                "音源清单读不到（{reason}），已安装包按目录扫描兜底"
            )),
        ),
    };
    for lib in installed {
        let sfz = resolve_pack_sfz(&lib, &catalog);
        let detail = format!("已安装 · {}", format_bytes(lib.size_bytes));
        rows.push(BrowserTimbre {
            label: lib.name.clone(),
            detail,
            kind: match sfz {
                Some(path) => TimbreKind::Sfz(path),
                None => TimbreKind::Unavailable("未找到 SFZ 文件".to_owned()),
            },
        });
    }
    (rows, warning)
}

/// 把一个已安装包解析到它的主 SFZ 文件（T-FIX-2002052）。
fn resolve_pack_sfz(
    lib: &yeban_app::sound_library::InstalledLibrary,
    catalog: &[yeban_app::builtin_sounds::BuiltinSound],
) -> Option<PathBuf> {
    if let Some(dir_name) = lib.location.file_name().and_then(|name| name.to_str())
        && let Some(pack) = catalog.iter().find(|pack| pack.id == dir_name)
    {
        let candidate = lib.location.join(&pack.sfz);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    first_sfz_in(&lib.location)
}

/// 在 `dir` 下找第一个 `.sfz`：先直属文件（按名排序），再下一层子目录
fn first_sfz_in(dir: &Path) -> Option<PathBuf> {
    let mut direct = Vec::new();
    let mut nested = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "sfz") && path.is_file() {
            direct.push(path);
        } else if path.is_dir()
            && let Ok(sub) = std::fs::read_dir(&path)
        {
            for sub_entry in sub.flatten() {
                let sub_path = sub_entry.path();
                if sub_path.extension().is_some_and(|ext| ext == "sfz") && sub_path.is_file() {
                    nested.push(sub_path);
                }
            }
        }
    }
    direct.sort();
    nested.sort();
    direct.into_iter().chain(nested).next()
}

/// 字节数的人话写法（浏览器第二列用）。
fn format_bytes(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const KB: u64 = 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// 自动化视图能打开的泳道种类（批 5：`AutomationTarget` 的**全部六个**变体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationKind {
    /// 音轨音量（dB）。
    Volume,
    /// 音轨声相（-1.0..=1.0）。
    Pan,
    /// 发送增益（dB；`edge_id` = 路由图里的那条发送边）。
    Send {
        /// 发送所对应的路由边。
        edge_id: EntityId,
    },
    /// 设备参数（原生单位；值域由泳道声明或曲线自适应）。
    Device {
        /// 设备链下标。
        slot_index: usize,
        /// 参数下标。
        param_index: usize,
    },
    /// 宏（归一化 0.0..=1.0）。
    Macro {
        /// 宏下标。
        macro_index: usize,
    },
    /// MIDI CC（原始 7 位值 0..=127）。
    MidiCc {
        /// 控制器号。
        controller: u8,
    },
}

impl AutomationKind {
    /// 目标构造（与 MCP `yeban_edit_automation` 的 `lane` 实参同一目标）。
    #[must_use]
    pub const fn target(self, track_id: EntityId) -> AutomationTarget {
        match self {
            Self::Volume => AutomationTarget::TrackVolume { track_id },
            Self::Pan => AutomationTarget::TrackPan { track_id },
            Self::Send { edge_id } => AutomationTarget::SendGain { track_id, edge_id },
            Self::Device {
                slot_index,
                param_index,
            } => AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            },
            Self::Macro { macro_index } => AutomationTarget::Macro {
                track_id,
                macro_index,
            },
            Self::MidiCc { controller } => AutomationTarget::MidiCc {
                track_id,
                controller,
                channel: None,
            },
        }
    }

    /// 泳道**种类**短名（命令用法与日志前缀）。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Volume => "音量",
            Self::Pan => "声相",
            Self::Send { .. } => "发送增益",
            Self::Device { .. } => "设备参数",
            Self::Macro { .. } => "宏",
            Self::MidiCc { .. } => "MIDI CC",
        }
    }

    /// 一次微调的步长。
    #[must_use]
    pub fn step(self, domain: Option<(f32, f32)>) -> f32 {
        match self {
            Self::Volume | Self::Send { .. } => 0.5,
            Self::Pan | Self::Macro { .. } => 0.05,
            Self::MidiCc { .. } => 1.0,
            Self::Device { .. } => {
                domain.map_or(0.01, |(min, max)| ((max - min).abs() / 100.0).max(1e-3))
            }
        }
    }
}

/// 自动化视图在光标 tick 上的三态读数（与 `yeban_edit_automation` 的读回同语义）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationReadout {
    /// 查询的 tick（= 小节光标 × 每小节 tick）。
    pub tick: u64,
    /// 唯一求值入口的返回值；`None` = 本泳道没有可用自动化值。
    pub automation_value: Option<f32>,
    /// 目标的静态值（无自动化时的回退）。
    pub static_value: f32,
    /// 实际生效值（自动化优先，否则静态）。
    pub effective_value: f32,
    /// `"automation"` 或 `"static"`。
    pub source: &'static str,
}

/// 改名目标（三期起 Insert 改名有两种对象：轨道 / 片段池条目）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameTarget {
    /// 轨道名（`Op::SetTrackName`，二期行为）。
    Track(EntityId),
    /// 片段池条目名（`Op::SetClipName`，三期新增）。
    Clip(EntityId),
    /// Session 场景名（`Op::SetScene`，T-FIX-2002074）。
    Scene(EntityId),
}

/// 当前墙钟（毫秒，Unix 纪元）：撤销会话的提交时间戳来源（与 GUI 同一口径，
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 预制 `Fault` 的人话文本（GUI `wire_preset_library` 的 `fault_text` 同款：
fn preset_fault_text(error: &yeban_mcp::domain::error::Fault) -> String {
    match error {
        yeban_mcp::domain::error::Fault::Domain { message, .. } => message.clone(),
        yeban_mcp::domain::error::Fault::Impl { error } => error.message.clone(),
    }
}

/// 主视图的中文名（状态行 / 日志）。
fn view_label(view: View) -> &'static str {
    match view {
        View::Session => "Session",
        View::Arrangement => "编曲",
    }
}

/// 自动化目标 → TUI 泳道种类（六类一一对应；`AutomationTarget` 没有第七个变体）。
fn kind_of(target: AutomationTarget) -> AutomationKind {
    match target {
        AutomationTarget::TrackVolume { .. } => AutomationKind::Volume,
        AutomationTarget::TrackPan { .. } => AutomationKind::Pan,
        AutomationTarget::SendGain { edge_id, .. } => AutomationKind::Send { edge_id },
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => AutomationKind::Device {
            slot_index,
            param_index,
        },
        AutomationTarget::Macro { macro_index, .. } => AutomationKind::Macro { macro_index },
        AutomationTarget::MidiCc { controller, .. } => AutomationKind::MidiCc { controller },
    }
}

/// 应用状态。
struct RecordSession {
    recorder: Recorder,
    start_tick: u64,
    target: RecordTarget,
}

/// 键盘框选态（终端没有指针拖拽，`v` + 光标移动是同一“矩形框选”的形态适配）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisualSelection {
    /// 框选是否作用于音符视图（`false` = 编曲区片段网格）。
    notes: bool,
    /// 组合模式（共享核心口径）：replace / union / subtract。
    mode: bridge::SelectionCombineMode,
    /// 锚点轨行下标。
    anchor_track: usize,
    /// 当前游标轨行下标（网格）。
    track: usize,
    /// 锚点 tick（网格 = 绝对小节起点；音符 = 片段内相对 tick）。
    anchor_tick: u64,
    /// 当前游标 tick。
    tick: u64,
    /// 锚点音高（音符视图）。
    anchor_pitch: u8,
    /// 当前游标音高（音符视图）。
    pitch: u8,
}

/// 跨轨移动的两段式手势（T-FIX-1539）：`w` 进入后，`j/k` 把**选中轨高亮**
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClipMoveTarget {
    ids: Vec<EntityId>,
    origin_row: usize,
}

/// 跨轨类型口径：MIDI 片段只进 MIDI 轨；音频片段可进 Audio / AuxReturn。
fn clip_content_fits_track(content: &ClipContent, kind: TrackKind) -> bool {
    match content {
        ClipContent::Midi { .. } => kind == TrackKind::Midi,
        ClipContent::Audio { .. } => matches!(kind, TrackKind::Audio | TrackKind::AuxReturn),
    }
}

/// 一页日志行数（查看器 / PgUp/PgDn 共用；底栏仍只显示最后一条）。
pub const LOG_PAGE_SIZE: usize = 10;

/// `:log` / `:messages` 的查看器状态；只存滚动起点，正文直接读 `App::log`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogView {
    /// 当前页第一行在 `App::log` 里的下标（0 起）。
    pub offset: usize,
}

/// 一次真实场景启动后留下的读数（当前 / 排队）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneReadout {
    /// 启动时场景在工程场景表中的下标（0 起）。
    pub index: usize,
    /// 场景实体身份。
    pub id: EntityId,
    /// 启动时场景名快照（改名后仍显示启动时名字）。
    pub name: String,
}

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

/// TUI 应用状态总装：工程镜像、撤销端口、引擎宿主与全部视图/选择态。
pub struct App {
    /// 当前工程文档（`UndoPort` 当前版的镜像：每次提交/撤销后从端口刷新）。
    pub project: YebanProjectV1,
    /// 撤销端口（与 GUI 同一个 `UndoPort`：编辑提交与撤销/重做的唯一落点）。
    port: Rc<UndoPort>,
    /// 打开时保住的归档资产（保存时走全保真路径，导出时喂给渲染）。
    archive: Option<ProjectArchive>,
    /// 当前工程文件路径（`None` = 内存中的演示工程，尚未落盘）。
    pub project_path: Option<PathBuf>,
    /// 打开工程时取到的 `.yeban.lock` 排他写守卫（T-FIX-2004550）：会话存活期间
    project_lock: Option<LockGuard>,
    /// 引擎宿主（控制面模式：不开音频设备，墙钟泵送推进走带）。
    host: EngineHost,
    /// 录音输入源工厂（生产 = `default_input_factory`；判据可注入失败/静音源）。
    record_factory: Rc<dyn InputSourceFactory>,
    /// 这次录音的落盘路径（生产 = `default_record_path`；判据可注入临时路径）。
    record_path: PathBuf,
    /// 进行中的录音会话；`None` = 未录。
    record: Option<RecordSession>,
    /// 循环开关（GUI `cycle_enabled` / `is_looping` 的 TUI 镜像：开关本身是
    /// 用户面状态，经 [`App::sync_loop_plan`] 与工程区间一起喂给宿主回卷，
    loop_enabled: bool,
    /// reload 时领到的电平消费端（本宿主负责抽干，纪律同 GUI）。
    collector: Option<MeterCollector>,
    /// 当前模态。
    pub mode: Mode,
    /// 当前窗格焦点。
    pub focus: Pane,
    /// 主视图（`Session` / `Arrangement`，与 GUI 同一个 [`View`] 枚举）。
    pub view: View,
    /// 轨道高度视图态（`bridge::TrackHeightLayout`：每轨基准 + 全局乘子，
    height: bridge::TrackHeightLayout,
    /// 会话视图里选中的场景下标。
    pub scene_selected: usize,
    /// 上一次真的送到引擎的场景（停住态启动）；`None` = 未启动过。
    current_scene: Option<SceneReadout>,
    /// 播放态排队的下一个场景；`None` = 没有排队。
    queued_scene: Option<SceneReadout>,
    /// 显示轨序（含主总线，恒在末尾）：`display_track_ids()` + master。
    pub track_ids: Vec<EntityId>,
    /// 选中轨在 `track_ids` 里的下标。
    pub selected: usize,
    /// 小节光标（网格列光标，0 起）。
    pub cursor_bar: usize,
    /// 网格横向窗口起点（小节）。
    pub bar_offset: usize,
    /// 每小节占的终端列数（缩放：2..=8）。
    pub bar_cols: usize,
    /// Vi 状态机（计数前缀 / gg）。
    vi: ViMachine,
    /// GUI 键位解析上下文（画布聚焦；编辑态切文本域语义后我们绕过解析）。
    input_ctx: InputContext,
    /// 命令行缓冲（Command 模式）。
    pub cmdline: String,
    /// 改名缓冲（Insert 模式；`None` = 未在改名）。
    pub rename: Option<String>,
    /// 改名目标（与 `rename` 同生同灭；`None` = 未在改名）。
    rename_target: Option<RenameTarget>,
    /// 进程内片段剪贴板（三期；与 GUI 同形状：池条目 + 源摆放快照）。
    pub clipboard: Option<(ClipPoolEntry, ClipPlacement)>,
    /// 多选片段剪贴板（与 GUI `clipboard_copy_selected` 同形状：身份序逐份快照）。
    pub clip_clipboard: Vec<(ClipPoolEntry, ClipPlacement)>,
    /// 片段剪贴板来源工程采样率 Hz（T-FIX-2021230；0 = 未复制/未知）。
    pub clip_clipboard_sample_rate_hz: u32,
    /// 音符剪贴板（`Cmd/Ctrl+C/X` 在音符视图内走这条；粘贴用 GUI 同一 `note_paste_ops_for`）。
    pub note_clipboard: Vec<MidiNote>,
    /// 编曲区多选摆放的身份集（键盘框选 / 批量操作的唯一事实源）。
    pub clip_selection: BTreeSet<EntityId>,
    /// 键盘框选态；`None` = 未在框选。
    visual: Option<VisualSelection>,
    /// 跨轨移动两段式手势；`None` = 不在移动模式。
    clip_move_target: Option<ClipMoveTarget>,
    /// 片段网格的列表视图（三期；`None` = 普通网格）。
    pub list_view: Option<ListView>,
    /// 浏览器「音色」区在打开那一刻拍的快照（T-FIX-2002052）：`scan_installed`
    browser_timbres: Vec<BrowserTimbre>,
    /// 统一浏览器的过滤词（T-FIX-1494；空 = 不过滤）。
    browser_query: String,
    /// 音符视图的身份选区（T-FIX-801）：`Ctrl+A` 全选 / `Delete` 批量删除 /
    pub note_selection: BTreeSet<EntityId>,
    /// 最近一次 `:sessions` 列出的已存工程路径（按显示顺序），供 `:sessions open <n>` 按序号打开。
    session_search: Vec<PathBuf>,
    /// 最近一次 `:template` 列出的模板（工厂 + 用户，按库顺序），
    template_search: Vec<yeban_app::templates::TemplateEntry>,
    /// 日志行（最新在尾；底栏显示最后一条；`:log` 查看器读同一份）。
    pub log: Vec<String>,
    /// `:log` / `:messages` 打开的多行日志查看器；`None` = 关闭。
    pub log_view: Option<LogView>,
    /// 有未保存修改。
    pub dirty: bool,
    /// 主总线最新峰值（线性幅度，带衰减保持，供底栏电平条）。
    pub master_peak: f32,
    /// 逐轨峰值（同一份 SPSC 链的抽干结果，带衰减保持）。
    track_peaks: BTreeMap<EntityId, f32>,
    /// 是否请求退出（主循环读）。
    pub quit: bool,
    /// 上次导出证据。
    pub last_export: Option<ExportReceipt>,
    /// 已播报过的音频注入修订（避免每跳重复刷日志）。
    audio_revision: u64,
    /// ⭐ P0-7：上一次发布因解码转后台而延后 —— 每跳 `tick` 重试发布，
    publish_deferred: bool,
    /// 自动化采样缓存需要换一份工程：构造后的首跳、以及每次 [`Self::sync_from_port`]
    automation_project_pending: bool,
    /// 控制台底部抽屉当前页签（`None` = 收起；对齐 GUI `F3` / `SelectConsoleTab`）。
    pub console_tab: Option<ConsoleTab>,
    /// 控制台抽屉是否最大化展开（对齐 GUI `ToggleConsoleMaximize`）。
    pub console_maximized: bool,
    /// AI 提案抽屉与 A/B 盲听状态（对齐 GUI `ToggleAiDrawer` / `AcceptAiSuggestion`）。
    pub ai_drawer: AiDrawerState,
    /// 当前激活的编辑工具（对齐 GUI 共享 [`yeban_app::input::Tool`] 枚举）。
    pub active_tool: yeban_app::input::Tool,
    /// 最近一次主总线真峰值 / LUFS 响度测量读数（供检查器与控制台持久显示）。
    pub last_loudness: Option<LoudnessSnapshot>,
    /// 自动保存状态（关闭 A12 的 TUI 面缺口）。
    pub autosave: AutosaveState,
    /// 音频片段波形峰包络缓存（按 `AssetHash` 缓存，绘制零解码）。
    waveform_cache: WaveformCache,
    /// 音源库管理面（扫描/目录/缺音源/下载/卸载；动作复用 `yeban_app::sound_library`）。
    sound: SoundPanel,
}

/// 保存前把当前工程实际触发的样本收进归档（T-FIX-160）。
fn prepare_archive_for_save(
    project: YebanProjectV1,
    project_path: &Path,
    base: Option<&ProjectArchive>,
) -> Result<(ProjectArchive, usize, usize), String> {
    let assets: BTreeMap<AssetHash, Vec<u8>> = base
        .map(|archive| archive.assets.iter().cloned().collect())
        .unwrap_or_default();
    let collected = yeban_mcp::domain::embed_samples::collect(&project, project_path, &assets)
        .map_err(|error| format!("保存失败：内嵌采样收集失败：{error:?}"))?;
    let yeban_mcp::domain::embed_samples::EmbeddedCollection {
        map,
        added,
        pruned,
        missing,
        warnings,
    } = collected;
    let mut merged = assets;
    for (hash, bytes) in added {
        merged.insert(hash, bytes);
    }
    for hash in pruned {
        merged.remove(&hash);
    }
    let mut project = project;
    project.embedded_samples = map;
    let mut archive = base.cloned().unwrap_or_else(|| ProjectArchive {
        project: project.clone(),
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    });
    archive.project = project;
    archive.assets = merged.into_iter().collect();
    Ok((archive, missing.len(), warnings.len()))
}

impl App {
    /// 以演示工程起一个新会话（无文件路径）。
    pub fn with_demo() -> Result<Self, String> {
        let project = yeban_model::samples::demo_project();
        let assets = yeban_model::samples::demo_project_assets();
        let archive = ProjectArchive {
            project: project.clone(),
            history_dag: Vec::new(),
            proposals: None,
            assets,
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        };
        Self::assemble(project, Some(archive), None, None, false)
    }

    /// 以给定工程起一个新会话（无文件路径；资产走空归档）。
    pub fn with_project(project: YebanProjectV1) -> Result<Self, String> {
        Self::assemble(project, None, None, None, false)
    }

    /// 从文件打开工程（全保真归档路径）。
    pub fn open_file(path: &Path) -> Result<Self, String> {
        let guard = Self::acquire_session_lock(path)?;
        let archive = yeban_app::open::open_project_archive_file(
            path,
            &yeban_app::open::ProjectOpenOptions::default(),
        )
        .map_err(|error| format!("打开失败：{error}"))?;
        let project = archive.project.clone();
        let project_dir = path.parent();
        let has_missing = !yeban_app::missing_sounds::collect(&project, project_dir).is_empty();
        let mut app = Self::assemble(
            project,
            Some(archive),
            Some(path.to_path_buf()),
            Some(guard),
            has_missing,
        )?;
        yeban_app::settings::record_recent_project(path, now_ms());
        app.refresh_sound_guidance();
        Ok(app)
    }

    /// 为一次 TUI 打开取工程的 `.yeban.lock` 排他写锁（T-FIX-2004550）。
    fn acquire_session_lock(path: &Path) -> Result<LockGuard, String> {
        yeban_app::project_lock::lock::acquire(path, LockMode::ExclusiveWrite).map_err(
            |error| match error {
                LockError::WouldBlock { snapshot } => {
                    let metadata = snapshot.metadata();
                    let holder = match &metadata {
                        Some(metadata) => format!(
                            "pid={} 主机={} 模式={} 工程={}",
                            metadata.pid,
                            metadata.hostname,
                            metadata.lock_mode,
                            metadata.project_path
                        ),
                        None => snapshot.holder_text(),
                    };
                    let holder_mode = metadata
                        .map(|metadata| metadata.lock_mode)
                        .unwrap_or_else(|| "<unknown>".to_owned());
                    format!(
                        "打开失败：`{}` 被 `.yeban.lock` 建议锁占用 ⇒ 拒绝打开（绝不绕过锁打开别人的工程）：锁文件={} 持有者={} holderMetadata={} holderMode={}",
                        path.display(),
                        lock_path(path).display(),
                        holder,
                        snapshot.availability(),
                        holder_mode,
                    )
                }
                LockError::UnsupportedPlatform { os, spec_id } => format!(
                    "打开失败：平台 `{os}` 没有实现 OS 建议锁 ({spec_id}) ⇒ 拒绝打开 `{}`（绝不静默放任并发写）",
                    path.display()
                ),
                LockError::Io(error) => {
                    format!("打开失败：取 `.yeban.lock` 建议锁失败：{error}")
                }
            },
        )
    }

    /// `:open` / `:sessions open` 的公共收尾：先放掉当前会话的工程锁，再
    fn open_and_replace(&mut self, path: &Path) {
        let same_path = self
            .project_path
            .as_deref()
            .is_some_and(|current| Self::same_project_file(current, path));
        if same_path {
            self.project_lock = None;
        }
        match Self::open_file(path) {
            Ok(next) => *self = next,
            Err(error) => {
                if same_path {
                    match Self::acquire_session_lock(path) {
                        Ok(guard) => self.project_lock = Some(guard),
                        Err(acquire_error) => self.log_line(format!(
                            "重开失败，会话锁未能拿回：{acquire_error}（本次会话不再持有 .yeban.lock；再次保存时若被占用将被拒绝）"
                        )),
                    }
                }
                self.log_line(error);
            }
        }
    }

    /// 两条路径是否指同一个工程文件（先比字面，再比 canonicalize 后的身份；
    fn same_project_file(left: &Path, right: &Path) -> bool {
        if left == right {
            return true;
        }
        match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
            (Ok(left), Ok(right)) => left == right,
            _ => false,
        }
    }

    /// 空白工程会话（`:new`）：空工程归档来自 GUI 新建工程的**同一生产函数**
    fn blank_session() -> Result<Self, String> {
        let archive = yeban_app::host::new_project_archive();
        let project = archive.project.clone();
        Self::assemble(project, Some(archive), None, None, false)
    }

    /// 从模板新建会话：模板就是 `.yeban` 工程文件，读回走唯一归档入口；但
    fn template_session(path: &Path) -> Result<Self, String> {
        let archive = yeban_app::open::open_project_archive_file(
            path,
            &yeban_app::open::ProjectOpenOptions::default(),
        )
        .map_err(|error| format!("打开模板失败：{error}"))?;
        let project = archive.project.clone();
        let project_dir = path.parent();
        let has_missing = !yeban_app::missing_sounds::collect(&project, project_dir).is_empty();
        Self::assemble(project, Some(archive), None, None, has_missing)
    }

    /// 列出 `:template` 的模板库（工厂 + 用户，顺序来自
    fn load_template_choices(
        &mut self,
    ) -> Result<Vec<yeban_app::templates::TemplateEntry>, String> {
        let roots = yeban_app::templates::TemplateRoots::production()?;
        let listing = yeban_app::templates::list_templates(&roots);
        for diagnostic in &listing.diagnostics {
            self.log_line(format!("模板库警告：{diagnostic}"));
        }
        self.template_search = listing.entries.clone();
        Ok(listing.entries)
    }

    fn template_list_lines(entries: &[yeban_app::templates::TemplateEntry]) -> Vec<String> {
        if entries.is_empty() {
            return vec!["模板库为空：用 :save-as-template <path> 先存一个模板".to_owned()];
        }
        let mut lines = Vec::with_capacity(entries.len() + 1);
        lines.push(format!(
            "模板（{} 条，:template <序号|路径> 新建）：",
            entries.len()
        ));
        for (index, entry) in entries.iter().enumerate() {
            lines.push(format!(
                "  {}）[{}] {} / {} / {} — {}",
                index + 1,
                entry.source.group_label(),
                entry.style,
                entry.substyle,
                entry.name,
                entry.path.display()
            ));
        }
        lines
    }

    /// 解析 `:template` / `:new <template>` 的参数：绝对/相对 `.yeban` 路径优先，
    fn resolve_template_path(&mut self, argument: &str) -> Result<PathBuf, String> {
        let path = Path::new(argument);
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        if let Ok(index) = argument.parse::<usize>() {
            if self.template_search.is_empty() {
                let _ = self.load_template_choices()?;
            }
            if index == 0 || index > self.template_search.len() {
                return Err(format!(
                    "模板序号 {index} 越界：先 :template 列出（1..={}）",
                    self.template_search.len()
                ));
            }
            return Ok(self.template_search[index - 1].path.clone());
        }
        let entries = self.load_template_choices()?;
        let matches: Vec<&yeban_app::templates::TemplateEntry> = entries
            .iter()
            .filter(|entry| entry.name == argument || entry.path == path)
            .collect();
        match matches.as_slice() {
            [entry] => Ok(entry.path.clone()),
            [] => Err(format!(
                "没有匹配的模板 `{argument}`：先 :template 列出，或给出模板 .yeban 路径"
            )),
            many => {
                let choices: Vec<String> = many
                    .iter()
                    .map(|entry| format!("{}（{}）", entry.name, entry.path.display()))
                    .collect();
                Err(format!(
                    "模板名 `{argument}` 有 {} 个同名项，请用 :template <序号> 指定：{}",
                    many.len(),
                    choices.join("；")
                ))
            }
        }
    }

    /// 新建/换入模板前的脏保护：与 `:open!` 同一口径，`!` 才允许丢弃未保存修改。
    fn template_replace_guard(&mut self, force: bool, command: &str) -> bool {
        if !self.dirty || force {
            return true;
        }
        self.log_line(format!(
            "有未保存修改：先 :w 保存，或 {command}! 强制替换当前工程"
        ));
        false
    }

    fn start_blank(&mut self, force: bool) {
        if !self.template_replace_guard(force, ":new") {
            return;
        }
        match Self::blank_session() {
            Ok(next) => {
                *self = next;
                self.log_line("已新建空白工程（未命名；用 :w <path> 保存）".to_owned());
            }
            Err(error) => self.log_line(format!("新建空白工程失败：{error}")),
        }
    }

    fn open_template(&mut self, argument: &str, force: bool, command: &str) {
        if !self.template_replace_guard(force, command) {
            return;
        }
        match self.resolve_template_path(argument) {
            Ok(path) => match Self::template_session(&path) {
                Ok(next) => {
                    *self = next;
                    self.log_line(format!(
                        "已从模板新建（未命名副本）：{}（用 :w <path> 保存到新工程）",
                        path.display()
                    ));
                }
                Err(error) => self.log_line(error),
            },
            Err(error) => self.log_line(error),
        }
    }

    fn list_templates(&mut self) {
        match self.load_template_choices() {
            Ok(entries) => {
                for line in Self::template_list_lines(&entries) {
                    self.log_line(line);
                }
            }
            Err(error) => self.log_line(format!("列模板失败：{error}")),
        }
    }

    /// 把 `<path>` 解析为**用户模板根下的三级路径**（曲风/子曲风/名.yeban）。
    fn parse_user_template_path(
        argument: &str,
    ) -> Result<(PathBuf, String, String, String), String> {
        let root = yeban_app::templates::user_template_root()?;
        let raw = Path::new(argument);
        let path = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            root.join(raw)
        };
        if !path.starts_with(&root) {
            return Err(format!(
                "另存模板路径必须在用户模板根 `{}` 下（收到 `{}`）",
                root.display(),
                path.display()
            ));
        }
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| "另存模板路径不在用户模板根下".to_owned())?;
        let components: Vec<_> = relative.components().collect();
        if components.len() != 3
            || !components
                .iter()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err(format!(
                "另存模板路径必须是 <曲风>/<子曲风>/<模板名>.yeban 三级（收到 `{}`）",
                path.display()
            ));
        }
        let style = components[0]
            .as_os_str()
            .to_str()
            .ok_or_else(|| "曲风目录名不是 UTF-8".to_owned())?
            .to_owned();
        let substyle = components[1]
            .as_os_str()
            .to_str()
            .ok_or_else(|| "子曲风目录名不是 UTF-8".to_owned())?
            .to_owned();
        if path.extension().and_then(|ext| ext.to_str()) != Some("yeban") {
            return Err("模板文件必须以 `.yeban` 结尾".to_owned());
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| "模板名不是 UTF-8".to_owned())?
            .to_owned();
        Ok((root, style, substyle, name))
    }

    /// `:save-as-template[!] <path>`：当前会话 → [`template_snapshot`] →
    fn save_as_template(&mut self, argument: &str, overwrite: bool) {
        let (root, style, substyle, name) = match Self::parse_user_template_path(argument) {
            Ok(parts) => parts,
            Err(error) => {
                self.log_line(format!("另存模板失败：{error}"));
                return;
            }
        };
        let archive = ProjectArchive {
            project: self.port.project(),
            history_dag: Vec::new(),
            proposals: None,
            assets: self.port.assets(),
            embedded_presets: self.port.embedded_presets(),
            load_notes: Vec::new(),
        };
        match yeban_app::templates::save_template_archive(
            &root, &style, &substyle, &name, &archive, overwrite,
        ) {
            Ok(report) => self.log_line(format!(
                "已另存为模板 {}（{} B，资产 {}，预制 {}，撤销 0）",
                report.path.display(),
                report.bytes,
                report.assets,
                report.presets
            )),
            Err(yeban_app::templates::SaveTemplateError::Exists(path)) => self.log_line(format!(
                "同名模板已存在：`{}`；用 :save-as-template! <path> 覆盖",
                path.display()
            )),
            Err(error) => self.log_line(format!("另存模板失败：{error}")),
        }
    }

    fn assemble(
        project: YebanProjectV1,
        archive: Option<ProjectArchive>,
        project_path: Option<PathBuf>,
        project_lock: Option<LockGuard>,
        allow_engine_failure_for_missing_sounds: bool,
    ) -> Result<Self, String> {
        let archive = archive.unwrap_or_else(|| ProjectArchive {
            project: project.clone(),
            history_dag: Vec::new(),
            proposals: None,
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        });
        let source = project_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<demo>".to_owned());
        let shared_project = yeban_app::undo::SharedProject::new(archive.project.clone());
        let session = yeban_app::undo::session_from_archive(
            &source,
            shared_project,
            &archive.history_dag,
            now_ms(),
        )?;
        let asset_bytes: BTreeMap<AssetHash, Vec<u8>> = archive.assets.iter().cloned().collect();
        let port = Rc::new(UndoPort::new(session));
        port.replace_assets(archive.assets.clone());
        let project = port.project();
        let mut host = EngineHost::new();
        host.set_quiet_diagnostics(true);
        host.set_audio_asset_source(Box::new(move |hash: &AssetHash| {
            asset_bytes.get(hash).cloned()
        }));
        if let Some(dir) = project_path.as_deref().and_then(Path::parent) {
            host.set_project_dir(Some(dir.to_path_buf()));
        }
        let mut engine_error = None;
        let rebuild = match host.reload(&project, 1) {
            Ok(rebuild) => Some(rebuild),
            Err(error) if allow_engine_failure_for_missing_sounds => {
                engine_error = Some(format!("引擎图构建失败：{error:?}"));
                None
            }
            Err(error) => return Err(format!("引擎图构建失败：{error:?}")),
        };
        host.stop();
        host.mark_applied(EditMark::from_display(&port.display()));
        // T-FIX-2020705：循环开关按工程保存值恢复（与 GUI 同一口径）。
        let saved_loop_enabled = project.transport.cycle_enabled;
        let mut app = Self {
            project,
            port,
            archive: Some(archive),
            project_path,
            project_lock,
            host,
            record_factory: yeban_app::record_device::default_input_factory(),
            record_path: yeban_app::record_wav::default_record_path(),
            record: None,
            loop_enabled: saved_loop_enabled,
            collector: rebuild.map(|rebuild| rebuild.collector),
            mode: Mode::Normal,
            focus: Pane::Tracks,
            view: View::Arrangement,
            height: bridge::TrackHeightLayout::default(),
            scene_selected: 0,
            current_scene: None,
            queued_scene: None,
            track_ids: Vec::new(),
            selected: 0,
            cursor_bar: 0,
            bar_offset: 0,
            bar_cols: 4,
            vi: ViMachine::new(),
            input_ctx: InputContext::new(),
            cmdline: String::new(),
            rename: None,
            rename_target: None,
            clipboard: None,
            clip_clipboard: Vec::new(),
            clip_clipboard_sample_rate_hz: 0,
            note_clipboard: Vec::new(),
            clip_selection: BTreeSet::new(),
            visual: None,
            clip_move_target: None,
            list_view: None,
            browser_timbres: Vec::new(),
            browser_query: String::new(),
            note_selection: BTreeSet::new(),
            session_search: Vec::new(),
            template_search: Vec::new(),
            log: Vec::new(),
            log_view: None,
            dirty: false,
            master_peak: 0.0,
            track_peaks: BTreeMap::new(),
            quit: false,
            last_export: None,
            audio_revision: 0,
            publish_deferred: false,
            automation_project_pending: true,
            console_tab: None,
            console_maximized: false,
            ai_drawer: AiDrawerState::default(),
            active_tool: yeban_app::input::Tool::Select,
            last_loudness: None,
            autosave: AutosaveState::default(),
            waveform_cache: WaveformCache::default(),
            sound: SoundPanel::production(),
        };
        app.refresh_track_ids();
        app.report_audio_issues();
        app.log_line(format!(
            "已载入「{}」（{} 轨，{:.0} BPM）",
            app.project.title,
            app.track_ids.len(),
            app.project.bpm
        ));
        if let Some(error) = engine_error {
            app.log_line(format!(
                "{error}；工程仍已打开，缺音源引导可用；修好音源后 :reload"
            ));
        }
        Ok(app)
    }

    /// 走带读数（引擎镜面，非界面自造状态）。
    #[must_use]
    pub fn transport(&self) -> TransportReading {
        self.host.transport()
    }

    /// 音频注入读数：(注入素材数, 跳过数)。判据入口，界面不直接消费。
    #[must_use]
    pub fn audio_injection_counts(&self) -> (usize, usize) {
        let report = self.host.audio_clip_report();
        (report.injected_assets, report.skipped.len())
    }

    /// 是否播放中。
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.transport().state == TransportState::Playing
    }

    /// 是否正在录音（TUI 自己的录音会话；与引擎走带状态并列投影）。
    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.record.is_some()
    }

    /// **测试/嵌入 seam**：注入录音输入源与落盘路径（生产不调用）。
    pub fn set_record_seam(&mut self, factory: Rc<dyn InputSourceFactory>, path: PathBuf) {
        self.record_factory = factory;
        self.record_path = path;
    }

    /// GUI `R` / `ToggleRecord` 与 `:record` 的共同落点：在录 ⇒ 停；没录 ⇒ 起。
    pub fn toggle_record(&mut self) {
        if let Some(session) = self.record.take() {
            self.stop_record(session);
        } else {
            self.start_record();
        }
    }

    fn start_record(&mut self) {
        let plan = RecordPlan {
            path: self.record_path.clone(),
            options: RecordOptions::default(),
        };
        let factory = Rc::clone(&self.record_factory);
        let count_in_frames = yeban_app::host::record_count_in(
            Some(self.port.as_ref()),
            Some(&self.project),
            plan.options.sample_rate,
        );
        let start_tick =
            self.transport()
                .position_ticks
                .saturating_add(yeban_app::host::record_count_in_ticks(
                    Some(self.port.as_ref()),
                    Some(&self.project),
                ));
        // T-FIX-2020121（审计 R1883-3 F1）：传工程保存的真实待录集合，
        // 与 GUI 同口径落全部待录轨；TUI 无 arm 命令，待录只能来自工程。
        let armed = armed_track_ids(&self.project);
        let target = resolve_record_target(&self.project, &armed, self.selected_track_id());
        let mut recorder = Recorder::new();
        match recorder.start_with_factory(
            &plan.path,
            &plan.options,
            factory.as_ref(),
            count_in_frames,
            Some(start_tick),
        ) {
            Ok(()) => {
                let source = factory.label().to_owned();
                self.record = Some(RecordSession {
                    recorder,
                    start_tick,
                    target,
                });
                let armed_note = if armed.is_empty() {
                    String::new()
                } else {
                    format!("，待录 {} 轨同落", armed.len())
                };
                self.log_line(format!(
                    "开始录音 ⇒ {}（源={source}{armed_note}）",
                    plan.path.display()
                ));
            }
            Err(error) => self.log_line(format!("起录失败: {error}")),
        }
    }

    /// T-FIX-1020：收尾当前活跃录音（若有），复用既有 `stop_record` 的落盘/进工程/失败回执。
    fn finish_active_record(&mut self) -> bool {
        let session = some_or_return!(self.record.take(), false);
        self.stop_record(session);
        true
    }

    /// T-FIX-1020：危险命令的统一守卫。录音中拒绝继续，工程/会话/dirty 一位不动。
    fn guard_recording(&mut self, action: &str) -> bool {
        if self.record.is_some() {
            self.log_line(format!(
                "正在录音：{action} 已被拒绝，先 :record 停录落盘再试（会话与工程未改动）"
            ));
            true
        } else {
            false
        }
    }

    fn stop_record(&mut self, mut session: RecordSession) {
        let start_tick = session.start_tick;
        let target = session.target;
        match session.recorder.stop() {
            Ok(report) if report.frames == 0 => {
                self.log_line(format!(
                    "录音写入 0 帧（pushed={} dropped={} {} source={}）⇒ 输入设备没有送来任何帧；{} 是一条**空** WAV",
                    report.pushed,
                    report.dropped,
                    report.gaps.summary(),
                    report.source,
                    report.path.display()
                ));
            }
            Ok(report) => {
                let gap_note = if report.gaps.is_loud() {
                    "；输入时长缺口达响亮阈值，本条 take 不作为无缺口成功"
                } else {
                    ""
                };
                match land_recording_at(&self.port, &report.path, now_ms(), start_tick, target) {
                    Ok(_) => {
                        self.sync_from_port();
                        self.log_line(format!(
                            "录音已落盘并进工程：path={} frames={} dropped={} {} source={} start-tick={}{gap_note}",
                            report.path.display(),
                            report.frames,
                            report.dropped,
                            report.gaps.summary(),
                            report.source,
                            start_tick
                        ));
                    }
                    Err(error) => self.log_line(format!(
                        "录音已落盘但未进工程（{}）: {error}",
                        report.path.display()
                    )),
                }
            }
            Err(error) => self.log_line(format!("停录失败: {error}")),
        }
    }

    /// 每拍 tick 数（按拍号分母换算：拍 = 分母音符）。
    #[must_use]
    pub fn ticks_per_beat(&self) -> u64 {
        let denominator = u64::from(self.project.time_signature.denominator.max(1));
        yeban_model::ids::PPQ * 4 / denominator
    }

    /// 每小节 tick 数。
    #[must_use]
    pub fn bar_ticks(&self) -> u64 {
        self.ticks_per_beat() * u64::from(self.project.time_signature.numerator.max(1))
    }

    /// 工程总长（tick）：最晚的片段结尾，至少一小节。
    #[must_use]
    pub fn project_len_ticks(&self) -> u64 {
        let mut end = 0_u64;
        for track in self.project.tracks.values() {
            for clip in track.clips.values() {
                end = end.max(clip.start_tick.saturating_add(clip.duration_ticks));
            }
        }
        end.max(self.bar_ticks())
    }

    /// 工程总小节数（向上取整）。
    #[must_use]
    pub fn total_bars(&self) -> usize {
        let bar = self.bar_ticks().max(1);
        usize::try_from(self.project_len_ticks().div_ceil(bar)).unwrap_or(usize::MAX)
    }

    /// 当前位置（小节，拍，tick 余数）：小节与拍均从 1 起（与标尺及 GUI 一致），tick 余数从 0 起。
    #[must_use]
    pub fn position_bar_beat(&self) -> (u64, u64, u64) {
        let ticks = self.transport().position_ticks;
        let per_beat = self.ticks_per_beat().max(1);
        let per_bar = self.bar_ticks().max(1);
        (
            ticks / per_bar + 1,
            (ticks % per_bar) / per_beat + 1,
            ticks % per_beat,
        )
    }

    /// 播放头所在小节下标（0 起，供网格标尺与横向跟随对齐 `cursor_bar`）。
    #[must_use]
    pub fn playhead_bar_index(&self) -> usize {
        let per_bar = self.bar_ticks().max(1);
        usize::try_from(self.transport().position_ticks / per_bar).unwrap_or(usize::MAX)
    }

    /// 选中轨身份。
    #[must_use]
    pub fn selected_track_id(&self) -> Option<EntityId> {
        self.track_ids.get(self.selected).copied()
    }

    /// 当前选中轨上的"包含式重叠 ⇒ 无 XF"读数（T-FIX-2002200）。
    #[must_use]
    pub fn clip_fade_containment_notices(&self) -> Vec<yeban_app::host::ClipFadeContainmentNotice> {
        self.selected_track_id().map_or_else(Vec::new, |track_id| {
            yeban_app::host::clip_fade_containment_notices(&self.project, Some(track_id))
        })
    }

    /// 一次 fade 编辑后，把**当前轨**因这次编辑而仍然存在的"无 XF"逐条写进日志。
    fn report_clip_fade_containment_notices(&mut self) {
        let notices = self.clip_fade_containment_notices();
        if notices.is_empty() {
            self.log_line("当前轨没有包含式重叠（无 XF）".to_owned());
            return;
        }
        for notice in notices {
            self.log_line(notice.display());
        }
    }

    /// 日志追加一行（底栏显示最后一条；保留最近 50 条）。
    pub fn log_line(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 50 {
            self.log.remove(0);
        }
    }

    /// 打开多行日志查看器，默认翻到最近一页；`None` 时无动作。
    pub fn open_log_view(&mut self) {
        let offset = self.log.len().saturating_sub(LOG_PAGE_SIZE);
        self.log_view = Some(LogView { offset });
    }

    /// 当前页第一行（已按日志长度与页大小夹紧）。
    #[must_use]
    pub fn log_view_start(&self, view: &LogView) -> usize {
        let max_start = self.log.len().saturating_sub(LOG_PAGE_SIZE);
        view.offset.min(max_start)
    }

    /// 查看器翻页：`delta` 为页数，负数向上；夹在 `0..=max_start`。
    pub fn scroll_log_view(&mut self, pages: isize) {
        let view = some_or_return!(self.log_view.as_mut());
        let max_start = self.log.len().saturating_sub(LOG_PAGE_SIZE);
        let step = LOG_PAGE_SIZE as isize * pages;
        let next = (view.offset as isize)
            .saturating_add(step)
            .clamp(0, max_start as isize);
        view.offset = next as usize;
    }

    /// 查看器逐行滚动（`j`/`k`）。
    pub fn scroll_log_view_lines(&mut self, delta: isize) {
        let view = some_or_return!(self.log_view.as_mut());
        let max_start = self.log.len().saturating_sub(LOG_PAGE_SIZE);
        let next = (view.offset as isize)
            .saturating_add(delta)
            .clamp(0, max_start as isize);
        view.offset = next as usize;
    }

    /// 查看器按键：只认翻页/逐行/Esc/q；其他键吞掉，⛔ 不漏到网格编辑。
    fn handle_log_view_key(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.log_view = None;
                self.log_line("关闭日志查看器".to_owned());
            }
            KeyCode::PageUp => self.scroll_log_view(-1),
            KeyCode::PageDown => self.scroll_log_view(1),
            KeyCode::Char('k') => self.scroll_log_view_lines(-1),
            KeyCode::Char('j') => self.scroll_log_view_lines(1),
            KeyCode::Char('g') => {
                if let Some(view) = self.log_view.as_mut() {
                    view.offset = 0;
                }
            }
            KeyCode::Char('G') => {
                let max_start = self.log.len().saturating_sub(LOG_PAGE_SIZE);
                if let Some(view) = self.log_view.as_mut() {
                    view.offset = max_start;
                }
            }
            _ => {}
        }
    }

    /// 裸数字 1–5 的冲突回执（K1）：TUI 把它留在 Vi 计数前缀，不冒充 GUI 工具键。
    fn log_gui_digit_as_vi_count(&mut self, ch: char) {
        self.log_line(format!(
            "数字 {ch}：TUI 保留为 Vi 计数前缀（GUI 的数字 1–5 是选工具；TUI v1 无工具系统，未切换）"
        ));
    }

    /// NORMAL 模式未绑定键的可见回执：不再空吞，写明“已忽略”的层与原因。
    fn log_unbound_normal_key(&mut self, ch: char) {
        self.log_line(format!(
            "键 {ch}：NORMAL 模式未绑定，已忽略（Vi 层无此动作；命令键见 :help）"
        ));
    }

    fn refresh_track_ids(&mut self) {
        let mut ids = self.project.display_track_ids();
        let master = self.project.master_bus_track_id;
        if self.project.tracks.contains_key(&master) {
            ids.push(master);
        }
        self.track_ids = ids;
        if self.selected >= self.track_ids.len() {
            self.selected = self.track_ids.len().saturating_sub(1);
        }
    }

    /// 墙钟泵送 + 快照回收心跳 + 电平抽干。播放时位置按真实时间推进（控制面模式，无声）。
    pub fn tick(&mut self) {
        for message in self.sound.tick() {
            self.log_line(message);
        }
        self.host.pump_wall_clock();
        self.retry_deferred_publish();
        self.report_audio_issues();
        // T-FIX-2017685：每跳把循环计划同步给宿主（与 GUI live_surface 同口径；
        // 值没变时 set_loop_plan 内部直接返回），工程区间被编辑/撤销/重开后
        // 下一跳即生效，心跳里的 enforce_loop 据此回卷。
        self.sync_loop_plan();
        let _ = self.host.heartbeat();
        if self.automation_project_pending {
            self.automation_project_pending = false;
            let _ = self.host.publish_automation(Some(&self.project));
        } else {
            let _ = self.host.publish_automation(None);
        }
        if let Some(collector) = &mut self.collector {
            let mut scratch = [MeterFrame::default(); 128];
            let drained = collector.drain_latest(&mut scratch);
            let master = self.project.master_bus_track_id;
            for frame in &scratch[..drained] {
                if frame.node == master {
                    self.master_peak = frame.peak.max(self.master_peak * METER_DECAY);
                } else {
                    let peak = self.track_peaks.entry(frame.node).or_insert(0.0);
                    *peak = frame.peak.max(*peak * METER_DECAY);
                }
            }
            if drained == 0 {
                self.master_peak *= METER_DECAY;
            }
            for peak in self.track_peaks.values_mut() {
                *peak *= METER_DECAY;
            }
            self.track_peaks.retain(|_, peak| *peak > METER_FLOOR);
        }
    }

    /// 把引擎的音频注入读数收成**一条**日志（只在修订变化且确有跳过时说话）。
    fn report_audio_issues(&mut self) {
        let revision = self.host.audio_clip_report().revision;
        if revision == self.audio_revision {
            return;
        }
        self.audio_revision = revision;
        let (injected, skipped) = {
            let report = self.host.audio_clip_report();
            (report.injected_assets, report.skipped.clone())
        };
        if skipped.is_empty() {
            return;
        }
        let mut line = format!("音频片段：注入 {injected} 个 / 跳过 {} 个", skipped.len());
        for skip in &skipped {
            line.push_str(&format!("；{}：{}", skip.asset, skip.reason));
        }
        self.log_line(line);
    }

    /// 播放/暂停切换（GUI `Space` 的落点，与 GUI 同一个宿主方法）。
    pub fn toggle_play(&mut self) {
        let reading = self.host.toggle_play();
        self.log_line(match reading.state {
            TransportState::Playing => "播放".to_owned(),
            _ => "暂停".to_owned(),
        });
    }

    /// 停止（位置保留）。
    pub fn stop(&mut self) {
        if self.finish_active_record() {
            self.log_line("停播时已自动停录并收尾".to_owned());
        }
        self.host.stop();
        self.log_line("停止".to_owned());
    }

    /// 回到起点（GUI `Enter` 的语义：定位到 0，不改播放状态）。
    pub fn go_to_beginning(&mut self) {
        self.host.send_transport(&[TransportCommand::SeekTicks(0)]);
        self.cursor_bar = 0;
        self.log_line("回到起点".to_owned());
    }

    /// 一次编辑的唯一落点：经撤销端口提交 `ops`（进提交史、可撤销），
    fn commit_edit(&mut self, message: &str, ops: Vec<Op>, what: &str) {
        let _ = self.commit_edit_result(message, ops, what);
    }

    /// [`commit_edit`] 的可判定版本：需要知道提交是否被模型拒绝的调用点
    fn commit_edit_result(&mut self, message: &str, ops: Vec<Op>, what: &str) -> bool {
        match self.port.commit_ops(now_ms(), message, ops) {
            Ok(_) => {
                self.dirty = true;
                self.sync_from_port();
                self.publish_snapshot(what);
                if self.autosave.enabled {
                    self.write_autosave_snapshot(false);
                }
                true
            }
            Err(refusal) => {
                self.log_line(format!("{what} 被拒绝：{refusal}"));
                false
            }
        }
    }

    /// `:clipedit`（别名 `:ce`）命令族：终端里对**真实写模型**的片段手柄做等价操作。
    fn command_clip(&mut self, rest: &str) {
        let args: Vec<&str> = rest.split_whitespace().collect();
        let Some(kind) = args.first().copied() else {
            self.log_line(
                "用法：:clipedit trim right <ticks> | :clipedit extend <ticks> | :clipedit loop <start> <end>|on|off | :clipedit fade in|out <ticks|off> | :clipedit overlaps"
                    .to_owned(),
            );
            return;
        };
        match kind {
            "trim" => {
                let mut tail = &args[1..];
                if tail.first() == Some(&"left") {
                    self.log_line(
                        "片段左缘裁剪的 TUI 命令入口未接：模型与 GUI 已落（`clip_trim_ops_for` 的 `ClipTrimEdge::Start`、`clip-<ulid>-trim-left` 命中区），但本命令族还没接左侧换算；不加半截命令"
                            .to_owned(),
                    );
                    return;
                }
                if tail.first() == Some(&"right") {
                    tail = &tail[1..];
                }
                match tail {
                    [ticks] => match ticks.parse::<u64>() {
                        Ok(0) => self.log_line("trim 的 tick 必须 > 0".to_owned()),
                        Ok(ticks) => match i64::try_from(ticks) {
                            Ok(ticks) => self.apply_clip_duration_delta(-ticks, "右缘裁剪"),
                            Err(_) => {
                                self.log_line("trim 的 tick 超出 i64 可表示范围，拒绝".to_owned());
                            }
                        },
                        Err(_) => {
                            self.log_line("用法：:clipedit trim right <ticks>（ticks > 0）".to_owned());
                        }
                    },
                    _ => self.log_line("用法：:clipedit trim right <ticks>（ticks > 0）".to_owned()),
                }
            }
            "extend" => match &args[1..] {
                [ticks] => match ticks.parse::<u64>() {
                    Ok(0) => self.log_line("extend 的 tick 必须 > 0".to_owned()),
                    Ok(ticks) => match i64::try_from(ticks) {
                        Ok(ticks) => self.apply_clip_duration_delta(ticks, "右缘延长"),
                        Err(_) => {
                            self.log_line("extend 的 tick 超出 i64 可表示范围，拒绝".to_owned());
                        }
                    },
                    Err(_) => self.log_line("用法：:clipedit extend <ticks>（ticks > 0）".to_owned()),
                },
                _ => self.log_line("用法：:clipedit extend <ticks>（ticks > 0）".to_owned()),
            },
            "loop" => {
                let edit = match &args[1..] {
                    ["off"] => yeban_app::host::ClipLoopEdit::Off,
                    ["on"] => yeban_app::host::ClipLoopEdit::On,
                    [start, end] => match (start.parse::<u64>(), end.parse::<u64>()) {
                        (Ok(start_tick), Ok(end_tick)) => {
                            yeban_app::host::ClipLoopEdit::Range {
                                start_tick,
                                end_tick,
                            }
                        }
                        _ => {
                            self.log_line(
                                "用法：:clipedit loop <start> <end>（摆放相对 tick）| on | off"
                                    .to_owned(),
                            );
                            return;
                        }
                    },
                    _ => {
                        self.log_line(
                            "用法：:clipedit loop <start> <end>（摆放相对 tick）| on | off".to_owned(),
                        );
                        return;
                    }
                };
                let ids = self.selected_clip_ids();
                match yeban_app::host::clip_loop_ops_for_many(&self.project, &ids, edit) {
                    Ok(ops) if ops.is_empty() => {
                        self.log_line("片段循环配置没有变化，未提交".to_owned());
                    }
                    Ok(ops) => {
                        self.commit_edit("tui: set clip loop", ops, "片段循环");
                    }
                    Err(reason) => self.log_line(format!("片段循环被拒绝：{reason}")),
                }
            }
            "fade" => {
                let (side, value) = match &args[1..] {
                    [side, value] => (*side, *value),
                    _ => {
                        self.log_line("用法：:clipedit fade in|out <ticks|off>".to_owned());
                        return;
                    }
                };
                let side = match side {
                    "in" => yeban_app::host::ClipFadeSide::In,
                    "out" => yeban_app::host::ClipFadeSide::Out,
                    _ => {
                        self.log_line("用法：:clipedit fade in|out <ticks|off>".to_owned());
                        return;
                    }
                };
                let ticks = if value == "off" {
                    None
                } else {
                    match value.parse::<u64>() {
                        Ok(ticks) if ticks > 0 => Some(ticks),
                        _ => {
                            self.log_line(
                                "淡值时值必须 > 0；清除用 `off`：:clipedit fade in|out <ticks|off>"
                                    .to_owned(),
                            );
                            return;
                        }
                    }
                };
                let ids = self.selected_clip_ids();
                match yeban_app::host::clip_fade_ops_for_many(&self.project, &ids, side, ticks) {
                    Ok(ops) if ops.is_empty() => {
                        self.log_line("片段淡值没有变化，未提交".to_owned());
                    }
                    Ok(ops) => {
                        let committed =
                            self.commit_edit_result("tui: set clip fade", ops, "片段淡入淡出");
                        if committed {
                            self.report_clip_fade_containment_notices();
                        }
                    }
                    Err(reason) => self.log_line(format!("片段淡值被拒绝：{reason}")),
                }
            }
            "overlaps" => {
                if !matches!(&args[1..], []) {
                    self.log_line("用法：:clipedit overlaps（只看当前选中轨）".to_owned());
                    return;
                }
                let notices = self.clip_fade_containment_notices();
                if notices.is_empty() {
                    self.log_line("当前轨没有包含式重叠（无 XF）".to_owned());
                } else {
                    self.log_line(format!(
                        "当前轨有 {} 处包含式重叠：内层整段落在另一条里且先结束 ⇒ 不做交叉淡化（无 XF）",
                        notices.len()
                    ));
                    for notice in notices {
                        self.log_line(notice.display());
                    }
                }
            }
            _ => self.log_line(
                "用法：:clipedit trim right <ticks> | :clipedit extend <ticks> | :clipedit loop <start> <end>|on|off | :clipedit fade in|out <ticks|off> | :clipedit overlaps"
                    .to_owned(),
            ),
        }
    }

    /// 领域层 `Fault` 的人话文本（与 GUI `phase_align_gui::fault_text` 同一口径）。
    fn domain_fault_text(fault: &yeban_mcp::domain::error::Fault) -> String {
        match fault {
            yeban_mcp::domain::error::Fault::Domain { message, .. } => message.clone(),
            yeban_mcp::domain::error::Fault::Impl { error } => format!("{error:?}"),
        }
    }

    /// 高级编辑（量化/人性化）的作用域：音符视图里用该视图的片段 + 已选音符；
    fn advanced_edit_scope(&self) -> Option<(String, EntityId, Option<BTreeSet<EntityId>>)> {
        if let Some(ListView::Notes {
            placement_id,
            clip_id,
            ..
        }) = self.list_view
        {
            let selected = if self.note_selection.is_empty() {
                None
            } else {
                Some(self.note_selection.clone())
            };
            return Some((placement_id.to_canonical_string(), clip_id, selected));
        }
        let (_, placement_id, placement) = self.clip_at_cursor()?;
        Some((placement_id.to_canonical_string(), placement.clip_id, None))
    }

    /// 作用域内的音符数（空展开时区分“无音符”与“已在位”）；非 MIDI 片段返回 `None`。
    fn scope_midi_note_count(
        &self,
        clip_id: EntityId,
        selected: &Option<BTreeSet<EntityId>>,
    ) -> Option<usize> {
        let notes = self
            .project
            .clip_pool
            .get(&clip_id)
            .and_then(|entry| entry.content.notes())?;
        Some(match selected {
            Some(ids) if !ids.is_empty() => notes.keys().filter(|id| ids.contains(id)).count(),
            _ => notes.len(),
        })
    }

    /// `:quantize [网格 tick，默认 240] [强度 0..=100，默认 100] [摇摆 0..=100，默认 0]`。
    fn command_quantize(&mut self, rest: &str) {
        const USAGE: &str =
            "用法：:quantize [网格 tick，默认 240] [强度 0..=100，默认 100] [摇摆 0..=100，默认 0]";
        let mut args = rest.split_whitespace();
        let grid = match args.next() {
            None => 240,
            Some(text) => match text.parse::<u64>() {
                Ok(grid) if grid > 0 => grid,
                _ => {
                    self.log_line(format!("网格须为 > 0 的整数 tick：{USAGE}"));
                    return;
                }
            },
        };
        let strength = match args.next() {
            None => 100,
            Some(text) => match text.parse::<u64>() {
                Ok(strength) if strength <= 100 => strength,
                _ => {
                    self.log_line(format!("强度须为 0..=100 的整数：{USAGE}"));
                    return;
                }
            },
        };
        let swing = match args.next() {
            None => 0,
            Some(text) => match text.parse::<u64>() {
                Ok(swing) if swing <= 100 => swing,
                _ => {
                    self.log_line(format!("摇摆须为 0..=100 的整数：{USAGE}"));
                    return;
                }
            },
        };
        if args.next().is_some() {
            self.log_line(USAGE.to_owned());
            return;
        }
        let Some((placement_ulid, clip_id, selected)) = self.advanced_edit_scope() else {
            self.log_line("光标处无片段：先把光标移到片段上".to_owned());
            return;
        };
        let Some(note_count) = self.scope_midi_note_count(clip_id, &selected) else {
            self.log_line("选中的片段不是 MIDI 片段，量化只对 MIDI 片段生效".to_owned());
            return;
        };
        if note_count == 0 {
            self.log_line("选中的剪辑里没有音符".to_owned());
            return;
        }
        let ops = match yeban_app::host::quantize_clip_ops_for_with_swing(
            &self.project,
            &placement_ulid,
            grid,
            u16::try_from(strength * 10).unwrap_or(u16::MAX),
            u16::try_from(swing * 10).unwrap_or(u16::MAX),
            selected.as_ref(),
        ) {
            Ok(ops) => ops,
            Err(reason) => {
                self.log_line(format!("量化失败：{reason}"));
                return;
            }
        };
        if ops.is_empty() {
            if strength == 0 {
                self.log_line("强度为 0，未改动".to_owned());
            } else {
                self.log_line("已在网格上，无需量化".to_owned());
            }
            return;
        }
        let changed = ops
            .iter()
            .filter(|op| matches!(op, Op::SetNoteTiming { .. }))
            .count();
        if self.commit_edit_result("tui: quantize", ops, "量化") {
            self.log_line(format!(
                "量化完成：{changed} 个音符已对齐到网格（网格 {grid} tick，强度 {strength}%，摇摆 {swing}%）"
            ));
        }
    }

    /// `:humanize [种子，默认工程 rng_seed] [时间抖动 tick，默认 10] [力度抖动，默认 10]`。
    fn command_humanize(&mut self, rest: &str) {
        const USAGE: &str = "用法：:humanize [种子，默认工程随机种子] [时间抖动 tick，默认 10] [力度抖动 0..=127，默认 10]";
        let mut args = rest.split_whitespace();
        let seed = match args.next() {
            None => self.project.rng_seed,
            Some(text) => match text.parse::<u64>() {
                Ok(seed) => seed,
                Err(_) => {
                    self.log_line(format!("种子须为非负整数：{USAGE}"));
                    return;
                }
            },
        };
        let time_jitter = match args.next() {
            None => 10,
            Some(text) => match text.parse::<u64>() {
                Ok(jitter) => jitter,
                Err(_) => {
                    self.log_line(format!("时间抖动须为非负整数 tick：{USAGE}"));
                    return;
                }
            },
        };
        let velocity_jitter = match args.next() {
            None => 10,
            Some(text) => match text.parse::<u64>() {
                Ok(jitter) if jitter <= 127 => jitter,
                _ => {
                    self.log_line(format!("力度抖动须为 0..=127 的整数：{USAGE}"));
                    return;
                }
            },
        };
        if args.next().is_some() {
            self.log_line(USAGE.to_owned());
            return;
        }
        let Some((placement_ulid, clip_id, selected)) = self.advanced_edit_scope() else {
            self.log_line("光标处无片段：先把光标移到片段上".to_owned());
            return;
        };
        let Some(note_count) = self.scope_midi_note_count(clip_id, &selected) else {
            self.log_line("选中的片段不是 MIDI 片段，人性化只对 MIDI 片段生效".to_owned());
            return;
        };
        if note_count == 0 {
            self.log_line("选中的剪辑里没有音符".to_owned());
            return;
        }
        if time_jitter == 0 && velocity_jitter == 0 {
            self.log_line("时间与力度抖动均为 0，未改动".to_owned());
            return;
        }
        let ops = match yeban_app::host::humanize_clip_ops_for(
            &self.project,
            &placement_ulid,
            seed,
            time_jitter,
            u8::try_from(velocity_jitter).unwrap_or(u8::MAX),
            selected.as_ref(),
        ) {
            Ok(ops) => ops,
            Err(reason) => {
                self.log_line(format!("人性化失败：{reason}"));
                return;
            }
        };
        if self.commit_edit_result("tui: humanize", ops, "人性化") {
            self.log_line(format!(
                "人性化完成：{note_count} 个音符已抖动（种子 {seed}、时间 ±{time_jitter} tick、力度 ±{velocity_jitter}）"
            ));
        }
    }

    /// `:phase-align <基准轨> <目标轨> [最大延迟毫秒，默认 50] [apply]`。
    fn command_phase_align(&mut self, rest: &str) {
        const USAGE: &str = "用法：:phase-align <基准轨> <目标轨> [最大延迟毫秒，默认 50] [apply]（轨可用序号或轨名）";
        let mut args = rest.split_whitespace();
        let Some(reference_arg) = args.next() else {
            self.log_line(USAGE.to_owned());
            return;
        };
        let Some(target_arg) = args.next() else {
            self.log_line(USAGE.to_owned());
            return;
        };
        let max_lag_ms = match args.next() {
            None => 50.0,
            Some(text) => match text.parse::<f64>() {
                Ok(value) => value,
                Err(_) => {
                    self.log_line(format!("最大延迟须为数字（毫秒）：{USAGE}"));
                    return;
                }
            },
        };
        let apply = match args.next() {
            None => false,
            Some("apply") => true,
            Some(_) => {
                self.log_line(USAGE.to_owned());
                return;
            }
        };
        if args.next().is_some() {
            self.log_line(USAGE.to_owned());
            return;
        }
        let Some(reference) = self.resolve_track_arg(reference_arg) else {
            self.log_line(format!("没有该轨道：{reference_arg}"));
            return;
        };
        let Some(target) = self.resolve_track_arg(target_arg) else {
            self.log_line(format!("没有该轨道：{target_arg}"));
            return;
        };
        let assets: BTreeMap<AssetHash, Vec<u8>> = self.port.assets().into_iter().collect();
        let project_dir = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
        let provider = yeban_mcp::phase_align_auto_provider::RealPhaseAlignAutoProvider::new(
            yeban_mcp::song_overview_provider::ProviderContext::shared(
                project_dir,
                std::sync::Arc::new(assets),
            ),
        );
        let outcome = match yeban_mcp::domain::phase_align_auto::measure_phase_alignment(
            &self.project,
            &provider,
            reference,
            target,
            max_lag_ms,
            apply,
        ) {
            Ok(outcome) => outcome,
            Err(fault) => {
                self.log_line(format!("相位对齐失败：{}", Self::domain_fault_text(&fault)));
                return;
            }
        };
        if !apply {
            self.log_line(format!(
                "相位测量：{}（加 apply 提交补偿）",
                outcome.description
            ));
            return;
        }
        if outcome.ops.is_empty() {
            self.log_line(format!("相位对齐：{}（无需补偿）", outcome.description));
            return;
        }
        if self.commit_edit_result(&outcome.title, outcome.ops, "相位对齐") {
            self.log_line(format!("相位对齐已提交：{}", outcome.description));
        }
    }

    /// `:phase-align` 的轨参数：1 起序号（轨道条顺序）或轨名精确匹配。
    fn resolve_track_arg(&self, arg: &str) -> Option<EntityId> {
        if let Ok(index) = arg.parse::<usize>() {
            if (1..=self.track_ids.len()).contains(&index) {
                return Some(self.track_ids[index - 1]);
            }
            return None;
        }
        self.track_ids.iter().copied().find(|id| {
            self.project
                .tracks
                .get(id)
                .is_some_and(|track| track.name == arg)
        })
    }

    /// `:otcp submit|status|apply …` 命令族。
    fn command_otcp(&mut self, rest: &str) {
        const USAGE: &str = "用法：:otcp submit <调根音 0..=11> <音阶> [模式，默认 snapNotes] [标准音 Hz，默认 440] | :otcp status <任务> | :otcp apply <任务>";
        let mut parts = rest.splitn(2, char::is_whitespace);
        match parts.next().unwrap_or("") {
            "submit" => self.command_otcp_submit(parts.next().unwrap_or("").trim(), USAGE),
            "status" => self.command_otcp_status(parts.next().unwrap_or("").trim(), USAGE),
            "apply" => self.command_otcp_apply(parts.next().unwrap_or("").trim(), USAGE),
            _ => self.log_line(USAGE.to_owned()),
        }
    }

    fn command_otcp_submit(&mut self, args: &str, usage: &str) {
        let mut tokens = args.split_whitespace();
        let Some(key_root_text) = tokens.next() else {
            self.log_line(usage.to_owned());
            return;
        };
        let Some(scale) = tokens.next() else {
            self.log_line(usage.to_owned());
            return;
        };
        let mode = tokens.next().unwrap_or("snapNotes");
        let tuning = match tokens.next() {
            None => 440.0,
            Some(text) => match text.parse::<f64>() {
                Ok(value) => value,
                Err(_) => {
                    self.log_line(format!("标准音须为数字（Hz）：{usage}"));
                    return;
                }
            },
        };
        if tokens.next().is_some() {
            self.log_line(usage.to_owned());
            return;
        }
        let key_root = match key_root_text.parse::<u64>() {
            Ok(value) => match yeban_mcp::domain::otcp::validate_key_root(value) {
                Ok(root) => root,
                Err(fault) => {
                    self.log_line(format!(
                        "OTCP 提交失败：{}",
                        Self::domain_fault_text(&fault)
                    ));
                    return;
                }
            },
            Err(_) => {
                self.log_line(format!("调根音须为 0..=11 的整数：{usage}"));
                return;
            }
        };
        let scale = match yeban_mcp::domain::otcp::validate_scale(scale) {
            Ok(scale) => scale,
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 提交失败：{}",
                    Self::domain_fault_text(&fault)
                ));
                return;
            }
        };
        let mode = match yeban_mcp::domain::otcp::validate_mode(mode) {
            Ok(mode) => mode,
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 提交失败：{}",
                    Self::domain_fault_text(&fault)
                ));
                return;
            }
        };
        let tuning_hz = match yeban_mcp::domain::otcp::validate_tuning_hz(tuning) {
            Ok(tuning_hz) => tuning_hz,
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 提交失败：{}",
                    Self::domain_fault_text(&fault)
                ));
                return;
            }
        };
        let Some((track_id, _, placement)) = self.clip_at_cursor() else {
            self.log_line("光标处无片段：先把光标移到片段上".to_owned());
            return;
        };
        let is_audio = self
            .project
            .clip_pool
            .get(&placement.clip_id)
            .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
        if !is_audio {
            self.log_line("光标处片段不是音频片段，OTCP 只对音频片段生效".to_owned());
            return;
        }
        let outcome = match yeban_mcp::domain::otcp::submit_correction(
            &self.project,
            |hash| self.port.asset_bytes(hash),
            track_id,
            placement.clip_id,
            key_root,
            scale,
            mode,
            tuning_hz,
            true,
            false,
            Vec::new(),
        ) {
            Ok(outcome) => outcome,
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 提交失败：{}",
                    Self::domain_fault_text(&fault)
                ));
                return;
            }
        };
        self.log_line(format!(
            "OTCP 已提交：任务 {} 运行中 · 用 :otcp status {} 轮询完成情况",
            outcome.job_id, outcome.job_id
        ));
    }

    fn command_otcp_status(&mut self, job_id: &str, usage: &str) {
        let job_id = job_id.trim();
        if job_id.is_empty() || job_id.contains(char::is_whitespace) {
            self.log_line(usage.to_owned());
            return;
        }
        match yeban_mcp::domain::otcp::job_data(job_id, Some(&self.project)) {
            Ok(data) => {
                let status = data
                    .get("status")
                    .and_then(|value| value.as_str())
                    .unwrap_or("未知");
                self.log_line(format!("OTCP 任务 {job_id}：{status} · {data}"));
            }
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 查询失败：{}",
                    Self::domain_fault_text(&fault)
                ));
            }
        }
    }

    fn command_otcp_apply(&mut self, job_id: &str, usage: &str) {
        let job_id = job_id.trim();
        if job_id.is_empty() || job_id.contains(char::is_whitespace) {
            self.log_line(usage.to_owned());
            return;
        }
        let parts = match yeban_mcp::domain::otcp::delivery_for_job(&self.project, job_id) {
            Ok(parts) => parts,
            Err(fault) => {
                self.log_line(format!(
                    "OTCP 交付失败：{}",
                    Self::domain_fault_text(&fault)
                ));
                return;
            }
        };
        if self.commit_edit_result(&parts.title, parts.ops, "OTCP 交付") {
            match yeban_mcp::domain::otcp::mark_job_delivered(job_id, "tui-direct") {
                Ok(()) => self.log_line(format!("OTCP 交付已提交：{}", parts.title)),
                Err(fault) => self.log_line(format!(
                    "OTCP 交付已提交，但标记交付失败：{}",
                    Self::domain_fault_text(&fault)
                )),
            }
        }
    }

    /// `:clipedit trim/extend` 的唯一落点：先逐条算新时值，任何一条会掉到 0 就整批拒绝；
    fn apply_clip_duration_delta(&mut self, delta: i64, what: &str) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可改时值".to_owned());
            return;
        }
        for ulid in &ids {
            let Ok(placement_id) = ulid.parse::<EntityId>() else {
                self.log_line(format!("片段身份非法：{ulid}"));
                return;
            };
            let Some((_, placement)) = self.clip_placement_by_id(placement_id) else {
                self.log_line(format!("片段 `{ulid}` 不存在"));
                return;
            };
            if delta < 0 {
                let step = delta.unsigned_abs();
                if step >= placement.duration_ticks {
                    self.log_line(format!(
                        "片段 `{ulid}` 时值 {} tick，{what} {step} 后会低于 1 tick；至少留 1 tick",
                        placement.duration_ticks
                    ));
                    return;
                }
            } else if placement
                .duration_ticks
                .checked_add(delta.unsigned_abs())
                .is_none()
            {
                self.log_line(format!("片段 `{ulid}` 时值越界，{what}被拒绝"));
                return;
            }
        }
        let ops = yeban_app::host::clip_duration_ops_for_many(&self.project, &ids, delta);
        if ops.is_empty() {
            self.log_line("片段时值没有变化，未提交".to_owned());
            return;
        }
        self.commit_edit("tui: resize clip duration", ops, what);
    }

    /// 顶栏用的紧凑走带开关读数（窄终端也看得见；完整中文在
    #[must_use]
    pub fn transport_switch_badges(&self) -> String {
        let metronome = if self.project.transport.metronome_enabled {
            "●"
        } else {
            "○"
        };
        let cycle = if self.loop_enabled { "●" } else { "○" };
        let count_in = match self.project.transport.count_in_bars {
            0 => "○".to_owned(),
            bars => format!("{bars}"),
        };
        format!("节拍{metronome} 循环{cycle} 预备{count_in}")
    }

    /// 走带三开关的可读状态（顶栏与判据共用：节拍器 / 循环区 / 预备拍）。
    #[must_use]
    pub fn transport_switches_line(&self) -> String {
        let metronome = if self.project.transport.metronome_enabled {
            "开"
        } else {
            "关"
        };
        let cycle = if self.loop_enabled { "开" } else { "关" };
        let count_in = match self.project.transport.count_in_bars {
            0 => "关".to_owned(),
            bars => format!("{bars} 小节"),
        };
        format!("节拍器 {metronome} · 循环 {cycle} · 预备拍 {count_in}")
    }

    /// 当前循环计划：开关 = 本地 `loop_enabled`（GUI `cycle_enabled`/`is_looping`
    /// 的镜像，打开工程按保存值恢复，与 GUI RestoreSaved 同口径），区间 = 工程
    /// `transport.cycle_start/end_tick`（与 GUI 文档→界面同步同一事实源）。
    #[must_use]
    pub fn loop_plan(&self) -> LoopPlan {
        LoopPlan {
            enabled: self.loop_enabled,
            start_tick: self.project.transport.cycle_start_tick.unwrap_or(0),
            end_tick: self.project.transport.cycle_end_tick.unwrap_or(0),
        }
    }

    /// 把 [`Self::loop_plan`] 写给宿主（T-FIX-2017685：此前从不喂，`:loop`
    /// 是只翻本地布尔的假开关，播放永不回卷）。
    fn sync_loop_plan(&mut self) {
        let plan = self.loop_plan();
        self.host.set_loop_plan(plan);
    }

    /// `:loop [on|off|toggle|<start_tick> <end_tick>]` 与 GUI `ToggleCycle`
    /// 的唯一落点。给两个 tick = 设区间：写进工程走带配置（可撤销、随工程
    /// 保存，与 GUI `persist_cycle_range` 同源）并打开循环。
    fn set_loop(&mut self, arg: &str) {
        let parts: Vec<&str> = arg.split_whitespace().collect();
        if parts.len() == 2
            && let (Ok(start), Ok(end)) = (parts[0].parse::<u64>(), parts[1].parse::<u64>())
        {
            self.set_loop_range(start, end);
            return;
        }
        let next = match arg {
            "" | "toggle" => !self.loop_enabled,
            "on" => true,
            "off" => false,
            _ => {
                self.log_line("用法：:loop [on|off|toggle|<start_tick> <end_tick>]".to_owned());
                return;
            }
        };
        self.loop_enabled = next;
        // T-FIX-2020705：开关翻转随工程落盘（与 GUI 同一口径）。
        {
            let old_config = self.project.transport;
            if old_config.cycle_enabled != next {
                let mut new_config = old_config;
                new_config.cycle_enabled = next;
                let op = Op::SetTransportConfig {
                    old_config,
                    new_config,
                };
                if !self.commit_edit_result("tui: toggle loop", vec![op], "循环开关") {
                    self.loop_enabled = !next;
                    return;
                }
            }
        }
        self.sync_loop_plan();
        let plan = self.loop_plan();
        if next && !plan.is_active() {
            // 与 GUI 一样开关照翻，但必须响亮：没区间就不会回卷，不冒充已循环。
            self.log_line(
                "循环开，但工程未设循环区间，播放不会回卷（:loop <start_tick> <end_tick> 设区间）"
                    .to_owned(),
            );
        } else if next {
            self.log_line(format!(
                "循环开（区间 {}–{} tick，与 GUI 走带栏同一开关，播放到终点回卷）",
                plan.start_tick, plan.end_tick
            ));
        } else {
            self.log_line("循环关（与 GUI 走带栏同一开关）".to_owned());
        }
    }

    /// 设循环区间并打开循环（GUI「按选区设循环」落区间的 TUI 等价入口）。
    fn set_loop_range(&mut self, start: u64, end: u64) {
        if end <= start {
            self.log_line(format!(
                "循环区间无效：结束 tick 必须大于开始 tick（{start} - {end}），未设置"
            ));
            return;
        }
        let old_config = self.project.transport;
        let mut new_config = old_config;
        new_config.cycle_start_tick = Some(start);
        new_config.cycle_end_tick = Some(end);
        // T-FIX-2020705：区间与开关同事务落盘（与 GUI 同一口径）。
        new_config.cycle_enabled = true;
        if new_config != old_config {
            let op = Op::SetTransportConfig {
                old_config,
                new_config,
            };
            if !self.commit_edit_result("tui: set loop range", vec![op], "循环区间") {
                return;
            }
        }
        self.loop_enabled = true;
        self.sync_loop_plan();
        self.log_line(format!(
            "循环开（区间 {start}–{end} tick，与 GUI 走带栏同一开关，播放到终点回卷）"
        ));
    }

    /// `:metronome [on|off|toggle]` 与 GUI `Action::ToggleMetronome` 的共同落点。
    fn set_metronome(&mut self, arg: &str) {
        let old_config = self.project.transport;
        let next = match arg {
            "" | "toggle" => !old_config.metronome_enabled,
            "on" => true,
            "off" => false,
            _ => {
                self.log_line("用法：:metronome [on|off|toggle]".to_owned());
                return;
            }
        };
        if next == old_config.metronome_enabled {
            self.log_line(format!(
                "节拍器已经是{}（工程走带配置未变）",
                if next { "开" } else { "关" }
            ));
            return;
        }
        let mut new_config = old_config;
        new_config.metronome_enabled = next;
        let op = Op::SetTransportConfig {
            old_config,
            new_config,
        };
        self.commit_edit("toggle metronome", vec![op], "节拍器");
    }

    /// `:count-in [0|1|2]` 与 GUI `Action::ToggleCountIn` 的共同落点（拨动 = 0→1→2→0）。
    fn set_count_in(&mut self, arg: &str) {
        let old_config = self.project.transport;
        let next = match arg {
            "" | "toggle" => match old_config.count_in_bars {
                0 => 1,
                1 => 2,
                _ => 0,
            },
            "0" => 0,
            "1" => 1,
            "2" => 2,
            _ => {
                self.log_line("用法：:count-in [0|1|2]".to_owned());
                return;
            }
        };
        if next == old_config.count_in_bars {
            self.log_line(format!("预备拍已经是 {next} 小节（工程走带配置未变）"));
            return;
        }
        let mut new_config = old_config;
        new_config.count_in_bars = next;
        let op = Op::SetTransportConfig {
            old_config,
            new_config,
        };
        self.commit_edit("set count-in", vec![op], "预备拍");
    }

    /// 以撤销端口的当前版刷新本地镜像（提交/撤销/重做后必走）。
    fn sync_from_port(&mut self) {
        self.project = self.port.project();
        self.invalidate_scene_readout();
        self.automation_project_pending = true;
        self.refresh_track_ids();
        if let Some(ListView::Notes { clip_id, .. }) = self.list_view
            && !self.project.clip_pool.contains_key(&clip_id)
        {
            self.list_view = None;
            self.note_selection.clear();
        }
        if matches!(self.list_view, Some(ListView::Notes { .. })) {
            let live: BTreeSet<EntityId> =
                self.view_notes().into_iter().map(|note| note.id).collect();
            self.note_selection.retain(|id| live.contains(id));
        } else {
            self.note_selection.clear();
        }
        if let Some(ListView::Automation { track_id, .. }) = self.list_view
            && !self.project.tracks.contains_key(&track_id)
        {
            self.list_view = None;
        }
    }

    /// 把当前镜像增量发布到引擎（标记取端口显示态，与 GUI 同一口径）。
    fn publish_snapshot(&mut self, what: &str) {
        let mark = EditMark::from_display(&self.port.display());
        match self.host.publish_project(&self.project, mark) {
            Ok(PublishOutcome::Published(_)) => {
                self.publish_deferred = false;
                self.log_line(format!("{what}（已发布到引擎）"));
            }
            Ok(PublishOutcome::Deferred) => {
                self.publish_deferred = true;
                self.log_line(format!("{what}（解码转后台，就绪后自动发布）"));
            }
            Err(error) => {
                self.publish_deferred = false;
                self.log_line(format!("{what} 发布失败：{error:?}"));
            }
        }
    }

    /// ⭐ P0-7 延后发布的每跳重试：标记从端口显示态现算（与 `publish_snapshot`
    fn retry_deferred_publish(&mut self) {
        if !self.publish_deferred {
            return;
        }
        let mark = EditMark::from_display(&self.port.display());
        match self.host.publish_project(&self.project, mark) {
            Ok(PublishOutcome::Published(_)) => {
                self.publish_deferred = false;
                self.log_line("后台解码就绪（已发布到引擎）".to_owned());
            }
            Ok(PublishOutcome::Deferred) => {}
            Err(error) => {
                self.publish_deferred = false;
                self.log_line(format!("后台解码后的发布失败：{error:?}"));
            }
        }
    }

    /// 撤销 `steps` 步（GUI `Ctrl+Z` 与 Vi `u` 的共同落点）。
    pub fn undo(&mut self, steps: usize) {
        let action = if steps == 1 {
            UiAction::Undo
        } else {
            UiAction::UndoMany(steps)
        };
        self.apply_history_outcome("撤销", self.port.perform(action));
    }

    /// 重做 `steps` 步（GUI `Ctrl+Shift+Z` 与 Vi `Ctrl+R` 的共同落点）。
    pub fn redo(&mut self, steps: usize) {
        let action = if steps == 1 {
            UiAction::Redo
        } else {
            UiAction::RedoMany(steps)
        };
        self.apply_history_outcome("重做", self.port.perform(action));
    }

    /// 解析 `:undo [N]` / `:redo [N]` 的可选步数；省略为 1，0、非整数或超过
    /// [`MAX_STEPS`] 都响亮拒绝（不静默夹取，与 MCP 的 `steps` 上限同一口径）。
    fn parse_history_steps(&mut self, rest: &str, command: &str) -> Option<usize> {
        let rest = rest.trim();
        if rest.is_empty() {
            return Some(1);
        }
        match rest.parse::<usize>() {
            Ok(0) => {
                self.log_line(format!(
                    "用法：:{command} [N]（N 为 1..={MAX_STEPS} 的整数，省略为 1；收到 `0`）"
                ));
                None
            }
            Ok(steps) if steps > MAX_STEPS => {
                self.log_line(format!(
                    "用法：:{command} [N]（N 为 1..={MAX_STEPS} 的整数，省略为 1；收到 `{steps}` 超出上限）"
                ));
                None
            }
            Ok(steps) => Some(steps),
            Err(_) => {
                self.log_line(format!(
                    "用法：:{command} [N]（N 为 1..={MAX_STEPS} 的整数，省略为 1；收到 `{rest}`）"
                ));
                None
            }
        }
    }

    fn apply_history_outcome(&mut self, what: &str, outcome: ActionOutcome) {
        match outcome {
            ActionOutcome::Changed { steps, .. } => {
                self.dirty = true;
                self.sync_from_port();
                self.publish_snapshot(&format!("{what} {steps} 步"));
            }
            ActionOutcome::Refused { detail } => {
                self.log_line(format!("{what}被拒绝：{detail}"));
            }
            ActionOutcome::DisplayOnly => {}
        }
    }

    /// 切换选中轨静音（GUI 裸 `M`）。
    pub fn toggle_mute(&mut self) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let (old_mute, name) = (track.mute, track.name.clone());
        let state = if old_mute { "取消静音" } else { "静音" };
        self.commit_edit(
            "tui: set track mute",
            vec![Op::SetTrackMute {
                track_id: id,
                old_mute,
                new_mute: !old_mute,
            }],
            &format!("{name} {state}"),
        );
    }

    /// 切换选中轨独奏（GUI 裸 `S`）。
    pub fn toggle_solo(&mut self) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let (old_solo, name) = (track.solo, track.name.clone());
        let state = if old_solo { "取消独奏" } else { "独奏" };
        self.commit_edit(
            "tui: set track solo",
            vec![Op::SetTrackSolo {
                track_id: id,
                old_solo,
                new_solo: !old_solo,
            }],
            &format!("{name} {state}"),
        );
    }

    /// 混音微调（GUI `Cmd/Ctrl+Alt+方向` 的落点）：音量 ±1.0 dB / 声相 ±0.1，
    pub fn nudge_mixer(&mut self, param: MixerParam, direction: i32) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let (target, old_val, new_val, what) = match param {
            MixerParam::Volume => {
                let next = (track.volume_db + direction as f32 * 1.0).clamp(
                    yeban_app::bridge::FADER_MIN_DB,
                    yeban_app::bridge::FADER_MAX_DB,
                );
                (
                    AutomationTarget::TrackVolume { track_id: id },
                    track.volume_db,
                    next,
                    format!("{} 音量 {next:+.1} dB", track.name),
                )
            }
            MixerParam::Pan => {
                let next = (track.pan + direction as f32 * 0.1).clamp(-1.0, 1.0);
                (
                    AutomationTarget::TrackPan { track_id: id },
                    track.pan,
                    next,
                    format!("{} 声相 {next:+.1}", track.name),
                )
            }
        };
        self.commit_edit(
            "tui: set mixer param",
            vec![Op::SetParam {
                target,
                old_val,
                new_val,
            }],
            &what,
        );
    }

    /// 按摆放身份在当前工程里查快照（轨 / 摆放 / 快照）；不存在返回 `None`。
    fn clip_placement_by_id(&self, placement_id: EntityId) -> Option<(EntityId, ClipPlacement)> {
        for (track_id, track) in &self.project.tracks {
            if let Some(placement) = track.clips.get(&placement_id) {
                return Some((*track_id, *placement));
            }
        }
        None
    }

    /// 当前片段操作的**身份集**：多选集非空时用它（身份序），否则回落光标处片段。
    #[must_use]
    pub fn selected_clip_ids(&self) -> Vec<String> {
        if !self.clip_selection.is_empty() {
            let live: Vec<String> = self
                .clip_selection
                .iter()
                .filter(|id| self.clip_placement_by_id(**id).is_some())
                .map(|id| id.to_canonical_string())
                .collect();
            if !live.is_empty() {
                return live;
            }
        }
        self.clip_at_cursor()
            .map(|(_, placement_id, _)| placement_id.to_canonical_string())
            .into_iter()
            .collect()
    }

    /// 清空编曲区多选集（光标移动 / 单击语义：一次新定位取代旧框选）。
    fn clear_clip_selection(&mut self) {
        self.clip_selection.clear();
    }

    /// 是否正在键盘框选。
    #[must_use]
    pub const fn is_visual_selecting(&self) -> bool {
        self.visual.is_some()
    }

    /// `v` 的唯一落点：未框选 ⇒ 以当前光标为锚点起框；已在框选 ⇒ 收框并保留选区。
    pub fn toggle_visual_selection(&mut self) {
        self.toggle_visual_selection_with_mode(bridge::SelectionCombineMode::Replace);
    }

    /// 当前框选的组合模式（`None` = 未在框选）；供判据观测键义落点。
    #[must_use]
    pub fn visual_combine_mode(&self) -> Option<bridge::SelectionCombineMode> {
        self.visual.map(|visual| visual.mode)
    }

    /// 带组合模式的框选入口（T-FIX-1538）。
    pub fn toggle_visual_selection_with_mode(&mut self, mode: bridge::SelectionCombineMode) {
        if self.visual.is_some() {
            let selected = if matches!(self.list_view, Some(ListView::Notes { .. })) {
                self.note_selection.len()
            } else {
                self.clip_selection.len()
            };
            self.visual = None;
            self.log_line(format!("框选完成：{selected} 个对象"));
            return;
        }
        if matches!(self.list_view, Some(ListView::Notes { .. })) {
            let Some((_, _, note)) = self.selected_note() else {
                self.log_line("音符视图内没有可框选的音符".to_owned());
                return;
            };
            self.visual = Some(VisualSelection {
                notes: true,
                mode,
                anchor_track: self.selected,
                track: self.selected,
                anchor_tick: note.start_tick,
                tick: note.start_tick,
                anchor_pitch: note.pitch,
                pitch: note.pitch,
            });
            self.refresh_visual_selection();
            self.log_line("框选中：h/l 按吸附网格移时间、j/k 移音高，v/Esc 收框".to_owned());
            return;
        }
        if self.list_view.is_some() || self.focus != Pane::Grid || self.view != View::Arrangement {
            self.log_line("框选只在编曲片段网格或音符视图内接入".to_owned());
            return;
        }
        let tick = u64::try_from(self.cursor_bar)
            .unwrap_or(0)
            .saturating_mul(self.bar_ticks().max(1));
        self.visual = Some(VisualSelection {
            notes: false,
            mode,
            anchor_track: self.selected,
            track: self.selected,
            anchor_tick: tick,
            tick,
            anchor_pitch: 0,
            pitch: 0,
        });
        self.refresh_visual_selection();
        self.log_line("框选中：h/l 移小节、j/k 跨轨，v/Esc 收框".to_owned());
    }

    /// 取消框选并**清空**本次选中的对象（Esc 语义：不改工程、只撤掉这次框选）。
    fn cancel_visual_selection(&mut self) {
        let notes = self.visual.is_some_and(|visual| visual.notes);
        self.visual = None;
        if notes {
            self.note_selection.clear();
        } else {
            self.clip_selection.clear();
        }
        self.log_line("已取消框选".to_owned());
    }

    /// 框选游标移动（`apply_motion` 在框选态的唯一落点；计数前缀已折算进 `count`）。
    fn apply_visual_motion(&mut self, motion: ViMotion, count: i32) {
        let mut visual = some_or_return!(self.visual);
        match motion {
            ViMotion::TrackDown | ViMotion::TrackUp => {
                let direction: i32 = if motion == ViMotion::TrackDown { 1 } else { -1 };
                let delta = direction.saturating_mul(count);
                if visual.notes {
                    let next = (i32::from(visual.pitch) + delta).clamp(0, 127);
                    visual.pitch = u8::try_from(next).unwrap_or(visual.pitch);
                } else {
                    let last = self.track_ids.len().saturating_sub(1);
                    let next = (visual.track as i32 + delta).clamp(0, last as i32);
                    visual.track = usize::try_from(next).unwrap_or(0);
                }
            }
            ViMotion::BarRight | ViMotion::BarLeft => {
                let direction = if motion == ViMotion::BarRight { 1 } else { -1 };
                let step = if visual.notes {
                    i64::try_from(yeban_app::host::ROLL_SNAP_GRID_TICKS).unwrap_or(240)
                } else {
                    i64::try_from(self.bar_ticks().max(1)).unwrap_or(3840)
                };
                let delta = step
                    .saturating_mul(i64::from(direction))
                    .saturating_mul(i64::from(count));
                let next = i64::try_from(visual.tick)
                    .unwrap_or(i64::MAX)
                    .saturating_add(delta)
                    .max(0);
                visual.tick = u64::try_from(next).unwrap_or(0);
            }
            ViMotion::First | ViMotion::Last => {
                if visual.notes {
                    let notes = self.view_notes();
                    visual.tick = if motion == ViMotion::First {
                        notes.first().map_or(0, |note| note.start_tick)
                    } else {
                        notes.last().map_or(0, |note| note.start_tick)
                    };
                } else {
                    visual.tick = if motion == ViMotion::First {
                        0
                    } else {
                        u64::try_from(self.total_bars().saturating_sub(1))
                            .unwrap_or(0)
                            .saturating_mul(self.bar_ticks().max(1))
                    };
                    visual.track = if motion == ViMotion::First {
                        0
                    } else {
                        self.track_ids.len().saturating_sub(1)
                    };
                }
            }
        }
        self.visual = Some(visual);
        self.refresh_visual_selection();
    }

    /// 从框选锚点/游标重算选中集（唯一写者）。
    fn refresh_visual_selection(&mut self) {
        let visual = some_or_return!(self.visual);
        if visual.notes {
            let grid = yeban_app::host::ROLL_SNAP_GRID_TICKS.max(1);
            let (tick_a, tick_b) = (
                visual.anchor_tick.min(visual.tick),
                visual.anchor_tick.max(visual.tick).saturating_add(grid),
            );
            let notes = self.view_notes();
            let hits = bridge::note_rect_hits(
                &notes,
                (tick_a, tick_b),
                (visual.anchor_pitch, visual.pitch),
            );
            self.note_selection =
                bridge::selection_combine(&self.note_selection, hits, visual.mode);
            if let Some(index) = notes
                .iter()
                .position(|note| self.note_selection.contains(&note.id))
                && let Some(ListView::Notes { anchor, .. }) = &mut self.list_view
            {
                *anchor = index;
            }
            self.cursor_bar =
                usize::try_from(visual.tick / self.bar_ticks().max(1)).unwrap_or(usize::MAX);
            return;
        }
        let bar_ticks = self.bar_ticks().max(1);
        let (tick_a, tick_b) = (
            visual.anchor_tick.min(visual.tick),
            visual
                .anchor_tick
                .max(visual.tick)
                .saturating_add(bar_ticks),
        );
        let hits = bridge::clip_rect_hits(
            &self.project,
            &self.track_ids,
            (visual.anchor_track, visual.track),
            (tick_a, tick_b),
        );
        let hits = hits.into_iter().filter_map(|id| id.parse().ok());
        self.clip_selection = bridge::selection_combine(&self.clip_selection, hits, visual.mode);
        self.selected = visual.track.min(self.track_ids.len().saturating_sub(1));
        self.cursor_bar = usize::try_from(visual.tick / bar_ticks).unwrap_or(usize::MAX);
    }

    /// 混音复位到中性（GUI 双击复位的落点 `commit_mixer_reset` 的 TUI 形态，
    pub fn reset_mixer_param(&mut self, param: MixerParam) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let (target, current, what) = match param {
            MixerParam::Volume => (
                AutomationTarget::TrackVolume { track_id: id },
                track.volume_db,
                format!("{} 音量", track.name),
            ),
            MixerParam::Pan => (
                AutomationTarget::TrackPan { track_id: id },
                track.pan,
                format!("{} 声相", track.name),
            ),
        };
        if current.to_bits() == 0.0_f32.to_bits() {
            self.log_line(format!("{what}已是中性值"));
            return;
        }
        self.commit_edit(
            "tui: reset mixer param",
            vec![Op::SetParam {
                target,
                old_val: current,
                new_val: 0.0,
            }],
            &format!("{what}已复位到中性"),
        );
    }

    /// 选中轨的宏行（检查器"宏"行与 `:macro` 共用同一份读数）：
    #[must_use]
    pub fn macro_summary(&self) -> Option<String> {
        let id = self.selected_track_id()?;
        let track = self.project.tracks.get(&id)?;
        if track.macros.is_empty() {
            return None;
        }
        let parts: Vec<String> = track
            .macros
            .iter()
            .enumerate()
            .map(|(index, macro_parameter)| {
                if macro_parameter.name.trim().is_empty() {
                    format!("{}:{:.2}", index + 1, macro_parameter.value)
                } else {
                    format!(
                        "{} {}:{:.2}",
                        index + 1,
                        macro_parameter.name,
                        macro_parameter.value
                    )
                }
            })
            .collect();
        Some(parts.join(" · "))
    }

    /// 写宏位置（GUI 宏面板滑块的落点 `Op::SetMacro` 的 TUI 形态，
    pub fn set_macro(&mut self, macro_index: usize, value: f32) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let Some(macro_parameter) = track.macros.get(macro_index) else {
            self.log_line(format!(
                "宏号 `{macro_index}` 越界：当前工程选中轨只有 {} 个宏",
                track.macros.len()
            ));
            return;
        };
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            self.log_line(format!("宏值 `{value}` 越界：须在 0.0..=1.0 内"));
            return;
        }
        let (old_val, name) = (macro_parameter.value, macro_parameter.name.clone());
        if old_val.to_bits() == value.to_bits() {
            self.log_line(format!("宏 {macro_index} 已是 {value:.2}"));
            return;
        }
        let label = if name.trim().is_empty() {
            format!("宏 {macro_index}")
        } else {
            format!("宏 {macro_index}（{name}）")
        };
        self.commit_edit(
            "tui: set macro",
            vec![Op::SetMacro {
                track_id: id,
                macro_index,
                old_val,
                new_val: value,
            }],
            &format!("{label} {old_val:.2} → {value:.2}"),
        );
    }

    /// 选中轨的设备链行（检查器"设备链"行与 `:rack` 共用同一份读数）：
    #[must_use]
    pub fn device_chain_summary(&self) -> Option<String> {
        let id = self.selected_track_id()?;
        let track = self.project.tracks.get(&id)?;
        if track.devices.is_empty() {
            return None;
        }
        let parts: Vec<String> = track
            .devices
            .iter()
            .enumerate()
            .map(|(index, device)| {
                if device.bypassed {
                    format!("{}. {}（旁通）", index + 1, device.name)
                } else {
                    format!("{}. {}", index + 1, device.name)
                }
            })
            .collect();
        Some(parts.join(" · "))
    }

    /// 切换选中轨第 `slot` 格设备（0 起）的旁通（GUI 设备机架逐设备旁通开关
    pub fn toggle_device_bypass(&mut self, slot: usize) {
        let id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&id));
        let Some(device) = track.devices.get(slot) else {
            self.log_line(format!(
                "设备槽 `{}` 越界：当前工程选中轨只有 {} 个设备",
                slot + 1,
                track.devices.len()
            ));
            return;
        };
        let (device_id, old_bypassed, name) = (device.id, device.bypassed, device.name.clone());
        let state = if old_bypassed {
            "取消旁通"
        } else {
            "旁通"
        };
        self.commit_edit(
            "tui: set device bypassed",
            vec![Op::SetDeviceBypassed {
                track_id: id,
                device_id,
                old_bypassed,
                new_bypassed: !old_bypassed,
            }],
            &format!("设备 {slot}「{name}」{state}"),
        );
    }

    /// 列出预制（GUI 预制库面板的列出腿与 MCP `yeban_list_presets` 的同一份
    pub fn preset_list(&mut self) {
        let listing = yeban_mcp::domain::preset::list_presets_json("all", None);
        let rows = listing["presets"]
            .as_array()
            .map_or_else(Vec::new, Clone::clone);
        if rows.is_empty() {
            self.log_line("预制库为空".to_owned());
            return;
        }
        self.log_line(format!("预制（{}）:", rows.len()));
        for row in &rows {
            let id = row["id"].as_str().unwrap_or("?");
            let name = row["name"].as_str().unwrap_or("?");
            let kind = row["kind"].as_str().unwrap_or("?");
            let instrument = row["instrument"].as_str().unwrap_or("");
            self.log_line(format!("  {id} 「{name}」{kind}/{instrument}"));
        }
        if let Some(skipped) = listing["skipped"].as_array()
            && !skipped.is_empty()
        {
            self.log_line(format!("跳过损坏条目 {} 个", skipped.len()));
        }
    }

    /// 应用预制到选中轨（GUI 预制库「应用」与 MCP `yeban_apply_preset` 的同一条
    pub fn preset_apply(&mut self, preset_id: &str) {
        let id = some_or_return!(self.selected_track_id());
        let embedded = match self.embedded_preset_table() {
            Ok(table) => table,
            Err(message) => {
                self.log_line(message);
                return;
            }
        };
        let preset = match yeban_mcp::domain::preset::resolve_preset(&embedded, preset_id) {
            Ok(preset) => preset,
            Err(error) => {
                self.log_line(preset_fault_text(&error));
                return;
            }
        };
        let categories = match yeban_mcp::domain::preset::parse_categories(
            None,
            yeban_mcp::locale::Locale::default(),
        ) {
            Ok(categories) => categories,
            Err(error) => {
                self.log_line(preset_fault_text(&error));
                return;
            }
        };
        let plan = match yeban_mcp::domain::preset::build_apply_ops(
            &self.project,
            &id,
            &preset,
            &categories,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                self.log_line(preset_fault_text(&error));
                return;
            }
        };
        let name = preset.name.clone();
        let sends_skipped = plan.sends_skipped.clone();
        self.commit_edit(
            &format!("tui: apply preset {} to {id}", preset.name),
            plan.ops,
            &{
                let mut message = format!("已应用「{name}」到 {}", self.track_display_name(&id));
                if !sends_skipped.is_empty() {
                    message.push_str(&format!("；跳过发送：{}", sends_skipped.join(", ")));
                }
                message
            },
        );
    }

    /// 把选中轨另存为用户预制（GUI 预制库「另存当前轨为预制」与 MCP
    pub fn preset_save(&mut self, name: &str) {
        let id = some_or_return!(self.selected_track_id());
        let (preset, path, _) = match yeban_mcp::domain::preset::build_save_preset(
            &self.project,
            &id,
            name,
            yeban_model::preset::PresetScope::Track,
            false,
        ) {
            Ok(saved) => saved,
            Err(error) => {
                self.log_line(preset_fault_text(&error));
                return;
            }
        };
        if let Err(error) = yeban_mcp::domain::preset::write_user_preset_file(&path, &preset) {
            self.log_line(preset_fault_text(&error));
            return;
        }
        self.log_line(format!(
            "已另存预制「{}」到 {}",
            preset.name,
            path.display()
        ));
    }

    /// 旁通 / 恢复选中轨当前预制的处理（GUI 预制库「旁通当前轨预制」与 MCP
    pub fn preset_bypass(&mut self, bypassed: bool) {
        let id = some_or_return!(self.selected_track_id());
        let embedded = match self.embedded_preset_table() {
            Ok(table) => table,
            Err(message) => {
                self.log_line(message);
                return;
            }
        };
        let (ops, sends_skipped) = match yeban_mcp::domain::preset::build_bypass_ops(
            &self.project,
            &id,
            bypassed,
            &embedded,
        ) {
            Ok(result) => result,
            Err(error) => {
                self.log_line(preset_fault_text(&error));
                return;
            }
        };
        let state = if bypassed { "已旁通" } else { "已恢复" };
        let mut message = format!("{state}{} 的预制处理", self.track_display_name(&id));
        if !sends_skipped.is_empty() {
            message.push_str(&format!("；跳过发送：{}", sends_skipped.join(", ")));
        }
        let commit_message = if bypassed {
            format!("tui: bypass preset on {id}")
        } else {
            format!("tui: restore preset on {id}")
        };
        self.commit_edit(&commit_message, ops, &message);
    }

    /// 选中轨的显示名（预制回执用；无名轨回退到身份）。
    fn track_display_name(&self, id: &EntityId) -> String {
        self.project
            .tracks
            .get(id)
            .map_or_else(|| id.to_canonical_string(), |track| track.name.clone())
    }

    /// 撤销端口的内嵌预制表（GUI `wire_preset_library` 的 `embedded_table` 同款：
    fn embedded_preset_table(
        &self,
    ) -> Result<BTreeMap<String, yeban_model::preset::Preset>, String> {
        yeban_mcp::domain::preset::parse_embedded_presets(&self.port.embedded_presets())
            .map_err(|error| preset_fault_text(&error))
    }

    /// 光标处的片段摆放（选中轨上）：优先「包含光标 tick 的摆放」，其次
    fn clip_at_cursor(&self) -> Option<(EntityId, EntityId, ClipPlacement)> {
        let track_id = self.selected_track_id()?;
        let track = self.project.tracks.get(&track_id)?;
        let tick = u64::try_from(self.cursor_bar).unwrap_or(0) * self.bar_ticks();
        let containing = track
            .clips
            .values()
            .find(|p| tick >= p.start_tick && tick < p.start_tick + p.duration_ticks);
        let placement = containing.or_else(|| {
            track
                .clips
                .values()
                .filter(|p| p.start_tick >= tick)
                .min_by_key(|p| p.start_tick)
        })?;
        Some((track_id, placement.id, *placement))
    }

    /// 平移当前片段身份集 `bars` 小节（负数向左；片段网格焦点下的 `H`/`L`）。
    pub fn move_clip_at_cursor(&mut self, bars: i32) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可移动".to_owned());
            return;
        }
        let delta = i64::try_from(self.bar_ticks()).unwrap_or(i64::MAX) * i64::from(bars);
        let ops = yeban_app::host::clip_move_ops_for_many(&self.project, &ids, delta);
        if ops.is_empty() {
            self.log_line("片段已在最左，无变化".to_owned());
            return;
        }
        self.commit_edit("tui: move clip placement", ops, "移动片段");
        if let Some(first) = ids.first().and_then(|id| id.parse::<EntityId>().ok())
            && let Some((_, placement)) = self.clip_placement_by_id(first)
        {
            self.cursor_bar = usize::try_from(placement.start_tick / self.bar_ticks().max(1))
                .unwrap_or(usize::MAX);
        }
    }

    /// 是否正在两段式跨轨移动（供底栏切换提示）。
    #[must_use]
    pub const fn is_clip_move_targeting(&self) -> bool {
        self.clip_move_target.is_some()
    }

    /// 进入跨轨移动两段式手势（T-FIX-1539）：冻结当前片段身份集，目标轨初值
    pub fn begin_clip_move_to_track(&mut self) {
        if self.clip_move_target.is_some() {
            self.log_line("已在跨轨移动模式：j/k 选目标轨，Enter 确认，Esc 取消".to_owned());
            return;
        }
        let ids: Vec<EntityId> = self
            .selected_clip_ids()
            .iter()
            .filter_map(|id| id.parse::<EntityId>().ok())
            .collect();
        if ids.is_empty() {
            self.log_line("光标处无片段可跨轨移动".to_owned());
            return;
        }
        let origin_row = self.selected;
        let target = self
            .track_ids
            .get(origin_row)
            .and_then(|id| self.project.tracks.get(id))
            .map_or_else(|| "未知轨".to_owned(), |track| track.name.clone());
        self.visual = None;
        self.clip_move_target = Some(ClipMoveTarget { ids, origin_row });
        self.log_line(format!(
            "跨轨移动：目标轨「{target}」；j/k 换目标轨，Enter 确认，Esc 取消"
        ));
    }

    /// 跨轨移动模式内只认三个键；其它键不静默吞，明确回执当前模式。
    fn handle_clip_move_key(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Esc => {
                if let Some(session) = self.clip_move_target.take() {
                    self.selected = session.origin_row;
                }
                self.log_line("已取消跨轨移动（工程未改动）".to_owned());
            }
            KeyCode::Enter => self.commit_clip_move_to_track(),
            KeyCode::Char('j') => self.nudge_clip_move_target(1),
            KeyCode::Char('k') => self.nudge_clip_move_target(-1),
            _ => self.log_line(
                "跨轨移动模式：只认 j/k（换目标轨）、Enter（确认）、Esc（取消）".to_owned(),
            ),
        }
    }

    fn nudge_clip_move_target(&mut self, delta: i32) {
        if self.track_ids.is_empty() {
            return;
        }
        let last = self.track_ids.len() - 1;
        let next = (i32::try_from(self.selected).unwrap_or(i32::MAX) + delta)
            .clamp(0, i32::try_from(last).unwrap_or(i32::MAX));
        self.selected = usize::try_from(next).unwrap_or(0);
        let target = self
            .track_ids
            .get(self.selected)
            .and_then(|id| self.project.tracks.get(id));
        if let Some(track) = target
            && track.kind == TrackKind::Master
        {
            self.log_line("目标轨是主总线（Master）：不能作为跨轨目标".to_owned());
        } else if let Some(track) = target {
            self.log_line(format!("跨轨目标：轨「{}」", track.name));
        }
    }

    /// 提交跨轨移动：组内所有成员共用 `目标行 − 进入时行` 的行位移。
    fn commit_clip_move_to_track(&mut self) {
        let session = some_or_return!(self.clip_move_target.take());
        let target_row = self.selected;
        let display_ids = self.project.display_track_ids();
        let Some(target_track) = display_ids.get(target_row).copied() else {
            self.reject_clip_move(session, "目标轨是主总线（Master）或不在显示轨范围内");
            return;
        };
        let delta = i64::try_from(target_row).unwrap_or(i64::MAX)
            - i64::try_from(session.origin_row).unwrap_or(i64::MAX);
        if delta == 0 {
            self.reject_clip_move(session, "目标轨与进入时的高亮轨相同");
            return;
        }
        let target_name = self
            .project
            .tracks
            .get(&target_track)
            .map_or_else(|| "未知轨".to_owned(), |track| track.name.clone());
        let ids = session.ids.clone();
        let mut ops = Vec::new();
        for placement_id in &ids {
            let Some((from_track, placement)) = self.clip_placement_by_id(*placement_id) else {
                self.reject_clip_move(session, "有片段在工程里已不存在");
                return;
            };
            let Some(from_row) = self.track_ids.iter().position(|id| *id == from_track) else {
                self.reject_clip_move(session, "有片段所在的轨不在显示轨范围内");
                return;
            };
            let target_index = i128::from(from_row as i64) + i128::from(delta);
            let Ok(target_index) = usize::try_from(target_index) else {
                self.reject_clip_move(session, "组内有成员会越出轨道范围");
                return;
            };
            let Some(to_track) = display_ids.get(target_index).copied() else {
                self.reject_clip_move(session, "组内有成员会越出轨道范围");
                return;
            };
            let Some(pool_entry) = self.project.clip_pool.get(&placement.clip_id) else {
                self.reject_clip_move(session, "有片段的片段池条目不存在");
                return;
            };
            let Some(to_track_data) = self.project.tracks.get(&to_track) else {
                self.reject_clip_move(session, "目标轨在工程里不存在");
                return;
            };
            if !clip_content_fits_track(&pool_entry.content, to_track_data.kind) {
                self.reject_clip_move(
                    session,
                    &format!(
                        "片段类型与目标轨「{}」类型不符（{}）",
                        to_track_data.name,
                        track_kind_label(to_track_data.kind)
                    ),
                );
                return;
            }
            if from_track == to_track {
                continue;
            }
            ops.push(Op::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id: *placement_id,
                old_start_tick: placement.start_tick,
                new_start_tick: placement.start_tick,
            });
        }
        if ops.is_empty() {
            self.reject_clip_move(session, "目标行与原行相同，未产生跨轨位移");
            return;
        }
        if !self.commit_edit_result("tui: move clip placement to track", ops, "跨轨移动片段")
        {
            self.selected = session.origin_row;
            return;
        }
        self.log_line(format!(
            "已跨轨移动 {} 个片段到「{target_name}」",
            session.ids.len()
        ));
    }

    fn reject_clip_move(&mut self, session: ClipMoveTarget, reason: &str) {
        self.selected = session.origin_row;
        self.log_line(format!("跨轨移动被拒绝：{reason}（工程与高亮已保持原状）"));
    }

    /// 配方与 GUI 的 `track-delete` 回调同源：`bridge::track_delete_ops_on`
    pub fn delete_selected_track(&mut self) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line(format!(
                "删除轨道被拒绝：{}",
                bridge::TRACK_DELETE_NO_TRACK_REASON
            ));
            return;
        };
        let Some(track) = self.project.tracks.get(&track_id).cloned() else {
            self.log_line("删除轨道被拒绝：选中的轨已不在工程里，先重新选一条轨".to_owned());
            return;
        };
        let name = track.name.clone();
        match bridge::track_delete_ops_on(&self.project, Some(&track)) {
            Ok(ops) => self.commit_edit("tui: delete track", ops, &format!("已删除轨道 `{name}`")),
            Err(reason) => self.log_line(format!("删除轨道被拒绝：{reason}")),
        }
    }

    /// 改当前片段身份集的时值（`Shift+←/→`，GUI `ResizeSelectionDuration` 在编曲区的
    pub fn resize_selected_clips_by_grid(&mut self, direction: i8) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可改时值".to_owned());
            return;
        }
        let grid = yeban_app::host::ROLL_SNAP_GRID_TICKS;
        let delta = yeban_app::host::resize_duration_delta_for_with_grid(direction, grid);
        let ops = yeban_app::host::clip_duration_ops_for_many(&self.project, &ids, delta);
        if ops.is_empty() {
            self.log_line("片段已在 1 tick 下限，无变化".to_owned());
            return;
        }
        self.commit_edit("tui: resize clip duration", ops, "改片段时值");
    }

    /// 把当前音频片段身份集按毫秒微移（`Cmd/Ctrl+Shift+←/→` 与 `+Alt` 的落点）。
    pub fn nudge_selected_clips_ms(&mut self, step: MsStep, direction: i8) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无音频片段可微移".to_owned());
            return;
        }
        let ops = yeban_app::host::clip_ms_nudge_ops_for_many(
            &self.project,
            &ids,
            step.as_f32(),
            direction,
        );
        if ops.is_empty() {
            self.log_line(
                "毫秒微移只作用于音频片段；当前光标处没有可微移的片段（MIDI 片段或已在边界）"
                    .to_owned(),
            );
            return;
        }
        self.commit_edit("tui: nudge clip milliseconds", ops, "毫秒微移片段");
    }

    /// 多选一次删光、一步撤销；走 GUI 同一 `host::clip_delete_ops_for_many`（只删摆放，
    pub fn delete_clip_at_cursor(&mut self) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可删除".to_owned());
            return;
        }
        let ops = yeban_app::host::clip_delete_ops_for_many(&self.project, &ids);
        if ops.is_empty() {
            self.log_line("选中片段在工程里已不存在：无可删除对象".to_owned());
            return;
        }
        let count = ids.len();
        self.commit_edit("tui: remove clip placement", ops, "删除片段");
        self.clip_selection.clear();
        self.log_line(format!("已删除 {count} 个选中片段"));
    }

    /// 在播放头处切分光标处片段（GUI `Ctrl+T` 的落点）。
    pub fn split_clip_at_playhead(&mut self) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可切分".to_owned());
            return;
        }
        let playhead = self.transport().position_ticks;
        let (ops, right_ids) =
            yeban_app::host::clip_split_ops_for_many(&self.project, &ids, playhead);
        if ops.is_empty() {
            self.log_line(
                "切分点不在片段内部（任何选中片段都不含播放头）：先 :seek 到片段内再切".to_owned(),
            );
            return;
        }
        self.commit_edit("tui: split clip at playhead", ops, "切分片段");
        self.clip_selection = right_ids
            .into_iter()
            .filter_map(|id| id.parse().ok())
            .collect();
    }

    /// 复制当前片段身份集到进程内剪贴板（GUI `Ctrl+C` 的落点）。
    pub fn copy_clip_at_cursor(&mut self) {
        let ids = self.selected_clip_ids();
        let mut copied = Vec::new();
        for ulid in &ids {
            let Some(id) = ulid.parse::<EntityId>().ok() else {
                continue;
            };
            let Some((_track_id, placement)) = self.clip_placement_by_id(id) else {
                continue;
            };
            let Some(entry) = self.project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            copied.push((entry.clone(), placement));
        }
        if copied.is_empty() {
            self.log_line("光标处无片段可复制".to_owned());
            return;
        }
        let count = copied.len();
        let name = copied[0].0.name.clone();
        self.clipboard = copied.first().cloned();
        self.clip_clipboard = copied;
        self.clip_clipboard_sample_rate_hz = self.project.sample_rate().hz();
        self.log_line(if count == 1 {
            format!("已复制片段「{name}」")
        } else {
            format!("已复制 {count} 个片段")
        });
    }

    /// 把剪贴板粘贴到选中轨的光标处（GUI `Ctrl+V` 的落点）。
    pub fn paste_clipboard(&mut self) {
        let entries = if self.clip_clipboard.is_empty() {
            self.clipboard.clone().into_iter().collect::<Vec<_>>()
        } else {
            self.clip_clipboard.clone()
        };
        if entries.is_empty() {
            self.log_line("剪贴板为空：先 Ctrl+C 复制片段".to_owned());
            return;
        }
        let track_id = some_or_return!(self.selected_track_id());
        if track_id == self.project.master_bus_track_id {
            self.log_line("主总线不接收粘贴".to_owned());
            return;
        }
        if !self.project.tracks.contains_key(&track_id) {
            return;
        }
        let cursor_tick = u64::try_from(self.cursor_bar)
            .unwrap_or(0)
            .saturating_mul(self.bar_ticks().max(1));
        let display_tracks = yeban_app::host::clipboard_paste_display_tracks(&self.project);
        // T-FIX-2021230：跨工程采样率不一致时换算采样偏移并在回执披露，
        // 与 GUI 共用同一换算/披露口径，不再静默接受。
        let source_hz = self.clip_clipboard_sample_rate_hz;
        let target_hz = self.project.sample_rate().hz();
        let rate_disclosure = yeban_app::host::clipboard_paste_sample_rate_disclosure(
            source_hz,
            target_hz,
            entries.iter().any(|(entry, _)| {
                matches!(
                    entry.content,
                    yeban_model::project::ClipContent::Audio { .. }
                )
            }),
            entries
                .iter()
                .any(|(_, placement)| placement.offset_samples.is_some_and(|offset| offset != 0)),
        );
        let paste_entries: Vec<_> = entries
            .into_iter()
            .map(|(entry, mut placement)| {
                placement.offset_samples = yeban_app::host::clipboard_paste_rescale_offset_samples(
                    placement.offset_samples,
                    source_hz,
                    target_hz,
                );
                (entry, placement, track_id, None)
            })
            .collect();
        // 跨工程资产校验（裁决 3683 F-01）：与 GUI 共用同一 checked builder，
        // 缺资产整组拒绝、不建片段。
        let (ops, new_ids) = match yeban_app::host::clipboard_paste_ops_for_entries(
            &paste_entries,
            &self.project.assets,
            &display_tracks,
            track_id,
            cursor_tick,
        ) {
            Ok(built) => built,
            Err(yeban_app::host::ClipboardPasteError::MissingAsset(missing)) => {
                self.log_line(format!(
                    "粘贴被拒绝：目标工程缺少该音频资产（{missing}），请先在目标工程导入同一音频资产后再粘贴"
                ));
                return;
            }
            Err(yeban_app::host::ClipboardPasteError::TrackOutOfRange) => {
                self.log_line("粘贴被拒绝：目标轨道越界".to_owned());
                return;
            }
            Err(yeban_app::host::ClipboardPasteError::TrackKindMismatch {
                clip_kind,
                track_kind,
            }) => {
                self.log_line(format!(
                    "粘贴被拒绝：{}",
                    yeban_app::host::clipboard_paste_kind_mismatch_reason(clip_kind, track_kind)
                ));
                return;
            }
        };
        if ops.is_empty() {
            return;
        }
        let count = new_ids.len();
        self.commit_edit("tui: paste clip", ops, "粘贴片段");
        self.clip_selection = new_ids.into_iter().collect();
        if let Some(first) = self.clip_selection.iter().next().copied()
            && let Some((_, placement)) = self.clip_placement_by_id(first)
        {
            self.clipboard = self
                .project
                .clip_pool
                .get(&placement.clip_id)
                .cloned()
                .map(|entry| (entry, placement));
        }
        self.log_line(match rate_disclosure {
            Some(disclosure) => format!("已粘贴 {count} 个片段（{disclosure}）"),
            None => format!("已粘贴 {count} 个片段"),
        });
    }

    /// 剪切当前片段身份集（GUI `Ctrl+X` 的落点）= 复制 + 一次删光摆放。
    pub fn cut_clip_at_cursor(&mut self) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可剪切".to_owned());
            return;
        }
        self.copy_clip_at_cursor();
        if self.clip_clipboard.is_empty() {
            return;
        }
        let ops = yeban_app::host::clip_delete_ops_for_many(&self.project, &ids);
        if ops.is_empty() {
            return;
        }
        let count = ids.len();
        self.commit_edit("tui: cut clip", ops, "剪切片段");
        self.clip_selection.clear();
        self.log_line(format!("已剪切 {count} 个片段"));
    }

    /// 复制当前片段身份集（`Ctrl+D`，GUI `duplicate_selected_clip_placement` 同口径）：
    pub fn duplicate_selected_clips(&mut self) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可复制副本".to_owned());
            return;
        }
        let mut ops = Vec::new();
        let mut new_ids = Vec::new();
        for ulid in &ids {
            if let Some((mut one, new_id)) =
                yeban_app::host::duplicate_clip_placement_ops_for(&self.project, ulid)
            {
                ops.append(&mut one);
                if let Ok(id) = new_id.parse() {
                    new_ids.push(id);
                }
            }
        }
        if ops.is_empty() {
            self.log_line("选中片段在工程里已不存在：无法复制副本".to_owned());
            return;
        }
        let count = new_ids.len();
        self.commit_edit("tui: duplicate clip placement", ops, "复制片段副本");
        self.clip_selection = new_ids.into_iter().collect();
        self.log_line(format!("已复制 {count} 个片段副本"));
    }

    /// 翻转当前片段身份集的静音（GUI `Ctrl+M` 的落点；多选各按现值翻，一步撤销）。
    pub fn toggle_selected_clip_mute(&mut self) {
        let ids = self.selected_clip_ids();
        if ids.is_empty() {
            self.log_line("光标处无片段可静音".to_owned());
            return;
        }
        let ops = yeban_app::host::clip_mute_ops_for_many(&self.project, &ids);
        if ops.is_empty() {
            self.log_line("选中片段在工程里已不存在：无法静音".to_owned());
            return;
        }
        self.commit_edit("tui: toggle clip mute", ops, "翻转片段静音");
    }

    /// 打开音符视图（对象 = 光标处片段；必须是 MIDI 片段）。
    pub fn open_notes_view(&mut self) {
        let Some((track_id, placement_id, placement)) = self.clip_at_cursor() else {
            self.log_line("光标处无片段：先把光标移到片段上".to_owned());
            return;
        };
        let entry = some_or_return!(self.project.clip_pool.get(&placement.clip_id));
        if !matches!(entry.content, ClipContent::Midi { .. }) {
            self.log_line("光标处片段不是 MIDI 片段，无音符可编辑".to_owned());
            return;
        }
        let name = entry.name.clone();
        self.list_view = Some(ListView::Notes {
            track_id,
            placement_id,
            clip_id: placement.clip_id,
            anchor: 0,
        });
        self.note_selection.clear();
        self.select_note_at(0);
        self.log_line(format!("音符视图「{name}」：Esc 返回片段网格"));
    }

    /// 音符视图内全选当前作用域（`Ctrl+A` / `SelectAllNotes` 的 TUI 落点）。
    pub fn select_all_notes(&mut self) {
        if !matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.log_line("全选音符只在音符视图内接入（片段网格里按 n 打开）".to_owned());
            return;
        }
        let ids: Vec<EntityId> = self.view_notes().into_iter().map(|note| note.id).collect();
        let count = ids.len();
        self.note_selection = ids.into_iter().collect();
        if let Some(ListView::Notes { anchor, .. }) = &mut self.list_view {
            *anchor = 0;
        }
        if count == 0 {
            self.log_line("音符视图内没有可选的音符".to_owned());
        } else {
            self.log_line(format!("已全选当前片段的 {count} 个音符"));
        }
    }

    /// 打开片段池视图（`:pool` 的落点）。
    pub fn open_pool_view(&mut self) {
        if self.project.clip_pool.is_empty() {
            self.log_line("片段池为空".to_owned());
            return;
        }
        self.list_view = Some(ListView::Pool { selected: 0 });
        self.log_line("片段池视图：Esc 返回片段网格".to_owned());
    }

    /// 音源库面板（判据/UI 只读入口）。
    #[must_use]
    pub fn sound_panel(&self) -> &SoundPanel {
        &self.sound
    }

    /// 音源库面板的可变 seam（判据注入临时根/构造夹具）。
    pub fn sound_panel_mut(&mut self) -> &mut SoundPanel {
        &mut self.sound
    }

    /// 测试/嵌入 seam：换音源根（⛔ 只给判据用，生产不换）。
    pub fn set_sound_roots(&mut self, roots: yeban_app::sound_library::SoundRoots) {
        self.sound.set_roots(roots);
    }

    /// 打开工程后自动跑：扫描已装音源 + 识别缺音源；有缺就打开引导视图。
    pub fn refresh_sound_guidance(&mut self) {
        self.sound
            .open_guidance(&self.project, self.project_path.as_deref());
        let missing = self.sound.missing().len();
        if missing == 0 {
            if matches!(self.list_view, Some(ListView::Sounds)) {
                self.list_view = None;
            }
            self.log_line("音源库：当前工程没有缺音源".to_owned());
            return;
        }
        self.list_view = Some(ListView::Sounds);
        let names: Vec<String> = self
            .sound
            .missing()
            .iter()
            .map(|missing| format!("{}→{}", missing.track_name, missing.path))
            .collect();
        self.log_line(format!(
            "缺音源引导：{missing} 条（{}）；Enter 安装匹配包，Esc 返回",
            names.join("；")
        ));
    }

    /// `:sounds` / `:sound list`：打开音源库并拉在线目录（显式联网）。
    pub fn open_sound_library(&mut self, online: bool) {
        self.sound
            .open(&self.project, self.project_path.as_deref(), online, false);
        self.list_view = Some(ListView::Sounds);
        self.log_line(self.sound.status().to_owned());
    }

    /// `:sound missing` / 打开工程自动引导的显式入口。
    pub fn open_missing_guidance(&mut self) {
        self.sound
            .open_guidance(&self.project, self.project_path.as_deref());
        self.list_view = Some(ListView::Sounds);
        let status = self.sound.status().to_owned();
        let missing = self.sound.missing().len();
        self.log_line(if missing == 0 {
            format!("{status}；当前工程没有缺音源")
        } else {
            format!("{status}；缺音源 {missing} 条，Enter 安装匹配包")
        });
    }

    /// `:sound <子命令>` 的统一入口。
    fn command_sound(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        match words.next().unwrap_or("") {
            "" | "list" => self.open_sound_library(true),
            "refresh" => self.open_sound_library(true),
            "missing" | "guide" => self.open_missing_guidance(),
            "install" => {
                let Some(id) = words.next() else {
                    self.log_line("用法：:sound install <目录 id> [本地归档.zip]".to_owned());
                    return;
                };
                if let Some(path) = words.next() {
                    match self.sound.install_archive(id, Path::new(path)) {
                        Ok(installed) => {
                            self.log_line(format!("已安装：{} · {}", installed.name, installed.id))
                        }
                        Err(error) => self.log_line(format!("安装失败：{error}")),
                    }
                } else {
                    self.sound.install_id(id);
                    self.log_line(self.sound.status().to_owned());
                }
            }
            "delete" => {
                let Some(id) = words.next() else {
                    self.log_line(
                        "用法：:sound delete <用户库 id>（再 :sound delete! <id> 确认）".to_owned(),
                    );
                    return;
                };
                self.sound.request_delete(id);
                self.log_line(self.sound.status().to_owned());
            }
            "delete!" => {
                let Some(id) = words.next() else {
                    self.log_line("用法：:sound delete! <用户库 id>".to_owned());
                    return;
                };
                if self.sound.pending_delete() != Some(id) {
                    self.log_line(format!(
                        "先执行 :sound delete {id} 走确认语义，再 :sound delete! {id}"
                    ));
                    return;
                }
                match self.sound.confirm_delete() {
                    Ok(()) => self.log_line(self.sound.status().to_owned()),
                    Err(error) => self.log_line(format!("卸载失败：{error}")),
                }
            }
            other => self.log_line(format!(
                "未知音源子命令 `{other}`；可用 :sounds / :sound install|delete|missing"
            )),
        }
    }

    /// 关掉列表视图，回到普通片段网格（`Esc` 的视图内落点）。
    pub fn close_list_view(&mut self) {
        if matches!(self.list_view, Some(ListView::Sounds)) && self.sound.pending_delete().is_some()
        {
            self.sound.cancel_delete();
        }
        self.list_view = None;
        self.browser_timbres.clear();
        self.browser_query.clear();
        self.note_selection.clear();
    }

    /// 解析 `:instrument` / `:effect` 的轨参数：缺省或 `.`/`selected`/`-`
    fn track_for_sound_command(&self, argument: Option<&str>) -> Result<EntityId, String> {
        match argument {
            None | Some("." | "selected" | "-") => self
                .selected_track_id()
                .ok_or_else(|| "没有选中轨".to_owned()),
            Some(value) => self
                .resolve_track_arg(value)
                .ok_or_else(|| format!("找不到轨道 `{value}`（可用序号 1 起或轨名）")),
        }
    }

    /// `:instrument [轨号] <hollow|organ|vocal|metallic|glass|bass>`：替换内置合成器音色。
    fn command_instrument(&mut self, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let (track_arg, preset) = match words.as_slice() {
            [preset] => (None, *preset),
            [track, preset] => (Some(*track), *preset),
            _ => {
                self.log_line(
                    "用法：:instrument [轨号] hollow|organ|vocal|metallic|glass|bass".to_owned(),
                );
                return;
            }
        };
        let track_id = match self.track_for_sound_command(track_arg) {
            Ok(id) => id,
            Err(error) => {
                self.log_line(format!("更换乐器被拒绝：{error}"));
                return;
            }
        };
        self.apply_instrument_preset(track_id, preset);
    }

    fn apply_instrument_preset(&mut self, track_id: EntityId, preset: &str) -> bool {
        match yeban_app::bridge::instrument_preset_ops(&self.project, track_id, preset) {
            Ok((name, ops)) => {
                if ops.is_empty() {
                    self.log_line(format!("轨道已经是 {name}，无需重复替换"));
                    return true;
                }
                self.commit_edit(
                    "tui: replace instrument",
                    ops,
                    &format!("更换乐器为 {name}"),
                );
                true
            }
            Err(reason) => {
                self.log_line(format!(
                    "更换乐器被拒绝：{reason}（可用预设：hollow/organ/vocal/metallic/glass/bass）"
                ));
                false
            }
        }
    }

    /// `:effect [轨号] <eq|reverb|compressor|delay>`：插入内置效果器。
    fn command_effect(&mut self, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let (track_arg, effect_name) = match words.as_slice() {
            [effect] => (None, *effect),
            [track, effect] => (Some(*track), *effect),
            _ => {
                self.log_line("用法：:effect [轨号] eq|reverb|compressor|delay".to_owned());
                return;
            }
        };
        let effect = match effect_name {
            "eq" | "EQ" => yeban_app::bridge::BuiltinEffect::Eq,
            "reverb" | "Reverb" => yeban_app::bridge::BuiltinEffect::Reverb,
            "compressor" | "comp" | "Compressor" => yeban_app::bridge::BuiltinEffect::Compressor,
            "delay" | "Delay" => yeban_app::bridge::BuiltinEffect::Delay,
            "amp" | "amp_cab" | "amp-cab" => yeban_app::bridge::BuiltinEffect::AmpCab,
            "multiband" | "mbc" | "multiband_comp" => {
                yeban_app::bridge::BuiltinEffect::MultibandComp
            }
            "deesser" | "de-esser" => yeban_app::bridge::BuiltinEffect::DeEsser,
            "micropitch" | "micro_pitch" | "micro-pitch" => {
                yeban_app::bridge::BuiltinEffect::MicroPitch
            }
            "rider" | "vocal_rider" | "vocal-rider" => yeban_app::bridge::BuiltinEffect::VocalRider,
            "shifter" | "vocal_shifter" | "vocal-shifter" => {
                yeban_app::bridge::BuiltinEffect::VocalShifter
            }
            _ => {
                self.log_line(format!(
                    "未识别效果 `{effect_name}`；可用：eq|reverb|compressor|delay|amp|multiband|deesser|micropitch|rider|shifter"
                ));
                return;
            }
        };
        let track_id = match self.track_for_sound_command(track_arg) {
            Ok(id) => id,
            Err(error) => {
                self.log_line(format!("插入效果被拒绝：{error}"));
                return;
            }
        };
        self.apply_effect(track_id, effect);
    }

    fn apply_effect(
        &mut self,
        track_id: EntityId,
        effect: yeban_app::bridge::BuiltinEffect,
    ) -> bool {
        let track = self.project.tracks.get(&track_id);
        match yeban_app::bridge::device_insert_ops_on(track, effect) {
            Ok(ops) => {
                self.commit_edit(
                    "tui: insert effect",
                    ops,
                    &format!("插入效果 {}", effect.display_name()),
                );
                true
            }
            Err(reason) => {
                self.log_line(format!("插入效果被拒绝：{reason}"));
                false
            }
        }
    }

    /// `:sfz <path>`：把 SFZ 采样乐器装载到当前选中轨。
    fn command_sfz(&mut self, rest: &str) {
        let path = rest.trim();
        if path.is_empty() {
            self.log_line("用法：:sfz <path>（先选中一条轨）".to_owned());
            return;
        }
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("没有选中轨：SFZ 需先选一条轨".to_owned());
            return;
        };
        self.apply_sfz(track_id, path);
    }

    fn apply_sfz(&mut self, track_id: EntityId, path: &str) -> bool {
        if !Path::new(path).is_file() {
            self.log_line(format!("SFZ 装载失败：路径不存在 `{path}`"));
            return false;
        }
        match yeban_app::bridge::probe_instrument_samples(path) {
            yeban_app::bridge::InstrumentSampleProbe::Installable { decoded_samples } => {
                let track = self.project.tracks.get(&track_id);
                match yeban_app::bridge::instrument_install_ops_on_probed(track, path) {
                    Ok(ops) if ops.is_empty() => {
                        self.log_line(format!(
                            "轨道已绑定同一 SFZ（{decoded_samples} 个样本），无需重复装载"
                        ));
                        true
                    }
                    Ok(ops) => {
                        self.commit_edit(
                            "tui: bind sfz",
                            ops,
                            &format!("装载 SFZ（{decoded_samples} 个样本）"),
                        );
                        true
                    }
                    Err(reason) => {
                        self.log_line(format!("SFZ 装载失败：{reason}"));
                        false
                    }
                }
            }
            yeban_app::bridge::InstrumentSampleProbe::MissingSamples {
                missing_files,
                missing_sample_paths,
                silent_regions,
                decoded_samples,
            } => {
                let detail = if missing_files > 0 {
                    yeban_app::bridge::instrument_missing_samples_reason(
                        path,
                        missing_files,
                        &missing_sample_paths,
                    )
                } else {
                    format!("缺 {missing_files} 个样本")
                };
                self.log_line(format!(
                    "SFZ 装载失败：{detail} / {silent_regions} 个静音区域（已解 {decoded_samples}）"
                ));
                false
            }
            yeban_app::bridge::InstrumentSampleProbe::UnreadableSfz => {
                self.log_line(format!("SFZ 装载失败：文件不存在或不是合法 SFZ `{path}`"));
                false
            }
        }
    }

    /// 当前浏览器过滤词（界面标题用；空 = 不过滤）。
    #[must_use]
    pub fn browser_query(&self) -> &str {
        &self.browser_query
    }

    /// 打开统一浏览器（T-FIX-2002052，`:browse` 的落点）。
    pub fn open_browser_view(&mut self) {
        self.open_browser_view_query("");
    }

    /// `:browser [过滤词]` 的入口；过滤词只影响行快照，不改变分类顺序。
    pub fn open_browser_view_query(&mut self, query: &str) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("浏览器打不开：没有选中轨".to_owned());
            return;
        };
        let Some(track) = self.project.tracks.get(&track_id) else {
            self.log_line("浏览器打不开：选中轨不在工程里".to_owned());
            return;
        };
        let track_name = track.name.clone();
        let (timbres, warning) = snapshot_browser_timbres();
        if let Some(warning) = warning {
            self.log_line(warning);
        }
        self.browser_timbres = timbres;
        self.browser_query = query.trim().to_lowercase();
        self.list_view = Some(ListView::Browser { selected: 0 });
        let filter = if self.browser_query.is_empty() {
            String::new()
        } else {
            format!(" · 过滤「{}」", query.trim())
        };
        self.log_line(format!(
            "浏览器：选中轨「{track_name}」{filter} · j/k 移动 · Enter 应用/装载 · Delete 删设备 · Esc 返回"
        ));
    }

    /// 浏览器整张清单的行快照（T-FIX-2002052）：音色区（打开时拍的快照）＋
    #[must_use]
    pub fn browser_rows(&self) -> Vec<BrowserRow> {
        let track_id = some_or_return!(self.selected_track_id(), Vec::new());
        let track = some_or_return!(self.project.tracks.get(&track_id), Vec::new());
        let mut rows = Vec::new();
        rows.push(BrowserRow::Section("音色"));
        rows.extend(self.browser_timbres.iter().cloned().map(BrowserRow::Timbre));
        rows.push(BrowserRow::Section("设备"));
        for device in &track.devices {
            rows.push(BrowserRow::Device {
                id: device.id,
                name: device.name.clone(),
                kind: device.kind,
                bypassed: device.bypassed,
            });
        }
        rows.push(BrowserRow::Section("效果"));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::Eq));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::Reverb));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::Compressor));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::Delay));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::AmpCab));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::MultibandComp));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::DeEsser));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::MicroPitch));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::VocalRider));
        rows.push(BrowserRow::Effect(bridge::BuiltinEffect::VocalShifter));
        if !self.browser_query.is_empty() {
            rows.retain(|row| {
                !matches!(row, BrowserRow::Section(_)) && row.matches(&self.browser_query)
            });
        }
        rows
    }

    /// 浏览器内 `Enter`：按选中行的种类应用（T-FIX-2002052）。
    pub fn browser_apply_selected(&mut self) {
        let Some(ListView::Browser { selected }) = self.list_view else {
            return;
        };
        let Some(row) = self.browser_rows().get(selected).cloned() else {
            self.log_line("浏览器：没有选中的行".to_owned());
            return;
        };
        match row {
            BrowserRow::Section(name) => {
                self.log_line(format!("「{name}」是分区标题：j/k 移到条目后按 Enter 应用"));
            }
            BrowserRow::Timbre(timbre) => self.browser_apply_timbre(timbre),
            BrowserRow::Device { id, name, .. } => {
                let track_id = some_or_return!(self.selected_track_id());
                let params = self
                    .project
                    .tracks
                    .get(&track_id)
                    .and_then(|track| track.devices.iter().find(|device| device.id == id))
                    .map_or(0, |device| device.params.len());
                self.log_line(format!(
                    "设备「{name}」（{params} 个参数）：Delete 删除，效果从「效果」区装"
                ));
            }
            BrowserRow::Effect(effect) => {
                let track_id = some_or_return!(self.selected_track_id());
                let track = some_or_return!(self.project.tracks.get(&track_id));
                match bridge::device_insert_ops_on(Some(track), effect) {
                    Ok(ops) => {
                        let label = effect.display_name();
                        self.commit_edit(
                            "tui: insert builtin effect from browser",
                            ops,
                            &format!("已装效果「{label}」到选中轨链尾"),
                        );
                    }
                    Err(reason) => {
                        self.log_line(format!("装效果被拒绝：{reason}"));
                    }
                }
            }
        }
    }

    /// 浏览器「音色」行的应用（T-FIX-2002052）。
    fn browser_apply_timbre(&mut self, timbre: BrowserTimbre) {
        let track_id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&track_id));
        if matches!(track.kind, TrackKind::AuxReturn | TrackKind::Master) {
            self.log_line(format!(
                "「{}」是 {:?} 轨，没有自己的乐器，换乐器不适用；效果仍可从「效果」区装",
                track.name, track.kind
            ));
            return;
        }
        match timbre.kind {
            TimbreKind::Synth => self.browser_assign_synth(track_id),
            TimbreKind::SynthPreset(key) => {
                match yeban_app::bridge::instrument_preset_ops(&self.project, track_id, &key) {
                    Ok((name, ops)) if ops.is_empty() => {
                        self.log_line(format!("已是「{name}」，无需改动"));
                    }
                    Ok((name, ops)) => {
                        self.commit_edit(
                            "tui: assign synth preset from browser",
                            ops,
                            &format!("已换乐器为「{name}」"),
                        );
                    }
                    Err(reason) => self.log_line(format!("换乐器被拒绝：{reason}")),
                }
            }
            TimbreKind::Sfz(path) => {
                let path_text = path.to_string_lossy().into_owned();
                match bridge::instrument_install_ops_on(Some(track), &path_text) {
                    Ok(ops) if ops.is_empty() => {
                        self.log_line(format!("已是「{}」，无需改动", timbre.label));
                    }
                    Ok(ops) => {
                        self.commit_edit(
                            "tui: assign instrument from browser",
                            ops,
                            &format!("已换乐器为「{}」", timbre.label),
                        );
                    }
                    Err(reason) => {
                        self.log_line(format!("换乐器被拒绝：{reason}"));
                    }
                }
            }
            TimbreKind::Unavailable(reason) => {
                self.log_line(format!("无法装载「{}」：{reason}", timbre.label));
            }
        }
    }

    /// 把选中轨的乐器换成内置合成器（T-FIX-2002052）。
    fn browser_assign_synth(&mut self, track_id: EntityId) {
        let track = some_or_return!(self.project.tracks.get(&track_id));
        if track.sampler.is_none()
            && track
                .devices
                .iter()
                .filter(|device| device.kind == DeviceKind::InternalInstrument)
                .count()
                == 1
            && track.devices.iter().any(is_default_synth_device)
        {
            self.log_line("已是内置合成器，无需改动".to_owned());
            return;
        }
        if let Some(device) = track.devices.iter().find(|device| {
            device.kind == DeviceKind::InternalInstrument && !is_default_synth_device(device)
        }) {
            let name = device.name.clone();
            self.log_line(format!(
                "该轨已有乐器「{name}」，先在「设备」区按 Delete 删掉它再换内置合成器"
            ));
            return;
        }
        let mut ops = Vec::new();
        if let Some(old_sampler) = track.sampler.clone() {
            ops.push(Op::SetTrackSampler {
                track_id,
                old_sampler: Some(old_sampler),
                new_sampler: None,
            });
        }
        if !track
            .devices
            .iter()
            .any(|device| device.kind == DeviceKind::InternalInstrument)
        {
            ops.push(Op::InsertDevice {
                track_id,
                slot_index: 0,
                device: builtin_instrument_device(EntityId::new()),
            });
        }
        if ops.is_empty() {
            self.log_line("已是内置合成器，无需改动".to_owned());
            return;
        }
        self.commit_edit(
            "tui: assign builtin synth from browser",
            ops,
            "已换乐器为内置合成器",
        );
    }

    /// 浏览器内 `Delete`：只删「设备」区的行（T-FIX-2002052）。
    pub fn delete_selected_browser_device(&mut self) {
        let Some(ListView::Browser { selected }) = self.list_view else {
            return;
        };
        let Some(BrowserRow::Device { id, name, .. }) = self.browser_rows().get(selected).cloned()
        else {
            self.log_line(
                "删除只对「设备」区的行有效（音色从「音色」区换，效果从「效果」区装）".to_owned(),
            );
            return;
        };
        let track_id = some_or_return!(self.selected_track_id());
        let track = some_or_return!(self.project.tracks.get(&track_id));
        match bridge::device_remove_ops_on(Some(track), id) {
            Ok(ops) => {
                self.commit_edit(
                    "tui: remove device from browser",
                    ops,
                    &format!("已删设备「{name}」"),
                );
            }
            Err(reason) => {
                self.log_line(format!("删设备被拒绝：{reason}"));
            }
        }
    }

    /// 音符视图的对象片段的音符快照（按 (起点, 音高, 身份) 排序）。
    #[must_use]
    pub fn view_notes(&self) -> Vec<MidiNote> {
        let Some(ListView::Notes { clip_id, .. }) = self.list_view else {
            return Vec::new();
        };
        let entry = some_or_return!(self.project.clip_pool.get(&clip_id), Vec::new());
        let ClipContent::Midi { notes } = &entry.content else {
            return Vec::new();
        };
        let mut list: Vec<MidiNote> = notes.values().cloned().collect();
        list.sort_by_key(|a| (a.start_tick, a.pitch, a.id));
        list
    }

    /// 片段池行快照（按 (名, 身份) 排序）：条目 + 引用它的摆放数。
    #[must_use]
    pub fn pool_rows(&self) -> Vec<(ClipPoolEntry, usize)> {
        let mut counts: std::collections::BTreeMap<EntityId, usize> =
            std::collections::BTreeMap::new();
        for track in self.project.tracks.values() {
            for placement in track.clips.values() {
                *counts.entry(placement.clip_id).or_insert(0) += 1;
            }
        }
        let mut rows: Vec<(ClipPoolEntry, usize)> = self
            .project
            .clip_pool
            .values()
            .map(|entry| (entry.clone(), counts.get(&entry.id).copied().unwrap_or(0)))
            .collect();
        rows.sort_by(|a, b| a.0.name.cmp(&b.0.name).then(a.0.id.cmp(&b.0.id)));
        rows
    }

    /// 列表视图内的选中下标移动（Vi `j/k` 与 `gg/G` 按视图分流到这里）。
    fn view_move_selection(&mut self, delta: i32) {
        if matches!(self.list_view, Some(ListView::Sounds)) {
            self.sound.move_selection(delta);
            return;
        }
        let (len, anchor) = match self.list_view {
            Some(ListView::Notes { anchor, .. }) => (self.view_notes().len(), anchor),
            Some(ListView::Pool { selected }) => (self.pool_rows().len(), selected),
            Some(ListView::Automation { selected, .. }) => {
                (self.automation_points().len(), selected)
            }
            Some(ListView::Browser { selected }) => (self.browser_rows().len(), selected),
            Some(ListView::Sounds) | None => return,
        };
        let next = if len == 0 {
            0
        } else {
            usize::try_from((anchor as i32 + delta).clamp(0, len as i32 - 1)).unwrap_or(0)
        };
        let note_id = if matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.view_notes().get(next).map(|note| note.id)
        } else {
            None
        };
        match &mut self.list_view {
            Some(ListView::Notes { anchor, .. }) => *anchor = next,
            Some(ListView::Pool { selected })
            | Some(ListView::Automation { selected, .. })
            | Some(ListView::Browser { selected }) => {
                *selected = next;
            }
            Some(ListView::Sounds) | None => {}
        }
        if matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.note_selection.clear();
            if let Some(note_id) = note_id {
                self.note_selection.insert(note_id);
            }
        }
        self.automation_follow_selection();
    }

    /// 列表视图内跳到首/尾（Vi `gg`/`G` 按视图分流到这里）。
    fn view_select_edge(&mut self, last: bool) {
        if matches!(self.list_view, Some(ListView::Sounds)) {
            self.sound.select_edge(last);
            return;
        }
        let len = match self.list_view {
            Some(ListView::Notes { .. }) => self.view_notes().len(),
            Some(ListView::Pool { .. }) => self.pool_rows().len(),
            Some(ListView::Automation { .. }) => self.automation_points().len(),
            Some(ListView::Browser { .. }) => self.browser_rows().len(),
            Some(ListView::Sounds) => return,
            None => return,
        };
        let next = if last { len.saturating_sub(1) } else { 0 };
        let note_id = if matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.view_notes().get(next).map(|note| note.id)
        } else {
            None
        };
        match &mut self.list_view {
            Some(ListView::Notes { anchor, .. }) => *anchor = next,
            Some(ListView::Pool { selected })
            | Some(ListView::Automation { selected, .. })
            | Some(ListView::Browser { selected }) => {
                *selected = next;
            }
            Some(ListView::Sounds) | None => {}
        }
        if matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.note_selection.clear();
            if let Some(note_id) = note_id {
                self.note_selection.insert(note_id);
            }
        }
        self.automation_follow_selection();
    }

    /// 把音符视图锚点落到第 `index` 行，并把它设为唯一选中项。
    fn select_note_at(&mut self, index: usize) {
        let note_id = self.view_notes().get(index).map(|note| note.id);
        if let Some(ListView::Notes { anchor, .. }) = &mut self.list_view {
            *anchor = index;
        }
        self.note_selection.clear();
        if let Some(note_id) = note_id {
            self.note_selection.insert(note_id);
        }
    }

    /// 自动化视图的选中点决定 `-`/`+` 的落点：选中那一行 ⇒ 小节光标跟到它的 tick。
    fn automation_follow_selection(&mut self) {
        let Some(ListView::Automation { selected, .. }) = self.list_view else {
            return;
        };
        let point = some_or_return!(self.automation_points().get(selected).copied());
        let bar_ticks = self.bar_ticks().max(1);
        self.cursor_bar = usize::try_from(point.tick / bar_ticks).unwrap_or(usize::MAX);
    }

    /// 当前选中音符（音符视图内，按视图顺序；多选取第一颗）。
    fn selected_note(&self) -> Option<(EntityId, EntityId, MidiNote)> {
        self.selected_notes().into_iter().next()
    }

    /// 当前身份选区里的全部音符（音符视图内，按 (起点, 音高, 身份) 排序）。
    fn selected_notes(&self) -> Vec<(EntityId, EntityId, MidiNote)> {
        let Some(ListView::Notes {
            track_id, clip_id, ..
        }) = self.list_view
        else {
            return Vec::new();
        };
        self.view_notes()
            .into_iter()
            .filter(|note| self.note_selection.contains(&note.id))
            .map(|note| (track_id, clip_id, note))
            .collect()
    }

    /// 当前身份选区的规范身份串（交给 GUI 同一批纯函数 `delete_ops_for` /
    fn selected_note_ulids(&self) -> Vec<String> {
        self.selected_notes()
            .iter()
            .map(|(_, _, note)| note.id.to_canonical_string())
            .collect()
    }

    /// 批量移动身份选区（`MoveNote` 增量；起点不为负、音高夹 0..=127）。
    pub fn move_selected_note(&mut self, delta_tick: i64, delta_pitch: i8) {
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            return;
        }
        let ops = yeban_app::host::nudge_ops_for(&self.project, &ids, delta_tick, delta_pitch);
        if ops.is_empty() {
            self.log_line(format!(
                "选区已到边界：无法再移动（{delta_tick} tick / {delta_pitch} 半音）"
            ));
            return;
        }
        self.commit_edit("tui: move note selection", ops, "移动音符");
    }

    /// 改选中音符的时值（`Shift+←/→`，`[UI-NOTE-005]` 项 3）。
    pub fn resize_selected_note_by_grid(&mut self, direction: i8) {
        if !matches!(self.list_view, Some(ListView::Notes { .. })) {
            self.log_line("改时值只在音符视图内接入（片段网格里按 n 打开）".to_owned());
            return;
        }
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            self.log_line("音符视图内无选中音符".to_owned());
            return;
        }
        let delta = yeban_app::host::resize_duration_delta_for(direction);
        let ops = yeban_app::host::resize_duration_ops_for(&self.project, &ids, delta);
        if ops.is_empty() {
            self.log_line("音符已在 1 tick 下限，无变化".to_owned());
            return;
        }
        self.commit_edit("tui: resize note duration", ops, "改音符时值");
    }

    /// 在光标处加一个音符（音符视图内裸 `a`）：新身份，起点 = 光标在
    pub fn add_note_at_cursor(&mut self) {
        let Some(ListView::Notes {
            track_id,
            placement_id,
            clip_id,
            ..
        }) = self.list_view
        else {
            return;
        };
        let track = some_or_return!(self.project.tracks.get(&track_id));
        let Some(placement) = track.clips.get(&placement_id) else {
            self.log_line("视图的摆放已不存在：Esc 返回后重开".to_owned());
            return;
        };
        let cursor_tick = u64::try_from(self.cursor_bar).unwrap_or(0) * self.bar_ticks();
        let start_tick = cursor_tick.saturating_sub(placement.start_tick);
        let pitch = self.selected_note().map_or(60, |(_, _, note)| note.pitch);
        let note = MidiNote::new(EntityId::new(), start_tick, pitch, self.ticks_per_beat());
        let note_id = note.id;
        self.commit_edit(
            "tui: add note",
            vec![Op::AddNote {
                track_id,
                clip_id,
                note,
            }],
            "加音符",
        );
        let position = self.view_notes().iter().position(|n| n.id == note_id);
        if let Some(index) = position {
            self.select_note_at(index);
        }
    }

    /// 删除当前身份选区（音符视图内 `Delete` 的落点；一次提交 = 一步撤销）。
    pub fn delete_selected_note(&mut self) {
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            self.log_line("音符视图内无选中音符".to_owned());
            return;
        }
        let ops = yeban_app::host::delete_ops_for(&self.project, &ids);
        if ops.is_empty() {
            self.log_line("选区音符在工程里已不存在：无可删除对象".to_owned());
            return;
        }
        self.commit_edit("tui: delete note selection", ops, "删除音符");
        let remaining: Vec<EntityId> = self.view_notes().into_iter().map(|note| note.id).collect();
        let removed = ids
            .iter()
            .filter(|id| {
                id.parse::<EntityId>()
                    .ok()
                    .is_some_and(|id| !remaining.contains(&id))
            })
            .count();
        if removed == 0 {
            self.log_line("删除未生效：模型拒绝或选区身份已失效".to_owned());
            return;
        }
        self.note_selection.clear();
        if let Some(ListView::Notes { anchor, .. }) = &mut self.list_view {
            *anchor = 0;
        }
        self.select_note_at(0);
        self.log_line(format!("已删除 {removed} 个选中音符"));
    }

    /// 复制当前音符身份集（音符视图内 `Ctrl+C`；GUI `clipboard_copy_notes` 同口径：
    pub fn copy_selected_notes(&mut self) {
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            self.log_line("音符视图内无选中音符".to_owned());
            return;
        }
        let notes = yeban_app::host::note_clipboard_notes_for(&self.project, &ids);
        if notes.is_empty() {
            self.log_line("选区音符在工程里已不存在：无可复制对象".to_owned());
            return;
        }
        let count = notes.len();
        self.note_clipboard = notes;
        self.log_line(format!("已复制 {count} 个音符"));
    }

    /// 粘贴音符剪贴板到当前音符视图片段的**光标 tick**（`Ctrl+V`）。
    pub fn paste_note_clipboard(&mut self) {
        if self.note_clipboard.is_empty() {
            self.log_line("音符剪贴板为空：先在音符视图内 Ctrl+C".to_owned());
            return;
        }
        let Some(ListView::Notes { placement_id, .. }) = self.list_view else {
            self.log_line("粘贴音符只在音符视图内接入（片段网格里按 n 打开）".to_owned());
            return;
        };
        let playhead = u64::try_from(self.cursor_bar)
            .unwrap_or(0)
            .saturating_mul(self.bar_ticks().max(1));
        let (ops, ids) = yeban_app::host::note_paste_ops_for(
            &self.project,
            &self.note_clipboard,
            &placement_id.to_canonical_string(),
            playhead,
        );
        if ops.is_empty() {
            self.log_line("粘贴点不在当前片段内：先把光标移到片段内部".to_owned());
            return;
        }
        let count = ids.len();
        self.commit_edit("tui: paste notes", ops, "粘贴音符");
        self.note_selection = ids.into_iter().collect();
        let notes = self.view_notes();
        if let Some(index) = notes
            .iter()
            .position(|note| self.note_selection.contains(&note.id))
            && let Some(ListView::Notes { anchor, .. }) = &mut self.list_view
        {
            *anchor = index;
        }
        self.log_line(format!("已粘贴 {count} 个音符"));
    }

    /// 剪切当前音符身份集（`Ctrl+X`）= 复制到音符剪贴板 + 一次删光，一步撤销。
    pub fn cut_selected_notes(&mut self) {
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            self.log_line("音符视图内无选中音符".to_owned());
            return;
        }
        let (notes, ops) = yeban_app::host::note_cut_payload_for(&self.project, &ids);
        if notes.is_empty() || ops.is_empty() {
            self.log_line("选区音符在工程里已不存在：无可剪切对象".to_owned());
            return;
        }
        let count = notes.len();
        self.note_clipboard = notes;
        self.commit_edit("tui: cut notes", ops, "剪切音符");
        self.note_selection.clear();
        self.select_note_at(0);
        self.log_line(format!("已剪切 {count} 个音符"));
    }

    /// 复制当前音符身份集（`Ctrl+D`；GUI `duplicate_ops_for` 同一构造：新身份、
    pub fn duplicate_selected_notes(&mut self) {
        let ids = self.selected_note_ulids();
        if ids.is_empty() {
            self.log_line("音符视图内无选中音符".to_owned());
            return;
        }
        let grid = yeban_app::host::ROLL_SNAP_GRID_TICKS;
        let ops = yeban_app::host::duplicate_ops_for(&self.project, &ids, grid);
        if ops.is_empty() {
            self.log_line("选区音符在工程里已不存在：无法复制副本".to_owned());
            return;
        }
        let mut new_ids = Vec::new();
        for op in &ops {
            if let Op::AddNote { note, .. } = op {
                new_ids.push(note.id);
            }
        }
        let count = new_ids.len();
        self.commit_edit("tui: duplicate notes", ops, "复制音符副本");
        self.note_selection = new_ids.into_iter().collect();
        let notes = self.view_notes();
        if let Some(index) = notes
            .iter()
            .position(|note| self.note_selection.contains(&note.id))
            && let Some(ListView::Notes { anchor, .. }) = &mut self.list_view
        {
            *anchor = index;
        }
        self.log_line(format!("已复制 {count} 个音符副本"));
    }

    /// 改选中音符的时值（音符视图内 `<`/`>`）：一步 = 一拍，
    pub fn resize_selected_note(&mut self, beats: i32) {
        let step = i64::try_from(self.ticks_per_beat()).unwrap_or(i64::MAX) * i64::from(beats);
        let minimum = i64::try_from(yeban_app::host::ROLL_SNAP_GRID_TICKS).unwrap_or(240);
        let mut ops = Vec::new();
        for (track_id, clip_id, note) in self.selected_notes() {
            let new_duration = i64::try_from(note.duration_ticks)
                .unwrap_or(i64::MAX)
                .saturating_add(step)
                .max(minimum);
            let new_duration = u64::try_from(new_duration).unwrap_or(note.duration_ticks);
            if new_duration == note.duration_ticks {
                continue;
            }
            ops.push(Op::SetNoteTiming {
                track_id,
                clip_id,
                note_id: note.id,
                old_start_tick: note.start_tick,
                old_duration_ticks: note.duration_ticks,
                new_start_tick: note.start_tick,
                new_duration_ticks: new_duration,
            });
        }
        if ops.is_empty() {
            self.log_line("时值已在下限，无变化".to_owned());
            return;
        }
        self.commit_edit("tui: set note timing", ops, "改音符时值");
    }

    /// 改选中音符的力度（音符视图内 `-`/`+` 分流）：±10，夹 1..=127，
    pub fn nudge_selected_note_velocity(&mut self, delta: i32) {
        let mut ops = Vec::new();
        for (track_id, clip_id, note) in self.selected_notes() {
            let new_vel = (i32::from(note.velocity) + delta).clamp(1, 127);
            if new_vel == i32::from(note.velocity) {
                continue;
            }
            ops.push(Op::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id: note.id,
                old_vel: note.velocity,
                new_vel: u8::try_from(new_vel).unwrap_or(note.velocity),
            });
        }
        if ops.is_empty() {
            self.log_line("力度已在边界，无变化".to_owned());
            return;
        }
        self.commit_edit("tui: set note velocity", ops, "改音符力度");
    }

    /// 删除选中的片段池条目（池视图内 `Delete` 的落点；`Op::RemoveClip`）。
    pub fn delete_selected_pool_entry(&mut self) {
        let Some(ListView::Pool { selected }) = self.list_view else {
            return;
        };
        let rows = self.pool_rows();
        let Some((entry, refs)) = rows.get(selected) else {
            return;
        };
        let (entry, refs) = (entry.clone(), *refs);
        let name = entry.name.clone();
        self.commit_edit(
            "tui: remove clip from pool",
            vec![Op::RemoveClip {
                clip_id: entry.id,
                previous_clip: entry,
            }],
            &format!("删除池条目「{name}」（{refs} 处引用）"),
        );
        self.clamp_view_selection();
    }

    /// 视图内删除后把选中下标夹回有效范围。
    fn clamp_view_selection(&mut self) {
        self.view_move_selection(0);
    }

    /// 定位播放头到第 `bar` 小节（0 起；走带状态，非文档编辑，不进撤销史）。
    pub fn seek_to_bar(&mut self, bar: usize) {
        let total = self.total_bars();
        let clamped = bar.min(total.saturating_sub(1));
        let ticks = u64::try_from(clamped).unwrap_or(0) * self.bar_ticks();
        self.host
            .send_transport(&[TransportCommand::SeekTicks(ticks)]);
        self.cursor_bar = clamped;
        if clamped == bar {
            self.log_line(format!("定位到第 {} 小节", clamped + 1));
        } else {
            self.log_line(format!(
                "工程只有 {total} 小节，已定位到第 {} 小节",
                clamped + 1
            ));
        }
    }

    /// 设工程速度（BPM）：走 `Op::SetTempo`，可撤销。
    pub fn set_tempo(&mut self, new_bpm: f64) {
        if !new_bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&new_bpm) {
            self.log_line(format!(
                "速度越界：BPM 须为 {MIN_BPM:.0}..={MAX_BPM:.0} 之间的有限值"
            ));
            return;
        }
        let old_bpm = self.project.bpm;
        if new_bpm.to_bits() == old_bpm.to_bits() {
            self.log_line(format!("速度已是 {new_bpm:.1} BPM，无变化"));
            return;
        }
        self.commit_edit(
            "tui: set tempo",
            vec![Op::SetTempo { old_bpm, new_bpm }],
            &format!("速度 {old_bpm:.1} → {new_bpm:.1} BPM"),
        );
    }

    /// Vi 计数前缀的当前值（状态行显示用）。
    pub fn vi_count(&self) -> Option<usize> {
        self.vi.count()
    }

    /// 选中轨名（状态行显示用）。
    pub fn selected_track_name(&self) -> Option<&str> {
        let id = self.selected_track_id()?;
        self.project
            .tracks
            .get(&id)
            .map(|track| track.name.as_str())
    }

    /// 选轨移动（正数向后），带计数折算与夹紧。
    pub fn move_selection(&mut self, delta: i32) {
        if self.track_ids.is_empty() {
            return;
        }
        let last = self.track_ids.len() - 1;
        let next = (self.selected as i32 + delta).clamp(0, last as i32);
        self.selected = usize::try_from(next).unwrap_or(0);
    }

    /// 切换主视图（GUI `F5`/`F6` 与 `ui/switch_main_view` 的 TUI 等价落点）。
    pub fn set_view(&mut self, view: View) {
        if self.view == view {
            self.log_line(format!("已在{}视图", view_label(view)));
            return;
        }
        self.view = view;
        if view == View::Session && self.list_view.is_some() {
            self.list_view = None;
            self.log_line("切到 Session 视图：已关闭片段网格的列表视图".to_owned());
        }
        let scenes = self.project.scenes.len();
        if view == View::Session && scenes == 0 {
            self.log_line("切到 Session 视图（本工程没有场景：矩阵为空）".to_owned());
        } else {
            self.log_line(format!("切到{}视图", view_label(view)));
        }
        self.scene_selected = self.scene_selected.min(scenes.saturating_sub(1));
    }

    /// 视图的中文名（状态行 / 回执用）。
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// 场景的显示序（与 `draw_session` 逐行枚举同一条：`BTreeMap::values()`）。
    fn scenes_in_display_order(&self) -> Vec<&SceneV3> {
        self.project.scenes.values().collect()
    }

    /// 场景数（导航夹紧的唯一上界）。
    #[must_use]
    pub fn scene_count(&self) -> usize {
        self.project.scenes.len()
    }

    /// 当前选中的场景读数（只读）。
    #[must_use]
    pub fn scene_selected_readout(&self) -> Option<&SceneV3> {
        self.scenes_in_display_order()
            .get(self.scene_selected)
            .copied()
    }

    /// Session 视图里 j/k（及方向键等价动作）移动选中场景并夹紧。
    pub fn move_scene_selection(&mut self, delta: i32) {
        let last = self.scene_count().saturating_sub(1);
        if last == 0 {
            self.scene_selected = 0;
            return;
        }
        let next = (self.scene_selected as i32 + delta).clamp(0, last as i32);
        self.scene_selected = usize::try_from(next).unwrap_or(0);
    }

    /// Session 视图里 `gg` / `G` 的等价落点。
    pub fn scene_select_edge(&mut self, last: bool) {
        self.scene_selected = if last {
            self.scene_count().saturating_sub(1)
        } else {
            0
        };
    }

    /// 当前已启动场景的读数（矩阵里用 `[当前]` 标出）。
    #[must_use]
    pub fn current_scene(&self) -> Option<&SceneReadout> {
        self.current_scene.as_ref()
    }

    /// 播放态排队的下一个场景（矩阵里用 `[排队]` 标出）。
    #[must_use]
    pub fn queued_scene(&self) -> Option<&SceneReadout> {
        self.queued_scene.as_ref()
    }

    /// 换工程 / 场景已从模型消失时作废旧读数，⛔ 不跨工程残留。
    pub fn invalidate_scene_readout(&mut self) {
        let live = |r: &SceneReadout| self.project.scenes.contains_key(&r.id);
        if self.current_scene.as_ref().is_some_and(|r| !live(r)) {
            self.current_scene = None;
        }
        if self.queued_scene.as_ref().is_some_and(|r| !live(r)) {
            self.queued_scene = None;
        }
        let last = self.scene_count().saturating_sub(1);
        self.scene_selected = self.scene_selected.min(last);
    }

    /// 启动当前选中场景：现读 id / tempo / 量化 / 拍号，调用唯一引擎入口。
    pub fn launch_selected_scene(&mut self) {
        let scenes = self.scenes_in_display_order();
        let Some(scene) = scenes.get(self.scene_selected).copied() else {
            self.log_line("场景下标非法：没有启动任何场景（列表可能已变）".to_owned());
            return;
        };
        let index = self.scene_selected;
        let id = scene.id;
        let name = scene.name.clone();
        let tempo_bpm = scene.tempo.unwrap_or(self.project.bpm);
        let request = SceneLaunchRequest {
            scene_id: Some(id),
            tempo_bpm,
            quantization: self.project.transport.launch_quantization,
            time_signature: self.project.time_signature,
        };
        let was_stopped = !self.is_playing();
        let disposition = self.host.queue_scene_launch(request);
        if !disposition.is_delivered() {
            let reason = match disposition {
                SceneLaunchDisposition::EventQueueFull => {
                    "事件环满：这次启动没有送到引擎（再按一次）"
                }
                SceneLaunchDisposition::NoEngine => "引擎没起来：这次启动没有送到引擎",
                SceneLaunchDisposition::Direct | SceneLaunchDisposition::QueuedToDevice => {
                    "启动没有送到引擎"
                }
            };
            self.log_line(format!("启动失败（{name}）：{reason}"));
            return;
        }
        if !self.project.scenes.contains_key(&id) {
            self.log_line(format!("启动失败（{name}）：这个场景已经不在当前工程里"));
            return;
        }
        let readout = SceneReadout {
            index,
            id,
            name: name.clone(),
        };
        if was_stopped {
            self.current_scene = Some(readout);
            self.queued_scene = None;
            self.log_line(format!("已开始：{name}（到量化点起播）"));
        } else {
            self.queued_scene = Some(readout);
            self.log_line(format!("已排队：{name}"));
        }
    }

    /// `:scene` 的读数行（第几/共几 + 场景名），命令与状态行共用一个措辞。
    #[must_use]
    pub fn scene_readout_line(&self) -> String {
        let count = self.scene_count();
        match self.scene_selected_readout() {
            Some(scene) => format!(
                "场景 {}/{}「{}」（Enter 启动，:scene launch 起播）",
                self.scene_selected + 1,
                count,
                scene.name
            ),
            None => format!(
                "场景下标非法（共 {count} 个场景，选中 {}）",
                self.scene_selected
            ),
        }
    }

    /// 事件循环在每个节拍检查：信号已到达 ⇒ 走正常恢复路径退出。
    pub fn signal_exit_requested(flag: &AtomicBool) -> bool {
        flag.load(Ordering::Relaxed)
    }

    /// 当前选中的场景（下标越界时钳到最后一个；无场景时 `None`）。
    pub fn selected_scene(&self) -> Option<&SceneV3> {
        let count = self.project.scenes.len();
        if count == 0 {
            return None;
        }
        let idx = self.scene_selected.min(count - 1);
        self.project.scenes.values().nth(idx)
    }

    fn delete_selected_scene(&mut self) {
        let Some(scene) = self.selected_scene().cloned() else {
            self.log_line("当前没有可删除的场景".to_owned());
            return;
        };
        let scene_id = scene.id;
        let name = scene.name.clone();
        self.commit_edit(
            "tui: remove scene",
            vec![Op::RemoveScene {
                scene_id,
                previous_scene: scene,
            }],
            &format!("已删除场景「{name}」"),
        );
        let remaining = self.project.scenes.len();
        self.scene_selected = self.scene_selected.min(remaining.saturating_sub(1));
    }

    fn command_scene(&mut self, rest: &str) {
        const USAGE: &str = "用法：:scene（读数）｜:scene list｜:scene next｜:scene prev｜:scene launch [序号 1 起]｜:scene add <名称> [BPM]｜:scene rename <新名称>｜:scene tempo <BPM|clear>｜:scene del";
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            if self.project.scenes.is_empty() {
                self.log_line("场景：当前工程没有场景行（Session 矩阵是空的）".to_owned());
                return;
            }
            let line = self.scene_readout_line();
            self.log_line(line);
            return;
        }
        if trimmed == "list" {
            if self.project.scenes.is_empty() {
                self.log_line("本工程没有场景（用法：:scene add <名称> [BPM]）".to_owned());
                return;
            }
            let selected = self.scene_selected.min(self.project.scenes.len() - 1);
            let lines: Vec<String> = self
                .project
                .scenes
                .values()
                .enumerate()
                .map(|(i, s)| {
                    let mark = if i == selected { "▸" } else { " " };
                    match s.tempo {
                        Some(bpm) => format!("{mark} {}. {} ({bpm:.0} BPM)", i + 1, s.name),
                        None => format!("{mark} {}. {}", i + 1, s.name),
                    }
                })
                .collect();
            for line in lines {
                self.log_line(line);
            }
            return;
        }
        let (sub, arg) = match trimmed.split_once(char::is_whitespace) {
            Some((cmd, rest)) => (cmd, rest.trim()),
            None => (trimmed, ""),
        };
        match sub {
            "next" | "prev" => {
                if !arg.is_empty() {
                    self.log_line(format!(":scene {sub} 不收参数。{USAGE}"));
                    return;
                }
                if self.project.scenes.is_empty() {
                    self.log_line("场景：当前工程没有场景行（Session 矩阵是空的）".to_owned());
                    return;
                }
                self.move_scene_selection(if sub == "next" { 1 } else { -1 });
                let line = self.scene_readout_line();
                self.log_line(line);
            }
            "launch" => {
                let count = self.scene_count();
                if count == 0 {
                    self.log_line("场景：当前工程没有场景行（Session 矩阵是空的）".to_owned());
                    return;
                }
                let mut parts = arg.split_whitespace();
                let number_arg = parts.next();
                if parts.next().is_some() {
                    self.log_line(format!(":scene launch 只收一个序号。{USAGE}"));
                    return;
                }
                if let Some(number_arg) = number_arg {
                    let Ok(number) = number_arg.parse::<usize>() else {
                        self.log_line(format!(":scene launch「{number_arg}」不是数字。{USAGE}"));
                        return;
                    };
                    if number == 0 {
                        self.log_line(
                            ":scene launch 的序号从 1 起（0 不是行号，没有启动）".to_owned(),
                        );
                        return;
                    }
                    if number > count {
                        self.log_line(format!(
                            ":scene launch {number} 越界：当前工程共 {count} 个场景，没有启动"
                        ));
                        return;
                    }
                    self.scene_selected = number - 1;
                }
                self.launch_selected_scene();
            }
            "add" | "new" => {
                if arg.is_empty() {
                    self.log_line("用法：:scene add <名称> [BPM]".to_owned());
                    return;
                }
                let (name, tempo) = match arg.rsplit_once(char::is_whitespace) {
                    Some((prefix, tail)) if !prefix.trim().is_empty() => {
                        if let Ok(bpm) = tail.parse::<f64>() {
                            if !bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&bpm) {
                                self.log_line(format!(
                                    "场景速度越界：BPM 须为 {MIN_BPM:.0}..={MAX_BPM:.0} 之间的有限值"
                                ));
                                return;
                            }
                            (prefix.trim().to_owned(), Some(bpm))
                        } else {
                            (arg.to_owned(), None)
                        }
                    }
                    _ => (arg.to_owned(), None),
                };
                let scene_id = EntityId::new();
                let new_scene = SceneV3 {
                    id: scene_id,
                    name: name.clone(),
                    tempo,
                    color: None,
                    slots: std::collections::BTreeMap::new(),
                };
                let msg = match tempo {
                    Some(bpm) => format!("已新建场景「{name}」（{bpm:.0} BPM）"),
                    None => format!("已新建场景「{name}」"),
                };
                self.commit_edit(
                    "tui: add scene",
                    vec![Op::SetScene {
                        scene_id,
                        old_scene: None,
                        new_scene,
                    }],
                    &msg,
                );
                if let Some(pos) = self.project.scenes.keys().position(|id| *id == scene_id) {
                    self.scene_selected = pos;
                }
            }
            "rename" => {
                if arg.is_empty() {
                    self.log_line("用法：:scene rename <新名称>".to_owned());
                    return;
                }
                let Some(old) = self.selected_scene().cloned() else {
                    self.log_line("当前没有可改名的场景".to_owned());
                    return;
                };
                let new_name = arg.to_owned();
                if old.name == new_name {
                    self.log_line(format!("场景名未变：「{new_name}」"));
                    return;
                }
                let scene_id = old.id;
                let mut new_scene = old.clone();
                new_scene.name = new_name.clone();
                self.commit_edit(
                    "tui: rename scene",
                    vec![Op::SetScene {
                        scene_id,
                        old_scene: Some(old),
                        new_scene,
                    }],
                    &format!("场景改名为「{new_name}」"),
                );
            }
            "tempo" => {
                if arg.is_empty() {
                    self.log_line(format!(
                        "用法：:scene tempo <BPM|clear>（{MIN_BPM:.0}..={MAX_BPM:.0}）"
                    ));
                    return;
                }
                let next_tempo = if matches!(arg, "clear" | "none" | "off") {
                    None
                } else {
                    match arg.parse::<f64>() {
                        Ok(bpm) if bpm.is_finite() && (MIN_BPM..=MAX_BPM).contains(&bpm) => {
                            Some(bpm)
                        }
                        Ok(_) => {
                            self.log_line(format!(
                                "场景速度越界：BPM 须为 {MIN_BPM:.0}..={MAX_BPM:.0} 之间的有限值"
                            ));
                            return;
                        }
                        Err(_) => {
                            self.log_line(format!(
                                "用法：:scene tempo <BPM|clear>（{MIN_BPM:.0}..={MAX_BPM:.0}）"
                            ));
                            return;
                        }
                    }
                };
                let Some(old) = self.selected_scene().cloned() else {
                    self.log_line("当前没有可设速度的场景".to_owned());
                    return;
                };
                let scene_id = old.id;
                let mut new_scene = old.clone();
                new_scene.tempo = next_tempo;
                let msg = match next_tempo {
                    Some(bpm) => format!("场景「{}」速度设为 {bpm:.0} BPM", old.name),
                    None => format!("场景「{}」速度已清除（跟随工程）", old.name),
                };
                self.commit_edit(
                    "tui: set scene tempo",
                    vec![Op::SetScene {
                        scene_id,
                        old_scene: Some(old),
                        new_scene,
                    }],
                    &msg,
                );
            }
            "del" | "rm" | "remove" => {
                self.delete_selected_scene();
            }
            _ => {
                self.log_line(format!(":scene 不认识的子命令「{sub}」。{USAGE}"));
            }
        }
    }

    /// 全局高度乘子（百分比；100 = 不缩放）。
    #[must_use]
    pub fn height_percent(&self) -> u32 {
        self.height.percent()
    }

    /// 一条轨在终端里的行数（≥ 1）：有效像素 ÷ 默认行高，向上取整。
    #[must_use]
    pub fn track_rows(&self, track_id: &EntityId) -> u16 {
        let effective = self.track_height_px(track_id).1;
        u16::try_from(effective.div_ceil(bridge::DEFAULT_TRACK_HEIGHT_PX))
            .unwrap_or(1)
            .max(1)
    }

    /// 一条轨的 `(基准, 有效)` 像素读数（状态行与回执用；夹紧已在有效值里）。
    #[must_use]
    pub fn track_height_px(&self, track_id: &EntityId) -> (u32, u32) {
        let key = track_id.to_canonical_string();
        (self.height.base_px(&key), self.height.effective_px(&key))
    }

    /// 设全局高度乘子（`[`/`]` 与 `:height% <n>` 的落点）。
    pub fn set_height_percent(&mut self, percent: u32) {
        if !self.height.set_percent(percent) {
            self.log_line(format!("高度乘子已是 {percent}%，无变化"));
            return;
        }
        self.log_height();
    }

    /// 全局高度乘子按 `delta` 个百分点调整（下限 0：有效值仍由夹紧兜住）。
    pub fn nudge_height_percent(&mut self, delta: i32) {
        let next = i64::from(self.height.percent()) + i64::from(delta);
        let percent = u32::try_from(next.max(0)).unwrap_or(0);
        self.set_height_percent(percent);
    }

    /// GUI `Cmd/Ctrl+↓/↑` 的垂直缩放入口：与 GUI `host::zoom_vertical_step`
    fn nudge_vertical_zoom(&mut self, zoom_in: bool) {
        let raw = self.height_percent();
        let current = if raw == 0 {
            bridge::DEFAULT_TRACK_HEIGHT_PERCENT
        } else {
            raw
        };
        let target = if zoom_in {
            current.saturating_add(20).min(300)
        } else {
            current.saturating_sub(20).max(40)
        };
        self.set_height_percent(target);
    }

    /// 设选中轨的**基准**行高（像素；`0` = 取消覆盖，回到默认）。与
    pub fn set_track_height_px(&mut self, px: u32) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("先选中一条轨道，再调轨道高度".to_owned());
            return;
        };
        let key = track_id.to_canonical_string();
        if !self.height.set_track_px(&key, px) {
            self.log_line(if px == 0 {
                "这一轨没有高度覆盖，基准已是默认值".to_owned()
            } else {
                format!("轨道高度基准已是 {px} px，无变化")
            });
            return;
        }
        self.log_height();
    }

    /// 选中轨基准行高按 `delta` 像素调整（`Alt+Shift+↑/↓`）。
    pub fn nudge_track_height_px(&mut self, delta: i32) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("先选中一条轨道，再调轨道高度".to_owned());
            return;
        };
        let base = i64::from(self.track_height_px(&track_id).0) + i64::from(delta);
        let px = u32::try_from(base.max(0)).unwrap_or(0);
        self.set_track_height_px(px);
    }

    fn log_height(&mut self) {
        let mut line = format!("高度乘子 {}%", self.height.percent());
        if let Some(track_id) = self.selected_track_id() {
            let (base, effective) = self.track_height_px(&track_id);
            let rows = self.track_rows(&track_id);
            line.push_str(&format!(
                "；选中轨基准 {base} px → 有效 {effective} px（{rows} 行）"
            ));
        }
        self.log_line(line);
    }

    /// 把选中轨在**显示顺序**里移动 `delta` 格（`J`/`K`，计数前缀 = 格数）。
    pub fn move_selected_track(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("先选中一条轨道，再移轨".to_owned());
            return;
        };
        let ids = self.project.display_track_ids();
        let Some(old_index) = ids.iter().position(|id| *id == track_id) else {
            self.log_line("选中轨是工程主总线：主总线不参与显示顺序，不能移动".to_owned());
            return;
        };
        let target = i64::try_from(old_index).unwrap_or(0) + i64::from(delta);
        if target < 0 || target >= i64::try_from(ids.len()).unwrap_or(0) {
            let edge = if delta > 0 { "末位" } else { "首位" };
            self.log_line(format!(
                "已在{edge}：显示顺序只有 {} 条轨，没有可移动的位置",
                ids.len()
            ));
            return;
        }
        let new_index = usize::try_from(target).unwrap_or(0);
        self.apply_move_track(track_id, old_index, new_index);
    }

    /// 把选中轨移到**绝对位置** `new_index`（`0` 起，与 `yeban_move_track` 的
    pub fn move_selected_track_to(&mut self, new_index: usize) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("先选中一条轨道，再移轨".to_owned());
            return;
        };
        let ids = self.project.display_track_ids();
        let Some(old_index) = ids.iter().position(|id| *id == track_id) else {
            self.log_line("选中轨是工程主总线：主总线不参与显示顺序，不能移动".to_owned());
            return;
        };
        if new_index >= ids.len() {
            self.log_line(format!(
                "目标位置 {new_index} 越界：显示顺序只有 {} 条轨（0 起）",
                ids.len()
            ));
            return;
        }
        if new_index == old_index {
            self.log_line(format!("这一轨已在位置 {new_index}，没有可移动的位置"));
            return;
        }
        self.apply_move_track(track_id, old_index, new_index);
    }

    /// 新建一条轨并选中它：`:track` 与 GUI `Cmd/Ctrl+Shift+N`（`Action::NewTrack`）
    fn create_track_from_kind(&mut self, kind: NewTrackKind, label: &str) {
        match bridge::track_create_ops(&self.project, kind) {
            Ok(ops) => {
                let new_id = ops.iter().find_map(|op| match op {
                    Op::AddTrack { track, .. } => Some(track.id),
                    _ => None,
                });
                self.commit_edit("tui: create track", ops, &format!("新建{label}轨"));
                if let Some(id) = new_id
                    && let Some(index) =
                        self.track_ids.iter().position(|candidate| *candidate == id)
                {
                    self.selected = index;
                    let name = self
                        .project
                        .tracks
                        .get(&id)
                        .map(|track| track.name.clone())
                        .unwrap_or_default();
                    self.log_line(format!("已新建{label}轨（`{name}`）"));
                }
            }
            Err(reason) => self.log_line(format!("新建{label}轨失败：{reason}")),
        }
    }

    fn apply_move_track(&mut self, track_id: EntityId, old_index: usize, new_index: usize) {
        let name = self
            .project
            .tracks
            .get(&track_id)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        self.commit_edit(
            "tui: move track display order",
            vec![Op::MoveTrack {
                track_id,
                old_index,
                new_index,
            }],
            &format!("「{name}」移到第 {} 位", new_index + 1),
        );
        if let Some(index) = self.track_ids.iter().position(|id| *id == track_id) {
            self.selected = index;
        }
    }

    /// 打开选中轨的自动化泳道（`p` = 音量、`P` = 声相、`:auto <volume|pan>`）。
    pub fn open_automation_view(&mut self, kind: AutomationKind) {
        let Some(track_id) = self.selected_track_id() else {
            self.log_line("先选中一条轨道，再开自动化视图".to_owned());
            return;
        };
        if !self.project.tracks.contains_key(&track_id) {
            self.log_line("选中的轨已不在工程里：先重新选一条轨".to_owned());
            return;
        }
        self.open_automation_target(kind.target(track_id));
    }

    /// 打开任意目标（六类同一入口）：**先对账、再开视图**。
    pub fn open_automation_target(&mut self, target: AutomationTarget) {
        let track_id = target.track_id();
        if let Err(error) = target.validate_against(&self.project) {
            self.log_line(format!(
                "目标 {} 在工程里不存在：{error}（未打开泳道）",
                yeban_app::automation::target_key(&target)
            ));
            return;
        }
        self.list_view = Some(ListView::Automation {
            track_id,
            target,
            selected: 0,
        });
        self.focus = Pane::Grid;
        let domain = self.automation_domain().map_or_else(
            || "值域未知".to_owned(),
            |(min, max)| format!("值域 [{min}, {max}]"),
        );
        let kind = kind_of(target);
        self.log_line(format!(
            "自动化视图：{} · {}（{domain}）：a 在光标处设点 · -/+ 改值 · Delete 删点 · Esc 返回",
            kind.label(),
            self.target_display_name(&target)
        ));
    }

    /// 目标的人读名（**与 GUI 同一命名口径**：直接调 `yeban_app::automation::target_label`，
    #[must_use]
    pub fn target_display_name(&self, target: &AutomationTarget) -> String {
        self.project.track(&target.track_id()).map_or_else(
            |_| format!("{}（轨道不在工程里）", kind_of(*target).label()),
            |track| yeban_app::automation::target_label(track, target),
        )
    }

    /// 当前泳道的人读名（视图未开时 `"自动化"`）。
    #[must_use]
    pub fn automation_lane_name(&self) -> String {
        self.automation_target().map_or_else(
            || "自动化".to_owned(),
            |target| self.target_display_name(&target),
        )
    }

    /// 选中轨上**已有**的自动化泳道（`(目标, 点数)`，按 `AutomationTarget::Ord` 升序 ——
    #[must_use]
    pub fn automation_lanes(&self) -> Vec<(AutomationTarget, usize)> {
        let track_id = some_or_return!(self.selected_track_id(), Vec::new());
        self.project.track(&track_id).map_or_else(
            |_| Vec::new(),
            |track| {
                track
                    .automation_lanes
                    .iter()
                    .map(|(target, lane)| (*target, lane.points.len()))
                    .collect()
            },
        )
    }

    /// 泳道清单的可读行（`:auto` 无参时逐行写出）：序号 · 目标名 · 单位 · 点数。
    #[must_use]
    pub fn automation_lane_lines(&self) -> Vec<String> {
        self.automation_lanes()
            .iter()
            .enumerate()
            .map(|(index, (target, points))| {
                format!(
                    "{index}. {} · {} · {points} 个点",
                    self.target_display_name(target),
                    target.nominal_unit().symbol()
                )
            })
            .collect()
    }

    /// 打开清单里的第 `index` 条泳道（`:auto <序号>`）。
    pub fn open_automation_lane(&mut self, index: usize) {
        let lanes = self.automation_lanes();
        match lanes.get(index) {
            Some((target, _)) => self.open_automation_target(*target),
            None => self.log_line(format!(
                "没有第 {index} 条泳道：先 `:auto` 看清单（共 {} 条）",
                lanes.len()
            )),
        }
    }

    /// `:auto` 的完整语法（批 5：六类目标同一入口）。
    fn command_automation(&mut self, rest: &str) {
        const USAGE: &str = "用法：:auto（列现有泳道）｜:auto <序号>｜:auto volume|pan｜:auto send <路由边ULID>｜:auto device <设备槽> <参数序>｜:auto macro <宏号>｜:auto cc <0-127>";
        if self.selected_track_id().is_none() {
            self.log_line("先选中一条轨道，再用 :auto".to_owned());
            return;
        }
        let words: Vec<&str> = rest.split_whitespace().collect();
        match words.as_slice() {
            [] => {
                let lines = self.automation_lane_lines();
                if lines.is_empty() {
                    self.log_line(
                        "选中轨还没有自动化泳道：:auto volume|pan|send|device|macro|cc 开一条"
                            .to_owned(),
                    );
                } else {
                    for line in lines {
                        self.log_line(line);
                    }
                }
                self.log_line(USAGE.to_owned());
            }
            ["volume"] => self.open_automation_view(AutomationKind::Volume),
            ["pan"] => self.open_automation_view(AutomationKind::Pan),
            ["send", edge] => match edge.parse::<EntityId>() {
                Ok(edge_id) => self.open_automation_view(AutomationKind::Send { edge_id }),
                Err(_) => self.log_line(format!("路由边 `{edge}` 不是合法的 EntityId")),
            },
            ["device", slot, param] => match (slot.parse::<usize>(), param.parse::<usize>()) {
                (Ok(slot_index), Ok(param_index)) => {
                    self.open_automation_view(AutomationKind::Device {
                        slot_index,
                        param_index,
                    })
                }
                _ => self.log_line(format!("设备槽 `{slot}` / 参数序 `{param}` 必须是非负整数")),
            },
            ["macro", index] => match index.parse::<usize>() {
                Ok(macro_index) => self.open_automation_view(AutomationKind::Macro { macro_index }),
                Err(_) => self.log_line(format!("宏号 `{index}` 必须是非负整数")),
            },
            ["cc", controller] => match controller.parse::<u8>() {
                Ok(controller) => self.open_automation_view(AutomationKind::MidiCc { controller }),
                Err(_) => self.log_line(format!("控制器号 `{controller}` 必须是 0..=255 的整数")),
            },
            [index] => match index.parse::<usize>() {
                Ok(index) => self.open_automation_lane(index),
                Err(_) => self.log_line(USAGE.to_owned()),
            },
            _ => self.log_line(USAGE.to_owned()),
        }
    }

    /// 自动化视图的泳道目标（视图未开时 `None`）。
    #[must_use]
    pub fn automation_target(&self) -> Option<AutomationTarget> {
        match self.list_view {
            Some(ListView::Automation { target, .. }) => Some(target),
            _ => None,
        }
    }

    /// 当前泳道在**选中点精确 tick** 处的三态读数（走模型唯一求值入口）。
    #[must_use]
    pub fn automation_readout(&self) -> Option<AutomationReadout> {
        self.automation_readout_at(self.automation_edit_tick())
    }

    /// 在指定 tick 处构造三态读数（只读；不发编辑）。
    fn automation_readout_at(&self, tick: u64) -> Option<AutomationReadout> {
        let target = self.automation_target()?;
        let automation_value = self.project.automation_value_at(&target, tick).ok()?;
        let static_value = target.static_value(&self.project).ok()?;
        let (effective_value, source) = match automation_value {
            Some(value) => (value, "automation"),
            None => (static_value, "static"),
        };
        Some(AutomationReadout {
            tick,
            automation_value,
            static_value,
            effective_value,
            source,
        })
    }

    /// 自动化视图当前选中的采样点（按 `(tick, 点身份)` 序；视图未开或空泳道为 `None`）。
    fn selected_automation_point(&self) -> Option<AutomationPoint> {
        let Some(ListView::Automation { selected, .. }) = self.list_view else {
            return None;
        };
        self.automation_points().get(selected).copied()
    }

    /// 自动化编辑/删除使用的精确 tick：有选中点读 `point.tick`，否则读小节光标。
    fn automation_edit_tick(&self) -> u64 {
        self.selected_automation_point()
            .map_or_else(|| self.automation_cursor_tick(), |point| point.tick)
    }

    /// 光标所在的 tick（小节光标 × 每小节 tick）。
    #[must_use]
    pub fn automation_cursor_tick(&self) -> u64 {
        u64::try_from(self.cursor_bar)
            .unwrap_or(u64::MAX)
            .saturating_mul(self.bar_ticks())
    }

    /// 当前泳道的采样点（按 `(tick, 点身份)` 升序；视图未开时为空）。
    #[must_use]
    pub fn automation_points(&self) -> Vec<AutomationPoint> {
        let target = some_or_return!(self.automation_target(), Vec::new());
        self.project
            .automation_lane(&target)
            .map(yeban_model::AutomationLane::points_in_tick_order)
            .unwrap_or_default()
    }

    /// 当前泳道的有效值域 `(min, max)`（泳道覆盖优先，否则目标固有值域）。
    #[must_use]
    pub fn automation_domain(&self) -> Option<(f32, f32)> {
        let target = self.automation_target()?;
        let domain = self
            .project
            .automation_lane(&target)
            .and_then(|lane| lane.effective_domain())
            .or_else(|| target.nominal_domain())?;
        Some((domain.min(), domain.max()))
    }

    /// 在**选中点的精确 tick** 写一个自动化点（没有选中点时退回小节光标；
    pub fn set_automation_value(&mut self, value: f32) {
        let tick = self.automation_edit_tick();
        self.set_automation_value_at(tick, value);
    }

    /// [`Self::set_automation_value`] 的显式 tick 版本；`add_automation_point_at_cursor`
    fn set_automation_value_at(&mut self, tick: u64, value: f32) {
        let Some(target) = self.automation_target() else {
            self.log_line("先开自动化视图（p 音量 / P 声相 / :auto ...），再设点".to_owned());
            return;
        };
        if let Err(error) = target.validate_against(&self.project) {
            self.log_line(format!(
                "目标 {} 在工程里不存在：{error}（拒绝写点）",
                yeban_app::automation::target_key(&target)
            ));
            return;
        }
        if !value.is_finite() {
            self.log_line(format!("值 {value} 不是有限数：拒绝写点"));
            return;
        }
        if let Some((min, max)) = self.automation_domain()
            && (value < min || value > max)
        {
            self.log_line(format!(
                "值 {value} 越出本泳道的有效取值域 [{min}, {max}]：拒绝写点"
            ));
            return;
        }
        let existing = self.project.automation_lane(&target).and_then(|lane| {
            lane.points
                .values()
                .find(|point| point.tick == tick)
                .copied()
        });
        let point_id = existing.map_or_else(EntityId::new, |point| point.id);
        let curve = existing.map_or(CurveType::Linear, |point| point.curve);
        let new_point = AutomationPoint {
            id: point_id,
            tick,
            value,
            curve,
        };
        let what = format!(
            "自动化点 {} @ {tick} = {value:.2} {}",
            if existing.is_some() {
                "更新"
            } else {
                "新增"
            },
            self.automation_unit_symbol()
        );
        self.commit_edit(
            "tui: set automation point",
            vec![Op::SetAutomationPoint {
                target,
                point_id,
                old_point: existing,
                new_point,
            }],
            &what,
        );
        self.select_automation_point_at(tick);
    }

    /// 光标 tick 处的自动化值按 `steps` 个步长微调（音量 0.5 dB / 声相 0.05）。
    pub fn nudge_automation_value(&mut self, steps: i32) {
        let Some(readout) = self.automation_readout() else {
            self.log_line("先开自动化视图（p 音量 / P 声相），再改值".to_owned());
            return;
        };
        let kind = some_or_return!(self.automation_kind());
        let next = readout.effective_value + kind.step(self.automation_domain()) * (steps as f32);
        self.set_automation_value(next);
    }

    /// `Ctrl+Alt+A` 的落点：已开自动化视图 ⇒ 关掉；否则开**音量**泳道。
    pub fn toggle_automation_view(&mut self) {
        if matches!(self.list_view, Some(ListView::Automation { .. })) {
            self.list_view = None;
            self.log_line("关闭自动化视图".to_owned());
        } else {
            self.open_automation_view(AutomationKind::Volume);
        }
    }

    /// 当前自动化视图的泳道种类（视图未开或非音量/声相时 `None`）。
    #[must_use]
    pub fn automation_kind(&self) -> Option<AutomationKind> {
        self.automation_target().map(kind_of)
    }

    /// 删除当前选中的自动化点（按选中点的**精确 `point.tick`**，不再按小节截断；
    pub fn remove_automation_point_at_cursor(&mut self) {
        let Some(target) = self.automation_target() else {
            self.log_line("先开自动化视图（p 音量 / P 声相），再删点".to_owned());
            return;
        };
        let Some(point) = self.selected_automation_point() else {
            self.log_line("当前没有选中的自动化点：先用 j/k 在泳道里选一行".to_owned());
            return;
        };
        let tick = point.tick;
        self.commit_edit(
            "tui: remove automation point",
            vec![Op::RemoveAutomationPoint {
                target,
                point_id: point.id,
                previous_point: point,
            }],
            &format!("删除自动化点 @ {tick}"),
        );
    }

    /// 在小节光标 tick 处按**当前生效值**落一个点（`a`）：把"此刻听起来的样子"钉下来。
    pub fn add_automation_point_at_cursor(&mut self) {
        let tick = self.automation_cursor_tick();
        let Some(readout) = self.automation_readout_at(tick) else {
            self.log_line("先开自动化视图（p 音量 / P 声相），再设点".to_owned());
            return;
        };
        self.set_automation_value_at(tick, readout.effective_value);
    }

    fn automation_unit_symbol(&self) -> &'static str {
        self.automation_target()
            .map_or("", |target| target.nominal_unit().symbol())
    }

    fn select_automation_point_at(&mut self, tick: u64) {
        let index = self
            .automation_points()
            .iter()
            .position(|point| point.tick == tick);
        if let (Some(index), Some(ListView::Automation { selected, .. })) =
            (index, &mut self.list_view)
        {
            *selected = index;
        }
    }

    /// 一条轨的最新峰值（线性幅度；没有读数 = `0.0`）。
    #[must_use]
    pub fn track_peak(&self, track_id: &EntityId) -> f32 {
        self.track_peaks.get(track_id).copied().unwrap_or(0.0)
    }

    /// 判据专用：推 `quanta` 个量子再抽干电平（与主循环 `tick` 同一条抽干路径）。
    #[doc(hidden)]
    pub fn drive_meters_for_test(&mut self, quanta: u64) {
        self.host.drive_audio(quanta);
        self.tick();
    }

    /// 判据专用：快照自己的 `(sample_rate, revision)` 读数（`None` = 没有引擎）。
    #[doc(hidden)]
    pub fn snapshot_readings(&self) -> (Option<u32>, Option<u64>) {
        self.host
            .current_snapshot()
            .map_or((None, None), |snapshot| {
                (Some(snapshot.sample_rate()), Some(snapshot.revision()))
            })
    }

    /// 引擎状态读数（`yeban_query_engine_state` 的 TUI 等价面）。
    #[must_use]
    pub fn engine_status(&self) -> EngineStatus {
        let snapshot = self.host.current_snapshot();
        let reading = self.transport();
        let device_active = self.host.device_active();
        let device = self.device_status();
        let conversion = match (device.source_rate, device.device_sample_rate) {
            (Some(source), Some(target)) if source != target => {
                format!("采样率转换: 工程 {source} Hz → 设备 {target} Hz")
            }
            (Some(source), Some(_)) => {
                format!("无采样率转换（工程 {source} Hz 与设备率一致）")
            }
            _ => "未开设备腿（TUI 走墙钟泵送）⇒ 无实时采样率转换".to_owned(),
        };
        EngineStatus {
            project_sample_rate: device.project_sample_rate,
            engine_sample_rate: snapshot.as_ref().map(|snapshot| snapshot.sample_rate()),
            block_frames: snapshot
                .as_ref()
                .map(|snapshot| u32::try_from(snapshot.block_frames()).unwrap_or(u32::MAX)),
            channels: snapshot.as_ref().map(|snapshot| snapshot.channels()),
            device_name: device.device_name.clone(),
            device_sample_rate: device.device_sample_rate,
            device_active,
            conversion,
            transport_state: if self.record.is_some() {
                TransportState::Recording
            } else {
                reading.state
            },
            position_ticks: reading.position_ticks,
        }
    }

    /// 设备状态行读数（T-FIX-82④）：设备名 / 设备采样率 / 工程采样率 / 转换状态。
    #[must_use]
    pub fn device_status(&self) -> DeviceStatus {
        let rates = self.host.device_rates();
        DeviceStatus {
            device_name: self.host.device_name().map(str::to_owned),
            source_rate: rates.map(|(source, _)| source),
            device_sample_rate: rates.map(|(_, device)| device),
            project_sample_rate: sample_rate_hz(self.project.audio_config.sample_rate),
        }
    }

    /// 设备状态行文本（底栏 `engine_line` 的同一份读数；判据与界面共用）。
    #[must_use]
    pub fn device_status_line(&self) -> String {
        self.device_status().line()
    }

    /// 工程信息面读数（`:info` 的 TUI 等价面）：契约 + 960 PPQ 时钟 + 身份 + 规模。
    #[must_use]
    pub fn project_info(&self) -> ProjectInfo {
        let selected_track = self.selected_track_id().map(|id| {
            let name = self
                .project
                .tracks
                .get(&id)
                .map(|track| track.name.clone())
                .unwrap_or_default();
            (id.to_canonical_string(), name)
        });
        ProjectInfo {
            title: self.project.title.clone(),
            id: self.project.id.to_canonical_string(),
            schema_version: self.project.schema_version,
            min_reader_version: self.project.min_reader_version,
            writer_version: self.project.writer_version.clone(),
            readable: self
                .project
                .check_readable()
                .map_err(|error| error.to_string()),
            ppq: yeban_model::ids::PPQ,
            ticks_per_beat: self.ticks_per_beat(),
            bar_ticks: self.bar_ticks(),
            numerator: self.project.time_signature.numerator,
            denominator: self.project.time_signature.denominator,
            total_bars: self.total_bars(),
            length_ticks: self.project_len_ticks(),
            tracks: self.project.tracks.len(),
            clips: self.project.clip_pool.len(),
            source: self
                .project_path
                .as_ref()
                .map(|path| path.display().to_string()),
            selected_track,
            cursor_bar: self.cursor_bar,
            loop_enabled: self.loop_enabled,
            metronome_enabled: self.project.transport.metronome_enabled,
            count_in_bars: self.project.transport.count_in_bars,
        }
    }

    /// 工程信息面的五行文本（`:info` / `:clock` 的落点；第五行 = 走带配置）。
    #[must_use]
    pub fn project_info_lines(&self) -> Vec<String> {
        self.project_info().lines()
    }

    /// 当前界面的语义清单（T-FIX-86③）：三个窗格 + 轨道行 + 检查器文本，
    #[must_use]
    pub fn semantic_rows(&self) -> Vec<SemanticRow> {
        use yeban_app::elements::ElementKind;
        let mut rows = Vec::with_capacity(self.track_ids.len() + 8);
        rows.push(SemanticRow {
            id: "tui-main".to_owned(),
            role: ElementKind::Main.accessible_role(),
            label: format!("{} 主工作区", self.project.title),
            index: 0,
        });
        rows.push(SemanticRow {
            id: "tui-tracks".to_owned(),
            role: ElementKind::List.accessible_role(),
            label: format!("轨道栏（{} 条）", self.track_ids.len()),
            index: 0,
        });
        for (index, id) in self.track_ids.iter().enumerate() {
            let name = self
                .project
                .tracks
                .get(id)
                .map_or_else(String::new, |track| track.name.clone());
            let selected = if index == self.selected {
                "（选中）"
            } else {
                ""
            };
            rows.push(SemanticRow {
                id: format!("tui-track-{index}"),
                role: ElementKind::ListItem.accessible_role(),
                label: format!("轨道 {index}{selected} {name}"),
                index,
            });
        }
        rows.push(SemanticRow {
            id: "tui-grid".to_owned(),
            role: ElementKind::Region.accessible_role(),
            label: if self.list_view.is_some() {
                "片段网格（列表视图）".to_owned()
            } else {
                "片段网格".to_owned()
            },
            index: 0,
        });
        rows.push(SemanticRow {
            id: "tui-inspector".to_owned(),
            role: ElementKind::GroupBox.accessible_role(),
            label: "检查器".to_owned(),
            index: 0,
        });
        let track = self
            .selected_track_id()
            .and_then(|id| self.project.tracks.get(&id));
        let inspector_labels: Vec<String> = match track {
            Some(track) => vec![
                format!("名称 {}", track.name),
                format!("类型 {}", track_kind_label(track.kind)),
                format!("音量 {:+.1} dB", track.volume_db),
                format!("声相 {:+.1}", track.pan),
                format!("身份 {}", track.id.to_canonical_string()),
            ],
            None => vec!["未选中轨".to_owned()],
        };
        for (index, label) in inspector_labels.into_iter().enumerate() {
            rows.push(SemanticRow {
                id: format!("tui-inspector-text-{index}"),
                role: ElementKind::Text.accessible_role(),
                label,
                index,
            });
        }
        rows.push(SemanticRow {
            id: "tui-status".to_owned(),
            role: ElementKind::ContentInfo.accessible_role(),
            label: self.log.last().cloned().unwrap_or_default(),
            index: 0,
        });
        rows
    }

    /// 语义清单的文本行（`:a11y` 的落点；判据与界面共用）。
    #[must_use]
    pub fn semantic_lines(&self) -> Vec<String> {
        self.semantic_rows()
            .iter()
            .map(|row| {
                format!(
                    "role={} id={} index={} label={}",
                    row.role, row.id, row.index, row.label
                )
            })
            .collect()
    }

    /// 置位 / 清零输入法合成态（T-FIX-86④）。
    pub fn set_ime_composing(&mut self, composing: bool) {
        if composing {
            self.input_ctx.begin_composition();
        } else {
            self.input_ctx.end_composition();
        }
    }

    /// 当前是否处于合成态（与 `InputContext` 是同一份状态）。
    #[must_use]
    pub fn ime_composing(&self) -> bool {
        self.input_ctx.is_composing()
    }

    /// 强制保存（GUI `ui/force_save` 的 TUI 等价）：**真的写盘**，不因"看起来没变"而跳过。
    pub fn force_save(&mut self) -> Result<String, String> {
        let path = some_or_return!(
            self.project_path.clone(),
            Err("强制保存失败：尚无文件路径（先 :w <path> 指定，或 :open <path> 打开）".to_owned(),)
        );
        let done = self.save_to(&path)?;
        Ok(format!("{done}（强制保存）"))
    }

    /// 重载音频引擎（GUI `ui/reload_engine` 的 TUI 等价）：按当前文档重建一代引擎。
    pub fn reload_engine(&mut self) {
        if self.guard_recording("重载音频引擎") {
            return;
        }
        match self.host.reload(&self.project, 1) {
            Ok(rebuild) => {
                self.collector = Some(rebuild.collector);
                self.host.stop();
                self.host
                    .mark_applied(EditMark::from_display(&self.port.display()));
                self.log_line(format!(
                    "重载音频引擎：第 {} 代 · revision {} · {} 轨 · 发布 {}/{} 帧 (量子 {}) · 容量丢弃 {}",
                    rebuild.generation,
                    rebuild.revision,
                    rebuild.tracks,
                    rebuild.meter_bulk_publishes,
                    rebuild.meter_frames,
                    rebuild.quanta,
                    rebuild.meter_capacity_drops,
                ));
            }
            Err(error) => self.log_line(format!("重载音频引擎失败：{error:?}")),
        }
    }

    /// 保存到当前路径（无路径时报错提示用 `:w <path>`）。
    pub fn save(&mut self) -> Result<String, String> {
        let path = some_or_return!(
            self.project_path.clone(),
            Err("尚无文件路径：用 :w <path> 另存".to_owned())
        );
        self.save_to(&path)
    }

    /// 保存到指定路径（写盘成功后接管目标路径的会话锁）。
    pub fn save_to(&mut self, path: &Path) -> Result<String, String> {
        self.save_to_inner(path, true)
    }

    /// `take_over_lock=false` 供自动保存快照：快照写盘**不得**接管或释放
    /// 正式工程的会话锁（T-FIX-2020073 F1），否则快照一落盘原工程锁即被
    /// 释放、改锁快照路径，另一进程可并发写原工程。
    fn save_to_inner(&mut self, path: &Path, take_over_lock: bool) -> Result<String, String> {
        let source_path = self.project_path.as_deref().unwrap_or(path);
        let mut project = self.port.project();
        if let Some(archive) = &self.archive {
            project.embedded_samples = archive.project.embedded_samples.clone();
        }
        let (archive_with_embeds, missing_samples, embed_warnings) =
            prepare_archive_for_save(project, source_path, self.archive.as_ref())?;
        let mut archive = archive_with_embeds;
        archive.history_dag = yeban_model::commit::encode_history_dag(&self.port.graph());
        let held_guard = self
            .project_lock
            .as_ref()
            .filter(|guard| guard.project_path() == path);
        if let Some(guard) = held_guard {
            yeban_app::save::save_archive_file_with_lock(&archive, path, guard)
                .map_err(|error| format!("保存失败：{error}"))?;
        } else {
            yeban_app::save::save_archive_file(&archive, path)
                .map_err(|error| format!("保存失败：{error}"))?;
            if take_over_lock {
                self.take_over_session_lock(path);
            }
        }
        self.project.embedded_samples = archive.project.embedded_samples.clone();
        let asset_bytes: BTreeMap<AssetHash, Vec<u8>> = archive.assets.iter().cloned().collect();
        self.host
            .set_audio_asset_source(Box::new(move |hash: &AssetHash| {
                asset_bytes.get(hash).cloned()
            }));
        self.archive = Some(archive);
        self.project_path = Some(path.to_path_buf());
        if let Some(dir) = path.parent() {
            self.host.set_project_dir(Some(dir.to_path_buf()));
        }
        self.dirty = false;
        let missing = if missing_samples == 0 {
            String::new()
        } else {
            format!("；{missing_samples} 个样本缺失，未内嵌")
        };
        let embed_warnings = if embed_warnings == 0 {
            String::new()
        } else {
            format!("；{embed_warnings} 条内嵌采样告警")
        };
        Ok(format!(
            "已保存 {}{missing}{embed_warnings}",
            path.display()
        ))
    }

    /// 写盘成功后接管目标路径的 `.yeban.lock` 会话锁（`:w <新路径>` / 首次保存）。
    fn take_over_session_lock(&mut self, path: &Path) {
        self.project_lock = None;
        match Self::acquire_session_lock(path) {
            Ok(guard) => self.project_lock = Some(guard),
            Err(error) => self.log_line(format!(
                "保存成功，但会话锁接管失败：{error}（本次会话不持有 .yeban.lock；再次保存时若被占用将被拒绝）"
            )),
        }
    }

    /// 把归档资产池重新装进引擎宿主的字节来源（导入新材料后必须走一次，
    fn install_archive_asset_source(&mut self) {
        let asset_bytes: BTreeMap<AssetHash, Vec<u8>> = self
            .archive
            .as_ref()
            .map(|archive| archive.assets.iter().cloned().collect())
            .unwrap_or_default();
        self.host
            .set_audio_asset_source(Box::new(move |hash: &AssetHash| {
                asset_bytes.get(hash).cloned()
            }));
    }

    /// 把导入的字节登记进内存归档（保存时才会写进容器的 `assets/{sha256}`）。
    fn register_imported_asset(&mut self, asset: AssetHash, bytes: Vec<u8>) {
        if let Some(archive) = self.archive.as_mut() {
            if !archive.assets.iter().any(|(hash, _)| *hash == asset) {
                archive.assets.push((asset, bytes));
                archive.assets.sort_by(|left, right| left.0.cmp(&right.0));
            }
        } else {
            self.archive = Some(ProjectArchive {
                project: self.port.project(),
                history_dag: Vec::new(),
                proposals: None,
                assets: vec![(asset, bytes)],
                embedded_presets: Vec::new(),
                load_notes: Vec::new(),
            });
        }
        self.install_archive_asset_source();
    }

    /// 导入一条音频素材（`:import audio <path>` 的落点）。
    pub fn import_audio(&mut self, path: &Path) -> Result<AudioImportReport, String> {
        let report = yeban_app::import_audio::import_audio_file(
            &self.port,
            path,
            &AudioImportOptions::default(),
            now_ms(),
        )
        .map_err(|error| format!("导入音频失败：{error} · 下一步：{}", error.next_action()))?;
        let asset_registered = self
            .port
            .insert_asset(report.asset.clone(), report.bytes.clone());
        if report.created || asset_registered {
            self.dirty = true;
        }
        self.sync_from_port();
        self.register_imported_asset(report.asset.clone(), report.bytes.clone());
        self.publish_snapshot("导入音频");
        self.log_line(format!(
            "已导入音频「{}」：{} 帧 @ {} Hz / {} 声道 / {} bit · 素材 {} 字节 · 片段 {} · {}{}",
            report.name,
            report.facts.frames,
            report.facts.sample_rate,
            report.facts.channels,
            report.facts.bits_per_sample,
            report.bytes.len(),
            report.clip_id.to_canonical_string(),
            if report.created {
                "已加入素材池"
            } else {
                "池里已有同内容片段（幂等命中）"
            },
            "（尚未摆放，需在轨道上手动放置）"
        ));
        Ok(report)
    }

    /// 导入一份 MIDI 文件（`:import midi <path>` 的落点）：目标照 GUI 口径 =
    pub fn import_midi(
        &mut self,
        path: &Path,
    ) -> Result<yeban_app::import_midi::MidiImportReport, String> {
        let (track_id, clip_id) = match self.list_view {
            Some(ListView::Notes {
                track_id, clip_id, ..
            }) => (Some(track_id), Some(clip_id)),
            _ => {
                let track_id = self.selected_track_id();
                let clip_id = self.clip_at_cursor().and_then(|(_, _, placement)| {
                    yeban_app::import_midi::is_midi_clip(&self.project, placement.clip_id)
                        .then_some(placement.clip_id)
                });
                (track_id, clip_id)
            }
        };
        let options = MidiImportOptions {
            track_id,
            clip_id,
            ..MidiImportOptions::default()
        };
        let report = yeban_app::import_midi::import_midi_file(&self.port, path, &options, now_ms())
            .map_err(|error| {
                format!("导入 MIDI 失败：{error} · 下一步：{}", error.next_action())
            })?;
        self.dirty = true;
        self.sync_from_port();
        self.publish_snapshot("导入 MIDI");
        self.log_line(format!(
            "已导入 MIDI：{} 音符 · 可听 {} · 截断 {} · 轨 {} · 片段 {} · 提交 {} · {}",
            report.notes,
            report.audible_notes,
            report.clipped_notes,
            report.track_id.to_canonical_string(),
            report.clip_id.to_canonical_string(),
            report.commit.to_canonical_string(),
            report.losses.loss_summary(report.lyrics),
        ));
        Ok(report)
    }

    /// 导出 MIDI（`:export midi <path>` 的落点）；与 CLI `--export-midi`、GUI
    pub fn export_midi(
        &mut self,
        path: &Path,
    ) -> Result<yeban_app::export_midi::MidiExportReport, String> {
        let report = yeban_app::export_midi::export_project_to_file(&self.project, path)
            .map_err(|error| format!("导出 MIDI 失败：{error}"))?;
        self.log_line(format!(
            "已导出 MIDI {}（{} 字节 · {} 轨 · {} 音符 · {} PPQ · {:?}）",
            report.path.display(),
            report.bytes,
            report.tracks,
            report.notes,
            report.ppq,
            report.format,
        ));
        Ok(report)
    }

    /// 计算这次导出的渲染参数（与 `:export wav` 共用；`measure` 也走这一份）。
    fn export_render_options(&self) -> (u32, WavExportOptions) {
        let sample_rate = sample_rate_hz(self.project.audio_config.sample_rate);
        let seconds = self.project_len_ticks() as f64 / self.ticks_per_beat().max(1) as f64 * 60.0
            / self.project.bpm.max(1.0);
        let frames = (seconds * f64::from(sample_rate)).ceil() as u64;
        let options = WavExportOptions {
            frames: frames.max(1),
            sample_rate,
            channels: 2,
            ..Default::default()
        };
        (sample_rate, options)
    }

    /// 渲染当前工程（不写盘）。`:export wav` 与 `:measure` 共用同一条生产渲染路径。
    fn render_for_export(
        &self,
    ) -> Result<
        (
            u32,
            WavExportOptions,
            yeban_app::render_core::RenderProjectOutput,
        ),
        String,
    > {
        let (sample_rate, options) = self.export_render_options();
        let assets: Vec<(yeban_model::ids::AssetHash, Vec<u8>)> = self
            .archive
            .as_ref()
            .map(|archive| archive.assets.clone())
            .unwrap_or_default();
        let project_dir = self
            .project_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let output = yeban_app::render_core::render_project_f32_with_assets_under(
            &self.project,
            options,
            None,
            &assets,
            project_dir.as_deref(),
        )
        .map_err(|error| format!("渲染失败：{error}"))?;
        Ok((sample_rate, options, output))
    }

    /// 只读测量当前工程（`:measure` 的落点）：渲染后测真峰值 / 积分响度 / LRA，
    pub fn measure_current_project(&mut self) -> Result<Option<WavMeasurement>, String> {
        let (sample_rate, _options, output) = self.render_for_export()?;
        let measurement = measure_master_samples(&output.samples, 2, sample_rate);
        let summary = measurement_line(sample_rate, 2, output.frames, measurement);
        if let Some(m) = measurement {
            self.last_loudness = Some(LoudnessSnapshot {
                true_peak_dbtp: m.true_peak_dbtp,
                integrated_lufs: m.integrated_lufs,
                loudness_range_lu: m.loudness_range_lu,
                summary: summary.clone(),
            });
        }
        self.log_line(summary);
        Ok(measurement)
    }

    /// 离线导出 WAV（生产渲染路径：引擎乐器，非最小音源）。
    pub fn export_wav(&mut self, path: &Path) -> Result<ExportReceipt, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.is_dir()
        {
            return Err(format!(
                "写 WAV 失败：目录不存在 `{}`（先创建目录，或换一个已存在的路径）",
                parent.display()
            ));
        }
        let (sample_rate, options, output) = self.render_for_export()?;
        let measurement = measure_master_samples(&output.samples, 2, sample_rate);
        if let Some(m) = measurement {
            let summary = measurement_line(sample_rate, 2, output.frames, Some(m));
            self.last_loudness = Some(LoudnessSnapshot {
                true_peak_dbtp: m.true_peak_dbtp,
                integrated_lufs: m.integrated_lufs,
                loudness_range_lu: m.loudness_range_lu,
                summary,
            });
        }
        let (bytes, bits, durability_warning) = yeban_app::export_wav::write_interleaved_wav(
            path,
            &output.samples,
            2,
            sample_rate,
            self.project.rng_seed,
            options.bit_depth,
        )
        .map_err(|error| format!("写 WAV 失败：{error}"))?;
        let receipt = ExportReceipt {
            bytes,
            frames: output.frames,
            sample_rate,
            bits,
            measurement,
            durability_warning,
        };
        self.last_export = Some(receipt.clone());
        self.log_line(format!(
            "已导出 {}（{} 字节，{:.2} 秒）",
            path.display(),
            receipt.bytes,
            receipt.frames as f64 / f64::from(receipt.sample_rate)
        ));
        self.log_line(receipt.measurement_line());
        if let Some(warning) = &receipt.durability_warning {
            self.log_line(format!("⚠ 持久化警告：{warning}"));
        }
        Ok(receipt)
    }

    /// 鼓机生成（GUI「鼓机生成 (Drums)...」与 `yeban_generate_drum_pattern` 的 TUI 等价面）。
    pub fn generate_drum_pattern(&mut self, request: &DrumRequest) -> Result<String, String> {
        request.validate()?;
        let style = request.style.as_str();
        let preset = yeban_theory::factory_drum_style(style)
            .map_err(|error| format!("风格预置 `{style}` 解析失败: {error}"))?
            .ok_or_else(|| {
                format!(
                    "没有名为 `{style}` 的鼓机风格预置（可用：{}）",
                    yeban_theory::factory_drum_style_ids().join(", ")
                )
            })?;
        let params = yeban_theory::DrumGenParams {
            complexity: request.complexity,
            intensity: request.intensity,
            swing_permille: request.swing_permille.or(Some(preset.swing_permille)),
            seed: request.seed,
            bars: request.bars,
            fill: request.fill,
        };
        let target: Option<yeban_model::TrackV3> = None;
        let ops = bridge::drum_gen_ops(&self.project, &preset, &params, target.as_ref())
            .map_err(|reason| format!("鼓机生成被拒绝：{reason}"))?;
        let note_count = ops
            .iter()
            .find_map(|op| match op {
                Op::AddClip { clip } => match &clip.content {
                    ClipContent::Midi { notes } => Some(notes.len()),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or(0);
        let new_track = ops.iter().find_map(|op| match op {
            Op::AddTrack { track, .. } if track.kind == TrackKind::Midi => Some(track.id),
            _ => None,
        });
        let destination = target.as_ref().map_or_else(
            || "新建鼓轨".to_owned(),
            |track| format!("音轨「{}」", track.name),
        );
        let clips_before = self.project.clip_pool.len();
        self.commit_edit(
            "tui: generate drum pattern",
            ops,
            &format!(
                "鼓机生成：{} · {} 小节 · {note_count} 个音符 → {destination}",
                preset.name, request.bars
            ),
        );
        if self.project.clip_pool.len() == clips_before {
            return Err("鼓机生成被拒绝：提交未落库（原因见底栏日志）".to_owned());
        }
        if let Some(id) = new_track
            && let Some(index) = self.track_ids.iter().position(|candidate| *candidate == id)
        {
            self.selected = index;
        }
        Ok(format!(
            "鼓机生成：{} · {} 小节 · {note_count} 个音符 → {destination}",
            preset.name, request.bars
        ))
    }

    /// 分轨导出（GUI「导出分轨 (Stems)...」与 `yeban_export_stems` 的 TUI 等价面）。
    pub fn export_stems(
        &mut self,
        dir: &Path,
    ) -> Result<yeban_app::export_stems::ExportStemsReport, String> {
        let project_path = self
            .project_path
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .ok_or_else(|| "分轨导出失败：既没有工程路径，也读不到当前目录".to_owned())?;
        let assets: Vec<(AssetHash, Vec<u8>)> = self
            .archive
            .as_ref()
            .map(|archive| archive.assets.clone())
            .unwrap_or_default();
        let report = yeban_app::export_stems::export_stems(
            yeban_app::cli::Language::ZhCn,
            &self.project,
            &project_path,
            dir,
            None,
            &assets,
        )
        .map_err(|error| format!("分轨导出失败［{}］：{}", error.code(), error.reason()))?;
        for line in report.lines() {
            self.log_line(line);
        }
        Ok(report)
    }

    /// 诊断包导出（GUI 诊断导出与 `yeban_export_diagnostics` 的 TUI 等价面）。
    pub fn export_diagnostics(
        &mut self,
        out_dir: Option<&Path>,
    ) -> Result<DiagnosticsReceipt, String> {
        let dir = out_dir.map_or_else(std::env::temp_dir, Path::to_path_buf);
        if !dir.is_dir() {
            return Err(format!(
                "诊断包导出失败：目录不存在 `{}`（先创建目录，或换一个已存在的路径）",
                dir.display()
            ));
        }
        let config = yeban_diagnostics::unavailable_config_json();
        let inputs = yeban_diagnostics::BundleInputs {
            config_json: Some(&config),
            ..Default::default()
        };
        let report = yeban_diagnostics::export_diagnostics(
            &dir,
            inputs,
            yeban_diagnostics::ExportPolicy { overwrite: true },
        )
        .map_err(|error| format!("诊断包导出失败：{error}"))?;
        let receipt = DiagnosticsReceipt {
            path: report.path.clone(),
            bytes: report.bytes,
            sha256: report.sha256.clone(),
            entries: report
                .entries
                .iter()
                .map(|entry| entry.name.clone())
                .collect(),
        };
        self.log_line(format!(
            "诊断包已写出 {}（{} 字节 · sha256 {} · {} 个条目）",
            receipt.path.display(),
            receipt.bytes,
            receipt.sha256,
            receipt.entries.len()
        ));
        Ok(receipt)
    }

    /// 打开**设备腿**（GUI 启动时 `EngineHost::open_device` 的 TUI 等价面）：
    pub fn open_device(&mut self) -> Result<String, String> {
        if self.host.device_active() {
            return Err("设备腿已经开着：先 :device off 再重开".to_owned());
        }
        let config = yeban_engine::device::EngineConfig::from_project(&self.project);
        match self.host.open_device(config) {
            Ok((opening, collector)) => {
                self.collector = Some(collector);
                let line = opening.status_line();
                self.log_line(line.clone());
                self.log_line(self.device_status_line());
                Ok(line)
            }
            Err(error) => Err(format!("打开音频设备失败：{error}")),
        }
    }

    /// 关掉设备腿并回到墙钟泵送（重建一代控制面引擎，与 `:reload` 同一落点）。
    pub fn close_device(&mut self) -> Result<String, String> {
        if !self.host.close_device() {
            return Err("设备腿本来就没开（TUI 走墙钟泵送）".to_owned());
        }
        self.reload_engine();
        Ok("已关设备腿：回到墙钟泵送".to_owned())
    }
}

/// 工程采样率枚举 → Hz 数值。
#[must_use]
pub fn sample_rate_hz(rate: yeban_model::project::SampleRate) -> u32 {
    use yeban_model::project::SampleRate;
    match rate {
        SampleRate::Hz44100 => 44_100,
        SampleRate::Hz48000 => 48_000,
        SampleRate::Hz88200 => 88_200,
        SampleRate::Hz96000 => 96_000,
        SampleRate::Hz192000 => 192_000,
    }
}

/// 文本缓冲里**不接受**的修饰键组合（Ctrl/Alt/Cmd/Win 都不是"输入一个字符"）。
fn is_modifier_leak(modifiers: KeyModifiers) -> bool {
    modifiers.intersects(
        KeyModifiers::CONTROL
            | KeyModifiers::ALT
            | KeyModifiers::SUPER
            | KeyModifiers::META
            | KeyModifiers::HYPER,
    )
}

/// 轨道类型 → 显示名。
#[must_use]
pub fn track_kind_label(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Midi => "MIDI",
        TrackKind::Audio => "音频",
        TrackKind::AuxReturn => "辅助",
        TrackKind::Master => "主总线",
    }
}

impl App {
    /// 处理一次按键（主循环与测试共用入口）。
    pub fn handle_key(&mut self, event: KeyEvent) {
        if event.kind == KeyEventKind::Release {
            return;
        }
        if self.input_ctx.is_composing() && !matches!(event.code, KeyCode::F(5) | KeyCode::F(6)) {
            return;
        }
        if event
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::META | KeyModifiers::HYPER)
        {
            return;
        }
        match self.mode {
            Mode::Normal => self.handle_normal_key(event),
            Mode::Insert => self.handle_insert_key(event),
            Mode::Command => self.handle_command_key(event),
        }
    }

    fn handle_normal_key(&mut self, event: KeyEvent) {
        if self.log_view.is_some() {
            self.handle_log_view_key(event);
            return;
        }
        if self.clip_move_target.is_some() {
            self.handle_clip_move_key(event);
            return;
        }
        if event.code == KeyCode::Esc {
            if self.visual.is_some() {
                self.cancel_visual_selection();
                return;
            }
            if self.list_view.is_some() {
                self.close_list_view();
                self.log_line("返回片段网格".to_owned());
            }
            self.vi.reset();
            return;
        }
        if event.code == KeyCode::Enter && self.view == View::Session && self.list_view.is_none() {
            self.vi.reset();
            self.launch_selected_scene();
            return;
        }
        if matches!(self.list_view, Some(ListView::Browser { .. })) && event.code == KeyCode::Enter
        {
            self.browser_apply_selected();
            return;
        }
        if let KeyCode::Char(ch) = event.code
            && ch.eq_ignore_ascii_case(&'v')
            && !event.modifiers.contains(KeyModifiers::ALT)
        {
            let has_ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
            let has_shift = event.modifiers.contains(KeyModifiers::SHIFT);
            let mode = if has_ctrl {
                has_shift.then_some(bridge::SelectionCombineMode::Subtract)
            } else if has_shift {
                Some(bridge::SelectionCombineMode::Union)
            } else {
                Some(bridge::SelectionCombineMode::Replace)
            };
            if let Some(mode) = mode {
                self.vi.reset();
                self.toggle_visual_selection_with_mode(mode);
                return;
            }
        }
        let modified = event.modifiers.contains(KeyModifiers::CONTROL)
            || event.modifiers.contains(KeyModifiers::ALT);
        if matches!(self.list_view, Some(ListView::Sounds))
            && !modified
            && let KeyCode::Char(ch) = event.code
        {
            match ch {
                'y' => {
                    match self.sound.confirm_delete() {
                        Ok(()) => self.log_line(self.sound.status().to_owned()),
                        Err(error) => self.log_line(format!("卸载失败：{error}")),
                    }
                    return;
                }
                'n' => {
                    self.sound.cancel_delete();
                    self.log_line(self.sound.status().to_owned());
                    return;
                }
                _ => {}
            }
        }
        if !modified && let KeyCode::Char(ch @ '0'..='9') = event.code {
            let starts_count = self.vi.count().is_none();
            if self.vi.feed_char(ch) == ViOutcome::Pending {
                if starts_count && matches!(ch, '1'..='5') {
                    self.log_gui_digit_as_vi_count(ch);
                }
                return;
            }
        }
        if let Some((logical, modifiers)) = to_logical(event) {
            match self.input_ctx.resolve_logical(logical, modifiers) {
                Resolution::Action(action) => {
                    self.dispatch_gui_action(action);
                    return;
                }
                Resolution::ConsumedByIme => return,
                Resolution::PassThrough => {}
            }
        }
        if event.modifiers.contains(KeyModifiers::CONTROL) && event.code == KeyCode::Char('r') {
            self.redo(1);
            return;
        }
        if event.modifiers.contains(KeyModifiers::ALT)
            && event.modifiers.contains(KeyModifiers::SHIFT)
            && matches!(event.code, KeyCode::Up | KeyCode::Down)
        {
            let delta = if event.code == KeyCode::Down { -16 } else { 16 };
            self.nudge_track_height_px(delta);
            return;
        }
        if !modified && let KeyCode::Char(ch) = event.code {
            if matches!(self.list_view, Some(ListView::Notes { .. })) {
                match ch {
                    'J' => {
                        self.vi.reset();
                        self.move_selected_note(0, 1);
                        return;
                    }
                    'K' => {
                        self.vi.reset();
                        self.move_selected_note(0, -1);
                        return;
                    }
                    'a' => {
                        self.vi.reset();
                        self.add_note_at_cursor();
                        return;
                    }
                    '<' => {
                        self.vi.reset();
                        self.resize_selected_note(-1);
                        return;
                    }
                    '>' => {
                        self.vi.reset();
                        self.resize_selected_note(1);
                        return;
                    }
                    _ => {}
                }
            }
            if matches!(self.list_view, Some(ListView::Automation { .. })) && ch == 'a' {
                self.vi.reset();
                self.add_automation_point_at_cursor();
                return;
            }
            if self.list_view.is_none() && ch == 'P' {
                self.vi.reset();
                self.open_automation_view(AutomationKind::Pan);
                return;
            }
            if self.list_view.is_none() && matches!(ch, 'J' | 'K') {
                let count = i32::try_from(self.vi.count().unwrap_or(1)).unwrap_or(1);
                self.vi.reset();
                self.move_selected_track(if ch == 'J' { count } else { -count });
                return;
            }
            if self.list_view.is_none() && matches!(ch, '{' | '}') {
                let count = i32::try_from(self.vi.count().unwrap_or(1)).unwrap_or(1);
                self.vi.reset();
                let step = 10_i32.saturating_mul(count);
                self.nudge_height_percent(if ch == '}' { step } else { -step });
                return;
            }
            if ch == 'n' && self.focus == Pane::Grid && self.list_view.is_none() {
                self.vi.reset();
                self.open_notes_view();
                return;
            }
            if ch == 'n' && self.focus != Pane::Grid && self.list_view.is_none() {
                self.vi.reset();
                self.log_line("先 Tab 到片段网格，再按 n 开音符视图".to_owned());
                return;
            }
            if self.focus == Pane::Grid && self.list_view.is_none() && matches!(ch, 'H' | 'L') {
                let count = i32::try_from(self.vi.count().unwrap_or(1)).unwrap_or(i32::MAX);
                self.vi.reset();
                if ch == 'H' {
                    self.move_clip_at_cursor(-count);
                } else {
                    self.move_clip_at_cursor(count);
                }
                return;
            }
            if self.focus == Pane::Grid && self.list_view.is_none() && ch == 'w' {
                self.vi.reset();
                self.begin_clip_move_to_track();
                return;
            }
            match self.vi.feed_char(ch) {
                ViOutcome::Pending => {}
                ViOutcome::Motion(motion, count) => self.apply_motion(motion, count),
                ViOutcome::Undo(steps) => self.undo(steps),
                ViOutcome::EnterCommand => {
                    self.mode = Mode::Command;
                    self.cmdline.clear();
                }
                ViOutcome::EnterInsert => self.begin_rename(),
                ViOutcome::NotVi => self.log_unbound_normal_key(ch),
            }
        }
    }

    fn apply_motion(&mut self, motion: ViMotion, count: usize) {
        let count = i32::try_from(count).unwrap_or(i32::MAX);
        if self.visual.is_some() {
            self.apply_visual_motion(motion, count);
            return;
        }
        if self.list_view.is_none() {
            self.clear_clip_selection();
        }
        if self.list_view.is_some() {
            match motion {
                ViMotion::TrackDown => self.view_move_selection(count),
                ViMotion::TrackUp => self.view_move_selection(-count),
                ViMotion::BarRight | ViMotion::BarLeft => {
                    if matches!(self.list_view, Some(ListView::Notes { .. })) {
                        let grid =
                            i64::try_from(yeban_app::host::ROLL_SNAP_GRID_TICKS).unwrap_or(240);
                        let delta = grid * i64::from(count);
                        if motion == ViMotion::BarRight {
                            self.move_selected_note(delta, 0);
                        } else {
                            self.move_selected_note(-delta, 0);
                        }
                    }
                }
                ViMotion::First => self.view_select_edge(false),
                ViMotion::Last => self.view_select_edge(true),
            }
            return;
        }
        if self.view == View::Session {
            match motion {
                ViMotion::TrackDown => self.move_scene_selection(count),
                ViMotion::TrackUp => self.move_scene_selection(-count),
                ViMotion::First => self.scene_select_edge(false),
                ViMotion::Last => self.scene_select_edge(true),
                ViMotion::BarRight | ViMotion::BarLeft => {}
            }
            return;
        }
        match motion {
            ViMotion::TrackDown => self.move_selection(count),
            ViMotion::TrackUp => self.move_selection(-count),
            ViMotion::BarRight => {
                let last = self.total_bars().saturating_sub(1);
                self.cursor_bar = self.cursor_bar.saturating_add(count as usize).min(last);
            }
            ViMotion::BarLeft => {
                self.cursor_bar = self.cursor_bar.saturating_sub(count as usize);
            }
            ViMotion::First => match self.focus {
                Pane::Grid => self.cursor_bar = 0,
                _ => self.selected = 0,
            },
            ViMotion::Last => match self.focus {
                Pane::Grid => self.cursor_bar = self.total_bars().saturating_sub(1),
                _ => self.selected = self.track_ids.len().saturating_sub(1),
            },
        }
    }

    /// GUI 共享动作的分发：v1 接住的子集真实执行，其余如实记日志（不假装）。
    fn dispatch_gui_action(&mut self, action: Action) {
        match action {
            Action::PlayPause => self.toggle_play(),
            Action::ToggleCycle => self.set_loop("toggle"),
            Action::ToggleMetronome => self.set_metronome("toggle"),
            Action::ToggleCountIn => self.set_count_in("toggle"),
            Action::SelectAllNotes => self.select_all_notes(),
            Action::ToggleRecord => self.toggle_record(),
            Action::ResumeFromCursor => {
                let ticks = u64::try_from(self.cursor_bar).unwrap_or(0) * self.bar_ticks();
                self.host
                    .send_transport(&[TransportCommand::SeekTicks(ticks), TransportCommand::Play]);
                self.log_line("从光标处续播".to_owned());
            }
            Action::GoToBeginning => {
                if matches!(self.list_view, Some(ListView::Sounds)) {
                    self.sound.activate_selected();
                    self.log_line(self.sound.status().to_owned());
                } else {
                    self.go_to_beginning();
                }
            }
            Action::SaveProject => match self.save() {
                Ok(line) => self.log_line(line),
                Err(error) => self.log_line(error),
            },
            Action::SaveProjectAs => {
                self.log_line("另存为：用 :w <path>".to_owned());
            }
            Action::OpenProject => {
                self.log_line("打开工程：用 :open <path>".to_owned());
            }
            Action::OpenCommandPalette => {
                self.mode = Mode::Command;
                self.cmdline.clear();
            }
            Action::ToggleTrackMute => self.toggle_mute(),
            Action::ToggleTrackSolo => self.toggle_solo(),
            Action::NewProject => self.start_blank(false),
            Action::NewTrack => self.create_track_from_kind(NewTrackKind::Midi, "MIDI"),
            Action::BeginTrackRename => self.begin_track_rename(),
            Action::OpenTrackContextMenu => {
                self.log_line(
                    "TUI 无轨道右键菜单：用 :track delete 删除、:track midi/audio/aux 新建、F2 改名"
                        .to_owned(),
                );
            }
            Action::MoveSelectedTrackBy(direction) => {
                self.move_selected_track(i32::from(direction));
            }
            Action::VerticalZoomIn => self.nudge_vertical_zoom(true),
            Action::VerticalZoomOut => self.nudge_vertical_zoom(false),
            Action::NudgeMixerChannel { param, direction } => {
                self.nudge_mixer(param, i32::from(direction));
            }
            Action::SelectTrackBy(delta) => {
                if self.view == View::Session {
                    self.move_scene_selection(i32::from(delta));
                    return;
                }
                self.clear_clip_selection();
                self.move_selection(i32::from(delta));
            }
            Action::ShowView(view) => self.set_view(view),
            Action::ToggleAutomation => self.toggle_automation_view(),
            Action::ToggleView => {
                self.focus = self.focus.next();
                self.log_line(format!("焦点 → {}", self.focus.label()));
            }
            Action::ToggleMixer => {
                self.toggle_console_tab(ConsoleTab::Mixer);
            }
            Action::ToggleEditor => {
                self.focus = Pane::Grid;
                self.log_line("焦点 → 片段（TUI 对 GUI 编辑器的形态适配）".to_owned());
            }
            Action::ZoomIn => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.nudge_selected_note_velocity(10);
                } else if matches!(self.list_view, Some(ListView::Automation { .. })) {
                    self.nudge_automation_value(1);
                } else {
                    self.bar_cols = (self.bar_cols + 1).min(8);
                }
            }
            Action::ZoomOut => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.nudge_selected_note_velocity(-10);
                } else if matches!(self.list_view, Some(ListView::Automation { .. })) {
                    self.nudge_automation_value(-1);
                } else {
                    self.bar_cols = self.bar_cols.saturating_sub(1).max(2);
                }
            }
            Action::SplitAtPlayhead => {
                if self.focus == Pane::Grid {
                    self.split_clip_at_playhead();
                } else {
                    self.log_line("切分只在片段网格焦点下接入（Tab 切焦点）".to_owned());
                }
            }
            Action::CopyClipboard => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.copy_selected_notes();
                } else if self.focus == Pane::Grid {
                    self.copy_clip_at_cursor();
                } else {
                    self.log_line("复制片段只在片段网格焦点下接入（Tab 切焦点）".to_owned());
                }
            }
            Action::PasteClipboard => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.paste_note_clipboard();
                } else if self.focus == Pane::Grid {
                    self.paste_clipboard();
                } else {
                    self.log_line("粘贴片段只在片段网格焦点下接入（Tab 切焦点）".to_owned());
                }
            }
            Action::CutClipboard => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.cut_selected_notes();
                } else if self.focus == Pane::Grid {
                    self.cut_clip_at_cursor();
                } else {
                    self.log_line("剪切片段只在片段网格焦点下接入（Tab 切焦点）".to_owned());
                }
            }
            Action::Duplicate => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.duplicate_selected_notes();
                } else if self.focus == Pane::Grid {
                    self.duplicate_selected_clips();
                } else {
                    self.log_line("复制副本只在片段网格或音符视图内接入".to_owned());
                }
            }
            Action::ToggleClipMute => {
                if self.focus == Pane::Grid && self.list_view.is_none() {
                    self.toggle_selected_clip_mute();
                } else {
                    self.log_line("片段静音只在片段网格焦点下接入（Tab 切焦点）".to_owned());
                }
            }
            Action::NudgeSelection { step, direction } => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    let (delta_tick, delta_pitch) =
                        yeban_app::host::nudge_delta_for(step, direction);
                    self.move_selected_note(delta_tick, delta_pitch);
                } else {
                    self.log_line("微移音符只在音符视图内接入（片段网格里按 n 打开）".to_owned());
                }
            }
            Action::ResizeSelectionDuration { direction } => {
                if matches!(self.list_view, Some(ListView::Notes { .. })) {
                    self.resize_selected_note_by_grid(direction);
                } else if self.focus == Pane::Grid && self.list_view.is_none() {
                    self.resize_selected_clips_by_grid(direction);
                } else {
                    self.log_line("改时值只在音符视图或片段网格内接入".to_owned());
                }
            }
            Action::NudgeClipMs { direction, step_ms } => {
                if self.focus == Pane::Grid && self.list_view.is_none() {
                    self.nudge_selected_clips_ms(step_ms, direction);
                } else {
                    self.log_line("毫秒微移只在片段网格内接入（Tab 切焦点）".to_owned());
                }
            }
            Action::Undo => self.undo(1),
            Action::Redo => self.redo(1),
            Action::SelectConsoleTab { index } => {
                let target =
                    ConsoleTab::from_index(usize::from(index)).unwrap_or(ConsoleTab::Mixer);
                self.toggle_console_tab(target);
            }
            Action::ToggleConsoleMaximize => {
                if self.console_tab.is_none() {
                    self.console_tab = Some(ConsoleTab::Mixer);
                }
                self.console_maximized = !self.console_maximized;
                self.log_line(if self.console_maximized {
                    "控制台抽屉已展开（最大化）".to_owned()
                } else {
                    "控制台抽屉已恢复标准高度".to_owned()
                });
            }
            Action::ToggleBrowser => {
                if matches!(self.list_view, Some(ListView::Browser { .. })) {
                    self.close_list_view();
                    self.log_line("浏览器已关闭".to_owned());
                } else {
                    self.open_browser_view();
                    if matches!(self.list_view, Some(ListView::Browser { .. })) {
                        self.view = View::Arrangement;
                    }
                }
            }
            Action::TogglePencilTool => {
                self.active_tool = if self.active_tool == yeban_app::input::Tool::Pencil {
                    yeban_app::input::Tool::Select
                } else {
                    yeban_app::input::Tool::Pencil
                };
                self.log_line(format!("当前工具 → {}", tool_label(self.active_tool)));
            }
            Action::SelectTool(tool) => {
                self.active_tool = tool;
                self.log_line(format!("当前工具 → {}", tool_label(self.active_tool)));
            }
            Action::OpenTimeMachine => {
                self.report_history_summary();
            }
            Action::FocusSidebarSearch => {
                self.focus = Pane::Tracks;
                self.log_line("焦点已切换到轨道，使用 j/k 浏览".to_owned());
            }
            Action::ZoomToSelection => {
                self.bar_cols = 8;
                self.log_line("选区撑满（形态适配）：每屏列宽拉到最细 8；用 + / - 微调".to_owned());
            }
            Action::ZoomToFit => {
                self.bar_cols = 2;
                self.log_line("全曲总览（形态适配）：每屏列宽拉到最宽 2；用 + / - 微调".to_owned());
            }
            Action::ToggleAiDrawer => {
                self.toggle_console_tab(ConsoleTab::Ai);
            }
            Action::AcceptAiSuggestion => {
                self.accept_selected_ai_proposal();
            }
            Action::AuditionMain => {
                self.ai_drawer.audition = AuditionMode::Main;
                self.log_line("A/B 盲听 → A:主线工程".to_owned());
            }
            Action::AuditionProposal => {
                if self.ai_drawer.proposals.is_empty() {
                    self.log_line("当前没有待审阅的 AI 提案；先用 :ai propose 生成".to_owned());
                } else {
                    self.ai_drawer.audition = AuditionMode::Proposal;
                    self.console_tab = Some(ConsoleTab::Ai);
                    let title = self
                        .ai_drawer
                        .current()
                        .map(|p| p.title.clone())
                        .unwrap_or_default();
                    self.log_line(format!("A/B 盲听 → B:提案（{title}）"));
                }
            }
            Action::Cancel => {
                if self.console_tab.take().is_some() {
                    self.console_maximized = false;
                    self.log_line("已关闭控制台抽屉".to_owned());
                } else {
                    self.log_line("无进行中的抽屉或弹窗可取消".to_owned());
                }
            }
            Action::DeleteSelection => match self.list_view {
                Some(ListView::Notes { .. }) => self.delete_selected_note(),
                Some(ListView::Pool { .. }) => self.delete_selected_pool_entry(),
                Some(ListView::Automation { .. }) => self.remove_automation_point_at_cursor(),
                Some(ListView::Browser { .. }) => self.delete_selected_browser_device(),
                Some(ListView::Sounds) => {
                    if let Some(row) = self.sound.selected_row() {
                        match row {
                            SoundRow::Installed(library) if library.deletable => {
                                self.sound.request_delete(&library.id);
                            }
                            SoundRow::Installed(_) => {
                                self.log_line("内置音源不可卸载".to_owned());
                            }
                            _ => {
                                self.log_line("Delete 只卸载用户音源；安装请用 Enter".to_owned());
                            }
                        }
                    }
                }
                None => match self.focus {
                    Pane::Grid if self.view == View::Session => self.delete_selected_scene(),
                    Pane::Grid => self.delete_clip_at_cursor(),
                    Pane::Tracks => self.delete_selected_track(),
                    Pane::Inspector => {
                        self.log_line(
                            "删除轨道/片段需先 Tab 到轨道或片段焦点（当前是检查器）".to_owned(),
                        );
                    }
                },
            },
        }
    }

    /// 对选中的**轨道**进入内联改名（F2 与轨道焦点 `i` 的共同落点）。
    fn begin_track_rename(&mut self) {
        let Some(id) = self.selected_track_id() else {
            self.log_line("还没有可改名的轨道：先用 :track midi 新建一条".to_owned());
            return;
        };
        if let Some(track) = self.project.tracks.get(&id) {
            self.rename = Some(track.name.clone());
            self.rename_target = Some(RenameTarget::Track(id));
            self.mode = Mode::Insert;
            self.log_line("改名中：Ctrl+U 清空 · Enter 提交 · Esc 取消".to_owned());
        }
    }

    fn begin_rename(&mut self) {
        if self.focus == Pane::Grid && self.view == View::Session {
            let Some(scene) = self.selected_scene().cloned() else {
                self.log_line("当前没有可改名的场景".to_owned());
                return;
            };
            self.rename = Some(scene.name);
            self.rename_target = Some(RenameTarget::Scene(scene.id));
            self.mode = Mode::Insert;
            self.log_line("场景改名中：Ctrl+U 清空 · Enter 提交 · Esc 取消".to_owned());
            return;
        }
        if self.focus == Pane::Grid {
            let Some((_track_id, _placement_id, placement)) = self.clip_at_cursor() else {
                self.log_line("光标处无片段可改名".to_owned());
                return;
            };
            let entry = some_or_return!(self.project.clip_pool.get(&placement.clip_id));
            self.rename = Some(entry.name.clone());
            self.rename_target = Some(RenameTarget::Clip(placement.clip_id));
            self.mode = Mode::Insert;
            self.log_line("改名中：Ctrl+U 清空 · Enter 提交 · Esc 取消".to_owned());
            return;
        }
        self.begin_track_rename();
    }

    fn handle_insert_key(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Esc => {
                self.rename = None;
                self.rename_target = None;
                self.mode = Mode::Normal;
                self.log_line("改名取消".to_owned());
            }
            KeyCode::Enter => {
                let new_name = self.rename.take().unwrap_or_default();
                let target = self.rename_target.take();
                self.mode = Mode::Normal;
                let trimmed = new_name.trim().to_owned();
                if trimmed.is_empty() {
                    self.log_line("改名取消：名字为空".to_owned());
                    return;
                }
                match target {
                    Some(RenameTarget::Track(id)) => {
                        if let Some(track) = self.project.tracks.get(&id) {
                            let old_name = track.name.clone();
                            if old_name != trimmed {
                                self.commit_edit(
                                    "tui: set track name",
                                    vec![Op::SetTrackName {
                                        track_id: id,
                                        old_name,
                                        new_name: trimmed.clone(),
                                    }],
                                    &format!("改名为「{trimmed}」"),
                                );
                            }
                        }
                    }
                    Some(RenameTarget::Clip(clip_id)) => {
                        if let Some(entry) = self.project.clip_pool.get(&clip_id) {
                            let old_name = entry.name.clone();
                            if old_name != trimmed {
                                self.commit_edit(
                                    "tui: set clip name",
                                    vec![Op::SetClipName {
                                        clip_id,
                                        old_name,
                                        new_name: trimmed.clone(),
                                    }],
                                    &format!("片段改名为「{trimmed}」"),
                                );
                            }
                        }
                    }
                    Some(RenameTarget::Scene(scene_id)) => {
                        if let Some(old) = self.project.scenes.get(&scene_id).cloned()
                            && old.name != trimmed
                        {
                            let mut new_scene = old.clone();
                            new_scene.name = trimmed.clone();
                            self.commit_edit(
                                "tui: set scene name",
                                vec![Op::SetScene {
                                    scene_id,
                                    old_scene: Some(old),
                                    new_scene,
                                }],
                                &format!("场景改名为「{trimmed}」"),
                            );
                        }
                    }
                    None => {}
                }
            }
            KeyCode::Backspace => {
                if let Some(buffer) = &mut self.rename {
                    buffer.pop();
                }
            }
            KeyCode::Char('u') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(buffer) = &mut self.rename {
                    buffer.clear();
                }
            }
            KeyCode::Char(ch) => {
                if is_modifier_leak(event.modifiers) {
                    return;
                }
                if let Some(buffer) = &mut self.rename {
                    buffer.push(ch);
                }
            }
            _ => {}
        }
    }

    /// TUI 设备选择形态的目录：可插入的设备种类/预制（T-FIX-1530）。
    fn rack_catalog() -> Vec<(&'static str, &'static str)> {
        let mut entries = vec![
            ("instrument", bridge::BUILTIN_INSTRUMENT_NAME),
            ("eq", BuiltinEffect::Eq.display_name()),
            ("reverb", BuiltinEffect::Reverb.display_name()),
            ("compressor", BuiltinEffect::Compressor.display_name()),
            ("delay", BuiltinEffect::Delay.display_name()),
            ("amp_cab", BuiltinEffect::AmpCab.display_name()),
            (
                "multiband_comp",
                BuiltinEffect::MultibandComp.display_name(),
            ),
            ("deesser", BuiltinEffect::DeEsser.display_name()),
            ("micro_pitch", BuiltinEffect::MicroPitch.display_name()),
            ("vocal_rider", BuiltinEffect::VocalRider.display_name()),
            ("vocal_shifter", BuiltinEffect::VocalShifter.display_name()),
        ];
        entries.dedup_by_key(|(key, _)| *key);
        entries
    }

    /// 把 `:rack add` 的键解析成一台完整的 `DeviceDefinition`（复用 GUI 预制载荷）。
    fn rack_preset_device(key: &str) -> Option<yeban_model::project::DeviceDefinition> {
        match key {
            "instrument" => Some(bridge::builtin_instrument_device()),
            "eq" => bridge::builtin_effect_device(BuiltinEffect::Eq),
            "reverb" => bridge::builtin_effect_device(BuiltinEffect::Reverb),
            "compressor" => bridge::builtin_effect_device(BuiltinEffect::Compressor),
            "delay" => bridge::builtin_effect_device(BuiltinEffect::Delay),
            "amp_cab" | "amp" => bridge::builtin_effect_device(BuiltinEffect::AmpCab),
            "multiband_comp" | "multiband" | "mbc" => {
                bridge::builtin_effect_device(BuiltinEffect::MultibandComp)
            }
            "deesser" | "de-esser" => bridge::builtin_effect_device(BuiltinEffect::DeEsser),
            "micro_pitch" | "micropitch" => {
                bridge::builtin_effect_device(BuiltinEffect::MicroPitch)
            }
            "vocal_rider" | "rider" => bridge::builtin_effect_device(BuiltinEffect::VocalRider),
            "vocal_shifter" | "shifter" => {
                bridge::builtin_effect_device(BuiltinEffect::VocalShifter)
            }
            _ => None,
        }
    }

    /// `:rack` 命令族：设备选择形态 + 增删入口（T-FIX-1530）。
    fn execute_rack_command(&mut self, rest: &str) {
        let sub = rest.trim();
        if sub.is_empty() || sub == "list" {
            let catalog = Self::rack_catalog()
                .iter()
                .map(|(key, display)| format!("{key}={display}"))
                .collect::<Vec<_>>()
                .join(" / ");
            let chain = self
                .device_chain_summary()
                .unwrap_or_else(|| "无设备".to_owned());
            self.log_line(format!(
                "设备目录(:rack add <键> [槽位]) {catalog}｜设备链 {chain}"
            ));
            return;
        }

        let mut tokens = sub.split_whitespace();
        let verb = tokens.next().unwrap_or("");
        match verb {
            "add" => {
                let key = tokens.next().unwrap_or("").to_lowercase();
                let slot_token = tokens.next();
                if tokens.next().is_some() {
                    self.log_line("用法：:rack add <键> [槽位]".to_owned());
                    return;
                }
                let Some(track_id) = self.selected_track_id() else {
                    self.log_line(":rack add 失败：没有选中轨，未写入".to_owned());
                    return;
                };
                let Some(device) = Self::rack_preset_device(&key) else {
                    let known = Self::rack_catalog()
                        .iter()
                        .map(|(k, _)| *k)
                        .collect::<Vec<_>>()
                        .join("/");
                    self.log_line(format!(
                        ":rack add 失败：未知设备名 `{key}`（可选：{known}），未写入"
                    ));
                    return;
                };
                let len = self.project.tracks[&track_id].devices.len();
                let slot_index = match slot_token {
                    None => len,
                    Some(token) => match token.parse::<usize>() {
                        Ok(slot) if slot <= len => slot,
                        _ => {
                            self.log_line(format!(
                                ":rack add 失败：槽位 `{token}` 越界（合法 0..={len}），未写入"
                            ));
                            return;
                        }
                    },
                };
                self.commit_edit(
                    "tui: rack add device",
                    vec![Op::InsertDevice {
                        track_id,
                        slot_index,
                        device: device.clone(),
                    }],
                    &format!("插入设备 `{}`", device.name),
                );
            }
            "bypass" => {
                let slot_token = tokens.next().unwrap_or("");
                if slot_token.is_empty() || tokens.next().is_some() {
                    self.log_line("用法：:rack bypass <槽 1起>".to_owned());
                    return;
                }
                match slot_token.parse::<usize>() {
                    Ok(slot) if slot >= 1 => self.toggle_device_bypass(slot - 1),
                    _ => self.log_line(format!(
                        "用法：:rack bypass <槽 1起>（收到 `{slot_token}`）"
                    )),
                }
            }
            "remove" => {
                let slot_token = tokens.next().unwrap_or("");
                if tokens.next().is_some() {
                    self.log_line("用法：:rack remove <槽位>".to_owned());
                    return;
                }
                let Some(track_id) = self.selected_track_id() else {
                    self.log_line(":rack remove 失败：没有选中轨，未写入".to_owned());
                    return;
                };
                let slot_index = match slot_token.parse::<usize>() {
                    Ok(slot) => slot,
                    Err(_) => {
                        self.log_line(format!(
                            ":rack remove 失败：槽位 `{slot_token}` 不是非负整数，未写入"
                        ));
                        return;
                    }
                };
                let previous = self.project.tracks[&track_id]
                    .devices
                    .get(slot_index)
                    .cloned();
                let Some(previous_device) = previous else {
                    let len = self.project.tracks[&track_id].devices.len();
                    self.log_line(format!(
                        ":rack remove 失败：槽位 {slot_index} 越界（当前 {len} 台），未写入"
                    ));
                    return;
                };
                let removed_name = previous_device.name.clone();
                self.commit_edit(
                    "tui: rack remove device",
                    vec![Op::RemoveDevice {
                        track_id,
                        slot_index,
                        previous_device,
                    }],
                    &format!("删除设备 `{removed_name}`"),
                );
            }
            other => self.log_line(format!(
                "用法：:rack [list] | :rack add <键> [槽位] | :rack remove <槽位> | :rack bypass <槽 1起>（收到 `{other}`）"
            )),
        }
    }

    /// 按名字过滤「最近打开工程」（saved sessions 在磁盘上的落点是本机配置的
    fn filter_recent_sessions(
        entries: &[yeban_app::settings::RecentProject],
        query: &str,
    ) -> Vec<PathBuf> {
        let q = query.trim().to_lowercase();
        entries
            .iter()
            .filter(|entry| {
                if q.is_empty() {
                    return true;
                }
                entry
                    .path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.to_lowercase().contains(&q))
            })
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// 把候选工程列成编号行；空列表 ⇒ 一条响亮报错，绝不静默。
    fn session_list_lines(candidates: &[PathBuf], query: &str) -> Vec<String> {
        if candidates.is_empty() {
            return vec![format!(
                "没有匹配的已存工程：{:?}（用 :sessions 不带参数列出全部）",
                query
            )];
        }
        let mut lines = Vec::with_capacity(candidates.len() + 1);
        lines.push(format!(
            "已存工程（{} 条，:sessions open[!] <序号> 打开）：",
            candidates.len()
        ));
        for (idx, path) in candidates.iter().enumerate() {
            let name = path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("<无效名字>");
            lines.push(format!("  {}）{} — {}", idx + 1, name, path.display()));
        }
        lines
    }

    fn handle_command_key(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.cmdline.clear();
            }
            KeyCode::Enter => {
                let line = std::mem::take(&mut self.cmdline);
                self.mode = Mode::Normal;
                self.execute_command(&line);
            }
            KeyCode::Backspace => {
                self.cmdline.pop();
            }
            KeyCode::Char(ch) => {
                if is_modifier_leak(event.modifiers) {
                    return;
                }
                self.cmdline.push(ch);
            }
            _ => {}
        }
    }

    /// `:help` —— 命令清单：按组列出 `execute_command` 的实际动词与一句用法。
    fn log_command_help(&mut self) {
        const HELP_LINES: &[&str] = &[
            "命令清单（:help）——动词按组列出，`!` 为强制版：",
            "信息：:help 显示本清单；:history 历史时光机摘要；:log | :messages 打开日志；:a11y | :semantics 语义清单；:info | :clock 工程信息；:device [on|off|status] 设备状态",
            "工程：:new [模板] 新建工程；:new! 强制新建；:template [模板] 打开模板/列出模板库；:template! 强制；:open <path> 打开工程；:open! 强制打开；:demo 打开演示工程；:demo! 强制；:sessions [查询] 列出最近会话；:sessions! 强制；:save-as-template <路径> 另存为模板；:save-as-template! 覆盖同名模板",
            "保存退出：:w [路径] 保存；:wq 保存并退出；:w! 强制保存；:q 退出；:q! 强制退出",
            "播放走带：:play 播放；:stop 停止；:rewind 回到开头；:loop [on|off|<start> <end>] 循环；:record 录音开关；:seek <小节> 定位；:tempo <BPM> 设速度；:metronome 节拍器；:count-in 预备拍",
            "编辑：:clipedit | :ce 片段编辑；:quantize 量化；:humanize 人性化；:phase-align 相位对齐；:otcp OTCP；:clip 新建片段；:track [midi|audio|aux|delete] 新建/删除轨；:move <位置> 移动选中轨；:height <px>|auto 轨高；:height% <百分比> 全局高度；:undo [N] 撤销；:redo [N] 重做",
            "视图音色：:view session|arrangement 切换视图；:notes 音符视图；:pool 片段池；:browse 浏览器；:browser [过滤词] 浏览器；:instrument 乐器；:sfz SFZ；:effect 效果；:scene 场景；:sound 音源；:sounds 音源库；:auto 自动化；:measure | :loudness 测量（不写盘）",
            "混音预制：:mix reset volume|pan 混音复位；:macro <号> <值> 写宏；:preset list|apply|save|bypass 预制管理；:rack [list]|add|remove|bypass 机架",
            "导入导出诊断：:export wav|midi <path> 导出；:import audio|midi <path> 导入；:stems <目录> 导出分轨；:diag | :diagnostics [目录] 诊断包；:drum <风格> 生成鼓机；:reload | :reload-engine 重载引擎",
        ];
        for line in HELP_LINES {
            self.log_line((*line).to_owned());
        }
    }

    /// 执行一行 `:` 命令。
    pub fn execute_command(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let verb = parts.next().unwrap_or("");
        let rest = parts.next().map(str::trim).unwrap_or("");
        match verb {
            "log" | "messages" => {
                if rest.is_empty() {
                    self.open_log_view();
                } else {
                    self.log_line("用法：:log（打开最近 50 条日志，PgUp/PgDn 翻页）".to_owned());
                }
            }
            "help" => self.log_command_help(),
            "rack" => self.execute_rack_command(rest),
            "new" | "new!" => {
                let force = verb == "new!";
                if rest.is_empty() {
                    self.start_blank(force);
                } else {
                    self.open_template(rest, force, ":new");
                }
            }
            "template" | "template!" => {
                if rest.is_empty() {
                    self.list_templates();
                } else {
                    self.open_template(rest, verb == "template!", ":template");
                }
            }
            "save-as-template" | "save-as-template!" => {
                if rest.is_empty() {
                    self.log_line("用法：:save-as-template <曲风>/<子曲风>/<名>.yeban".to_owned());
                } else {
                    self.save_as_template(rest, verb == "save-as-template!");
                }
            }
            "q" => {
                if self.guard_recording("退出") {
                    return;
                }
                if self.dirty {
                    self.log_line("有未保存修改：先 :w 保存，或 :q! 强退".to_owned());
                } else {
                    self.quit = true;
                }
            }
            "q!" => {
                if self.finish_active_record() {
                    self.log_line("已收尾活跃录音后强制退出".to_owned());
                }
                self.quit = true;
            }
            "w" => {
                if self.guard_recording("保存") {
                    return;
                }
                let result = if rest.is_empty() {
                    self.save()
                } else {
                    self.save_to(Path::new(rest))
                };
                match result {
                    Ok(done) => self.log_line(done),
                    Err(error) => self.log_line(error),
                }
            }
            "wq" => {
                if self.guard_recording("保存并退出") {
                    return;
                }
                let result = if rest.is_empty() {
                    self.save()
                } else {
                    self.save_to(Path::new(rest))
                };
                match result {
                    Ok(done) => {
                        self.log_line(done);
                        self.quit = true;
                    }
                    Err(error) => self.log_line(error),
                }
            }
            "w!" => {
                if self.guard_recording("强制保存") {
                    return;
                }
                match self.force_save() {
                    Ok(done) => self.log_line(done),
                    Err(error) => self.log_line(error),
                }
            }
            "reload" | "reload-engine" => self.reload_engine(),
            "record" => {
                if rest.is_empty() {
                    self.toggle_record();
                } else {
                    self.log_line("用法：:record（再按一次停止）".to_owned());
                }
            }
            "play" => {
                self.host.play();
                self.log_line("播放".to_owned());
            }
            "loop" => self.set_loop(rest),
            "clipedit" | "ce" => self.command_clip(rest),
            "quantize" => self.command_quantize(rest),
            "humanize" => self.command_humanize(rest),
            "phase-align" => self.command_phase_align(rest),
            "otcp" => self.command_otcp(rest),
            "metronome" => self.set_metronome(rest),
            "count-in" => self.set_count_in(rest),
            "seek" => match rest.parse::<usize>() {
                Ok(0) => {
                    self.log_line("小节号从 1 起：用法 :seek <小节号（1 起）>".to_owned());
                }
                Ok(bar) => self.seek_to_bar(bar - 1),
                Err(_) => self.log_line("用法：:seek <小节号（1 起）>".to_owned()),
            },
            "tempo" => match rest.parse::<f64>() {
                Ok(bpm) if bpm.is_finite() && (MIN_BPM..=MAX_BPM).contains(&bpm) => {
                    self.set_tempo(bpm);
                }
                Ok(_) => self.log_line(format!(
                    "速度越界：BPM 须为 {MIN_BPM:.0}..={MAX_BPM:.0} 之间的有限值"
                )),
                Err(_) => {
                    self.log_line(format!("用法：:tempo <BPM>（{MIN_BPM:.0}..={MAX_BPM:.0}）"))
                }
            },
            "stop" => self.stop(),
            "rewind" => self.go_to_beginning(),
            "notes" => {
                self.open_notes_view();
            }
            "pool" => {
                self.open_pool_view();
            }
            "browse" => {
                self.open_browser_view();
            }
            "browser" => {
                self.open_browser_view_query(rest);
            }
            "instrument" => self.command_instrument(rest),
            "sfz" => self.command_sfz(rest),
            "effect" => self.command_effect(rest),
            "scene" => self.command_scene(rest),
            "sounds" => {
                self.open_sound_library(true);
            }
            "sound" => self.command_sound(rest),
            "view" => match rest {
                "session" => self.set_view(View::Session),
                "arrangement" => self.set_view(View::Arrangement),
                "" => self.log_line("用法：:view session|arrangement".to_owned()),
                other => {
                    self.log_line(format!("用法：:view session|arrangement（收到 `{other}`）"));
                }
            },
            "move" => match rest.parse::<usize>() {
                Ok(index) => self.move_selected_track_to(index),
                Err(_) => self.log_line(
                    "用法：:move <位置>（0 起，与 yeban_move_track 的 newIndex 同口径）".to_owned(),
                ),
            },
            "height" => {
                if rest.is_empty() {
                    self.log_line("用法：:height <px>（0 或 auto = 取消覆盖）".to_owned());
                } else if matches!(rest, "auto" | "0") {
                    self.set_track_height_px(0);
                } else {
                    match rest.parse::<u32>() {
                        Ok(px) => self.set_track_height_px(px),
                        Err(_) => {
                            self.log_line("用法：:height <px>（0 或 auto = 取消覆盖）".to_owned());
                        }
                    }
                }
            }
            "height%" => match rest.parse::<u32>() {
                Ok(percent) => self.set_height_percent(percent),
                Err(_) => self.log_line("用法：:height% <百分比，100 = 不缩放>".to_owned()),
            },
            "auto" => {
                self.command_automation(rest);
            }
            "measure" | "loudness" => {
                if !rest.trim().is_empty() {
                    self.log_line("用法：:measure（不带参数）".to_owned());
                } else if let Err(error) = self.measure_current_project() {
                    self.log_line(error);
                }
            }
            "export" => {
                let words: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
                match words.as_slice() {
                    ["wav"] | ["midi"] | [] => {
                        self.log_line("用法：:export wav <path> | :export midi <path>".to_owned())
                    }
                    ["wav", path] => {
                        if path.trim().is_empty() {
                            self.log_line(
                                "用法：:export wav <path> | :export midi <path>".to_owned(),
                            );
                        } else if let Err(error) = self.export_wav(Path::new(path.trim())) {
                            self.log_line(error);
                        }
                    }
                    ["midi", path] => {
                        if path.trim().is_empty() {
                            self.log_line(
                                "用法：:export wav <path> | :export midi <path>".to_owned(),
                            );
                        } else if let Err(error) = self.export_midi(Path::new(path.trim())) {
                            self.log_line(error);
                        }
                    }
                    [target] => {
                        if let Err(error) = self.export_wav(Path::new(target)) {
                            self.log_line(error);
                        }
                    }
                    _ => self.log_line("用法：:export wav <path> | :export midi <path>".to_owned()),
                }
            }
            "import" => {
                let words: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
                match words.as_slice() {
                    ["audio"] | ["midi"] | [] => {
                        self.log_line("用法：:import audio <path> | :import midi <path>".to_owned())
                    }
                    ["audio", path] => {
                        if path.trim().is_empty() {
                            self.log_line(
                                "用法：:import audio <path> | :import midi <path>".to_owned(),
                            );
                        } else if let Err(error) = self.import_audio(Path::new(path.trim())) {
                            self.log_line(error);
                        }
                    }
                    ["midi", path] => {
                        if path.trim().is_empty() {
                            self.log_line(
                                "用法：:import audio <path> | :import midi <path>".to_owned(),
                            );
                        } else if let Err(error) = self.import_midi(Path::new(path.trim())) {
                            self.log_line(error);
                        }
                    }
                    [other] => self.log_line(format!(
                        "未知导入格式 `{other}`：用法：:import audio <path> | :import midi <path>"
                    )),
                    [other, _] => self.log_line(format!(
                        "未知导入格式 `{other}`：用法：:import audio <path> | :import midi <path>"
                    )),
                    _ => {
                        self.log_line("用法：:import audio <path> | :import midi <path>".to_owned())
                    }
                }
            }
            "stems" => {
                if rest.is_empty() {
                    self.log_line("用法：:stems <输出目录>".to_owned());
                } else if let Err(error) = self.export_stems(Path::new(rest)) {
                    self.log_line(error);
                }
            }
            "diag" | "diagnostics" => {
                let dir = if rest.is_empty() {
                    None
                } else {
                    Some(Path::new(rest))
                };
                if let Err(error) = self.export_diagnostics(dir) {
                    self.log_line(error);
                }
            }
            "drum" => {
                let words: Vec<&str> = rest.split_whitespace().collect();
                let usage = || {
                    format!(
                        "用法：:drum <风格> [小节 1..=16] [复杂度 0..=100] [强度 0..=100] \
                         [摇摆 500..=1000] [种子] [fill|nofill]（出厂风格：{}）",
                        yeban_theory::factory_drum_style_ids().join(", ")
                    )
                };
                if words.is_empty() {
                    self.log_line(usage());
                } else {
                    let style = words[0];
                    let mut numbers: Vec<u64> = Vec::new();
                    let mut fill = true;
                    let mut parse_failed = None;
                    for word in &words[1..] {
                        match *word {
                            "fill" => fill = true,
                            "nofill" => fill = false,
                            other => match other.parse::<u64>() {
                                Ok(value) => numbers.push(value),
                                Err(_) => {
                                    parse_failed = Some(other.to_owned());
                                    break;
                                }
                            },
                        }
                    }
                    let bars = numbers.first().copied().unwrap_or(4);
                    let complexity = numbers.get(1).copied().unwrap_or(50);
                    let intensity = numbers.get(2).copied().unwrap_or(80);
                    let swing = numbers.get(3).copied();
                    let seed = numbers.get(4).copied().unwrap_or(0);
                    if let Some(word) = parse_failed {
                        self.log_line(format!("`{word}` 不是数字：{}", usage()));
                    } else if numbers.len() > 5 {
                        self.log_line(usage());
                    } else if !(1..=16).contains(&bars) {
                        self.log_line(format!("`bars` 必须是 1..=16 的整数, 实际收到 {bars}"));
                    } else if complexity > 100 {
                        self.log_line(format!(
                            "`complexity` 必须是 0..=100 的整数, 实际收到 {complexity}"
                        ));
                    } else if intensity > 100 {
                        self.log_line(format!(
                            "`intensity` 必须是 0..=100 的整数, 实际收到 {intensity}"
                        ));
                    } else if let Some(swing) = swing
                        && !(500..=1000).contains(&swing)
                    {
                        self.log_line(format!(
                            "`swingPermille` 必须是 500..=1000 的整数, 实际收到 {swing}"
                        ));
                    } else {
                        let request = DrumRequest {
                            style: style.to_owned(),
                            bars: u32::try_from(bars).unwrap_or(u32::MAX),
                            complexity: u8::try_from(complexity).unwrap_or(u8::MAX),
                            intensity: u8::try_from(intensity).unwrap_or(u8::MAX),
                            swing_permille: swing
                                .map(|value| u16::try_from(value).unwrap_or(u16::MAX)),
                            seed,
                            fill,
                        };
                        if let Err(error) = self.generate_drum_pattern(&request) {
                            self.log_line(error);
                        }
                    }
                }
            }
            "a11y" | "semantics" => {
                for line in self.semantic_lines() {
                    self.log_line(line);
                }
            }
            "info" | "clock" => {
                for line in self.project_info_lines() {
                    self.log_line(line);
                }
            }
            "device" => match rest {
                "" | "status" => self.log_line(self.device_status_line()),
                "on" => {
                    if let Err(error) = self.open_device() {
                        self.log_line(error);
                    }
                }
                "off" => match self.close_device() {
                    Ok(line) => self.log_line(line),
                    Err(error) => self.log_line(error),
                },
                other => self.log_line(format!("用法：:device [on|off|status]（收到 `{other}`）")),
            },
            "mix" => {
                let words: Vec<&str> = rest.split_whitespace().collect();
                match words.as_slice() {
                    ["reset", "volume"] => self.reset_mixer_param(MixerParam::Volume),
                    ["reset", "pan"] => self.reset_mixer_param(MixerParam::Pan),
                    _ => self.log_line("用法：:mix reset volume|pan".to_owned()),
                }
            }
            "macro" => {
                let words: Vec<&str> = rest.split_whitespace().collect();
                match words.as_slice() {
                    [index, value] => match (index.parse::<usize>(), value.parse::<f32>()) {
                        (Ok(index), Ok(value)) => self.set_macro(index, value),
                        _ => self.log_line(format!(
                            "用法：:macro <宏号 0起> <值 0.0..=1.0>（收到 `{rest}`）"
                        )),
                    },
                    _ => self.log_line("用法：:macro <宏号 0起> <值 0.0..=1.0>".to_owned()),
                }
            }
            "console" => self.command_console(rest),
            "ai" => self.command_ai(rest),
            "tool" => self.command_tool(rest),
            "undo" => {
                if let Some(steps) = self.parse_history_steps(rest, "undo") {
                    self.undo(steps);
                }
            }
            "redo" => {
                if let Some(steps) = self.parse_history_steps(rest, "redo") {
                    self.redo(steps);
                }
            }
            "history" => self.report_history_summary(),
            "autosave" => self.command_autosave(rest),
            "preset" => {
                let words: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
                match words.as_slice() {
                    ["list"] | [""] => self.preset_list(),
                    ["apply", id] => self.preset_apply(id.trim()),
                    ["save", name] => self.preset_save(name.trim()),
                    ["bypass", "on"] => self.preset_bypass(true),
                    ["bypass", "off"] => self.preset_bypass(false),
                    _ => self.log_line(
                        "用法：:preset list | :preset apply <id> | :preset save <名> | :preset bypass on|off"
                            .to_owned(),
                    ),
                }
            }
            "track" => {
                if rest == "delete" {
                    self.delete_selected_track();
                    return;
                }
                let parsed = match rest {
                    "midi" => Some((NewTrackKind::Midi, "MIDI")),
                    "audio" => Some((NewTrackKind::Audio, "音频")),
                    "aux" => Some((NewTrackKind::AuxReturn, "辅助")),
                    _ => None,
                };
                match parsed {
                    None => {
                        let usage = if rest.is_empty() {
                            "用法：:track [midi|audio|aux|delete]".to_owned()
                        } else {
                            format!("用法：:track [midi|audio|aux|delete]（收到 `{rest}`）")
                        };
                        self.log_line(usage);
                    }
                    Some((kind, label)) => self.create_track_from_kind(kind, label),
                }
            }
            "clip" => {
                if let Some(track_id) = self.selected_track_id() {
                    if let Some(track) = self.project.tracks.get(&track_id) {
                        match bridge::clip_create_ops_on(&self.project, Some(track)) {
                            Ok(mut ops) => {
                                let start_tick = u64::try_from(self.cursor_bar)
                                    .unwrap_or(u64::MAX)
                                    .saturating_mul(self.bar_ticks());
                                for op in &mut ops {
                                    if let Op::AddClipPlacement { placement, .. } = op {
                                        placement.start_tick = start_tick;
                                    }
                                }
                                self.commit_edit(
                                    "tui: create clip",
                                    ops,
                                    &format!("在第 {} 小节新建片段", self.cursor_bar + 1),
                                );
                            }
                            Err(reason) => self.log_line(format!("新建片段被拒绝：{reason}")),
                        }
                    } else {
                        self.log_line("选中的轨已不在工程里：先重新选一条轨".to_owned());
                    }
                } else {
                    self.log_line("先选中一条轨道，再 :clip".to_owned());
                }
            }
            "open" | "open!" => {
                if self.guard_recording("切换工程") {
                    return;
                }
                let force = verb == "open!";
                if rest.is_empty() {
                    self.log_line("用法：:open <path>".to_owned());
                } else if self.dirty && !force {
                    self.log_line(format!("有未保存修改：先 :w 保存，或 :open! {rest} 强开"));
                } else {
                    self.open_and_replace(Path::new(rest));
                }
            }
            "demo" | "demo!" => {
                if self.guard_recording("切换演示工程") {
                    return;
                }
                let force = verb == "demo!";
                if self.dirty && !force {
                    self.log_line("有未保存修改：先 :w 保存，或 :demo! 强开演示工程".to_owned());
                } else {
                    match Self::with_demo() {
                        Ok(next) => {
                            *self = next;
                        }
                        Err(error) => self.log_line(error),
                    }
                }
            }
            "sessions" | "sessions!" => {
                if self.guard_recording("会话列表操作") {
                    return;
                }
                let open = rest
                    .strip_prefix("open! ")
                    .map(|arg| (arg, true))
                    .or_else(|| rest.strip_prefix("open ").map(|arg| (arg, false)));
                let open_num = open.and_then(|(arg, open_bang)| {
                    arg.trim().parse::<usize>().ok().map(|n| (n, open_bang))
                });
                match open_num {
                    Some((n, open_bang)) => {
                        if n == 0 || n > self.session_search.len() {
                            self.log_line(format!(
                                "无效序号：{n}（先 :sessions 列出，再 :sessions open[!] <序号>）"
                            ));
                        } else {
                            let force = verb == "sessions!" || open_bang;
                            let path = self.session_search[n - 1].clone();
                            if self.dirty && !force {
                                self.log_line(format!(
                                    "有未保存修改：先 :w 保存，或 :sessions open! {n} 强开"
                                ));
                            } else {
                                self.open_and_replace(&path);
                            }
                        }
                    }
                    None => {
                        let settings = yeban_app::settings::load();
                        let candidates =
                            Self::filter_recent_sessions(&settings.recent_projects, rest);
                        self.session_search = candidates.clone();
                        for line in Self::session_list_lines(&candidates, rest) {
                            self.log_line(line);
                        }
                    }
                }
            }
            other => self.log_line(format!("未知命令：{other}")),
        }
    }
}

/// T-FIX-1020：Drop 是最后防线 —— 正常命令路径已由 `guard_recording` / `finish_active_record`
impl Drop for App {
    fn drop(&mut self) {
        if self.record.is_some() {
            let path = self.record_path.clone();
            eprintln!(
                "[yeban-tui] App dropped with an active recording; finalizing WAV: {}",
                path.display()
            );
            self.finish_active_record();
        }
    }
}

impl App {
    /// 切换控制台底部抽屉页签（再次选择当前页签则收起）。
    pub fn toggle_console_tab(&mut self, tab: ConsoleTab) {
        if self.console_tab == Some(tab) {
            self.console_tab = None;
            self.console_maximized = false;
            self.log_line(format!("已收起控制台（{}）", tab.label()));
        } else {
            self.console_tab = Some(tab);
            self.log_line(format!("控制台 → {}（:console off 收起）", tab.label()));
        }
    }

    /// `:console [mixer|rack|meters|ai|off|max]` 命令。
    fn command_console(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        if arg.is_empty() {
            let next = match self.console_tab {
                None => ConsoleTab::Mixer,
                Some(ConsoleTab::Mixer) => ConsoleTab::Rack,
                Some(ConsoleTab::Rack) => ConsoleTab::Meters,
                Some(ConsoleTab::Meters) => ConsoleTab::Ai,
                Some(ConsoleTab::Ai) => {
                    self.console_tab = None;
                    self.console_maximized = false;
                    self.log_line("控制台抽屉已收起".to_owned());
                    return;
                }
            };
            self.console_tab = Some(next);
            self.log_line(format!("控制台 → {}", next.label()));
            return;
        }
        match arg.as_str() {
            "off" | "close" | "hide" => {
                self.console_tab = None;
                self.console_maximized = false;
                self.log_line("控制台抽屉已收起".to_owned());
            }
            "max" | "maximize" => {
                if self.console_tab.is_none() {
                    self.console_tab = Some(ConsoleTab::Mixer);
                }
                self.console_maximized = !self.console_maximized;
                self.log_line(if self.console_maximized {
                    "控制台抽屉已最大化".to_owned()
                } else {
                    "控制台抽屉已恢复标准高度".to_owned()
                });
            }
            other => match ConsoleTab::parse(other) {
                Some(tab) => {
                    self.console_tab = Some(tab);
                    self.log_line(format!("控制台 → {}", tab.label()));
                }
                None => self.log_line("用法：:console [mixer|rack|meters|ai|max|off]".to_owned()),
            },
        }
    }

    /// `:tool [select|pencil|knife|velocity|eraser]` 命令。
    fn command_tool(&mut self, rest: &str) {
        let arg = rest.trim();
        if arg.is_empty() {
            self.log_line(format!(
                "当前工具：{}（可选：select | pencil | knife | velocity | eraser）",
                tool_label(self.active_tool)
            ));
            return;
        }
        match parse_tool(arg) {
            Some(tool) => {
                self.active_tool = tool;
                self.log_line(format!("当前工具 → {}", tool_label(tool)));
            }
            None => self.log_line(format!(
                "未知工具 `{arg}`；用法：:tool select|pencil|knife|velocity|eraser"
            )),
        }
    }

    /// `:ai [propose [风格]|accept|reject|next|prev|clear|audition main|proposal|status]` 命令。
    fn command_ai(&mut self, rest: &str) {
        let mut parts = rest.split_whitespace();
        let Some(sub) = parts.next() else {
            self.toggle_console_tab(ConsoleTab::Ai);
            return;
        };
        match sub.to_ascii_lowercase().as_str() {
            "propose" | "new" => {
                let style = parts.next().unwrap_or("pop_rock");
                self.propose_ai_drum_section(style);
            }
            "accept" | "apply" => self.accept_selected_ai_proposal(),
            "reject" | "drop" => {
                if let Some(removed) = self.ai_drawer.reject_selected() {
                    self.log_line(format!("已拒绝 AI 提案 #{}（{}）", removed.id, removed.title));
                } else {
                    self.log_line("当前没有可拒绝的 AI 提案".to_owned());
                }
            }
            "next" => {
                self.ai_drawer.select_next();
                if let Some(cur) = self.ai_drawer.current() {
                    self.log_line(format!("选中 AI 提案 #{}：{}", cur.id, cur.title));
                }
            }
            "prev" => {
                self.ai_drawer.select_prev();
                if let Some(cur) = self.ai_drawer.current() {
                    self.log_line(format!("选中 AI 提案 #{}：{}", cur.id, cur.title));
                }
            }
            "clear" => {
                let n = self.ai_drawer.clear();
                self.log_line(format!("已清空 {n} 条待审阅 AI 提案"));
            }
            "audition" => match parts.next().unwrap_or("").to_ascii_lowercase().as_str() {
                "main" | "a" => {
                    self.ai_drawer.audition = AuditionMode::Main;
                    self.log_line("A/B 盲听 → A:主线工程".to_owned());
                }
                "proposal" | "b" => {
                    if self.ai_drawer.proposals.is_empty() {
                        self.log_line("当前无提案可试听；先执行 :ai propose".to_owned());
                    } else {
                        self.ai_drawer.audition = AuditionMode::Proposal;
                        self.console_tab = Some(ConsoleTab::Ai);
                        self.log_line("A/B 盲听 → B:提案".to_owned());
                    }
                }
                _ => self.log_line("用法：:ai audition main|proposal".to_owned()),
            },
            "status" => {
                self.console_tab = Some(ConsoleTab::Ai);
                self.log_line(format!(
                    "AI 抽屉：{} 条待审阅提案 · 当前试听 {}",
                    self.ai_drawer.proposals.len(),
                    self.ai_drawer.audition.label()
                ));
            }
            _ => self.log_line(
                "用法：:ai [propose [风格]|accept|reject|next|prev|clear|audition main|proposal|status]"
                    .to_owned(),
            ),
        }
    }

    /// 生成一条真实可采纳的鼓机编曲 AI 提案并入队（采纳前不改动工程）。
    fn propose_ai_drum_section(&mut self, style: &str) {
        let preset = match yeban_theory::factory_drum_style(style) {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.log_line(format!(
                    "未知鼓机风格 `{style}`（可用：{}）",
                    yeban_theory::factory_drum_style_ids().join(", ")
                ));
                return;
            }
            Err(err) => {
                self.log_line(format!("读取风格 `{style}` 失败：{err}"));
                return;
            }
        };
        let params = yeban_theory::DrumGenParams {
            complexity: 50,
            intensity: 75,
            swing_permille: Some(preset.swing_permille),
            seed: self
                .project
                .rng_seed
                .wrapping_add(self.ai_drawer.proposals.len() as u64 + 1),
            bars: 4,
            fill: true,
        };
        let ops = match bridge::drum_gen_ops(&self.project, &preset, &params, None) {
            Ok(ops) => ops,
            Err(reason) => {
                self.log_line(format!("AI 提案生成失败：{reason}"));
                return;
            }
        };
        let note_count = ops
            .iter()
            .find_map(|op| match op {
                Op::AddClip { clip } => match &clip.content {
                    ClipContent::Midi { notes } => Some(notes.len()),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or(0);
        let id = self.ai_drawer.push(
            format!("鼓组段落 · {}", preset.name),
            format!("4 小节 · {note_count} 个音符 · 新建鼓轨"),
            ops,
        );
        self.console_tab = Some(ConsoleTab::Ai);
        self.log_line(format!(
            "已生成 AI 提案 #{id}（{}，{note_count} 音符）；:ai accept 采纳 / :ai reject 拒绝",
            preset.name
        ));
    }

    /// 采纳当前选中的 AI 提案，经 `UndoPort` 原子提交（可一键撤销）。
    pub fn accept_selected_ai_proposal(&mut self) {
        let Some(proposal) = self.ai_drawer.take_selected() else {
            self.log_line("当前没有可采纳的 AI 提案；先执行 :ai propose".to_owned());
            return;
        };
        let title = proposal.title.clone();
        self.commit_edit(
            &format!("tui: accept ai proposal #{}", proposal.id),
            proposal.ops,
            &format!("已采纳 AI 提案 #{}（{title}）", proposal.id),
        );
    }

    /// 播报 DAG 撤销/重做历史摘要（对齐 GUI `OpenTimeMachine` 与 `:history`）。
    fn report_history_summary(&mut self) {
        let display = self.port.display();
        let head = display
            .head
            .map_or_else(|| "初始根".to_owned(), |id| id.to_canonical_string());
        self.log_line(format!(
            "历史时光机：分支 {} · {} 次提交 / {} 分支 · 头 {head} · 可撤销 {} 步 · 可重做 {} 步（:undo [N] / :redo [N]，省略 N=1）",
            display.branch,
            display.commit_count,
            display.branch_count,
            display.undoable,
            display.undone
        ));
    }

    /// `:autosave [on|off|status|now]` 命令（关闭 A12 的 TUI 自动保存缺口）。
    fn command_autosave(&mut self, rest: &str) {
        match rest.trim().to_ascii_lowercase().as_str() {
            "on" => {
                self.autosave.enabled = true;
                self.log_line(
                    "已开启 TUI 自动保存（编辑后可用 :autosave now 立即落盘快照）".to_owned(),
                );
            }
            "off" => {
                self.autosave.enabled = false;
                self.log_line("已关闭 TUI 自动保存".to_owned());
            }
            "now" => {
                self.write_autosave_snapshot(true);
            }
            "" | "status" => {
                let last = self
                    .autosave
                    .last_path
                    .as_ref()
                    .map_or_else(|| "尚未落盘".to_owned(), |p| p.display().to_string());
                self.log_line(format!(
                    "自动保存：{} · 累计 {} 次 · 最近快照：{last}",
                    if self.autosave.enabled {
                        "开启"
                    } else {
                        "关闭"
                    },
                    self.autosave.count
                ));
            }
            _ => self.log_line("用法：:autosave [on|off|status|now]".to_owned()),
        }
    }

    fn autosave_target_path(&self) -> PathBuf {
        if let Some(path) = &self.project_path {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("project");
            let parent = path.parent().unwrap_or_else(|| Path::new("."));
            return parent.join(format!("{stem}.autosave.yeban"));
        }
        std::env::temp_dir().join(format!(
            "yeban-tui-{}.autosave.yeban",
            self.project.id.to_canonical_string()
        ))
    }

    fn write_autosave_snapshot(&mut self, verbose: bool) {
        let target = self.autosave_target_path();
        let prev_path = self.project_path.clone();
        let prev_dirty = self.dirty;
        match self.save_to_inner(&target, false) {
            Ok(_) => {
                self.project_path = prev_path;
                self.dirty = prev_dirty;
                self.autosave.last_path = Some(target.clone());
                self.autosave.count = self.autosave.count.saturating_add(1);
                if verbose {
                    self.log_line(format!(
                        "自动保存快照已落盘：{}（累计 {} 次）",
                        target.display(),
                        self.autosave.count
                    ));
                }
            }
            Err(err) => {
                if verbose {
                    self.log_line(format!("自动保存失败：{err}"));
                }
            }
        }
    }

    /// 为音频片段计算指定小节窗口的 Unicode 波形单元（MIDI 片段返回 `None`）。
    #[must_use]
    pub fn audio_clip_waveform_cell(
        &self,
        clip: &ClipPlacement,
        bar_start: u64,
        bar_end: u64,
        width: usize,
    ) -> Option<String> {
        let entry = self.project.clip_pool.get(&clip.clip_id)?;
        let ClipContent::Audio { asset, .. } = &entry.content else {
            return None;
        };
        let duration = clip.duration_ticks.max(1) as f32;
        let start_frac =
            (bar_start.saturating_sub(clip.start_tick) as f32 / duration).clamp(0.0, 1.0);
        let end_frac =
            (bar_end.saturating_sub(clip.start_tick) as f32 / duration).clamp(start_frac, 1.0);
        let raw_bytes = self.archive.as_ref().and_then(|a| {
            a.assets
                .iter()
                .find(|(h, _)| h == asset)
                .map(|(_, b)| b.as_slice())
        });
        Some(
            self.waveform_cache
                .render_slice_for(asset, raw_bytes, start_frac, end_frac, width)
                .unwrap_or_else(|| "∿".repeat(width)),
        )
    }
}
