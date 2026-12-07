//! `yeban_propose_section` 的**章节配器骨架 + 声部连接**生成器 [MCP-TOOL-005]。
//!
//! ## 这一层到底是什么
//!
//! 规范 §7.2 对 `yeban_propose_section` 的要求是"在隔离分支 `ai/proposal-{ulid}`
//! 创建**章节配器骨架**与**声部连接**"。在 `ADR-0001` **D27**（= `HD-12`，2026-10-04 追认）
//! 把 `Op` 全集从 23 扩到 27 之后，这两件事在操作日志层**已经可以表达**：
//!
//! | §7.2 的能力 | 用哪个真实存在的 `Op` 表达 |
//! | :--- | :--- |
//! | 配器骨架里的**片段** | [`Op::AddClip`]（把片段池条目放进 `clip_pool`）+ [`Op::AddClipPlacement`]（摆到声部音轨上） |
//! | 段落 | [`Op::SetSection`]（`old_section: None` 即新建） |
//! | 声部音轨 | [`Op::AddTrack`] |
//! | **声部连接** | [`Op::AddRoutingNode`]（把声部放进 `routing_graph.nodes`）+ [`Op::ConnectRouting`]（声部 → 主总线） |
//!
//! 因此本模块**不再**上报 `unwired = ["clipPoolEntries","routingEdges"]` ——
//! 那个说法建立在"`Op` 全集缺 4 个变体"的**过期事实**上（见 `ADR-0001` D43：
//! 1.0.0 之前没有兼容包袱，过期假设该删就删）。仍然真实存在的缺口只有一处，
//! 且它是**输入侧**而不是操作侧的：`clip_pool` 里必须有**可用材料**
//! （MIDI 且至少一个音符）才能配器 —— 没有任何 MCP 工具能凭空造出片段池条目，
//! 所以缺材料时**如实报 `CLIP_NOT_FOUND` 并说明缺什么**，绝不假装成功、
//! 也绝不退回一个含糊的 `unwired`（见 §[`BuildCode`] 与 `docs/ledger/propose-section-notes.md`）。
//!
//! ## 为什么单独一个模块（零重依赖 ⇒ 本机可真跑）
//!
//! `yeban-mcp` 传递性地依赖 `yeban-render` / `yeban-decode`（rayon/hound/midly/
//! symphonia/rubato），本机根本编不动（`AGENTS.md` §5 的本机纪律）。而"骨架长什么样、
//! 声部连到哪、逆操作能不能逐字节回退"这几件事**只**需要 `yeban-model` + `serde_json`。
//! 把它们抽到这里，就能用裸 `rustc --edition 2024 --test`（判据脚手架
//! `crates/yeban-mcp/verify/section_pure.rs`）在本机**真的执行**
//! —— 与 `ADR-0001` **D28** 第 1 条（纯函数投影层 + 零重依赖模块）同一手法。
//!
//! 本模块**没有** `use crate::…`：它不知道 `Fault` / `ErrorCode` / `Domain` 的存在，
//! 只吐 [`BuildFault`]，由 [`super::section`] 做**唯一一次**错误码映射。
//!
//! ## 材料从哪来（本线裁决，登记为 needs-6 的同类本地决策）
//!
//! 每个声部拿一条**新**片段池条目（[`Op::AddClip`] 的产物），其**内容**取自工程里
//! 已有的可用材料：
//!
//! - 材料 = `clip_pool` 里 [`ClipContent::Midi`] 且**至少一个音符**的条目（按 `BTreeMap`
//!   键序，即确定序）；空 MIDI 片段**不是**材料（它不携带任何音乐内容）；
//! - 第 `i` 个声部取 `materials[i % materials.len()]`（轮转；声部数可以多于材料数）；
//! - 若调用给了 `scale`，材料按**等音类移调**到该调的主音
//!   （`delta = (tonic_pc - 材料最低音的音级) mod 12`，超出 `0..=127` 时做**八度折叠**
//!   ⇒ 音级不丢、音域始终合法）；不给 `scale` 则原样拷贝（`delta = 0`）；
//! - 每个音符在**新片段里**拿到一个新身份（`note:{clip_id}:{原身份}`），因此同一份材料
//!   被多个声部使用时不会出现"两个片段共享同一个音符身份"。
//!
//! 这不是"凭空造音乐"：音符、时值、力度、表现力字段都来自工程里**真实存在**的材料，
//! 本层只做音级平移（含**音阶内收拢**）与身份派生。
//!
//! ## 第二条材料来源：`materialSource: "theory"`（`ADR-0016`）
//!
//! 上面的 `'project'` 路径只装配工程里已有的材料，空 `clip_pool` 时它是**死锁**的
//! （`CLIP_NOT_FOUND`）。`ADR-0016` 因此加了一条**显式 opt-in** 的理论生成路径：
//!
//! `Progression::expand`（罗马数字走向在目标调式上展开成整数 tick 的 `ChordSpan`）
//! → `voice_leading::realize`（束搜索给出确定性的声部进行）
//! → 每个声部一张 `BTreeMap<EntityId, MidiNote>`，装进各自的 `Op::AddClip`。
//!
//! - 目标调式：调用给了 `scale` 就用它；否则取流派 `primary_scale(C)`；
//! - 走向：`progression` 覆盖 > 流派 `progression_at(0)` > `"I-V-vi-IV"`；
//! - 声部数 / 声部名 / 音轨 / 摆放 / 路由装配与 `'project'` 路径**同一套**；
//! - 失败（走向/音阶/声部连接）映射到 `INVALID_PARAMETER_RANGE`，不泄漏 `TheoryError`。
//!
//! 缺省（`None` / `"project"`）时本节的逻辑**一个字节都不参与** —— 兼容性契约见
//! `ADR-0016` D2。
//!
//! ## 鼓组与旋律（`ADR-0017`，只挂在 `'theory'` 路径上）
//!
//! `includeDrums` / `includeMelody` 是理论生成路径的两个 **opt-in** 追加声部：
//!
//! - 鼓组：`GenreRule::drum_pattern`（缺失时退到 `swung_styled_drum_pattern`）
//!   的每个 `DrumHit` → 一条 GM 打击乐音符（36/38/42/51），时值固定 120 tick，
//!   力度按 `accent` 分两档（缺省 112/96，`ADR-0037` 起可由 `velocityMax`/`velocityMin` 改）；
//! - 旋律：`GenreRule::rhythm_grid` 的网格上，`melody_over_chords` 在**同一份**
//!   `ChordSpan` 上生成，时值/起点与网格对齐，力度按 `chord_tone` 分两档（同上）；
//! - 两条声部与和声声部共用同一套 `AddTrack` / `AddClip` / `AddClipPlacement` /
//!   `AddRoutingNode` / `ConnectRouting` 装配，因此路由图仍是 DAG。
//!
//! 任何一项在 `'project'` 路径上被置 `true` ⇒ `INVALID_PARAMETER_RANGE`
//! （`data.hint` 指出要补 `materialSource: "theory"`）；两项缺省时行为与
//! `ADR-0016` 逐字节相同。
//!
//! ## 乐理语义从哪来（`ADR-0001` **D49** ⇒ 关闭 needs-6）
//!
//! 本模块此前把风格表与调式表写成**本地常量**（`STYLE_PRESETS` 4 行 / `MODES` 12 行），
//! 于是 `scale` 只用到**主音音级**，`D dorian` ≡ `D minor`（`line/propose-section` 的
//! needs-9 如实登记的缩水）。D49 的裁决是"由 MCP 侧按需消费 `yeban-theory` 的既有能力，
//! 并按需**不复制**它的逻辑"，因此本模块现在长这样：
//!
//! | 语义 | 唯一来源（`yeban-theory`，**只读**） | 本模块做什么 |
//! | :--- | :--- | :--- |
//! | 风格预设的**合法集合** | [`GenreLibrary::ids`] / [`GenreLibrary::get`]（182 条流派规则） | 只做"查到就返回、查不到就 `StyleNotFound`"的映射，`availablePresets` 直接回 theory 的清单 |
//! | 调式（音阶的**内部结构**） | [`ScaleKind::parse`] / [`ScaleKind::name`] | 只做"用户文本 → theory 的 `ScaleKind`"的解析与回显；不再维护第二份调式表 |
//! | 调式（**音级集合**） | [`TheoryScale::pitch_classes`] / [`TheoryScale::contains`] | 材料音高不在目标音阶里时**收拢**到最近的音阶音（平局优先下行）；这就是 `D dorian` ≠ `D minor` 的来源 |
//! | 风格 → **声部数** | [`GenreRule::primary_scale`] + [`Progression::parse`] + [`Progression::chords`] + [`Chord::pitch_classes`] | 取该流派**全部典型走向**里和弦构成音数的最大值（三和弦 ⇒ 3，七和弦 ⇒ 4）。"构成音数就是声部数"是**本层的配器政策**（读法），**数据**全部来自 theory |
//! | 声部**名字** | **没有** —— `yeban-theory` 全 crate 没有乐器/声部命名概念（`grep -rn instrument` 零命中） | 保留本地角色词表 `Bass/Alto/Soprano`、`Bass/Tenor/Alto/Soprano`（低 → 高，与 theory 的声部序一致）。这一条**如实登记为 needs**，不假装它是 theory 给的 |
//!
//! 边界声明（**不许**越过的三条）：
//!
//! 1. 本模块**不复制** theory 的音阶间隔、和弦公式、走向展开或声部连接逻辑；
//!    它只调用公开 API（`ScaleKind::parse` 里那张间隔表是 theory 的实现细节）。
//! 2. 本模块**不改** `crates/yeban-theory/**`。发现它缺能力时写 needs
//!    （见 `docs/ledger/theory-wiring-notes.md` §6），不动它的源码。
//! 3. 错误语义**不许**因为换来源而放松：未知风格仍然是 `STYLE_NOT_FOUND`，
//!    只是判定它的那一次调用从"查本地常量"换成了 `GenreLibrary::get`（判据钉住）。
//!
//! 依赖边 `yeban-mcp → yeban-theory` 由 `crates/yeban-mcp/Cargo.toml` 声明；
//! 判据 ⑥ 用"若未接线则编译失败"的方式证明它真的在（本模块 `use yeban_theory::…`
//! 一旦失去这条边，`cargo` 与裸 `rustc` 都编不过）。

use std::collections::BTreeMap;

use serde_json::{Value, json};

use yeban_model::builtin_instrument::{builtin_instrument_device, is_instrument_source_param};
use yeban_model::drums::{consumes_drum_param, default_drum_device, incomplete_drum_note_map};
use yeban_model::music::{MIDI_PITCH_MAX, MIDI_VELOCITY_MAX};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceKind, EntityId, LoopConfig, MidiNote,
    ModelError, Op, PPQ, RoutingEdge, RoutingGraph, RoutingKind, SectionV3, TrackKind, TrackV3,
    YebanProjectV1,
};

// `yeban-theory` 的公开面（本模块**只读**它，不复制它的逻辑）。
// 逐个 API 的签名与用途见 `docs/ledger/theory-wiring-notes.md` §2。
use yeban_theory::SWING_PERMILLE_MAX;
use yeban_theory::SWING_PERMILLE_STRAIGHT;
use yeban_theory::TheoryError;
use yeban_theory::cells_per_bar;
use yeban_theory::chord::Chord;
use yeban_theory::drum::{
    Backbeat, DrumPattern, DrumStyle, default_backbeat, swung_styled_drum_pattern,
};
use yeban_theory::felt_beats_per_bar;
use yeban_theory::genre::{GenreLibrary, GenreRule};
use yeban_theory::melody::{
    MELODY_LOWER_BOUND, MELODY_MAX_LEAP, MELODY_UPPER_BOUND, MelodyConstraints, melody_over_chords,
};
use yeban_theory::pitch::{Pitch, PitchClass};
use yeban_theory::progression::{
    ChordSpan, Meter as TheoryMeter, Progression, expand_chord_symbols,
};
use yeban_theory::rhythm::BeatGrouping;
use yeban_theory::scale::{Scale as TheoryScale, ScaleKind};
use yeban_theory::voice_leading::{self, VoiceRange, VoicingConstraints};

use super::ids::deterministic_id;

/// 小节数上限（超过即 `OUT_OF_RANGE`）。
pub const MAX_BARS: u64 = 64;

/// 每种风格预设的声部数上限（用于生成确定性音轨名）。
///
/// 这是**本层的护栏**，不是 theory 的数字：`part_names` 目前只覆盖 3/4 声部，
/// 超出即 `CONFLICT`（如实上报，不猜名字）。
pub const MAX_PARTS: usize = 8;

/// `voiceSubdivision` 的上界（`ADR-0033` D1）。
///
/// 16 与既有两条粒度面同口径：4/4 预设的 `THEORY_ONSETS_PER_BAR` 十六分网格（`ADR-0036`
/// D1 之后它是**拍号的函数**，4/4 仍等于 16）、以及
/// `MidiNote::ratchet` 的 1..=16。上界写在 **domain 层**而不是 `ParamSpec`
/// （后者只有字符串 min/max），与 `yeban_render_master` 的 `TARGET_LUFS_RANGE`
/// 同一先例。
pub const MAX_VOICE_SUBDIVISION: u64 = 16;

/// 推导声部数时使用的**参考主音**（C）。
///
/// 只需要和弦的**构成音数**，而构成音数由级数后缀（`I` vs `I7`）与和弦性质决定、
/// 与主音无关（`Progression::chords` 的每个 `ChordKind::intervals` 长度固定）
/// ⇒ 固定参考主音既确定，又给出与调无关的答案。
const REFERENCE_TONIC: PitchClass = PitchClass::C;

/// 三声部名（低 → 高）：`Bass / Alto / Soprano`。
const PARTS_THREE: [&str; 3] = ["Bass", "Alto", "Soprano"];

/// 四声部名（低 → 高）：`Bass / Tenor / Alto / Soprano`。
const PARTS_FOUR: [&str; 4] = ["Bass", "Tenor", "Alto", "Soprano"];

/// 理论生成路径在流派没有登记任何典型走向时的兜底走向（`ADR-0016` D1）。
const FALLBACK_PROGRESSION: &str = "I-V-vi-IV";

/// 理论生成路径的固定力度（`ADR-0016` 未决第 3 条：theory 没有力度概念）。
const THEORY_VELOCITY: u8 = 96;

/// 重音／和弦音的力度**缺省值**（`ADR-0017` D1：鼓组重音与旋律和弦音 112，其余 96；
/// `ADR-0037` D1 起这两档由 `velocityMin` / `velocityMax` 覆盖）。
const ACCENT_VELOCITY: u8 = 112;

/// 鼓组声部名（`ADR-0017` D1：`"{section_name} · Drums"`）。
const DRUMS_PART: &str = "Drums";

/// 旋律声部名（`ADR-0017` D1：`"{section_name} · Melody"`）。
const MELODY_PART: &str = "Melody";

/// ⭐ G6（审计 2026-10-27）：**生成时的默认增益分级**。
///
/// 此前生成声部全部 `volume_db = 0.0`：8 小节理论段直接渲染实测
/// `clippedSamples 527020/768000`（68.6%）、`truePeakDbtp +14.79`
/// （鼓 +9.02 dBFS、各声部约 0 dBFS）—— 每首生成曲子首听之前都要手工给
/// 每条轨设 `setParam` TrackVolume。下面四个常数把这件事**内置到生成**：
/// 数值不是从公式推的，是按"渲染真值"调出来的 —— 判据测试用工具面渲染
/// 一个含鼓与旋律的标准理论段，要求 `clippedSamples == 0` 且
/// `truePeakDbtp ≤ −6.0`（给手写叠加内容留出余量；`#335` 与本次审计的
/// 手工 workaround 是 −9/−12/−15 同一量级）。
/// 前景（旋律）最响、低音与鼓次之、内声部（垫）最低。
/// ⭐ 第二轮调值：−12/−15/−18 档实测 `clippedSamples 942`、
/// `truePeakDbtp +3.52` ⇒ 四档**整体再降 10 dB**（角色相对结构不动）。
/// 实测 −10 dB 只拉下 2.28 dB（非线性）：剩余主控是**种子轨**而非生成轨
/// ⇒ 配套 `project_create::SEED_TRACK_VOLUME_DB`（判据最终实测
/// `clippedSamples 0`、主控 `truePeakDbtp −7.45`，见 `ADR-0026`）。
const VOLUME_MELODY_DB: f32 = -22.0;

/// 见 [`VOLUME_MELODY_DB`]（鼓重音 112 且实测单轨 +9.02 dBFS ⇒ 压得比旋律多 3 dB）。
const VOLUME_DRUMS_DB: f32 = -25.0;

/// 见 [`VOLUME_MELODY_DB`]（低音持续音能量大，与鼓同档）。
const VOLUME_BASS_DB: f32 = -25.0;

/// 见 [`VOLUME_MELODY_DB`]（内声部 Alto/Tenor/Soprano 是铺底，最低档）。
const VOLUME_INNER_DB: f32 = -28.0;

/// 按**声部名**取默认电平（两条材料路径共用同一份口径；`'project'` 路径的
/// 声部名同样来自 [`part_names`]，非四人声部名一律落到内声部档）。
#[must_use]
fn part_volume_db(part: &str) -> f32 {
    match part {
        MELODY_PART => VOLUME_MELODY_DB,
        DRUMS_PART => VOLUME_DRUMS_DB,
        "Bass" => VOLUME_BASS_DB,
        _ => VOLUME_INNER_DB,
    }
}

/// 理论生成鼓组／旋律时每小节的 onset 数（`ADR-0017` D1：16 = 十六分网格）。
/// ⭐ `ADR-0036` D1 之后它**不再是缺省值**，只作两件事：4/4 那条不变量的对照常量，
/// 以及病态拍号（[`cells_per_bar`] 判成 `None`）的**回落值** —— 那种拍号 theory 自己
/// 会在 `Meter::new` 处响亮拒绝，本表⛔ 为它新增分支或发明第二个数。
const THEORY_ONSETS_PER_BAR: u32 = 16;

/// ⭐ `ADR-0036` D1：缺省的每小节音头数 = **该拍号一小节的 16 分格位数**。
///
/// 这不是"把 16 改成会算的数"那么轻：`GENRES` 实测 182 条里有 **28 条非 4/4**
/// （`3/4` 13 / `2/4` 8 / `7/8` 4 / `6/8` 3），它们的格位数只有 8 / 12 / 14，
/// 而无条件传 16 会撞上 theory 的 `wanted > slots` ⇒ 那 28 条流派的鼓与旋律
/// **今天生成不出来**（响亮失败，⛔ 静默）。4/4 的格位数恰好是 16
/// （`yeban-theory` 的单测 `rhythm.rs:746` 逐条钉住），所以 154 条 4/4 预设
/// 逐字节不变（`ADR-0016` 的缺省兼容契约）。
///
/// ⛔ 写成 `min(16, cells)`：那等于给非 4/4 拍号另立一套隐含口径，
/// 且与 D3"上界只有一个来源"重复。缺省就是**整张网格铺满**。
fn grid_onsets_per_bar(rule: &GenreRule, requested: Option<u32>) -> u32 {
    requested.unwrap_or_else(|| {
        cells_per_bar(rule.meter_value())
            .and_then(|cells| u32::try_from(cells).ok())
            .unwrap_or(THEORY_ONSETS_PER_BAR)
    })
}

/// 鼓击点的固定时值：120 tick（960 PPQ ⇒ 1/32 音符，`ADR-0017` D1）。
const DRUM_NOTE_DURATION_TICKS: u64 = 120;

/// 音名表（含等音写法）。
///
/// 这是**输入字母表**（契约的一部分，错误信息里如实列出），不是乐理逻辑：
/// 每条只是 `letter + accidental → 0..=11` 的映射。音阶的**内部结构**不在这里，
/// 它在 `yeban-theory` 的 [`ScaleKind`] 里。
pub const NOTE_NAMES: [&str; 17] = [
    "C", "C#", "DB", "D", "D#", "EB", "E", "F", "F#", "GB", "G", "G#", "AB", "A", "A#", "BB", "B",
];

/// 与 [`NOTE_NAMES`] **逐位对应**的音级（0 = C）。
///
/// 两张表长度必须相等 —— 判据 `note_names_and_pitch_classes_are_aligned` 钉住这件事。
pub const NOTE_PITCH_CLASSES: [u8; 17] = [0, 1, 1, 2, 3, 3, 4, 5, 6, 6, 7, 8, 8, 9, 10, 10, 11];

/// `yeban-theory` 的**全部** `ScaleKind` 变体 —— 公开调式表的唯一来源。
///
/// 名字全部由 `ScaleKind::name()` 给出，本模块**不写第二份调式名表**。
/// 完整性护栏是 [`canonical_kind`] 的穷尽匹配：theory 新增一个变体时本模块**编译失败**，
/// 接线者因此必须复核这张表（而不是静默漏掉一个调式）。
const MODE_KINDS: [ScaleKind; 16] = [
    ScaleKind::Major,
    ScaleKind::NaturalMinor,
    ScaleKind::HarmonicMinor,
    ScaleKind::MelodicMinor,
    ScaleKind::Dorian,
    ScaleKind::Phrygian,
    ScaleKind::Lydian,
    ScaleKind::Mixolydian,
    ScaleKind::Locrian,
    ScaleKind::PentatonicMajor,
    ScaleKind::PentatonicMinor,
    ScaleKind::Blues,
    ScaleKind::WholeTone,
    ScaleKind::Chromatic,
    // 别名（同构于上面的 Major / NaturalMinor，但 `ScaleKind` 里是**独立变体**）。
    ScaleKind::Ionian,
    ScaleKind::Aeolian,
];

/// theory 把哪个变体当作**规范名**。
///
/// `ScaleKind::parse` 的事实行为：`ionian` ⇒ [`ScaleKind::Major`]，
/// `aeolian` ⇒ [`ScaleKind::NaturalMinor`]（别名不是独立的公开调式）。
/// **穷尽匹配**是承重的：theory 新增一个 `ScaleKind` 变体 ⇒ 这里编译失败 ⇒
/// 本模块必须复核 [`MODE_KINDS`] 与 `parse_scale` 的行为，不会静默漂移。
const fn canonical_kind(kind: ScaleKind) -> ScaleKind {
    match kind {
        ScaleKind::Ionian => ScaleKind::Major,
        ScaleKind::Aeolian => ScaleKind::NaturalMinor,
        ScaleKind::Major
        | ScaleKind::NaturalMinor
        | ScaleKind::HarmonicMinor
        | ScaleKind::MelodicMinor
        | ScaleKind::Dorian
        | ScaleKind::Phrygian
        | ScaleKind::Lydian
        | ScaleKind::Mixolydian
        | ScaleKind::Locrian
        | ScaleKind::PentatonicMajor
        | ScaleKind::PentatonicMinor
        | ScaleKind::Blues
        | ScaleKind::WholeTone
        | ScaleKind::Chromatic => kind,
    }
}

/// 公开调式名（规范名在前，别名在后；全部来自 `ScaleKind::name()`）。
#[must_use]
pub fn mode_names() -> Vec<&'static str> {
    let mut canonical: Vec<&'static str> = Vec::with_capacity(MODE_KINDS.len());
    let mut aliases: Vec<&'static str> = Vec::new();
    for kind in MODE_KINDS {
        if canonical_kind(kind) == kind {
            canonical.push(kind.name());
        } else {
            aliases.push(kind.name());
        }
    }
    canonical.extend(aliases);
    canonical
}

/// 声部音轨的界面色标（确定性；只影响界面表现，不承载音频语义）。
const COLORS: [&str; 6] = [
    "#FF8800", "#33AAFF", "#66DD88", "#DD66CC", "#FFD166", "#8C8CFF",
];

/// 本模块能产出的**领域失败类别**（→ [`super::section`] 映射成契约错误码）。
///
/// 刻意**不含**任何新码：`ADR-0001` D25 的 20 值联集是工具级错误码的唯一来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildCode {
    /// 未知风格预设 → `STYLE_NOT_FOUND`。
    StyleNotFound,
    /// 工程现有路由图成环 → `CYCLE_DETECTED`。
    CycleDetected,
    /// `bars` 越界 → `OUT_OF_RANGE`。
    OutOfRange,
    /// `scale` 写法非法 → `INVALID_PARAMETER_RANGE`。
    InvalidParameterRange,
    /// 风格规则自相矛盾：theory 从该流派的规则里推不出可命名的声部数
    /// （音阶/走向解析失败、给不出和弦、或构成音数没有对应命名）→ `CONFLICT`。
    Conflict,
    /// `clip_pool` 里没有可用材料 → `CLIP_NOT_FOUND`。
    ClipNotFound,
    /// 工程没有主总线音轨（声部连接没有目标）→ `TRACK_NOT_FOUND`。
    TrackNotFound,
}

impl BuildCode {
    /// 全部类别（`super::section` 的"每个类别都落在契约 enum 里"判据遍历它）。
    pub const ALL: [Self; 7] = [
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::OutOfRange,
        Self::InvalidParameterRange,
        Self::Conflict,
        Self::ClipNotFound,
        Self::TrackNotFound,
    ];
}

/// 领域失败（**只**描述领域侧事实，不含契约错误码）。
#[derive(Debug)]
pub enum BuildFault {
    /// 本模块自己判定的领域失败。
    Domain {
        /// 失败类别。
        code: BuildCode,
        /// 人话信息。
        message: String,
        /// 结构化补充（直接进 `ToolResponse.error.data`）。
        data: Value,
    },
    /// 施加到克隆体上时**模型层**给出的失败（交给 `error::from_model` 映射）。
    Model {
        /// 上下文（出错在哪一步）。
        context: &'static str,
        /// 模型层错误。
        error: ModelError,
    },
}

impl BuildFault {
    /// 领域失败类别（模型层失败返回 `None`）。
    #[must_use]
    pub const fn domain_code(&self) -> Option<BuildCode> {
        match self {
            Self::Domain { code, .. } => Some(*code),
            Self::Model { .. } => None,
        }
    }

    /// 构造一条领域失败。
    fn domain(code: BuildCode, message: impl Into<String>, data: Value) -> Self {
        Self::Domain {
            code,
            message: message.into(),
            data,
        }
    }

    /// 构造一条带结构化负载的领域失败（`ADR-0017` D2 的互斥检查需要 `hint`）。
    fn domain_with_data(code: BuildCode, message: impl Into<String>, data: Value) -> Self {
        Self::domain(code, message, data)
    }
}

/// 一个已校验的章节骨架规划（**只读计算的产物**）。
#[derive(Clone, Debug, PartialEq)]
pub struct SectionPlan {
    /// 段落身份（确定性）。
    pub section_id: EntityId,
    /// 段落起始 tick。
    pub start_tick: u64,
    /// 段落结束 tick。
    pub end_tick: u64,
    /// 每小节 tick 数。
    pub ticks_per_bar: u64,
    /// 生成的声部音轨身份（顺序 = 风格预设的声部顺序）。
    pub part_track_ids: Vec<EntityId>,
    /// 生成的**片段池条目**身份（[`Op::AddClip`] 的产物，与声部一一对应）。
    pub part_clip_ids: Vec<EntityId>,
    /// 生成的**摆放**身份（[`Op::AddClipPlacement`] 的产物，与声部一一对应）。
    pub placement_ids: Vec<EntityId>,
    /// 生成的**路由边**身份（声部 → 主总线，与声部一一对应）。
    pub routing_edge_ids: Vec<EntityId>,
    /// 本批需要新增的路由节点（声部 + 必要时的主总线）。
    pub added_routing_nodes: Vec<EntityId>,
    /// 将要施加的领域操作（顺序即施加顺序）。
    pub ops: Vec<Op>,
    /// 每条声部音轨的**音源说明**（与 [`SectionPlan::ops`] 同一次算出，顺序 = 声部顺序）。
    ///
    /// 一条记录七键恒在（与 `output_schema::propose_section` 的 `soundSources[]`
    /// 名册逐键对应）：`trackId` / `trackName` / `part` / `kind` / `deviceId` /
    /// `deviceName` / `detail`。`kind` 三值：`default-instrument`（新轨或复用无音源轨
    /// 装的默认乐器）、`drum-machine`（鼓轨装的默认鼓机）、`existing`（复用轨沿用
    /// 已有音源）—— 调用方凭这一份就知道每条生成轨靠什么发声，不必逐轨试错。
    pub sound_sources: Vec<Value>,
    /// **由 [`SectionPlan::ops`] 推导**的未接线项（不是硬编码的声明）。
    pub unwired: Vec<&'static str>,
    /// theory 路径的**解析回显**（与 [`PlanOptions::progression`] 同一次解析的结果）。
    ///
    /// 元素形状与 `yeban_edit_notes` 的 `resolvedParams` 同名同形：`{name, value}`，
    /// 三条 —— `scale`（归一化调式文本）、`progression`（走向原文）、`chords`
    /// （逐区段的 `{bar, startTick, durationTicks, root, symbol, degree}`）。
    /// `'project'` 材料源没有走向可解析 ⇒ 空数组（回执里仍恒发 `resolvedParams`）。
    pub resolved_params: Vec<Value>,
}

/// 一个已校验的调性（`"<音名> <调式>"`，大小写不敏感）。
///
/// **语义住在 `yeban-theory`**：调式（音阶的内部结构）由 [`ScaleKind`] 承载，
/// 主音由 theory 的 [`PitchClass`] 承载。本结构只多存一个"用户写的音名"用于回显
/// 与确定性身份种子 —— 它**不**携带任何音阶知识。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scale {
    /// 主音（theory 的 `PitchClass`）。
    pub tonic: PitchClass,
    /// 调式（theory 的 `ScaleKind`）。
    pub kind: ScaleKind,
    /// 归一化后的音名（大写）。
    pub note: String,
}

impl Scale {
    /// theory 的音阶视图：**音级集合**（`pitch_classes` / `contains` / `degree_of`）
    /// 的唯一来源。本模块的音阶内收拢 ([`snap_into_scale`]) 只问它。
    #[must_use]
    pub fn theory_scale(&self) -> TheoryScale {
        TheoryScale::new(self.tonic, self.kind)
    }

    /// 归一化写法（`"C natural_minor"`；调式名来自 `ScaleKind::name()`）——
    /// 进 `section_id` 的确定性种子与响应。
    #[must_use]
    pub fn canonical(&self) -> String {
        format!("{} {}", self.note, self.kind.name())
    }
}

/// 全部可用风格预设 = `yeban-theory` 的流派 ID 清单。
///
/// 顺序由 `GenreLibrary::ids()` 决定（它按 `BTreeMap` 键序遍历 ⇒ 字典序、
/// 跨进程跨平台一致 [MODEL-AST-003]）。本模块**不**再维护自己的预设表。
#[must_use]
pub fn available_presets() -> Vec<&'static str> {
    GenreLibrary::ids()
}

/// 流派规则 → **声部数**：该流派全部典型走向里"和弦构成音数"的最大值。
///
/// 数据全部来自 theory：
/// `GenreRule::primary_scale`（该流派的音阶）→ `Progression::parse`（真实走向）
/// → `Progression::chords`（真实和弦）→ `Chord::pitch_classes().len()`（构成音数）。
///
/// "构成音数就是声部数"是**本层的配器政策**（读法），不是 theory 的 API：
/// 三和弦有 3 个构成音 ⇒ 3 声部；七和弦有 4 个 ⇒ 4 声部（theory 自己的
/// `VoicingConstraints::FOUR_VOICES` 文档也说"4 声部留给需要加九音/七音的进行"）。
/// theory **没有**"风格 → 声部"的字段（`GenreRule` 只有速度区间 / 拍号 / 典型走向 /
/// 典型音阶 / 摇摆 / 密度提示 / 来源），所以这条映射的**政策**只能是本层的，
/// 而它的**数据**一个字节都不来自本地表。
///
/// # Errors
///
/// 该流派在 theory 里的音阶/走向解析失败，或给不出任何和弦 → [`BuildCode::Conflict`]
/// （**不**发明兜底声部数）。
fn genre_voice_count(rule: &GenreRule) -> Result<usize, BuildFault> {
    let scale = rule
        .primary_scale(REFERENCE_TONIC)
        .map_err(|error| theory_conflict(rule.id, "primary_scale", error))?;
    let mut max_tones = 0usize;
    for text in rule.typical_progressions {
        let progression = Progression::parse(text)
            .map_err(|error| theory_conflict(rule.id, "Progression::parse", error))?;
        for chord in progression.chords(&scale) {
            max_tones = max_tones.max(chord.pitch_classes().len());
        }
    }
    if max_tones == 0 {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "流派 `{}` 在 theory 里没有任何可用的和弦材料, 推不出声部数",
                rule.id
            ),
            json!({
                "stylePreset": rule.id,
                "typicalProgressions": rule.typical_progressions,
                "why": "声部数由 theory 的和弦构成音数决定; 拿不到和弦就不猜",
            }),
        ));
    }
    Ok(max_tones)
}

/// 声部名（低 → 高），按 theory 推出的声部数选表。
///
/// theory **没有**乐器/声部命名概念（全 crate `instrument` 零命中），因此名字是
/// 本层的角色词表（见模块头表格最后一行，已登记为 needs）。构成音数没有对应命名
/// 规则时**如实报 `CONFLICT`**，绝不给一个编出来的名字。
///
/// # Errors
///
/// `count` 不是 3 或 4 → [`BuildCode::Conflict`]。
fn part_names(style_preset: &str, count: usize) -> Result<&'static [&'static str], BuildFault> {
    match count {
        3 => Ok(&PARTS_THREE),
        4 => Ok(&PARTS_FOUR),
        other => Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "风格预设 `{style_preset}` 在 theory 里的和弦构成音数是 {other}, \
                 本层没有 {other} 声部的命名规则"
            ),
            json!({
                "stylePreset": style_preset,
                "chordTones": other,
                "namedVoiceCounts": [PARTS_THREE.len(), PARTS_FOUR.len()],
                "maxParts": MAX_PARTS,
                "why": "theory 没有乐器/声部命名规则; 本层按'和弦有几个构成音就分几个声部'\
                        的配器政策命名, 不猜名字",
            }),
        )),
    }
}

/// 常见伞形词 → 可用流派候选（只作**恢复建议**，不改变合法性判定）。
///
/// 词表里的每一项仍要经 [`GenreLibrary::ids`] 过滤：建议不能凭空创造一个
/// theory 里不存在的预设，合法值集合始终只有 theory 一个来源。
const UMBRELLA_STYLE_SUGGESTIONS: &[(&str, &[&str])] = &[
    (
        "edm",
        &["house", "deep_house", "minimal_techno", "drum_and_bass"],
    ),
    (
        "electronic",
        &["house", "deep_house", "minimal_techno", "drum_and_bass"],
    ),
];

/// 给未知风格预设生成**可执行**的候选：伞形词按别名表取候选，其余为空。
///
/// 返回的每一项都必须同时存在于 `GenreLibrary::ids()`。
///
/// `pub(crate)`：工具层的 `plan_propose_section` 前置校验（T-FIX-2003912）
/// 在领域层之前就拒绝坏风格名，两条 `STYLE_NOT_FOUND` 路径必须回同一份建议，
/// 因此前置校验复用本函数，而不是各写一份别名表。
pub(crate) fn suggested_presets(style_preset: &str) -> Vec<&'static str> {
    let needle = style_preset.trim().to_ascii_lowercase();
    let ids = GenreLibrary::ids();
    UMBRELLA_STYLE_SUGGESTIONS
        .iter()
        .find(|(alias, _)| *alias == needle)
        .map(|(_, candidates)| {
            candidates
                .iter()
                .copied()
                .filter(|candidate| ids.contains(candidate))
                .collect()
        })
        .unwrap_or_default()
}

/// 查风格预设的 theory 规则：**存在性由 theory 判定**。
///
/// # Errors
///
/// 未知预设（`GenreLibrary::get` 返回 `TheoryError::GenreNotFound`）→
/// [`BuildCode::StyleNotFound`]，`data.availablePresets` = theory 的完整清单；
/// `data.suggested` = 伞形词的可用候选（没有命中时为空数组，不猜别名）。
fn genre_rule(style_preset: &str) -> Result<&'static GenreRule, BuildFault> {
    GenreLibrary::get(style_preset).map_err(|_| {
        let suggested = suggested_presets(style_preset);
        BuildFault::domain(
            BuildCode::StyleNotFound,
            format!("未知风格预设 `{style_preset}`"),
            json!({
                "availablePresets": available_presets(),
                "stylePresetSource": "yeban-theory::genre::GenreLibrary::ids",
                "presetCount": GenreLibrary::len(),
                "suggested": suggested,
                "suggestedSource": "umbrella alias filtered by GenreLibrary::ids",
            }),
        )
    })
}

/// 查风格预设：**存在性由 theory 判定**，声部数由 theory 的和弦材料推出。
///
/// # Errors
///
/// - 未知预设 → [`BuildCode::StyleNotFound`]；
/// - 该流派的和声材料推不出可命名的声部数 → [`BuildCode::Conflict`]。
pub fn preset_parts(style_preset: &str) -> Result<&'static [&'static str], BuildFault> {
    let rule = genre_rule(style_preset)?;
    let count = genre_voice_count(rule)?;
    part_names(style_preset, count)
}

/// theory 的规则在**本层派生**阶段失败（音阶/走向/和弦解析不了）→ `CONFLICT`。
///
/// 这是"预设表自相矛盾"这一类失败的新形态：表的内容现在来自 theory，
/// 于是"表坏了"的判定也必须由 theory 的返回值给出，而不是本层的常量自检。
fn theory_conflict(style_preset: &str, step: &str, error: TheoryError) -> BuildFault {
    BuildFault::domain(
        BuildCode::Conflict,
        format!("流派 `{style_preset}` 的规则在 theory 的 {step} 阶段失败: {error}"),
        json!({
            "stylePreset": style_preset,
            "theoryStep": step,
            "theoryError": error.to_string(),
        }),
    )
}

/// 理论**生成**阶段的失败（走向 / 音阶 / 声部连接）→ `INVALID_PARAMETER_RANGE`。
///
/// `ADR-0016` D2：理论层的 `TheoryError` 不得泄漏成传输层异常，必须映射到契约
/// 错误码的"参数范围"族；`data.theoryStep` 说明是哪一步，`theoryError` 是原文。
fn theory_invalid(style_preset: &str, step: &str, error: TheoryError) -> BuildFault {
    BuildFault::domain(
        BuildCode::InvalidParameterRange,
        format!("理论生成在 theory 的 {step} 阶段失败: {error}"),
        json!({
            "stylePreset": style_preset,
            "theoryStep": step,
            "theoryError": error.to_string(),
        }),
    )
}

/// ⭐ `ADR-0036` D3：**网格**类失败的上界只有一个来源 —— theory 的
/// `ProgressionTooDense { degrees, slots }`（`degrees` 在那里承载请求的 onset 数，
/// `slots` 承载该拍号一小节的 16 分格位数）。本层⛔ 不维护第二张"拍号 → 格位数"表：
/// 命中这条错误时把 `slots` 原样转发成 `maxOnsetsPerBar`，其余错误沿用
/// [`theory_invalid`] 的通用形状（`theoryStep` / `theoryError`）。
///
/// 为什么走"调用 → 收 `Err` → 读回"而不是预先校验：预校验就意味着本层要自己算一遍
/// 界（或抄一张表），而流派表一改拍号它就会悄悄错（`G18b` 那条"守卫的语义不能靠
/// 手抄名单"的同族错误）。
fn theory_grid_invalid(
    style_preset: &str,
    step: &str,
    error: TheoryError,
    rule: &GenreRule,
    onsets_per_bar: u32,
) -> BuildFault {
    if let TheoryError::ProgressionTooDense { slots, .. } = &error {
        let meter = format!("{}/{}", rule.meter.0, rule.meter.1);
        return BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!(
                "每小节音头数 {onsets_per_bar} 超过流派 `{style_preset}`（{meter}）的格位数 {slots}"
            ),
            json!({
                "stylePreset": style_preset,
                "onsetsPerBar": onsets_per_bar,
                "maxOnsetsPerBar": slots,
                "meter": meter,
                "hint": "上界 = 该拍号一小节的 16 分格位数；不给 `onsetsPerBar` 时默认就是它",
            }),
        );
    }
    theory_invalid(style_preset, step, error)
}

/// 校验调式写法（`"<音名> <调式>"`，大小写不敏感）。
///
/// - **音名**：查 [`NOTE_NAMES`]（17 条 ASCII 写法的输入字母表，错误信息里如实列出）；
/// - **调式**：交给 `ScaleKind::parse` —— 它接受规范名（`natural_minor`）、短名
///   （`minor`）、中文名（`自然小调`）与常见拼写变体，**语义与接受面都由 theory 决定**，
///   本模块不维护第二份调式表。
///
/// ⭐ [G18] **确定性别名通道**（逐字表匹配，⛔ 不猜调用方没写的语义）：
/// `C_minor` / `C-minor`（首段是合法音名才重写）、和弦式 `Am` / `C#m` / `Bbm` /
/// `Fmaj` / `Gmin` / `Cminor`（后缀 `minor|major|min|maj|m`，最长优先，首段是合法
/// 音名才重写）、两 token 写法里调式段的 `m|min→minor`、`maj→major`。
/// 整串是**合法调式名**（如 `natural_minor`）⇒ `missingTonic` 结构化错误 + 示例；
/// 整串是**合法音名** ⇒ `missingMode`；两者都**不猜**缺失的那一半。
///
/// # Errors
///
/// 缺调式 / 未知音名 / 未知调式 → [`BuildCode::InvalidParameterRange`]。
pub fn parse_scale(scale: &str) -> Result<Scale, BuildFault> {
    /// [G18] 和弦式后缀表（最长优先；键为小写字面量，映射到 theory 认识的规范名）。
    const MODE_SUFFIX_ALIASES: [(&str, &str); 5] = [
        ("minor", "minor"),
        ("major", "major"),
        ("min", "minor"),
        ("maj", "major"),
        ("m", "minor"),
    ];
    fn known_note(token: &str) -> bool {
        let upper = token.to_ascii_uppercase();
        NOTE_NAMES.iter().any(|name| *name == upper)
    }
    /// 无空格写法的**确定性**归一（返回 `None` ⇒ 没有可用重写，⛔ 不发明）。
    fn normalize_scale_shape(trimmed: &str) -> Option<String> {
        if let Some(idx) = trimmed.find(['_', '-']) {
            let (head, tail) = (&trimmed[..idx], &trimmed[idx + 1..]);
            if !tail.is_empty() && known_note(head) {
                return Some(format!("{} {}", head.to_ascii_uppercase(), tail));
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        for (suffix, canonical) in MODE_SUFFIX_ALIASES {
            match lower.strip_suffix(suffix) {
                Some(head)
                    if !head.is_empty()
                        && known_note(head)
                        && ScaleKind::parse(canonical).is_ok() =>
                {
                    return Some(format!("{} {}", head.to_ascii_uppercase(), canonical));
                }
                _ => {}
            }
        }
        None
    }
    /// 调式段解析：theory 先裁决；theory 不收时**才**查逐字别名表再问一次 theory。
    fn parse_mode(mode: &str) -> Option<ScaleKind> {
        if let Ok(kind) = ScaleKind::parse(mode) {
            return Some(kind);
        }
        let lower = mode.trim().to_ascii_lowercase();
        MODE_SUFFIX_ALIASES
            .iter()
            .find(|(alias, _)| *alias == lower)
            .and_then(|(_, canonical)| ScaleKind::parse(canonical).ok())
    }

    let trimmed = scale.trim();
    let effective: std::borrow::Cow<'_, str> = if trimmed.contains(' ') {
        std::borrow::Cow::Borrowed(trimmed)
    } else {
        match normalize_scale_shape(trimmed) {
            Some(normalized) => std::borrow::Cow::Owned(normalized),
            None => {
                // 单边输入 ⇒ **如实**拒绝（示例给出来，⛔ 不替调用方猜主音/调式）。
                if ScaleKind::parse(trimmed).is_ok() {
                    return Err(BuildFault::domain(
                        BuildCode::InvalidParameterRange,
                        format!(
                            "`scale` 整串 `{trimmed}` 是合法**调式**名, 缺主音；须写形如 \"C minor\""
                        ),
                        json!({
                            "reason": "missingTonic",
                            "mode": trimmed,
                            "example": format!("C {trimmed}"),
                            "noteNames": NOTE_NAMES,
                        }),
                    ));
                }
                if known_note(trimmed) {
                    return Err(BuildFault::domain(
                        BuildCode::InvalidParameterRange,
                        format!(
                            "`scale` 整串 `{trimmed}` 是合法**音名**, 缺调式；须写形如 \"C minor\""
                        ),
                        json!({
                            "reason": "missingMode",
                            "note": trimmed.to_ascii_uppercase(),
                            "example": format!("{} minor", trimmed.to_ascii_uppercase()),
                            "modes": mode_names(),
                        }),
                    ));
                }
                return Err(BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!("`scale` 必须形如 \"C minor\", 实际 `{scale}`"),
                    json!({
                        "reason": "missingSpaceOrMode",
                        "noteNames": NOTE_NAMES,
                        "modes": mode_names(),
                    }),
                ));
            }
        }
    };
    let (note, mode) = effective.split_once(' ').ok_or_else(|| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("`scale` 必须形如 \"C minor\", 实际 `{scale}`"),
            json!({ "noteNames": NOTE_NAMES, "modes": mode_names() }),
        )
    })?;
    let note = note.trim().to_ascii_uppercase();
    let mode = mode.trim();
    let position = NOTE_NAMES
        .iter()
        .position(|name| *name == note)
        .ok_or_else(|| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("未知音名 `{note}`"),
                json!({ "noteNames": NOTE_NAMES }),
            )
        })?;
    let tonic = PitchClass::new(NOTE_PITCH_CLASSES[position]).map_err(|error| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("音名 `{note}` 映射不到合法音级: {error}"),
            json!({ "noteNames": NOTE_NAMES, "theoryError": error.to_string() }),
        )
    })?;
    let kind = match parse_mode(mode) {
        Some(kind) => kind,
        None => {
            let theory_error = ScaleKind::parse(mode).err().map_or_else(
                || String::from("别名表也没有这条写法"),
                |error| error.to_string(),
            );
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("未知调式 `{mode}`"),
                json!({
                    "modes": mode_names(),
                    "modeSource": "yeban-theory::scale::ScaleKind::parse",
                    "theoryError": theory_error,
                }),
            ));
        }
    };
    Ok(Scale { tonic, kind, note })
}

/// 把一个音高**收进**目标音阶：已经在音阶里就原样返回，否则移到最近的音阶音。
///
/// 音阶的**内容**（有哪些音级）来自 theory 的 [`TheoryScale`]；"最近 + 平局下行"
/// 是本层的确定性政策（theory 没有"把外部材料映射进音阶"的 API）。平局优先**下行**
/// 与降号侧口径一致（例如 `D minor` 里的 `B` : 到 `Bb` 与到 `C` 距离相同 ⇒ 取 `Bb`）。
///
/// 八度折叠由 [`shift_bytes`] 保证：结果始终落在 `0..=127`，且音级不丢。
fn snap_into_scale(pitch: u8, scale: &TheoryScale) -> u8 {
    let pc = pitch % 12;
    match PitchClass::new(pc) {
        Ok(current) if scale.contains(current) => pitch,
        Ok(_) => {
            for distance in 1..=6i16 {
                // 先下行（♭ 侧）后上行：平局因此总是选下行。
                for offset in [-distance, distance] {
                    let wrapped = (i16::from(pc) + offset).rem_euclid(12);
                    let Ok(candidate) = PitchClass::new(u8::try_from(wrapped).unwrap_or(pc)) else {
                        continue;
                    };
                    if scale.contains(candidate) {
                        return shift_bytes(pitch, offset);
                    }
                }
            }
            // 任何音阶都至少含一个音级 ⇒ 上面的循环必然提前返回;
            // 走到这里只可能是 pitch % 12 本身不合法, 那时保守地不动它。
            pitch
        }
        Err(_) => pitch,
    }
}

/// 把音高整体移动 `offset` 个半音；越界时做**八度折叠**（音级不丢、音域合法）。
///
/// 不变量：`shift_bytes(p, k) ≡ p + k (mod 12)` 且结果 ∈ `0..=127`。
fn shift_bytes(pitch: u8, offset: i16) -> u8 {
    let mut value = i16::from(pitch) + offset;
    while value < 0 {
        value += 12;
    }
    while value > 127 {
        value -= 12;
    }
    u8::try_from(value).unwrap_or(pitch)
}

/// 每小节 tick 数（由工程拍号算出，`960 PPQ`）。
///
/// **这是"一小节多少 tick"的唯一算法**：配器段落的长度、`yeban_open_project`
/// 的 `create:true` 种子摆放、`yeban_set_macro` 的级联跨度全部走它。
/// 任何地方再写一次 `PPQ * 4` 就等于给 `3/4` 工程埋一条只对 `4/4` 成立的捷径。
#[must_use]
pub fn ticks_per_bar(project: &YebanProjectV1) -> u64 {
    let signature = project.time_signature;
    let numerator = u64::from(signature.numerator);
    let denominator = u64::from(signature.denominator);
    let ticks = PPQ
        .saturating_mul(numerator)
        .saturating_mul(4)
        .checked_div(denominator)
        .unwrap_or(PPQ);
    ticks.max(1)
}

/// DFS 着色判环；返回环上的节点序列（含闭合节点），无环返回 `None`。
///
/// 迭代顺序 = `graph.nodes` 的顺序，邻接表按 `edges` 的 `BTreeMap` 键序展开，
/// 因此判定结果与报告内容都是**确定性**的。
///
/// 模型层自 T-FIX-52 起也有同一判据（`RoutingGraph::validate_acyclic`），
/// 本函数仍保留：`plan` 直接消费调用方给的工程，不假定它刚过 `validate()`；
/// 在一个已经成环的工程上再叠加配器只会掩盖问题。
#[must_use]
pub fn detect_cycle(graph: &RoutingGraph) -> Option<Vec<EntityId>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Color {
        White,
        Gray,
        Black,
    }
    let mut colors: BTreeMap<EntityId, Color> = graph
        .nodes
        .iter()
        .map(|node| (*node, Color::White))
        .collect();
    let mut stack: Vec<EntityId> = Vec::new();

    for root in &graph.nodes {
        if colors.get(root).copied() != Some(Color::White) {
            continue;
        }
        // 显式栈 DFS：`(节点, 下一步要看的邻接下标)`。
        let mut path: Vec<(EntityId, usize)> = vec![(*root, 0)];
        colors.insert(*root, Color::Gray);
        stack.push(*root);
        while let Some(&(node, cursor)) = path.last() {
            // ⭐ T-FIX-37：侧链边不是音频边（与 `yeban-render/src/render.rs` 的
            // #337 口径一致）—— 鼓机逐件链会建 `source == destination == 鼓轨` 的
            // lane 级 Sidechain 自环（语义合法：不同 lane 的键输入）。若把它当音频
            // 边参与环检测，`detect_cycle` 会报 `[X, X]` 自环 ⇒ 生成鼓后一切
            // `propose_section` 都被误拒。这里按 kind 跳过侧链边；音频环照常检出。
            let outgoing: Vec<EntityId> = graph
                .edges
                .values()
                .filter(|edge| edge.source_node == node && edge.kind != RoutingKind::Sidechain)
                .map(|edge| edge.destination_node)
                .collect();
            if cursor >= outgoing.len() {
                colors.insert(node, Color::Black);
                stack.pop();
                path.pop();
                continue;
            }
            let next = outgoing[cursor];
            if let Some(last) = path.last_mut() {
                last.1 += 1;
            }
            match colors.get(&next).copied().unwrap_or(Color::White) {
                Color::Gray => {
                    // 找到回边：从栈里截出环。
                    //
                    // ## ⚠ 为什么这里的 `expect` 是安全的（不变式：**灰集 == 栈集**）
                    //
                    // 本函数只用**显式栈**迭代，且颜色转换只有三处：
                    // * 根入栈时 `colors.insert(*root, Color::Gray); stack.push(*root)`；
                    // * 走 `White` 邻边时 `colors.insert(next, Color::Gray); stack.push(next)`；
                    // * 某节点的邻边耗尽时 `colors.insert(node, Color::Black); stack.pop()`。
                    //
                    // 因此任意时刻"标记为 `Gray` 的节点集合"**恰好**等于 `stack` 的内容：
                    // 变灰与入栈、变黑与出栈各自成对，中间没有别的路径能改颜色。
                    // `next` 在此处是 `Gray` ⇒ 它**必然**在栈上 ⇒ `position` 必然命中。
                    //
                    // ⚠⭐ 所以 `position` 落空**不可能是"输入有环/无环"的问题**，只能是
                    // 上面那份不变式被**改坏**了（例如把 `stack.pop()` 挪到
                    // `colors.insert(node, Color::Black)` 之前）。⚠ 那必须**响亮失败**：
                    // 静默兜底（例如 `unwrap_or(0)`）会从**栈底**截环 ⇒ 返回一个**以
                    // 遍历起点开头、而不是以 `next` 开头**的序列 —— 而"环闭合"这个
                    // 性质它**仍然满足**，于是只断言 `first() == last()` 的判据会**继续绿**。
                    let start = stack.iter().position(|entry| *entry == next).expect(
                        "⭐ 不变式被破坏（⛔ 不是「输入有没有环」的问题）: 回边目标 next 是 Gray, \
                             按「灰集 == 栈集」它**必然**在 stack 上, 但 position 没找到 —— \
                             请检查 detect_cycle 里的颜色/栈配对（变灰↔入栈、变黑↔出栈）, \
                             ⛔ 不要用 unwrap_or 兜底（那会从栈底截出一个仍然「闭合」的错环）",
                    );
                    let mut cycle: Vec<EntityId> = stack
                        .get(start..)
                        .map_or_else(Vec::new, <[EntityId]>::to_vec);
                    cycle.push(next);
                    return Some(cycle);
                }
                Color::Black => {}
                Color::White => {
                    colors.insert(next, Color::Gray);
                    stack.push(next);
                    path.push((next, 0));
                }
            }
        }
    }
    None
}

/// `yeban_propose_section` 里**未接线**的部分 —— 由**真实 op 名字**推导。
///
/// 判据：`AddClip` 缺席 ⇒ `clipPoolEntries`；`AddRoutingNode` 或 `ConnectRouting`
/// 缺席 ⇒ `routingEdges`。这样"上报的缺口"与"实际生成的 op"永远是同一件事，
/// 不会出现"代码已经做了、响应还在喊缺"（这正是本线要修掉的那种过期自我限制）。
#[must_use]
pub fn unwired_for_section_op_kinds(kinds: &[&str]) -> Vec<&'static str> {
    let mut unwired: Vec<&'static str> = Vec::new();
    if !kinds.contains(&"AddClip") {
        unwired.push("clipPoolEntries");
    }
    if !(kinds.contains(&"AddRoutingNode") && kinds.contains(&"ConnectRouting")) {
        unwired.push("routingEdges");
    }
    unwired
}

/// 一条**可用作配器材料**的片段池条目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Material {
    /// 片段池条目身份。
    id: EntityId,
    /// 该材料最低音的音级（移调锚点）。
    root_pc: u8,
}

/// 工程里全部可用材料（按 `clip_pool` 的 `BTreeMap` 键序 = 确定序）。
///
/// # 材料口径（⭐ T-FIX-67）
///
/// **MIDI 且至少一个音符**。空片段（零音符）**不是**材料 —— 口径同 Logic：
/// 空 region 不参与自动编曲提议。它既然被选中就会产出零音符的"空小节"，
/// 而 `T-FIX-41` 之后空片段是**常态**（`create:true` + `ops:[]` 即可造出），
/// 因此这条闸门必须是**显式**的：
///
/// ⚠ 旧实现靠 `notes.values().map(pitch).min()?` 的副作用挡住空片段（集合为空 ⇒
/// `min()` 是 `None` ⇒ 整条被 `filter_map` 丢弃）。那读起来像"算不出根音"，
/// 一旦有人给根音补一个缺省（`unwrap_or(0)` / `min().unwrap_or(60)`），空片段就会
/// 静默混进材料表。现在把"没有内容"与"算不出根音"分开：前者是**不是材料**，
/// 后者在这个函数里已经不可达（`expect` 的守卫就在上一行）。
fn usable_materials(project: &YebanProjectV1) -> Vec<Material> {
    project
        .clip_pool
        .values()
        .filter_map(|entry| {
            let notes = entry.content.notes()?;
            // ⭐ T-FIX-67：空片段不是材料 —— 显式拒绝，不靠 `min()` 的副作用。
            if notes.is_empty() {
                return None;
            }
            let root = notes
                .values()
                .map(|note| note.pitch)
                .min()
                .expect("非空音符集必有最小音高");
            Some(Material {
                id: entry.id,
                root_pc: root % 12,
            })
        })
        .collect()
}

/// 声部连接的目标端点：主总线音轨。
///
/// # Errors
///
/// 主总线身份为 nil 或不在 `tracks` 里 → [`BuildCode::TrackNotFound`]。
fn master_bus(project: &YebanProjectV1) -> Result<EntityId, BuildFault> {
    let bus = project.master_bus_track_id;
    if bus.is_nil() || !project.tracks.contains_key(&bus) {
        return Err(BuildFault::domain(
            BuildCode::TrackNotFound,
            "工程没有主总线音轨, 声部连接没有目标端点",
            json!({
                "missing": "masterBusTrack",
                "masterBusTrackId": bus.to_canonical_string(),
                "trackCount": project.tracks.len(),
                "requiredBy": "Op::ConnectRouting 的前置条件 (两端都必须在 routing_graph.nodes 里)",
            }),
        ));
    }
    Ok(bus)
}

/// 按等音类把一条材料的音符移调 `delta` 个半音（再按需收进目标音阶），
/// 并给每个音符派生**新**身份。
///
/// 两步都是确定性的：
///
/// 1. `pitch + delta`，越界时**八度折叠**（`delta ∈ 0..=11`）；
/// 2. 给了 `scale` 时把结果**收进**该音阶（[`snap_into_scale`]）——
///    音阶的音级集合来自 `yeban-theory`。这一步正是 `D dorian` ≠ `D minor` 的来源：
///    材料里的 `B`（音级 11）在 `D minor` 里会被收拢到 `Bb`（音级 10），
///    在 `D dorian` 里则原样保留。
fn transposed_notes(
    project: &YebanProjectV1,
    source: EntityId,
    clip_id: EntityId,
    delta: u8,
    scale: Option<&TheoryScale>,
) -> BTreeMap<EntityId, MidiNote> {
    let mut out = BTreeMap::new();
    let Some(notes) = project
        .clip_pool
        .get(&source)
        .and_then(|entry| entry.content.notes())
    else {
        return out;
    };
    for (key, note) in notes {
        let moved = shift_bytes(note.pitch, i16::from(delta));
        let pitch = scale.map_or(moved, |scale| snap_into_scale(moved, scale));
        let id = deterministic_id(&format!("note:{clip_id}:{key}"));
        let mut copy = note.clone();
        copy.id = id;
        copy.pitch = pitch;
        out.insert(id, copy);
    }
    out
}

/// `materialSource` 的已接受取值（`ADR-0016` D1）。
///
/// 缺省（`None`）等价于 `"project"`：既有工程材料路径。`"theory"` 是**显式**
/// opt-in 的理论生成路径 —— 不选它就不会凭空生成任何材料（D2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialSource {
    /// 从 `clip_pool` 装配（缺省）。
    Project,
    /// 由 `yeban-theory` 的走向展开 + 声部连接生成。
    Theory,
}

impl MaterialSource {
    /// 解析 `materialSource`；未知取值 ⇒ `INVALID_PARAMETER_RANGE`。
    fn parse(raw: Option<&str>) -> Result<Self, BuildFault> {
        match raw {
            None | Some("project") => Ok(Self::Project),
            Some("theory") => Ok(Self::Theory),
            Some(other) => Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`materialSource` 必须是 \"project\" 或 \"theory\", 实际 `{other}`"),
                json!({
                    "materialSource": other,
                    "accepted": ["project", "theory"],
                }),
            )),
        }
    }
}

/// `drumDensity` 的已接受取值（审计 `G8` / `ADR-0028`）。
///
/// 缺省（`None`）等价于 `Normal`：**全部**生成鼓点，与既有输出逐字节相同
/// （D2：不选它就不改任何东西）。`Sparse` 是**显式** opt-in 的瘦身。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrumDensity {
    /// 保留流派生成的每一个鼓点（缺省；既有语义）。
    Normal,
    /// 只保留**重音**鼓点（`hit.accent`）：底鼓组头 / 军鼓backbeat 留下，
    /// 非重音的踩镲连续流被去掉。重音口径来自 theory 的流派登记，本表**不**
    /// 另立一套（⛔ 没有第二张名字表）。
    Sparse,
}

impl DrumDensity {
    /// 解析 `drumDensity`；未知取值 ⇒ `INVALID_PARAMETER_RANGE`。
    fn parse(raw: Option<&str>) -> Result<Self, BuildFault> {
        match raw {
            None | Some("normal") => Ok(Self::Normal),
            Some("sparse") => Ok(Self::Sparse),
            Some(other) => Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`drumDensity` 必须是 \"normal\" 或 \"sparse\", 实际 `{other}`"),
                json!({
                    "drumDensity": other,
                    "accepted": ["normal", "sparse"],
                }),
            )),
        }
    }
}

/// `plan` 的扩展选项（`ADR-0016` / `ADR-0017`）。
///
/// 默认值 = 既有 `'project'` 路径，因此 [`plan`] 的调用方不需要任何改动。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanOptions<'a> {
    /// 材料来源：`None` / `Some("project")` = 工程材料池；`Some("theory")` = 乐理生成。
    pub material_source: Option<&'a str>,
    /// 自定义罗马数字走向；**只**被 `'theory'` 消费（`'project'` 路径忽略它，D2）。
    pub progression: Option<&'a str>,
    /// 追加鼓组声部（`ADR-0017` D1）；只允许与 `material_source: Some("theory")` 同给。
    pub include_drums: Option<bool>,
    /// 追加旋律声部（`ADR-0017` D1）；两源都可给，`'project'` 源上须同时显式 `scale`
    /// （音阶无法从工程材料判出；缺 `scale` ⇒ 响亮拒，见 `plan_with_options` 的 `N1` 注释）。
    pub include_melody: Option<bool>,
    /// 鼓点密度档位（`ADR-0028`）；只允许与 `include_drums: Some(true)` 同给。
    /// `None` / `Some("normal")` = 逐字节维持既有鼓组输出。
    pub drum_density: Option<&'a str>,
    /// 和声声部的节奏切分（`ADR-0033`）：每个 `ChordSpan` 均匀切成 N 条同音高音符。
    /// `None` / `Some(1)` = 逐字节维持既有和声输出；取值 **1..=16**，只允许与
    /// `material_source: Some("theory")` 同给（鼓/旋律声部**不**受它影响）。
    pub voice_subdivision: Option<u64>,
    /// ⭐ `ADR-0035` D1：**按声部名**给值的切分覆盖表（`{"Bass": 8, "Soprano": 1}`）；
    /// 表里没列出的声部沿用上面的 `voice_subdivision`。取值同样 **1..=16**，只允许与
    /// `material_source: Some("theory")` 同给。
    /// ⚠ 这里传的是**原始 JSON 对象**而不是预解析好的表：`D2` 那三行拒绝（未知名 /
    /// 非整数 / 越界）因此只有**一个**归属，错误载荷的形状也天然一致 —— 预解析会把
    /// "非整数"那一行推到实参读取层，同一张表就分成两个写者了。
    /// `None` / `{}` = 没有任何覆盖 ⇒ 逐字节维持既有和声输出。
    pub voice_subdivisions: Option<&'a Value>,
    /// ⭐ `ADR-0036` D2：**每小节**音头数（鼓组与旋律两条生成路径共用的网格分辨率）。
    /// 单位是"每小节"，与上面两个"每 `ChordSpan` 跨度"的切分参数**不是同一个量**，
    /// 两者互不换算（D2：一个词只有一种单位）。
    /// `None` = 从该流派的拍号导出（[`grid_onsets_per_bar`]；4/4 ⇒ 16 ⇒ 逐字节维持既有输出）。
    /// 下界 `1` 在本层当场拒；上界⛔ **不在本层写常量**（D3：唯一的界是 theory 的
    /// `ProgressionTooDense { slots }`，命中时原样转发成 `maxOnsetsPerBar`）。
    /// 只要求 `include_drums` 或 `include_melody` 至少一条在场（D4）；
    /// `material_source` 为 `theory` 或 `project` 时两条路径都生成并消费本键
    /// （审计 `N1`，提交 `fe9f47ff9`），因此**不按材料源拒绝**。
    pub onsets_per_bar: Option<u64>,
    /// ⭐ `ADR-0037` D1：既有**两级**力度阶梯的下档 —— 和声声部的全部音符，
    /// 以及鼓（`hit.accent`）与旋律（`chord_tone`）里**非**重音的那档。
    /// `None` = [`THEORY_VELOCITY`]（96）⇒ 逐字节维持既有输出（D2）。取值 `0..=127`。
    pub velocity_min: Option<u64>,
    /// ⭐ `ADR-0037` D1：阶梯的上档 —— 鼓与旋律里被登记为重音／和弦音的那档。
    /// `None` = [`ACCENT_VELOCITY`]（112）。取值 `0..=127`，且必须 `>= velocity_min`（D3）。
    pub velocity_max: Option<u64>,
    /// ⭐ `ADR-0038` D1：旋律音高窗口的**下端**（单位 = MIDI 音高值，`0..=127`）。
    /// `None` = [`MELODY_LOWER_BOUND`]（48）⇒ 逐字节维持既有输出（D2）。
    /// ⚠ 只被**旋律生成路径**读取 —— 和声声部的音域是 `ADR-0028` 的 `SECTION_THREE_VOICES`，
    /// 因此必须与 `include_melody: Some(true)` 同给（D3）。
    pub melody_lower: Option<u64>,
    /// ⭐ `ADR-0038` D1：旋律音高窗口的**上端**。`None` = [`MELODY_UPPER_BOUND`]（84）。
    /// 取值 `0..=127`，且必须 `>= melody_lower`（D1）。
    pub melody_upper: Option<u64>,
    /// ⭐ `ADR-0039` D1：旋律**相邻两音的跳进上界**（单位 = 半音距离，⛔ MIDI 音高值）。
    /// `None` = [`MELODY_MAX_LEAP`]（12）⇒ 逐字节维持既有输出（D2）。`0` = 只允许同音反复
    /// （合法：theory 实测把整条旋律压成单音，onset 数不变）；大于窗口宽度的取值 = 实际不设限。
    /// ⚠ 消费点与 `melody_lower`/`melody_upper` 同一个（只被旋律路径读取）⇒ 耦合口径相同（D3）。
    pub melody_max_leap: Option<u64>,
    /// ⭐ `ADR-0040` D1：**和声声部**相邻两和弦之间的跳进上界（单位 = 半音距离）。
    /// `None` = 不覆盖 theory 的出厂值（3 声部 `THREE_VOICES`、4 声部 `FOUR_VOICES`，两者实测同为 12）
    /// ⇒ 逐字节维持既有输出。取值 `0..=127`；`0` 合法但**可行性随进行移动**（D4）。
    /// ⚠ 消费点和声路径（`theory_contents`）⇒ 只要求 `material_source` 为 theory，
    /// ⛔ 不要求 `include_melody`/`include_drums`（D3，与旋律三键是**不同**口径）。
    pub harmony_max_voice_jump: Option<u64>,
    /// ⭐ `ADR-0041` D1：鼓网格的**摇摆比例**（千分比，`500..=1000`，`500` = 平直）。
    /// `None` = **不覆盖**该流派登记的 `GenreRule::swing`（`GenreRule::swing_permille()`
    /// 未登记时给 theory `None` = 平直路径）⇒ 逐字节维持既有输出（D2）。
    /// ⚠ 缺省**不是一个固定数字**：现读 `GENRES` 182 条里 **148 条不登记**（走平直）、
    /// **34 条登记** 540..=660（⛔ 一条登记 500）⇒ 契约里因此⛔ 写 `default`（D5）。
    /// ⚠ 消费点是**鼓轨**（`theory_drum_pattern`）⇒ 必须与 `include_drums: Some(true)` 同给（D3），
    /// 与 `drum_density` 是同一条耦合口径；和声与旋律⛔ 读它。
    pub swing_permille: Option<u64>,
    /// ⭐ `ADR-0043` D1：军鼓落在**第几拍**（单位 = 拍序号，第 0 基；`1` = 每一拍都打）。
    /// `None` = **不覆盖** theory 的派生值 `default_backbeat(meter)`（偶数拍取中点、奇数拍取
    /// 中间那拍；实测 4/4→2、3/4→2、2/4→1、5/4→3、6/8→1）⇒ 逐字节维持既有输出（D5）。
    /// ⚠ 合法界**随拍号移动**（`1..=该拍号的拍数`）⇒ 契约里因此⛔ 写 `default`、⛔ 写 `maximum`（D1/D2）。
    /// ⚠ 消费点是**鼓轨**（`theory_drum_pattern` 里 `swung_styled_drum_pattern` 的 `backbeat` 实参）
    /// ⇒ 耦合口径与 `swing_permille` / `drum_density` 同一支（要鼓轨在场，D3）。
    /// ⚠ 与摇摆那根轴**不同**：本键会**加／筛击点**（实测 4/4 夹具 96 ↔ 88 ↔ 84 条），
    /// 改的只有军鼓的**落点与条数**（⛔ 不改其它鼓件、⛔ 不改音色/力度/时值）。
    pub drum_backbeat: Option<u64>,
    /// ⭐ `ADR-0044` D1：鼓的**底鼓口径**（单位 = 档位名，⛔ 数字、⛔ 枚举下标）。
    /// `None` = **不覆盖**该流派登记的 `GenreRule::drum_style` ⇒ 逐字节维持既有输出（D2）。
    /// ⚠ 缺省**不是一个固定字符串**：现读 `GENRES` 182 条里 **169 条**登记 `Metric`、
    /// **13 条**登记 `FourOnTheFloor`（`disco`/`house`/`techno`/`trance` 那一支）⇒ 契约里⛔ 写 `default`（D5）。
    /// 界 = theory 公开的 `DrumStyle::ALL` × `name()`（现读两项），⛔ 本层另立一份字符串表（D2）。
    /// ⚠ 消费点是**鼓轨**（`swung_styled_drum_pattern` 的 `style` 实参）⇒ 耦合口径与
    /// `swing_permille` / `drum_density` / `drum_backbeat` **同一支**（只要求鼓轨在场：`includeDrums:true`；`'project'` 与 `'theory'` 两源同口径，D3）。
    /// ⚠ 本键**只动底鼓**：实测可测的 518 组里，**非底鼓**击点的 `(音色, 起点, 时值, 力度)` 表
    /// 两档**逐条相同**（与 `drum_backbeat` 会同时加/筛军鼓是**不同**的形状）。
    pub drum_style: Option<&'a str>,
    /// ⭐ `ADR-0046` D1：**拍内分组**（单位 = 拍数序列，逐项 = 该组的拍数；⛔ tick、⛔ "每小节打几下"）。
    /// `None` = **不覆盖** theory 的派生气径（拍号自身的度量层级：组起点 = 该拍号判成强位的拍）
    /// ⇒ 逐字节维持既有输出（D4）。
    /// ⚠ 合法形状**随拍号移动**（逐项 `>= 1` 且总和 == 该拍号的 `felt_beats_per_bar(meter)`，
    /// 实测 4/4 ⇒ `[4]` / `[2,2]` / `[1,1,1,1]`、5/4 ⇒ `[5]` / `[3,2]` / `[2,3]`、6/8 ⇒ `[2]` / `[1,1]`）
    /// ⇒ 契约里因此⛔ 写 `default`、⛔ 写 `maximum`（两者都随拍号移动，D5）。
    /// ⚠ 合法性由 theory 的 [`BeatGrouping::new`] **判**（本层只做 `u8` 的类型面转换 ⇒
    /// ⛔ 在本层重算"总和 == 拍数"那条规则，D2）。
    /// ⚠ 消费点是**鼓轨**（`swung_styled_drum_pattern` 的 `grouping` 实参）⇒ 耦合口径与
    /// `swing_permille` / `drum_backbeat` / `drum_style` **同一支**（只要求鼓轨在场：`includeDrums:true`；`'project'` 与 `'theory'` 两源同口径，D3）。
    /// ⚠ 本键改的是**底鼓与吊镲的落点、以及重音读数**（`weight` 取 `metric_weight_in` 与
    /// `metric_weight_grouped` 的较大者 ⇒ 力度档跟着变），⛔ 改网格：踩镲条数与起点逐条不变（D6）。
    pub beat_grouping: Option<&'a [u64]>,
    /// ⭐ `ADR-0045` D1：旋律**取音**的种子（单位 = `u64`，界 `0..=u64::MAX`）。
    /// `None` = [`section_seed`] 从 `section_id` 派生 ⇒ 逐字节维持既有输出（D5：`section_seed`
    /// 的调用点因此**上移一处**，"没给就派生"由结构保证而⛔ 靠判据）。
    /// ⚠ 它改的是**音高选择**与随之而变的**力度档**（`chord_tone` 是音高的函数），
    /// ⛔ 改网格（`start_tick`/`duration_ticks` 全部来自 `rhythm_grid`）⇒ 对外措辞说
    /// "换一组音高与重音分布"，⛔ 叫它"随机种子"（D7）。
    /// ⚠ 可行性也随种子移动（`pick_within_leap` 依赖 `previous`）⇒ 同参数换个种子，
    /// `NoFeasibleVoicing` 可能出现也可能消失；本层⛔ 判定种子好坏（D2），把它留给 theory。
    /// ⚠ 消费点是**旋律轨** ⇒ 耦合口径与 `melodyLower`/`melodyUpper`/`melodyMaxLeap`
    /// **同一支**（只要求 `includeMelody: true` 在场；`materialSource` 可为 `theory`
    /// 或 `project`，D3）。
    pub melody_seed: Option<u64>,
    /// ⭐ 审计 `N3`：和声**编排种子**（单位 = `u64`，界 `0..=u64::MAX`）。
    /// `None` = 逐字节维持既有输出（走向取流派 `progression_at(0)`、音阶取
    /// `primary_scale`）。给了 ⇒ 走向改由 `GenreRule::progression_for(seed)`
    /// 抽取；`scale` 键缺席时音阶改由 `GenreRule::scale_for(tonic, seed)`
    /// 抽取 —— 与 `melodySeed` 同一支"换个数再来一版"的语义（消费点不同：
    /// melodySeed 换音高，harmonySeed 换**已登记的**走向/音阶条目）。
    /// ⚠ 只被 theory 路径消费 ⇒ 与 `progression` 同一条耦合口径；`progression`
    /// 与 `scale` **都**显式给了时种子没有可消费的槽位 ⇒ 响亮拒绝
    /// （"给了必须被消费"）。⚠ theory 的鼓生成没有种子入参（`drumSeed` 是
    /// 刻意缺席项 —— `swung_styled_drum_pattern` 全量确定性），本键**不**兼作鼓种子。
    pub harmony_seed: Option<u64>,
    /// ⭐ 审计 `N2`：`'project'` 材料路径的**指名材料表**（片段池条目身份数组，
    /// 第 `i` 项喂第 `i` 个声部）。`None` = 逐字节维持既有行为（可用材料按
    /// `clip_pool` 顺序轮询分配）。
    /// ⚠ 只允许与 `materialSource: "project"`（或缺省）同给 —— theory 路径
    /// 不读片段池，给了就是静默忽略 ⇒ 响亮拒绝（与 `progression` 同口径）。
    /// 长度必须**恰等于**声部数（⛔ 像缺省路径那样轮询重复 —— 指名就该
    /// 对每个声部点名）；每一项必须在 `clip_pool` 里存在且是可用的 MIDI
    /// 材料（至少一个音符），重复项**允许**（同一材料喂多个声部是显式写的）。
    pub material_clip_ids: Option<&'a [EntityId]>,
    /// ⭐ 审计 `N9`：**复用既有音轨**（音轨身份数组，第 `i` 项是第 `i` 个声部的
    /// 目标音轨）。`None` = 逐字节维持既有行为（每个声部新开一条确定性派生轨）。
    /// ⚠ 长度必须**恰等于**声部数（含鼓组/旋律追加的声部 —— 与 `materialClipIds`
    /// 同一条"指名就该点名"的口径）；每一项必须在 `project.tracks` 里存在且
    /// 是 `TrackKind::Midi`（片段内容一律是 MIDI 材料）；**不允许重复项**
    /// （两个声部复用同一条轨会给出相同的确定性 `edge_id` ⇒ 边身份冲突）。
    /// 复用的轨**不**追加 `Op::AddTrack`、**不**改名改电平；路由按现状补齐 —
    /// 节点缺席补 `AddRoutingNode`、`track → bus` 的 `TrackToBus` 边缺席补
    /// `ConnectRouting`（身份照常确定性派生），已在位的就跳过。
    pub part_tracks: Option<&'a [EntityId]>,
}

/// 一个声部的身份（两条材料路径共用）。
struct PartPlan {
    track_id: EntityId,
    clip_id: EntityId,
    placement_id: EntityId,
    edge_id: EntityId,
    name: String,
    /// 声部名（`Bass` / `Drums` / `Melody` …，进 `soundSources[].part`）。
    part: String,
    /// 是不是鼓声部（决定装默认鼓机还是默认乐器）。
    is_drum: bool,
    color: Option<String>,
    /// ⭐ G6：生成时的默认轨电平（见 [`part_volume_db`]）。
    volume_db: f32,
    /// ⭐ 审计 `N9`：`track_id` 指向**既有**音轨（`partTracks` 指名）⇒ 装配相位
    /// 不追加 `Op::AddTrack`，路由按现状补齐而不是无条件新建。
    track_reused: bool,
}

/// 声部身份（低 → 高，顺序 = `parts`）。
fn part_plans(
    section_id: EntityId,
    section_name: &str,
    parts: &[&str],
    bus: EntityId,
    part_tracks: Option<&[EntityId]>,
) -> Vec<PartPlan> {
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let name = format!("{section_name} · {part}");
            PartPlan {
                // ⭐ 审计 `N9`：指名复用时 `track_id` 就是既有轨的身份（已由
                // `resolve_part_tracks` 验过存在性与 `TrackKind::Midi`），
                // ⛔ 不再派生新身份。
                track_id: part_tracks.map_or_else(
                    || deterministic_id(&format!("part:{section_id}:{index}:{part}")),
                    |ids| ids[index],
                ),
                track_reused: part_tracks.is_some(),
                clip_id: deterministic_id(&format!("clip:{section_id}:{index}:{part}")),
                placement_id: deterministic_id(&format!("placement:{section_id}:{index}:{part}")),
                edge_id: deterministic_id(&format!("edge:{section_id}:{index}:{part}:{bus}")),
                name,
                part: (*part).to_owned(),
                is_drum: *part == DRUMS_PART,
                color: COLORS.get(index % COLORS.len()).map(|c| (*c).to_owned()),
                volume_db: part_volume_db(part),
            }
        })
        .collect()
}

/// ⭐ 审计 `N9`：`partTracks` 指名的既有音轨**逐项校验**（三条失败分开报，
/// 载荷各带定位数据，⛔ 折叠成一条"音轨不可用"）：
///
/// - 长度必须恰等于声部数（⛔ 像缺省路径那样随声部派生 —— 指名就该点名）；
/// - 每一项必须在 `project.tracks` 里存在且是 `TrackKind::Midi`；
/// - **不允许重复项** —— 两个声部复用同一条轨会分到同一个确定性
///   `edge_id`（派生键里不含声部下标以外可区分的部分 ⇒ 边身份冲突）。
fn resolve_part_tracks(
    project: &YebanProjectV1,
    part_plans_parts: &[&str],
    ids: &[EntityId],
) -> Result<(), BuildFault> {
    if ids.len() != part_plans_parts.len() {
        return Err(BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!(
                "`partTracks` 必须对每个声部各给一条音轨 (需要 {} 条, 实际 {})",
                part_plans_parts.len(),
                ids.len()
            ),
            json!({
                "partTracks": ids.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
                "received": ids.len(),
                "requiredParts": part_plans_parts.len(),
                "parts": part_plans_parts,
            }),
        ));
    }
    for id in ids {
        let Some(track) = project.tracks.get(id) else {
            return Err(BuildFault::domain(
                BuildCode::TrackNotFound,
                format!(
                    "`partTracks` 指名的音轨 {} 不存在",
                    id.to_canonical_string()
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "trackIds": project
                        .tracks
                        .keys()
                        .map(EntityId::to_canonical_string)
                        .collect::<Vec<_>>(),
                }),
            ));
        };
        if track.kind != TrackKind::Midi {
            return Err(BuildFault::domain(
                BuildCode::TrackNotFound,
                format!(
                    "`partTracks` 指名的音轨 {} ({}) 不是 MIDI 轨 (kind: {:?})",
                    id.to_canonical_string(),
                    track.name,
                    track.kind
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "trackName": track.name,
                    "trackKind": format!("{:?}", track.kind),
                    "acceptedKind": "Midi",
                }),
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in ids {
        if !seen.insert(*id) {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`partTracks` 不允许重复项 ({} 出现了两次 —— 两个声部共用一轨会产生相同的边身份)",
                    id.to_canonical_string()
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "hint": "让每个声部各用一条音轨, 或去掉 partTracks 让装配派生新轨",
                }),
            ));
        }
    }
    Ok(())
}

/// 这条既有音轨**已有的音源**（`None` = 没有可发声的音源）。
///
/// 口径（T-FIX-654 简报要求逐字对应：非旁通的乐器 / 鼓机 / 采样器绑定）：
/// - 采样器绑定（`track.sampler`）恒算音源（它没有旁通概念）；
/// - 非旁通的 `InternalInstrument` 设备：键位映射完整 ⇒ 鼓机；
///   带至少一个合成器音源识别键（[`is_synth_source_param`]，与引擎
///   `DeviceTone::is_source` 同口径）⇒ 乐器；
/// - 其余（只有旁通设备、只有 `InternalEffect`、只有音色/包络键的乐器设备、
///   键位不全的鼓机设备）⇒ **不算**音源：按引擎规则它们都不发声，
///   复用这样的轨必须补默认设备，否则就是静默段落。
///
/// 返回 `(说明, 设备身份?, 设备名?)` —— 说明进 `soundSources[].detail`。
fn existing_sound_source(track: &TrackV3) -> Option<(String, Option<EntityId>, Option<String>)> {
    if let Some(binding) = &track.sampler {
        return Some((format!("sampler: {}", binding.path), None, None));
    }
    for device in &track.devices {
        if device.bypassed || device.kind != DeviceKind::InternalInstrument {
            continue;
        }
        // 鼓机优先：键位映射完整就是鼓机（哪怕它同时带合成器键，引擎投影也是鼓机赢）。
        let has_drum_key = device
            .params
            .iter()
            .any(|param| consumes_drum_param(&param.name.to_ascii_lowercase()));
        if has_drum_key && incomplete_drum_note_map(device).is_none() {
            return Some((
                format!("drum machine: {}", device.name),
                Some(device.id),
                Some(device.name.clone()),
            ));
        }
        if device
            .params
            .iter()
            .any(|param| is_instrument_source_param(&param.name))
        {
            return Some((
                format!("instrument: {}", device.name),
                Some(device.id),
                Some(device.name.clone()),
            ));
        }
    }
    None
}

/// 一条声部音轨的**音源说明**（进响应 `data.soundSources[]`，与
/// [`SectionPlan::sound_sources`] 同形）。
///
/// 四键恒在（与 `output_schema::propose_section` 的 `soundSources[]` 名册逐键对应）；
/// `deviceId` 没有设备时为 `null`（沿用已有采样器绑定时，`detail` 带采样器路径）。
/// `kind` 三值见 [`SectionPlan::sound_sources`]。
fn sound_source_record(
    track_id: EntityId,
    kind: &'static str,
    device_id: Option<EntityId>,
    detail: &str,
) -> Value {
    // 四键：轨名与声部名由 `willCreate.tracks[]` 以 `trackId` 连接（不在此处
    // 重复），设备名由 `kind` 决定（默认乐器/鼓机恒定名），`existing` 的
    // 设备或采样器身份写进 `detail`。BASELINE-006 预算（16 小节往返
    // ≤4096 B）要求这份名册不携带可连接的重复字段。
    json!({
        "trackId": track_id.to_canonical_string(),
        "kind": kind,
        "deviceId": device_id.map(|id| id.to_canonical_string()),
        "detail": detail,
    })
}

/// `'project'` 路径的材料内容：每个声部轮转取一条真实材料（等于既有行为）。
///
/// 材料选择、移调量与音阶内收拢都没动，只是把"挑材料"从装配相位抽成一个
/// 可单独测试的函数。
///
/// ⭐ 审计 `N2`：`named` 在场时**不**轮询 —— 第 `i` 个声部消费 `named[i]`
/// 指名的片段池条目。长度必须恰等于声部数、每一项必须存在且是可用 MIDI
/// 材料（至少一个音符）；三类失败分开报（长度 / 找不到 / 不可用），载荷
/// 各带定位数据，⛔ 折叠成一条"材料不可用"。
fn project_contents(
    project: &YebanProjectV1,
    scale: Option<&Scale>,
    theory_scale: Option<&TheoryScale>,
    part_plans: &[PartPlan],
    named: Option<&[EntityId]>,
) -> Result<Vec<BTreeMap<EntityId, MidiNote>>, BuildFault> {
    let materials = match named {
        Some(ids) => {
            if ids.len() != part_plans.len() {
                return Err(BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!(
                        "`materialClipIds` 必须对每个声部各给一条 (需要 {} 条, 实际 {})",
                        part_plans.len(),
                        ids.len()
                    ),
                    json!({
                        "materialClipIds": ids.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
                        "received": ids.len(),
                        "requiredParts": part_plans.len(),
                        "parts": part_plans.iter().map(|part| part.name.clone()).collect::<Vec<_>>(),
                    }),
                ));
            }
            let mut resolved = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(entry) = project.clip_pool.get(id) else {
                    return Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段池条目 {} 不存在",
                            id.to_canonical_string()
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipPoolEntries": project
                                .clip_pool
                                .keys()
                                .map(EntityId::to_canonical_string)
                                .collect::<Vec<_>>(),
                        }),
                    ));
                };
                let Some(notes) = entry.content.notes() else {
                    return Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段 {} ({}) 不是 MIDI 材料",
                            id.to_canonical_string(),
                            entry.name
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipName": entry.name,
                            "acceptedContent": "Midi clip with at least one note",
                        }),
                    ));
                };
                let Some(root) = notes.values().map(|note| note.pitch).min() else {
                    return Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段 {} ({}) 一个音符都没有",
                            id.to_canonical_string(),
                            entry.name
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipName": entry.name,
                            "acceptedContent": "Midi clip with at least one note",
                        }),
                    ));
                };
                resolved.push(Material {
                    id: entry.id,
                    root_pc: root % 12,
                });
            }
            resolved
        }
        None => usable_materials(project),
    };
    if materials.is_empty() {
        return Err(BuildFault::domain(
            BuildCode::ClipNotFound,
            "片段池 `clip_pool` 里没有可用作配器材料的条目 (需要 MIDI 且至少一个音符)",
            json!({
                "missing": "usableClipPoolEntries",
                "acceptedContent": "Midi clip with at least one note",
                "clipPoolEntries": project
                    .clip_pool
                    .keys()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>(),
                "clipPoolEntryCount": project.clip_pool.len(),
                "requiredParts": part_plans.len(),
                "why": "配器骨架的每个声部都要一条真实片段池条目; 本线不做'凭空造 id', \
                        也不退回含糊的 unwired",
            }),
        ));
    }
    Ok(part_plans
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let material = materials[index % materials.len()];
            let delta = scale.map_or(0, |scale| {
                (scale.tonic.semitones() + 12 - material.root_pc) % 12
            });
            transposed_notes(project, material.id, part.clip_id, delta, theory_scale)
        })
        .collect())
}

/// `'theory'` 路径在展开前的输入：目标音阶 + 走向文本（都来自 theory）。
struct TheoryInput {
    /// 展开用的音阶（缺省 = 流派 `primary_scale(REFERENCE_TONIC)`）。
    scale: TheoryScale,
    /// 归一化音阶文本（进 `section_id` 种子）。
    scale_label: String,
    /// 走向原文（自定义覆盖 > 流派第 0 条 > 兜底）。
    progression_text: String,
    /// 该流派的规则（鼓组/旋律生成还要读它的拍号、摇摆比例与鼓组口径）。
    rule: &'static GenreRule,
}

impl TheoryInput {
    /// 段落身份的调式/走向后缀。
    fn scale_key(&self) -> String {
        format!("{}:theory:{}", self.scale_label, self.progression_text)
    }
}

/// 选调式与走向（纯函数；失败只可能是 theory 的流派数据自相矛盾）。
fn theory_inputs(
    style_preset: &str,
    scale: Option<&Scale>,
    progression_override: Option<&str>,
    harmony_seed: Option<u64>,
) -> Result<TheoryInput, BuildFault> {
    let rule = genre_rule(style_preset)?;
    // ⭐ 审计 `N3`：种子在场时，没显式给的那两个槽位改由流派的
    // **带种抽取器**填充（`scale_for`/`progression_for` —— 同一个 `seed`
    // 喂两条互相独立的盐 ⇒ 走向与音阶各自换一条登记项）；显式给了的槽位
    // 照吃显式值（种子不覆盖用户指名）。
    let theory_scale = match scale {
        Some(scale) => scale.theory_scale(),
        None => match harmony_seed {
            Some(seed) => rule
                .scale_for(REFERENCE_TONIC, seed)
                .map_err(|error| theory_invalid(style_preset, "scale_for", error))?,
            None => rule
                .primary_scale(REFERENCE_TONIC)
                .map_err(|error| theory_invalid(style_preset, "primary_scale", error))?,
        },
    };
    let scale_label = match scale {
        Some(scale) => scale.canonical(),
        None => format!("{} {}", theory_scale.tonic, theory_scale.kind.name()),
    };
    let progression_text = match progression_override {
        Some(text) => text.to_owned(),
        None => match harmony_seed {
            Some(seed) => rule
                .progression_for(seed)
                .map_err(|error| theory_invalid(style_preset, "progression_for", error))?
                .to_owned(),
            None => rule
                .progression_at(0)
                .unwrap_or(FALLBACK_PROGRESSION)
                .to_owned(),
        },
    };
    Ok(TheoryInput {
        scale: theory_scale,
        scale_label,
        progression_text,
        rule,
    })
}

/// `bars` 转成 theory 的 `u32` 口径；越界 ⇒ [`BuildCode::OutOfRange`]。
fn theory_bars(bars: u64) -> Result<u32, BuildFault> {
    u32::try_from(bars).map_err(|_| {
        BuildFault::domain(
            BuildCode::OutOfRange,
            format!("`bars` 超出 theory 的 u32 范围: {bars}"),
            json!({ "bars": bars }),
        )
    })
}

/// `'theory'` 路径的和弦跨度：走向展开成整数 tick 的 [`ChordSpan`]。
///
/// 鼓组与旋律都消费同一份跨度（`ADR-0017`：旋律必须落在**当前段落展开的**
/// 和弦区段上），因此展开只做一次。
///
/// `progression` 接受**两种**文本：罗马数字级数（`"I-V-vi-IV"`，经
/// [`Progression::parse`] + [`Progression::expand`] 在目标调式上展开）与
/// 绝对和弦符号（`"Dm7-G7-Cmaj7"`，经 [`expand_chord_symbols`] —— 符号自带
/// 根音/性质，不依赖调式）。分词规则两者同一份；判定顺序是**整体先罗马**：
/// 全串能按级数解析就走罗马路径（保住既有行为逐字节不变），失败才尝试把
/// 每个词按 [`Chord::from_symbol`] 解释。混合写法（`"I-Dm7"`）两边都失败。
/// 两条路径都失败时把**两个**解析错误一起回报（调用方一次就知道两种语法
/// 各自卡在哪里），⛔ 只报后失败的那个。
fn theory_spans(
    project: &YebanProjectV1,
    style_preset: &str,
    bars: u64,
    theory: &TheoryInput,
) -> Result<Vec<ChordSpan>, BuildFault> {
    let meter = TheoryMeter {
        numerator: project.time_signature.numerator,
        denominator: project.time_signature.denominator,
    };
    match Progression::parse(&theory.progression_text) {
        Ok(progression) => progression
            .with_meter(meter)
            .with_bars(theory_bars(bars)?)
            .map_err(|error| theory_invalid(style_preset, "Progression::with_bars", error))?
            .expand(&theory.scale)
            .map_err(|error| theory_invalid(style_preset, "Progression::expand", error)),
        Err(roman_error) => {
            expand_chord_symbols(&theory.progression_text, meter, theory_bars(bars)?).map_err(
                |symbol_error| {
                    BuildFault::domain(
                        BuildCode::InvalidParameterRange,
                        format!(
                            "`progression` 既不是合法的罗马数字走向 ({roman_error}) \
                     也不是合法的和弦符号走向 ({symbol_error})"
                        ),
                        json!({
                            "stylePreset": style_preset,
                            "progression": theory.progression_text,
                            "romanError": roman_error.to_string(),
                            "symbolError": symbol_error.to_string(),
                        }),
                    )
                },
            )
        }
    }
}

/// `'theory'` 路径的**解析回显**：调式文本 + 走向原文 + 逐区段的实际和弦。
///
/// 全部读 [`theory_spans`] 已经算出的 [`ChordSpan`]（同一次解析，⛔ 不另解析一遍）。
///
/// 形状与 `yeban_edit_notes` 的 `resolvedParams` 元素一致（`{name, value}`），
/// 三条：
/// - `scale`：归一化调式文本（`theory.scale_label`，与 `section_id` 种子同源）；
/// - `progression`：走向原文（`theory.progression_text`，罗马写法或和弦符号写法都原样）；
/// - `chords`：逐区段 `{bar, startTick, durationTicks, root, symbol, degree}` ——
///   `bar` 从 1 起数，`root` 是按该调求出后的根音音名（`C` / `F#` / `Eb`），
///   `symbol` 是完整和弦记号（`Cmaj7` / `Am` / `G7`），`degree` 是罗马级数原文
///   （由绝对和弦符号展开的区段没有级数来源 ⇒ `null`）。
fn theory_resolved_params(
    theory: &TheoryInput,
    spans: &[ChordSpan],
    ticks_per_bar: u64,
) -> Vec<Value> {
    let chords: Vec<Value> = spans
        .iter()
        .map(|span| {
            let bar = span.start_tick / ticks_per_bar.max(1) + 1;
            json!({
                "bar": bar,
                "startTick": span.start_tick,
                "durationTicks": span.duration_ticks,
                "root": span.chord.root.to_string(),
                "symbol": span.chord.symbol(),
                "degree": span.degree.map(|degree| degree.symbol()),
            })
        })
        .collect();
    vec![
        json!({ "name": "scale", "value": theory.scale_label }),
        json!({ "name": "progression", "value": theory.progression_text }),
        json!({ "name": "chords", "value": chords }),
    ]
}

/// `'theory'` 路径的和声内容：声部连接 → 每声部一张确定性音符表。
///
/// 每个和弦跨满 `ChordSpan` 的时值（块状和声节奏），音符起点/时值都是
/// ⭐ `G8a`（审计 `G8` / `ADR-0028`）：`'theory'` 路径 3 声部的生成音域。
///
/// theory 的出厂 3 声部音域（低音 C3–C5）在紧凑性目标下把 bass 顶到
/// **67–72**（独立探针对 I-V-vi-IV / i-VII-III-vi / I-IV-V-I 实测，MIDI 值；
/// 复现审计读数"bass 落 67–70"）。且**只降下界不收紧上界是无效的**：
/// bass C2–C4 的松音域实测仍只落到 59–60 —— 声部贴着各自**上界**走。
/// 因此 bass 收到 C2–C3（实测落点 47–48 = B2/C3），内声部相应给 G3–G5，
/// 高声部维持出厂 C5–C7。4 声部不动（`FOUR_VOICES` 本就横跨低音区）。
static SECTION_THREE_VOICES: [VoiceRange; 3] = [
    VoiceRange {
        lower: Pitch::C2,
        upper: Pitch::C3,
    },
    VoiceRange {
        lower: Pitch::G3,
        upper: Pitch::G5,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
];

/// ⭐ `ADR-0035` D1/D2：把可选的**按声部名**覆盖表展开成与 `parts` 同长的逐声部粒度表。
///
/// `D2` 的四行拒绝全在这一个函数里（载荷形状因此一致）：
/// 值不是对象 ⇒ `hint` 点名期望形状；键不是该流派的声部名 ⇒ `part` + `allowedParts`；
/// 值不是整数或越出 `1..=16` ⇒ `part` + `range`。空对象 `{}` **合法**（没有覆盖）。
///
/// ⚠ 遍历 `serde_json::Map`（有序）⇒ 同一个请求两次得到同一张表（`ARCH-DET-001`）；
/// JSON 对象里不可能有重复键，所以也⛔ 不存在"两条目抢同一个声部"的顺序问题。
fn voice_subdivision_table(
    style_preset: &str,
    parts: &[&str],
    uniform: u64,
    overrides: Option<&Value>,
) -> Result<Vec<u64>, BuildFault> {
    let Some(overrides) = overrides else {
        return Ok(vec![uniform; parts.len()]);
    };
    let object = overrides.as_object().ok_or_else(|| {
        BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivisions` 必须是声部名到整数的对象",
            json!({
                "stylePreset": style_preset,
                "voiceSubdivisions": overrides,
                "hint": "形状例：{\"Bass\": 8, \"Soprano\": 1}（键只能是该流派的和声声部名）",
            }),
        )
    })?;
    let mut table = vec![uniform; parts.len()];
    for (part, value) in object {
        let index = parts
            .iter()
            .position(|name| *name == part.as_str())
            .ok_or_else(|| {
                BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!(
                        "`voiceSubdivisions` 的键 `{part}` 不是风格预设 `{style_preset}` 的声部名"
                    ),
                    json!({
                        "stylePreset": style_preset,
                        "part": part,
                        "allowedParts": parts,
                    }),
                )
            })?;
        let subdivision = value.as_u64().ok_or_else(|| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`voiceSubdivisions[\"{part}\"]` 必须是 1..={MAX_VOICE_SUBDIVISION} 的整数, 实际收到 {value}"
                ),
                json!({
                    "stylePreset": style_preset,
                    "part": part,
                    "value": value,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            )
        })?;
        if subdivision == 0 || subdivision > MAX_VOICE_SUBDIVISION {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`voiceSubdivisions[\"{part}\"]` 必须在 1..={MAX_VOICE_SUBDIVISION}, 实际 {subdivision}"
                ),
                json!({
                    "stylePreset": style_preset,
                    "part": part,
                    "value": subdivision,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            ));
        }
        table[index] = subdivision;
    }
    Ok(table)
}

/// ⭐ `ADR-0037` D1/D3：把两个可选键折成既有**两级**力度阶梯 `(下档, 上档)`。
///
/// 两个键都不给 ⇒ `(THEORY_VELOCITY, ACCENT_VELOCITY)` ⇒ 逐字节维持既有输出（D2）。
/// ⚠ 越界与倒序的拒绝载荷里**故意不写 `reason` 键** —— 那正是 `onsetsPerBar` 那一族
/// 拒绝的既有形状（`section_build.rs` 里 `{"onsetsPerBar": …, "range": […]}`），
/// 沿用它的形状也就⛔ 动不到 `fault_vocabulary` 的词表与规范面摘要。
fn velocity_ladder(min: Option<u64>, max: Option<u64>) -> Result<(u8, u8), BuildFault> {
    /// 单个键的 `0..=127` 校验。`u8::try_from` 挡 `>255`，`filter` 挡 `128..=255` ⇒ 一条表达式覆盖两种越界。
    fn bound(name: &str, raw: u64) -> Result<u8, BuildFault> {
        u8::try_from(raw)
            .ok()
            .filter(|value| *value <= MIDI_VELOCITY_MAX)
            .ok_or_else(|| {
                BuildFault::domain_with_data(
                    BuildCode::InvalidParameterRange,
                    format!("`{name}` 必须在 0..={MIDI_VELOCITY_MAX}, 实际 {raw}"),
                    json!({ "field": name, "value": raw, "range": [0, MIDI_VELOCITY_MAX] }),
                )
            })
    }
    let lower = match min {
        None => THEORY_VELOCITY,
        Some(raw) => bound("velocityMin", raw)?,
    };
    let upper = match max {
        None => ACCENT_VELOCITY,
        Some(raw) => bound("velocityMax", raw)?,
    };
    if lower > upper {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!("`velocityMin` ({lower}) 必须 <= `velocityMax` ({upper})"),
            json!({
                "field": "velocityMin",
                "velocityMin": lower,
                "velocityMax": upper,
                "hint": "把 `velocityMin` 调到不大于 `velocityMax`（两档相等是合法的单档力度）；上档比下档轻是反重音（演奏法），⛔ 不是力度范围的语义, 本票不支持",
            }),
        ));
    }
    Ok((lower, upper))
}

/// 单个 `0..=127` 键的校验。`u8::try_from` 挡 `>255`，`filter` 挡 `128..=255` ⇒ 一条表达式覆盖两种越界。
///
/// ⭐ `ADR-0039` D4：提到模块级给 [`melody_register`] 与 [`melody_leap`] **共用** ——
/// 同一个界写两遍就是两个写者，改一处漏一处的后果是"文档说 `0..=127`、实际另一套"。
/// 载荷形状（`field` + `value` + `range`）由 `ADR-0038` D4 钉住：⛔ `reason` 键。
fn midi_pitch_bound(name: &str, raw: u64) -> Result<u8, BuildFault> {
    u8::try_from(raw)
        .ok()
        .filter(|value| *value <= MIDI_PITCH_MAX)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!("`{name}` 必须在 0..={MIDI_PITCH_MAX}, 实际 {raw}"),
                json!({ "field": name, "value": raw, "range": [0, MIDI_PITCH_MAX] }),
            )
        })
}

/// ⭐ `ADR-0038` D1/D3：把两个可选键折成旋律的**音高窗口** `(下端, 上端)`。
///
/// 两个键都不给 ⇒ `(MELODY_LOWER_BOUND, MELODY_UPPER_BOUND)` ⇒ 逐字节维持既有输出（D2）。
/// ⛔ 在这里预先判"窗口里有没有音阶音"：那是调式 × 音域的可行性函数，唯一来源是 theory 的
/// `NoFeasibleVoicing`（命中时由 `melody_contents` 走 [`theory_invalid`] 原样转发）——
/// 与 `ADR-0036` D3 对 `onsetsPerBar` 上界的处置同一条理由：本层不抄第二张表。
/// 拒绝载荷⛔ 带 `reason` 键（`ADR-0038` D4 ⇒ `fault_vocabulary` 的词表与摘要不变）。
fn melody_register(lower: Option<u64>, upper: Option<u64>) -> Result<(u8, u8), BuildFault> {
    let low = match lower {
        None => MELODY_LOWER_BOUND,
        Some(raw) => midi_pitch_bound("melodyLower", raw)?,
    };
    let high = match upper {
        None => MELODY_UPPER_BOUND,
        Some(raw) => midi_pitch_bound("melodyUpper", raw)?,
    };
    if low > high {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!("`melodyLower` ({low}) 必须 <= `melodyUpper` ({high})"),
            json!({
                "field": "melodyLower",
                "melodyLower": low,
                "melodyUpper": high,
                "hint": "把 `melodyLower` 调到不大于 `melodyUpper`（两端相等是合法的单音音域）；音高窗口⛔ 没有\"倒着开\"的语义, 本票不支持",
            }),
        ));
    }
    Ok((low, high))
}

/// ⭐ `ADR-0039` D1/D2：把可选键 `melodyMaxLeap` 折成旋律的**跳进上界**（单位 = 半音距离）。
///
/// 键缺席 ⇒ [`MELODY_MAX_LEAP`]（12）⇒ 逐字节维持既有输出（D2）。上界取 `127` 而⛔ 取
/// 更"合理"的 12/24：音高全域是 `0..=127` ⇒ 两音的半音距离在任何输入下都⛔ 可能超过 127，
/// `0..=127` 是恰好的界（既没有永远打不到的合法值，也⛔ 需要本层另立第二张表）。
/// `0` 合法 = 只允许同音反复；大于窗口宽度的取值 = "实际不设限"，那是**语义**而⛔ 错误。
/// ⛔ 在这里预判"这个上界在当前窗口里可不可行"：与 [`melody_register`] 同一条理由，
/// 可行性唯一来源是 theory（`melody.rs` 明文"⛔ 静默放宽上界"），命中时原样转发。
/// 拒绝载荷⛔ 带 `reason` 键（`ADR-0038` D4 的口径直接继承，D5）。
fn melody_leap(raw: Option<u64>) -> Result<u8, BuildFault> {
    match raw {
        None => Ok(MELODY_MAX_LEAP),
        Some(value) => midi_pitch_bound("melodyMaxLeap", value),
    }
}

/// ⭐ `ADR-0040` D1：把可选键 `harmonyMaxVoiceJump` 折成和声声部的**跳进上界**。
///
/// 键缺席 ⇒ `None` ⇒ 调用方**不覆盖** `VoicingConstraints.max_voice_jump`，于是 3 声部取
/// `THREE_VOICES`、4 声部取 `FOUR_VOICES` 各自的出厂值 ⇒ 那个 `12` 只有 theory 一个写者（D1）。
/// 上界 `127` 的理由与 `ADR-0039` D2 同一条（单声部两个音都在 `0..=127` 内）。
/// ⚠ `0` 合法但**是否可行随进行移动**（实测：同和弦反复上可行，`i-VI-III-VII` 上不可行）⇒
/// ⛔ 在本层预判，可行性唯一来源是 theory 的 `NoFeasibleVoicing`（D4，命中时经
/// `theory_invalid(…, "voice_leading::realize", …)` 原样转发）。拒绝载荷⛔ 带 `reason` 键（D7）。
fn harmony_leap(raw: Option<u64>) -> Result<Option<i16>, BuildFault> {
    match raw {
        None => Ok(None),
        Some(value) => Ok(Some(i16::from(midi_pitch_bound(
            "harmonyMaxVoiceJump",
            value,
        )?))),
    }
}

/// ⭐ `ADR-0040` D1/D5：把上界盖到一份 `VoicingConstraints` 上；`None` ⇒ **原样返回**，
/// 于是 3/4 声部各自取 theory 的出厂值（⛔ 在本层再抄一个 `12`）。
fn with_harmony_jump(mut constraints: VoicingConstraints, jump: Option<i16>) -> VoicingConstraints {
    if let Some(jump) = jump {
        constraints.max_voice_jump = jump;
    }
    constraints
}

/// ⭐ `ADR-0041` D1/D2：把可选键 `swingPermille` 折成鼓网格的**摇摆比例**（千分比）。
///
/// 键缺席 ⇒ `None` ⇒ 调用方**不覆盖**流派登记的 `GenreRule::swing`（未登记的流派由 theory
/// 折算成 [`SWING_PERMILLE_STRAIGHT`]）⇒ 那对数字只有 theory 与流派表两个写者，本层⛔ 再抄一个。
/// 界 `500..=1000` 直接复用 theory 公开的两个常量（D2）：`500` = 平直（每对 onset 不推），
/// `1000` = 理论上的全 swing（半个格位偏移），越界在 theory 侧是 `SwingOutOfRange`。
/// ⚠ 本层**只判形状**："这个比例在具体拍号/格位下产不产得出鼓点"仍归 theory
/// （`swung_styled_drum_pattern` 的 `ProgressionTooDense` 经 [`theory_grid_invalid`] 转发）。
/// 拒绝载荷与力度/音域/跳进三族**同形状**（`field` + `value` + `range`），⛔ `reason` 键（D7）。
fn swing_permille_bound(raw: Option<u64>) -> Result<Option<u16>, BuildFault> {
    let Some(value) = raw else {
        return Ok(None);
    };
    u16::try_from(value)
        .ok()
        .filter(|permille| (SWING_PERMILLE_STRAIGHT..=SWING_PERMILLE_MAX).contains(permille))
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`swingPermille` 必须在 {SWING_PERMILLE_STRAIGHT}..={SWING_PERMILLE_MAX}, 实际 {value}"
                ),
                json!({
                    "field": "swingPermille",
                    "value": value,
                    "range": [SWING_PERMILLE_STRAIGHT, SWING_PERMILLE_MAX],
                }),
            )
        })
}

/// ⭐ `ADR-0043` D1/D2：把可选键 `drumBackbeat` 折成鼓组型的**军鼓落点**（拍序号，第 0 基）。
///
/// 键缺席 ⇒ `None` ⇒ 调用方**不覆盖** theory 的派生值 `default_backbeat(meter)` ⇒ 缺省路径
/// 走 `GenreRule::drum_pattern` 薄封装，逐字节不变（D5）。
/// ⚠ 与 [`swing_permille_bound`] 的**结构性差别**：上界不是常量，而是**该拍号的拍数**
/// （实测 4/4 合法 `1..=4`、3/4 `1..=3`、6/8 `1..=2`）⇒ 本函数**必须**拿到 `meter`，
/// 且上界的唯一写者是 theory 的 [`felt_beats_per_bar`]（D2：⛔ 本层抄一张「拍号 → 拍数」表）。
/// `u8::try_from` 挡 `>255`，`1..=felt` 挡 `0` 与超拍数 ⇒ 一条表达式覆盖三种越界。
/// ⚠ 本层**必须**先拒：theory 对这两种越界返回 `Ok(None)`（⛔ 错误、⛔ 静默钳制，
/// `drum.rs` 语义 5），落到本文件的兜底分支就变成一句不点名本键的"拍号推不出可用的鼓组型"。
/// 拒绝载荷与力度/音域/跳进/摇摆四族**同形状**（`field` + `value` + `range`），⛔ `reason` 键（D7）。
fn backbeat_bound(raw: Option<u64>, meter: TheoryMeter) -> Result<Option<Backbeat>, BuildFault> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let beats = felt_beats_per_bar(meter);
    u8::try_from(value)
        .ok()
        .filter(|backbeat| (1..=beats).contains(backbeat))
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`drumBackbeat` 必须在 1..={beats}, 实际 {value}（{beats} = 该流派拍号的拍数）"
                ),
                json!({
                    "field": "drumBackbeat",
                    "value": value,
                    "range": [1, beats],
                }),
            )
        })
}

/// ⭐ `ADR-0046` D2：`beatGrouping` 的**类型面**（`u64` → `u8`）。
///
/// 键缺席 ⇒ `None`（D4：不覆盖拍号自身的度量层级 ⇒ 逐字节不变）。逐项只在这里做
/// `u8` 的类型面转换（`> 255` 无法表达），**语义**合法性（逐项 `>= 1`、总和 ==
/// `felt_beats_per_bar(meter)`）由 theory 的 [`BeatGrouping::new`] 判 —— 调用点那一次
/// `ok_or_else` 与本层的拒绝**共用同一个构造器**，⛔ 在本层重算那条规则（D2）。
fn beat_grouping_u8(raw: Option<&[u64]>) -> Result<Option<Vec<u8>>, BuildFault> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut groups = Vec::with_capacity(raw.len());
    for value in raw {
        let group = u8::try_from(*value).map_err(|_| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!("`beatGrouping` 的每一项都必须是 1..=255 的拍数, 实际 {value}"),
                json!({
                    "field": "beatGrouping",
                    "value": raw,
                }),
            )
        })?;
        groups.push(group);
    }
    Ok(Some(groups))
}

/// ⭐ `ADR-0046` D2/D7：`BeatGrouping::new` 判不合法时的拒绝 —— 点名本键、回显取值、
/// 给出**该拍号的拍数**（⛔ `range`：上界不是常量，写 `[1, n]` 会把它说成逐项的界）。
fn beat_grouping_reject(value: &[u8], meter: TheoryMeter) -> BuildFault {
    let beats = felt_beats_per_bar(meter);
    BuildFault::domain_with_data(
        BuildCode::InvalidParameterRange,
        format!(
            "`beatGrouping` 必须把该流派拍号的 {beats} 拍恰好分完（逐项 >= 1、总和 = {beats}），实际 {value:?}"
        ),
        json!({
            "field": "beatGrouping",
            "value": value,
            "beatsPerBar": beats,
        }),
    )
}

/// ⭐ `ADR-0044` D2：把 `drumStyle` 的**字符串读数**转成已解析档位；`None` = 不覆盖。
///
/// 候选⛔ 写在本层：唯一来源是 theory 公开的 `DrumStyle::ALL` × [`DrumStyle::name`]，
/// 出现第二份写者就是缺陷（与 `DrumDensity::parse` **不同** —— 那两个字面量是本层自定义的词汇）。
/// 未知取值 ⇒ `INVALID_PARAMETER_RANGE`，载荷点名 `field` + `value` + **现场**生成的 `accepted`
/// （⛔ 夹紧、⛔ 静默降级成 `Metric`，`ADR-0036` D3 的同一条口径）。
fn drum_style_choice(raw: Option<&str>) -> Result<Option<DrumStyle>, BuildFault> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let accepted: Vec<&'static str> = DrumStyle::ALL.iter().map(|style| style.name()).collect();
    let value_list = accepted
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(" 或");
    DrumStyle::ALL
        .iter()
        .copied()
        .find(|style| style.name() == value)
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`drumStyle` 必须是 {value_list}, 实际 `{value}`（候选现场取自 theory 的 `DrumStyle::ALL`）"
                ),
                json!({
                    "field": "drumStyle",
                    "value": value,
                    "accepted": accepted,
                }),
            )
        })
}

/// 960 PPQ 的整数 tick；身份由 `section_id + 声部序 + 和弦序` 派生。
///
/// ⭐ `ADR-0033`：`subdivisions[voice]`（调用方已校验 1..=[`MAX_VOICE_SUBDIVISION`]）
/// 把每个 `ChordSpan` 均匀切成 N 条同音高、同力度的音符。
/// ⭐ `ADR-0035` D1：粒度从"一个数"换成"**每个声部一个数**"—— 本函数里
/// ⛔ 没有任何一条算式变了，只是 `subdivision` 逐声部取。
/// ⭐ `ADR-0040` D5：`harmony_jump`（`None` = 不覆盖出厂值）在 3 与 4 声部**两条**路径上都接线
/// —— 只接一条会让同一个键在两种风格预设下有不同的语义。
fn theory_contents(
    style_preset: &str,
    section_id: EntityId,
    voice_count: usize,
    spans: &[ChordSpan],
    subdivisions: &[u64],
    ladder: (u8, u8),
    harmony_jump: Option<i16>,
) -> Result<Vec<BTreeMap<EntityId, MidiNote>>, BuildFault> {
    if subdivisions.len() != voice_count {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            "逐声部切分表与和声声部数不一致",
            json!({
                "voiceCount": voice_count,
                "subdivisions": subdivisions,
            }),
        ));
    }
    let voiced = match voice_count {
        // ⭐ `G8a`（审计 `G8` / `ADR-0028`）：3 声部**不**用 theory 的出厂音域
        // （低音 C3–C5 ⇒ 实测 bass 落点 67–72，比人声还高）。这里给生成路径
        // 一份**自定义**音域：bass 收紧到 C2–C3、内声部 G3–G5、高音不动。
        // ⛔ 不改 `yeban-theory`（模块边界：本 crate 只消费它的公开面）。
        3 => voice_leading::realize(
            spans,
            &with_harmony_jump(
                VoicingConstraints {
                    ranges: &SECTION_THREE_VOICES,
                    ..VoicingConstraints::THREE_VOICES
                },
                harmony_jump,
            ),
        ),
        4 => voice_leading::realize(
            spans,
            &with_harmony_jump(VoicingConstraints::FOUR_VOICES, harmony_jump),
        ),
        other => {
            return Err(BuildFault::domain(
                BuildCode::Conflict,
                format!("理论生成只支持 3/4 声部, 实际 {other}"),
                json!({
                    "stylePreset": style_preset,
                    "voiceCount": other,
                    "namedVoiceCounts": [3, 4],
                }),
            ));
        }
    }
    .map_err(|error| theory_invalid(style_preset, "voice_leading::realize", error))?;
    if voiced.voicings.len() != spans.len()
        || voiced
            .voicings
            .iter()
            .any(|voices| voices.len() != voice_count)
    {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            "theory 的声部连接结果与和弦跨度/声部数不一致",
            json!({
                "chordSpans": spans.len(),
                "voicings": voiced.voicings.len(),
                "voiceCount": voice_count,
            }),
        ));
    }
    Ok((0..voice_count)
        .map(|voice| {
            // ⭐ `ADR-0035` D3：id 种子的两段/三段式条件**下放到每个声部自己**——
            // 该声部 `N == 1` ⇒ 两段式（身份与今天逐字节相同），`N > 1` ⇒ 三段式。
            // ⇒ 给一个声部改粒度⛔ 连带翻动没被改的声部的音符身份。
            let subdivision = subdivisions[voice];
            let mut notes = BTreeMap::new();
            for (chord, span) in spans.iter().enumerate() {
                let pitch = voiced.voicings[chord][voice].value();
                // ⭐ `ADR-0033` D1：整数 tick 均匀切分，**最后一条吸收余数** ⇒
                // 跨度总时值逐字节守恒（相邻无缝无叠）。`N == 1` 保持**现行为**：
                // 一条满跨度音符 + 两段式 id 种子（D3 缺省逐字节兼容契约，
                // 无条件追加 `:0` 会翻动所有 id 与工程哈希）。
                let step = span.duration_ticks / subdivision;
                let tail = subdivision - 1;
                for part in 0..subdivision {
                    let seed = if subdivision == 1 {
                        format!("theory-note:{section_id}:{voice}:{chord}")
                    } else {
                        format!("theory-note:{section_id}:{voice}:{chord}:{part}")
                    };
                    let id = deterministic_id(&seed);
                    let duration = if part == tail {
                        span.duration_ticks - tail * step
                    } else {
                        step
                    };
                    let note = MidiNote {
                        velocity: ladder.0,
                        ..MidiNote::new(id, span.start_tick + part * step, pitch, duration)
                    };
                    notes.insert(id, note);
                }
            }
            notes
        })
        .collect())
}

/// 鼓组型：流派登记的口径优先；`Ok(None)` 时按 `ADR-0017` D1 的兜底入口
/// 再问一次 `swung_styled_drum_pattern`。
///
/// `onsets_per_bar` 已由 [`grid_onsets_per_bar`] 定下（缺省 = 该拍号的格位数，
/// `ADR-0036` D1）；超出格位数时 theory 的 `ProgressionTooDense` 由
/// [`theory_grid_invalid`] 转成带 `maxOnsetsPerBar` 的载荷（D3）。
///
/// ⭐ `ADR-0041` D2：`swing = Some(千分比)` 时**只换那一个实参** —— 实测
/// `GenreRule::drum_pattern` 逐字节等于
/// `swung_styled_drum_pattern(meter, bars, onsets, self.swing_permille()?, None,
/// default_backbeat(meter), drum_style)`，因此**两把标尺都不给**的分支仍走 `drum_pattern`
/// ⇒ 键缺席的输出与今日逐字节相同（D3 的缺省兼容是**结构**保证，⛔ "两个调用恰好算得一样"）。
///
/// ⭐ `ADR-0043` D5：`backbeat` 取**同一形状**的一支 —— 给了就换那一个实参，没给就传
/// `default_backbeat(meter)`（薄封装内部传的正是它）⇒ 只给一把标尺⛔ 顺带改掉另一根轴。
/// 标尺从 [`DrumRulers`] 取（D4：⛔ 再加第 7 个位置参数，那几把 `Option<整数>` 会同形可换）。
fn theory_drum_pattern(
    rule: &'static GenreRule,
    bars: u32,
    style_preset: &str,
    rulers: DrumRulers<'_>,
) -> Result<DrumPattern, BuildFault> {
    let onsets_per_bar = rulers.onsets_per_bar;
    // ⭐ `ADR-0043` D2：上界 = 该流派拍号的拍数 ⇒ 形状校验只能在**这里**（拿到 `meter` 之后）做。
    // ⚠ 必须**先于**调用 theory 判掉：theory 对越界返回 `Ok(None)`（⛔ 错误、⛔ 钳制），
    // 落到下面的兜底分支就变成一句不点名 `drumBackbeat` 的"拍号推不出可用的鼓组型"（读数 4）。
    let backbeat = backbeat_bound(rulers.backbeat, rule.meter_value())?
        .unwrap_or_else(|| default_backbeat(rule.meter_value()));
    // ⭐ `ADR-0043` D5：`swing` 不给时读**流派登记值** —— 那正是薄封装内部读的同一个数，
    // 因此"只给一把标尺"⛔ 顺带改掉另一根轴。登记值本身不合法仍由 theory 判定并经
    // [`theory_invalid`] 原样带出（⛔ 本层判可行性）。写成闭包是为了让 `(None, None)` 那一支
    // ⛔ 触到这条读取（缺省路径的失败面与今日逐字节相同）。
    let resolved_permille = || match rulers.swing {
        Some(permille) => Ok(Some(permille)),
        None => rule
            .swing_permille()
            .map_err(|error| theory_invalid(style_preset, "GenreRule::swing_permille", error)),
    };
    // ⭐ `ADR-0044` D5：不给档位时读**流派登记值** —— 那正是薄封装内部读的同一个数，因此
    // "只给一把标尺"⛔ 顺带改掉另一根轴。这一步⛔ 会失败（候选已在读参数时按 `DrumStyle::ALL` 判过）。
    let resolved_style = rulers.style.unwrap_or(rule.drum_style);
    // ⭐ `ADR-0046` D2：分组的合法形状随拍号移动 ⇒ 与 `backbeat` 同一处判。两次转换共用
    // **同一个**构造器：`u8` 的类型面在 [`beat_grouping_u8`]，语义面在这一次 `ok_or_else`
    // —— 因此本层没有第二份"逐项非零、总和等于拍数"的规则（D2）。
    let groups = beat_grouping_u8(rulers.grouping)?;
    let grouping = match groups.as_deref() {
        None => None,
        Some(raw) => Some(
            BeatGrouping::new(rule.meter_value(), raw)
                .ok_or_else(|| beat_grouping_reject(raw, rule.meter_value()))?,
        ),
    };
    let (asked, step) = match (rulers.swing, rulers.backbeat, rulers.style, rulers.grouping) {
        // ⭐ `ADR-0046` D4：四把鼓线标尺都不给 ⇒ 走薄封装（= 接线前的路径，逐字节不变）。
        (None, None, None, None) => (
            rule.drum_pattern(bars, onsets_per_bar),
            "GenreRule::drum_pattern",
        ),
        _ => (
            swung_styled_drum_pattern(
                rule.meter_value(),
                bars,
                onsets_per_bar,
                resolved_permille()?,
                grouping,
                backbeat,
                resolved_style,
            ),
            // ⚠ 复用本文件**已有**的这一步骤名（兜底分支就在用它）⇒ ⛔ 新增故障词（D7）。
            "swung_styled_drum_pattern",
        ),
    };
    let pattern = asked
        .map_err(|error| theory_grid_invalid(style_preset, step, error, rule, onsets_per_bar))?;
    if let Some(pattern) = pattern {
        return Ok(pattern);
    }
    let permille = resolved_permille()?;
    swung_styled_drum_pattern(
        rule.meter_value(),
        bars,
        onsets_per_bar,
        permille,
        grouping,
        backbeat,
        resolved_style,
    )
    .map_err(|error| {
        theory_grid_invalid(
            style_preset,
            "swung_styled_drum_pattern",
            error,
            rule,
            onsets_per_bar,
        )
    })?
    .ok_or_else(|| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("流派 `{style_preset}` 的拍号推不出可用的鼓组型"),
            json!({
                "stylePreset": style_preset,
                "theoryStep": "GenreRule::drum_pattern",
                "bars": bars,
                "onsetsPerBar": onsets_per_bar,
            }),
        )
    })
}

/// 鼓轨消费的**七把标尺**：筛点档、网格密度、力度两档、摇摆比例、军鼓落点、底鼓口径与拍内分组。
///
/// ⭐ `ADR-0041` D4：与 [`MelodyRulers`] 同一条理由 —— `drum_contents` 加上摇摆就是
/// 第 8 个参数，而 `clippy::too_many_arguments` 在本仓是**承重信号**（`G8f` 第一批
/// 就是被它烧掉一整轮 CI），⛔ 用 `allow` 压掉。这里另外有一条更硬的理由：
/// `density`、`onsets_per_bar`、`ladder` 与 `swing` 里有两对**同类型**的数
/// （`(u8, u8)` 的力度档，以及 `u64`/`u32`/`u16` 的三个整数），把它们写成**命名字段**
/// 后，"把切分当密度传"这类调错顺序在编译期就完蛋。
/// ⭐ `ADR-0043` D4：`backbeat` 是第 5 个字段 —— 它与 `swing` 同为 `Option<整数>`，
/// [`theory_drum_pattern`] 也因此改收整个 `DrumRulers`（⛔ 给它加第 7 个位置参数）。
#[derive(Clone, Copy, Debug)]
struct DrumRulers<'a> {
    /// 筛点档（`normal` / `sparse`）—— [`DrumDensity::parse`] 的结果（`ADR-0028`）。
    density: DrumDensity,
    /// 每小节的 onset 数 —— [`grid_onsets_per_bar`] 的结果（`ADR-0036`）。
    onsets_per_bar: u32,
    /// 力度两档 `(下档, 上档)` —— [`velocity_ladder`] 的结果（`ADR-0037`）。
    ladder: (u8, u8),
    /// ⭐ `ADR-0041`：摇摆千分比；`None` = **不覆盖**流派登记的值（D2）。
    swing: Option<u16>,
    /// ⭐ `ADR-0043`：军鼓落点的拍序号（**原始读数**）；`None` = **不覆盖** theory 的派生值
    /// `default_backbeat(meter)`（D1）。⚠ 界**随拍号移动** ⇒ 校验⛔ 发生在读参数时，
    /// 只能在 [`theory_drum_pattern`] 里拿到 `rule.meter_value()` 之后由 [`backbeat_bound`] 做（D2）。
    backbeat: Option<u64>,
    /// ⭐ `ADR-0044` D4：底鼓口径（**已解析**的档位，⛔ `Option<&str>` —— 形状拒绝必须在读参数时
    /// 就点名是哪个键）；`None` = **不覆盖**该流派登记的 `GenreRule::drum_style`（D1）。
    /// 它是第 6 个字段：与 `backbeat` 同为"最后一处写死的实参"，⛔ 用位置参数传（同 D4 的理由）。
    style: Option<DrumStyle>,
    /// ⭐ `ADR-0046` D4：拍内分组（**原始读数**，逐项 = 该组的拍数）；`None` = **不覆盖**
    /// 拍号自身的度量层级（D1）。⚠ 合法形状随拍号移动 ⇒ 校验⛔ 发生在读参数时，
    /// 只能在 [`theory_drum_pattern`] 里拿到 `rule.meter_value()` 之后由 [`beat_grouping_u8`] 做（D2）。
    grouping: Option<&'a [u64]>,
}

/// ⭐ 审计 `N1`：工程材料 ⇒ 和弦跨度（`includeMelody` on `'project'` 的入口）。
///
/// 逐小节把**和声声部**材料片段里与该小节相交的全部音高收成 voicing，
/// [`Chord::from_voicing`] 判出和弦（口径 = theory 的和弦识别表：3..=5 个音类
/// 才判得出）。该小节无相交音符 ⇒ 沿用上一小节判出的和弦（延音是和声的语义，
/// ⛔ 静默改判"无和弦"）；首小节就无相交音符、或某小节 voicing 判不出 ⇒
/// [`BuildCode::InvalidParameterRange`] 带 `bar` 与 `hint`（⛔ 静默换和弦、
/// ⛔ 拿邻近和弦充数 —— 那会给旋律配上用户没写的和声）。
///
/// ⚠ `degree` 恒 `None`：材料只有音高没有级数来源 —— 与
/// [`expand_chord_symbols`] 对绝对符号展开同一口径。
fn material_spans(
    harmony_contents: &[BTreeMap<EntityId, MidiNote>],
    ticks_per_bar: u64,
    bars: u64,
) -> Result<Vec<ChordSpan>, BuildFault> {
    let mut spans: Vec<ChordSpan> = Vec::with_capacity(bars as usize);
    for bar in 0..bars {
        let bar_start = bar.saturating_mul(ticks_per_bar);
        let bar_end = bar_start.saturating_add(ticks_per_bar);
        let mut pitches: Vec<Pitch> = Vec::new();
        for notes in harmony_contents {
            for note in notes.values() {
                let note_end = note.start_tick.saturating_add(note.duration_ticks.max(1));
                if note.start_tick < bar_end
                    && note_end > bar_start
                    && let Ok(pitch) = Pitch::new(i32::from(note.pitch))
                {
                    pitches.push(pitch);
                }
            }
        }
        let chord = if pitches.is_empty() {
            spans.last().map(|span| span.chord)
        } else {
            Chord::from_voicing(&pitches)
        };
        let Some(chord) = chord else {
            return Err(BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "第 {bar} 小节的材料音高判不出和弦（相交音类须为 3..=5 个），旋律无可依的和声"
                ),
                json!({
                    "bar": bar,
                    "hint": "材料片段每小节需含 3..=5 个音类的和弦 voicing；也可换 materialSource: \"theory\" 由理论生成和声再配旋律",
                }),
            ));
        };
        spans.push(ChordSpan {
            start_tick: bar_start,
            duration_ticks: ticks_per_bar,
            degree: None,
            chord,
        });
    }
    Ok(spans)
}

/// `'theory'` 路径的鼓组内容（`ADR-0017` D1）。
///
/// 每个 [`DrumHit`](yeban_theory::drum::DrumHit) 变成一条 GM 打击乐音符：
/// 音高 = `hit.voice.gm_key()`（36/38/42/51）、起点 = `hit.tick`、
/// 时值固定 120 tick、力度按 `accent` 取 `rulers.ladder` 的两档（缺省 112/96，`ADR-0037` D1）。
fn drum_contents(
    rule: &'static GenreRule,
    bars: u64,
    style_preset: &str,
    section_id: EntityId,
    rulers: DrumRulers<'_>,
) -> Result<BTreeMap<EntityId, MidiNote>, BuildFault> {
    let pattern = theory_drum_pattern(rule, theory_bars(bars)?, style_preset, rulers)?;
    let mut notes = BTreeMap::new();
    for (hit_index, hit) in pattern.hits().iter().enumerate() {
        // ⭐ `ADR-0028` D3：`sparse` = 只留重音（口径来自流派登记的
        // `hit.accent`，本表不另立规则）。`normal` 一行都不筛 ⇒ 缺省路径
        // 逐字节不变。音符身份仍按**原始** hit_index 派生（筛选不改未筛中
        // 音符的 id，两档之间可对照）。
        if rulers.density == DrumDensity::Sparse && !hit.accent {
            continue;
        }
        let id = deterministic_id(&format!(
            "theory-drum:{section_id}:{hit_index}:{}",
            hit.voice.name()
        ));
        let note = MidiNote {
            velocity: if hit.accent {
                rulers.ladder.1
            } else {
                rulers.ladder.0
            },
            ..MidiNote::new(id, hit.tick, hit.voice.gm_key(), DRUM_NOTE_DURATION_TICKS)
        };
        notes.insert(id, note);
    }
    if notes.is_empty() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!(
                "流派 `{style_preset}` 在 `drumDensity: {:?}` 下生成不出任何鼓点（静默的鼓轨不是产出）",
                if rulers.density == DrumDensity::Sparse {
                    "sparse"
                } else {
                    "normal"
                }
            ),
            json!({
                "stylePreset": style_preset,
                "hint": "换 `drumDensity: \"normal\"`，或换一个登记了重音的流派",
            }),
        ));
    }
    Ok(notes)
}

/// 旋律生成消费的**三把标尺**：力度两档、音高窗口与跳进上界。
///
/// 收成一个结构体而不是分着传四个数，理由有两条，都是本仓的既有纪律：
/// 1. `clippy::too_many_arguments` 在这里是**承重信号**而⛔ 需要 `allow` 掉的噪音
///    （同款理由见 `domain/mod.rs` 的 `SessionSeed`）—— 加了 `register` 后本函数已是第 8 个参数；
/// 2. 两把标尺的**类型完全相同**（都是 `(u8, u8)`），分开传时把力度档与音域**调个顺序照样编得过**，
///    编译器一句话不说；捆成一个结构体后字段名写在调用处，这类倒置不可能发生。
///
/// ⭐ `ADR-0039` D6：第三个键 `melodyMaxLeap` 进来时⛔ 再加一个函数参数（本结构体存在的
/// 理由就是那条 `too_many_arguments`），而是加一个字段 `leap: u8` —— 它的类型与两个
/// `(u8, u8)` **不同** ⇒ 把跳进与音域调错顺序同样编译失败。
#[derive(Clone, Copy, Debug)]
struct MelodyRulers {
    /// 力度两档 `(下档, 上档)` —— [`velocity_ladder`] 的结果（`ADR-0037`）。
    ladder: (u8, u8),
    /// 音高窗口 `(下界, 上界)` —— [`melody_register`] 的结果（`ADR-0038`）。
    register: (u8, u8),
    /// 跳进上界（半音距离）—— [`melody_leap`] 的结果（`ADR-0039`）。
    leap: u8,
    /// 取音种子 —— ⭐ `ADR-0045` D4：存**已解析**的值（`None` 的派生在调用处做完），
    /// ⛔ `Option<u64>`：那会把"没给就派生"这条规则留到生成器里，同一个规则两个写者。
    seed: u64,
}

/// `'theory'` 路径的旋律内容（`ADR-0017` D1）。
///
/// 网格来自流派的 `rhythm_grid`，旋律由 `melody_over_chords` 在目标调式与
/// 既有和弦跨度上生成；力度按 `chord_tone` 取 `rulers.ladder` 的两档（缺省 112/96）。
/// ⭐ `ADR-0038` D1：音高窗口取 `rulers.register` 的两端（缺省 48/84）。
/// ⭐ `ADR-0039` D1：跳进上界取 `rulers.leap`（缺省 = theory 的 [`MELODY_MAX_LEAP`] = 12）。
/// ⭐ `ADR-0045` D5：取音种子取 `rulers.seed`（缺省 = [`section_seed`] 从 `section_id` 派生）
/// —— ⚠ 本函数内**不再**调用 `section_seed`：派生发生在调用处，"没给就派生"因此是结构性的。
/// ⚠ 这里**就地构造** `MelodyConstraints` 而⛔ 不再调 `MelodyConstraints::new`：
/// `new` 校验的两条（`lower <= upper`、`upper <= 127`）已经在 [`melody_register`] 判过，
/// 再判一次就是同一参数的界有两个写者，且那条 `Err` 分支在本层永不可达（无从测）。
/// `max_leap`⛔ 在 `new` 的校验范围内（theory 明文 `0` 合法、不可行时由
/// `melody_over_chords` 返回 `NoFeasibleVoicing`）⇒ 本层同样只判 `0..=127` 一条界。
/// 音高是否落在窗口内⛔ 不在这里逐音复查 —— 那是 `melody.rs` 文档保证的语义。
fn melody_contents(
    theory: &TheoryInput,
    spans: &[ChordSpan],
    bars: u64,
    style_preset: &str,
    section_id: EntityId,
    onsets_per_bar: u32,
    rulers: MelodyRulers,
) -> Result<BTreeMap<EntityId, MidiNote>, BuildFault> {
    let grid = theory
        .rule
        .rhythm_grid(theory_bars(bars)?, onsets_per_bar)
        .map_err(|error| {
            theory_grid_invalid(
                style_preset,
                "GenreRule::rhythm_grid",
                error,
                theory.rule,
                onsets_per_bar,
            )
        })?;
    let melody = melody_over_chords(
        &theory.scale,
        spans,
        &grid,
        MelodyConstraints {
            lower: rulers.register.0,
            upper: rulers.register.1,
            max_leap: rulers.leap,
        },
        rulers.seed,
    )
    .map_err(|error| theory_invalid(style_preset, "melody_over_chords", error))?;
    let mut notes = BTreeMap::new();
    for (note_index, note) in melody.notes().iter().enumerate() {
        let id = deterministic_id(&format!("theory-melody:{section_id}:{note_index}"));
        let midi = MidiNote {
            velocity: if note.chord_tone {
                rulers.ladder.1
            } else {
                rulers.ladder.0
            },
            ..MidiNote::new(id, note.start_tick, note.pitch, note.duration_ticks)
        };
        notes.insert(id, midi);
    }
    Ok(notes)
}

/// 旋律生成的确定性种子（同一 `section_id` ⇒ 同一条旋律：种子由 `section_id` 的
/// `EntityId` 派生，`ADR-0045` D1/D5）。
/// ⭐ `ADR-0045` D5：现在**只**在 `plan_with_options` 里 `melodySeed` 缺席时被调用
/// （唯一调用点见 `MelodyRulers { seed: … }`）⇒ 派生路径⛔ 藏在生成器内部。
fn section_seed(section_id: EntityId) -> u64 {
    let raw: u128 = section_id.as_ulid().0;
    #[allow(clippy::cast_possible_truncation)]
    let low = raw as u64;
    #[allow(clippy::cast_possible_truncation)]
    let high = (raw >> 64) as u64;
    low ^ high
}

/// 规划一个章节骨架（段落 + 声部音轨 + 片段池条目 + 摆放 + 声部连接）。
///
/// 这是**缺省材料来源**（`'project'`）的入口，行为与 `ADR-0016` 之前逐字节相同。
/// 理论生成用 [`plan_with_options`] 并给
/// `PlanOptions { material_source: Some("theory"), .. }`。
///
/// 返回前会把这**整批** op 施加到一个克隆体上并跑 `validate()` ——
/// 半成品绝不交给调用方。
///
/// # Errors
///
/// - 未知风格预设（`GenreLibrary::get` 判成 `TheoryError::GenreNotFound`）→
///   `STYLE_NOT_FOUND`（`data.availablePresets` = theory 的完整流派清单）；
/// - `bars` 为 0 或超过 [`MAX_BARS`] → `OUT_OF_RANGE`；`scale` 写法非法 →
///   `INVALID_PARAMETER_RANGE`（音名查本地字母表，调式由 `ScaleKind::parse` 判）；
/// - 现有路由图已经成环 → `CYCLE_DETECTED`；
/// - 没有主总线音轨 → `TRACK_NOT_FOUND`；
/// - `clip_pool` 里没有可用材料 → `CLIP_NOT_FOUND`（`data.missing` 说明缺什么）；
/// - 该流派的规则在 theory 里推不出可命名的声部数 → `CONFLICT`；
/// - 施加到克隆体后模型层校验失败 → [`BuildFault::Model`]。
pub fn plan(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
) -> Result<SectionPlan, BuildFault> {
    plan_with_options(
        project,
        section_name,
        style_preset,
        bars,
        scale,
        PlanOptions::default(),
    )
}

/// 规划一个章节骨架（带 [`PlanOptions`]，`ADR-0016`）。
///
/// `options.material_source`：
/// - `None` / `Some("project")` ⇒ 从 `clip_pool` 装配（逐字节保持 [`plan`] 的既有行为）；
/// - `Some("theory")` ⇒ 由 theory 的走向展开 + 声部连接生成（空池也可用）；
/// - 其余取值 ⇒ `INVALID_PARAMETER_RANGE`。
///
/// `options.progression` 只被 `'theory'` 消费：给了就用它（`Progression::parse`），
/// 否则取流派首选走向（`GenreRule::progression_at(0)`，再兜底 `"I-V-vi-IV"`）。
///
/// `options.include_drums` / `options.include_melody`（`ADR-0017`）在两条材料源上
/// 都可取 `true`：它们把 `"· Drums"` / `"· Melody"` 两条声部追加在和声声部之后；
/// 缺省（`None` / `false`）与既有行为逐字节相同。`'project'` 源上旋律另需显式
/// `scale`（音阶无法从工程材料判出）；鼓在两源都不读和声材料，不受此限。
///
/// `options.onsets_per_bar`（`ADR-0036` D2/D4）：鼓组与旋律的**每小节**音头数。
/// `None` = 从该流派的拍号导出（[`grid_onsets_per_bar`]，4/4 ⇒ 16 ⇒ 逐字节相同）；
/// 它只作用于这两条生成路径，因此要求 `material_source: Some("theory")` **且**
/// `include_drums` / `include_melody` 至少一条在场。上界不在本层（D3）：越界由
/// theory 的 `ProgressionTooDense` 判定，[`theory_grid_invalid`] 把它的 `slots`
/// 转发成 `data.maxOnsetsPerBar`。
///
/// # Errors
///
/// 同 [`plan`]；理论路径额外的失败（走向 / 音阶 / 声部连接 / 鼓组 / 旋律）映射到
/// `INVALID_PARAMETER_RANGE`，`data.theoryStep` 说明是哪一步。`include_melody` 为
/// `true` 且 `material_source` 为 `'project'` 而未给 `scale` ⇒
/// `INVALID_PARAMETER_RANGE`（`data.hint` 指出要补 `scale`）。
pub fn plan_with_options(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
    options: PlanOptions<'_>,
) -> Result<SectionPlan, BuildFault> {
    let material_source = MaterialSource::parse(options.material_source)?;
    // ⭐ 审计 `N1`：鼓轨的生成**不读和声材料**（流派 `GenreRule` 自带网格/音色/
    // 重音）⇒ 两条材料源都放行；旋律需要和弦跨度 —— `'project'` 源上改由
    // [`material_spans`] 逐小节从和声材料的 voicing 判出，但**音阶没有可判出的
    // 来源** ⇒ `includeMelody` 在 `'project'` 上要求 `scale` 显式指名，
    // 否则响亮拒（"给了必须可消费"，缺一个判不出的槽位 ⇒ 整条调用作废）。
    let include_drums = options.include_drums == Some(true);
    let include_melody = options.include_melody == Some(true);
    if include_melody && material_source == MaterialSource::Project && scale.is_none() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`includeMelody` 在 materialSource: 'project' 时需要显式 `scale`",
            json!({ "hint": "请同时指定 scale（如 \"C major\"）：音阶无法从工程材料判出；includeDrums 不受此限" }),
        ));
    }
    // ⭐ 审计 `N3`：和声种子只被 theory 路径消费（`progression` 同口径），
    // 且 `progression` 与 `scale` **都**显式指名时没有可消费的槽位 ⇒
    // 两种情况都响亮拒绝（"给了必须被消费"）。
    if options.harmony_seed.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonySeed` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（种子换的是已登记的走向/音阶条目）" }),
        ));
    }
    if options.harmony_seed.is_some() && options.progression.is_some() && scale.is_some() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonySeed` 没有可消费的槽位 (progression 与 scale 都已显式指名)",
            json!({ "hint": "去掉 harmonySeed, 或留一个槽位（progression / scale 二缺其一）让种子抽取" }),
        ));
    }
    // ⭐ 审计 `N2`：指名材料是 `'project'` 路径的参数 —— theory 路径不读片段池，
    // 给了就是静默忽略 ⇒ 响亮拒绝（"给了必须被消费"，与 `progression` 同口径）。
    if options.material_clip_ids.is_some() && material_source != MaterialSource::Project {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`materialClipIds` 仅在 materialSource: 'project'（或缺省）时支持",
            json!({ "hint": "请去掉 materialSource: \"theory\"，或去掉 materialClipIds（指名材料只作用于工程片段池装配）" }),
        ));
    }
    // ⭐ `ADR-0028`：`drumDensity` 只有鼓轨在场时才有意义 —— 显式给了它却
    // 没有 `includeDrums: true` 是"给了不消费的参数"，响亮拒绝而不是静默忽略。
    let drum_density = DrumDensity::parse(options.drum_density)?;
    if options.drum_density.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumDensity` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（鼓密度只作用于生成的鼓轨）" }),
        ));
    }
    // ⭐ `ADR-0041` D3：`swingPermille` 的消费点是**鼓轨**（[`theory_drum_pattern`]），
    // 因此它的耦合口径与 `drumDensity` 同一支（要鼓轨在场），而⛔ 与和声键那一支
    // （只要求 theory 材料源）相同 —— 三个口径⛔ 折成同一个 `is_some()` 表达式：
    // 折在一起会把某一支的要求扩散到别的键上，造出一个文档里没写的拒绝。
    // ⚠ 形状界（`500..=1000`）判在这里，"这个比例在该拍号/格位下产不产得出鼓点"⛔ 预判
    // —— 那一条由 theory 的 `ProgressionTooDense` / `SwingOutOfRange` 决定并原样转发（D4）。
    let swing = swing_permille_bound(options.swing_permille)?;
    if options.swing_permille.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`swingPermille` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（摇摆比例只作用于生成的鼓轨）" }),
        ));
    }
    // ⭐ `ADR-0043` D3：`drumBackbeat` 的消费点与 `swingPermille` **同一个**（[`theory_drum_pattern`]）
    // ⇒ 耦合口径取同一支（只要求鼓轨在场：`includeDrums:true`；`'project'` 与 `'theory'` 两源同口径）。⚠ 形状界⛔ 判在这里 ——
    // 它的上界是**该拍号的拍数**，只有拿到 `rule.meter_value()` 才判得（D2，落在消费点里）。
    if options.drum_backbeat.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumBackbeat` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（军鼓落点只作用于生成的鼓轨）" }),
        ));
    }
    // ⭐ `ADR-0044` D2/D3：`drumStyle` 的形状界 = theory 公开的 `DrumStyle::ALL`（⛔ 随拍号移动）
    // ⇒ 判在这里；消费点与 `swingPermille`/`drumBackbeat` **同一个**（[`theory_drum_pattern`]）
    // ⇒ 耦合口径取同一支（只要求鼓轨在场：`includeDrums:true`；`'project'` 与 `'theory'` 两源同口径）。
    let drum_style = drum_style_choice(options.drum_style)?;
    if options.drum_style.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumStyle` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（底鼓口径只作用于生成的鼓轨）" }),
        ));
    }
    // ⭐ `ADR-0046` D2/D3：`beatGrouping` 的形状界**随拍号移动**（总和 == 该拍号的拍数）
    // ⇒ 判在消费点（[`theory_drum_pattern`]，拿到 `rule.meter_value()` 之后）；
    // 消费点与 `swingPermille`/`drumBackbeat`/`drumStyle` **同一个** ⇒ 耦合口径取同一支
    // （只要求鼓轨在场：`includeDrums:true`；`'project'` 与 `'theory'` 两源同口径）。
    if options.beat_grouping.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`beatGrouping` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（拍内分组只作用于生成的鼓轨）" }),
        ));
    }
    // ⭐ `ADR-0033` D3：`voiceSubdivision` 的整数上界写在 domain 层，越界 ⇒ 响亮拒绝；
    // 显式给了它却不走 theory 材料路径 = "给了不消费的参数"，与 `drumDensity` 同口径。
    let voice_subdivision = match options.voice_subdivision {
        None | Some(1) => 1,
        Some(n @ 2..=MAX_VOICE_SUBDIVISION) => n,
        Some(other) => {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`voiceSubdivision` 必须在 1..={MAX_VOICE_SUBDIVISION}, 实际 {other}"),
                json!({
                    "voiceSubdivision": other,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            ));
        }
    };
    if options.voice_subdivision.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivision` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（切分只作用于生成的和声）" }),
        ));
    }
    // ⭐ `ADR-0035` D2：逐声部覆盖表与 `voiceSubdivision` 同一条耦合规则 —— 给了它
    // 却不走 theory = "给了不消费的参数"，响亮拒绝而不是静默忽略。
    if options.voice_subdivisions.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivisions` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（逐声部切分只作用于生成的和声）" }),
        ));
    }
    // ⭐ `ADR-0036` D2/D3：`onsetsPerBar` 的**形状**拒绝写在这里（下界 1、以及本层
    // 能表达的整数宽度），**上界不在这里** —— 那一个界属于拍号，只有 theory 知道，
    // 由 [`theory_grid_invalid`] 从 `ProgressionTooDense.slots` 读回。⛔ 在这里放一张
    // "拍号 → 格位数"表：那会把同一个参数的界交给两个写者。
    let onsets_per_bar = match options.onsets_per_bar {
        None => None,
        Some(0) => {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                "`onsetsPerBar` 至少是 1（每小节一个音头），0 不是\"不设网格\"",
                json!({ "onsetsPerBar": 0, "range": [1, u32::MAX] }),
            ));
        }
        Some(other) => Some(u32::try_from(other).map_err(|_| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`onsetsPerBar` 必须在 1..{}（每小节的音头数不会需要更大的数）",
                    u32::MAX
                ),
                json!({ "onsetsPerBar": other, "range": [1, u32::MAX] }),
            )
        })?),
    };
    // ⭐ `ADR-0036` D4：给了必须被消费。两条耦合规则与 `drumDensity` /
    // `voiceSubdivision` 同口径，差别只在**本参数同时管鼓与旋律**，所以
    // "两条消费路径任一在场"即可（⛔ 沿用 `drumDensity` 那条更严的"必须有鼓"——
    // 那会拒掉合法的"只给旋律加密"）。
    if options.onsets_per_bar.is_some() && !include_drums && !include_melody {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`onsetsPerBar` 需要 includeDrums 或 includeMelody 至少一条为 true",
            json!({ "hint": "请同时指定 includeDrums: true 或 includeMelody: true（网格只作用于这两条生成路径）" }),
        ));
    }
    // ⭐ `ADR-0037` D4：给了必须被消费 —— 力度阶梯只作用于 theory 生成路径
    // （外部素材的 `velocity` 由调用方给出，本层不覆盖）。与 `voiceSubdivision` /
    // `onsetsPerBar` 同口径，但⛔ **不要求** `includeDrums` / `includeMelody` 在场：
    // 和声声部**恒**消费下档，所以"只有和声"的调用也真的在消费这两个参数。
    // ⭐ 审计 `N1`：阶梯在 `'project'` 源上**仍**被鼓轨与旋律消费（外部素材自身
    // 的力度依旧不被覆盖）⇒ 拒绝条件收窄为"既不走 theory 也无鼓/旋律生成"。
    if (options.velocity_min.is_some() || options.velocity_max.is_some())
        && material_source != MaterialSource::Theory
        && !include_drums
        && !include_melody
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`velocityMin` / `velocityMax` 仅在 materialSource: 'theory' 或鼓/旋律生成在场时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"，或同时指定 includeDrums / includeMelody: true（力度阶梯只作用于生成的音符，外部素材的力度由调用方给出）" }),
        ));
    }
    // ⭐ `ADR-0037` D1/D3：阶梯在这里定下（`0..=127` 的界与 `min <= max`），
    // 三个生成器只**取用** —— ⛔ 让每个生成器各自再校验一遍（同一参数的界两个写者）。
    let ladder = velocity_ladder(options.velocity_min, options.velocity_max)?;
    // ⭐ `ADR-0038` D3：给了必须被消费 —— 音高窗口**只**被旋律生成路径读取（和声走
    // `ADR-0028` 的 `VoicingConstraints`，鼓的音高是 GM 键），因此这里比力度那一票**更严**：
    // `materialSource` 可为 `theory` 或 `project`，但仍要求 `includeMelody: true` 在场
    // （缺省 `false` ⇒ 给了窗口却没有旋律声部 = 参数被静默忽略）。
    // ⭐ `ADR-0039` D3：跳进上界的消费点**同一个** ⇒ 三个键共用这条校验。⚠ 折成一个
    // `register_given` 而⛔ 把同一个条件写三遍（写三遍迟早有一遍漏掉新键）。
    // ⭐ `ADR-0045` D3：取音种子的消费点**还是同一个** ⇒ 四键共用，⛔ 另起一条同样的判断。
    let register_given = options.melody_lower.is_some()
        || options.melody_upper.is_some()
        || options.melody_max_leap.is_some()
        || options.melody_seed.is_some();
    if register_given && !include_melody {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`melodyLower` / `melodyUpper` / `melodyMaxLeap` / `melodySeed` 需要 includeMelody 为 true",
            json!({ "hint": "请同时指定 includeMelody: true（音高窗口、跳进上界与取音种子只被旋律声部消费，和声与鼓不受它们影响）" }),
        ));
    }
    // ⭐ `ADR-0038` D1：窗口在这里定下（`0..=127` 的界与 `lower <= upper`），
    // ⭐ `ADR-0039` D1：跳进上界也在这里定下（`0..=127`，`0` 合法），
    // `melody_contents` 只**取用**（⛔ 同一参数的界两个写者）。
    let register = melody_register(options.melody_lower, options.melody_upper)?;
    let leap = melody_leap(options.melody_max_leap)?;
    // ⭐ `ADR-0040` D3：和声键的消费口径与上面三键**不同** —— 和声声部在 theory 路径上
    // 恒在场、恒被消费（⛔ 像旋律那样要求某个可选声部在场），所以⛔ 把 `register_given`
    // 那个表达式扩到本键：那会把"必须有旋律声部"这条更严的要求扩散到一个文档里没写它的键上。
    if options.harmony_max_voice_jump.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonyMaxVoiceJump` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（声部跳进上界只作用于生成的和声声部，外部素材的音高由调用方给出）" }),
        ));
    }
    let harmony_jump = harmony_leap(options.harmony_max_voice_jump)?;
    // 1. 参数与工程前置条件（顺序即错误码优先级，判据钉住它）。
    //    风格与声部数都来自 theory（见 `preset_parts` / `genre_voice_count`）。
    let harmony_parts = preset_parts(style_preset)?;
    if harmony_parts.is_empty() || harmony_parts.len() > MAX_PARTS {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "风格预设 `{style_preset}` 的声部数 {} 不在 1..={MAX_PARTS}",
                harmony_parts.len()
            ),
            json!({ "parts": harmony_parts, "maxParts": MAX_PARTS }),
        ));
    }
    if bars == 0 || bars > MAX_BARS {
        return Err(BuildFault::domain(
            BuildCode::OutOfRange,
            format!("`bars` 必须在 1..={MAX_BARS}, 实际 {bars}"),
            json!({ "bars": bars, "maxBars": MAX_BARS }),
        ));
    }
    let scale = match scale {
        Some(text) => Some(parse_scale(text)?),
        None => None,
    };
    // 音阶内收拢用的 theory 视图（材料音高不在音阶里时按它收拢）。
    let theory_scale = scale.as_ref().map(Scale::theory_scale);
    if let Some(cycle) = detect_cycle(&project.routing_graph) {
        return Err(BuildFault::domain(
            BuildCode::CycleDetected,
            "工程现有的声部连接存在环路, 拒绝在其上叠加配器骨架",
            json!({
                "cycle": cycle.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
            }),
        ));
    }
    let bus = master_bus(project)?;
    // 1b. 材料来源：`'theory'` 的调式/走向在这里定下来（纯计算，不进错误优先级）。
    //     `'project'` 的材料选择在 4a 相位（既有的 `CLIP_NOT_FOUND` 语义不变）。
    let theory_input = match material_source {
        MaterialSource::Project => None,
        MaterialSource::Theory => Some(theory_inputs(
            style_preset,
            scale.as_ref(),
            options.progression,
            options.harmony_seed,
        )?),
    };

    // 1c. 声部清单：和声声部 + 可选的鼓组/旋律（`ADR-0017` D1，追加在末尾）。
    //     缺省两项都关 ⇒ `parts` 与 `harmony_parts` 逐项相同（D2 逐字节兼容）。
    let mut parts: Vec<&str> = harmony_parts.to_vec();
    if include_drums {
        parts.push(DRUMS_PART);
    }
    if include_melody {
        parts.push(MELODY_PART);
    }

    // 1d. 逐声部切分表（`ADR-0035` D1）：只数**和声声部**（`harmony_parts`），鼓与旋律
    //     在这张表之外（D4）。位置也是决定：它⛔ 读工程状态，所以放在既有 `bars` /
    //     `scale` / 环路校验之后，不去改动既有错误码的优先级链。
    let harmony_subdivisions = voice_subdivision_table(
        style_preset,
        harmony_parts,
        voice_subdivision,
        options.voice_subdivisions,
    )?;

    // 2. 时间轴与身份（确定性：同一请求 ⇒ 同一份载荷）。
    let ticks_per_bar = ticks_per_bar(project);
    let start_tick = project
        .sections
        .values()
        .map(|section| section.end_tick)
        .max()
        .unwrap_or(0);
    let end_tick = start_tick.saturating_add(ticks_per_bar.saturating_mul(bars));
    let span = end_tick.saturating_sub(start_tick);
    let scale_key = match &theory_input {
        Some(theory) => theory.scale_key(),
        None => scale
            .as_ref()
            .map_or_else(|| "-".to_owned(), Scale::canonical),
    };
    let section_id = deterministic_id(&format!(
        "section:{section_name}:{style_preset}:{bars}:{start_tick}:{scale_key}"
    ));
    let section = SectionV3 {
        id: section_id,
        name: section_name.to_owned(),
        start_tick,
        end_tick,
        color: None,
    };

    // 3. 每个声部的身份（两条材料路径共用；一次算清，后面几个相位都用它）。
    //    ⭐ 审计 `N9`：`partTracks` 在场时先逐项校验（长度/存在性/MIDI 轨/不重名），
    //    再让 `part_plans` 直接采用既有轨身份 —— 两条路径的其余相位逐字节不变。
    if let Some(ids) = options.part_tracks {
        resolve_part_tracks(project, &parts, ids)?;
    }
    let part_plans = part_plans(section_id, section_name, &parts, bus, options.part_tracks);

    // 3b. 材料内容：`materialSource` 决定来源，其余装配完全相同。
    //     鼓组/旋律（`ADR-0017`）只追加在和声声部之后，顺序与 `parts` 一致。
    //     `resolved_params` 在 theory 分支里由同一次 `theory_spans` 的解析结果填 ——
    //     ⛔ 事后另解析一遍（`T-FIX-2003910`：回执要回显解析后的调号/走向/和弦根音）。
    let mut resolved_params: Vec<Value> = Vec::new();
    let contents = match &theory_input {
        Some(theory) => {
            // ⭐ `ADR-0036` D1：鼓与旋律共用的网格分辨率。缺省 = 该流派拍号的
            // 16 分格位数（4/4 ⇒ 16 ⇒ 逐字节不变）；显式给值时⛔ 不夹紧 ——
            // 越界由 theory 拒绝，上界从它的 `slots` 读回（D3）。
            let onsets_per_bar = grid_onsets_per_bar(theory.rule, onsets_per_bar);
            let spans = theory_spans(project, style_preset, bars, theory)?;
            resolved_params = theory_resolved_params(theory, &spans, ticks_per_bar);
            let mut contents = theory_contents(
                style_preset,
                section_id,
                harmony_parts.len(),
                &spans,
                &harmony_subdivisions,
                ladder,
                harmony_jump,
            )?;
            if include_drums {
                contents.push(drum_contents(
                    theory.rule,
                    bars,
                    style_preset,
                    section_id,
                    DrumRulers {
                        density: drum_density,
                        onsets_per_bar,
                        ladder,
                        swing,
                        backbeat: options.drum_backbeat,
                        style: drum_style,
                        grouping: options.beat_grouping,
                    },
                )?);
            }
            if include_melody {
                contents.push(melody_contents(
                    theory,
                    &spans,
                    bars,
                    style_preset,
                    section_id,
                    onsets_per_bar,
                    MelodyRulers {
                        ladder,
                        register,
                        leap,
                        // ⭐ `ADR-0045` D5：派生只在这里发生（`section_seed` 的调用点从
                        // `melody_contents` 上移到这一行）⇒ 键缺席时结构上必然走派生值。
                        seed: options
                            .melody_seed
                            .unwrap_or_else(|| section_seed(section_id)),
                    },
                )?);
            }
            contents
        }
        None => {
            // ⭐ 审计 `N1`：材料只装进**和声声部**（`part_plans` 的尾部是生成的
            // 鼓/旋律声部，它们的内容在下面另行追加）⇒ 只切前 `harmony_parts.len()`
            // 个 part plan；`materialClipIds` 的"每声部一条"口径也随之收窄到和声部。
            let mut contents = project_contents(
                project,
                scale.as_ref(),
                theory_scale.as_ref(),
                &part_plans[..harmony_parts.len()],
                options.material_clip_ids,
            )?;
            // ⭐ 审计 `N1`：鼓轨不读和声材料 ⇒ `'project'` 源上同样生成；
            // 旋律需要的和弦跨度从刚装配的和声材料逐小节判出（`material_spans`）。
            // 追加顺序与 `parts` 一致（鼓先旋律后，与 theory 路径同构）。
            if include_drums || include_melody {
                let rule = genre_rule(style_preset)?;
                let onsets_per_bar = grid_onsets_per_bar(rule, onsets_per_bar);
                let spans = if include_melody {
                    Some(material_spans(
                        &contents[..harmony_parts.len()],
                        ticks_per_bar,
                        bars,
                    )?)
                } else {
                    None
                };
                if include_drums {
                    contents.push(drum_contents(
                        rule,
                        bars,
                        style_preset,
                        section_id,
                        DrumRulers {
                            density: drum_density,
                            onsets_per_bar,
                            ladder,
                            swing,
                            backbeat: options.drum_backbeat,
                            style: drum_style,
                            grouping: options.beat_grouping,
                        },
                    )?);
                }
                if include_melody {
                    // `scale` 缺省 ⇒ 前门已拒；`theory_scale` 在此处必然在场。
                    let theory = TheoryInput {
                        scale: theory_scale.unwrap_or_else(|| {
                            unreachable!("N1: includeMelody on project 已在前门要求显式 `scale`")
                        }),
                        scale_label: scale
                            .as_ref()
                            .map_or_else(|| "-".to_owned(), Scale::canonical),
                        // 走向列进的是材料判出的跨度，没有文本来源 ⇒
                        // 用固定标记进 `scale_key`，与 theory 文本天然错开。
                        progression_text: "material".to_owned(),
                        rule,
                    };
                    contents.push(melody_contents(
                        &theory,
                        spans.as_deref().unwrap_or(&[]),
                        bars,
                        style_preset,
                        section_id,
                        onsets_per_bar,
                        MelodyRulers {
                            ladder,
                            register,
                            leap,
                            seed: options
                                .melody_seed
                                .unwrap_or_else(|| section_seed(section_id)),
                        },
                    )?);
                }
            }
            contents
        }
    };

    // 4. 组批（顺序 = 施加顺序；子操作的前置条件按顺序被模型层检查）。
    let mut ops: Vec<Op> = Vec::with_capacity(1 + part_plans.len() * 6);
    ops.push(Op::SetSection {
        section_id,
        old_section: project.sections.get(&section_id).cloned(),
        new_section: section,
    });
    // 4a. 片段池条目：内容由 `materialSource` 决定（`'project'` = 真实材料的
    //     等音类移调 + 音阶内收拢；`'theory'` = 走向展开 + 声部连接的音符），
    //     身份是确定性派生。
    for (part, notes) in part_plans.iter().zip(contents) {
        ops.push(Op::AddClip {
            clip: ClipPoolEntry {
                id: part.clip_id,
                name: part.name.clone(),
                content: ClipContent::Midi { notes },
            },
        });
    }
    // 4b. 声部音轨（⭐ `N9`：`track_reused` 的声部不新建 —— 轨已存在）。
    for part in &part_plans {
        if part.track_reused {
            continue;
        }
        ops.push(Op::AddTrack {
            track: TrackV3 {
                id: part.track_id,
                name: part.name.clone(),
                kind: TrackKind::Midi,
                // ⭐ G6：生成即带分级电平，不再全部 0 dBFS（见 `part_volume_db`）。
                volume_db: part.volume_db,
                color: part.color.clone(),
                ..TrackV3::default()
            },
            index: None,
        });
    }
    // 4b'. ⭐ T-FIX-654：每条声部音轨必须带一台可发声的音源。
    //
    // - 新轨：鼓声部装默认鼓机（十四键位全写，引擎识别为鼓机），其余声部装
    //   默认内置乐器（九键全写）；设备身份确定性派生（`section-device:…`），
    //   与 `Op::AddTrack` 同批 ⇒ 一次撤销连同整批回滚（`Op::Batch` 单一逆操作）；
    // - 复用轨：已有音源（见 [`existing_sound_source`]）⇒ 不追加设备（⛔ 重复装）；
    //   没有音源 ⇒ 同样补一台默认设备 —— **复用无音源轨不补 = 静默段落**；
    //   只报警告而不补设备，会留下一个听不见的段落让调用方再修，简报要求
    //   "永不静默生成"，因此选"补设备"而不是"大声警告"。
    // 音源说明进 `sound_sources`（响应 `data.soundSources[]` 的同一份）。
    let mut sound_sources: Vec<Value> = Vec::with_capacity(part_plans.len());
    for (index, part) in part_plans.iter().enumerate() {
        // 复用轨的既有音源（`None` = 没有音源，要补默认设备）；新轨恒为 `None`。
        let reused_source = if part.track_reused {
            project
                .tracks
                .get(&part.track_id)
                .and_then(existing_sound_source)
        } else {
            None
        };
        match reused_source {
            Some((detail, device_id, _device_name)) => {
                sound_sources.push(sound_source_record(
                    part.track_id,
                    "existing",
                    device_id,
                    &detail,
                ));
            }
            None => {
                let device_id = deterministic_id(&format!(
                    "section-device:{section_id}:{index}:{}",
                    part.part
                ));
                let device = if part.is_drum {
                    default_drum_device(device_id)
                } else {
                    builtin_instrument_device(device_id)
                };
                let (kind, detail) = if part.is_drum {
                    (
                        "drum-machine",
                        if part.track_reused {
                            "复用轨补默认鼓机（十四键位）"
                        } else {
                            "默认鼓机"
                        },
                    )
                } else {
                    (
                        "default-instrument",
                        if part.track_reused {
                            "复用轨补默认内置乐器"
                        } else {
                            "默认乐器"
                        },
                    )
                };
                ops.push(Op::InsertDevice {
                    track_id: part.track_id,
                    slot_index: 0,
                    device,
                });
                sound_sources.push(sound_source_record(
                    part.track_id,
                    kind,
                    Some(device_id),
                    detail,
                ));
            }
        }
    }
    // 4c. 把片段摆到声部音轨上（覆盖整个段落）。
    for part in &part_plans {
        ops.push(Op::AddClipPlacement {
            track_id: part.track_id,
            placement: ClipPlacement {
                id: part.placement_id,
                clip_id: part.clip_id,
                start_tick,
                duration_ticks: span,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        });
    }
    // 4d. 路由节点：声部 + **必要时的**主总线（已在节点表里就不重复加 ——
    //     `AddRoutingNode` 的前置条件拒绝重复身份）。
    let mut added_routing_nodes: Vec<EntityId> = part_plans
        .iter()
        .map(|part| part.track_id)
        .filter(|id| !project.routing_graph.nodes.contains(id))
        .collect();
    if !project.routing_graph.nodes.contains(&bus) {
        added_routing_nodes.push(bus);
    }
    for node in &added_routing_nodes {
        ops.push(Op::AddRoutingNode { node: *node });
    }
    // 4e. 声部连接：每个声部 → 主总线（`TrackToBus`，与模型规范样本同口径）。
    //     ⭐ `N9`：复用轨若已经连着该总线就不重复加边（节点/边的缺席补齐
    //     而非无条件新建 —— `ConnectRouting` 对重复边身份会响亮失败）。
    for part in &part_plans {
        let already_routed = project.routing_graph.edges.values().any(|edge| {
            edge.source_node == part.track_id
                && edge.destination_node == bus
                && edge.kind == RoutingKind::TrackToBus
        });
        if already_routed {
            continue;
        }
        ops.push(Op::ConnectRouting {
            edge: RoutingEdge {
                id: part.edge_id,
                source_node: part.track_id,
                destination_node: bus,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        });
    }

    let op_kinds: Vec<&str> = ops.iter().map(Op::name).collect();
    let unwired = unwired_for_section_op_kinds(&op_kinds);

    // 5. 在克隆体上整体模拟 + 模型层校验（绝不把半成品交给调用方）。
    let mut simulated = project.clone();
    Op::Batch {
        ops: ops.clone(),
        description: format!("propose_section {section_name}"),
    }
    .apply(&mut simulated)
    .map_err(|error| BuildFault::Model {
        context: "章节骨架模拟",
        error,
    })?;
    simulated.validate().map_err(|error| BuildFault::Model {
        context: "章节骨架校验",
        error,
    })?;

    Ok(SectionPlan {
        section_id,
        start_tick,
        end_tick,
        ticks_per_bar,
        part_track_ids: part_plans.iter().map(|part| part.track_id).collect(),
        part_clip_ids: part_plans.iter().map(|part| part.clip_id).collect(),
        placement_ids: part_plans.iter().map(|part| part.placement_id).collect(),
        routing_edge_ids: part_plans.iter().map(|part| part.edge_id).collect(),
        added_routing_nodes,
        ops,
        sound_sources,
        unwired,
        resolved_params,
    })
}

/// 一组 op 的**派生摘要**（`dryRun` 预览与真调用响应共用同一份形状）。
///
/// 它不复制 op 载荷，而是从 op 本体里数出"将会新建哪些实体" ——
/// 于是"将要做什么"与"真的做了什么"不可能漂移（同一个 `ops` 向量）。
#[must_use]
pub fn summarize_ops(ops: &[Op]) -> Value {
    let mut sections: Vec<Value> = Vec::new();
    let mut tracks: Vec<Value> = Vec::new();
    let mut clip_pool_entries: Vec<Value> = Vec::new();
    let mut placements: Vec<Value> = Vec::new();
    let mut routing_nodes: Vec<Value> = Vec::new();
    let mut routing_edges: Vec<Value> = Vec::new();
    // T-FIX-1155：音符计数显式汇总。`create:true` 把音符编进 `Op::AddClip`
    // 的片段池条目（不是一条条 `Op::AddNote`），只靠 clipPoolEntries[].notes
    // 间接读太深 ⇒ 顶层给一个确定读数；`opCount` 仍是**编译后模型 op 数**。
    let mut note_count: usize = 0;
    summarize_into(
        ops,
        &mut sections,
        &mut tracks,
        &mut clip_pool_entries,
        &mut placements,
        &mut routing_nodes,
        &mut routing_edges,
        &mut note_count,
    );
    // T-FIX-1737：`opKinds` 反映**真实操作种类**。多个 `addTrack` 被编译成
    // `Op::Batch` 包装（顶层只剩 Batch），⛔ 只报 Batch 会让调用方看不出建了什么。
    let mut kinds: Vec<Value> = Vec::new();
    collect_kinds(ops, &mut kinds);
    json!({
        "opCount": ops.len(),
        "opKinds": kinds,
        "noteCount": note_count,
        "sections": sections,
        "tracks": tracks,
        "clipPoolEntries": clip_pool_entries,
        "placements": placements,
        "routingNodes": routing_nodes,
        "routingEdges": routing_edges,
    })
}

/// T-FIX-1737：`Op::Batch` 拆包后逐条汇总，使提案内新建轨身份回到 `willCreate.tracks`。
#[allow(clippy::too_many_arguments)]
fn summarize_into(
    ops: &[Op],
    sections: &mut Vec<Value>,
    tracks: &mut Vec<Value>,
    clip_pool_entries: &mut Vec<Value>,
    placements: &mut Vec<Value>,
    routing_nodes: &mut Vec<Value>,
    routing_edges: &mut Vec<Value>,
    note_count: &mut usize,
) {
    for op in ops {
        match op {
            // 递归拆包：Batch 本身不是"要建的东西"，里面的 op 才是。
            Op::Batch { ops: inner, .. } => summarize_into(
                inner,
                sections,
                tracks,
                clip_pool_entries,
                placements,
                routing_nodes,
                routing_edges,
                note_count,
            ),
            Op::SetSection { new_section, .. } => {
                sections.push(json!({
                    "id": new_section.id.to_canonical_string(),
                    "name": new_section.name,
                    "startTick": new_section.start_tick,
                    "endTick": new_section.end_tick,
                }));
            }
            Op::AddTrack { track, .. } => {
                tracks.push(json!({
                    "id": track.id.to_canonical_string(),
                    "name": track.name,
                    // ⭐ s34：单元枚举（`TrackKind`）的 serde 输出**只可能是字符串** ⇒
                    // 原先的 `unwrap_or(Value::Null)` 那条臂不可达，却把"可为 null"写进了事实里，
                    // 迫使 `output_schema` 的 `tracks[].kind` 只能声明成可空。现改成响亮拒绝。
                    "kind": serde_json::to_value(track.kind).expect("单元枚举序列化不失败"),
                }));
            }
            Op::AddClip { clip } => {
                let notes = clip.content.notes().map_or(0, BTreeMap::len);
                *note_count += notes;
                clip_pool_entries.push(json!({
                    "id": clip.id.to_canonical_string(),
                    "name": clip.name,
                    "notes": notes,
                }));
            }
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                placements.push(json!({
                    "id": placement.id.to_canonical_string(),
                    "trackId": track_id.to_canonical_string(),
                    "clipId": placement.clip_id.to_canonical_string(),
                    "startTick": placement.start_tick,
                    "durationTicks": placement.duration_ticks,
                }));
            }
            Op::AddRoutingNode { node } => {
                routing_nodes.push(Value::from(node.to_canonical_string()));
            }
            Op::ConnectRouting { edge } => {
                routing_edges.push(json!({
                    "id": edge.id.to_canonical_string(),
                    "sourceNode": edge.source_node.to_canonical_string(),
                    "destinationNode": edge.destination_node.to_canonical_string(),
                    // 同上：`RoutingKind` 也是单元枚举 ⇒ 不可达的 `null` 臂不写进名册。
                    "kind": serde_json::to_value(edge.kind).expect("单元枚举序列化不失败"),
                    "gainDb": edge.gain_db,
                }));
            }
            Op::AddNote { .. } => {
                // 非 create 路径的逐音符 op 也计入同一读数。
                *note_count += 1;
            }
            _ => {}
        }
    }
}

/// T-FIX-1737：`opKinds` 的拆包版——Batch 用内部 op 的 kind 代替。
fn collect_kinds(ops: &[Op], out: &mut Vec<Value>) {
    for op in ops {
        match op {
            Op::Batch { ops: inner, .. } => collect_kinds(inner, out),
            other => out.push(Value::from(other.name())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::samples::filled_project;

    /// 一条确定性路由边（测试夹具）。
    fn routing_edge(source: EntityId, destination: EntityId, label: &str) -> RoutingEdge {
        RoutingEdge {
            id: deterministic_id(&format!("edge:{source}:{destination}:{label}")),
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        }
    }

    /// 施加一份规划到克隆体，返回施加后的工程。
    fn applied(plan: &SectionPlan, project: &YebanProjectV1) -> YebanProjectV1 {
        let mut after = project.clone();
        Op::Batch {
            ops: plan.ops.clone(),
            description: "判据".to_owned(),
        }
        .apply(&mut after)
        .expect("整批必须能施加");
        after
    }

    /// 一份"材料指定"的工程：拿规范样本工程，把**第一条 MIDI 片段**的音符换成给定的
    /// `(pitch, startTick)` 表；主总线 / 路由图 / 音频条目全部保持原样。
    ///
    /// 判据 ① 需要材料里**恰好**含 `B`/`Bb` 这类区分调式的音级（规范样本的三和弦做不到），
    /// 因此在夹具里构造 —— **不**改 `yeban-model`（它不属本线）。
    fn project_with_material(notes: &[(u8, u64)]) -> YebanProjectV1 {
        let mut project = filled_project();
        let material_id = project
            .clip_pool
            .values()
            .find(|entry| entry.content.notes().is_some())
            .map(|entry| entry.id)
            .expect("样本工程必须有 MIDI 材料");
        let entry = project.clip_pool.get_mut(&material_id).expect("材料");
        let mut replaced = BTreeMap::new();
        for (index, (pitch, start_tick)) in notes.iter().enumerate() {
            let id = deterministic_id(&format!("fixture-note:{material_id}:{index}"));
            replaced.insert(id, MidiNote::new(id, *start_tick, *pitch, 480));
        }
        let Some(slot) = entry.content.notes_mut() else {
            panic!("材料必须是 MIDI 片段");
        };
        *slot = replaced;
        project.validate().expect("夹具工程必须合法");
        project
    }

    #[test]
    fn note_names_and_pitch_classes_are_aligned() {
        assert_eq!(NOTE_NAMES.len(), NOTE_PITCH_CLASSES.len());
        assert_eq!(
            NOTE_PITCH_CLASSES.len(),
            17,
            "音名表逐条 17 项（12 个自然/变化音名 + 5 个带升号名）"
        );
        assert!(NOTE_PITCH_CLASSES.iter().all(|pc| *pc < 12));
        for window in NOTE_PITCH_CLASSES.windows(2) {
            assert!(window[0] <= window[1], "音名表按音高升序");
        }
    }

    /// 判据 ③：未知风格仍然 ⇒ `STYLE_NOT_FOUND`，而**判它的那一次调用**是 theory 的
    /// `GenreLibrary::get`，候选清单是 theory 的完整流派表（**错误语义没有放松**）。
    #[test]
    fn unknown_preset_is_style_not_found() {
        let project = filled_project();
        let fault = plan(&project, "Chorus", "yeban_unknown_style", 8, None).expect_err("未知预设");
        assert_eq!(fault.domain_code(), Some(BuildCode::StyleNotFound));
        let BuildFault::Domain { data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert!(data["availablePresets"].is_array());
        assert_eq!(
            data["availablePresets"],
            json!(GenreLibrary::ids()),
            "候选清单必须**就是** theory 的流派 ID 清单"
        );
        assert_eq!(data["presetCount"], json!(GenreLibrary::len()));
        assert_eq!(
            data["stylePresetSource"],
            json!("yeban-theory::genre::GenreLibrary::ids")
        );
        // 反例的另一半: theory 里**存在**的名字不许被本地表挡住。
        for id in ["polka", "synthwave", "lo_fi_hip_hop", "funk"] {
            assert!(GenreLibrary::get(id).is_ok(), "{id} 必须是 theory 的流派");
            assert!(preset_parts(id).is_ok(), "{id} 必须可用作风格预设");
        }
    }

    /// 判据（T-FIX-1149）：`edm` / `electronic` 这类伞形词必须给出**可执行**候选；
    /// 无意义未知值仍只回 `STYLE_NOT_FOUND`，完整清单不丢，建议也不许越过 theory。
    #[test]
    fn umbrella_style_suggests_only_real_presets() {
        let project = filled_project();
        let ids = GenreLibrary::ids();
        for alias in ["edm", "electronic", "EDM"] {
            let fault = plan(&project, "Chorus", alias, 8, None).expect_err("伞形词不能直接放行");
            assert_eq!(fault.domain_code(), Some(BuildCode::StyleNotFound));
            let BuildFault::Domain { data, .. } = fault else {
                panic!("必须是领域失败");
            };
            assert_eq!(
                data["availablePresets"],
                json!(ids),
                "{}: 完整清单不丢",
                alias
            );
            let suggested: Vec<&str> = data["suggested"]
                .as_array()
                .expect("suggested 必须是数组")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert!(
                suggested.iter().any(|candidate| [
                    "house",
                    "deep_house",
                    "minimal_techno",
                    "drum_and_bass"
                ]
                .contains(candidate)),
                "{alias}: 必须引向至少一组可用流派, got {suggested:?}"
            );
            for candidate in &suggested {
                assert!(
                    ids.contains(candidate),
                    "{alias}: 建议 {candidate} 不在 theory 清单"
                );
                assert!(
                    preset_parts(candidate).is_ok(),
                    "{alias}: 建议 {candidate} 必须真的可用"
                );
            }
        }

        let fault =
            plan(&project, "Chorus", "not_a_real_genre_zzz", 8, None).expect_err("无意义未知值");
        assert_eq!(fault.domain_code(), Some(BuildCode::StyleNotFound));
        let BuildFault::Domain { data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(
            data["availablePresets"],
            json!(ids),
            "无意义未知值也保留完整清单"
        );
        assert_eq!(data["suggested"], json!([]), "无意义值不得编造建议");
    }

    /// 判据 ②：**风格 → 声部**的数据来自 theory 的流派规则。
    ///
    /// 声部数 = 该流派全部典型走向里和弦构成音数的最大值 —— 这里用
    /// `GenreLibrary` / `Progression` / `Chord` **独立算一遍**再比对，
    /// 因此"把 theory 的查询改成硬编码常量"必然变红（注入记录见台账 §4）。
    #[test]
    fn style_to_voices_comes_from_the_theory_genre_rule() {
        assert_eq!(
            available_presets(),
            GenreLibrary::ids(),
            "风格预设的合法集合就是 theory 的流派 ID 清单"
        );
        assert!(
            available_presets().len() > 100,
            "theory 登记了整库流派: {}",
            available_presets().len()
        );
        for rule in GenreLibrary::all() {
            // 用 theory 的原始调用**独立算一遍**（本模块的生产路径是
            // `genre_voice_count`；这里从 `GenreRule` 的典型走向直接展开）。
            // 口径：**全部**典型走向里和弦构成音数的最大值（`sketch` 只用第一条，
            // 而 `funk` 的七和弦在第二条 `I7-IV7` 里 —— 判据与实现都取全量）。
            let scale = rule.primary_scale(PitchClass::C).expect("theory 音阶");
            let expected = rule
                .typical_progressions
                .iter()
                .map(|text| Progression::parse(text).expect("theory 走向"))
                .flat_map(|progression| progression.chords(&scale))
                .map(|chord| chord.pitch_classes().len())
                .max()
                .expect("至少一个和弦");
            let parts = preset_parts(rule.id).expect("每个 theory 流派都必须是合法预设");
            assert_eq!(
                parts.len(),
                expected,
                "流派 {} 的声部数必须等于 theory 给的和弦构成音数",
                rule.id
            );
            assert!(!parts.is_empty(), "流派 {} 的声部表不得为空", rule.id);
        }
        // 具体读数（theory 全库只有 `funk` 的走向含七和弦 `I7-IV7`）。
        assert_eq!(preset_parts("funk").expect("funk"), PARTS_FOUR);
        assert_eq!(preset_parts("synthwave").expect("synthwave"), PARTS_THREE);
        assert_eq!(preset_parts("lo_fi_hip_hop").expect("lofi"), PARTS_THREE);
    }

    /// 判据 ⑤：调式语义来自 theory —— 公开调式表逐条可被 `ScaleKind::parse` 往返，
    /// 别名（theory 的 `aeolian` / 中文名）与规范名指向**同一个** `ScaleKind`。
    #[test]
    fn scale_semantics_come_from_theory() {
        let names = mode_names();
        assert_eq!(names.len(), MODE_KINDS.len(), "调式表长度必须与变体表一致");
        let mut seen: Vec<&'static str> = Vec::new();
        for kind in MODE_KINDS {
            let name = kind.name();
            assert!(!seen.contains(&name), "调式名不得重复: {name}");
            seen.push(name);
            assert_eq!(
                ScaleKind::parse(name).expect("theory 必须认自己的规范名"),
                canonical_kind(kind),
                "{name} 必须归一到规范变体"
            );
        }
        assert_eq!(
            mode_names().len(),
            16,
            "规范名 + 别名（ionian / aeolian）都要列出来"
        );
        // 别名与规范名同构（判定权在 theory 的 `ScaleKind::parse`）。
        assert_eq!(
            ScaleKind::parse("aeolian").expect("aeolian"),
            ScaleKind::NaturalMinor
        );
        assert_eq!(
            ScaleKind::parse("ionian").expect("ionian"),
            ScaleKind::Major
        );
        assert_eq!(
            ScaleKind::parse("minor").expect("minor"),
            ScaleKind::NaturalMinor
        );
        assert_eq!(
            ScaleKind::parse("自然小调").expect("中文名"),
            ScaleKind::NaturalMinor
        );
        // 契约口径：大小写不敏感、必须"音名 调式"两段、未知调式仍被拒；
        // 规范写法由 `ScaleKind::name()` 给出（别名会被 theory 归一）。
        assert_eq!(
            parse_scale("c MINOR").expect("大小写不敏感").kind,
            ScaleKind::NaturalMinor
        );
        assert_eq!(
            parse_scale("c MINOR").expect("大小写不敏感").canonical(),
            "C natural_minor",
            "规范调式名来自 ScaleKind::name()"
        );
        assert_eq!(
            parse_scale("C aeolian").expect("别名").canonical(),
            "C natural_minor",
            "别名由 theory 归一"
        );
        assert_eq!(
            parse_scale("Db dorian").expect("等音写法").tonic,
            PitchClass::CS
        );
        // [G18] `Cminor`（连写）是确定性别名：音名头 ∈ NOTE_NAMES ⇒ 尾部整体作调式。
        // 曾钉为 is_err("缺空格")，该严格性正是 G18 要移除的（不是弱化判据）。
        assert_eq!(
            parse_scale("Cminor").expect("G18 连写别名"),
            parse_scale("C minor").expect("空格写法"),
            "连写与空格写法必须解析为同一音阶"
        );
        assert!(parse_scale("H dorian").is_err(), "未知音名");
        assert!(parse_scale("C bogus").is_err(), "未知调式");
    }

    /// [G18] 确定性别名通道：每条别名必须与**规范空格写法**逐字段相同
    /// （⛔ 不是"能解析就行"—— 比较对象是同一音阶的规范输入）。
    #[test]
    fn deterministic_scale_aliases_equal_their_spaced_forms() {
        for (alias, spaced) in [
            ("C_minor", "C minor"),
            ("C-minor", "C minor"),
            ("Cminor", "C minor"),
            ("Am", "A minor"),
            ("C#m", "C# minor"),
            ("Bbm", "BB minor"),
            ("Fmaj", "F major"),
            ("Gmin", "G minor"),
            ("A m", "A minor"),
            ("B maj", "B major"),
        ] {
            assert_eq!(
                parse_scale(alias).unwrap_or_else(|_| panic!("别名 `{alias}` 必须被接受")),
                parse_scale(spaced).unwrap_or_else(|_| panic!("规范写法 `{spaced}` 必须被接受")),
                "`{alias}` 必须与 `{spaced}` 解析为同一音阶"
            );
        }
        assert_eq!(
            parse_scale("Am").expect("Am").canonical(),
            "A natural_minor",
            "别名归一后走 theory 的规范调式名"
        );
    }

    /// [G18] 单边输入**如实**拒绝且**不猜**缺失的一半：错误载荷里给
    /// `reason` + 示例，让调用方一眼看出缺主音还是缺调式。
    #[test]
    fn one_sided_scale_inputs_are_rejected_with_structured_reasons() {
        let fault = parse_scale("natural_minor").expect_err("只有调式名");
        let BuildFault::Domain { code, data, .. } = &fault else {
            panic!("必须是领域失败: {fault:?}");
        };
        assert_eq!(*code, BuildCode::InvalidParameterRange);
        assert_eq!(data["reason"], "missingTonic", "整串是合法调式 ⇒ 缺主音");
        assert_eq!(data["mode"], "natural_minor");
        assert_eq!(data["example"], "C natural_minor");

        let fault = parse_scale("C").expect_err("只有音名");
        let BuildFault::Domain { code, data, .. } = &fault else {
            panic!("必须是领域失败: {fault:?}");
        };
        assert_eq!(*code, BuildCode::InvalidParameterRange);
        assert_eq!(data["reason"], "missingMode", "整串是合法音名 ⇒ 缺调式");
        assert_eq!(data["note"], "C");
        assert_eq!(data["example"], "C minor");

        // 两半都对不上 ⇒ 通用拒绝（⛔ 不猜），但同样带 reason 与字母表。
        let fault = parse_scale("sminor").expect_err("音名不合法的后缀写法");
        let BuildFault::Domain { data, .. } = &fault else {
            panic!("必须是领域失败: {fault:?}");
        };
        assert_eq!(data["reason"], "missingSpaceOrMode");

        // 别名通道**不**放宽语义侧：未知音名/未知调式照旧被拒。
        assert!(parse_scale("H minor").is_err(), "未知音名 H");
        assert!(parse_scale("Hm").is_err(), "未知音名头不吃别名");
        assert!(parse_scale("C bogus").is_err(), "未知调式 bogus");
        assert!(parse_scale("Cm bogus").is_err(), "音名段 `Cm` 不合法");
    }

    /// 判据 ①：`D dorian` 与 `D minor` 的输出**不同**，且差异**恰好**是音阶语义
    /// （第六级 `B` vs `Bb`）造成的 —— 逐音断言。
    ///
    /// 材料刻意含 `B`(71) 与 `Bb`(70)：`D minor` 把 `B` 收拢到 `Bb`，
    /// `D dorian` 原样保留 `B`；其余音（`D`/`F`/`A`）两个音阶都在，逐音相同。
    #[test]
    fn dorian_and_minor_differ_exactly_by_the_sixth_degree() {
        let project =
            project_with_material(&[(62, 0), (70, 480), (71, 960), (65, 1440), (74, 1920)]);
        let dorian = plan(&project, "Verse", "lo_fi_hip_hop", 4, Some("D dorian")).expect("dorian");
        let minor = plan(&project, "Verse", "lo_fi_hip_hop", 4, Some("D minor")).expect("minor");

        // 除音高外的一切都相同：同一批声部/片段/摆放/边的**数量**与 op 种类。
        assert_eq!(dorian.part_track_ids.len(), minor.part_track_ids.len());
        assert_eq!(dorian.ops.len(), minor.ops.len());
        assert_eq!(
            dorian.ops.iter().map(Op::name).collect::<Vec<_>>(),
            minor.ops.iter().map(Op::name).collect::<Vec<_>>()
        );
        // 未给 scale 时两次调用逐字节相同（差异只可能来自音阶）。
        let no_scale_a = plan(&project, "Verse", "lo_fi_hip_hop", 4, None).expect("无 scale");
        let no_scale_b = plan(&project, "Verse", "lo_fi_hip_hop", 4, None).expect("无 scale");
        assert_eq!(no_scale_a.ops, no_scale_b.ops);

        let dorian_after = applied(&dorian, &project);
        let minor_after = applied(&minor, &project);
        let dorian_pitches = sorted_pitches(&dorian_after.clip_pool[&dorian.part_clip_ids[0]]);
        let minor_pitches = sorted_pitches(&minor_after.clip_pool[&minor.part_clip_ids[0]]);
        // 材料的最低音是 62 (D) ⇒ 目标主音也是 D ⇒ 移调量 = 0，
        // 因此这里看到的差异**只**能是音阶内收拢。
        assert_eq!(dorian_pitches, vec![62, 65, 69, 71, 74], "D dorian 逐音");
        assert_eq!(minor_pitches, vec![62, 65, 70, 70, 74], "D minor 逐音");
        let only_dorian: Vec<u8> = dorian_pitches
            .iter()
            .copied()
            .filter(|pitch| !minor_pitches.contains(pitch))
            .collect();
        let only_minor: Vec<u8> = minor_pitches
            .iter()
            .copied()
            .filter(|pitch| !dorian_pitches.contains(pitch))
            .collect();
        // 差异**恰好**在第六级那一组音级上（A/69、Bb/70、B/71 = 音级 9/10/11）：
        //   - 材料的 `B`(71) 只在 dorian 里存活（minor 把它收拢成 Bb/70）；
        //   - 材料的 `Bb`(70) 只在 minor 里存活（dorian 把它收拢成 A/69），
        //     于是 `Bb` 在 minor 里出现两次（材料原有的 + `B` 收拢来的）。
        let unique = |pitches: &[u8]| -> Vec<u8> {
            let mut out: Vec<u8> = Vec::new();
            for pitch in pitches {
                if !out.contains(pitch) {
                    out.push(*pitch);
                }
            }
            out
        };
        assert_eq!(unique(&only_dorian), vec![69, 71]);
        assert_eq!(
            only_dorian.len(),
            2,
            "dorian 独有的差异是两个音（否则下面那条恒真）"
        );
        assert_eq!(unique(&only_minor), vec![70]);
        assert_eq!(only_minor.len(), 2, "minor 里 Bb 出现两次");
        assert!(
            only_dorian
                .iter()
                .chain(only_minor.iter())
                .all(|pitch| (9..=11).contains(&(pitch % 12))),
            "全部差异都必须落在第六级音级 (9=A / 10=Bb / 11=B) 上: {only_dorian:?} {only_minor:?}"
        );
        // 两个音阶的交集音（D/F/A）逐音不变 —— 差异不是"整体移调"造成的。
        let common: Vec<u8> = dorian_pitches
            .iter()
            .copied()
            .filter(|pitch| minor_pitches.contains(pitch))
            .collect();
        assert_eq!(common, vec![62, 65, 74]);
        assert_ne!(
            dorian.part_clip_ids, minor.part_clip_ids,
            "音阶语义必须进身份种子"
        );
        // 反向读数：材料音级全部落在两个音阶的交集里时，两者逐音相同。
        let diatonic = project_with_material(&[(62, 0), (65, 480), (69, 960)]);
        let d_dorian = plan(&diatonic, "Verse", "lo_fi_hip_hop", 4, Some("D dorian")).expect("d");
        let d_minor = plan(&diatonic, "Verse", "lo_fi_hip_hop", 4, Some("D minor")).expect("m");
        let borrow = |plan: &SectionPlan, project: &YebanProjectV1| {
            let after = applied(plan, project);
            sorted_pitches(&after.clip_pool[&plan.part_clip_ids[0]])
        };
        assert_eq!(
            borrow(&d_dorian, &diatonic),
            borrow(&d_minor, &diatonic),
            "D-F-A 是三度音阶的公共音级 ⇒ 收拢后必须相同"
        );
    }

    /// 音阶内收拢的口径：不在音阶里的音高移到**最近的音阶音**，平局优先下行；
    /// 已在音阶里的音高一个字节都不动。
    #[test]
    fn material_notes_snap_to_the_nearest_scale_tone() {
        // 材料: C#5(73, 音级 1)、F#4(66, 音级 6)、D4(62, 音级 2)。
        // 目标 `D minor` = {2,4,5,7,9,10,0}:
        //   音级 1 (C#) → 最近的 0(C)/2(D) 等距 ⇒ 下行 C (72)
        //   音级 6 (F#) → 最近的 5(F)/7(G) 等距 ⇒ 下行 F (65)
        //   音级 2 (D) 已在音阶里 ⇒ 不动 (62)
        let project = project_with_material(&[(73, 0), (66, 480), (62, 960)]);
        let planned = plan(&project, "Verse", "lo_fi_hip_hop", 2, Some("D minor")).expect("规划");
        let after = applied(&planned, &project);
        assert_eq!(
            sorted_pitches(&after.clip_pool[&planned.part_clip_ids[0]]),
            vec![62, 65, 72]
        );
        // 取全集（半音阶）时所有音高原样保留 ⇒ 收拢是"按音阶"而不是"乱移"。
        let chromatic = project_with_material(&[(73, 0), (66, 480), (62, 960)]);
        let planned =
            plan(&chromatic, "Verse", "lo_fi_hip_hop", 2, Some("D chromatic")).expect("规划");
        let after = applied(&planned, &chromatic);
        assert_eq!(
            sorted_pitches(&after.clip_pool[&planned.part_clip_ids[0]]),
            vec![62, 66, 73]
        );
    }

    #[test]
    fn bars_and_scale_are_validated() {
        let project = filled_project();
        let fault = plan(&project, "Chorus", "lo_fi_hip_hop", 0, None).expect_err("bars=0");
        assert_eq!(fault.domain_code(), Some(BuildCode::OutOfRange));
        let fault =
            plan(&project, "Chorus", "lo_fi_hip_hop", MAX_BARS + 1, None).expect_err("bars 过大");
        assert_eq!(fault.domain_code(), Some(BuildCode::OutOfRange));
        let fault =
            plan(&project, "Chorus", "lo_fi_hip_hop", 4, Some("H dorian")).expect_err("音名");
        assert_eq!(fault.domain_code(), Some(BuildCode::InvalidParameterRange));
        let fault =
            plan(&project, "Chorus", "lo_fi_hip_hop", 4, Some("C bogus")).expect_err("调式");
        assert_eq!(fault.domain_code(), Some(BuildCode::InvalidParameterRange));
        plan(&project, "Chorus", "lo_fi_hip_hop", 4, Some("c MINOR")).expect("大小写不敏感");
        // [G18] 连写别名通道打通后，`Cminor` 与 `C minor` 必须同样可规划。
        plan(&project, "Chorus", "lo_fi_hip_hop", 4, Some("Cminor")).expect("G18 连写别名");
    }

    /// `ticks_per_bar` 在任何输入下都**不返回 0**。
    ///
    /// 合法工程走不到 0（`TimeSignature::validate` 把分子钉在 `1..=32`、分母钉在
    /// `{1,2,4,8,16,32}`，且 `checked_div` 的兜底是 `PPQ`）；本判据故意喂一份
    /// **未校验**的病态拍号，把 `.max(1)` 这条防御性下界钉住 —— 它是下游
    /// （段落长度、级联跨度）唯一的"一小节至少 1 tick"来源，少了它就会出现
    /// "一小节 0 tick"这种静默的错误音乐。
    #[test]
    fn ticks_per_bar_is_never_zero() {
        let mut project = filled_project();
        for (numerator, denominator) in [(0_u8, 4_u8), (0, 0), (1, 0), (32, 32), (1, 32)] {
            project.time_signature = yeban_model::TimeSignature {
                numerator,
                denominator,
            };
            assert!(
                ticks_per_bar(&project) >= 1,
                "{numerator}/{denominator} 的一小节不得是 0 tick"
            );
        }
        // 参照读数: 合法 4/4 仍然是 3840（闸门不是"一律 1"）。
        project.time_signature = yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        assert_eq!(ticks_per_bar(&project), 3_840);
    }

    #[test]
    fn plan_is_deterministic_and_applies_cleanly() {
        let project = filled_project();
        let first = plan(&project, "Chorus", "synthwave", 8, Some("C minor")).expect("规划");
        let second = plan(&project, "Chorus", "synthwave", 8, Some("C minor")).expect("规划");
        assert_eq!(first, second, "同一请求必须产出同一份规划");
        // `synthwave` 的典型走向是 `i-VI-III-VII` / `i-VII-VI-VII`（全三和弦）
        // ⇒ theory 推出的声部数 = 3（判据 ② 另有全库比对）。
        assert_eq!(first.part_track_ids.len(), 3);
        assert_eq!(first.part_clip_ids.len(), 3);
        assert_eq!(first.placement_ids.len(), 3);
        assert_eq!(first.routing_edge_ids.len(), 3);
        assert_eq!(first.ticks_per_bar, 3840, "样本是 4/4, 960 PPQ");

        // 起点接在最后一个段落之后, 且不重叠。
        let last_end = project
            .sections
            .values()
            .map(|section| section.end_tick)
            .max()
            .unwrap_or(0);
        assert_eq!(first.start_tick, last_end);
        assert_eq!(first.end_tick, last_end + 3840 * 8);

        let simulated = applied(&first, &project);
        simulated.validate().expect("施加后必须合法");
    }

    /// T-FIX-2008803（审计 300 O-06）：`ADR-0016` D3 的逐字节重复调用判据。
    ///
    /// 同一工程、同一组参数连续调用**理论生成路径**两次：两次 `Ops` 序列必须
    /// 逐字节相同；把各自整批施加到同一份工程后，工程内容哈希也必须相同。
    /// 本判据一旦遇到时间种子、随机声部连接或非确定序容器就会变红。
    #[test]
    fn theory_path_repeated_calls_are_byte_identical_and_hash_identical() {
        use yeban_model::ContentHash;

        let project = filled_project();
        let options = PlanOptions {
            material_source: Some("theory"),
            include_drums: Some(true),
            include_melody: Some(true),
            ..PlanOptions::default()
        };
        let first = plan_with_options(&project, "Chorus", "synthwave", 8, Some("C major"), options)
            .expect("第一次理论路径规划");
        let second =
            plan_with_options(&project, "Chorus", "synthwave", 8, Some("C major"), options)
                .expect("第二次理论路径规划");

        assert!(!first.ops.is_empty(), "理论路径必须真的产出 Ops");
        let first_ops = serde_json::to_vec(&first.ops).expect("序列化第一次 Ops");
        let second_ops = serde_json::to_vec(&second.ops).expect("序列化第二次 Ops");
        assert_eq!(
            first_ops, second_ops,
            "同一工程与同一参数重复调用理论路径，Ops 序列必须逐字节相同"
        );

        let first_project = applied(&first, &project);
        let second_project = applied(&second, &project);
        let first_json = serde_json::to_vec(&first_project).expect("序列化第一次提交后工程");
        let second_json = serde_json::to_vec(&second_project).expect("序列化第二次提交后工程");
        let first_hash = ContentHash::of_bytes(&first_json);
        let second_hash = ContentHash::of_bytes(&second_json);
        assert_eq!(
            first_hash, second_hash,
            "同一 Ops 施加后，工程内容哈希必须相同"
        );
    }

    /// 判据 ① + ②：骨架（段落 / 片段 / 摆放）与声部连接（节点 / 边）**真的**多出来。
    #[test]
    fn skeleton_and_voice_routing_really_exist_after_applying() {
        let project = filled_project();
        let plan = plan(&project, "Chorus", "synthwave", 8, Some("C minor")).expect("规划");
        let after = applied(&plan, &project);

        // ① 段落 + 片段池条目 + 摆放 + 音轨的具体增量。
        assert_eq!(after.sections.len(), project.sections.len() + 1);
        let section = after.sections.get(&plan.section_id).expect("新段落");
        assert_eq!(section.name, "Chorus");
        assert_eq!(section.start_tick, plan.start_tick);
        assert_eq!(section.end_tick, plan.end_tick);
        assert_eq!(after.clip_pool.len(), project.clip_pool.len() + 3);
        assert_eq!(after.tracks.len(), project.tracks.len() + 3);
        for (index, clip_id) in plan.part_clip_ids.iter().enumerate() {
            let entry = after.clip_pool.get(clip_id).expect("新片段池条目");
            let notes = entry.content.notes().expect("必须是 MIDI 片段");
            assert!(!notes.is_empty(), "配器骨架的片段必须带真实材料: {index}");
            assert!(entry.name.starts_with("Chorus · "), "{}", entry.name);
        }
        for (index, track_id) in plan.part_track_ids.iter().enumerate() {
            let track = after.tracks.get(track_id).expect("新音轨");
            assert_eq!(track.kind, TrackKind::Midi);
            assert_eq!(track.clips.len(), 1, "每个声部恰好一个摆放");
            let placement = track.clips.values().next().expect("摆放");
            assert_eq!(placement.id, plan.placement_ids[index]);
            assert_eq!(placement.clip_id, plan.part_clip_ids[index]);
            assert_eq!(placement.start_tick, plan.start_tick);
            assert_eq!(placement.duration_ticks, plan.end_tick - plan.start_tick);
            assert!(!placement.muted);
            assert!(!placement.loop_config.enabled);
        }

        // ② 声部连接：节点集合 + 边的方向与类型。
        for track_id in &plan.part_track_ids {
            assert!(
                after.routing_graph.nodes.contains(track_id),
                "声部必须在路由图节点表里"
            );
        }
        let bus = project.master_bus_track_id;
        for (index, track_id) in plan.part_track_ids.iter().enumerate() {
            let edge = after
                .routing_graph
                .edges
                .get(&plan.routing_edge_ids[index])
                .expect("新路由边");
            assert_eq!(edge.source_node, *track_id, "方向: 声部 → 主总线");
            assert_eq!(edge.destination_node, bus);
            assert_eq!(edge.kind, RoutingKind::TrackToBus);
            assert_eq!(edge.gain_db, None, "单位增益 = None, 不是 Some(0.0)");
        }
        let outgoing = after
            .routing_graph
            .edges
            .values()
            .filter(|edge| {
                edge.destination_node == bus && plan.part_track_ids.contains(&edge.source_node)
            })
            .count();
        assert_eq!(
            outgoing,
            plan.part_track_ids.len(),
            "声部 → 主总线的边必须恰好每个声部一条"
        );
    }

    /// 判据 ③：整批的**逆操作**把工程逐字节带回调用前。
    #[test]
    fn batch_inverse_restores_the_project_byte_for_byte() {
        let project = filled_project();
        let before = serde_json::to_string(&project).expect("序列化");
        let plan = plan(
            &project,
            "Chorus",
            "orchestral_film_score",
            4,
            Some("D dorian"),
        )
        .expect("规划");
        let batch = Op::Batch {
            ops: plan.ops.clone(),
            description: "propose_section Chorus".to_owned(),
        };
        let mut after = project.clone();
        batch.apply(&mut after).expect("施加");
        assert_ne!(
            serde_json::to_string(&after).expect("序列化"),
            before,
            "必须真的变了"
        );

        batch
            .apply_inverse(&mut after)
            .expect("逆操作必须可构造可施加");
        assert_eq!(
            serde_json::to_string(&after).expect("序列化"),
            before,
            "逆操作之后必须逐字节回到调用前"
        );
    }

    /// 判据 ④（的纯逻辑半边）：规划本身**只读**，且失败路径也不动工程。
    #[test]
    fn planning_never_mutates_the_project() {
        let project = filled_project();
        let before = serde_json::to_string(&project).expect("序列化");
        plan(&project, "Chorus", "synthwave", 8, Some("C minor")).expect("规划");
        plan(&project, "Chorus", "yeban_unknown_style", 8, None).expect_err("未知预设");
        plan(&project, "Chorus", "synthwave", MAX_BARS + 1, None).expect_err("bars 越界");
        assert_eq!(
            serde_json::to_string(&project).expect("序列化"),
            before,
            "规划不得改工程一个字节"
        );
    }

    /// 判据 ⑤：片段池缺件 ⇒ **明确**错误（不是 panic、不是空工程、不是 unwired）。
    #[test]
    fn missing_material_is_a_clear_clip_not_found() {
        // 空池 / 只有音频条目 / 只有空 MIDI 条目 —— 三种都不算"可用材料"。
        let mut empty = filled_project();
        empty.clip_pool.clear();
        let mut audio_only = filled_project();
        audio_only
            .clip_pool
            .retain(|_, entry| entry.content.notes().is_none());
        let mut blank = filled_project();
        blank.clip_pool.clear();
        let blank_id = deterministic_id("blank-clip");
        blank.clip_pool.insert(
            blank_id,
            ClipPoolEntry {
                id: blank_id,
                name: "Blank".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );

        for (label, project) in [
            ("空池", &empty),
            ("只有音频条目", &audio_only),
            ("只有空 MIDI 条目", &blank),
        ] {
            let fault = plan(project, "Chorus", "lo_fi_hip_hop", 4, None).expect_err(label);
            assert_eq!(
                fault.domain_code(),
                Some(BuildCode::ClipNotFound),
                "{label}"
            );
            let BuildFault::Domain { data, .. } = fault else {
                panic!("必须是领域失败");
            };
            assert_eq!(data["missing"], "usableClipPoolEntries", "{label}");
            assert_eq!(
                data["clipPoolEntryCount"],
                project.clip_pool.len(),
                "{label}"
            );
            assert!(data["clipPoolEntries"].is_array(), "{label}");
            assert!(data["why"].is_string(), "{label}: 必须说明缺什么");
        }
    }

    /// 判据 ⑤（同类）：没有主总线 ⇒ 也必须是明确错误。
    #[test]
    fn missing_master_bus_is_a_clear_track_not_found() {
        let mut project = filled_project();
        project.master_bus_track_id = EntityId::default();
        let fault = plan(&project, "Chorus", "lo_fi_hip_hop", 4, None).expect_err("无主总线");
        assert_eq!(fault.domain_code(), Some(BuildCode::TrackNotFound));
        let BuildFault::Domain { data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(data["missing"], "masterBusTrack");
    }

    /// 判据 ⑦：章节名 / 风格 / 小节数 / 调式**真的**影响输出，且各自可解释。
    #[test]
    fn section_name_style_bars_and_scale_really_change_the_output() {
        let project = filled_project();

        // 章节名 → 段落名 + 音轨名 + 身份。
        let chorus = plan(&project, "Chorus", "synthwave", 8, None).expect("规划");
        let verse = plan(&project, "Verse", "synthwave", 8, None).expect("规划");
        assert_ne!(chorus.section_id, verse.section_id);
        assert_ne!(chorus.part_track_ids, verse.part_track_ids);
        let chorus_after = applied(&chorus, &project);
        assert_eq!(
            chorus_after.tracks[&chorus.part_track_ids[0]].name,
            "Chorus · Bass"
        );
        assert_eq!(
            chorus_after.clip_pool[&chorus.part_clip_ids[0]].name,
            "Chorus · Bass"
        );
        assert_eq!(
            chorus_after.tracks[&chorus.part_track_ids[2]].name, "Chorus · Soprano",
            "声部从低到高排列"
        );

        // 风格 → 声部数与声部名（数字来自 theory 的和弦构成音数）。
        let lofi = plan(&project, "Chorus", "lo_fi_hip_hop", 8, None).expect("规划");
        let funk = plan(&project, "Chorus", "funk", 8, None).expect("规划");
        assert_eq!(
            chorus.part_track_ids.len(),
            3,
            "synthwave 的走向全是三和弦 ⇒ 3 声部"
        );
        assert_eq!(lofi.part_track_ids.len(), 3, "lo_fi_hip_hop 3 声部");
        assert_eq!(
            funk.part_track_ids.len(),
            4,
            "funk 的 `I7-IV7` 是七和弦 ⇒ 4 声部"
        );
        let lofi_after = applied(&lofi, &project);
        assert_eq!(
            lofi_after.tracks[&lofi.part_track_ids[0]].name,
            "Chorus · Bass"
        );
        let funk_after = applied(&funk, &project);
        assert_eq!(
            funk_after.tracks[&funk.part_track_ids[1]].name, "Chorus · Tenor",
            "四声部才有 Tenor"
        );

        // 小节数 → 段落跨度与摆放时值。
        let long = plan(&project, "Chorus", "synthwave", 16, None).expect("规划");
        assert_eq!(
            long.end_tick - long.start_tick,
            2 * (chorus.end_tick - chorus.start_tick)
        );
        assert_ne!(long.section_id, chorus.section_id);

        // 调式 → 材料按等音类移调到该调主音，再**收进**该音阶。
        // 样本材料是 `C E G C`（60/64/67/72），最低音音级 = 0 ⇒ 移调量 = 主音音级。
        // 逐音期望（写死，来自 theory 的音级集合，不由实现算）：
        //   `C minor` = {0,2,3,5,7,8,10}: 60→60, 64(E)→63(Eb, 等距优先下行), 67→67, 72→72
        //   `D minor` = {2,4,5,7,9,10,0}: 62, 66(F#)→65(F), 69, 74
        let c_minor = plan(&project, "Chorus", "synthwave", 8, Some("C minor")).expect("规划");
        let d_minor = plan(&project, "Chorus", "synthwave", 8, Some("D minor")).expect("规划");
        assert_ne!(
            c_minor.part_clip_ids, d_minor.part_clip_ids,
            "调式进了身份种子"
        );
        let c_after = applied(&c_minor, &project);
        let d_after = applied(&d_minor, &project);
        let c_pitches = sorted_pitches(&c_after.clip_pool[&c_minor.part_clip_ids[0]]);
        let d_pitches = sorted_pitches(&d_after.clip_pool[&d_minor.part_clip_ids[0]]);
        assert_eq!(c_pitches, vec![60, 63, 67, 72], "C minor 的逐音期望");
        assert_eq!(d_pitches, vec![62, 65, 69, 74], "D minor 的逐音期望");
        assert_ne!(c_pitches, d_pitches, "调式不同 ⇒ 音高不同");
    }

    /// 判据 ⑧：`unwired` 由**真实 op** 推导（不是硬编码声明）。
    #[test]
    fn unwired_is_derived_from_the_real_ops() {
        let project = filled_project();
        let plan = plan(&project, "Chorus", "synthwave", 8, None).expect("规划");
        let kinds: Vec<&str> = plan.ops.iter().map(Op::name).collect();
        assert!(kinds.contains(&"AddClip"), "{kinds:?}");
        assert!(kinds.contains(&"AddTrack"), "{kinds:?}");
        assert!(kinds.contains(&"AddClipPlacement"), "{kinds:?}");
        assert!(kinds.contains(&"AddRoutingNode"), "{kinds:?}");
        assert!(kinds.contains(&"ConnectRouting"), "{kinds:?}");
        assert_eq!(
            plan.unwired,
            Vec::<&'static str>::new(),
            "片段池与声部连接都已接线 ⇒ 不许再上报这两个键"
        );

        // 反向: 把真实缺席的相位摘掉 ⇒ unwired 必须**自己**说话。
        let without_clip: Vec<&str> = kinds
            .iter()
            .copied()
            .filter(|kind| *kind != "AddClip")
            .collect();
        assert_eq!(
            unwired_for_section_op_kinds(&without_clip),
            vec!["clipPoolEntries"]
        );
        let without_routing: Vec<&str> = kinds
            .iter()
            .copied()
            .filter(|kind| *kind != "ConnectRouting")
            .collect();
        assert_eq!(
            unwired_for_section_op_kinds(&without_routing),
            vec!["routingEdges"]
        );
        let without_nodes: Vec<&str> = kinds
            .iter()
            .copied()
            .filter(|kind| *kind != "AddRoutingNode")
            .collect();
        assert_eq!(
            unwired_for_section_op_kinds(&without_nodes),
            vec!["routingEdges"]
        );
    }

    /// 判据 ⑥（的模型侧半边）：同一请求两次规划 ⇒ 同一批 id；
    /// 因此第二次合并会被模型层**拒绝**，且 `Batch` 的原子性保证工程一个字节没变。
    #[test]
    fn a_second_identical_batch_cannot_be_applied_twice() {
        let project = filled_project();
        let first = plan(&project, "Chorus", "folk", 2, Some("G major")).expect("规划");
        let second = plan(&project, "Chorus", "folk", 2, Some("G major")).expect("规划");
        assert_eq!(first.ops, second.ops, "确定性身份 ⇒ 逐字节同一批 op");
        let mut after = applied(&first, &project);
        let after_once = serde_json::to_string(&after).expect("序列化");
        let failure = Op::Batch {
            ops: second.ops,
            description: "第二次".to_owned(),
        }
        .apply(&mut after)
        .expect_err("第二次必须被拒绝 (身份/状态与文档不符)");
        assert!(
            matches!(
                failure,
                ModelError::DuplicateEntityId { .. } | ModelError::OpStateMismatch { .. }
            ),
            "{failure:?}"
        );
        assert_eq!(
            serde_json::to_string(&after).expect("序列化"),
            after_once,
            "失败的批次必须原子回滚 (ARCH-OPS-002)"
        );
    }

    /// 判据 ④（的清单半边）：`summarize_ops` 的数与**真的**增量一致。
    #[test]
    fn op_summary_matches_the_real_delta() {
        let project = filled_project();
        let plan = plan(&project, "Chorus", "lo_fi_hip_hop", 3, Some("A minor")).expect("规划");
        let summary = summarize_ops(&plan.ops);
        let after = applied(&plan, &project);
        assert_eq!(summary["opCount"], plan.ops.len());
        assert_eq!(
            summary["sections"].as_array().map(Vec::len),
            Some(after.sections.len() - project.sections.len())
        );
        assert_eq!(
            summary["tracks"].as_array().map(Vec::len),
            Some(after.tracks.len() - project.tracks.len())
        );
        assert_eq!(
            summary["clipPoolEntries"].as_array().map(Vec::len),
            Some(after.clip_pool.len() - project.clip_pool.len())
        );
        assert_eq!(
            summary["routingEdges"].as_array().map(Vec::len),
            Some(after.routing_graph.edges.len() - project.routing_graph.edges.len())
        );
        assert_eq!(
            summary["routingNodes"].as_array().map(Vec::len),
            Some(after.routing_graph.nodes.len() - project.routing_graph.nodes.len())
        );
        assert_eq!(summary["placements"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn cycle_detection_finds_and_reports_cycles() {
        let a = deterministic_id("a");
        let b = deterministic_id("b");
        let c = deterministic_id("c");
        let mut graph = RoutingGraph {
            nodes: vec![a, b, c],
            edges: BTreeMap::new(),
        };
        assert!(detect_cycle(&graph).is_none());
        // a -> b -> c
        for (source, destination) in [(a, b), (b, c)] {
            let edge = routing_edge(source, destination, "x");
            graph.edges.insert(edge.id, edge);
        }
        assert!(detect_cycle(&graph).is_none(), "无环");
        // c -> a 闭合。
        let edge = routing_edge(c, a, "close");
        graph.edges.insert(edge.id, edge);
        let cycle = detect_cycle(&graph).expect("必须找到环");
        assert_eq!(cycle.first(), cycle.last(), "环必须闭合");
        assert!(cycle.len() >= 4, "a->b->c->a: {cycle:?}");
    }

    /// ⭐ **环必须从**回边目标**起（⛔ 不是从遍历起点起）**。
    ///
    /// ## 为什么需要这条（它钉的是一处**假绿**）
    ///
    /// `detect_cycle` 用"从 `stack` 里 `position(|n| n == next)` 截到栈顶"来取环。
    /// 如果这一处**落空后静默兜底**（曾写成 `.unwrap_or(0)`），截取会从**栈底**开始
    /// ⇒ 返回的序列**以遍历起点开头**、而不是以回边目标 `next` 开头。⚠ 而它**仍然
    /// 闭合**（`first() == last()`）⇒ 上面那条判据**照样绿**。
    ///
    /// ## ⚠⚠ 本判据的**区分力边界**（实测，⛔ 别误读）
    ///
    /// 本函数只用显式栈，因此「灰集 == 栈集」在**正确实现里恒成立**：`position`
    /// 必然命中 ⇒ `unwrap_or(0)` 的兜底分支在**合法输入上不可达**。
    /// ⭐ 实测：把本函数改回 `.unwrap_or(0)` 再跑本条 ⇒ **仍是 `ok`**（兜底值没被用到）。
    /// ⇒ ⚠ **本判据在合法输入上区分不了那两个实现**；它区分的是"**不变式被改坏之后**"。
    ///
    /// ⭐ 那它仍然必须存在：它钉的是**返回值语义**（环从回边目标起），而这个语义
    /// **今天没有任何判据在钉**（原有那条只断言 `first() == last()` + `len() >= 4`）。
    /// 一旦有人破坏那份不变式，**正确的 `expect` 会响亮失败**，而 `unwrap_or(0)` 会
    /// **继续产出"看起来合法"的错环**。
    ///
    /// ⚠ 本输入刻意让 **遍历起点不在环上**：`gate` 无入边 ⇒ 必然是遍历起点（必在栈底），
    /// 且它指向环上的 `b`。⭐ **实测的遍历序是 `gate → b → c → a`，回边是 `a → b`**
    /// ⇒ 回边目标是 **`b`**（⛔ 不是 `a`：`a` 是被 `c` 首次发现后才入栈的）⇒ 正确结果
    /// `[b, c, a, b]`，而「从栈底截」会给出 `[gate, b, c, a, b]`：**长度 5 且环首是 `gate`**
    /// —— 而 `first() == last()` 这条**仍然成立** ⇒ 只断言闭合的判据照样绿。
    ///
    /// 注入（实测读数）：
    /// ① `unwrap_or(0)` ＋ **不破坏不变式** ⇒ 本条**仍 `ok`**（兜底不可达，见上）；
    /// ② 把 `stack.pop()` 挪到 `colors.insert(node, Color::Black)` **之前** ⇒
    ///    正确实现的 `expect` **命中**，报文指名「不变式被破坏」。
    #[test]
    fn a_cycle_is_reported_from_the_back_edge_target_not_the_traversal_entry() {
        let a = deterministic_id("a");
        let b = deterministic_id("b");
        let c = deterministic_id("c");
        // `gate` 只有出边、没有入边 ⇒ 必然是遍历起点（必在栈底），且指向**环上的 `b`**。
        let gate = deterministic_id("gate");
        let mut graph = RoutingGraph {
            nodes: vec![gate, a, b, c],
            edges: BTreeMap::new(),
        };
        // ⚠ 每条边给**不同**的标签：`routing_edge` 的 id 由标签决定，同标签会互相覆盖。
        for (source, destination, label) in [
            (gate, b, "gate-tail"),
            (a, b, "a-b"),
            (b, c, "b-c"),
            (c, a, "back"),
        ] {
            let edge = routing_edge(source, destination, label);
            graph.edges.insert(edge.id, edge);
        }
        let cycle = detect_cycle(&graph).expect("必须找到环");
        // 实测遍历序 `gate → b → c → a`，回边 `a → b` ⇒ 回边目标是 `b`。
        assert_eq!(
            cycle.first(),
            Some(&b),
            "⭐ 环必须从**回边目标** `b` 起（⛔ 不是从遍历起点 `gate` 起 —— 那就是「从栈底截环」）: {cycle:?}"
        );
        assert_eq!(cycle.last(), Some(&b), "环必须闭合在 `b`: {cycle:?}");
        assert_eq!(cycle.len(), 4, "`b->c->a->b` 恰好 4 项: {cycle:?}");
        assert!(
            !cycle.contains(&gate),
            "⭐ 遍历起点 `gate` **不在环上** ⇒ ⛔ 不得出现在返回值里: {cycle:?}"
        );
        assert!(
            cycle.contains(&a) && cycle.contains(&c),
            "环上的其余节点 `a` / `c` 都必须在: {cycle:?}"
        );
    }

    #[test]
    fn a_cyclic_project_is_refused_before_arranging() {
        let mut project = filled_project();
        let a = deterministic_id("cyc-a");
        let b = deterministic_id("cyc-b");
        project.routing_graph.nodes.push(a);
        project.routing_graph.nodes.push(b);
        for (source, destination) in [(a, b), (b, a)] {
            let edge = routing_edge(source, destination, "cyc");
            project.routing_graph.edges.insert(edge.id, edge);
        }
        // T-FIX-52 起模型层也判环；规划器仍保留自己的判据（输入可能未经 validate）。
        assert!(
            matches!(project.validate(), Err(ModelError::RoutingCycle { .. })),
            "模型层必须拒绝 a→b→a 的工程"
        );
        let fault = plan(&project, "Chorus", "lo_fi_hip_hop", 4, None).expect_err("必须拒绝");
        assert_eq!(fault.domain_code(), Some(BuildCode::CycleDetected));
        let BuildFault::Domain { data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert!(data["cycle"].is_array());
    }

    /// 主总线**还不在**节点表里时，`AddRoutingNode` 必须被补上（否则
    /// `ConnectRouting` 的前置条件不成立）。
    ///
    /// ⚠ 2026-10-09（`MODEL-AST-004`，`b8e6237`）：这份输入**不再是一份合法文档**。
    /// 模型层现在要求"有音轨 ⇒ `master_bus_track_id` 必须在 `routing_graph.nodes` 里"。
    /// 判据的**名字与断言没有变** —— 规划器仍然必须把缺失的主总线补上、且只补一次；
    /// 本判据只是先钉住"模型层会拒绝这份输入"这条新不变式，再证明规划器仍然修得好它。
    #[test]
    fn a_master_bus_missing_from_the_node_table_is_added_once() {
        let mut project = filled_project();
        let bus = project.master_bus_track_id;
        project.routing_graph.nodes.retain(|node| *node != bus);
        project
            .routing_graph
            .edges
            .retain(|_, edge| edge.source_node != bus && edge.destination_node != bus);
        // [MODEL-AST-004, b8e6237]：有音轨却没有主总线节点 ⇒ 模型层必须拒绝
        //（`yeban-engine` 的 `PdcPlan::compute`、`EngineSnapshot::from_project_with_latencies`
        // 与 `yeban-render` 的 `RenderPlan::compile` 都以"主总线在节点表里"为前置条件）。
        assert_eq!(
            project.validate(),
            Err(ModelError::RoutingNodeNotFound { id: bus }),
            "有音轨但没有主总线节点的文档必须被模型层拒绝"
        );

        let plan = plan(&project, "Chorus", "lo_fi_hip_hop", 2, None).expect("规划");
        assert!(
            plan.added_routing_nodes.contains(&bus),
            "必须补主总线节点: {:?}",
            plan.added_routing_nodes
        );
        assert_eq!(
            plan.added_routing_nodes.len(),
            plan.part_track_ids.len() + 1
        );
        let node_ops = plan
            .ops
            .iter()
            .filter(|op| matches!(op, Op::AddRoutingNode { .. }))
            .count();
        assert_eq!(node_ops, plan.added_routing_nodes.len(), "不得重复加节点");
        let after = applied(&plan, &project);
        assert!(after.routing_graph.nodes.contains(&bus));
    }

    /// 主总线**已经**在节点表里时不得重复加（`AddRoutingNode` 拒绝重复身份）。
    #[test]
    fn an_existing_master_bus_node_is_not_added_twice() {
        let project = filled_project();
        assert!(
            project
                .routing_graph
                .nodes
                .contains(&project.master_bus_track_id)
        );
        let plan = plan(&project, "Chorus", "synthwave", 2, None).expect("规划");
        assert_eq!(plan.added_routing_nodes.len(), plan.part_track_ids.len());
        let node_ops = plan
            .ops
            .iter()
            .filter(|op| matches!(op, Op::AddRoutingNode { .. }))
            .count();
        assert_eq!(node_ops, plan.part_track_ids.len());
    }

    /// 声部数多于材料数时按轮转分配（确定性），且每个片段的音符身份互不相同。
    #[test]
    fn parts_round_robin_over_the_available_materials() {
        let project = filled_project();
        let plan = plan(&project, "Chorus", "synthwave", 2, None).expect("规划");
        let after = applied(&plan, &project);
        let mut ids: Vec<EntityId> = Vec::new();
        for clip_id in &plan.part_clip_ids {
            let notes = after.clip_pool[clip_id]
                .content
                .notes()
                .expect("MIDI")
                .keys()
                .copied()
                .collect::<Vec<_>>();
            assert!(!notes.is_empty());
            for id in notes {
                assert!(!ids.contains(&id), "音符身份必须逐片段独立: {id}");
                ids.push(id);
            }
        }
    }

    /// 材料的音符内容必须**逐字段**来自源片段（只有身份与音高可动）。
    #[test]
    fn material_content_is_preserved_except_pitch_and_identity() {
        let project = filled_project();
        let plan = plan(&project, "Chorus", "lo_fi_hip_hop", 2, None).expect("规划");
        let after = applied(&plan, &project);
        let source = project
            .clip_pool
            .values()
            .find_map(|entry| entry.content.notes())
            .expect("材料");
        let generated = after.clip_pool[&plan.part_clip_ids[0]]
            .content
            .notes()
            .expect("MIDI");
        assert_eq!(generated.len(), source.len());
        let mut expected: Vec<(u64, u64, u8, u8)> = source
            .values()
            .map(|note| {
                (
                    note.start_tick,
                    note.duration_ticks,
                    note.pitch,
                    note.velocity,
                )
            })
            .collect();
        expected.sort_unstable();
        let mut actual: Vec<(u64, u64, u8, u8)> = generated
            .values()
            .map(|note| {
                (
                    note.start_tick,
                    note.duration_ticks,
                    note.pitch,
                    note.velocity,
                )
            })
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "不给 scale 时材料原样拷贝");
    }

    /// 排序后的音高列表（判据用）。
    fn sorted_pitches(entry: &ClipPoolEntry) -> Vec<u8> {
        let mut pitches: Vec<u8> = entry
            .content
            .notes()
            .map(|notes| notes.values().map(|note| note.pitch).collect())
            .unwrap_or_default();
        pitches.sort_unstable();
        pitches
    }
    /// `bars` 的已发布上限是 **64**，且 `bars == 64` **放行**（闸门含端点）。
    ///
    /// 第二轮注入实测：`SB-maxbars`（64 → 65）与 `SB-barsgate`（`>` → `>=`）
    /// **双双全绿** —— 既有判据只喂 `0` 与 `MAX_BARS + 1`（常量当输入），
    /// 既没钉住字面值，也没喂过端点。
    #[test]
    fn the_published_bar_ceiling_is_64_and_includes_the_boundary() {
        // 字面值（不是常量自比）。
        assert_eq!(MAX_BARS, 64);
        let project = filled_project();
        let accepted = plan(&project, "Chorus", "lo_fi_hip_hop", 64, None)
            .expect("bars == 64 必须放行 (闸门含端点)");
        assert!(!accepted.ops.is_empty(), "放行的那一次必须真的产出骨架");
        let fault = plan(&project, "Chorus", "lo_fi_hip_hop", 65, None).expect_err("bars=65");
        assert_eq!(fault.domain_code(), Some(BuildCode::OutOfRange));
        let BuildFault::Domain { data, .. } = &fault else {
            panic!("应当是本模块判定的领域失败, 实际 {fault:?}");
        };
        assert_eq!(data["maxBars"], serde_json::json!(64), "上限必须是字面 64");
    }

    // ------------------------------------------------------------------
    // ⭐ T-FIX-102（T-FIX-41 遗留票）：`usable_materials` 收口的**钉**
    //
    // 前提核实结论（本票**只钉不改**）：当前 main 上 `usable_materials`
    // （本文件 `fn usable_materials`，`section_build.rs:1031`）已经是
    // 「MIDI 且 ≥1 音符」口径 —— T-FIX-67 把「空片段不是材料」写成了显式闸门
    // `if notes.is_empty() { return None }`（`:1041-1044`），靠 `min()?` 副作用
    // 过滤的老实现早就不在了。因此**没有代码改动**，本判据防止三条口径再被改宽。
    // ------------------------------------------------------------------
    #[test]
    fn usable_materials_excludes_empty_clips_and_audio_but_keeps_non_empty_midi() {
        let mut project = filled_project();
        project.clip_pool.clear();

        // ① 空 MIDI 片段（零音符）：不是材料。
        let empty_id = deterministic_id("t-fix-102:empty-midi");
        project.clip_pool.insert(
            empty_id,
            ClipPoolEntry {
                id: empty_id,
                name: "空 MIDI".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );

        // ② 音频片段：不是材料 —— 材料口径只认 MIDI，`notes()` 对 `Audio` 恒 `None`
        //    （与「空不空」无关，故非空音频也进不来，这条口径一并钉住）。
        let audio_id = deterministic_id("t-fix-102:audio");
        project.clip_pool.insert(
            audio_id,
            ClipPoolEntry {
                id: audio_id,
                name: "音频".to_owned(),
                content: ClipContent::Audio {
                    asset: yeban_model::AssetHash::of_bytes(b"t-fix-102"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );

        // ③ 非空 MIDI 对照：是材料，根音取最低音高（60 ⇒ 音级 0）。
        let good_id = deterministic_id("t-fix-102:midi");
        let note_id = deterministic_id("t-fix-102:note");
        let mut notes = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 60, 480));
        project.clip_pool.insert(
            good_id,
            ClipPoolEntry {
                id: good_id,
                name: "非空 MIDI".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );

        // 池里三条都在（"空"不等于"池是空的"，报错时池计数要如实）。
        assert_eq!(
            project.clip_pool.len(),
            3,
            "夹具必须保留三条池条目（空 MIDI / 音频 / 非空 MIDI）"
        );

        let materials = usable_materials(&project);
        assert_eq!(
            materials.len(),
            1,
            "只有非空 MIDI 是材料，实际 {:?}",
            materials.iter().map(|m| m.id).collect::<Vec<_>>()
        );
        assert_eq!(materials[0].id, good_id, "唯一材料必须是非空那条");
        assert_eq!(materials[0].root_pc, 0, "根音取最低音高 60 ⇒ 音级 0");

        // ④ 根音口径再加一条低音对照：55（G）压过 60 ⇒ 音级 7，且最低音不是"第一条"。
        let g_note = deterministic_id("t-fix-102:note-g");
        if let Some(entry) = project.clip_pool.get_mut(&good_id)
            && let ClipContent::Midi { notes } = &mut entry.content
        {
            notes.insert(g_note, MidiNote::new(g_note, 0, 55, 480));
        }
        let materials = usable_materials(&project);
        assert_eq!(materials.len(), 1, "加一条音符不改变材料条数");
        assert_eq!(
            materials[0].root_pc, 7,
            "根音必须取最低音高 55 (G) ⇒ 音级 7，而不是首条音符"
        );
    }
}
