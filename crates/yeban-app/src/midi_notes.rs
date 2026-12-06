//! ⭐ `--midi-in` 采到的消息 ⇒ **音乐**：谱面（工程音符）＋ 声音（离线渲染）。
//!
//! ## 路径（⭐ 每一环都是**既有**机制，⛔ 没有新造）
//!
//! ```text
//! 采到的原始消息 ──pair_notes──▶ CapturedNote[]
//!                                  │
//!        ┌─────────────────────────┴──────────────────────────┐
//!        ▼ ① 谱面（本模块）                                    ▼ ② 声音（CLI 调用既有导出器）
//!   Op::AddNote + UndoPort 提交                        export_wav::export_wav(工程)
//!   （来源 = OpOrigin::MidiInput，一次提交）            ＝ SynthEngine::arm_from_snapshot
//!        │                                                  + render_track（排程驱动）
//!        ▼                                                  │
//!   工程里**真的**多出音符（判据读回）                        ▼
//!                                                     24-bit WAV（判据听非静音 + 比字节）
//! ```
//!
//! ⚠ ⭐ 声音那一半**必须**经工程：引擎今天唯一有消费者的音符入口是
//! `SynthEngine::render_track(track, schedule, …)`（**排程驱动**，`--export-wav` 走的就是它）。
//!
//! ## ⭐ 声音那一半走**环**（引擎已接线，`eca718ab`）
//!
//! 采集来的事件推 [`yeban_engine::ring::EngineEvent::NoteOn`] / `NoteOff` 进**既有**的
//! UI→引擎 SPSC（[`crate::engine_host::EngineHost::send_engine_events`]），再离线渲染
//! （[`render_engine_offline`] → [`crate::engine_host::EngineHost::render_into`]，
//! 与设备回调**同一个** `EngineRuntime::process_quantum`）⇒ 产物是**事件真的作用到合成器**
//! 的声音（判据用 [`yeban_engine::rt::EngineStats::poly_notes_triggered`] 作见证）。
//!
//! ⚠ **历史（这条登记的价值就在这里）**：`eca718ab` 之前，`EngineEvent::NoteOn` / `NoteOff`
//! 在引擎里**没有消费者**（出队闭包只认 `SetParam` / `Transport`；`SynthEngine` 连
//! `note_on`/`note_off` 都没有）⇒ 当时把事件推进环**只会得到全静音**（实测 4/4 事件进环、
//! 非零样本 0）。那时本模块的登记判据把这件事**钉在源码文本上**，并在引擎接线的那一刻
//! **变红提醒**（实测：`eca718ab` 落地后该判据 panic 在 `src/midi_notes.rs:625`）。
//! 现在它翻成"**已接线**"的形态（[`tests::the_engine_event_note_path_is_wired_to_the_synth`]），
//! 继续钉住**当前事实**：引擎确有那两条分支 ＋ app 侧**走的是它**。
//!
//! ### ⚠ 离线渲染必须先**预热一个量子**（本机实测的引擎行为，已登记）
//!
//! `EngineRuntime::render_block` 的步骤顺序是「**① 出队并应用事件 → ② `snapshot.begin_block()`
//! 武装快照/槽位**」⇒ 在**第一个**块里事件到达时槽位**还没武装** ⇒ `SynthEngine::note_on`
//! 早退返回 `false` ⇒ ⭐ **tick 0 的环音符会被丢掉**（实测：`C4@tick0` 单独渲染 ⇒
//! `poly_notes_triggered=0`、`nonzero=0`、它的 `NoteOff` 被记成 `orphan_note_offs=1`；
//! 同一条音符放在 tick 960 就正常发声）。
//!
//! [`render_engine_offline`] 因此**先推一个空量子**（输出丢弃）把快照武装好再开始记账
//! ⇒ 加了之后 `C4@tick0` 与 `E4@tick960` 两条都发声（`poly_notes_triggered=2`、
//! `nonzero_samples=62032`）。
//!
//! ⚠ 这是**绕行**：缺陷本体在引擎的步骤顺序（真机现场不受影响 —— 用户弹第一个音之前引擎
//! 早已跑过许多块），受影响的是"离线渲染从第 0 帧就推事件"这条用法。已在回报里作为
//! **跨线发现**登记给引擎线，⛔ 本切片不改 `yeban-engine`。
//!
//! ## 两条路并存（开关区分，⛔ 不是二选一）
//!
//! | 路 | 开关 | 产物 / 性质 |
//! | :--- | :--- | :--- |
//! | **谱面** | `--midi-in-write-notes` | 音符经 `Op::AddNote` 进工程（可撤销、进提交史、可 `--save-as` / 导出） |
//! | **声音** | `--midi-in-render <path>` | 同一批事件 ⇒ `EngineEvent` 环 ⇒ 离线渲染 24-bit WAV（**不需要**先写工程） |
//!
//! ⭐ 声音**不必**经工程：音符落不落进模型是**产品的另一件事**（可编辑性），而"弹一下有没有
//! 声音"由环负责。两者可以同给（报告行分别说明各自的结果）。
//!
//! ## 时间口径
//!
//! 采集来的时间戳是**微秒**，按 `[MODEL-AST-001]` 的 960 PPQ 与**工程当前
//! 速度**（[`TempoMap`]，含变速映射）换算成 tick（复用
//! [`crate::midi_in::ticks_from_gap_us`] 的**同一个**换算；`midi_in.rs` 有一条判据
//! 钉住它在恒定速度下与 `yeban_midi_io::ticks_from_origin_us` 逐值相等）。
//!
//! ⚠ 审计 #17：换算曾经写死 60 BPM，非 60 BPM 工程的录音落点整体缩放出错；
//! 现在速度由调用方从工程取（`YebanProjectV1::tempo()`），⛔ 本模块不自备速度。
//!
//! ⛔ **精度不发明**：本模块只做"消息 ⇒ 音符"的映射，音符的时间就是 MIDI 自己的时间戳
//! 换算来的 tick；quantize / 吸附仍归模型层（本模块不碰）。

use std::collections::BTreeMap;

use yeban_engine::ring::EngineEvent;
use yeban_model::time_math::TempoMap;
use yeban_model::{EntityId, MidiNote, Op, OpOrigin, YebanProjectV1};
use yeban_render::dither::BitDepth;

use crate::engine_host::EngineHost;
use crate::import_midi::{MidiImportOptions, destination};
use crate::undo::UndoPort;

/// ⭐ 模型的每四分音符 tick 数（960 PPQ，`[MODEL-AST-001]`）—— 与 `import_midi` 同源。
pub const MODEL_PPQ: u64 = crate::import_midi::MODEL_PPQ;

/// ⭐ 一条**未闭合**音符（收了 NoteOn、没收到 NoteOff）的收尾时长（tick）。
///
/// ⚠ 起算点是**采集末尾**（最后一条消息的 tick），⛔ 不是那条音符自己的起点 ——
/// 它一直按着，尾巴买的是"采集结束时它还没松开"这件事。
///
/// 120 tick = 一个十六分音符（960 PPQ 下 4 分音符 = 960）⇒ 这是**可听的**最短收尾，
/// 而不是"丢进队列等下次再说"。条数会如实记进 [`PairingReport::unclosed`]（⛔ 不静默）。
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
    ///
    /// ⚠ 不是 `const fn`：`u64::max` 目前还不是常量 trait 方法（`E0658`，实测踩到）。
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
///
/// ## 消息判定（逐条写死，⛔ 不猜）
///
/// | 字节 | 判定 |
/// | :--- | :--- |
/// | `status & 0xF0 == 0x90` 且 `data2 > 0` | NoteOn（`pitch = data1 & 0x7F`，`velocity = data2`） |
/// | `status & 0xF0 == 0x90` 且 `data2 == 0` | NoteOff（**running status 的常见写法**） |
/// | `status & 0xF0 == 0x80` | NoteOff |
/// | 其余（`0xA0`/`0xB0`/`0xC0`/`0xD0`/`0xE0`/系统消息） | 忽略 **但计数**（[`PairingReport::ignored`]） |
///
/// ## 时间
///
/// `tick = crate::midi_in::ticks_from_gap_us(timestamp_us - origin_us, tempo)` ——
/// `tempo` 是**工程当前速度**（含变速映射，审计 #17）；恒定速度时与
/// `yeban_midi_io::ticks_from_origin_us` **同一个算式**（`midi_in.rs` 有一条判据钉住两者相等）。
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
                    // ⭐ 重触发：前一条在**新起点**收尾（时长至少 1 tick）。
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

    // ⭐ 未闭合的音符按 `last_tick + tail` 收尾（⛔ 不丢弃、⛔ 不留 0 时长）。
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
///
/// ⭐ 为什么需要它：`pair_notes` 吃的是**全量消息表**，因此只有在采集窗口结束后
/// 才能产出音符（这正是"批次"的时间形状）。真实录音要的是**到达即配对**：
/// 一条 `NoteOff` 一到，那条音符就**当刻**可以落进谱面。
///
/// ⭐ **口径与 [`pair_notes`] 逐条一致**：本类型只是把同一个配对规则搬进"一条一条喂"
/// 的形状，⛔ 不另立一套规则（判据
/// `incremental_pairing_matches_the_batch_path_message_by_message` 逐条比对两者）。
///
/// ⚠ `open` 是 `BTreeMap<u8, (u64, u8)>`（与批次版同型）—— 按 pitch 唯一，
/// 因此"同一 pitch 重触发"与批次版同判（前一条在新起点收尾）。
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
    ///
    /// ⚠ **必须有**：`midir` 的时间戳是**单调时钟**（零点是开机，不是会话开始）⇒
    /// 直接拿它换算会得到巨大的 tick。批次版做的是 `timestamp_us - origin_us`。
    origin_us: u64,
    /// ⭐ **工程当前速度**（会话开始时由调用方从工程取的快照，审计 #17）。
    ///
    /// ⚠ 与 `origin_us` 同为**会话参数**：开录那一刻定死，会话中途工程改速
    /// 不影响已开始的会话（否则同一条音符的前后半段会落在两把尺子上）。
    tempo: TempoMap,
}

impl IncrementalNoteRecorder {
    /// ⭐ 空记录器：`origin_us` 是会话起点（`midir` 时间戳的零点参照），
    /// `tempo` 是工程当前速度的快照（审计 #17）。
    ///
    /// ⛔ 不启动任何线程、⛔ 不读时钟（起点由调用方给，与 CLI 的 `--midi-in` 同源）。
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
    ///
    /// 口径与 [`pair_notes`] 的循环体**逐条相同**：
    /// * `0x9n` 且 `data2 > 0` ⇒ 开一条；同一 pitch 已有开着的 ⇒ 前一条在**新起点**收尾
    ///   （时长至少 1 tick）并计入 `restarted`；
    /// * `0x8n` **或** `0x9n` 且 `data2 == 0` ⇒ 闭合；
    /// * 其它 ⇒ 计入 `ignored`。
    pub fn consume(
        &mut self,
        timestamp_us: u64,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Option<CapturedNote> {
        // ⚠ 与批次版同一句：先减会话起点，再按会话速度换算（见 `origin_us` 的文档）。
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
                    // ⭐ 重触发：前一条在**新起点**收尾（与批次版同一条注释与口径）。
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
    ///
    /// 返回这一次收尾产出的音符条数（＝收尾前的开音符数）。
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
    ///
    /// ⚠ 必须在 [`Self::finish`] **之后**调用才有意义（否则 `unclosed` 记的是"此刻还开着"）。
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
}

impl NoteWriteReport {
    /// 一行可读摘要（`origin` 是全仓统一的可检索短名）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "midi-notes: notes={} track={} clip={} commit={} unclosed={} origin={}",
            self.notes,
            self.track_id.to_canonical_string(),
            self.clip_id.to_canonical_string(),
            self.commit.to_canonical_string(),
            self.unclosed,
            origin_short_name(OpOrigin::MidiInput),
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

/// ⭐ 把采到的音符写进工程：`Op::AddNote` × N ⇒ **一次**带来源的提交。
///
/// 目标选择与 `--import-midi` **共用**同一条规则（[`crate::import_midi`] 的 `destination`）：
/// `track = None` ⇒ 第一条**带 MIDI 片段**的非 master 音轨 ＋ 它的第一个 MIDI 摆放；
/// 没有这样的音轨 ⇒ 响亮拒绝，⛔ 不退化成"第一条非 master 音轨"。
/// `track = Some(_)` ⇒ 指定的那条音轨，但它同样必须有一个 MIDI 摆放。
///
/// ⛔ 本函数**不**自己造 `MidiNote` 的规则、⛔ 不绕过 `UndoPort` 直接改工程：
/// 编辑必须经过撤销图（否则"弹出来的音符"就不能撤销，也不能进提交史）。
///
/// 目标读的工程**就是端口里那一份**：`port.with_project` 现借现算，⛔ 不克隆 ——
/// 调用方再也不必先 `project.clone()` 一份快照进来（T-FIX-461）。借用只活在选目标这一段，
/// 提交之前已经放下，⛔ 不会在提交的 `borrow_mut()` 上撞车。权威后端没有共享句柄时
/// `with_project` 给一份快照（与调用方原来 `try_project()` 那一次克隆同一口径）；
/// 端口此刻没有活跃工程 ⇒ 响亮拒绝（`Refused`），⛔ 不静默按空工程选目标。
///
/// # Errors
///
/// [`MidiNoteError::NoNotes`]（一条音符都没有）、[`MidiNoteError::Destination`]
/// （没有带 MIDI 片段的非 master 音轨 / 指定音轨没有 MIDI 摆放）、
/// [`MidiNoteError::Refused`]（撤销端口拒绝这次提交 / 端口没有活跃工程）。
pub fn write_notes(
    port: &UndoPort,
    pairing: &PairingReport,
    track: Option<EntityId>,
    now_ms: u64,
) -> Result<NoteWriteReport, MidiNoteError> {
    if pairing.notes.is_empty() {
        return Err(MidiNoteError::NoNotes);
    }
    let (track_id, clip_id) = match port.with_project(|project| {
        destination(
            project,
            &MidiImportOptions {
                track_id: track,
                clip_id: None,
                ..Default::default()
            },
        )
    }) {
        Some(destination) => {
            destination.map_err(|error| MidiNoteError::Destination(error.to_string()))?
        }
        None => {
            return Err(MidiNoteError::Refused(
                "撤销端口此刻没有活跃工程".to_owned(),
            ));
        }
    };

    let mut ops: Vec<Op> = Vec::with_capacity(pairing.notes.len());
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
    })
}

/// ⭐ 实时腿的缺省落点：**第一条带 MIDI 片段的非 master 音轨**，取它的第一个 MIDI 摆放
/// （`BTreeMap` 键序 = 身份序 ⇒ 跨进程确定性）。
///
/// 与 `--import-midi` 的缺省目标**同一条规则**（复用 `import_midi::destination` 的判定）；
/// 没有带 MIDI 片段的非 master 音轨时**响亮拒绝**，⛔ 不回退到只带音频摆放的音轨。
///
/// ⭐ **实时腿的落点**：与 [`write_notes`] 的 `track = None` **同一条**规则
/// （[`crate::import_midi::destination`]）⇒ 听到的音与落谱的音在**同一条轨、同一个片段**上。
///
/// ⚠ 与 [`default_track`] 的差别：它只给试听渲染的音轨，不要求该轨有 MIDI 摆放；
/// 而**提交一条音符**需要 `(track_id, clip_id)` 且 clip 必须是 MIDI 片段
/// （`Op::AddNote` 的载荷要 `clip_id`）。两条规则用途不同，⛔ 不要互相替代。
///
/// # Errors
///
/// [`MidiNoteError::Destination`]（没有带 MIDI 片段的非 master 音轨，
/// 或指定音轨没有 MIDI 摆放）。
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
///
/// ⚠ 这**不是** `--import-midi` 的落点规则：后者还要求该轨有 MIDI 摆放；
/// 本函数只给 `--midi-in-render` 在未指定轨道时选一个渲染目标，因此不要求 MIDI 片段。
///
/// # Errors
///
/// [`MidiNoteError::Destination`]：工程里没有非 master 音轨。
pub fn default_track(project: &YebanProjectV1) -> Result<EntityId, MidiNoteError> {
    project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .ok_or_else(|| MidiNoteError::Destination("工程里没有非 master 的音轨".to_owned()))
}

/// 帧 ⇒ tick（**整数向下取整**；只用于离线渲染的**块边界**，⛔ 不是摆放时值）。
///
/// ⚠ ⭐ `#248`：tick → 帧的换算已**不在本模块**（唯一实现是
/// [`yeban_model::time_math::ticks_to_frames`]，四舍五入 + IEEE-754 固定求值顺序）。
/// 本函数保留整数算式，因为它的作用对象是 [`render_engine_offline`] 的**块尾**：
/// `block_end_frame = (i+1) × quantum`，只用它回答"这一块结束时是否已经越过某条
/// 事件的 tick"。这条判定不产出音频样本，也不落盘；保留整数 floor 让块边界与
/// 既有调度读数**逐字不变**（⛔ 不借收口之名改事件送达时刻）。
///
/// 摆放时值（录音落点、音频导入的 `durationTicks`）走的是模型层的
/// [`yeban_model::time_math::frames_to_ticks_ceil`]（**向上**取整），两者**语义不同**：
/// 那里 `ceil` 保证素材尾部不被切掉，这里 `floor` 只保证块边界不越过事件。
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
///
/// 它是 bridge／离线渲染共用的**整数速度单位**，⛔ 不是 tick↔帧的换算实现：
/// 那条换算在模型层 [`yeban_model::time_math`]（`f64` ＋ IEEE-754 固定顺序，
/// 跨平台逐位可复现，见该模块文档「为什么跨平台可复现」）。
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
///
/// 同一 tick 上 **NoteOff 先于 NoteOn**（`kind` 0 < 1）：重触发时先关旧声部再开新的，
/// ⛔ 不会让两个声部在同一 tick 上打架。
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
///
/// ⚠ 不是 `Eq`：`peak: f32`（浮点没有全序，⛔ 不假装有）。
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
    ///
    /// ⚠ 它是"谱面"与"声音"两条路**在报告里可区分**的一半：⭐ `midi-notes:` 行说的是
    /// "**写进工程**了几条"（可撤销 / 进提交史），本字段说的是"**这次声音里有几条现场音符**"
    /// —— 两者可以一有一无（只渲染不写谱面 / 只写谱面不渲染）⇒ ⛔ 报告必须说清。
    pub notes: usize,
    /// **合成器器件侧**累计触发的音符数（`EngineStats::poly_notes_triggered` 的**增量**）。
    ///
    /// ⚠ 它是"事件**真的**到了合成器"的见证：⛔ 不拿它单独举证发声（发声由
    /// `nonzero_samples`/`peak` 举证），但**两者一起**才排除"有声音但不是这些事件造成的"。
    pub poly_notes_triggered: u64,
    /// 落盘字节数（`None` = 只渲染没落盘）。
    pub bytes: Option<u64>,
    /// 持久化警告（T-FIX-2008422）：落盘时 rename 成功、目录项刷盘失败的文案；
    /// `None` = 完全落盘或没落盘。调用方（CLI）必须把它带进回执行，⛔ 不得静默丢弃。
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
///
/// ⚠ 定时精度 = **一个量子**（`DEFAULT_BLOCK_FRAMES` = 128 帧 ≈ 2.7 ms @48 kHz）：
/// 第 `q` 个量子渲染**之前**，把 tick 落在该量子**末尾之前**的事件整批写进环
/// ⇒ 事件在块边界生效。`EngineEvent` 本来就不带时间戳，这是引擎事件模型的既有边界。
///
/// # Errors
///
/// [`MidiNoteError::Empty`]（`frames == 0`）、[`MidiNoteError::NoNotes`]（调度表为空 ⇒
/// 必然静音 ⇒ 如实拒绝，⛔ 不写一个空 WAV 冒充成功）。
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

    // ⭐ **预热一个量子**（本机实测的必要步骤，⛔ 不是保险）：`EngineRuntime::render_block`
    // 的步骤顺序是「**① 出队并应用事件 → ② `snapshot.begin_block()` 武装快照/槽位」⇒
    // 在**第一个**块里，事件到达时槽位**还没武装** ⇒ `SynthEngine::note_on` 早退返回 false
    // ⇒ ⭐ **tick 0 的环音符会被丢掉**（实测：C4@tick0 不发声、它的 NoteOff 被记成
    // `orphan_note_offs`；E4@tick960 正常发声）。因为本函数是**离线**渲染 ⇒
    // 先推一个**空量子**（输出丢弃）把快照武装好，再开始记账 ⇒ tick 0 的音符也能发声。
    //
    // ⚠ 这是**绕行**，缺陷本体在引擎的步骤顺序（已作为发现登记在回报里）：
    // 真机（设备回调）里引擎在用户弹第一个音之前早就跑过许多块，因此现场不受影响；
    // 受影响的是"离线渲染从第 0 帧开始就推事件"这条用法。
    if !schedule.is_empty() {
        let mut warmup = vec![0.0_f32; block * usize::from(channels)];
        host.render_into(&mut warmup, channels, 1);
    }

    // ⭐ 见证的**基线**：读数取"推事件之前"的器件计数 ⇒ 报告的增量只归因于**本次推的事件**。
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
///
/// 量化与落盘走 [`crate::export_wav::write_interleaved_wav`]（`--export-wav` 的唯一实现），
/// 因此"同一个渲染结果"在两个导出器里是**同一串字节**。
///
/// # Errors
///
/// 见 [`render_engine_offline`]；外加 [`MidiNoteError::Wav`]（量化/落盘被拒，⛔ 不留半成品）。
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
        // ⚠ `--midi-in-render` 的位深**不在本切片的选择面里**（它没有 `--wav-*` 参数）：
        // 这里钉住 24-bit 整数 ⇒ 它的产物仍与 `--export-wav` 的缺省（24-bit）逐字节可比。
        BitDepth::Int24,
    )
    .map_err(MidiNoteError::Wav)?;
    report.bytes = Some(bytes);
    report.durability_warning = durability_warning;
    Ok(report)
}

/// ⭐ **音符 ⇒ 环 ⇒ WAV**（"声音"那一半的一次做完的入口；CLI 的 `--midi-in-render` 走它）。
///
/// ⭐ 为什么要有 notes 级的入口（而不是让调用方自己拼 `engine_schedule` + `render_to_wav`）：
/// 报告必须能说清"**这次声音里有几条现场音符**"（[`OfflineRenderReport::notes`]）——
/// 那是"谱面"与"声音"两条路在输出里**可区分**的一半（两者可以一有一无）。
///
/// # Errors
///
/// 见 [`render_engine_offline`] 与 [`render_to_wav`]。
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
///
/// ## 规则（与 `--midi-in` 的**端口**选择同一套 ⇒ 用户只学一次）
///
/// 1. 取值**全是十进制数字** ⇒ 按**序号**（非 master 音轨的身份序，`0` 起）；
/// 2. 否则按音轨**名字子串**（⭐ **大小写敏感**，与端口规则一致）；
/// 3. 命中 **0** 个 ⇒ [`MidiNoteError::NoSuchTrack`]（**列出可用音轨**）；
/// 4. 命中 **>1** 个 ⇒ [`MidiNoteError::AmbiguousTrack`]（**列出候选**、⛔ 不取第一条）。
///
/// # Errors
///
/// 见上 3 / 4。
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
            // ⭐ 落盘类 ⇒ 与 `--export-wav` 同一档；其余 ⇒ 与 `--midi-in` / `--import-midi` 同一桶。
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
mod tests {
    use super::*;
    use crate::undo::UndoSession;

    /// 60 BPM 恒定速度（旧判据的口径：它们钉的是 60 BPM 下的既有行为，
    /// 审计 #17 的兼容性承诺正是这一档逐位不变）。
    fn tempo_60() -> TempoMap {
        TempoMap::constant(60.0)
    }

    /// 一段**可判**的注入消息：C4 NoteOn → C4 NoteOff → E4 NoteOn（不闭合）＋ 一条 CC7。
    fn injected() -> Vec<(u64, u8, u8, u8)> {
        vec![
            (0, 0x90, 60, 100),
            (500_000, 0x80, 60, 0),
            (1_000_000, 0x90, 64, 90),
            (1_200_000, 0xB0, 7, 100), // CC7（非音符 ⇒ 被计数忽略）
        ]
    }

    /// 判据 ①（谱面）：⭐ **注入 N 条消息 ⇒ 成对出 N 条音符**，且音高 / 力度 / 起止 tick 逐项对得上。
    ///
    /// `0.5 s` 在 60 BPM 下 = 480 tick（960 PPQ）；未闭合的那条按**采集末尾 + 尾巴**收尾。
    #[test]
    fn pairing_turns_injected_messages_into_notes_with_exact_ticks() {
        let pairing = pair_notes(&injected(), 0, UNCLOSED_TAIL_TICKS, &tempo_60());
        assert_eq!(pairing.notes.len(), 2, "两条音符: {}", pairing.summary());
        assert_eq!(pairing.ignored, 1, "CC7 必须被计数忽略");
        assert_eq!(pairing.unclosed, 1, "E4 没有 NoteOff");
        assert_eq!(pairing.orphan_offs, 0);
        assert_eq!(pairing.restarted, 0);

        let c4 = pairing.notes[0];
        assert_eq!((c4.pitch, c4.velocity), (60, 100));
        assert_eq!(c4.start_tick, 0);
        let half_second = crate::midi_in::ticks_from_gap_us(500_000, &tempo_60());
        assert_eq!(c4.end_tick, half_second, "0.5 s 必须换算成 480 tick");
        assert_eq!(half_second, 480);

        let e4 = pairing.notes[1];
        assert_eq!((e4.pitch, e4.velocity), (64, 90));
        assert_eq!(
            e4.start_tick,
            crate::midi_in::ticks_from_gap_us(1_000_000, &tempo_60())
        );
        // ⭐ 未闭合的音符在**采集末尾**（最后一条消息的 tick）＋ 尾巴处收尾 —— ⛔ 不是
        // 从它自己的起点算尾巴：它一直按着，尾巴是"采集结束时它还没松开"的代价。
        let last_tick = crate::midi_in::ticks_from_gap_us(1_200_000, &tempo_60());
        assert_eq!(
            e4.end_tick,
            last_tick + UNCLOSED_TAIL_TICKS,
            "未闭合的按采集末尾 + 尾巴收尾"
        );
        assert!(e4.duration_ticks() >= 1);
    }

    /// 判据 ②（谱面）：⭐ `NoteOn(vel=0)` 必须被当作 NoteOff（running status 的常见写法），
    /// 且**重触发**会让前一条在新起点收尾（如实计数，⛔ 不丢）。
    #[test]
    fn a_zero_velocity_note_on_closes_and_a_retrigger_is_counted() {
        let messages = vec![
            (0, 0x90, 60, 100),
            (100_000, 0x90, 60, 0),  // vel=0 ⇒ NoteOff
            (200_000, 0x90, 60, 80), // 再按
            (300_000, 0x90, 60, 70), // 重触发（没先松开）
            (400_000, 0x80, 60, 0),  // 松开
            (500_000, 0x80, 72, 0),  // 孤儿 NoteOff
        ];
        let pairing = pair_notes(&messages, 0, UNCLOSED_TAIL_TICKS, &tempo_60());
        assert_eq!(pairing.notes.len(), 3, "{}", pairing.summary());
        assert_eq!(pairing.restarted, 1, "重触发必须计数");
        assert_eq!(pairing.orphan_offs, 1, "孤儿 NoteOff 必须计数");
        assert_eq!(pairing.unclosed, 0);
        assert_eq!(
            pairing.notes[0].end_tick,
            crate::midi_in::ticks_from_gap_us(100_000, &tempo_60())
        );
        assert_eq!(
            pairing.notes[1].end_tick,
            crate::midi_in::ticks_from_gap_us(300_000, &tempo_60())
        );
        assert_eq!(
            pairing.notes[2].end_tick,
            crate::midi_in::ticks_from_gap_us(400_000, &tempo_60())
        );
    }

    /// 判据（审计 #17 回归）：⭐ **120 BPM 下落点按 120 换算**（批次路）。
    ///
    /// 手算：120 BPM 一拍 0.5 秒 ⇒ 消息在 0 / 0.5 s / 1.0 s 处分别落在
    /// tick 0 / 960 / 1920。写死 60 BPM 的旧算式会给出 0 / 480 / 960
    /// （落点缩水 50%）⇒ 本判据在旧算式下必红。
    #[test]
    fn pairing_at_120_bpm_places_notes_on_the_120_grid() {
        let messages = vec![
            (0, 0x90, 60, 100),
            (500_000, 0x80, 60, 0),
            (1_000_000, 0x90, 64, 90),
            (1_500_000, 0x80, 64, 0),
        ];
        let pairing = pair_notes(
            &messages,
            0,
            UNCLOSED_TAIL_TICKS,
            &TempoMap::constant(120.0),
        );
        assert_eq!(pairing.notes.len(), 2, "{}", pairing.summary());
        assert_eq!(
            (pairing.notes[0].start_tick, pairing.notes[0].end_tick),
            (0, 960),
            "0.5 秒 @ 120 BPM = 一拍 = 960 tick"
        );
        assert_eq!(
            (pairing.notes[1].start_tick, pairing.notes[1].end_tick),
            (1_920, 2_880),
            "1.0–1.5 秒 @ 120 BPM = 第 2–3 拍"
        );
    }

    /// 判据（审计 #17 回归）：⭐ **变速映射分段走查**（批次路）。
    ///
    /// 工程：基准 60 BPM、tick 960 起 120 BPM。1.0 s 处是 tick 960（60 BPM
    /// 一秒一拍），其后再过 0.5 s（120 BPM 一拍）⇒ 1.5 s 处是 tick 1920。
    #[test]
    fn pairing_walks_the_projects_tempo_map() {
        let mut points = std::collections::BTreeMap::new();
        points.insert(960_u64, 120.0);
        let tempo = TempoMap::new(60.0, points);
        let messages = vec![(1_000_000, 0x90, 60, 100), (1_500_000, 0x80, 60, 0)];
        let pairing = pair_notes(&messages, 0, UNCLOSED_TAIL_TICKS, &tempo);
        assert_eq!(pairing.notes.len(), 1, "{}", pairing.summary());
        assert_eq!(
            (pairing.notes[0].start_tick, pairing.notes[0].end_tick),
            (960, 1_920),
            "变速点前按 60、变速点后按 120"
        );
    }

    /// 判据（审计 #17 回归）：⭐ **增量路同口径** —— 记录器吃会话速度快照，
    /// 120 BPM 下 0.5 s 处闭合的音符止于 tick 960（旧算式 480）。
    #[test]
    fn the_recorder_also_uses_the_session_tempo() {
        let mut recorder = IncrementalNoteRecorder::new(0, TempoMap::constant(120.0));
        assert!(recorder.consume(0, 0x90, 60, 100).is_none(), "开音符不闭合");
        let closed = recorder
            .consume(500_000, 0x80, 60, 0)
            .expect("NoteOff 必须当刻闭合");
        assert_eq!(
            (closed.start_tick, closed.end_tick),
            (0, 960),
            "0.5 秒 @ 120 BPM = 960 tick"
        );
    }

    /// 判据 ③（目标选择）：⭐ 序号 / 名字子串 / 0 命中 / >1 命中 —— 与 `--midi-in` 的
    /// **端口**规则同一套；⭐ 主总线**永远不可选**（它不是一个能收音符的目标）。
    #[test]
    fn the_track_selector_follows_the_same_rules_as_the_port_selector() {
        let project = yeban_model::samples::demo_project();
        let ids: Vec<EntityId> = project
            .tracks
            .keys()
            .copied()
            .filter(|id| *id != project.master_bus_track_id)
            .collect();
        assert_eq!(
            ids.len(),
            6,
            "演示夹具的非 master 音轨数变了 ⇒ 本判据需同步"
        );

        // ⭐ 缺省 = 第一条非 master（身份序）。
        assert_eq!(default_track(&project).expect("有音轨"), ids[0]);

        // ⭐ 全十进制 ⇒ 序号。
        assert_eq!(resolve_track(&project, "0").expect("序号 0"), ids[0]);
        assert_eq!(resolve_track(&project, " 5 ").expect("序号 5"), ids[5]);
        assert!(
            matches!(
                resolve_track(&project, "6"),
                Err(MidiNoteError::NoSuchTrack { .. })
            ),
            "越界的序号必须被拒"
        );
        // ⭐ 主总线不在候选里 ⇒ 它的名字选中不了。
        let master_name = &project
            .tracks
            .get(&project.master_bus_track_id)
            .expect("有主总线")
            .name;
        assert!(
            matches!(
                resolve_track(&project, master_name),
                Err(MidiNoteError::NoSuchTrack { .. })
            ),
            "主总线不可作为音符目标: {master_name}"
        );

        // ⭐ 名字子串（对中文名字同样成立：子串必须真的在里面）。
        let first_name = project.tracks.get(&ids[0]).expect("在").name.clone();
        assert_eq!(
            resolve_track(&project, &first_name).expect("唯一命中"),
            ids[0]
        );
        let error = resolve_track(&project, "没有这条轨").expect_err("0 命中必须报错");
        match &error {
            MidiNoteError::NoSuchTrack { available, .. } => {
                assert_eq!(available.len(), 6, "必须列出全部可用音轨");
                assert!(
                    available.contains(&first_name),
                    "清单里必须有它: {available:?}"
                );
            }
            other => panic!("必须是 NoSuchTrack，得到 {other:?}"),
        }
        // ⭐ 空串匹配**所有**音轨 ⇒ 歧义（⛔ 不默默取第一条）。
        assert!(
            matches!(
                resolve_track(&project, ""),
                Err(MidiNoteError::AmbiguousTrack { .. })
            ),
            "空选择器必须报歧义"
        );
        // ⭐ 没有音轨的工程：清单为空时**明说**，⛔ 不留空白。
        let empty = YebanProjectV1::default();
        let error = default_track(&empty).expect_err("没有音轨必须报错");
        assert!(error.to_string().contains("没有非 master"), "{error}");
        let error = resolve_track(&empty, "鼓").expect_err("没有音轨必须报错");
        assert!(error.to_string().contains("没有任何可用音轨"), "{error}");
        assert_eq!(error.exit_code(), crate::cli::EXIT_OPEN);
    }

    /// 判据 ④（**接线登记**，**文本钉住**）：⭐ 引擎侧**确有**两条 `EngineEvent` 音符分支 ＋
    /// `SynthEngine::note_on/note_off`，⭐ 且 **app 侧走的是它**（`--midi-in-render` 经
    /// [`render_to_wav`]）。
    ///
    /// ⚠ **这条判据的历史价值**：`eca718ab` 之前它钉的是"**未**接线"（事件进环只会全静音），
    /// 并在引擎接线的那一刻**变红提醒**（实测 panic 在 `src/midi_notes.rs:625`）；
    /// 现在翻成"**已**接线"，继续钉住**当前事实** —— 引擎把两条分支摘掉、或 app 侧把
    /// `--midi-in-render` 改回**不经环**的路径，本判据都会红。
    #[test]
    fn the_engine_event_note_path_is_wired_to_the_synth() {
        let runtime = include_str!("../../yeban-engine/src/rt.rs");
        let synth = include_str!("../../yeban-engine/src/synth.rs");

        // (a) 事件出队收集到 `scratch_events`，并在快照武装后（以及无快照兜底分支）
        //     对 `&scratch_events[post_seek_start..drained]` 消费音符事件，走真实音源派发。
        assert!(
            runtime.contains("events.drain_with(scratch_events"),
            "引擎实时线程必须通过 `events.drain_with(scratch_events, ...)` 出队环事件"
        );
        let note_dispatch_blocks: Vec<&str> = runtime
            .split("&scratch_events[post_seek_start..drained]")
            .skip(1)
            .collect();
        assert!(
            note_dispatch_blocks.len() >= 2,
            "引擎主分支与无快照兜底分支都必须消费 `&scratch_events[post_seek_start..drained]`，实际仅 {} 处",
            note_dispatch_blocks.len()
        );
        assert!(
            note_dispatch_blocks.iter().all(|block| {
                let scope = &block[..block.len().min(1200)];
                scope.contains("EngineEvent::NoteOn")
                    && scope.contains("EngineEvent::NoteOff")
                    && scope.contains("synth.note_on_with_sources")
                    && scope.contains("synth.note_off_with_sources")
            }),
            "引擎的实时事件派发路径必须在两条分支均消费 NoteOn/NoteOff 并转发给 `note_on_with_sources`/`note_off_with_sources`（⛔ 否则环里的音符不会发声）"
        );
        // (b) 合成器确有音符触发入口。
        assert!(
            synth.contains("pub fn note_on") && synth.contains("pub fn note_off"),
            "`SynthEngine` 必须提供 `note_on` / `note_off`"
        );
        // (c) ⭐ **app 侧走的是它**：本模块的渲染入口把事件写进环并推进引擎。
        let mine = include_str!("midi_notes.rs");
        assert!(
            mine.contains("host.send_engine_events(&batch)") && mine.contains("host.render_into("),
            "离线渲染必须经 `EngineHost::send_engine_events` + `render_into`（环 ⇒ 引擎）"
        );
        // (d) ⭐ CLI 的 `--midi-in-render` 走的是本模块的环路径（⛔ 不是别的路）。
        assert!(
            include_str!("cli.rs").contains("crate::midi_notes::render_notes_to_wav("),
            "`--midi-in-render` 必须经 `midi_notes::render_notes_to_wav()`（环路径）"
        );
    }

    /// 判据 ⑤（**调度表**）：⭐ 音符 ⇒ 事件表：每个音符两条，按 tick 升序，
    /// 同一 tick 上 **NoteOff 先于 NoteOn**（重触发不允许两个声部打架）。
    #[test]
    fn the_engine_schedule_orders_offs_before_ons_at_the_same_tick() {
        let track = EntityId::new();
        let notes = vec![
            CapturedNote {
                pitch: 60,
                channel: 0,
                velocity: 100,
                start_tick: 0,
                end_tick: 480,
            },
            CapturedNote {
                pitch: 60,
                channel: 0,
                velocity: 90,
                start_tick: 480,
                end_tick: 960,
            },
        ];
        let schedule = engine_schedule(&notes, track);
        assert_eq!(schedule.len(), 4, "两条音符 ⇒ 4 条事件");
        assert_eq!(schedule[0].0, 0);
        assert!(matches!(
            schedule[0].1,
            EngineEvent::NoteOn {
                pitch: 60,
                velocity: 100,
                ..
            }
        ));
        assert_eq!(schedule[1].0, 480);
        assert!(
            matches!(schedule[1].1, EngineEvent::NoteOff { pitch: 60, .. }),
            "同一 tick 必须先关旧声部: {:?}",
            schedule[1]
        );
        assert!(
            matches!(schedule[2].1, EngineEvent::NoteOn { velocity: 90, .. }),
            "再开新声部: {:?}",
            schedule[2]
        );
        assert_eq!(schedule[3].0, 960);
        assert!(matches!(schedule[3].1, EngineEvent::NoteOff { .. }));
    }

    /// 判据 ⑥（**时间口径**）：⭐ tick → 帧的唯一实现在模型层；本模块只保留
    /// **块边界**用的整数 floor 反向（[`frames_to_ticks`]）。
    ///
    /// `#248` 之前这里有一份整数 `frames_per_tick` / `ticks_to_frames` 副本 ——
    /// 它在 48 kHz/72 BPM 这类除不尽的网格上按 **floor(帧/tick)** 累计误差
    /// （`tick=168`：副本 6888，模型 7000），且产品路径上唯一的使用者是本文件
    /// 自己的测试。删掉它之后，"某条路径偷偷绕开模型"会直接编译失败。
    #[test]
    fn the_tick_frame_conversion_comes_from_the_model() {
        // 48 kHz / 120 BPM：960 tick = 0.5 s = 24000 帧（模型层四舍五入）。
        assert_eq!(
            yeban_model::time_math::ticks_to_frames(960, 120.0, MODEL_PPQ, 48_000),
            Some(24_000)
        );
        assert_eq!(frames_to_ticks(24_000, 48_000, 120_000), 960);
        for tick in [0_u64, 1, 7, 960, 3_840] {
            let frames = yeban_model::time_math::ticks_to_frames(tick, 120.0, MODEL_PPQ, 48_000)
                .expect("合法速度/采样率");
            assert_eq!(frames_to_ticks(frames, 48_000, 120_000), tick, "往返一致");
        }
        // 44.1 kHz 的半帧：模型层给 7718；旧整数副本给 168 × 45 = 7560。
        assert_eq!(
            yeban_model::time_math::ticks_to_frames(168, 60.0, MODEL_PPQ, 44_100),
            Some(7_718)
        );
    }

    /// 判据 ⑦（**时间口径**）：⭐ 本模块的 `bpm_millis` 与 `bridge` 投影**逐值相同**
    /// （⛔ 不许两个模块各写一份速度口径）。
    #[test]
    fn bpm_millis_agrees_with_the_bridge_projection() {
        for bpm in [60.0_f64, 120.0, 128.5, 174.999] {
            let project = YebanProjectV1 {
                bpm,
                ..yeban_model::samples::filled_project()
            };
            let view = crate::bridge::ViewState::from_project(&project).expect("投影");
            assert_eq!(bpm_millis(bpm), view.bpm_millis, "bpm={bpm} 口径必须一致");
        }
        assert_eq!(bpm_millis(f64::NAN), 120_000);
        assert_eq!(bpm_millis(0.0), 120_000);
    }

    /// 判据 ⑧（**声音那一半的反向对照**）：⭐ 空调度表 / 0 帧必须**如实拒绝**
    /// （⛔ 不渲染一个空 WAV 冒充成功）。
    #[test]
    fn an_empty_schedule_is_refused_instead_of_rendering_silence() {
        let mut host = EngineHost::new();
        assert_eq!(
            render_engine_offline(&mut host, &[], 256, 2, 48_000, 120_000).unwrap_err(),
            MidiNoteError::NoNotes
        );
        let track = EntityId::new();
        let schedule = engine_schedule(
            &[CapturedNote {
                pitch: 60,
                channel: 0,
                velocity: 100,
                start_tick: 0,
                end_tick: 480,
            }],
            track,
        );
        assert!(matches!(
            render_engine_offline(&mut host, &schedule, 0, 2, 48_000, 120_000).unwrap_err(),
            MidiNoteError::Empty(_)
        ));
        assert_eq!(MidiNoteError::NoNotes.exit_code(), crate::cli::EXIT_OPEN);
    }

    /// ⭐ 把工程里**所有 MIDI 音符**归一成可比的字段（`EntityId` 是随机的 ⇒ ⛔ 不比它）。
    fn project_note_fields(project: &YebanProjectV1) -> Vec<(u64, u8, u64, u8)> {
        let mut out: Vec<(u64, u8, u64, u8)> = project
            .clip_pool
            .values()
            .filter_map(|entry| match &entry.content {
                yeban_model::ClipContent::Midi { notes } => Some(notes.values()),
                _ => None,
            })
            .flatten()
            .map(|note| {
                (
                    note.start_tick,
                    note.pitch,
                    note.duration_ticks,
                    note.velocity,
                )
            })
            .collect();
        out.sort_unstable();
        out
    }

    /// ⭐ **增量配对器与批次路径逐条一致**（这是本片最重要的判据）。
    ///
    /// 口径：同一条消息表分别喂给两条路 ⇒ 产出的音符**逐字段相同**，
    /// 且 `Op::AddNote` 的**数量与字段**也相同（`EntityId` 除外，它是随机的）。
    #[test]
    fn incremental_pairing_matches_the_batch_path_message_by_message() {
        // ⚠ 用**非零**会话起点：这能抓出"忘了减 origin_us"（那会让 tick 巨大）。
        let origin_us = 7_000_000_u64;
        let mut messages = injected();
        for (t, _, _, _) in &mut messages {
            *t = t.saturating_add(origin_us);
        }
        // 再补几条边界：重触发、力度 0 的 NoteOn、孤立 NoteOff、非音符消息。
        messages.push((origin_us + 1_300_000, 0x90, 60, 110)); // 重触发 C4（还开着？已在上一条闭合）
        messages.push((origin_us + 1_400_000, 0x90, 60, 0)); // 力度 0 的 NoteOn = NoteOff
        messages.push((origin_us + 1_500_000, 0x80, 72, 0)); // 孤立 NoteOff
        messages.push((origin_us + 1_600_000, 0xE0, 0, 0)); // 弯音（非音符）

        let tempo = TempoMap::constant(120.0);
        let batch = pair_notes(&messages, origin_us, UNCLOSED_TAIL_TICKS, &tempo);

        let mut recorder = IncrementalNoteRecorder::new(origin_us, tempo);
        let mut closed_on_arrival = 0_usize;
        for (timestamp_us, status, data1, data2) in &messages {
            if recorder
                .consume(*timestamp_us, *status, *data1, *data2)
                .is_some()
            {
                closed_on_arrival += 1;
            }
        }
        let unclosed = recorder.finish(UNCLOSED_TAIL_TICKS);
        let incremental = recorder.report(unclosed);

        // ① 音符逐字段相同。
        assert_eq!(
            incremental.notes, batch.notes,
            "增量的音符必须与批次逐字段相同"
        );
        // ② 计数读数相同。
        assert_eq!(incremental.unclosed, batch.unclosed, "unclosed");
        assert_eq!(incremental.orphan_offs, batch.orphan_offs, "orphan_offs");
        assert_eq!(incremental.restarted, batch.restarted, "restarted");
        assert_eq!(incremental.ignored, batch.ignored, "ignored");
        assert_eq!(
            closed_on_arrival,
            batch.notes.len() - batch.unclosed,
            "到达即闭合的条数"
        );

        // ③ tick 是**会话相对**的（⛔ 不是巨大值）⇒ 抓"忘了减 origin_us"。
        assert!(
            !incremental.notes.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(
            incremental.notes.iter().all(|n| n.end_tick < 10_000),
            "tick 必须是会话相对的: {:?}",
            incremental.notes
        );
    }

    /// ⭐ 走到**落进工程**那一层：增量路与批次路写出的音符**逐字段相同**。
    ///
    /// ⚠ 比较的是**工程的音符**（可观察面），⛔ 不是 `Op` 列表 —— `UndoPort` 不暴露
    /// 待提交的 op，而"音符有没有真的落进谱面"才是这条能力要的读数。
    #[test]
    fn incremental_recording_writes_the_same_notes_as_the_batch_path() {
        const NOW: u64 = 0;
        let origin_us = 1_000_000_u64;
        let messages: Vec<(u64, u8, u8, u8)> = injected()
            .iter()
            .map(|(t, s, d1, d2)| (t + origin_us, *s, *d1, *d2))
            .collect();

        let project = yeban_model::samples::demo_project();
        let track = project
            .tracks
            .values()
            .find(|t| t.kind == yeban_model::TrackKind::Midi)
            .expect("样本里必须有 MIDI 音轨")
            .id;

        // ---- 批次路 ----
        let batch = pair_notes(&messages, origin_us, UNCLOSED_TAIL_TICKS, &project.tempo());
        let batch_port = UndoPort::new(
            UndoSession::open("<判据>", "yeban-app", project.clone(), NOW).expect("打开"),
        );
        let batch_report = write_notes(&batch_port, &batch, Some(track), NOW).expect("批次落谱");

        // ---- 增量路 ----
        let mut recorder = IncrementalNoteRecorder::new(origin_us, project.tempo());
        for (t, s, d1, d2) in &messages {
            recorder.consume(*t, *s, *d1, *d2);
        }
        let unclosed = recorder.finish(UNCLOSED_TAIL_TICKS);
        let incremental = recorder.report(unclosed);
        let inc_port = UndoPort::new(
            UndoSession::open("<判据>", "yeban-app", project.clone(), NOW).expect("打开"),
        );
        let inc_report = write_notes(&inc_port, &incremental, Some(track), NOW).expect("增量落谱");

        assert_eq!(inc_report.notes, batch_report.notes, "写入条数");
        assert_eq!(
            project_note_fields(&inc_port.project()),
            project_note_fields(&batch_port.project()),
            "两条路写进工程的音符必须逐字段相同"
        );
        // 冷对照：工程里确实**多出了**音符（否则上面的相等可能是"两边都没写"）。
        assert!(
            !project_note_fields(&inc_port.project()).is_empty(),
            "工程里必须真的多出音符"
        );
    }

    /// ⭐ 一个真 `MidiInState` ＋ 真 `UndoPort` ＋ 真工程的组（提交路径的判据用）。
    fn live_state_and_port() -> (crate::host::MidiInState, UndoPort, YebanProjectV1) {
        use crate::undo::UndoSession;
        let project = yeban_model::samples::filled_project();
        let port = UndoPort::new(
            UndoSession::open("<判据>", "yeban-app", project.clone(), 0).expect("打开"),
        );
        (crate::host::MidiInState::new(), port, project)
    }

    /// ⭐ 造一条要提交的音符（车道只装**已配对**的结果 ⇒ 判据直接造它）。
    fn live_note(pitch: u8, start_tick: u64) -> CapturedNote {
        CapturedNote {
            pitch,
            channel: 0,
            velocity: 100,
            start_tick,
            end_tick: start_tick + 240,
        }
    }

    /// 判据（T-FIX-355）：给了**选中轨**的提示，实时落点就落在它上面（该轨的 MIDI 片段），
    /// ⛔ 不再固定首条非主轨；提示指向音频轨时结构化拒绝，不会把音符写进音频片段。
    #[test]
    fn the_live_destination_follows_the_track_hint() {
        let project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        let (track, clip) = project
            .tracks
            .iter()
            .filter(|(id, _)| **id != master)
            .find_map(|(id, track)| {
                track
                    .clips
                    .values()
                    .find(|placement| {
                        matches!(
                            project
                                .clip_pool
                                .get(&placement.clip_id)
                                .map(|e| &e.content),
                            Some(yeban_model::ClipContent::Midi { .. })
                        )
                    })
                    .map(|placement| (*id, placement.clip_id))
            })
            .expect("演示工程有带 MIDI 片段的非主轨");
        assert_eq!(
            live_destination(&project, Some(track)).expect("提示轨可用"),
            (track, clip),
            "实时落点必须跟随选中轨"
        );

        let audio_only = project
            .tracks
            .iter()
            .filter(|(id, _)| **id != master)
            .find(|(_, track)| {
                !track.clips.is_empty()
                    && track.clips.values().all(|placement| {
                        !matches!(
                            project
                                .clip_pool
                                .get(&placement.clip_id)
                                .map(|e| &e.content),
                            Some(yeban_model::ClipContent::Midi { .. })
                        )
                    })
            })
            .map(|(id, _)| *id);
        if let Some(track) = audio_only {
            let error = live_destination(&project, Some(track))
                .expect_err("只剩音频摆放的轨不能当 MIDI 落点");
            assert!(
                error.to_string().contains("MIDI 片段"),
                "拒绝文案须点名 MIDI 片段，实际: {error}"
            );
        }
    }

    /// ⭐ **接线判据 ①**：车道里有**一条**已配对音符 ⇒ 心跳的一次提交**恰**落**一条**音符，
    /// 且**恰一步**撤销就能把它拿掉（⭐ 这就是"弹一个音 = 一步撤销"）。
    ///
    /// 这一条读的是**产品路径上的那一个**函数（[`crate::host::MidiInState::commit_live_notes`]），
    /// ⛔ 不是判据里另写一段。
    #[test]
    fn the_live_note_lane_commits_one_note_per_completion() {
        use crate::host::LiveNoteCommit;
        let (state, port, project) = live_state_and_port();
        let (track, clip) = live_destination(&project, None).expect("样本工程有落点");
        let before = project_note_fields(&port.project());

        // 会话线程那一半：把**一条**已配对音符放进车道。
        assert_eq!(state.note_lane().push(live_note(60, 0)), 1, "车道必须收下");
        assert_eq!(state.note_lane_pending(), 1);

        let target = LiveNoteCommit {
            port: &port,
            track_id: track,
            clip_id: clip,
            now_ms: || 0,
        };
        let report = state.commit_live_notes(&target);
        assert_eq!(report.committed, 1, "本跳必须提交恰好一条");
        assert_eq!(report.refused, 0);
        assert_eq!(report.pending, 0, "提交后车道必须清空");

        let after = project_note_fields(&port.project());
        assert_eq!(after.len(), before.len() + 1, "工程必须恰多一条音符");
        let added: Vec<_> = after
            .iter()
            .filter(|field| !before.contains(field))
            .cloned()
            .collect();
        assert_eq!(
            added,
            vec![(0, 60, 240, 100)],
            "落进去的必须是那一条: {added:?}"
        );

        // ⭐ **一步撤销就把它拿掉**（每条音符一次提交 ⇒ 一步撤销）。
        port.perform(crate::undo::UiAction::Undo);
        assert_eq!(
            project_note_fields(&port.project()),
            before,
            "一步撤销必须**恰好**回到原状"
        );
    }

    /// ⭐ **接线判据 ②（控制臂）**：车道**空**时，提交函数一位不动工程，且两边的读数都是零。
    ///
    /// 没有这条，判据 ① 的"多了一条音符"可能只是**别的东西**造成的。
    #[test]
    fn the_live_note_lane_is_silent_without_events() {
        use crate::host::LiveNoteCommit;
        let (state, port, project) = live_state_and_port();
        let (track, clip) = live_destination(&project, None).expect("样本工程有落点");
        let before = serde_json::to_vec(&port.project()).expect("序列化");

        let target = LiveNoteCommit {
            port: &port,
            track_id: track,
            clip_id: clip,
            now_ms: || 0,
        };
        let report = state.commit_live_notes(&target);
        assert_eq!(report.committed, 0, "空车道不许提交");
        assert_eq!(report.pending, 0);
        assert_eq!(
            serde_json::to_vec(&port.project()).expect("序列化"),
            before,
            "控制臂：空车道时工程必须**逐字节不变**"
        );
        // ⚠ 用一次真提交证明这条控制臂不空转（否则"没变"可能是"根本没接线"）。
        assert_eq!(state.note_lane().push(live_note(62, 480)), 1);
        assert_eq!(
            state.commit_live_notes(&target).committed,
            1,
            "同一条路必须能提交"
        );
    }

    /// ⭐ **接线判据 ③**：车道**满了如实计数**（⭐ ⛔ 不静默丢），且积压**看得见**。
    #[test]
    fn the_live_note_lane_reports_overflow_instead_of_dropping_silently() {
        use crate::midi_in::{LIVE_NOTE_LANE_CAPACITY, NoteLane};
        let lane = NoteLane::new();
        // 先塞满。
        for index in 0..LIVE_NOTE_LANE_CAPACITY {
            assert_eq!(
                lane.push(live_note(60, index as u64)),
                1,
                "第 {index} 条必须收下"
            );
        }
        assert_eq!(lane.pending(), LIVE_NOTE_LANE_CAPACITY, "积压看得见");
        // 再塞一条 ⇒ 收不下、**如实计数**、且积压**不涨**。
        assert_eq!(lane.push(live_note(72, 0)), 0, "满了必须如实拒绝");
        assert_eq!(lane.refused(), 1, "收不下的条数必须被记下");
        assert_eq!(lane.pending(), LIVE_NOTE_LANE_CAPACITY, "满了之后不许再涨");
    }
}

/// T-FIX-578：同音高、不同通道的两对 NoteOn/NoteOff 必须各成一条音符
/// （批次版与增量版同一口径）。
#[cfg(test)]
mod channel_pairing_tests {
    use super::*;
    use yeban_model::time_math::TempoMap;

    #[test]
    fn same_pitch_on_two_channels_pairs_independently() {
        let messages = [
            (0u64, 0x90u8, 60u8, 100u8),
            (0, 0x91, 60, 80),
            (500_000, 0x90, 60, 0),
            (500_000, 0x91, 60, 0),
        ];
        let report = pair_notes(&messages, 0, UNCLOSED_TAIL_TICKS, &TempoMap::constant(60.0));
        assert_eq!(report.notes.len(), 2, "两个通道各一条，⛔ 不合并成一条");
        let mut channels: Vec<u8> = report.notes.iter().map(|note| note.channel).collect();
        channels.sort_unstable();
        assert_eq!(channels, vec![0, 1]);
        assert!(
            report
                .notes
                .iter()
                .all(|note| note.pitch == 60 && note.duration_ticks() == 480),
            "两条都必须保留各自 480 tick 的时值"
        );

        let mut recorder = IncrementalNoteRecorder::new(0, TempoMap::constant(60.0));
        for (timestamp, status, data1, data2) in messages {
            recorder.consume(timestamp, status, data1, data2);
        }
        let notes = recorder.notes();
        assert_eq!(notes.len(), 2, "增量版与批次版同口径");
        let mut channels: Vec<u8> = notes.iter().map(|note| note.channel).collect();
        channels.sort_unstable();
        assert_eq!(channels, vec![0, 1]);
        assert!(notes.iter().all(|note| note.duration_ticks() == 480));
    }
}

/// T-FIX-578：录制落谱时 channel 必须等于输入通道（⛔ 不恒 None）。
#[cfg(test)]
mod live_channel_commit_tests {
    use super::*;
    use crate::host::{LiveNoteCommit, MidiInState};
    use crate::undo::{UndoPort, UndoSession};
    use yeban_model::samples::demo_project;

    #[test]
    fn recorded_notes_keep_their_input_channel() {
        let project = demo_project();
        let master = project.master_bus_track_id;
        let (track_id, clip_id) = project
            .tracks
            .iter()
            .filter(|(id, _)| **id != master)
            .find_map(|(id, track)| {
                track
                    .clips
                    .values()
                    .find(|placement| {
                        matches!(
                            project
                                .clip_pool
                                .get(&placement.clip_id)
                                .map(|entry| &entry.content),
                            Some(yeban_model::ClipContent::Midi { .. })
                        )
                    })
                    .map(|placement| (*id, placement.clip_id))
            })
            .expect("演示工程有 MIDI 片段");
        let port = UndoPort::new(
            UndoSession::open("<channel>", "yeban-app", project, 0).expect("打开会话"),
        );
        let state = MidiInState::new();
        assert_eq!(
            state.note_lane().push(CapturedNote {
                pitch: 60,
                channel: 9,
                velocity: 100,
                start_tick: 0,
                end_tick: 240,
            }),
            1
        );
        let target = LiveNoteCommit {
            port: &port,
            track_id,
            clip_id,
            now_ms: || 0,
        };
        assert_eq!(state.commit_live_notes(&target).committed, 1);
        let after = port.try_project().expect("工程仍可读");
        let channel_recorded = after
            .clip_pool
            .get(&clip_id)
            .and_then(|entry| entry.content.notes())
            .is_some_and(|notes| notes.values().any(|note| note.channel == Some(9)));
        assert!(
            channel_recorded,
            "录制后必须有一颗 channel = 9 的音符（输入通道）"
        );
    }
}
