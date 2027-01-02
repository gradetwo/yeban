//! **引擎音色源**：把 `yeban-engine` 的 `SynthEngine` 接成 [`AudioSource`]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use yeban_dsp::math::db_to_gain;
pub use yeban_engine::sfz_instrument::SfzBandlimitFinding;
use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzPlan};
use yeban_engine::snapshot::{EngineSnapshot, SnapshotError};
use yeban_engine::synth::{NoteSchedule, SynthEngine};
use yeban_model::{EntityId, LaneChainDef, YebanProjectV1};
use yeban_sfz::parser::ParseLimits;

use crate::automation::{CcProbe, centered_pan_gains};
use crate::inserts::{InsertChain, InsertRuntime};
use crate::render::{AudioSource, BlockContext, L1_BLOCK_SIZE, LaneKeyRoute, RenderError};

/// 引擎音源装配失败（快照投影 / `arm_from_snapshot`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineSourceError {
    message: String,
}

impl EngineSourceError {
    /// 造一条报文（本模块内部的装载/摊平失败用）。
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// 报文（给调用方拼进 `data.reason` / 错误文本）。
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for EngineSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EngineSourceError {}

impl From<SnapshotError> for EngineSourceError {
    fn from(error: SnapshotError) -> Self {
        Self {
            message: error.to_string(),
        }
    }
}

/// ⭐ `#274`：**控制侧交回的一条样本**（SFZ 的 `sample=` 原样字符串 ＋ 已解码 PCM）。
pub type ArmedSfzSample = (String, (Arc<Vec<f32>>, u16, f32));

/// ⭐ `#274`：一条轨的**武装输入**（provider 的返回值）。
#[derive(Clone, Debug, Default)]
pub struct ArmedSfzInput {
    /// 解析后的 SFZ 文件路径（本层按它读盘）。
    pub resolved_path: PathBuf,
    /// [`ArmedSfzSample`] 的列表（去重由引擎的 `prepare_with_samples` 做）。
    pub samples: Vec<ArmedSfzSample>,
    /// 预解析用的 SFZ 文本（内嵌腿）：`Some` ⇒ 引擎直接解析这份文本
    pub sfz_text: Option<String>,
    /// 可选 DFD 磁盘流式采样列表（仅预加载头部帧进内存，离线渲染大采样库时避免内存峰值膨胀）。
    pub dfd_samples: Vec<(String, InMemorySample)>,
}

impl ArmedSfzInput {
    /// 造一份输入。
    #[must_use]
    pub fn new(resolved_path: PathBuf, samples: Vec<ArmedSfzSample>) -> Self {
        Self {
            resolved_path,
            samples,
            sfz_text: None,
            dfd_samples: Vec::new(),
        }
    }

    /// 造一份带 SFZ 文本的输入（内嵌腿）：引擎解析这份文本，不读 `resolved_path`。
    #[must_use]
    pub fn with_sfz_text(mut self, text: String) -> Self {
        self.sfz_text = Some(text);
        self
    }

    /// 附加 DFD 磁盘流式采样列表（供离线渲染大体积 WAV SFZ 库复用 DFD 流式读取）。
    #[must_use]
    pub fn with_dfd_samples(mut self, dfd_samples: Vec<(String, InMemorySample)>) -> Self {
        self.dfd_samples = dfd_samples;
        self
    }

    /// 自动探测磁盘上的大体积 WAV / AIFF 采样并构造 DFD 预加载输入（小于阈值的仍由常规路径加载）。
    #[must_use]
    pub fn probe_disk_wav_dfd(
        sfz_dir: &Path,
        sample_rel_paths: &[String],
    ) -> Vec<(String, InMemorySample)> {
        let mut out = Vec::new();
        for rel in sample_rel_paths {
            let full = sfz_dir.join(rel);
            if let Ok(Some(desc)) = yeban_engine::dfd::DfdSampleDesc::probe_audio(
                &full,
                yeban_engine::dfd::DEFAULT_DFD_PRELOAD_FRAMES,
            ) && desc.total_frames() > yeban_engine::dfd::DEFAULT_DFD_THRESHOLD_FRAMES
                && let Ok(head) = desc.read_preload_head()
            {
                let channels = desc.channels();
                let sample_hz = desc.sample_rate() as f32;
                out.push((
                    rel.clone(),
                    InMemorySample {
                        pcm: Arc::from(head),
                        channels,
                        sample_hz,
                        loop_points: None,
                        dfd: Some(Arc::new(desc)),
                    },
                ));
            }
        }
        out
    }

    /// 空输入（provider 失败时的占位：调用方随后会用自己捕获的错误**响亮失败**，
    #[must_use]
    pub fn empty(resolved_path: impl Into<PathBuf>) -> Self {
        Self {
            resolved_path: resolved_path.into(),
            samples: Vec::new(),
            sfz_text: None,
            dfd_samples: Vec::new(),
        }
    }
}

/// ⭐ `#274`：武装之后的**逐轨读数**（来自引擎摊平表本身，⛔ 不是另算一遍）。
#[derive(Clone, Debug, PartialEq)]
pub struct ArmedSfzSummary {
    /// 模型里登记的路径（**逐字**，⛔ 未解析）。
    pub sfz_path: String,
    /// 实际读的那份文件（provider 解析的路径）。
    pub resolved_path: PathBuf,
    /// 摊平后的区域数。
    pub regions: usize,
    /// materialize 的**去重**样本数（＝提供表里真的解码成功的那几份）。
    pub samples: usize,
    /// 不产生采样输出的区域数（缺样本 ＋ 内建静音，引擎口径）。
    pub silent_regions: usize,
    /// 缺样本的路径（升序去重；`silent_regions` 里除内建静音以外的那一半）。
    pub missing_samples: Vec<String>,
    /// 本轨未显式声明 `amp_veltrack`、应用了默认力度灵敏度的 region 数量。
    pub veltrack_default_applied_regions: usize,
    /// 本轨已调度音符在向上移调带限下被钳位/近静音的诊断读数。
    pub bandlimit_findings: Vec<SfzBandlimitFinding>,
}

/// 一次工程快照 ＋ 逐轨引擎源的工厂。
pub struct EngineTimbre {
    snapshot: Arc<EngineSnapshot>,
    /// ⭐ `#274`：已武装的 SFZ 轨读数（键 = 轨）。空 = 这次快照没有摊平任何 SFZ
    armed: BTreeMap<EntityId, ArmedSfzSummary>,
}

impl EngineTimbre {
    /// 从工程投影一份快照（`revision = 1`，与 CLI 的离线装配同口径）。
    pub fn from_project(project: &YebanProjectV1) -> Result<Self, EngineSourceError> {
        Ok(Self {
            snapshot: Arc::new(EngineSnapshot::from_project_with_tempo(
                project,
                1,
                &project.tempo(),
            )?),
            armed: BTreeMap::new(),
        })
    }

    /// ⭐ `#274`：**武装入口** —— 按离线口径（无 8192 单轨上限）并对齐 `engine_hz` 投影快照，
    /// 再把 `sfz_pending()` 里每条轨的样本摊平（修复 `ISS-MXVVIP90-2384C5` 与 `ISS-MXW0JY6A-7041F7`）。
    pub fn from_project_armed<F>(
        project: &YebanProjectV1,
        engine_hz: f32,
        provider: F,
    ) -> Result<Self, EngineSourceError>
    where
        F: FnMut(EntityId, &str) -> ArmedSfzInput,
    {
        let target_hz = engine_hz.round() as u32;
        let effective_project: std::borrow::Cow<'_, YebanProjectV1> =
            if project.audio_config.sample_rate.hz() != target_hz {
                if let Ok(sr) = yeban_model::SampleRate::from_hz(target_hz) {
                    let mut cloned = project.clone();
                    cloned.audio_config.sample_rate = sr;
                    std::borrow::Cow::Owned(cloned)
                } else {
                    std::borrow::Cow::Borrowed(project)
                }
            } else {
                std::borrow::Cow::Borrowed(project)
            };
        let snapshot = EngineSnapshot::from_project_offline_with_tempo(
            effective_project.as_ref(),
            1,
            &effective_project.tempo(),
        )?;
        Self::from_snapshot_armed_with_veltrack(
            snapshot,
            engine_hz,
            effective_project.sfz_default_amp_veltrack(),
            provider,
        )
    }

    /// 离线音符调度被安全上限丢弃的条数（正常为 0，`ISS-MXVVIP90-2384C5`）。
    #[must_use]
    pub fn note_schedule_drops(&self) -> u64 {
        self.snapshot.note_schedule_drops()
    }

    /// 与 [`Self::from_project_armed`] 相同，但快照由调用方给（已有快照时省一次投影）。
    pub fn from_snapshot_armed<F>(
        snapshot: EngineSnapshot,
        engine_hz: f32,
        provider: F,
    ) -> Result<Self, EngineSourceError>
    where
        F: FnMut(EntityId, &str) -> ArmedSfzInput,
    {
        Self::from_snapshot_armed_with_veltrack(snapshot, engine_hz, None, provider)
    }

    /// 与 [`Self::from_snapshot_armed`] 相同，另支持覆盖 SFZ 默认 `amp_veltrack`（REQ-04）。
    pub fn from_snapshot_armed_with_veltrack<F>(
        snapshot: EngineSnapshot,
        engine_hz: f32,
        default_amp_veltrack: Option<f32>,
        mut provider: F,
    ) -> Result<Self, EngineSourceError>
    where
        F: FnMut(EntityId, &str) -> ArmedSfzInput,
    {
        let pending: Vec<(EntityId, String, Option<i32>)> = snapshot
            .sfz_pending()
            .iter()
            .map(|(track, entry)| (*track, entry.path().to_owned(), entry.octave_override()))
            .collect();
        let mut snapshot = snapshot;
        let mut armed: BTreeMap<EntityId, ArmedSfzSummary> = BTreeMap::new();
        for (track, raw_path, octave_override) in pending {
            let input = provider(track, &raw_path);
            let mut instrument = match input.sfz_text {
                Some(text) => {
                    let display = input.resolved_path.display().to_string();
                    SfzInstrument::load(text, &ParseLimits::default()).map_err(|error| {
                        EngineSourceError::new(format!("SFZ 文本非法 ({display}): {error}"))
                    })?
                }
                None => load_sfz_instrument(&input.resolved_path)?,
            };
            if octave_override.is_some() {
                instrument
                    .adapt_notation(&|_| None, octave_override)
                    .map_err(|error| {
                        EngineSourceError::new(format!(
                            "SFZ notation adaptation failed for {}: {error}",
                            input.resolved_path.display()
                        ))
                    })?;
            }
            let veltrack_default_applied_regions = match default_amp_veltrack {
                Some(veltrack) => instrument.apply_default_amp_veltrack(veltrack),
                None => instrument.default_amp_veltrack_applied_regions(),
            };
            let mut provided: Vec<(String, InMemorySample)> = input
                .samples
                .into_iter()
                .map(|(path, (pcm, channels, sample_hz))| {
                    (
                        path,
                        InMemorySample {
                            pcm,
                            channels,
                            sample_hz,
                            loop_points: None,
                            dfd: None,
                        },
                    )
                })
                .collect();
            provided.extend(input.dfd_samples);
            // 自动接管：若 SFZ 引用了磁盘上的大体积 WAV/AIFF 且尚未由调用方显式提供，按阈值自动启用 DFD 预载。
            if let Some(sfz_dir) = input.resolved_path.parent()
                && let Ok(referenced) = instrument.referenced_sample_paths()
            {
                let mut seen: std::collections::BTreeSet<String> =
                    provided.iter().map(|(name, _)| name.clone()).collect();
                let mut auto_candidates: Vec<String> = Vec::new();
                for rel in referenced {
                    if !rel.is_empty() && seen.insert(rel.clone()) {
                        auto_candidates.push(rel);
                    }
                }
                if !auto_candidates.is_empty() {
                    provided.extend(ArmedSfzInput::probe_disk_wav_dfd(sfz_dir, &auto_candidates));
                }
            }
            let plan = SfzPlan::prepare_with_samples(&instrument, &provided, engine_hz).map_err(
                |error| {
                    EngineSourceError::new(format!(
                        "SFZ 摊平失败 ({}): {error}",
                        input.resolved_path.display()
                    ))
                },
            )?;
            let prepared = plan.prepared();
            let scheduled: Vec<(u8, u8)> =
                snapshot
                    .schedules()
                    .get(&track)
                    .map_or_else(Vec::new, |schedule| {
                        schedule
                            .notes()
                            .iter()
                            .map(|note| (note.pitch(), note.velocity()))
                            .collect()
                    });
            let bandlimit_findings = prepared.bandlimit_findings(&scheduled);
            armed.insert(
                track,
                ArmedSfzSummary {
                    sfz_path: raw_path,
                    resolved_path: input.resolved_path,
                    regions: prepared.region_count(),
                    samples: prepared.sample_count(),
                    silent_regions: prepared.silent_region_count(),
                    missing_samples: prepared.missing_sample_paths().to_vec(),
                    veltrack_default_applied_regions,
                    bandlimit_findings,
                },
            );
            snapshot = snapshot.with_sfz(track, plan);
        }
        Ok(Self {
            snapshot: Arc::new(snapshot),
            armed,
        })
    }

    /// 直接包一份快照（app 的导出 / 录音路径已有快照时用它）。
    #[must_use]
    pub fn from_snapshot(snapshot: Arc<EngineSnapshot>) -> Self {
        Self {
            snapshot,
            armed: BTreeMap::new(),
        }
    }

    /// ⭐ `#274`：该轨的武装读数（`None` = 这次快照没给它摊平 SFZ）。
    #[must_use]
    pub fn armed_sfz(&self, track: EntityId) -> Option<&ArmedSfzSummary> {
        self.armed.get(&track)
    }

    /// 快照的采样率（Hz）—— 源的构造与音频配置必须用**同一份**快照的值。
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.snapshot.sample_rate()
    }

    /// 该轨在快照里的**已排程音符数**（0 = 该轨没有可发声的 MIDI 内容）。
    #[must_use]
    pub fn scheduled_notes(&self, track: EntityId) -> usize {
        self.snapshot
            .schedules()
            .get(&track)
            .map_or(0, NoteSchedule::len)
    }

    /// 该轨的 SFZ 是否含 CC 触发区域（`on_loccN`/`on_hiccN`，T-FIX-2021099）：
    /// 这类轨即使没有排程音符也必须装配引擎源，否则 MidiCc 泳道跨门
    /// 触发无处落地、静默无声。
    #[must_use]
    pub fn has_cc_trigger_regions(&self, track: EntityId) -> bool {
        self.snapshot.sfz().get(&track).is_some_and(|plan| {
            plan.prepared()
                .regions()
                .iter()
                .any(|region| !region.cc_trigger_gates().is_empty())
        })
    }

    /// 该轨的调度表克隆（ADR-0069：插件源与引擎源读**同一份**快照投影，
    #[must_use]
    pub fn schedule(&self, track: EntityId) -> Option<NoteSchedule> {
        self.snapshot.schedules().get(&track).cloned()
    }

    /// 为一条轨道武装一个引擎源。
    pub fn track_source(&self, track: EntityId) -> Result<EngineTrackSource, EngineSourceError> {
        EngineTrackSource::new(Arc::clone(&self.snapshot), track)
    }

    /// ⭐ 逐件渲染（逐件处理线期 3）：为一条带 `lane_chains` 的轨道武装
    pub fn lane_track_source(
        &self,
        track: EntityId,
        chains: &[LaneChainDef],
        bpm: f64,
    ) -> Result<LaneSplitSource, EngineSourceError> {
        LaneSplitSource::new(Arc::clone(&self.snapshot), track, chains, bpm)
    }
}

/// 控制侧**读盘 ＋ 解析**一份 SFZ（⭐ `#274`；与 CLI 的
fn load_sfz_instrument(path: &Path) -> Result<SfzInstrument, EngineSourceError> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        EngineSourceError::new(format!("读 SFZ 文件失败 ({}): {error}", path.display()))
    })?;
    let limits = ParseLimits::default();
    let base_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = path.file_name().and_then(|name| name.to_str());
    match entry {
        Some(entry) if !entry.is_empty() => {
            SfzInstrument::load_with_includes(text, base_dir, entry, &limits)
        }
        _ => SfzInstrument::load(text, &limits),
    }
    .map_err(|error| EngineSourceError::new(format!("SFZ 文本非法 ({}): {error}", path.display())))
}

/// **引擎乐器音源**：每条轨道一个 [`SynthEngine`]，用**单轨武装**
pub struct EngineTrackSource {
    /// 已武装的合成器（本源独占）。
    engine: Box<SynthEngine>,
    /// 本源负责的轨道。
    track: EntityId,
    /// 该轨的调度表（来自同一份快照；`None` ⇒ 该轨静音，与 `render_track` 的文档一致）。
    schedule: Option<NoteSchedule>,
    /// ⭐ **武装用的那份快照**（`#79`）：`render_block` 从它**借用**该轨的 SFZ 摊平表
    snapshot: Arc<EngineSnapshot>,
    /// 单声道暂存（`render_track` 输出"声相之前"的单声道）。
    mono: Vec<f32>,
    /// ⭐ **轨声相**（`(左, 右)`；默认 **`(1.0, 1.0)`＝居中**，`#251`）。
    pan: (f32, f32),
    /// ⭐ `#341`：本轨的 **MIDI CC 探针**（`MidiCc` 泳道 ⇒ 逐块 `[u8; 128]`）。
    cc: Option<CcProbe>,
    /// 本轨的内置乐器 `DeviceParam` 逐块求值器（`cutoff_hz`/`resonance`/`drive`）。
    instrument_auto: Option<crate::automation::InstrumentParamProbe>,
    /// ⭐ T-FIX-2006224：上一块的 128 项 CC 表，用于检出**跨入** `on_loccN`/`on_hiccN`
    prev_cc: Option<[u8; 128]>,
    /// 上一块下发给内置民族乐器（`yeban-folk`）的活跃 CC 缓存（仅跟踪存在泳道的控制器，
    /// 避免把未自动化的 CC11/CC2/CC74 用 0 覆写）。
    prev_folk_cc: [Option<u8>; 128],
    /// ⭐ `#274`：**声部窃取**读数（引擎 SFZ 声部池 16 槽，池满 ⇒ 窃取最老的声部）。
    steals: Arc<AtomicU64>,
    /// ⭐ **跨起点音符的追补预滚起点**（区间渲染修复）：`seek_to` 检出有音符
    chase_from: Option<u64>,
    /// 本轨是否在快照中挂载了 SFZ 摊平表（构造期缓存，避免非 SFZ 轨每 128 帧反复查 BTreeMap）。
    has_sfz: bool,
}

impl EngineTrackSource {
    /// 从快照武装一个轨道源。
    pub fn new(snapshot: Arc<EngineSnapshot>, track: EntityId) -> Result<Self, EngineSourceError> {
        let mut engine = Box::new(SynthEngine::with_track_and_group_slots(
            snapshot.sample_rate(),
            1,
            0,
        ));
        engine.enable_offline_sfz_overflow();
        engine.arm_track_from_snapshot(&snapshot, track)?;
        let has_sfz = snapshot.sfz().contains_key(&track);
        Ok(Self {
            engine,
            track,
            schedule: snapshot.schedules().get(&track).cloned(),
            snapshot,
            mono: vec![0.0; L1_BLOCK_SIZE],
            pan: (1.0, 1.0),
            cc: None,
            instrument_auto: None,
            prev_cc: Some([0u8; 128]),
            prev_folk_cc: [None; 128],
            steals: Arc::new(AtomicU64::new(0)),
            chase_from: None,
            has_sfz,
        })
    }

    /// ⭐ 写入**轨声相**（`(左, 右)`；构造期一次，`#251`）。
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// ⭐ `#341`：把本轨的 `MidiCc` 泳道接成**离线 CC 探针**。
    #[must_use]
    pub fn with_cc(mut self, project: &YebanProjectV1) -> Self {
        let sample_rate = self.snapshot.sample_rate();
        let mut probe = CcProbe::new(project, self.track, sample_rate);
        if let Some(plan) = self.snapshot.sfz().get(&self.track) {
            probe = probe.with_seeds(*plan.prepared().cc_seeds());
        }
        self.cc = (!probe.is_empty()).then_some(probe);
        self
    }

    /// 把本轨的内置乐器 `DeviceParam` 泳道（`cutoff_hz`/`resonance`/`drive`）接成逐块求值器。
    #[must_use]
    pub fn with_instrument_automation(mut self, project: &YebanProjectV1) -> Self {
        let probe = crate::automation::InstrumentParamProbe::new(
            project,
            self.track,
            self.snapshot.sample_rate(),
        );
        self.instrument_auto = (!probe.is_empty()).then_some(probe);
        self
    }

    /// ⭐ 逐件渲染（期 3）：把本源的调度表换成调用方给的**过滤副本**。
    #[must_use]
    pub fn with_schedule(mut self, schedule: Option<NoteSchedule>) -> Self {
        self.schedule = schedule;
        self
    }

    /// 被 CC 自动化的控制器个数（读数用；没接 `with_cc` 恒 `0`）。
    #[must_use]
    pub fn cc_controllers(&self) -> usize {
        self.cc.as_ref().map_or(0, CcProbe::controllers)
    }

    /// 本源负责的轨道 ID。
    #[must_use]
    pub const fn track(&self) -> EntityId {
        self.track
    }

    /// 从快照投影来的**已排程音符数**（`sources[].notes` 的唯一来源）。
    #[must_use]
    pub fn scheduled_notes(&self) -> usize {
        self.schedule.as_ref().map_or(0, NoteSchedule::len)
    }

    /// 本源那台引擎的**轨道槽数**（构造期定死）。
    #[must_use]
    pub fn track_slots(&self) -> usize {
        self.engine.track_slots()
    }

    /// 本源的调度表（加法访问器，无行为变化；供 MCP 插件源构造时复用——
    #[must_use]
    pub fn schedule(&self) -> Option<&NoteSchedule> {
        self.schedule.as_ref()
    }

    /// 引擎当前播放头（绝对帧）。判据用它证明"每块恰好推进一次"。
    #[must_use]
    pub fn position(&self) -> u64 {
        self.engine.position()
    }

    /// 引擎累计触发音符数（判据读数；⛔ 不参与音频）。
    #[must_use]
    pub fn notes_triggered(&self) -> u64 {
        self.engine.notes_triggered()
    }

    /// ⭐ `#274`：**声部窃取**计数的句柄（渲染结束后读；见字段文档）。
    #[must_use]
    pub fn steal_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.steals)
    }
}

impl AudioSource for EngineTrackSource {
    /// ⭐ 定位语义（第五份报告 B-1 的冷启动定位 + 本次修复的跨点追补）。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.prev_cc = Some([0u8; 128]);
        self.prev_folk_cc = [None; 128];
        if let Some(auto) = self.instrument_auto.as_mut() {
            auto.reset_cache();
        }
        let chase_from = self.schedule.as_ref().and_then(|schedule| {
            schedule
                .notes()
                .iter()
                .filter(|note| note.start_sample() < frame && note.end_sample() > frame)
                .map(|note| note.start_sample())
                .min()
        });
        if let Some(from) = chase_from {
            self.chase_from = Some(from);
            return Ok(());
        }
        self.engine.seek(frame);
        if let Some(schedule) = &self.schedule {
            let kept: Vec<yeban_engine::synth::ScheduledNote> = schedule
                .notes()
                .iter()
                .copied()
                .filter(|note| note.start_sample() >= frame)
                .collect();
            if kept.len() != schedule.notes().len() {
                self.schedule = Some(
                    NoteSchedule::from_sorted(kept)
                        .with_track_gain(schedule.track_gain())
                        .with_tune_cents(schedule.tune_cents())
                        .with_pitch_shapes(schedule.pitch_shapes().to_vec()),
                );
            }
        }
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if let Some(from) = self.chase_from.take() {
            if from < context.first_frame {
                self.engine.seek(from);
                let channels = context.channels.max(1);
                let mut scratch = vec![0.0_f32; 128 * channels];
                let mut position = from;
                while position < context.first_frame {
                    let frames =
                        usize::try_from((context.first_frame - position).min(128)).unwrap_or(128);
                    let block = BlockContext {
                        block_index: 0,
                        first_frame: position,
                        frames,
                        channels: context.channels,
                        sample_rate: context.sample_rate,
                        seed: context.seed,
                        bpm: context.bpm,
                    };
                    self.render_block(block, &mut scratch[..frames * channels])?;
                    position += frames as u64;
                }
            } else {
                self.engine.seek(context.first_frame);
            }
        }
        if context.first_frame != self.engine.position() {
            return Err(RenderError::Source {
                node: self.track,
                message: format!(
                    "引擎音源的推进契约被违反: `first_frame` = {}，引擎播放头 = {} \
                     （调用方必须从第 0 帧起按连续升序的块渲染，每块恰好一次）",
                    context.first_frame,
                    self.engine.position()
                ),
            });
        }
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        if self.mono.len() < frames {
            self.mono.resize(frames, 0.0);
        }
        let sfz = if self.has_sfz {
            self.snapshot
                .sfz()
                .get(&self.track)
                .map(yeban_engine::sfz_instrument::SfzPlan::prepared)
        } else {
            None
        };
        if let Some(auto) = self.instrument_auto.as_mut() {
            let track = self.track;
            let engine = &mut self.engine;
            auto.apply_changes_at(context.first_frame, |name, value| {
                engine.set_track_tone_param(track, name, value);
            });
        }
        let source_panned = channels == 2
            && sfz.is_some_and(|plan| {
                plan.regions_with_pan() > 0
                    || plan.regions_with_cc_pan() > 0
                    || plan.has_multichannel_samples()
                    || plan.has_effect_buses()
            });
        // 非 SFZ 轨（folk / modal / PolySynth）带 CC 泳道时按 32 帧（@48kHz ≈ 0.67 ms）
        // 子块求值并下发 CC，消除 128 帧大块阶梯感并保证同 tick CC 先于音符生效。
        if sfz.is_none() && self.cc.is_some() {
            const CC_SUB_CHUNK: usize = 32;
            let mut done = 0usize;
            while done < frames {
                let count = (frames - done).min(CC_SUB_CHUNK);
                let sub_eval_frame = context
                    .first_frame
                    .saturating_add((done + count.saturating_sub(1)) as u64);
                let sub_table = self.cc.as_mut().and_then(|cc| cc.table_at(sub_eval_frame));
                if let Some(table) = sub_table
                    && let Some(cc_probe) = self.cc.as_ref()
                {
                    self.prev_cc = Some(table);
                    for controller in cc_probe.active_controllers() {
                        let new = table[usize::from(controller)];
                        let cached = &mut self.prev_folk_cc[usize::from(controller)];
                        if *cached != Some(new) {
                            *cached = Some(new);
                            let _ = self.engine.set_track_cc(
                                self.track,
                                controller,
                                f32::from(new),
                                None,
                            );
                        }
                    }
                    let probe =
                        |controller: u8| table.get(usize::from(controller)).copied().unwrap_or(0);
                    self.engine.render_track_with_cc(
                        self.track,
                        self.schedule.as_ref(),
                        None,
                        &mut self.mono[done..done + count],
                        Some(&probe),
                    );
                } else {
                    self.prev_cc = None;
                    self.prev_folk_cc = [None; 128];
                    self.engine.render_track(
                        self.track,
                        self.schedule.as_ref(),
                        None,
                        &mut self.mono[done..done + count],
                    );
                }
                self.engine.advance(count);
                done += count;
            }
        } else {
            let cc_table = self
                .cc
                .as_mut()
                .and_then(|cc| cc.table_at(context.first_frame));
            if let Some(table) = cc_table {
                let prev = self.prev_cc.replace(table);
                if let Some(prev) = prev
                    && let Some(plan) = sfz
                {
                    let probe =
                        |controller: u8| table.get(usize::from(controller)).copied().unwrap_or(0);
                    for controller in 0..128u8 {
                        let old = prev[usize::from(controller)];
                        let new = table[usize::from(controller)];
                        if old != new {
                            self.engine.trigger_cc(
                                self.track,
                                plan,
                                controller,
                                old,
                                new,
                                Some(&probe),
                                true,
                            );
                        }
                    }
                }
            } else {
                self.prev_cc = None;
                self.prev_folk_cc = [None; 128];
            }
            if source_panned {
                const CHUNK: usize = 128;
                let mut done = 0usize;
                while done < frames {
                    let count = (frames - done).min(CHUNK);
                    let mut left = [0.0f32; CHUNK];
                    let mut right = [0.0f32; CHUNK];
                    match cc_table {
                        Some(table) => {
                            let probe = |controller: u8| {
                                table.get(usize::from(controller)).copied().unwrap_or(0)
                            };
                            self.engine.render_track_stereo_with_cc(
                                self.track,
                                self.schedule.as_ref(),
                                sfz,
                                &mut left[..count],
                                &mut right[..count],
                                Some(&probe),
                            );
                        }
                        None => self.engine.render_track_stereo(
                            self.track,
                            self.schedule.as_ref(),
                            sfz,
                            &mut left[..count],
                            &mut right[..count],
                        ),
                    }
                    let (gain_l, gain_r) = self.pan;
                    for index in 0..count {
                        let base = (done + index) * channels;
                        out[base] = left[index] * gain_l;
                        out[base + 1] = right[index] * gain_r;
                    }
                    done += count;
                }
            } else {
                match cc_table {
                    Some(table) => {
                        let probe = |controller: u8| {
                            table.get(usize::from(controller)).copied().unwrap_or(0)
                        };
                        self.engine.render_track_with_cc(
                            self.track,
                            self.schedule.as_ref(),
                            sfz,
                            &mut self.mono[..frames],
                            Some(&probe),
                        );
                    }
                    None => self.engine.render_track(
                        self.track,
                        self.schedule.as_ref(),
                        sfz,
                        &mut self.mono[..frames],
                    ),
                }
            }
            self.engine.advance(frames);
        }
        if self.has_sfz {
            self.steals
                .store(self.engine.sfz_voice_steals(), Ordering::Relaxed);
        }
        if !source_panned {
            let (gain_l, gain_r) = self.pan;
            let written = frames * channels;
            if channels == 2 {
                let dst = &mut out[..written];
                if gain_l == 1.0 && gain_r == 1.0 {
                    for (pair, &value) in dst
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(&self.mono[..frames])
                    {
                        pair[0] = value;
                        pair[1] = value;
                    }
                } else {
                    for (pair, &value) in dst
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(&self.mono[..frames])
                    {
                        pair[0] = value * gain_l;
                        pair[1] = value * gain_r;
                    }
                }
                if out.len() > written {
                    out[written..].fill(0.0);
                }
            } else {
                out.fill(0.0);
                for (index, &value) in self.mono[..frames].iter().enumerate() {
                    let base = index * channels;
                    if gain_l == 1.0 && gain_r == 1.0 {
                        for channel in 0..channels {
                            out[base + channel] = value;
                        }
                    } else {
                        out[base] = value * gain_l;
                        if channels > 1 {
                            out[base + 1] = value * gain_r;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// 按音高谓词过滤一张调度表（逐件渲染期 3 的切分核）。
fn filter_schedule(schedule: &NoteSchedule, keep: impl Fn(u8) -> bool) -> NoteSchedule {
    let kept: Vec<yeban_engine::synth::ScheduledNote> = schedule
        .notes()
        .iter()
        .copied()
        .filter(|note| keep(note.pitch()))
        .collect();
    NoteSchedule::from_sorted(kept)
        .with_track_gain(schedule.track_gain())
        .with_tune_cents(schedule.tune_cents())
        .with_pitch_shapes(schedule.pitch_shapes().to_vec())
}

/// 组声相的增益换算：与 MCP 轨声相**同一条**等功率（−3 dB）曲线
fn lane_pan_gains(pan: f32) -> (f32, f32) {
    centered_pan_gains(pan, |position| {
        let clamped = position.clamp(-1.0, 1.0);
        let angle = (clamped + 1.0) * core::f32::consts::FRAC_PI_4;
        (libm::cosf(angle), libm::sinf(angle))
    })
}

/// ⭐ **choke 双保险**（逐件渲染期 3）：SFZ 独占组不得被 lane 分组拆开。
fn check_choke_groups_not_split(
    prepared: &PreparedSfz,
    chains: &[LaneChainDef],
    track: EntityId,
) -> Result<(), EngineSourceError> {
    let assignment = |key: u8| chains.iter().position(|chain| chain.keys.contains(&key));
    let keys_of = |mask: [u64; 2]| -> Vec<u8> {
        let mut keys = Vec::new();
        for (word, bits) in mask.iter().enumerate() {
            for bit in 0..64 {
                if bits & (1u64 << bit) != 0 {
                    keys.push(u8::try_from(word * 64 + bit).unwrap_or(u8::MAX));
                }
            }
        }
        keys
    };
    for region in prepared.regions() {
        let off_by = region.off_by();
        if off_by == 0 {
            continue;
        }
        let trigger_keys = keys_of(region.key_mask());
        let mut victim_keys: Vec<u8> = Vec::new();
        for victim in prepared.regions() {
            if victim.group() == off_by {
                victim_keys.extend(keys_of(victim.key_mask()));
            }
        }
        if trigger_keys.is_empty() || victim_keys.is_empty() {
            continue;
        }
        for &trigger_key in &trigger_keys {
            for &victim_key in &victim_keys {
                if assignment(trigger_key) != assignment(victim_key) {
                    return Err(EngineSourceError::new(format!(
                        "逐件分组拆开了 SFZ 独占组: 轨道 {} 的区域以 off_by={off_by} 关断 \
                         group={off_by}，但触发键 {trigger_key} 与受害键 {victim_key} \
                         落在不同的 lane 分区（choke 会失效）；请把同一独占组的键放进同一条 lane 链",
                        track.to_canonical_string()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// 把 SFZ 独占组里**尚未挂链**的键并入该组唯一已挂链的分区。
fn adopt_unchained_choke_keys(
    prepared: &PreparedSfz,
    chains: &[LaneChainDef],
) -> Vec<LaneChainDef> {
    let mut effective = chains.to_vec();
    let mask_keys = |mask: [u64; 2]| -> Vec<u8> {
        let mut keys = Vec::new();
        for (word, bits) in mask.iter().enumerate() {
            for bit in 0..64 {
                if bits & (1u64 << bit) != 0 {
                    keys.push(u8::try_from(word * 64 + bit).unwrap_or(u8::MAX));
                }
            }
        }
        keys
    };
    for region in prepared.regions() {
        let off_by = region.off_by();
        if off_by == 0 {
            continue;
        }
        let mut group_keys = mask_keys(region.key_mask());
        for victim in prepared.regions() {
            if victim.group() == off_by {
                group_keys.extend(mask_keys(victim.key_mask()));
            }
        }
        group_keys.sort_unstable();
        group_keys.dedup();
        let mut owners: Vec<usize> = group_keys
            .iter()
            .filter_map(|key| effective.iter().position(|chain| chain.keys.contains(key)))
            .collect();
        owners.sort_unstable();
        owners.dedup();
        if owners.len() != 1 {
            continue;
        }
        let destination = owners[0];
        for key in group_keys {
            if !effective[destination].keys.contains(&key) {
                effective[destination].keys.push(key);
            }
        }
        effective[destination].keys.sort_unstable();
    }
    effective
}

/// 逐件并行 lane 延迟对齐环缓冲（`ADR-0078` D5）：把较短 lane 延时 `max_lane - own_lane` 帧。
struct LaneDelayLine {
    delay_frames: usize,
    channels: usize,
    buf: Vec<f32>,
    write: usize,
}

impl LaneDelayLine {
    fn new(delay_frames: usize) -> Self {
        Self {
            delay_frames,
            channels: 0,
            buf: Vec::new(),
            write: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    fn process(&mut self, data: &mut [f32], channels: usize) {
        if self.delay_frames == 0 || channels == 0 {
            return;
        }
        let frames = data.len() / channels;
        if frames == 0 {
            return;
        }
        let needed = self.delay_frames * channels;
        if self.channels != channels || self.buf.len() != needed {
            self.channels = channels;
            self.buf.clear();
            self.buf.resize(needed, 0.0);
            self.write = 0;
        }
        for frame in 0..frames {
            let base = frame * channels;
            let ring_base = self.write * channels;
            for ch in 0..channels {
                std::mem::swap(&mut data[base + ch], &mut self.buf[ring_base + ch]);
            }
            self.write += 1;
            if self.write == self.delay_frames {
                self.write = 0;
            }
        }
    }
}

/// [`LaneSplitSource`] 的一个 lane 组：过滤调度表的引擎源 ＋ 本组链的
struct LaneGroup {
    /// 本组覆盖的 GM 键。
    keys: Vec<u8>,
    /// 本组的引擎源（调度表只含本组键的音符；声相恒 `(1.0, 1.0)`，
    source: EngineTrackSource,
    /// 本组插入链运行态（由 `InsertChain::from_devices` 投影构造，
    runtime: Option<InsertRuntime>,
    /// 本组相对同轨最慢 lane 的并行延迟对齐线（`None` = 无需补齐）。
    delay_line: Option<LaneDelayLine>,
    /// 组声相增益（`LaneChainDef::pan` 经 [`lane_pan_gains`] 换算；
    pan: Option<(f32, f32)>,
    /// 组增益线性系数（`LaneChainDef::gain_db` 经
    gain: Option<f32>,
    /// 本组过滤后的调度表是否有音符。`false` ⇒ 组链**整段不执行**
    has_notes: bool,
    /// 本组引擎的声部窃取句柄（构造期留存，渲染后读）。
    steals: Arc<AtomicU64>,
}

impl LaneGroup {
    /// 把 `MidiCc` 探针接到本组源上（与 [`LaneSplitSource::with_cc`] 同步）。
    fn with_cc(self, project: &YebanProjectV1) -> Self {
        Self {
            source: self.source.with_cc(project),
            ..self
        }
    }

    /// 把内置乐器 `DeviceParam` 自动化探针接到本组源上。
    fn with_instrument_automation(self, project: &YebanProjectV1) -> Self {
        Self {
            source: self.source.with_instrument_automation(project),
            ..self
        }
    }
}

/// ⭐ **逐件（逐 lane）分组源**（逐件处理线期 3，离线发声落点）。
pub struct LaneSplitSource {
    /// 本源负责的轨道。
    track: EntityId,
    /// lane 组（`lane_chains` 原序 ＝ 组首键升序，模型校验已钉）。
    groups: Vec<LaneGroup>,
    /// 余量源（不属于任何 lane 组的键；不加链）。
    remainder: EngineTrackSource,
    /// 余量源的并行延迟对齐线（当存在非零延迟 lane 时将余量对齐到最慢 lane）。
    remainder_delay_line: Option<LaneDelayLine>,
    /// 余量源的声部窃取句柄。
    remainder_steals: Arc<AtomicU64>,
    /// 累加用的暂存缓冲（第一份直接写入 `out`，其余份先写这里再累加）。
    scratch: Vec<f32>,
    /// ⭐ 逐件＋侧链期 4：已求值的 lane 键路由（`execute` 经
    key_routes: Vec<LaneKeyRoute>,
    /// 键源组下标（升序去重，`key_routes` 装入时算好）。
    key_source_groups: Vec<usize>,
    /// 目的组下标 → `key_routes` 下标（无路由 ⇒ `None`）。
    key_route_for_dest: Vec<Option<usize>>,
    /// 逐组的**链前**键缓冲（只给键源组分配；键 = 该组链与组声相
    key_buffers: Vec<Vec<f32>>,
    /// 逐件 `SendToAux` 发送分接缓冲：`(group_index, buffer)`，仅对被发送边引用的组分配。
    send_taps: Vec<(usize, Vec<f32>)>,
    /// MIDI 键位 → `send_taps` 下标（`O(1)` 查找，免每渲染块线性扫 `groups` 与 `send_taps`）。
    key_to_tap: [Option<usize>; 128],
    /// 轨声相（`(左, 右)`；默认 `(1.0, 1.0)` ＝ 居中，与单源同一缺省）。
    pan: (f32, f32),
    /// 全部子源窃取数之和的句柄（每块末尾由各子源句柄汇总写回）。
    steals: Arc<AtomicU64>,
}

impl std::fmt::Debug for LaneSplitSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneSplitSource")
            .field("track", &self.track)
            .field("groups", &self.groups.len())
            .field("pan", &self.pan)
            .finish_non_exhaustive()
    }
}

impl LaneSplitSource {
    /// 从快照与该轨的 `lane_chains` 武装一个分组源。
    pub fn new(
        snapshot: Arc<EngineSnapshot>,
        track: EntityId,
        chains: &[LaneChainDef],
        bpm: f64,
    ) -> Result<Self, EngineSourceError> {
        let effective_chains = snapshot.sfz().get(&track).map_or_else(
            || chains.to_vec(),
            |plan| adopt_unchained_choke_keys(plan.prepared(), chains),
        );
        if let Some(plan) = snapshot.sfz().get(&track) {
            check_choke_groups_not_split(plan.prepared(), &effective_chains, track)?;
        }
        let sample_rate = snapshot.sample_rate();
        let schedule = snapshot.schedules().get(&track).cloned();
        let lane_latencies: Vec<u32> = effective_chains
            .iter()
            .map(|chain| {
                crate::inserts::devices_derived_latency_frames(&chain.devices, sample_rate)
            })
            .collect();
        let max_lane_latency = lane_latencies.iter().copied().max().unwrap_or(0);
        let mut groups = Vec::with_capacity(effective_chains.len());
        for (chain, own_latency) in effective_chains.iter().zip(lane_latencies) {
            let filtered = schedule
                .as_ref()
                .map(|full| filter_schedule(full, |pitch| chain.keys.contains(&pitch)));
            let has_notes = filtered
                .as_ref()
                .is_some_and(|table| !table.notes().is_empty());
            let source =
                EngineTrackSource::new(Arc::clone(&snapshot), track)?.with_schedule(filtered);
            let steals = source.steal_counter();
            let projection = InsertChain::from_devices(&chain.devices, sample_rate, bpm);
            let runtime = (!projection.is_empty())
                .then(|| InsertRuntime::new(&projection, sample_rate, L1_BLOCK_SIZE));
            let pad = max_lane_latency.saturating_sub(own_latency) as usize;
            let delay_line = (pad > 0).then(|| LaneDelayLine::new(pad));
            groups.push(LaneGroup {
                keys: chain.keys.clone(),
                source,
                runtime,
                delay_line,
                pan: chain.pan.map(lane_pan_gains),
                gain: chain.gain_db.map(db_to_gain),
                has_notes,
                steals,
            });
        }
        let remainder_filtered = schedule.as_ref().map(|full| {
            filter_schedule(full, |pitch| {
                !effective_chains
                    .iter()
                    .any(|chain| chain.keys.contains(&pitch))
            })
        });
        let remainder =
            EngineTrackSource::new(Arc::clone(&snapshot), track)?.with_schedule(remainder_filtered);
        let remainder_delay_line =
            (max_lane_latency > 0).then(|| LaneDelayLine::new(max_lane_latency as usize));
        let remainder_steals = remainder.steal_counter();
        Ok(Self {
            track,
            groups,
            remainder,
            remainder_delay_line,
            remainder_steals,
            scratch: Vec::new(),
            key_routes: Vec::new(),
            key_source_groups: Vec::new(),
            key_route_for_dest: Vec::new(),
            key_buffers: Vec::new(),
            send_taps: Vec::new(),
            key_to_tap: [None; 128],
            pan: (1.0, 1.0),
            steals: Arc::new(AtomicU64::new(0)),
        })
    }

    /// 写入**轨声相**（与 [`EngineTrackSource::with_pan`] 同一口径：
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// 把本轨的 `MidiCc` 泳道接成离线 CC 探针（逐组与余量各接一份
    #[must_use]
    pub fn with_cc(self, project: &YebanProjectV1) -> Self {
        Self {
            groups: self
                .groups
                .into_iter()
                .map(|group| group.with_cc(project))
                .collect(),
            remainder: self.remainder.with_cc(project),
            ..self
        }
    }

    /// 把本轨的内置乐器 `DeviceParam` 自动化探针接到全部子源上。
    #[must_use]
    pub fn with_instrument_automation(self, project: &YebanProjectV1) -> Self {
        Self {
            groups: self
                .groups
                .into_iter()
                .map(|group| group.with_instrument_automation(project))
                .collect(),
            remainder: self.remainder.with_instrument_automation(project),
            ..self
        }
    }

    /// 本源负责的轨道 ID。
    #[must_use]
    pub const fn track(&self) -> EntityId {
        self.track
    }

    /// 全部子源的已排程音符数之和（＝ 整轨调度表的音符数）。
    #[must_use]
    pub fn scheduled_notes(&self) -> usize {
        self.groups
            .iter()
            .map(|group| group.source.scheduled_notes())
            .sum::<usize>()
            + self.remainder.scheduled_notes()
    }

    /// 声部窃取总数的句柄（各组 ＋ 余量之和；渲染后读，口径与
    #[must_use]
    pub fn steal_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.steals)
    }

    /// 渲染一份（组或余量）到 `buf`，并**原地**过它的组链与组声相。
    #[allow(clippy::too_many_arguments)]
    fn render_part(
        source: &mut EngineTrackSource,
        runtime: Option<&mut InsertRuntime>,
        delay_line: Option<&mut LaneDelayLine>,
        pan: Option<(f32, f32)>,
        gain: Option<f32>,
        has_notes: bool,
        context: BlockContext,
        buf: &mut [f32],
    ) -> Result<(), RenderError> {
        source.render_block(context, buf)?;
        let channels = context.channels.max(1);
        let frames = context.frames.min(buf.len() / channels);
        if frames == 0 {
            return Ok(());
        }
        if has_notes && let Some(runtime) = runtime {
            let mut offset = 0usize;
            while offset < frames {
                let chunk = (frames - offset).min(L1_BLOCK_SIZE);
                runtime.process(&mut buf[offset * channels..(offset + chunk) * channels]);
                offset += chunk;
            }
        }
        if let Some(delay_line) = delay_line {
            delay_line.process(&mut buf[..frames * channels], channels);
        }
        if let Some((gain_l, gain_r)) = pan
            && (gain_l != 1.0 || gain_r != 1.0)
        {
            for frame in 0..frames {
                let base = frame * channels;
                buf[base] *= gain_l;
                if channels > 1 {
                    buf[base + 1] *= gain_r;
                }
            }
        }
        if let Some(gain) = gain
            && gain != 1.0
        {
            for frame in 0..frames {
                let base = frame * channels;
                buf[base] *= gain;
                if channels > 1 {
                    buf[base + 1] *= gain;
                }
            }
        }
        Ok(())
    }

    /// ⭐ 逐件＋侧链期 4：带 lane 键路由时的**两遍**渲染。
    fn render_block_keyed(
        &mut self,
        context: BlockContext,
        out: &mut [f32],
    ) -> Result<(), RenderError> {
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let width = frames * channels;
        if channels != 2
            && (self.groups.iter().any(|group| group.runtime.is_some())
                || !self.key_routes.is_empty())
        {
            return Err(RenderError::UnsupportedInsertChannels(channels));
        }
        if self.scratch.len() < width {
            self.scratch.resize(width, 0.0);
        }
        for &group_index in &self.key_source_groups {
            if self.key_buffers[group_index].len() < width {
                self.key_buffers[group_index].resize(width, 0.0);
            }
            self.groups[group_index]
                .source
                .render_block(context, &mut self.key_buffers[group_index][..width])?;
        }
        let mut started = false;
        for group_index in 0..self.groups.len() {
            let is_key_source = self.key_source_groups.contains(&group_index);
            let route = self.key_route_for_dest[group_index].map(|i| self.key_routes[i]);
            if started {
                fill_group_keyed(
                    &mut self.groups[group_index],
                    group_index,
                    is_key_source,
                    route,
                    &self.key_buffers,
                    context,
                    &mut self.scratch[..width],
                )?;
                if let Some((_, tap_buf)) =
                    self.send_taps.iter_mut().find(|(g, _)| *g == group_index)
                {
                    if tap_buf.len() < width {
                        tap_buf.resize(width, 0.0);
                    }
                    tap_buf[..width].copy_from_slice(&self.scratch[..width]);
                }
                for (slot, sample) in out[..width].iter_mut().zip(&self.scratch[..width]) {
                    *slot += *sample;
                }
            } else {
                fill_group_keyed(
                    &mut self.groups[group_index],
                    group_index,
                    is_key_source,
                    route,
                    &self.key_buffers,
                    context,
                    &mut out[..width],
                )?;
                if let Some((_, tap_buf)) =
                    self.send_taps.iter_mut().find(|(g, _)| *g == group_index)
                {
                    if tap_buf.len() < width {
                        tap_buf.resize(width, 0.0);
                    }
                    tap_buf[..width].copy_from_slice(&out[..width]);
                }
                started = true;
            }
        }
        if started {
            self.remainder
                .render_block(context, &mut self.scratch[..width])?;
            if let Some(delay_line) = &mut self.remainder_delay_line {
                delay_line.process(&mut self.scratch[..width], channels);
            }
            for (slot, sample) in out[..width].iter_mut().zip(&self.scratch[..width]) {
                *slot += *sample;
            }
        } else {
            self.remainder.render_block(context, &mut out[..width])?;
            if let Some(delay_line) = &mut self.remainder_delay_line {
                delay_line.process(&mut out[..width], channels);
            }
        }
        let (gain_l, gain_r) = self.pan;
        if gain_l != 1.0 || gain_r != 1.0 {
            for frame in 0..frames {
                let base = frame * channels;
                out[base] *= gain_l;
                if channels > 1 {
                    out[base + 1] *= gain_r;
                }
            }
        }
        let total: u64 = self
            .groups
            .iter()
            .map(|group| group.steals.load(Ordering::Relaxed))
            .sum::<u64>()
            + self.remainder_steals.load(Ordering::Relaxed);
        self.steals.store(total, Ordering::Relaxed);
        Ok(())
    }
}

/// ⭐ 逐件＋侧链期 4：在键控渲染的第二遍里完成一组（渲染或复制键
#[allow(clippy::too_many_arguments)]
fn fill_group_keyed(
    group: &mut LaneGroup,
    group_index: usize,
    is_key_source: bool,
    route: Option<LaneKeyRoute>,
    key_buffers: &[Vec<f32>],
    context: BlockContext,
    target: &mut [f32],
) -> Result<(), RenderError> {
    let channels = context.channels.max(1);
    let frames = context.frames.min(target.len() / channels);
    let width = frames * channels;
    if is_key_source {
        target[..width].copy_from_slice(&key_buffers[group_index][..width]);
    } else {
        group.source.render_block(context, target)?;
    }
    if frames == 0 {
        return Ok(());
    }
    if group.has_notes
        && let Some(runtime) = &mut group.runtime
    {
        let mut offset = 0usize;
        while offset < frames {
            let chunk = (frames - offset).min(L1_BLOCK_SIZE);
            let segment = &mut target[offset * channels..(offset + chunk) * channels];
            match route {
                Some(route) => runtime.process_with_key(
                    segment,
                    &key_buffers[route.source_group]
                        [offset * channels..(offset + chunk) * channels],
                    route.key_gain,
                ),
                None => runtime.process(segment),
            }
            offset += chunk;
        }
    }
    if let Some(delay_line) = &mut group.delay_line {
        delay_line.process(&mut target[..width], channels);
    }
    if let Some((gain_l, gain_r)) = group.pan
        && (gain_l != 1.0 || gain_r != 1.0)
    {
        for frame in 0..frames {
            let base = frame * channels;
            target[base] *= gain_l;
            if channels > 1 {
                target[base + 1] *= gain_r;
            }
        }
    }
    if let Some(gain) = group.gain
        && gain != 1.0
    {
        for frame in 0..frames {
            let base = frame * channels;
            target[base] *= gain;
            if channels > 1 {
                target[base + 1] *= gain;
            }
        }
    }
    Ok(())
}

impl AudioSource for LaneSplitSource {
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        if routes.iter().any(|route| {
            route.source_group >= self.groups.len() || route.dest_group >= self.groups.len()
        }) {
            return false;
        }
        self.key_routes = routes.to_vec();
        let mut sources: Vec<usize> = routes.iter().map(|route| route.source_group).collect();
        sources.sort_unstable();
        sources.dedup();
        self.key_source_groups = sources;
        self.key_route_for_dest = vec![None; self.groups.len()];
        for (index, route) in routes.iter().enumerate() {
            self.key_route_for_dest[route.dest_group] = Some(index);
        }
        if self.key_buffers.len() < self.groups.len() {
            self.key_buffers.resize_with(self.groups.len(), Vec::new);
        }
        true
    }

    fn enable_lane_send_taps(&mut self, keys: &[u8]) {
        for &key in keys {
            if let Some(group_index) = self.groups.iter().position(|g| g.keys.contains(&key)) {
                let tap_index = match self.send_taps.iter().position(|(g, _)| *g == group_index) {
                    Some(existing) => existing,
                    None => {
                        let idx = self.send_taps.len();
                        self.send_taps.push((group_index, Vec::new()));
                        idx
                    }
                };
                if let Some(slot) = self.key_to_tap.get_mut(usize::from(key)) {
                    *slot = Some(tap_index);
                }
            }
        }
    }

    fn lane_tap_buffer(&self, key: u8) -> Option<&[f32]> {
        let tap_index = *self.key_to_tap.get(usize::from(key))?;
        let tap_index = tap_index?;
        self.send_taps.get(tap_index).map(|(_, buf)| buf.as_slice())
    }

    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        for group in &mut self.groups {
            group.source.seek_to(frame)?;
            if let Some(delay_line) = &mut group.delay_line {
                delay_line.reset();
            }
        }
        if let Some(delay_line) = &mut self.remainder_delay_line {
            delay_line.reset();
        }
        self.remainder.seek_to(frame)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if !self.key_routes.is_empty() {
            return self.render_block_keyed(context, out);
        }
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let width = frames * channels;
        if channels != 2 && self.groups.iter().any(|group| group.runtime.is_some()) {
            return Err(RenderError::UnsupportedInsertChannels(channels));
        }
        if self.scratch.len() < width {
            self.scratch.resize(width, 0.0);
        }
        let mut started = false;
        for (group_index, group) in self.groups.iter_mut().enumerate() {
            if started {
                Self::render_part(
                    &mut group.source,
                    group.runtime.as_mut(),
                    group.delay_line.as_mut(),
                    group.pan,
                    group.gain,
                    group.has_notes,
                    context,
                    &mut self.scratch[..width],
                )?;
                if let Some((_, tap_buf)) =
                    self.send_taps.iter_mut().find(|(g, _)| *g == group_index)
                {
                    if tap_buf.len() < width {
                        tap_buf.resize(width, 0.0);
                    }
                    tap_buf[..width].copy_from_slice(&self.scratch[..width]);
                }
                for (slot, sample) in out[..width].iter_mut().zip(&self.scratch[..width]) {
                    *slot += *sample;
                }
            } else {
                Self::render_part(
                    &mut group.source,
                    group.runtime.as_mut(),
                    group.delay_line.as_mut(),
                    group.pan,
                    group.gain,
                    group.has_notes,
                    context,
                    &mut out[..width],
                )?;
                if let Some((_, tap_buf)) =
                    self.send_taps.iter_mut().find(|(g, _)| *g == group_index)
                {
                    if tap_buf.len() < width {
                        tap_buf.resize(width, 0.0);
                    }
                    tap_buf[..width].copy_from_slice(&out[..width]);
                }
                started = true;
            }
        }
        if started {
            self.remainder
                .render_block(context, &mut self.scratch[..width])?;
            if let Some(delay_line) = &mut self.remainder_delay_line {
                delay_line.process(&mut self.scratch[..width], channels);
            }
            for (slot, sample) in out[..width].iter_mut().zip(&self.scratch[..width]) {
                *slot += *sample;
            }
        } else {
            self.remainder.render_block(context, &mut out[..width])?;
            if let Some(delay_line) = &mut self.remainder_delay_line {
                delay_line.process(&mut out[..width], channels);
            }
        }
        let (gain_l, gain_r) = self.pan;
        if gain_l != 1.0 || gain_r != 1.0 {
            for frame in 0..frames {
                let base = frame * channels;
                out[base] *= gain_l;
                if channels > 1 {
                    out[base + 1] *= gain_r;
                }
            }
        }
        let total: u64 = self
            .groups
            .iter()
            .map(|group| group.steals.load(Ordering::Relaxed))
            .sum::<u64>()
            + self.remainder_steals.load(Ordering::Relaxed);
        self.steals.store(total, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod instrument_automation_tests {
    use super::*;
    use crate::automation::{device_param_lane_is_applicable, unsupported_lane_reason};
    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, ClipContent, ClipPlacement,
        ClipPoolEntry, CurveType, DeviceDefinition, DeviceKind, MidiNote, ParameterValue,
        TrackKind, TrackV3,
    };

    #[test]
    fn internal_instrument_cutoff_hz_automation_is_applicable_and_changes_render() {
        let mut project = yeban_model::samples::default_project();
        let master_id = project.master_bus_track_id;
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index: 0,
        };
        let mut lane = AutomationLane::implicit(target);
        lane.read_enabled = true;
        let p0 = EntityId::new();
        lane.points.insert(
            p0,
            AutomationPoint {
                id: p0,
                tick: 0,
                value: 200.0,
                curve: CurveType::Step,
            },
        );
        let p1 = EntityId::new();
        lane.points.insert(
            p1,
            AutomationPoint {
                id: p1,
                tick: 960,
                value: 8000.0,
                curve: CurveType::Step,
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Pad Synth".to_owned(),
            kind: TrackKind::Midi,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Pad Synth".to_owned(),
                kind: DeviceKind::InternalInstrument,
                bypassed: false,
                params: vec![
                    ParameterValue {
                        name: "cutoff_hz".to_owned(),
                        value: 200.0,
                        unit: Some("Hz".to_owned()),
                        param_id: None,
                    },
                    ParameterValue {
                        name: "osc1_wave".to_owned(),
                        value: 1.0,
                        unit: None,
                        param_id: None,
                    },
                ],
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 3840,
                ..ClipPlacement::default()
            },
        );
        track.automation_lanes.insert(target, lane);
        project.tracks.insert(track_id, track);
        let mut notes = std::collections::BTreeMap::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 48, 3840);
        note.velocity = 110;
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Chord".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        for node in [track_id, master_id] {
            if !project.routing_graph.nodes.contains(&node) {
                project.routing_graph.nodes.push(node);
            }
        }
        project.routing_graph.sort_nodes();
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            yeban_model::project::RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: yeban_model::project::RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );

        assert!(device_param_lane_is_applicable(&project, &target));
        assert_eq!(
            unsupported_lane_reason(&project, &target, &[track_id], &[], &[track_id]),
            None
        );

        let sr = project.audio_config.sample_rate.hz();
        let timbre = EngineTimbre::from_project(&project).expect("timbre");
        let mut src_auto = timbre
            .track_source(track_id)
            .expect("source")
            .with_instrument_automation(&project);
        let mut src_static = timbre.track_source(track_id).expect("source");

        let mut auto_pcm = Vec::new();
        let mut static_pcm = Vec::new();
        let total_blocks = (sr as usize) / L1_BLOCK_SIZE; // ~1 second (tick 960 = 0.5s at 120 BPM)
        let mut buf_a = vec![0.0_f32; L1_BLOCK_SIZE * 2];
        let mut buf_s = vec![0.0_f32; L1_BLOCK_SIZE * 2];
        for i in 0..total_blocks {
            let ctx = BlockContext {
                block_index: i as u64,
                first_frame: (i * L1_BLOCK_SIZE) as u64,
                frames: L1_BLOCK_SIZE,
                channels: 2,
                sample_rate: sr,
                seed: 0,
                bpm: project.bpm,
            };
            src_auto.render_block(ctx, &mut buf_a).expect("auto");
            src_static.render_block(ctx, &mut buf_s).expect("static");
            auto_pcm.extend_from_slice(&buf_a);
            static_pcm.extend_from_slice(&buf_s);
        }
        let half = auto_pcm.len() / 2;
        let energy_auto: f32 = auto_pcm[half..].iter().map(|s| s * s).sum();
        let energy_static: f32 = static_pcm[half..].iter().map(|s| s * s).sum();
        assert!(
            energy_auto > energy_static * 1.1,
            "automated cutoff 200->8000 Hz should brighten/energize second half (auto={energy_auto}, static={energy_static})"
        );
    }
}
