//! ⭐ `--midi-in` 采到的消息 ⇒ **音乐**：谱面（工程音符）＋ 声音（离线渲染）。

use std::collections::BTreeMap;

use yeban_engine::ring::EngineEvent;
use yeban_model::time_math::TempoMap;
use yeban_model::{EntityId, MidiNote, Op, OpOrigin, YebanProjectV1};
use yeban_render::dither::BitDepth;

use crate::engine_host::EngineHost;
use crate::import_midi::MidiImportOptions;
use crate::undo::UndoPort;

/// ⭐ 模型的每四分音符 tick 数（960 PPQ，`[MODEL-AST-001]`）—— 与 `import_midi` 同源。
pub const MODEL_PPQ: u64 = crate::import_midi::MODEL_PPQ;

/// ⭐ 一条**未闭合**音符（收了 NoteOn、没收到 NoteOff）的收尾时长（tick）。
pub const UNCLOSED_TAIL_TICKS: u64 = 120;

/// ⭐ 一条采到的音符（时间是 960 PPQ 的 **tick**，⛔ 不是微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CapturedNote {
    /// MIDI 音高（0..=127）。
    pub pitch: u8,
    /// MIDI 通道（0..=15）—— 配对键的一部分：同音高不同通道是两条独立音符。
    pub channel: u8,
    /// MIDI 力度（0..=127）。
    pub velocity: u8,
    /// 起始 tick。
    pub start_tick: u64,
    /// 结束 tick（`> start_tick`，保证模型层 `duration_ticks >= 1`）。
    pub end_tick: u64,
}

impl CapturedNote {
    /// 时长（tick，至少 1）。
    #[must_use]
    pub fn duration_ticks(&self) -> u64 {
        self.end_tick.saturating_sub(self.start_tick).max(1)
    }
}

/// ⭐ 配对的**全部读数**（⚠ 被忽略的消息也要**计数**，⛔ 不静默丢）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PairingReport {
    /// 成对成功的音符（按 `(start_tick, pitch, end_tick)` 升序）。
    pub notes: Vec<CapturedNote>,
    /// 收到 NoteOn、没收到 NoteOff 的条数（按 [`UNCLOSED_TAIL_TICKS`] 收尾）。
    pub unclosed: usize,
    /// 没有对应 NoteOn 的 NoteOff 条数（忽略，但计数）。
    pub orphan_offs: usize,
    /// **重触发**条数：同一音高在已按下时又来一条 NoteOn ⇒ 前一条在**新起点**收尾。
    pub restarted: usize,
    /// 非音符消息条数（CC / 弯音 / 触后 / 实时字节 …）——忽略，但计数。
    pub ignored: usize,
}

impl PairingReport {
    /// 一行可读摘要（CLI 打印它）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "midi-notes-pairing: notes={} unclosed={} orphan-offs={} restarted={} ignored={} ppq={MODEL_PPQ}",
            self.notes.len(),
            self.unclosed,
            self.orphan_offs,
            self.restarted,
            self.ignored,
        )
    }
}

/// ⭐ **原始消息 ⇒ 成对音符**（纯函数：零 I/O、零硬件、零时间依赖 ⇒ 无声卡也判）。
#[must_use]
pub fn pair_notes(
    messages: &[(u64, u8, u8, u8)],
    origin_us: u64,
    unclosed_tail_ticks: u64,
    tempo: &TempoMap,
) -> PairingReport {
    let mut open: BTreeMap<(u8, u8), (u64, u8)> = BTreeMap::new();
    let mut report = PairingReport::default();
    let mut last_tick = 0_u64;

    for (timestamp_us, status, data1, data2) in messages {
        let tick = crate::midi_in::ticks_from_gap_us(timestamp_us.saturating_sub(origin_us), tempo);
        last_tick = last_tick.max(tick);
        let pitch = data1 & 0x7F;
        let channel = status & 0x0F;
        match status & 0xF0 {
            0x90 if *data2 > 0 => {
                if let Some((start_tick, velocity)) = open.insert((pitch, channel), (tick, *data2))
                {
                    report.restarted += 1;
                    report.notes.push(CapturedNote {
                        pitch,
                        channel,
                        velocity,
                        start_tick,
                        end_tick: tick.max(start_tick + 1),
                    });
                }
            }
            0x90 | 0x80 => match open.remove(&(pitch, channel)) {
                Some((start_tick, velocity)) => report.notes.push(CapturedNote {
                    pitch,
                    channel,
                    velocity,
                    start_tick,
                    end_tick: tick.max(start_tick + 1),
                }),
                None => report.orphan_offs += 1,
            },
            _ => report.ignored += 1,
        }
    }

    let tail = last_tick.saturating_add(unclosed_tail_ticks);
    report.unclosed = open.len();
    for ((pitch, channel), (start_tick, velocity)) in open {
        report.notes.push(CapturedNote {
            pitch,
            channel,
            velocity,
            start_tick,
            end_tick: tail.max(start_tick + 1),
        });
    }
    report
        .notes
        .sort_unstable_by_key(|note| (note.start_tick, note.pitch, note.channel, note.end_tick));
    report
}

/// ⭐ **增量**配对器（[`pair_notes`] 的流式对偶）。
#[derive(Debug, Clone)]
pub struct IncrementalNoteRecorder {
    /// 已闭合（或重触发收尾）的音符，**按收尾顺序**追加。
    notes: Vec<CapturedNote>,
    /// 手上还开着的音符：`pitch ⇒ (start_tick, velocity)`。
    open: BTreeMap<(u8, u8), (u64, u8)>,
    /// 最近见过的 tick（收尾要用它 ＋ `tail`）。
    last_tick: u64,
    /// 被忽略的消息条数（⛔ 与批次版同口径：非音符消息与孤立的 `NoteOff`）。
    ignored: u64,
    /// 孤立的 `NoteOff` 条数（没有对应的开音符）。
    orphan_offs: u64,
    /// 重触发条数（同一 pitch 还没松开又按下）。
    restarted: u64,
    /// ⭐ **会话起点**（`midir` 时间戳的零点参照）—— ⚠ 与 [`pair_notes`] 的 `origin_us` 同义。
    origin_us: u64,
    /// ⭐ **工程当前速度**（会话开始时由调用方从工程取的快照，审计 #17）。
    tempo: TempoMap,
}

impl IncrementalNoteRecorder {
    /// ⭐ 空记录器：`origin_us` 是会话起点（`midir` 时间戳的零点参照），
    #[must_use]
    pub fn new(origin_us: u64, tempo: TempoMap) -> Self {
        Self {
            notes: Vec::new(),
            open: BTreeMap::new(),
            last_tick: 0,
            ignored: 0,
            orphan_offs: 0,
            restarted: 0,
            origin_us,
            tempo,
        }
    }

    /// ⭐ **喂一条**原始 MIDI 消息 ⇒ 返回**当刻闭合**的音符（通常 0 或 1 条）。
    pub fn consume(
        &mut self,
        timestamp_us: u64,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Option<CapturedNote> {
        let tick = crate::midi_in::ticks_from_gap_us(
            timestamp_us.saturating_sub(self.origin_us),
            &self.tempo,
        );
        self.last_tick = self.last_tick.max(tick);
        let pitch = data1 & 0x7F;
        let channel = status & 0x0F;
        match status & 0xF0 {
            0x90 if data2 > 0 => {
                if let Some((start_tick, velocity)) =
                    self.open.insert((pitch, channel), (tick, data2))
                {
                    self.restarted = self.restarted.saturating_add(1);
                    let note = CapturedNote {
                        pitch,
                        channel,
                        velocity,
                        start_tick,
                        end_tick: tick.max(start_tick + 1),
                    };
                    self.notes.push(note);
                    return Some(note);
                }
                None
            }
            0x80 | 0x90 => {
                if let Some((start_tick, velocity)) = self.open.remove(&(pitch, channel)) {
                    let note = CapturedNote {
                        pitch,
                        channel,
                        velocity,
                        start_tick,
                        end_tick: tick.max(start_tick + 1),
                    };
                    self.notes.push(note);
                    Some(note)
                } else {
                    self.orphan_offs = self.orphan_offs.saturating_add(1);
                    None
                }
            }
            _ => {
                self.ignored = self.ignored.saturating_add(1);
                None
            }
        }
    }

    /// ⭐ **收尾**：把还开着的音符按 `last_tick + tail` 闭合（⛔ 不丢弃、⛔ 不留 0 时长）。
    pub fn finish(&mut self, unclosed_tail_ticks: u64) -> usize {
        let tail = self.last_tick.saturating_add(unclosed_tail_ticks);
        let open = core::mem::take(&mut self.open);
        let count = open.len();
        for ((pitch, channel), (start_tick, velocity)) in open {
            self.notes.push(CapturedNote {
                pitch,
                channel,
                velocity,
                start_tick,
                end_tick: tail.max(start_tick + 1),
            });
        }
        count
    }

    /// ⭐ 已产出的音符（⭐ 与 [`pair_notes`] 同口径：按 `(start_tick, pitch, end_tick)` 排序）。
    #[must_use]
    pub fn notes(&self) -> Vec<CapturedNote> {
        let mut notes = self.notes.clone();
        notes.sort_unstable_by_key(|note| {
            (note.start_tick, note.pitch, note.channel, note.end_tick)
        });
        notes
    }

    /// 手上还开着的音符条数。
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.open.len()
    }

    /// 被忽略的消息条数。
    #[must_use]
    pub fn ignored(&self) -> u64 {
        self.ignored
    }

    /// 孤立的 `NoteOff` 条数。
    #[must_use]
    pub fn orphan_offs(&self) -> u64 {
        self.orphan_offs
    }

    /// 重触发条数。
    #[must_use]
    pub fn restarted(&self) -> u64 {
        self.restarted
    }

    /// ⭐ 转成批次版的读数形状（`unclosed` ＝ 收尾时还开着的条数）。
    #[must_use]
    pub fn report(&self, unclosed: usize) -> PairingReport {
        PairingReport {
            notes: self.notes(),
            unclosed,
            orphan_offs: usize::try_from(self.orphan_offs).unwrap_or(usize::MAX),
            restarted: usize::try_from(self.restarted).unwrap_or(usize::MAX),
            ignored: usize::try_from(self.ignored).unwrap_or(usize::MAX),
        }
    }
}

/// ⭐ 一次"把音符写进工程"的读数（CLI 打印它；判据逐字段读）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteWriteReport {
    /// 写进去的音符条数。
    pub notes: usize,
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标片段（摆放）。
    pub clip_id: EntityId,
    /// 本次提交的身份（撤销图里的提交 id）。
    pub commit: EntityId,
    /// 其中**未闭合**（按尾巴收尾）的条数 —— 从配对报告原样带过来。
    pub unclosed: usize,
    /// 本次是否在选中空 MIDI 轨上自动新建了片段（T-FIX-2019395，可见反馈读数）。
    pub created_clip: bool,
}

impl NoteWriteReport {
    /// 一行可读摘要（`origin` 是全仓统一的可检索短名）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "midi-notes: notes={} track={} clip={} commit={} unclosed={} origin={} created-clip={}",
            self.notes,
            self.track_id.to_canonical_string(),
            self.clip_id.to_canonical_string(),
            self.commit.to_canonical_string(),
            self.unclosed,
            origin_short_name(OpOrigin::MidiInput),
            self.created_clip,
        )
    }
}

/// `OpOrigin` 的可检索短名（与 `import_midi.rs` 的口径一致）。
fn origin_short_name(origin: OpOrigin) -> &'static str {
    match origin {
        OpOrigin::MidiInput => "midi-input",
        OpOrigin::UserUi => "user-ui",
        _ => "other",
    }
}

/// ⭐ 实时音符的**落点计划**（T-FIX-2019395）：已有 MIDI 摆放直接复用；选中轨是
/// 可承载 MIDI 的空轨时，计划里带上建片段的 `Op`，与首个音符**同一次提交**
/// （一步撤销同时撤掉片段与音符）。无选中轨维持旧口径（第一条带 MIDI 片段的
/// 非 master 轨）；选中 master／音频／辅助轨响亮拒绝，不建轨不建片段。
#[derive(Debug, Clone)]
pub struct LiveDestinationPlan {
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标片段（新建时是计划里那条新片段）。
    pub clip_id: EntityId,
    /// 建片段的 `Op`（复用已有摆放时为空）；须与首个音符同批提交。
    pub create_ops: Vec<Op>,
}

impl LiveDestinationPlan {
    /// 本计划是否要新建片段。
    #[must_use]
    pub fn creates_clip(&self) -> bool {
        !self.create_ops.is_empty()
    }
}

/// 解析实时落点计划，口径见 [`LiveDestinationPlan`]。
pub fn live_destination_plan(
    project: &YebanProjectV1,
    track_hint: Option<EntityId>,
) -> Result<LiveDestinationPlan, MidiNoteError> {
    let Some(track_id) = track_hint else {
        let (track_id, clip_id) = live_destination(project, None)?;
        return Ok(LiveDestinationPlan {
            track_id,
            clip_id,
            create_ops: Vec::new(),
        });
    };
    let track = project.tracks.get(&track_id).ok_or_else(|| {
        MidiNoteError::Destination(format!(
            "音轨 `{}` 不在工程里",
            track_id.to_canonical_string()
        ))
    })?;
    if track_id == project.master_bus_track_id || track.kind != yeban_model::TrackKind::Midi {
        return Err(MidiNoteError::Destination(format!(
            "选中轨 `{}` 不是可承载 MIDI 的音轨（master／音频／辅助轨不自动建片段）",
            track_id.to_canonical_string()
        )));
    }
    if let Ok((track_id, clip_id)) = live_destination(project, Some(track_id)) {
        return Ok(LiveDestinationPlan {
            track_id,
            clip_id,
            create_ops: Vec::new(),
        });
    }
    let (create_ops, clip_id, _placement_id) =
        crate::bridge::empty_midi_clip_ops(project, track_id)
            .map_err(|reason| MidiNoteError::Destination(reason.to_owned()))?;
    Ok(LiveDestinationPlan {
        track_id,
        clip_id,
        create_ops,
    })
}

/// ⭐ 把采到的音符写进工程：建片段（若需）＋ `Op::AddNote` × N ⇒ **一次**带来源的提交。
pub fn write_notes(
    port: &UndoPort,
    pairing: &PairingReport,
    track: Option<EntityId>,
    now_ms: u64,
) -> Result<NoteWriteReport, MidiNoteError> {
    if pairing.notes.is_empty() {
        return Err(MidiNoteError::NoNotes);
    }
    let plan = match port.with_project(|project| live_destination_plan(project, track)) {
        Some(plan) => plan?,
        None => {
            return Err(MidiNoteError::Refused(
                "撤销端口此刻没有活跃工程".to_owned(),
            ));
        }
    };
    let (track_id, clip_id) = (plan.track_id, plan.clip_id);
    let created_clip = plan.creates_clip();

    let mut ops: Vec<Op> = Vec::with_capacity(pairing.notes.len() + plan.create_ops.len());
    ops.extend(plan.create_ops);
    for note in &pairing.notes {
        let mut model_note = MidiNote::new(
            EntityId::new(),
            note.start_tick,
            note.pitch,
            note.duration_ticks(),
        );
        model_note.velocity = note.velocity;
        ops.push(Op::AddNote {
            track_id,
            clip_id,
            note: model_note,
        });
    }

    let commit = port
        .commit_ops_with_origin(now_ms, OpOrigin::MidiInput, "midi input notes", ops)
        .map_err(|refusal| MidiNoteError::Refused(refusal.to_string()))?;

    Ok(NoteWriteReport {
        notes: pairing.notes.len(),
        track_id,
        clip_id,
        commit,
        unclosed: pairing.unclosed,
        created_clip,
    })
}

/// ⭐ 实时腿的缺省落点：**第一条带 MIDI 片段的非 master 音轨**，取它的第一个 MIDI 摆放
pub fn live_destination(
    project: &YebanProjectV1,
    track_hint: Option<EntityId>,
) -> Result<(EntityId, EntityId), MidiNoteError> {
    crate::import_midi::destination(
        project,
        &MidiImportOptions {
            track_id: track_hint,
            clip_id: None,
            ..Default::default()
        },
    )
    .map_err(|error| MidiNoteError::Destination(error.to_string()))
}

/// 试听渲染的缺省音轨：**第一条非 master 音轨**（`BTreeMap` 键序 = 身份序 ⇒ 跨进程确定性）。
pub fn default_track(project: &YebanProjectV1) -> Result<EntityId, MidiNoteError> {
    project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .ok_or_else(|| MidiNoteError::Destination("工程里没有非 master 的音轨".to_owned()))
}

/// 帧 ⇒ tick（**整数向下取整**；只用于离线渲染的**块边界**，⛔ 不是摆放时值）。
#[must_use]
pub fn frames_to_ticks(frame: u64, sample_rate: u32, bpm_millis: u32) -> u64 {
    let bpm_millis = u64::from(if bpm_millis == 0 { 120_000 } else { bpm_millis });
    let denominator = u64::from(sample_rate).saturating_mul(60_000);
    frame
        .saturating_mul(bpm_millis.saturating_mul(MODEL_PPQ))
        .checked_div(denominator)
        .unwrap_or(0)
}

/// ⭐ 把速度折算成**千分之一 BPM 的整数**（与 `bridge` 的 `bpm_millis` 同口径）。
#[must_use]
pub fn bpm_millis(bpm: f64) -> u32 {
    let millis = (bpm * 1000.0).round();
    if millis.is_finite() && millis > 0.0 && millis <= f64::from(u32::MAX) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            millis as u32
        }
    } else {
        120_000
    }
}

/// ⭐ 音符 ⇒ **引擎事件调度表**（按 tick 升序；⛔ `EngineEvent` 本身不带时间戳）。
#[must_use]
pub fn engine_schedule(notes: &[CapturedNote], track: EntityId) -> Vec<(u64, EngineEvent)> {
    let mut schedule: Vec<(u64, u8, EngineEvent)> = Vec::with_capacity(notes.len() * 2);
    for note in notes {
        schedule.push((
            note.start_tick,
            1,
            EngineEvent::NoteOn {
                track,
                pitch: note.pitch,
                velocity: note.velocity,
            },
        ));
        schedule.push((
            note.end_tick.max(note.start_tick + 1),
            0,
            EngineEvent::NoteOff {
                track,
                pitch: note.pitch,
            },
        ));
    }
    schedule.sort_by_key(|(tick, kind, _)| (*tick, *kind));
    schedule
        .into_iter()
        .map(|(tick, _kind, event)| (tick, event))
        .collect()
}

/// ⭐ 离线渲染的读数（每个数字都来自**真的**跑过的那一次）。
#[derive(Debug, Clone, PartialEq)]
pub struct OfflineRenderReport {
    /// 渲染的帧数。
    pub frames: u64,
    /// 声道数。
    pub channels: u16,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// **真正写进环**的事件条数（环满时会少）。
    pub events_sent: usize,
    /// 调度表里的**全部**事件条数（与 `events_sent` 不等 ⇒ 有事件没进环）。
    pub events_scheduled: usize,
    /// 非零样本个数（交错样本计 **个**，⛔ 不是帧、⛔ 不是字节）。
    pub nonzero_samples: usize,
    /// 峰值绝对值（`0.0` = 全静音）。
    pub peak: f32,
    /// ⭐ 本次渲染里**现场的**音符条数（＝这次弹的音符；⛔ 不含工程自己排程里的）。
    pub notes: usize,
    /// **合成器器件侧**累计触发的音符数（`EngineStats::poly_notes_triggered` 的**增量**）。
    pub poly_notes_triggered: u64,
    /// 落盘字节数（`None` = 只渲染没落盘）。
    pub bytes: Option<u64>,
    /// 持久化警告（T-FIX-2008422）：落盘时 rename 成功、目录项刷盘失败的文案；
    pub durability_warning: Option<String>,
}

impl OfflineRenderReport {
    /// 一行可读摘要（CLI 打印它；`source=` 明说声音来自哪条路径）。
    #[must_use]
    pub fn summary(&self, path: Option<&std::path::Path>) -> String {
        let target = path.map_or_else(|| "<内存>".to_owned(), |path| path.display().to_string());
        let silence = if self.nonzero_samples == 0 {
            " ⚠ 全零: 引擎没有发出任何声音 (目标音轨可能没有可发声的乐器 / 被静音)"
        } else {
            ""
        };
        format!(
            "midi-render: path={target} live-notes={} frames={} channels={} sample_rate={} \
             events={}/{} poly-notes-triggered={} nonzero-samples={} peak={:.6} bytes={} \
             source=engine(EngineEvent 环 + process_quantum){silence} durability-warning={}",
            self.notes,
            self.frames,
            self.channels,
            self.sample_rate,
            self.events_sent,
            self.events_scheduled,
            self.poly_notes_triggered,
            self.nonzero_samples,
            self.peak,
            self.bytes
                .map_or_else(|| "<未落盘>".to_owned(), |bytes| bytes.to_string()),
            self.durability_warning.as_deref().unwrap_or("<无>"),
        )
    }
}

/// ⭐ **离线渲染**调度表：把事件按量子边界推进引擎环，并把真实输出取回（交错 `f32`）。
pub fn render_engine_offline(
    host: &mut EngineHost,
    schedule: &[(u64, EngineEvent)],
    frames: u64,
    channels: u16,
    sample_rate: u32,
    bpm_millis: u32,
) -> Result<(Vec<f32>, OfflineRenderReport), MidiNoteError> {
    if frames == 0 {
        return Err(MidiNoteError::Empty("请求的帧数为 0".to_owned()));
    }
    if schedule.is_empty() {
        return Err(MidiNoteError::NoNotes);
    }
    let channels = channels.max(1);
    let block = EngineHost::quantum_frames();
    let quantum_frames = u64::try_from(block).unwrap_or(128);
    let quanta = frames.div_ceil(quantum_frames);
    let capacity = usize::try_from(
        quanta
            .saturating_mul(quantum_frames)
            .saturating_mul(u64::from(channels)),
    )
    .unwrap_or(0);
    let mut samples = vec![0.0_f32; capacity];

    if !schedule.is_empty() {
        let mut warmup = vec![0.0_f32; block * usize::from(channels)];
        host.render_into(&mut warmup, channels, 1);
    }

    let before = host
        .engine_stats()
        .map_or(0, |stats| stats.poly_notes_triggered);

    let mut cursor = 0_usize;
    let mut events_sent = 0_usize;
    for index in 0..quanta {
        let block_end_frame = (index + 1).saturating_mul(quantum_frames);
        let block_end_tick = frames_to_ticks(block_end_frame, sample_rate, bpm_millis);
        let mut batch: Vec<EngineEvent> = Vec::new();
        while cursor < schedule.len() && schedule[cursor].0 <= block_end_tick {
            batch.push(schedule[cursor].1);
            cursor += 1;
        }
        events_sent = events_sent.saturating_add(host.send_engine_events(&batch));
        let start = usize::try_from(
            index
                .saturating_mul(quantum_frames)
                .saturating_mul(u64::from(channels)),
        )
        .unwrap_or(0);
        let end = start + block * usize::from(channels);
        if end <= samples.len() {
            host.render_into(&mut samples[start..end], channels, 1);
        }
    }

    let after = host
        .engine_stats()
        .map_or(before, |stats| stats.poly_notes_triggered);

    let keep = usize::try_from(frames.saturating_mul(u64::from(channels)))
        .unwrap_or(samples.len())
        .min(samples.len());
    samples.truncate(keep);

    let mut nonzero_samples = 0_usize;
    let mut peak = 0.0_f32;
    for sample in &samples {
        if *sample != 0.0 {
            nonzero_samples += 1;
        }
        peak = peak.max(sample.abs());
    }

    Ok((
        samples,
        OfflineRenderReport {
            notes: 0,
            frames,
            channels,
            sample_rate,
            events_sent,
            events_scheduled: schedule.len(),
            nonzero_samples,
            peak,
            poly_notes_triggered: after.saturating_sub(before),
            bytes: None,
            durability_warning: None,
        },
    ))
}

/// ⭐ **离线渲染并落盘**：渲染 ⇒ 量化（与 `--export-wav` **同一条**）⇒ 一次写成 WAV。
#[allow(clippy::too_many_arguments)]
pub fn render_to_wav(
    host: &mut EngineHost,
    schedule: &[(u64, EngineEvent)],
    path: &std::path::Path,
    frames: u64,
    channels: u16,
    sample_rate: u32,
    bpm_millis: u32,
    seed: u64,
) -> Result<OfflineRenderReport, MidiNoteError> {
    let (samples, mut report) =
        render_engine_offline(host, schedule, frames, channels, sample_rate, bpm_millis)?;
    let (bytes, _bits, durability_warning) = crate::export_wav::write_interleaved_wav(
        path,
        &samples,
        channels.max(1),
        sample_rate,
        seed,
        BitDepth::Int24,
    )
    .map_err(MidiNoteError::Wav)?;
    report.bytes = Some(bytes);
    report.durability_warning = durability_warning;
    Ok(report)
}

/// ⭐ **音符 ⇒ 环 ⇒ WAV**（"声音"那一半的一次做完的入口；CLI 的 `--midi-in-render` 走它）。
#[allow(clippy::too_many_arguments)]
pub fn render_notes_to_wav(
    host: &mut EngineHost,
    notes: &[CapturedNote],
    track: EntityId,
    path: &std::path::Path,
    frames: u64,
    channels: u16,
    sample_rate: u32,
    bpm_millis: u32,
    seed: u64,
) -> Result<OfflineRenderReport, MidiNoteError> {
    let schedule = engine_schedule(notes, track);
    let mut report = render_to_wav(
        host,
        &schedule,
        path,
        frames,
        channels,
        sample_rate,
        bpm_millis,
        seed,
    )?;
    report.notes = notes.len();
    Ok(report)
}

/// ⭐ `--midi-in-track` 的选择器 ⇒ 音轨身份。
pub fn resolve_track(project: &YebanProjectV1, selector: &str) -> Result<EntityId, MidiNoteError> {
    let ids: Vec<EntityId> = project
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != project.master_bus_track_id)
        .collect();
    let names: Vec<String> = ids
        .iter()
        .filter_map(|id| project.tracks.get(id))
        .map(|track| track.name.clone())
        .collect();
    let trimmed = selector.trim();

    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return trimmed
            .parse::<usize>()
            .ok()
            .and_then(|index| ids.get(index).copied())
            .ok_or_else(|| MidiNoteError::NoSuchTrack {
                wanted: selector.to_owned(),
                available: names.clone(),
            });
    }

    let matches: Vec<EntityId> = ids
        .iter()
        .copied()
        .filter(|id| {
            project
                .tracks
                .get(id)
                .is_some_and(|track| track.name.contains(trimmed))
        })
        .collect();
    match matches.as_slice() {
        [] => Err(MidiNoteError::NoSuchTrack {
            wanted: selector.to_owned(),
            available: names,
        }),
        [only] => Ok(*only),
        many => Err(MidiNoteError::AmbiguousTrack {
            wanted: selector.to_owned(),
            matches: many
                .iter()
                .filter_map(|id| project.tracks.get(id))
                .map(|track| track.name.clone())
                .collect(),
        }),
    }
}

/// 可用音轨清单的**人可读**渲染（空清单也要**明说**，⛔ 不留空白）。
fn render_track_list(available: &[String]) -> String {
    if available.is_empty() {
        "工程里没有任何可用音轨".to_owned()
    } else {
        format!("可用音轨: {}", available.join(" / "))
    }
}

/// ⭐ 本模块的失败面（每一种都带**精确**原因，⛔ 不 panic）。
#[derive(Debug, Clone, PartialEq)]
pub enum MidiNoteError {
    /// 一条音符都没有（采到 0 条 / 全是非音符消息）。
    NoNotes,
    /// 没有目标（没有非 master 音轨 / 目标轨没有任何摆放）——原样携带 `import_midi` 的裁决文本。
    Destination(String),
    /// `--midi-in-track` 的选择器命中 0 条音轨（**列出可用音轨**）。
    NoSuchTrack {
        /// 用户给的取值。
        wanted: String,
        /// 可用的音轨名（身份序）。
        available: Vec<String>,
    },
    /// `--midi-in-track` 的选择器命中多于一条（**列出候选**，⛔ 不取第一条）。
    AmbiguousTrack {
        /// 用户给的取值。
        wanted: String,
        /// 命中的候选。
        matches: Vec<String>,
    },
    /// 撤销端口拒绝了这次提交。
    Refused(String),
    /// 离线渲染的参数非法（`frames == 0`）。
    Empty(String),
    /// 引擎重建失败（`EngineHost::reload`）。
    Engine(String),
    /// WAV 量化 / 落盘失败（原样携带 `export_wav` 的裁决）。
    Wav(crate::export_wav::WavExportError),
}

impl MidiNoteError {
    /// 这一档失败的退出码（与 `--midi-in` / `--import-midi` 同一桶 = [`crate::cli::EXIT_OPEN`]）。
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Wav(_) => crate::cli::EXIT_EXPORT,
            _ => crate::cli::EXIT_OPEN,
        }
    }
}

impl core::fmt::Display for MidiNoteError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoNotes => write!(
                formatter,
                "采到的消息里一条音符都没有（只有非音符消息，或一个字节都没收到）"
            ),
            Self::Destination(detail) => write!(formatter, "没有可写的目标: {detail}"),
            Self::NoSuchTrack { wanted, available } => write!(
                formatter,
                "音轨选择器 `{wanted}` 命中 0 条音轨; {}",
                render_track_list(available)
            ),
            Self::AmbiguousTrack { wanted, matches } => write!(
                formatter,
                "音轨选择器 `{wanted}` 命中 {} 条音轨, ⛔ 不猜哪一条: {}",
                matches.len(),
                matches.join(" / ")
            ),
            Self::Refused(detail) => write!(formatter, "提交被撤销端口拒绝: {detail}"),
            Self::Empty(detail) => write!(formatter, "离线渲染的参数非法: {detail}"),
            Self::Engine(detail) => write!(formatter, "引擎重建失败: {detail}"),
            Self::Wav(error) => write!(formatter, "WAV 写出失败: {error}"),
        }
    }
}

impl core::error::Error for MidiNoteError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Wav(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod live_auto_clip_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn port_with_demo() -> (UndoPort, crate::undo::SharedProject) {
        let project = crate::undo::SharedProject::new(crate::bridge::demo_project());
        let session = crate::undo::UndoSession::open_from_shared(
            "<test:live-auto-clip>",
            "yeban-app",
            project.clone(),
            1_000,
        )
        .expect("测试会话应能打开");
        (UndoPort::new(session), project)
    }

    fn one_note(pitch: u8) -> PairingReport {
        PairingReport {
            notes: vec![CapturedNote {
                pitch,
                channel: 0,
                velocity: 96,
                start_tick: 0,
                end_tick: 480,
            }],
            ..PairingReport::default()
        }
    }

    fn midi_placements(project: &YebanProjectV1, track: EntityId) -> usize {
        project.tracks[&track]
            .clips
            .values()
            .filter(|placement| {
                matches!(
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .map(|entry| &entry.content),
                    Some(yeban_model::ClipContent::Midi { .. })
                )
            })
            .count()
    }

    fn clip_note_count(project: &YebanProjectV1, clip: EntityId) -> usize {
        match &project.clip_pool[&clip].content {
            yeban_model::ClipContent::Midi { notes } => notes.len(),
            _ => panic!("目标片段应是 MIDI 内容"),
        }
    }

    /// T-FIX-2019395 四例：空选中轨首音建片段落音、次音不重复建、
    /// 已有摆放不建、master／音频轨不建。建片段与首音同一次提交
    /// （commit_count 只 +1 ⇒ 一步撤销同时撤掉片段与音符）。
    #[test]
    fn live_first_note_on_empty_selected_midi_track_creates_clip_once() {
        let (port, project) = port_with_demo();
        let empty_midi = crate::bridge::demo_id("T4");
        assert_eq!(midi_placements(&project.borrow(), empty_midi), 0);
        let commits_before = port.display().commit_count;

        let first = write_notes(&port, &one_note(60), Some(empty_midi), 2_000)
            .expect("空 MIDI 轨首音应自动建片段落音");
        assert!(first.created_clip, "首音应报告自动建片段");
        assert_eq!(port.display().commit_count, commits_before + 1);
        {
            let project = project.borrow();
            assert_eq!(midi_placements(&project, empty_midi), 1);
            assert_eq!(clip_note_count(&project, first.clip_id), 1);
        }

        let second =
            write_notes(&port, &one_note(62), Some(empty_midi), 3_000).expect("次音应复用同一片段");
        assert!(!second.created_clip, "次音不得重复建片段");
        assert_eq!(second.clip_id, first.clip_id);
        {
            let project = project.borrow();
            assert_eq!(midi_placements(&project, empty_midi), 1);
            assert_eq!(clip_note_count(&project, first.clip_id), 2);
        }
    }

    #[test]
    fn live_note_on_track_with_placement_creates_nothing() {
        let (port, project) = port_with_demo();
        let with_clip = crate::bridge::demo_id("T1");
        let before = midi_placements(&project.borrow(), with_clip);
        assert!(before >= 1);
        let report =
            write_notes(&port, &one_note(60), Some(with_clip), 2_000).expect("已有摆放应直接落音");
        assert!(!report.created_clip);
        assert_eq!(midi_placements(&project.borrow(), with_clip), before);
    }

    #[test]
    fn live_note_on_master_or_audio_track_creates_nothing() {
        let (port, project) = port_with_demo();
        for track in [crate::bridge::demo_id("M0"), crate::bridge::demo_id("T2")] {
            let clips_before = project.borrow().tracks[&track].clips.len();
            let pool_before = project.borrow().clip_pool.len();
            assert!(
                write_notes(&port, &one_note(60), Some(track), 2_000).is_err(),
                "master／音频轨应响亮拒绝"
            );
            assert_eq!(project.borrow().tracks[&track].clips.len(), clips_before);
            assert_eq!(project.borrow().clip_pool.len(), pool_before);
        }
    }
}
