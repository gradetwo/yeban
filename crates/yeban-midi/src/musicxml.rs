//! MusicXML (`.musicxml`) 的**只读**导入 MVP：手写极简 pull parser，**零新依赖**。
//!
//! ## 这个模块的规范出处（⚠️ 先说清楚：**规范未定义 MusicXML**）
//!
//! 本仓库的四份规范里 `MusicXML` 的命中数是 **0**（测法：`grep -c -i musicxml`
//! 逐份跑 `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` /
//! `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` /
//! `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md` /
//! `docs/YEBAN_INDUSTRY_BENCHMARK_AND_OPEN_SOURCE_STUDY.md` + `docs/DEVELOPMENT_LEDGER.md`
//! / `docs/DEV_WORKFLOW.md` / `docs/CI_CD.md`，七份全是 0）。
//! 规范里唯一与 XML 有关的句子是 `[ARCH-FMT-002]` 的 `.als` **导出**
//! （`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:479`，实验性、基于 `flate2`）。
//!
//! ⇒ 因此本模块**不是**规范的实现，而是一条**工程选择**：
//! `docs/ledger/integration-rulings-notes.md:14` 的 R1 —— 「**不引入**新依赖。
//! 先做纯 `.musicxml` 只读 MVP，手写极简 pull parser」。
//! 依据同文件 `:33-38`：需求是一个白名单子集，手写 pull parser 可覆盖它。
//! ⛔ 本模块**不**声称 MusicXML 导入已接入引擎/界面（`docs/ledger/integration-rulings-notes.md:85`）。
//!
//! ## 做什么（白名单）
//!
//! 输入 `.musicxml` 的 UTF-8 字节，输出 [`MusicXmlScore`](crate::musicxml::MusicXmlScore)（**960 PPQ** 的只读结果）：
//!
//! | MusicXML | 行为 |
//! | :--- | :--- |
//! | `score-partwise` | 唯一的根元素；`score-timewise` 被拒绝 |
//! | `part-list/score-part@id` + `part-name` | 部件身份与名称 |
//! | `part@id` | 一条独立的**时间线**（cursor 从 0 开始） |
//! | `attributes/divisions` | 每四分音符的单位数；**缺省 = 1**（见下） |
//! | `attributes/time/beats` + `beat-type` | 拍号记录（`numerator` / `denominator_pow2`） |
//! | `direction/…/sound@tempo` | 速度记录（`mpqn = round(60_000_000 / bpm)`） |
//! | `direction/…/dynamics/<mark>` | 常见力度记号（`ppp`…`fff`、`sf`/`fp` 等）设定后续音符的 MIDI 力度 |
//! | `direction/…/sound@dynamics` | 以最大力度的百分比设定后续音符的 MIDI 力度（`100` = 127） |
//! | `note/pitch/step+alter+octave` | MIDI 音高（`(octave+1)*12 + step + alter`；C4 = 60） |
//! | `note/duration` | 时值（`divisions` 单位 ⇒ 960 PPQ tick） |
//! | `note/chord` | 与**上一个**音符同起点，不推进 cursor |
//! | `note/rest` | 不发声，但推进 cursor |
//! | `note/tie`（优先）与 `note/notations/tied` | `stop` 合并进同 `(voice, staff, key)` 且**恰好相接**的前一个音符 |
//! | `note/voice` + `note/staff` | 逐音符登记；也是延音配对的键 |
//! | `backup/duration` | cursor 回退（回退过头 ⇒ 明确 `Err`） |
//! | `forward/duration` | cursor 前进（T-FIX-2012322；空 forward 与 duration 0 不移动） |
//! | `attributes/transpose` | 移调量 = `chromatic` 半音数 + 12 × `octave-change`（T-FIX-2012322；逐 part，缺省 0） |
//! | `note/grace` | 装饰音发声：落在自身 start_tick，时值恒为 1 tick，不推进 cursor（T-FIX-2012322） |
//! | 其它标签 | **容错跳过并登记**在 [`MusicXmlScore::ignored_elements`](crate::musicxml::MusicXmlScore::ignored_elements) |
//!
//! `divisions` 的缺省值 **1** 有出处：上游 W3C 社区组测试套件
//! （`w3c-cg/musicxmlTestSuite`，MIT）的用例文件自己写着
//! 「No `<divisions>` element. The generally agreed default value is 1, and MusicXML
//! version 4.1 will mention this explicitly.」
//! —— 该文件的路径是**上游仓库**的 `xmlFiles/03e-Rhythm-No-Divisions.musicxml`
//! （本仓库的副本 = `tests/fixtures/w3c_03e_no_divisions.musicxml`，来源 / 许可 / SHA-256
//! 见 `tests/fixtures/README.md` 第 5 节）；**上游仓库**的 `schema/musicxml.xsd:5061`
//! 把该元素写成 `minOccurs="0"`（⛔ 本仓库没有 `schema/musicxml.xsd` 这个文件）。
//!
//! ## 未实现清单（⛔ 不许把这些读成"已支持"）
//!
//! 1. ⛔ **`.mxl`（ZIP/deflate 容器）**：**本模块**只吃**纯文本** `.musicxml`。
//!    `.mxl` 的字节不是 UTF-8 ⇒ 明确 `Err`（本仓库自造夹具的**字面**读数是
//!    `InvalidUtf8 { offset: 17 }`；判据见 `tests/musicxml_contract.rs`）。
//!    inflate 属另立票（`docs/ledger/integration-rulings-notes.md:37-38`）
//!    ⇒ ⭐ **那一票已交付**：容器层在 [`crate::mxl`]（`parse_mxl`，路线 B）。
//!    ⚠️ 本函数的**行为与判据一个字节都没改**：它仍然只吃纯文本。
//!
//!    **代价（本机实测，2026-10-08；量法与逐件读数见 `tests/fixtures/README.md` 第 6 节）**：
//!    6 个真 `.mxl`（本机 `/tmp/musicxml/**`，**未提交**）每个都是 **2** 个条目
//!    （`META-INF/container.xml` + `score.xml`），压缩法 **6/6 = 8**（deflate）；
//!    `score.xml` 膨胀后与同名 `.musicxml` **逐字节相同**（6/6）
//!    ⇒ 代价**全在"容器 + inflate"**，不在解析：膨胀结果可直接喂 [`parse_musicxml`](crate::musicxml::parse_musicxml)。
//!    6/6 的 `score.xml` DEFLATE 流是**单个 dynamic-Huffman 块**（BTYPE=2），最长匹配 258、
//!    最远匹配距离 29393..32502；上界 **32502 > 16384**（16 KiB）⇒ 16 KiB 窗口的捷径不够，
//!    必须支持 RFC 1951 的**完整 32 KiB 窗口**（RFC 1951 是**外部**规范，不在本仓库）。
//!
//!    **路线（⛔ 本票只登记代价，不引入任何依赖）**：
//!
//!    | # | 路线 | 实测代价 | 本票处置 |
//!    | :-: | :--- | :--- | :--- |
//!    | A | 加 `flate2`（根清单已登记第 79 行；`rust_backend` = 纯 Rust，无 C） | 依赖树**新增 5 个 crate**：`adler2` / `crc32fast` / `flate2` / `miniz_oxide` / `simd-adler32`（测法：`cargo tree -p yeban-render --prefix none \| sort -u` 的行数 104 → 109） | ⛔ 未采用（本票禁加依赖；**后一票实测**：这条依赖边还会强制改 `Cargo.lock` 并让 `scripts/gates/license_inventory.py --check` 变红 ⇒ 见 [`crate::mxl`] 的模块文档） |
//!    | B | 手写 raw-DEFLATE inflate（零依赖） | 需 stored + fixed + dynamic 三种块与 32 KiB 窗口；本机 Python 原型在 6/6 上与 `zlib` 输出**逐字节相同** | ✅ **后一票采用** ⇒ [`crate::mxl`]（Rust 实现 `src/mxl/inflate.rs`） |
//!    | C | 复用 `yeban_model::container` 的 ZIP 读取器 | **不通**：`read_zip` 是 `pub(crate)`，且**第一个**条目就按压缩法拒绝（`crates/yeban-model/src/container/zip.rs:486-490`） | 判据钉住今天的读数 |
//!    | D | 走根清单已登记的 `zip` crate | `zip`（`default-features = false`）自带 **8 个 crate**（探针 crate 的 `cargo tree` 行数 9，含根）；其 `deflate` 特性**额外**要 `zopfli`（本机 registry 缓存**没有** ⇒ 离线解析失败）且选 `flate2/zlib-rs`（与根清单登记的后端不同） | ⛔ 未采用 |
//!
//! 2. ⛔ **导出**：本模块只读。`.musicxml` 写出不存在。
//! 3. ⛔ **接线**：引擎 / MCP / 界面**都不**调用本模块（集成者裁决）。
//! 4. ✅ **`forward` / `grace` / `transpose`**（T-FIX-2012322）：已实现，不再登记在
//!    [`MusicXmlScore::unsupported_elements`](crate::musicxml::MusicXmlScore::unsupported_elements)：
//!    - `forward` 按 `<duration>` 推进 cursor（与 `backup` 对称）；
//!    - `grace` 音符发声：落在自身 start_tick，时值恒为 1 tick、**不**推进 cursor
//!      （时值不取写时值：写时值不可信，`u64::MAX` 也不报错）；
//!    - `unpitched` 音符按 `<display-step>` / `<display-octave>` 落地为音符；无 display 音高时不发声、按 `duration` 推进 cursor，并以 `unpitched-without-display-pitch` 计数；
//!    - `transpose` 按 `chromatic` 半音数 + 12 × `octave-change` 换算实际音高
//!      （移调乐器按实际音高落谱；`<diatonic>` 只影响拼写，不参与 key 计算，仍进 `ignored_elements`）。
//! 5. ⛔ **完整 MusicXML 4.0 语义**：`key` / `clef` / `lyric` / `beam` / `slur` /
//!    `articulations` / 反复与跳转（`repeat` / `ending` / `segno` / `coda`）/
//!    其它装饰音语义（`mordent` / `turn` / `trill` 等）都不实现；每次出现的 `<divisions>` 都生效（T-FIX-2012513）。
//!    力度只支持常见 `<dynamics>` 记号与 `<sound dynamics>` 百分比；渐变
//!    （`crescendo` / `diminuendo`）、`<other-dynamics>` 的自由文本仍不实现，并逐次登记在
//!    [`MusicXmlScore::ignored_elements`](crate::musicxml::MusicXmlScore::ignored_elements)。
//! 6. ⛔ **`cue` 音符不区分**（按普通音符处理）。
//! 7. ⛔ **延音配对只认"恰好相接"的同一个 `part` 内、同 `(voice, staff, key)` 的音符**；
//!    跨声部、跨越缺口、`let-ring` 都不配对（不配对时如实落成两个音符，⛔ 不猜）。
//!
//! ## 不 panic 的承诺
//!
//! 任意字节输入只产生 `Ok` 或 [`MusicXmlError`](crate::musicxml::MusicXmlError)：**没有 `unwrap` / `expect` /
//! 索引切片越界 / 算术溢出**。tokenizer 的游标每轮至少前进 1 字节 ⇒ 不可能死循环；
//! 嵌套深度 > [`MAX_DEPTH`](crate::musicxml::MAX_DEPTH) 立即 `Err` ⇒ 内存不随恶意嵌套线性放大。
//!
//! ## 分配（MusicXML **不在**音频线程 ⇒ 零分配不适用，但必须有界）
//!
//! - 元素名与属性值是**借用输入文本的切片**（零分配）。
//! - 文本只为 `is_text_element` 列的 10 个叶子元素累积（其余元素的文本直接丢弃）。
//! - `ignored_elements` / `unsupported_elements` 只按**不同的元素名**增长 ⇒
//!   内存 ≤ O(输入长度)（每个新名字至少占输入里的 1 字节）。
//! - 音符、部件、tempo 记录都随输入线性增长，且每个音符只存定长字段。
//! - 错误路径才分配（`String` 里的原始文本）。
//!
//! ## 确定性 [ARCH-DET-001]
//!
//! 同一份字节 ⇒ **逐位相同**的结果：全部映射用 `BTreeMap`（⛔ 无 `HashMap`），
//! 音符按 `(start_tick, key, voice, staff, duration_ticks)` 稳定排序，
//! tempo 记录按 `(tick, mpqn, numerator, denominator_pow2)` 排序。
//! 本模块**不**生成 `EntityId`（`EntityId::new()` 是 ULID = 时间 + 随机 ⇒ 不可确定），
//! 也**不**构造 `yeban_model::MidiNote`；落到 `MidiExport` 需要的身份由集成者分配。

use std::collections::{BTreeMap, BTreeSet};

use crate::midi::{
    DEFAULT_PPQ, MidiAuxEventCounts, MidiAuxEventKind, MidiFormat, MidiTempo, ParsedMidi,
    ParsedNote,
};

/// 解析时使用的**默认力度**（无任何 `<dynamics>` / `<sound dynamics>` 时的初值）。
///
/// 常见 `<dynamics>` 记号按 [`dynamic_mark_velocity`] 映射；`<sound dynamics="…">`
/// 按最大力度的百分比映射（`100` ⇒ 127），见模块文档的白名单。
pub const DEFAULT_VELOCITY: u8 = 80;

/// 元素嵌套深度上限（超过 ⇒ [`MusicXmlError::DepthExceeded`]）。
///
/// 真实乐谱的深度约 10 层（`score-partwise/part/measure/note/notations/tied`）。
/// 上限的作用是让"恶意深嵌套"变成 `Err` 而不是 O(输入) 的栈增长。
pub const MAX_DEPTH: usize = 256;

/// 一个导入的音符（960 PPQ）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MusicXmlNote {
    /// MIDI 音高 0..=127。
    pub key: u8,
    /// MIDI 力度：随最近的 `<dynamics>` / `<sound dynamics>` 变化；默认 [`DEFAULT_VELOCITY`]。
    pub velocity: u8,
    /// 起始绝对 tick（960 PPQ）。
    pub start_tick: u64,
    /// 时值（tick，非零：零时值的音符不产生）。
    pub duration_ticks: u64,
    /// MusicXML 的 `<voice>` 文本（缺省 1）。
    pub voice: u16,
    /// MusicXML 的 `<staff>` 文本（缺省 1）。
    pub staff: u16,
}

impl MusicXmlNote {
    /// 结束 tick（`start_tick + duration_ticks`）。
    ///
    /// 用饱和加法：字段是 `pub` 的，调用方可以构造出会溢出的组合，
    /// 而本模块**不 panic** 的承诺不能被一个公开的加法函数打破。
    /// 解析器自己产出的音符总是满足 `start_tick + duration_ticks <= u64::MAX`。
    #[must_use]
    pub const fn end_tick(self) -> u64 {
        self.start_tick.saturating_add(self.duration_ticks)
    }

    /// 规范化排序键 `(start_tick, key, voice, staff, duration_ticks)`。
    #[must_use]
    pub const fn sort_key(self) -> (u64, u8, u16, u16, u64) {
        (
            self.start_tick,
            self.key,
            self.voice,
            self.staff,
            self.duration_ticks,
        )
    }
}

/// 一个 `<part>`（独立时间线）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlPart {
    /// `<part id="…">` 的属性值（缺失 ⇒ 空字符串）。
    pub id: String,
    /// `part-list/score-part[id]/part-name` 的文本（未登记 ⇒ 空字符串）。
    pub name: String,
    /// 该部件的音符，按 [`MusicXmlNote::sort_key`] 升序。
    pub notes: Vec<MusicXmlNote>,
}

/// 一次只读导入的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlScore {
    /// 文件声明的 `divisions`（每四分音符的单位数）；文件未声明时为 **1**。
    pub divisions: u32,
    /// 输出 tick 的时间分度，恒为 [`DEFAULT_PPQ`]（960）。
    pub ppq: u16,
    /// 速度/拍号记录，按 `(tick, mpqn, numerator, denominator_pow2)` 升序。
    ///
    /// 每个 tick 上**内容相同**的记录只保留一条（不凭空合成：一条记录要么只带
    /// `mpqn`、要么只带拍号，与 `parse_smf` 的 R5 口径一致）。
    pub tempos: Vec<MidiTempo>,
    /// 部件，按文件里 `<part>` 的出现顺序。
    pub parts: Vec<MusicXmlPart>,
    /// 白名单**之外**的元素名 ⇒ 出现次数（出现即容错跳过，只登记）。
    pub ignored_elements: BTreeMap<String, u64>,
    /// **已知但本 MVP 未实现**的元素名 ⇒ 出现次数
    /// （`key` / `clef`；不重复计入 `ignored_elements`）。另有 `unpitched-without-display-pitch`：无 display 音高的 unpitched 音符。
    pub unsupported_elements: BTreeMap<String, u64>,
}

impl MusicXmlScore {
    /// 全部部件的音符总数。
    #[must_use]
    pub fn note_count(&self) -> usize {
        self.parts.iter().map(|part| part.notes.len()).sum()
    }

    /// 全部音符的 `(最小 tick, 最大 tick)`；没有音符 ⇒ `None`。
    ///
    /// 两个端点都取 `start_tick` 与 `end_tick`。
    #[must_use]
    pub fn tick_range(&self) -> Option<(u64, u64)> {
        let mut range: Option<(u64, u64)> = None;
        for note in self.parts.iter().flat_map(|part| part.notes.iter()) {
            let start = note.start_tick;
            let end = note.end_tick();
            range = Some(match range {
                None => (start, end),
                Some((low, high)) => (low.min(start), high.max(end)),
            });
        }
        range
    }
}

/// T-FIX-2005996：把已解析的 [`MusicXmlScore`] 合成一份 [`ParsedMidi`]，
/// 供 [`crate::import::plan_midi_import`] 消费（`yeban-app` 的 CLI/GUI
/// 导入与 `yeban-mcp` 的 `yeban_import_musicxml` 共用同一份合成口径，
/// ⛔ 不在各 crate 里各写一份）。
///
/// 合成口径（与 `yeban-app` 的 `score_to_notes` 扁平化提取一致）：
/// - 全部音符 `track = 0`、`format = SingleTrack`，按
///   `(start_tick, channel, key, velocity)` 排序（`ParsedMidi`
///   的文档不变量）；`channel` 恒为 0（MusicXML 音符不带通道）；
/// - `ppq = score.ppq`（恒为 [`DEFAULT_PPQ`]），`scale_ticks`
///   因此是恒等映射；
/// - `tempos` 原样取 `score.tempos`（速度/拍号由规划层落进工程）；
/// - `aux_events` 按 `score.tempos` 计数（带 `mpqn` 的记一条
///   `Tempo`，带拍号的记一条 `TimeSignature`）—— 这样规划层的
///   丢失读数与采纳回退与 `parse_smf` 的口径一致；
/// - 其余事件类（歌词 / CC / 弯音 / 调号 / 轨名）MusicXML 解析层
///   不产出，恒为空 —— 不是"丢弃"，是"来源里没有"。
#[must_use]
pub fn score_to_parsed_midi(score: &MusicXmlScore) -> ParsedMidi {
    let mut notes: Vec<ParsedNote> = score
        .parts
        .iter()
        .flat_map(|part| part.notes.iter())
        .map(|note| ParsedNote {
            track: 0,
            channel: 0,
            key: note.key,
            velocity: note.velocity,
            start_tick: note.start_tick,
            end_tick: note.end_tick(),
        })
        .collect();
    notes.sort_by_key(|note| (note.start_tick, note.channel, note.key, note.velocity));
    let end_tick = notes.iter().map(|note| note.end_tick).max().unwrap_or(0);
    let mut aux_events = MidiAuxEventCounts::default();
    for record in &score.tempos {
        if record.microseconds_per_quarter.is_some() {
            aux_events.record(MidiAuxEventKind::Tempo);
        }
        if record.numerator.is_some() {
            aux_events.record(MidiAuxEventKind::TimeSignature);
        }
    }
    ParsedMidi {
        format: MidiFormat::SingleTrack,
        ppq: score.ppq,
        tracks: 1,
        aux_events,
        tempos: score.tempos.clone(),
        track_names: Vec::new(),
        copyrights: Vec::new(),
        texts: Vec::new(),
        instrument_names: Vec::new(),
        program_names: Vec::new(),
        markers: Vec::new(),
        end_tick,
        notes,
        lyrics: Vec::new(),
        non_utf8_lyrics: 0,
        empty_lyrics: 0,
        key_signatures: Vec::new(),
        pitch_bends: Vec::new(),
        control_changes: Vec::new(),
    }
}

/// 一条“被跳过元素”影响到的具体小节。
///
/// `part_id` / `part_name` 来自 `<part id="…">` 与 `part-list/score-part/part-name`；
/// `number` 优先取 `<measure number="…">` 的属性，缺省时用该 part 内的 1 起序号。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MusicXmlMeasureRef {
    /// `<part>` 的 `id` 属性（缺失 ⇒ 空字符串）。
    pub part_id: String,
    /// `part-list` 登记的名称（未登记 ⇒ 空字符串）。
    pub part_name: String,
    /// 小节号（`<measure number="…">`，缺省为 part 内序号）。
    pub number: String,
}

/// 一个被跳过的元素名、出现次数与影响小节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlSkippedElement {
    /// 元素名（不含命名空间前缀）。
    pub name: String,
    /// 出现次数（与 [`MusicXmlScore::ignored_elements`] /
    /// [`MusicXmlScore::unsupported_elements`] 的计数一致）。
    pub count: u64,
    /// 影响小节；空表 = 该元素出现在任何 `<measure>` 之外（全局/谱头）。
    pub measures: Vec<MusicXmlMeasureRef>,
}

/// 一次只读导入的**可展示回执**：这份谱跳过了什么、分别影响哪些小节。
///
/// 由 [`parse_musicxml_with_report`] 返回；[`parse_musicxml`] 保持原签名不变。
/// `ignored` 对应白名单之外的元素，`unsupported` 对应已知但本 MVP 未实现的元素
/// （`key` / `clef`）。另有 `unpitched-without-display-pitch`：无 display 音高的 unpitched 音符。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MusicXmlImportReport {
    /// 白名单之外、被容错跳过的元素。
    pub ignored: Vec<MusicXmlSkippedElement>,
    /// 已知但本 MVP 未实现的元素。
    pub unsupported: Vec<MusicXmlSkippedElement>,
}

impl MusicXmlImportReport {
    /// 是否没有任何跳过项。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ignored.is_empty() && self.unsupported.is_empty()
    }

    /// 被跳过的**元素名类数**（`ignored` + `unsupported`）。
    #[must_use]
    pub fn skipped_element_count(&self) -> usize {
        self.ignored.len() + self.unsupported.len()
    }

    /// 被跳过的**出现次数**总和。
    #[must_use]
    pub fn skipped_occurrences(&self) -> u64 {
        self.ignored
            .iter()
            .chain(self.unsupported.iter())
            .map(|element| element.count)
            .sum()
    }

    /// 面向用户的短句（GUI/CLI 回执用）：`跳过 2 类/3 次：print×1（P1 第2小节）；…`。
    ///
    /// 每个元素最多列 4 个影响位置，其余以 `等 N 处` 收尾；完整清单见 [`Self::detail`]。
    #[must_use]
    pub fn summary(&self) -> String {
        if self.is_empty() {
            return "未跳过任何元素".to_owned();
        }
        let mut parts = Vec::new();
        for element in self.ignored.iter() {
            parts.push(format_skipped(element, "忽略"));
        }
        for element in self.unsupported.iter() {
            parts.push(format_skipped(element, "未支持"));
        }
        format!(
            "跳过 {} 类/{} 次：{}",
            self.skipped_element_count(),
            self.skipped_occurrences(),
            parts.join("；")
        )
    }

    /// 完整明细（CLI 日志/回执字段用），不截断影响位置。
    #[must_use]
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        for element in self.ignored.iter() {
            parts.push(format_skipped_full(element, "ignored"));
        }
        for element in self.unsupported.iter() {
            parts.push(format_skipped_full(element, "unsupported"));
        }
        if parts.is_empty() {
            "skipped=none".to_owned()
        } else {
            parts.join("; ")
        }
    }
}

/// 把“元素名 ⇒ 次数”和“元素名 ⇒ 影响小节”合成按名字排序的回执条目。
fn collect_skipped(
    counts: &BTreeMap<String, u64>,
    sites: &BTreeMap<String, BTreeSet<MusicXmlMeasureRef>>,
) -> Vec<MusicXmlSkippedElement> {
    counts
        .iter()
        .map(|(name, count)| MusicXmlSkippedElement {
            name: name.clone(),
            count: *count,
            measures: sites
                .get(name)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default(),
        })
        .collect()
}

/// 一条跳过元素的短格式（最多 4 个位置）。
fn format_skipped(element: &MusicXmlSkippedElement, kind: &str) -> String {
    let mut places: Vec<String> = element.measures.iter().map(format_measure).collect();
    places.dedup();
    let total = places.len();
    let scope = if total == 0 {
        "全局".to_owned()
    } else if total > 4 {
        format!("{} 等 {total} 处", places[..4].join("、"))
    } else {
        places.join("、")
    };
    format!("{kind} {}×{}（{scope}）", element.name, element.count)
}

/// 一条跳过元素的完整格式。
fn format_skipped_full(element: &MusicXmlSkippedElement, kind: &str) -> String {
    let places = if element.measures.is_empty() {
        "全局".to_owned()
    } else {
        element
            .measures
            .iter()
            .map(format_measure)
            .collect::<Vec<_>>()
            .join("、")
    };
    format!("{kind} {}×{}（{places}）", element.name, element.count)
}

/// `P1/Piano 第2小节`；名称缺失时只写 id。
fn format_measure(measure: &MusicXmlMeasureRef) -> String {
    if measure.part_name.is_empty() {
        format!("{} 第{}小节", measure.part_id, measure.number)
    } else {
        format!(
            "{}/{} 第{}小节",
            measure.part_id, measure.part_name, measure.number
        )
    }
}

/// 只读导入失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicXmlError {
    /// 输入不是合法 UTF-8（`.mxl` 这类 ZIP 字节走这里）。
    InvalidUtf8 {
        /// 第一个非法字节的偏移。
        offset: usize,
    },
    /// 输入里没有任何元素。
    Empty,
    /// 根元素不是 `score-partwise`（本 MVP 只支持 partwise）。
    UnsupportedRoot {
        /// 实际看到的根元素名。
        root: String,
    },
    /// 结构非法（未闭合的注释/声明/标签、标签不配对等）。
    Malformed {
        /// 出问题的字节偏移。
        offset: usize,
        /// 一句话说明。
        detail: &'static str,
    },
    /// 元素嵌套超过 [`MAX_DEPTH`]。
    DepthExceeded {
        /// 出问题的字节偏移。
        offset: usize,
    },
    /// 文本里出现未知实体引用。
    UnknownEntity {
        /// 实体名（不含 `&` 与 `;`）。
        name: String,
    },
    /// 某个叶子元素的文本不是期望的数字。
    InvalidNumber {
        /// 元素名。
        element: &'static str,
        /// 原始文本。
        text: String,
    },
    /// `divisions` 为 0（XSD 的 `positive-divisions` 要求 > 0）。
    DivisionsNotPositive,
    /// `<alter>` 不是整数半音（本 MVP 不支持微分音）。
    UnsupportedAlter {
        /// 原始文本。
        text: String,
    },
    /// `<beat-type>` 不是 2 的幂（无法表达为 `denominator_pow2`）。
    UnsupportedBeatType {
        /// 原始值。
        value: u32,
    },
    /// `<sound tempo="…">` 不是正的有限数。
    InvalidTempo {
        /// 原始文本。
        text: String,
    },
    /// 音高不在 0..=127。
    PitchOutOfRange {
        /// 音级字母。
        step: char,
        /// 半音偏移。
        alter: i32,
        /// 八度。
        octave: i32,
    },
    /// `<note>` 出现在任何 `<part>` 之外。
    NoteOutsidePart,
    /// `backup` 回退超过当前位置。
    BackupUnderflow {
        /// 回退前的 tick。
        tick: u64,
        /// 回退量（tick）。
        amount: u64,
    },
    /// tick 加法溢出 `u64`。
    TickOverflow,
}

impl core::fmt::Display for MusicXmlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidUtf8 { offset } => write!(f, "偏移 {offset} 处不是合法 UTF-8"),
            Self::Empty => f.write_str("输入里没有任何元素"),
            Self::UnsupportedRoot { root } => {
                write!(f, "根元素不是 score-partwise: {root}")
            }
            Self::Malformed { offset, detail } => write!(f, "偏移 {offset} 处结构非法: {detail}"),
            Self::DepthExceeded { offset } => {
                write!(f, "偏移 {offset} 处的嵌套深度超过 {MAX_DEPTH}")
            }
            Self::UnknownEntity { name } => write!(f, "未知实体引用: &{name};"),
            Self::InvalidNumber { element, text } => {
                write!(f, "<{element}> 不是数字: {text}")
            }
            Self::DivisionsNotPositive => f.write_str("<divisions> 必须 > 0"),
            Self::UnsupportedAlter { text } => write!(f, "<alter> 不是整数半音: {text}"),
            Self::UnsupportedBeatType { value } => {
                write!(f, "<beat-type> 不是 2 的幂: {value}")
            }
            Self::InvalidTempo { text } => write!(f, "<sound tempo> 非法: {text}"),
            Self::PitchOutOfRange {
                step,
                alter,
                octave,
            } => write!(f, "音高越界: step={step} alter={alter} octave={octave}"),
            Self::NoteOutsidePart => f.write_str("<note> 出现在 <part> 之外"),
            Self::BackupUnderflow { tick, amount } => {
                write!(f, "<backup> 在 tick {tick} 回退 {amount}（越界）")
            }
            Self::TickOverflow => f.write_str("tick 加法溢出 u64"),
        }
    }
}

impl std::error::Error for MusicXmlError {}

/// 解析 `.musicxml` 字节（**只读**，见模块文档的白名单与未实现清单）。
///
/// # Errors
///
/// 见 [`MusicXmlError`]。任意字节输入都**不**会 panic。
pub fn parse_musicxml(bytes: &[u8]) -> Result<MusicXmlScore, MusicXmlError> {
    parse_musicxml_with_report(bytes).map(|(score, _report)| score)
}

/// 解析 `.musicxml` 字节，并一并返回**导入回执**（跳过元素 + 影响小节）。
///
/// 与 [`parse_musicxml`] 共用同一个解析器与同一份计数；只是不丢弃“跳过位置”。
///
/// # Errors
///
/// 见 [`MusicXmlError`]。任意字节输入都**不**会 panic。
pub fn parse_musicxml_with_report(
    bytes: &[u8],
) -> Result<(MusicXmlScore, MusicXmlImportReport), MusicXmlError> {
    let text = core::str::from_utf8(bytes).map_err(|error| MusicXmlError::InvalidUtf8 {
        offset: error.valid_up_to(),
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Parser::new(text).run()
}

// ---------------------------------------------------------------------------
// 内部实现
// ---------------------------------------------------------------------------

/// XML 的一次词法事件。
enum Event<'a> {
    /// 起始标签（`empty = true` 表示 `<x/>`）。
    Start {
        /// 元素名。
        name: &'a str,
        /// 名字之后的原始属性文本（用 [`attr_value`] 取值，不预先分配）。
        attrs: &'a str,
        /// 自闭合标签。
        empty: bool,
    },
    /// 结束标签。
    End {
        /// 元素名。
        name: &'a str,
    },
    /// 元素之间的文本。
    Text(&'a str),
    /// `<![CDATA[…]]>` 正文 —— **不得**做实体展开（CDATA 的本意就是原样文本；
    /// 与 [`Event::Text`] 分开，`R&D` 里的 `&` 不是实体引用，M1-D8）。
    Cdata(&'a str),
}

/// 极简 pull tokenizer：一个游标 + 逐字符扫描，零正则、零依赖。
struct Tokenizer<'a> {
    /// 已核验为 UTF-8 的输入文本。
    text: &'a str,
    /// 下一个待扫描的字节偏移。
    pos: usize,
}

impl<'a> Tokenizer<'a> {
    const fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    /// 取下一个事件；EOF ⇒ `None`。
    ///
    /// 不变式：每次调用要么返回事件，要么把 `pos` 推到 `text.len()` ⇒ 不会死循环。
    fn next(&mut self) -> Result<Option<Event<'a>>, MusicXmlError> {
        let bytes = self.text.as_bytes();
        while self.pos < bytes.len() {
            let rest = &self.text[self.pos..];
            if rest.starts_with("<!--") {
                let end = rest
                    .find("-->")
                    .ok_or_else(|| self.malformed("注释未闭合"))?;
                self.pos += end + 3;
                continue;
            }
            if rest.starts_with("<?") {
                let end = rest
                    .find("?>")
                    .ok_or_else(|| self.malformed("处理指令未闭合"))?;
                self.pos += end + 2;
                continue;
            }
            if rest.starts_with("<![CDATA[") {
                let end = rest
                    .find("]]>")
                    .ok_or_else(|| self.malformed("CDATA 未闭合"))?;
                let body = &rest[9..end];
                self.pos += end + 3;
                return Ok(Some(Event::Cdata(body)));
            }
            if rest.starts_with("<!") {
                // 声明（`<!DOCTYPE …>`，可能带 `[ … ]` 内部子集）。**不联网取 DTD**，只跳过。
                let raw = rest.as_bytes();
                let mut depth = 0usize;
                let mut index = 2usize;
                let mut found = false;
                while index < raw.len() {
                    match raw[index] {
                        b'[' => depth += 1,
                        b']' => depth = depth.saturating_sub(1),
                        b'>' if depth == 0 => {
                            found = true;
                            break;
                        }
                        _ => {}
                    }
                    index += 1;
                }
                if !found {
                    return Err(self.malformed("声明未闭合"));
                }
                self.pos += index + 1;
                continue;
            }
            if rest.starts_with("</") {
                let end = rest
                    .find('>')
                    .ok_or_else(|| self.malformed("结束标签未闭合"))?;
                let name = rest[2..end].trim();
                self.pos += end + 1;
                return Ok(Some(Event::End { name }));
            }
            if rest.starts_with('<') {
                let raw = rest.as_bytes();
                let mut index = 1usize;
                let mut quote = 0u8;
                let mut found = false;
                while index < raw.len() {
                    let byte = raw[index];
                    if quote != 0 {
                        if byte == quote {
                            quote = 0;
                        }
                    } else if byte == b'"' || byte == b'\'' {
                        quote = byte;
                    } else if byte == b'>' {
                        found = true;
                        break;
                    }
                    index += 1;
                }
                if !found {
                    return Err(self.malformed("起始标签未闭合"));
                }
                let body = &rest[1..index];
                let trimmed = body.trim_end();
                let empty = trimmed.ends_with('/');
                let body = if empty {
                    trimmed.trim_end_matches('/').trim_end()
                } else {
                    body
                };
                let name_end = body
                    .find(|character: char| character.is_ascii_whitespace() || character == '/')
                    .unwrap_or(body.len());
                let name = &body[..name_end];
                let attrs = &body[name_end..];
                self.pos += index + 1;
                return Ok(Some(Event::Start { name, attrs, empty }));
            }
            // 文本段：到下一个 `<` 为止（`rest` 不以 `<` 开头 ⇒ `end >= 1`）。
            let end = rest.find('<').unwrap_or(rest.len());
            let chunk = &rest[..end];
            self.pos += end;
            if !chunk.trim().is_empty() {
                return Ok(Some(Event::Text(chunk)));
            }
        }
        Ok(None)
    }

    /// 当前位置的错误。
    fn malformed(&self, detail: &'static str) -> MusicXmlError {
        MusicXmlError::Malformed {
            offset: self.pos,
            detail,
        }
    }
}

/// 从原始属性文本里取一个属性的值（`"` 或 `'` 引号都认）。
///
/// 零分配：返回的是 `attrs` 的切片。
fn attr_value<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && !is_name_byte(bytes[index]) {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && is_name_byte(bytes[index]) {
            index += 1;
        }
        let name = &attrs[start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
                let quote = bytes[index];
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                let value = &attrs[value_start..index];
                if name == key {
                    return Some(value);
                }
                if index < bytes.len() {
                    index += 1;
                }
                continue;
            }
        }
        if name == key {
            return None;
        }
        if index == start {
            index += 1;
        }
    }
    None
}

/// XML 名字字符（ASCII 足够覆盖 MusicXML；`:` 留给命名空间前缀）。
const fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.' || byte == b':'
}

/// 解析中的 `<note>` 累加器。
#[derive(Clone, Copy, Debug)]
struct NoteBuilder {
    start_tick: u64,
    chord: bool,
    grace: bool,
    duration: u64,
    voice: u16,
    staff: u16,
    step: Option<u8>,
    alter: i32,
    octave: Option<i32>,
    /// T-FIX-2012513：`<unpitched>` 音符（display 音高进 `step` / `octave`；
    /// 无 display 音高时收尾记 `unpitched-without-display-pitch`）。
    unpitched: bool,
    tie_seen: bool,
    tie_stop: bool,
    tied_stop: bool,
}

impl NoteBuilder {
    const fn new(start_tick: u64) -> Self {
        Self {
            start_tick,
            chord: false,
            grace: false,
            duration: 0,
            voice: 1,
            staff: 1,
            step: None,
            alter: 0,
            octave: None,
            unpitched: false,
            tie_seen: false,
            tie_stop: false,
            tied_stop: false,
        }
    }

    /// 音高（`step` 与 `octave` 都在才有）。
    const fn pitch(&self) -> Option<(u8, i32, i32)> {
        match (self.step, self.octave) {
            (Some(step), Some(octave)) => Some((step, self.alter, octave)),
            _ => None,
        }
    }

    /// `true` = 这个音符是延音的**收尾**（`<tie>` 优先；没有 `<tie>` 才看
    /// `<notations>/<tied>`）。
    ///
    /// 只登记"收尾"就够：配对的方向是"收尾去找前驱"，因此起点侧不需要状态。
    const fn is_tie_stop(&self) -> bool {
        if self.tie_seen {
            self.tie_stop
        } else {
            self.tied_stop
        }
    }
}

/// 解析器状态机。
struct Parser<'a> {
    tokenizer: Tokenizer<'a>,
    stack: Vec<&'a str>,
    pending: String,
    divisions: u32,
    root_seen: bool,
    tempos: Vec<MidiTempo>,
    parts: Vec<MusicXmlPart>,
    part_names: BTreeMap<String, String>,
    current_score_part: Option<String>,
    in_score_part: bool,
    in_part: bool,
    cursor: u64,
    last_note_start: u64,
    note: Option<NoteBuilder>,
    in_backup: bool,
    backup_duration: u64,
    /// 当前 `<forward>` 内（`</forward>` 时把累积的时值推进 cursor）。
    in_forward: bool,
    /// 当前 `<forward>` 内累积的 `<duration>`（`divisions` 单位）。
    forward_duration: u64,
    /// 当前 `<transpose>` 内。
    in_transpose: bool,
    /// 当前 `<transpose>` 内的 `<chromatic>`（半音数）；缺失 ⇒ `None`。
    transpose_chromatic: Option<i32>,
    /// 当前 `<transpose>` 内的 `<octave-change>`（八度数）；缺失 ⇒ `None`。
    transpose_octave_change: Option<i32>,
    /// 当前 `<part>` 的移调量（半音数；`<transpose>` 每次出现都重算）。
    transpose_semitones: i32,
    beats: Option<u8>,
    beat_type: Option<u32>,
    in_dynamics: bool,
    current_velocity: u8,
    ignored: BTreeMap<String, u64>,
    unsupported: BTreeMap<String, u64>,
    /// 当前 `<part>` 的 id / 名称（用于把跳过位置记到具体小节）。
    current_part_id: String,
    current_part_name: String,
    /// 当前 part 内的小节序号（`<measure>` 缺 `number` 时用它）。
    measure_seq: u32,
    /// 当前打开的 `<measure>`；`None` = 不在小节内（谱头/全局元素）。
    current_measure: Option<MusicXmlMeasureRef>,
    /// 元素名 ⇒ 影响小节（去重、有序）。
    ignored_sites: BTreeMap<String, BTreeSet<MusicXmlMeasureRef>>,
    unsupported_sites: BTreeMap<String, BTreeSet<MusicXmlMeasureRef>>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            tokenizer: Tokenizer::new(text),
            stack: Vec::new(),
            pending: String::new(),
            divisions: 1,
            root_seen: false,
            tempos: Vec::new(),
            parts: Vec::new(),
            part_names: BTreeMap::new(),
            current_score_part: None,
            in_score_part: false,
            in_part: false,
            cursor: 0,
            last_note_start: 0,
            note: None,
            in_backup: false,
            backup_duration: 0,
            in_forward: false,
            forward_duration: 0,
            in_transpose: false,
            transpose_chromatic: None,
            transpose_octave_change: None,
            transpose_semitones: 0,
            beats: None,
            beat_type: None,
            in_dynamics: false,
            current_velocity: DEFAULT_VELOCITY,
            ignored: BTreeMap::new(),
            unsupported: BTreeMap::new(),
            current_part_id: String::new(),
            current_part_name: String::new(),
            measure_seq: 0,
            current_measure: None,
            ignored_sites: BTreeMap::new(),
            unsupported_sites: BTreeMap::new(),
        }
    }

    fn run(mut self) -> Result<(MusicXmlScore, MusicXmlImportReport), MusicXmlError> {
        let mut saw_element = false;
        while let Some(event) = self.tokenizer.next()? {
            match event {
                Event::Text(raw) => {
                    let wanted = self.stack.last().is_some_and(|top| is_text_element(top));
                    if wanted {
                        self.push_text(raw)?;
                    }
                }
                Event::Cdata(raw) => {
                    // CDATA 正文原样进 pending，不做实体展开（见 `Event::Cdata`）。
                    let wanted = self.stack.last().is_some_and(|top| is_text_element(top));
                    if wanted {
                        self.pending.push_str(raw);
                    }
                }
                Event::Start { name, attrs, empty } => {
                    saw_element = true;
                    if !self.root_seen {
                        self.root_seen = true;
                        if name != "score-partwise" {
                            return Err(MusicXmlError::UnsupportedRoot {
                                root: name.to_owned(),
                            });
                        }
                    }
                    if !empty {
                        if self.stack.len() >= MAX_DEPTH {
                            return Err(MusicXmlError::DepthExceeded {
                                offset: self.tokenizer.pos,
                            });
                        }
                        self.stack.push(name);
                    }
                    self.pending.clear();
                    self.on_start(name, attrs)?;
                    if empty {
                        self.on_end(name)?;
                    }
                }
                Event::End { name } => {
                    match self.stack.pop() {
                        Some(open) if open == name => {}
                        _ => {
                            return Err(MusicXmlError::Malformed {
                                offset: self.tokenizer.pos,
                                detail: "结束标签与起始标签不配对",
                            });
                        }
                    }
                    self.on_end(name)?;
                    self.pending.clear();
                }
            }
        }
        if !self.stack.is_empty() {
            return Err(MusicXmlError::Malformed {
                offset: self.tokenizer.text.len(),
                detail: "标签未闭合",
            });
        }
        if !saw_element {
            return Err(MusicXmlError::Empty);
        }
        for part in &mut self.parts {
            part.notes.sort_by_key(|note| note.sort_key());
        }
        self.tempos.sort_by_key(|tempo| {
            (
                tempo.tick,
                tempo.microseconds_per_quarter,
                tempo.numerator,
                tempo.denominator_pow2,
            )
        });
        let report = MusicXmlImportReport {
            ignored: collect_skipped(&self.ignored, &self.ignored_sites),
            unsupported: collect_skipped(&self.unsupported, &self.unsupported_sites),
        };
        Ok((
            MusicXmlScore {
                divisions: self.divisions,
                ppq: DEFAULT_PPQ,
                tempos: self.tempos,
                parts: self.parts,
                ignored_elements: self.ignored,
                unsupported_elements: self.unsupported,
            },
            report,
        ))
    }

    /// 起始标签（或自闭合标签）的语义。
    fn on_start(&mut self, name: &str, attrs: &str) -> Result<(), MusicXmlError> {
        match name {
            "part" => {
                self.in_part = true;
                let id = attr_value(attrs, "id").unwrap_or_default().to_owned();
                let part_name = self.part_names.get(&id).cloned().unwrap_or_default();
                self.parts.push(MusicXmlPart {
                    id: id.clone(),
                    name: part_name.clone(),
                    notes: Vec::new(),
                });
                self.current_part_id = id;
                self.current_part_name = part_name;
                self.measure_seq = 0;
                self.current_measure = None;
                self.cursor = 0;
                self.last_note_start = 0;
                self.in_dynamics = false;
                self.current_velocity = DEFAULT_VELOCITY;
                // T-FIX-2012322：移调量逐 part 独立；`<forward>` / `<transpose>`
                // 的进行中状态不跨 part。
                self.in_forward = false;
                self.forward_duration = 0;
                self.in_transpose = false;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
                self.transpose_semitones = 0;
            }
            "measure" => {
                self.measure_seq = self.measure_seq.saturating_add(1);
                let number = attr_value(attrs, "number")
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| self.measure_seq.to_string());
                self.current_measure = Some(MusicXmlMeasureRef {
                    part_id: self.current_part_id.clone(),
                    part_name: self.current_part_name.clone(),
                    number,
                });
            }
            "score-part" => {
                self.in_score_part = true;
                self.current_score_part = attr_value(attrs, "id").map(ToOwned::to_owned);
            }
            "note" => {
                self.note = Some(NoteBuilder::new(self.cursor));
            }
            "chord" => {
                let head = self.last_note_start;
                if let Some(note) = self.note.as_mut() {
                    note.chord = true;
                    note.start_tick = head;
                }
            }
            "grace" => {
                if let Some(note) = self.note.as_mut() {
                    note.grace = true;
                }
            }
            "unpitched" => {
                if let Some(note) = self.note.as_mut() {
                    note.unpitched = true;
                }
            }
            "forward" => {
                self.in_forward = true;
                self.forward_duration = 0;
            }
            "transpose" => {
                self.in_transpose = true;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
            }
            "backup" => {
                self.in_backup = true;
                self.backup_duration = 0;
            }
            "time" => {
                self.beats = None;
                self.beat_type = None;
            }
            "tie" => {
                if let Some(note) = self.note.as_mut() {
                    note.tie_seen = true;
                    // `continue` = 中间的音符：既收上一个延音，又开启下一个。
                    if let Some("stop" | "continue") = attr_value(attrs, "type") {
                        note.tie_stop = true;
                    }
                }
            }
            "tied" => {
                if let Some(note) = self.note.as_mut()
                    && let Some("stop" | "continue") = attr_value(attrs, "type")
                {
                    note.tied_stop = true;
                }
            }
            "dynamics" => {
                self.in_dynamics = true;
            }
            "sound" => {
                if let Some(text) = attr_value(attrs, "tempo") {
                    let bpm =
                        text.trim()
                            .parse::<f64>()
                            .map_err(|_| MusicXmlError::InvalidTempo {
                                text: text.to_owned(),
                            })?;
                    if !bpm.is_finite() || bpm <= 0.0 {
                        return Err(MusicXmlError::InvalidTempo {
                            text: text.to_owned(),
                        });
                    }
                    let mpqn = (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32;
                    self.push_tempo(MidiTempo {
                        tick: self.cursor,
                        microseconds_per_quarter: Some(mpqn),
                        numerator: None,
                        denominator_pow2: None,
                    });
                }
                if let Some(text) = attr_value(attrs, "dynamics") {
                    self.current_velocity = parse_sound_dynamics(text)?;
                }
            }
            name if self.in_dynamics => {
                if let Some(velocity) = dynamic_mark_velocity(name) {
                    self.current_velocity = velocity;
                }
            }
            _ => {}
        }
        if is_unsupported_element(name) {
            self.count_unsupported(name);
        } else if !is_whitelisted(name) {
            self.count_ignored(name);
        }
        Ok(())
    }

    /// 结束标签的语义（文本已经攒在 `pending` 里）。
    fn on_end(&mut self, name: &str) -> Result<(), MusicXmlError> {
        match name {
            "measure" => self.current_measure = None,
            "part" => {
                self.in_part = false;
                self.current_part_id.clear();
                self.current_part_name.clear();
                self.measure_seq = 0;
                self.current_measure = None;
            }
            "divisions" => {
                let value = self.parse_u32("divisions")?;
                if value == 0 {
                    return Err(MusicXmlError::DivisionsNotPositive);
                }
                // T-FIX-2012513：每次出现的 `<divisions>` 都生效（后一次覆盖前一次），
                // 含换 `<part>` 后的第一处；⛔ 不再只认第一次。
                self.divisions = value;
            }
            "note" => self.finish_note()?,
            "dynamics" => self.in_dynamics = false,
            "backup" => {
                let amount = ticks_from_units(self.backup_duration, self.divisions)?;
                if self.cursor < amount {
                    return Err(MusicXmlError::BackupUnderflow {
                        tick: self.cursor,
                        amount,
                    });
                }
                self.cursor -= amount;
                self.in_backup = false;
                self.backup_duration = 0;
            }
            "forward" => {
                // T-FIX-2012322：`forward` 推进 cursor（与 `backup` 对称）；
                // 空 `<forward/>` 与 `<duration>0</duration>` 不移动。
                let amount = ticks_from_units(self.forward_duration, self.divisions)?;
                self.cursor = tick_add(self.cursor, amount)?;
                self.in_forward = false;
                self.forward_duration = 0;
            }
            "chromatic" => {
                if self.in_transpose {
                    let value = self.parse_i32("chromatic")?;
                    self.transpose_chromatic = Some(value);
                }
            }
            "octave-change" => {
                if self.in_transpose {
                    let value = self.parse_i32("octave-change")?;
                    self.transpose_octave_change = Some(value);
                }
            }
            "transpose" => {
                // T-FIX-2012322：移调量 = chromatic 半音数 + 12 × octave-change；
                // 两者皆缺 ⇒ 元素无信息，保持原值不变。
                if let Some(chromatic) = self.transpose_chromatic {
                    let octave_change = self.transpose_octave_change.unwrap_or(0);
                    self.transpose_semitones =
                        chromatic.saturating_add(octave_change.saturating_mul(12));
                } else if let Some(octave_change) = self.transpose_octave_change {
                    self.transpose_semitones = octave_change.saturating_mul(12);
                }
                self.in_transpose = false;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
            }
            "duration" => {
                let value = self.parse_u64("duration")?;
                if self.in_backup {
                    self.backup_duration = value;
                } else if self.in_forward {
                    self.forward_duration = value;
                } else if let Some(note) = self.note.as_mut() {
                    note.duration = value;
                }
            }
            "step" => {
                let text = self.pending.trim();
                let step = match text.chars().next() {
                    Some(character) => {
                        step_index(character).ok_or(MusicXmlError::InvalidNumber {
                            element: "step",
                            text: text.to_owned(),
                        })?
                    }
                    None => {
                        return Err(MusicXmlError::InvalidNumber {
                            element: "step",
                            text: String::new(),
                        });
                    }
                };
                if let Some(note) = self.note.as_mut() {
                    note.step = Some(step);
                }
            }
            // T-FIX-2012513：`<unpitched>` 的 display 音高与 `<pitch>` 的音高走同一字段。
            "display-step" => {
                let text = self.pending.trim();
                let step = match text.chars().next() {
                    Some(character) => {
                        step_index(character).ok_or(MusicXmlError::InvalidNumber {
                            element: "display-step",
                            text: text.to_owned(),
                        })?
                    }
                    None => {
                        return Err(MusicXmlError::InvalidNumber {
                            element: "display-step",
                            text: String::new(),
                        });
                    }
                };
                if let Some(note) = self.note.as_mut() {
                    note.step = Some(step);
                }
            }
            "alter" => {
                let text = self.pending.trim().to_owned();
                let alter = text
                    .parse::<f64>()
                    .map_err(|_| MusicXmlError::InvalidNumber {
                        element: "alter",
                        text: text.clone(),
                    })?;
                if !alter.is_finite() || alter.fract() != 0.0 {
                    return Err(MusicXmlError::UnsupportedAlter { text });
                }
                if let Some(note) = self.note.as_mut() {
                    note.alter = alter as i32;
                }
            }
            "octave" => {
                let text = self.pending.trim().to_owned();
                let octave = text
                    .parse::<i32>()
                    .map_err(|_| MusicXmlError::InvalidNumber {
                        element: "octave",
                        text: text.clone(),
                    })?;
                if let Some(note) = self.note.as_mut() {
                    note.octave = Some(octave);
                }
            }
            // T-FIX-2012513：见 `display-step`。
            "display-octave" => {
                let text = self.pending.trim().to_owned();
                let octave = text
                    .parse::<i32>()
                    .map_err(|_| MusicXmlError::InvalidNumber {
                        element: "display-octave",
                        text: text.clone(),
                    })?;
                if let Some(note) = self.note.as_mut() {
                    note.octave = Some(octave);
                }
            }
            "voice" => {
                let voice = self.parse_u16("voice")?;
                if let Some(note) = self.note.as_mut() {
                    note.voice = voice;
                }
            }
            "staff" => {
                let staff = self.parse_u16("staff")?;
                if let Some(note) = self.note.as_mut() {
                    note.staff = staff;
                }
            }
            "beats" => self.beats = Some(self.parse_u8("beats")?),
            "beat-type" => self.beat_type = Some(self.parse_u32("beat-type")?),
            "time" => {
                if let (Some(beats), Some(beat_type)) = (self.beats, self.beat_type) {
                    if beat_type == 0 || !beat_type.is_power_of_two() {
                        return Err(MusicXmlError::UnsupportedBeatType { value: beat_type });
                    }
                    self.push_tempo(MidiTempo {
                        tick: self.cursor,
                        microseconds_per_quarter: None,
                        numerator: Some(beats),
                        denominator_pow2: Some(beat_type.trailing_zeros() as u8),
                    });
                }
                self.beats = None;
                self.beat_type = None;
            }
            "score-part" => {
                self.in_score_part = false;
                self.current_score_part = None;
            }
            "part-name" => {
                // `<part-name>` 允许出现在两处：`part-list/score-part` 里（声明名字）
                // 与 MusicXML 4.0 的 `<part>` 里（就地命名）。
                let text = self.pending.trim().to_owned();
                if self.in_score_part {
                    if let Some(id) = self.current_score_part.clone() {
                        self.part_names.insert(id, text);
                    }
                } else if self.in_part
                    && let Some(part) = self.parts.last_mut()
                {
                    self.current_part_name = text.clone();
                    part.name = text;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 收尾一个 `<note>`。
    fn finish_note(&mut self) -> Result<(), MusicXmlError> {
        let note = some_or_return!(self.note.take(), Ok(()));
        // T-FIX-2012322：`grace` 发声 —— 落在自身 `start_tick`，时值恒为 1 tick
        // （不取写时值：写时值不可信，`u64::MAX` 也不得报 `TickOverflow`；
        // 也不推进 cursor：装饰音不占时值）。
        let duration = if note.grace {
            1
        } else {
            ticks_from_units(note.duration, self.divisions)?
        };
        // M1-D8：零时值音符不产生（见 `MusicXmlNote.duration_ticks` 的文档）——
        // 不进 `notes`，也不移动光标、不更新 `last_note_start`；零时值休止符
        // 同样不推进（推进 0 本就是无操作）。
        if duration == 0 {
            return Ok(());
        }
        let Some((step, alter, octave)) = note.pitch() else {
            // `<rest>` 或无 display 音高的 `<unpitched>`：不发声，但按 duration 推进 cursor。
            // 后者以 `unpitched-without-display-pitch` 计数，⛔ 不静默丢弃
            // （⛔ 不猜音高：没有 display-step/display-octave 就没有可落地的音高）。
            if note.unpitched {
                self.count_unsupported("unpitched-without-display-pitch");
            }
            if !note.chord && !note.grace {
                self.cursor = tick_add(self.cursor, duration)?;
            }
            return Ok(());
        };
        let key = apply_transpose(step, alter, octave, self.transpose_semitones)?;
        let tie_stop = note.is_tie_stop();
        let part = self
            .parts
            .last_mut()
            .ok_or(MusicXmlError::NoteOutsidePart)?;
        let end = tick_add(note.start_tick, duration)?;
        let mut merged = false;
        if tie_stop
            && let Some(existing) = part.notes.iter_mut().rev().find(|existing| {
                existing.key == key
                    && existing.voice == note.voice
                    && existing.staff == note.staff
                    && existing.end_tick() == note.start_tick
            })
        {
            existing.duration_ticks = end - existing.start_tick;
            merged = true;
        }
        if !merged {
            part.notes.push(MusicXmlNote {
                key,
                velocity: self.current_velocity,
                start_tick: note.start_tick,
                duration_ticks: duration,
                voice: note.voice,
                staff: note.staff,
            });
        }
        self.last_note_start = note.start_tick;
        if note.chord {
            self.cursor = self.cursor.max(end);
        } else if !note.grace {
            self.cursor = end;
        }
        Ok(())
    }

    /// 文本段的实体展开（只对白名单叶子元素调用）。
    fn push_text(&mut self, raw: &str) -> Result<(), MusicXmlError> {
        let mut rest = raw;
        while let Some(index) = rest.find('&') {
            self.pending.push_str(&rest[..index]);
            let tail = &rest[index..];
            let semi = tail.find(';').ok_or(MusicXmlError::Malformed {
                offset: self.tokenizer.pos,
                detail: "实体引用未闭合",
            })?;
            let entity = &tail[1..semi];
            match entity {
                "amp" => self.pending.push('&'),
                "lt" => self.pending.push('<'),
                "gt" => self.pending.push('>'),
                "quot" => self.pending.push('"'),
                "apos" => self.pending.push('\''),
                _ => {
                    let code = entity.strip_prefix('#').and_then(|digits| {
                        match digits.strip_prefix(['x', 'X']) {
                            Some(hex) => u32::from_str_radix(hex, 16).ok(),
                            None => digits.parse::<u32>().ok(),
                        }
                    });
                    match code.and_then(char::from_u32) {
                        Some(character) => self.pending.push(character),
                        None => {
                            return Err(MusicXmlError::UnknownEntity {
                                name: entity.to_owned(),
                            });
                        }
                    }
                }
            }
            rest = &tail[semi + 1..];
        }
        self.pending.push_str(rest);
        Ok(())
    }

    /// 登记一个白名单之外的元素，并记下它影响的小节。
    fn count_ignored(&mut self, name: &str) {
        *self.ignored.entry(name.to_owned()).or_insert(0) += 1;
        if let Some(measure) = self.current_measure.clone() {
            self.ignored_sites
                .entry(name.to_owned())
                .or_default()
                .insert(measure);
        }
    }

    /// 登记一个"已知但未实现"的元素，并记下它影响的小节。
    fn count_unsupported(&mut self, name: &str) {
        *self.unsupported.entry(name.to_owned()).or_insert(0) += 1;
        if let Some(measure) = self.current_measure.clone() {
            self.unsupported_sites
                .entry(name.to_owned())
                .or_default()
                .insert(measure);
        }
    }

    /// 同一 tick 上内容相同的记录只保留一条。
    fn push_tempo(&mut self, record: MidiTempo) {
        if !self.tempos.contains(&record) {
            self.tempos.push(record);
        }
    }

    fn parse_u64(&self, element: &'static str) -> Result<u64, MusicXmlError> {
        self.pending
            .trim()
            .parse::<u64>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: self.pending.trim().to_owned(),
            })
    }

    fn parse_i32(&self, element: &'static str) -> Result<i32, MusicXmlError> {
        self.pending
            .trim()
            .parse::<i32>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: self.pending.trim().to_owned(),
            })
    }

    fn parse_u32(&self, element: &'static str) -> Result<u32, MusicXmlError> {
        self.pending
            .trim()
            .parse::<u32>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: self.pending.trim().to_owned(),
            })
    }

    fn parse_u16(&self, element: &'static str) -> Result<u16, MusicXmlError> {
        self.pending
            .trim()
            .parse::<u16>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: self.pending.trim().to_owned(),
            })
    }

    fn parse_u8(&self, element: &'static str) -> Result<u8, MusicXmlError> {
        self.pending
            .trim()
            .parse::<u8>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: self.pending.trim().to_owned(),
            })
    }
}

/// 需要读取文本的元素（其余元素的文本被丢弃，零分配）。
fn is_text_element(name: &str) -> bool {
    matches!(
        name,
        "step"
            | "alter"
            | "octave"
            | "display-step"
            | "display-octave"
            | "duration"
            | "voice"
            | "staff"
            | "divisions"
            | "beats"
            | "beat-type"
            | "part-name"
            | "chromatic"
            | "octave-change"
    )
}

/// "已知但本 MVP 未实现"的元素（登记在 [`MusicXmlScore::unsupported_elements`](crate::musicxml::MusicXmlScore::unsupported_elements)）。
///
/// `key` / `clef` 在 T-FIX-2002219 从"未知标签"提上来了：它们不是垃圾标签，
/// 而是**有乐理后果**的未实现项——调号不参与升降会让读谱差半音，谱号决定
/// 音高映射的参照。落在 `ignored` 里与 `<print>` 这类排版标签同档，等于把
/// "这份谱可能被读错了"降级成"这份谱有点脏"。
/// T-FIX-2012322：`forward` / `grace` / `transpose` 已实现，不再登记。
fn is_unsupported_element(name: &str) -> bool {
    matches!(name, "key" | "clef")
}

/// 白名单：本 MVP 会**按其位置决定行为**的元素。
///
/// 不在此列表里的元素：容错跳过（子元素仍会被遍历）+ 登记。
fn is_whitelisted(name: &str) -> bool {
    matches!(
        name,
        "score-partwise"
            | "part"
            | "measure"
            | "attributes"
            | "divisions"
            | "time"
            | "beats"
            | "beat-type"
            | "note"
            | "chord"
            | "pitch"
            | "rest"
            | "step"
            | "alter"
            | "octave"
            | "unpitched"
            | "display-step"
            | "display-octave"
            | "duration"
            | "tie"
            | "tied"
            | "voice"
            | "staff"
            | "backup"
            | "forward"
            | "grace"
            | "transpose"
            | "chromatic"
            | "octave-change"
            | "sound"
            | "dynamics"
            | "notations"
            | "part-list"
            | "score-part"
            | "part-name"
    ) || is_dynamic_mark(name)
}

/// 是否是常见 `<dynamics>` 记号（大小写敏感，MusicXML 用小写）。
fn is_dynamic_mark(name: &str) -> bool {
    dynamic_mark_velocity(name).is_some()
}

/// 常见 MusicXML `<dynamics>` 记号 ⇒ MIDI 力度。
///
/// 表是**产品选择**：`mf` 对齐 [`DEFAULT_VELOCITY`] = 80；`ppp`…`fff` 线性分布；
/// `sf` / `fp` / `rf` / `rfz` 取**起始**力度。未知记号返回 `None`，由
/// [`is_whitelisted`] 之外的容错路径登记到 `ignored_elements`。
#[must_use]
fn dynamic_mark_velocity(name: &str) -> Option<u8> {
    match name {
        "pppp" => Some(24),
        "ppp" => Some(32),
        "pp" => Some(40),
        "p" => Some(52),
        "mp" => Some(64),
        "mf" => Some(DEFAULT_VELOCITY),
        "f" => Some(96),
        "ff" => Some(112),
        "fff" => Some(120),
        "ffff" => Some(127),
        "sf" | "sfp" | "fz" | "rf" | "rfz" | "sforzando" => Some(112),
        "fp" => Some(96),
        _ => None,
    }
}

/// `<sound dynamics="…">` 的百分比 ⇒ MIDI 力度。
///
/// MusicXML 的 `dynamics` 属性是**最大力度**的百分比；`100` ⇒ 127。非有限、
/// 负数或无法解析的文本明确报 [`MusicXmlError::InvalidNumber`]，⛔ 不静默回落。
fn parse_sound_dynamics(text: &str) -> Result<u8, MusicXmlError> {
    let percent = text
        .trim()
        .parse::<f64>()
        .map_err(|_| MusicXmlError::InvalidNumber {
            element: "sound dynamics",
            text: text.to_owned(),
        })?;
    if !percent.is_finite() || percent < 0.0 {
        return Err(MusicXmlError::InvalidNumber {
            element: "sound dynamics",
            text: text.to_owned(),
        });
    }
    let velocity = (percent / 100.0 * 127.0).round();
    Ok(velocity.clamp(1.0, 127.0) as u8)
}

/// 音级字母 ⇒ `C=0 .. B=6`。
const fn step_index(character: char) -> Option<u8> {
    match character {
        'C' => Some(0),
        'D' => Some(2),
        'E' => Some(4),
        'F' => Some(5),
        'G' => Some(7),
        'A' => Some(9),
        'B' => Some(11),
        _ => None,
    }
}

/// MusicXML 音高 ⇒ MIDI 音高（C4 = 60）。
///
/// # Errors
///
/// 结果不在 `0..=127`（MIDI 音高的**可表达范围**，不是 `u8` 的范围）。
fn pitch_to_key(step: u8, alter: i32, octave: i32) -> Result<u8, MusicXmlError> {
    // 先升到 i64：`octave + 1` 用 i32 会在 `<octave>2147483647</octave>` 上溢出
    // （debug 构建直接 panic）—— 本模块不 panic 的承诺要求这里不能有裸加法。
    let key = (i64::from(octave) + 1) * 12 + i64::from(step) + i64::from(alter);
    if (0..=127).contains(&key) {
        Ok(key as u8)
    } else {
        Err(MusicXmlError::PitchOutOfRange {
            step: step_letter(step),
            alter,
            octave,
        })
    }
}

/// 记谱音高 ⇒ 实际音高：先按 [`pitch_to_key`] 算记谱音高，再加当前移调半音数
/// （T-FIX-2012322；移调乐器按实际音高落谱，参照 Logic Pro 导入口径）。
///
/// # Errors
///
/// 移调后不在 `0..=127`（报记谱音高，不静默钳制）。
fn apply_transpose(step: u8, alter: i32, octave: i32, semitones: i32) -> Result<u8, MusicXmlError> {
    let written = pitch_to_key(step, alter, octave)?;
    let shifted = i64::from(written) + i64::from(semitones);
    if (0..=127).contains(&shifted) {
        Ok(shifted as u8)
    } else {
        Err(MusicXmlError::PitchOutOfRange {
            step: step_letter(step),
            alter,
            octave,
        })
    }
}

/// 音级下标 ⇒ 字母（错误上报用）。
const fn step_letter(step: u8) -> char {
    match step {
        0 => 'C',
        2 => 'D',
        4 => 'E',
        5 => 'F',
        7 => 'G',
        9 => 'A',
        _ => 'B',
    }
}

/// `divisions` 单位 ⇒ 960 PPQ tick（四舍五入）。
///
/// # Errors
///
/// 结果超过 `u64`。
fn ticks_from_units(units: u64, divisions: u32) -> Result<u64, MusicXmlError> {
    let numerator = u128::from(units) * u128::from(DEFAULT_PPQ);
    let denominator = u128::from(divisions);
    let rounded = (numerator + denominator / 2) / denominator;
    u64::try_from(rounded).map_err(|_| MusicXmlError::TickOverflow)
}

/// 不会溢出的 tick 加法。
fn tick_add(left: u64, right: u64) -> Result<u64, MusicXmlError> {
    left.checked_add(right).ok_or(MusicXmlError::TickOverflow)
}
