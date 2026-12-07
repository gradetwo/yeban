//! `yeban-midi` MusicXML 只读导入 MVP 的**集成判据**（只经公开 API）。
//!
//! ## 这个文件补的是哪个缺口
//!
//! `src/musicxml.rs` 是本票新增的模块。它的单元测试住在模块内部（可以碰私有函数），
//! 因此本文件从**调用方视角**（`yeban_midi::musicxml::*`）再钉一层：
//!
//! ① **自造夹具的逐字段字面值**：音高 / 时值 / **tick**（单位：**tick**，960 PPQ，
//!    1 四分音符 = 960 tick）全部写死，parser 丢音符、丢 tie 合并、算错换算都会变红；
//! ② **外部夹具（W3C CG 测试套件，MIT）的读数**：来源 / 许可 / SHA-256 见
//!    `tests/fixtures/README.md` 第 5 节；
//! ③ **任意字节零 panic**：对夹具字节做截断 / 翻转 / 插入，只允许 `Ok` 或 `Err`；
//! ④ **确定性** [ARCH-DET-001]：同一份字节解析两次必须 `Eq`；
//! ⑤ **`.mxl`（ZIP 容器）的代价与路线**：自造的 deflate 容器必须在 UTF-8 这一步就明确 `Err`，
//!    容器**自己**的 CRC-32 / 尺寸字段用来（**不解压**地）证明 `score.xml` 的内容与纯文本夹具
//!    逐字节相同，并钉住"复用 `yeban-model` 的 ZIP 读取器"这条路线今天**不通**。
//! ⑥ **`.mxl` 只读导入**（本票新增，`yeban_midi::mxl`）：容器解开后必须交出与纯文本**同一个**
//!    [`MusicXmlScore`]；根文件名只认 `META-INF/container.xml` 的 `<rootfile full-path>`（⛔ 不猜）；
//!    字段不符 / 压缩法不认识 / 加密 / ZIP64 / 两种炸弹（声明超界、实际膨胀超界）都明确 `Err`；
//!    容器层的变形（截断 / 翻转）不 panic。容器由**判据自己**拼 ⇒ 受测代码不是自己的裁判。
//! ⑦ **容器 / DEFLATE 的两种"形状"**（本票新增，`mxl_data_descriptor_*` 与 `mxl_multiblock_*`）：
//!    真 data descriptor 容器（bit 3、本地头尺寸为 0、描述符在数据之后）与**多块** DEFLATE 流
//!    都必须读成同一个 score。这两种形状由**独立生产者**（CPython `zipfile` / `zlib`）写的
//!    已提交夹具钉住 —— 已提交的另两份夹具与本机 6 个真 `.mxl` 的容器都**不是**这两种形状
//!    （实测：16/16 个条目的 bit 3 = 0；16/16 个 DEFLATE 流只有单块且 `BFINAL=1`）。
//! ⑧ **滑动窗口的大小**（本票新增，`mxl_long_range_match_*`）：`score.xml` 里有一次距离
//!    **32506** 字节的匹配 ⇒ 解码器必须有 RFC 1951 的完整 32 KiB 窗口。
//!    ⚠️ 在本票之前，这条断言**没有**已提交证据：本票之前那 4 份已提交 `.mxl` 夹具的 **8 个**
//!    DEFLATE 流的最远匹配距离是 **1881 / 1881 / 1881 / 1187**（`score.xml`）与 4×**95**
//!    （`container.xml`）字节（量法 = 手写 raw-DEFLATE 走查器，单位 = 字节）
//!    ⇒ `MAX_WINDOW` 降到 2048 也不会让任何判据变红。
//! ⑨ **取值拒绝的字面读数**（本票新增，`value_rejections_*`）：`MusicXmlError` 的 **15** 个
//!    变体里有 **4** 个在本票之前**零判据** —— `InvalidNumber` / `InvalidTempo` /
//!    `UnsupportedAlter` / `UnsupportedBeatType`（量法 = 本 crate 的 `tests/` 与
//!    `src/musicxml.rs` 的 `#[cfg(test)]` 模块里数引用处；单位 = 引用处数，四者都是 **0**）。
//!    注入证据（本票实测，两个方向都跑过）：把触发这四者的检查**一次性**去掉
//!    （`src/musicxml.rs` 里 8 处字面替换）之后，
//!    (a) 在本票新增的判据**之前**，本 crate 的 **108** 条判据**全绿**（`65 + 25 + 9 + 9`
//!        passed、0 failed、退出码 0）；
//!    (b) 在本票新增的判据**之后**，同一次注入让本 crate **唯一**变红的就是
//!        `value_rejections_are_explicit_and_their_messages_are_pinned`
//!        （`musicxml_contract` 读数 `25 passed; 1 failed`，红行是本判据的第一条断言）。
//!    另有一轮**一条一测**的注入，共 **11** 次 —— 四类检查占 **7** 处
//!    （`InvalidNumber` 的 4 个叶子各一处，`UnsupportedAlter` / `UnsupportedBeatType` /
//!    `InvalidTempo` 各一处），四条 `Display` 文本各一处。每次都只有本判据变红
//!    （同一次运行里 `musicxml_contract` 的其余 **25** 条与 **65** 条单元判据全绿；
//!    单元判据全绿；`cargo test` 在出现失败后**不再**执行后面两个 SMF 二进制）。
//!    ⇒ 本票之后，`MusicXmlError` 的 **15/15** 个变体各有至少一条判据。
//! ⑩ **容器层的三处读数**（本票新增，`mxl_rootfile_attribute_*` / `mxl_zip64_markers_*` /
//!    `mxl_malformed_readings_*`）：
//!    (a) 根文件的属性扫描器原先**不跟引号状态** ⇒ 另一个属性的**值**里出现
//!        `full-path='backup.xml'` 时，容器里**存在的** `backup.xml` 被**静默**当成根文件
//!        （同一份字节，本模块与符合规范的读取器读出**不同**的乐谱）⇒ 已修，两个方向都有判据；
//!    (b) **条目**字段里的 ZIP64 标记（`0xFFFFFFFF`，APPNOTE 4.4.8 / 4.4.9 / 4.4.16）原先按调用方
//!        给的 `max_entry_bytes` 报出**三种不同**的读数（默认上界 ⇒ `LimitExceeded`；
//!        上界放到 `usize::MAX` ⇒ `SizeMismatch`；压缩长度为标记 ⇒ `Malformed`）⇒ 已点名成
//!        `UnsupportedZip64`，判据要求 3 个标记 × 2 种上界 = 6 条读数**全同**；
//!    (c) `MxlError::Malformed` 在本票之前于**全部**测试里出现 **0** 次（量法 = 本 crate 的
//!        `tests/` 与 `src/mxl.rs` 的 `#[cfg(test)]` 模块里数引用处；单位 = 引用处数），
//!        而它在产品代码里有 **11** 个构造点 ⇒ 本票钉住其中 **7** 个在 64 位目标上可达的
//!        （字面 `offset` + `detail`）；**4** 个不可达的逐条登记理由，⛔ 不写成"已通过"。
//!
//! ## 规范出处
//!
//! 规范**未定义** MusicXML（四份规范里 `musicxml` 的命中数为 **0**；测法见
//! `src/musicxml.rs` 的模块文档）。本文件的依据是工程裁决
//! `docs/ledger/integration-rulings-notes.md:14`（R1：不引入新依赖，手写 pull parser）。
//!
//! ## 本文件**没有**证明什么
//!
//! - ⛔ 不证明 `.mxl` 的**全部**形态可读：只覆盖 5 个已提交夹具（`score.xml` 分别是
//!   dynamic 与 fixed Huffman 块、真 data descriptor 容器、**多块** DEFLATE 流、
//!   距离 32506 字节的**长匹配**）与判据自造的
//!   容器（stored 条目、stored DEFLATE 块）。ZIP64 / 加密 / 非 deflate 压缩法的**接受**仍然
//!   **没有**判据 —— 这三者的**拒绝**有判据（见 `src/mxl.rs` 的边界 1/2/3）。
//!   `data descriptor` 与多块流的**接受**由本票新增的判据钉住（边界 7 与 `src/mxl/inflate.rs`）。
//! - ⛔ 不证明 `MxlError::Malformed` 的 **11/11** 个构造点都被覆盖：本票只钉住 **7** 个
//!   （64 位目标上可达的那些）；另外 **4** 个给出了不可达的理由（见
//!   `mxl_malformed_readings_are_pinned_by_offset_and_detail` 的文档），其中 **3** 个
//!   在 **32 位**目标上可达而本机（aarch64、64 位）跑不到 ⇒ 那是**已知缺口**，不是"通过"。
//! - ⛔ 不证明导出、引擎接线、界面可用：都不存在。
//! - ⛔ 不证明完整 MusicXML 4.0 语义：`key` / `clef` / `unpitched-without-display-pitch`
//!   只证明"被登记为未实现"，不证明语义正确；`forward` / `grace` / `transpose`
//!   已实现（T-FIX-2012322），语义由 `forward_advances_cursor_and_later_ticks_align` 与
//!   `forward_transpose_grace_fixture_aligns_ticks_and_pitches` 证明。
//! - ⛔ 不证明"任意字节不 panic"是**穷尽**的：它是**探针**（对本目录夹具的变形），
//!   不是形式化证明。跑的次数在测试里数出来。

use std::collections::BTreeMap;

use yeban_midi::midi::{DEFAULT_PPQ, MidiTempo};
use yeban_midi::musicxml::{
    DEFAULT_VELOCITY, MAX_DEPTH, MusicXmlError, MusicXmlNote, MusicXmlScore, parse_musicxml,
    parse_musicxml_with_report,
};
use yeban_midi::mxl::{
    MxlError, MxlLimits, parse_mxl, parse_mxl_with_limits, parse_mxl_with_report,
};
use yeban_model::container::{ContainerError, ContainerLimits, read_container};

/// 自造夹具：覆盖六项要求（单声部 / 和弦 / 延音 / backup 多声部 / divisions≠1 / 速度）。
const HANDMADE_MVP: &[u8] = include_bytes!("fixtures/handmade_mvp_partwise.musicxml");
/// 自造夹具：覆盖容错路径（DOCTYPE 内部子集 / 注释 / PI / 实体 / 未知标签 / 非 ASCII）。
const HANDMADE_TOLERANCE: &[u8] = include_bytes!("fixtures/handmade_tolerance.musicxml");
/// W3C CG 测试套件 `21a-Chord-Basic.musicxml`（MIT）。
const W3C_21A: &[u8] = include_bytes!("fixtures/w3c_21a_chord_basic.musicxml");
/// W3C CG 测试套件 `33b-Spanners-Tie.musicxml`（MIT）。
const W3C_33B: &[u8] = include_bytes!("fixtures/w3c_33b_spanners_tie.musicxml");
/// W3C CG 测试套件 `43a-PianoStaff.musicxml`（MIT）。
const W3C_43A: &[u8] = include_bytes!("fixtures/w3c_43a_piano_staff.musicxml");
/// W3C CG 测试套件 `03e-Rhythm-No-Divisions.musicxml`（MIT）。
const W3C_03E: &[u8] = include_bytes!("fixtures/w3c_03e_no_divisions.musicxml");
/// W3C CG 测试套件 `41h-TooManyParts.musicxml`（MIT）。
const W3C_41H: &[u8] = include_bytes!("fixtures/w3c_41h_multi_part.musicxml");
/// 自造夹具：把 [`HANDMADE_MVP`] 打包成 deflate ZIP（`.mxl`）。
/// 构造配方 / 字节 / SHA-256 见 `tests/fixtures/README.md` 第 6 节。
const HANDMADE_MXL: &[u8] = include_bytes!("fixtures/handmade_mvp_partwise.mxl");
/// 自造夹具：同上，但 `score.xml` 的 DEFLATE 流是**固定 Huffman**（`BTYPE=1`）块。
/// 构造配方 / 字节 / SHA-256 见 `tests/fixtures/README.md` 第 7 节。
const HANDMADE_MXL_FIXED: &[u8] =
    include_bytes!("fixtures/handmade_mvp_partwise_deflate_fixed.mxl");
/// 自造夹具：真 **data descriptor** 形态的容器（生产者 = CPython `zipfile` 在**不可 seek** 的
/// 输出上写）。两份头都置 general purpose flag 的 bit 3，本地头的 CRC / 尺寸是 **0**，
/// 真值写在数据区**之后**的 16 字节描述符里。配方 / 字节 / SHA-256 见 `tests/fixtures/README.md` 第 8 节。
const HANDMADE_MXL_DATA_DESCRIPTOR: &[u8] =
    include_bytes!("fixtures/handmade_mvp_partwise_data_descriptor.mxl");
/// 自造夹具：`score.xml` 的 DEFLATE 流是**多块**的容器（生产者 = `zlib.compressobj` +
/// `Z_FULL_FLUSH`）⇒ 首块 `BFINAL=0`，必须走完后续的 stored 块与最后一个 dynamic 块。
/// 配方 / 字节 / SHA-256 见 `tests/fixtures/README.md` 第 8 节。
const HANDMADE_MXL_MULTIBLOCK: &[u8] =
    include_bytes!("fixtures/handmade_mvp_partwise_multiblock.mxl");
/// 自造夹具：`score.xml` 里有一次距离 **32506** 字节的匹配（生产者 = CPython `zlib`）
/// ⇒ 只认 16 KiB 窗口的解码器读不出它。配方 / 字节 / SHA-256 见 `tests/fixtures/README.md` 第 9 节。
const HANDMADE_MXL_LONG_MATCH: &[u8] =
    include_bytes!("fixtures/handmade_mvp_partwise_long_match.mxl");

/// 全部已提交的**纯文本**夹具（名字 + 字节）。
///
/// ⚠️ [`HANDMADE_MXL`] **不在**这里：本列表的读者之一 `parsing_is_deterministic_for_every_fixture`
/// 要求每个夹具都 `Ok`（`.mxl` 必然 `Err`）⇒ 它由 `mxl_*` 三条判据单独覆盖。
const FIXTURES: &[(&str, &[u8])] = &[
    ("handmade_mvp_partwise", HANDMADE_MVP),
    ("handmade_tolerance", HANDMADE_TOLERANCE),
    ("w3c_21a_chord_basic", W3C_21A),
    ("w3c_33b_spanners_tie", W3C_33B),
    ("w3c_43a_piano_staff", W3C_43A),
    ("w3c_03e_no_divisions", W3C_03E),
    ("w3c_41h_multi_part", W3C_41H),
];

fn parse(name: &str, bytes: &[u8]) -> MusicXmlScore {
    parse_musicxml(bytes).unwrap_or_else(|error| panic!("{name} 解析失败: {error}"))
}

#[test]
fn tolerance_fixture_report_names_every_skipped_tag_and_measure() {
    let (score, report) = parse_musicxml_with_report(HANDMADE_TOLERANCE)
        .expect("handmade_tolerance.musicxml 解析应当成功");
    assert_eq!(score.ignored_elements.len(), report.ignored.len());
    assert!(report.unsupported.is_empty());
    for required in [
        "print",
        "system-layout",
        "system-margins",
        "left-margin",
        "slur",
    ] {
        let element = report
            .ignored
            .iter()
            .find(|element| element.name == required)
            .unwrap_or_else(|| panic!("{required} 必须在回执里"));
        assert!(element.count >= 1, "{required} 至少要出现一次");
        assert_eq!(element.measures.len(), 1, "{required} 应在且仅在第 1 小节");
        assert_eq!(element.measures[0].part_id, "A");
        assert_eq!(element.measures[0].part_name, "Handmade & tolerance — 夜半");
        assert_eq!(element.measures[0].number, "1");
    }
    assert!(report.summary().contains("print×1"), "{}", report.summary());
    assert!(report.summary().contains("第1小节"), "{}", report.summary());
    assert!(report.detail().contains("system-margins×1"));
}

fn crlf_count(bytes: &[u8]) -> usize {
    bytes
        .windows(2)
        .filter(|pair| pair[0] == b'\r' && pair[1] == b'\n')
        .count()
}

/// 夹具是**逐字节**判据的输入；Windows 的 `core.autocrlf=true` 会把 LF 改成 CRLF。
/// 裸的数字不等（2716 vs 2797）看不出根因，所以在这里把"行尾被改写"直接点名。
fn assert_text_fixture_is_lf(name: &str, bytes: &[u8], expected_len: usize) {
    let crlf = crlf_count(bytes);
    assert_eq!(
        bytes.len(),
        expected_len,
        "{name}: 夹具是 {} 字节，期望 {expected_len} 字节；检出到 {crlf} 个 CRLF。\
         这通常是 Git 的 core.autocrlf 把逐字节夹具改写了，而不是解析器/容器的问题。\
         检查 .gitattributes 是否有 '*.musicxml text eol=lf'，并重新归一化/检出该夹具。",
        bytes.len()
    );
    assert_eq!(
        crlf, 0,
        "{name}: 逐字节夹具里出现 {crlf} 个 CRLF；.gitattributes 必须钉 '*.musicxml text eol=lf'。"
    );
}

/// 一个音符的**字面**读数 `(start_tick, key, voice, staff, duration_ticks)`。
fn literal(note: &MusicXmlNote) -> (u64, u8, u16, u16, u64) {
    (
        note.start_tick,
        note.key,
        note.voice,
        note.staff,
        note.duration_ticks,
    )
}

#[test]
fn committed_text_fixtures_are_lf_with_pinned_sizes() {
    // 这条判据先于所有解析/容器判据给出可读的根因：Windows 行尾转换会让下面
    // 九条 `musicxml_contract` 判据出现一堆裸尺寸/CRC 不符。
    for (name, bytes) in FIXTURES {
        assert_eq!(
            crlf_count(bytes),
            0,
            "{name}: 已提交的 MusicXML 夹具必须是 LF；检查 .gitattributes 的 eol=lf 规则"
        );
    }
    assert_eq!(
        HANDMADE_MVP.len(),
        2716,
        "handmade_mvp_partwise 的逐字节长度变了；若是 2797，说明 Windows 把它检出成了 CRLF，\
         检查 .gitattributes 的 '*.musicxml text eol=lf' 并重新归一化/检出"
    );
}

#[test]
fn handmade_mvp_every_field_is_a_literal() {
    let score = parse("handmade_mvp_partwise", HANDMADE_MVP);

    assert_eq!(score.divisions, 4, "夹具声明 divisions=4");
    assert_eq!(score.ppq, DEFAULT_PPQ, "输出恒为 960 PPQ");
    assert_eq!(score.parts.len(), 1);
    assert_eq!(score.parts[0].id, "P1");
    assert_eq!(score.parts[0].name, "Handmade MVP");

    // tick 全为字面值：divisions=4 ⇒ 1 unit = 240 tick。
    let expected: Vec<(u64, u8, u16, u16, u64)> = vec![
        (0, 48, 2, 2, 1920),  // C3 = (3+1)*12：voice 2 / staff 2，在 backup 之后
        (0, 60, 1, 1, 960),   // C4：四分音符
        (0, 64, 1, 1, 960),   // E4：<chord/> ⇒ 与 C4 同起点
        (960, 67, 1, 1, 960), // G4：两个八分音符被 <tie> 合成为一个四分音符
    ];
    let actual: Vec<(u64, u8, u16, u16, u64)> = score.parts[0].notes.iter().map(literal).collect();
    assert_eq!(actual, expected);
    assert_eq!(score.note_count(), 4);
    assert_eq!(score.tick_range(), Some((0, 1920)));
    assert_eq!(
        score.parts[0].notes.len(),
        4,
        "夹具 4 个音符（少于 1 个时下面的 velocity 断言恒真）"
    );
    assert!(
        score.parts[0]
            .notes
            .iter()
            .all(|n| n.velocity == DEFAULT_VELOCITY)
    );

    // 速度与拍号：两条记录，都在 tick 0。排序键 `Option` 的 None 在前。
    assert_eq!(
        score.tempos,
        vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: None,
                numerator: Some(3),
                denominator_pow2: Some(3),
            },
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: Some(666_667), // round(60_000_000 / 90)
                numerator: None,
                denominator_pow2: None,
            },
        ]
    );
}

#[test]
fn handmade_tolerance_reads_entities_and_registers_unknown_elements() {
    let score = parse("handmade_tolerance", HANDMADE_TOLERANCE);

    // divisions 缺省 ⇒ 1（出处：W3C 用例 03e 的自述 + XSD 的 minOccurs="0"）。
    assert_eq!(score.divisions, 1);
    assert_eq!(score.parts[0].name, "Handmade & tolerance — 夜半");
    // D♭4 = (4+1)*12 + 2 + (-1) = 61；两个全音符被 <tied>（在未知容器 <notations> 内）合成 2 个 unit。
    assert_eq!(
        score.parts[0].notes,
        vec![MusicXmlNote {
            key: 61,
            velocity: DEFAULT_VELOCITY,
            start_tick: 0,
            duration_ticks: 1920,
            voice: 1,
            staff: 1,
        }]
    );
    assert_eq!(score.parts[0].notes[0].end_tick(), 1920);

    // 未知元素逐一登记（出现次数）。
    let expected: BTreeMap<String, u64> = [
        ("left-margin", 1),
        ("print", 1),
        ("slur", 1),
        ("system-layout", 1),
        ("system-margins", 1),
        ("type", 2),
    ]
    .into_iter()
    .map(|(name, count)| (name.to_owned(), count))
    .collect();
    assert_eq!(score.ignored_elements, expected);
    assert!(score.unsupported_elements.is_empty());
}

#[test]
fn w3c_chord_fixture_reads_two_notes_and_a_rest() {
    // 夹具自述：A chord consisting of two quarter notes followed by a quarter rest.
    let score = parse("w3c_21a", W3C_21A);
    assert_eq!(score.divisions, 960);
    let actual: Vec<(u64, u8, u16, u16, u64)> = score.parts[0].notes.iter().map(literal).collect();
    // 休止符不产生音符，但推进 cursor（因此两个音符都在 tick 0）。
    assert_eq!(actual, vec![(0, 65, 1, 1, 960), (0, 69, 1, 1, 960)]);
    assert_eq!(score.note_count(), 2);
    assert_eq!(score.tick_range(), Some((0, 960)));
}

#[test]
fn w3c_tie_fixture_merges_two_whole_notes_into_one() {
    // 夹具自述：Two whole notes with a tie inbetween.
    let score = parse("w3c_33b", W3C_33B);
    assert_eq!(score.divisions, 1);
    assert_eq!(
        score.parts[0].notes,
        vec![MusicXmlNote {
            key: 65, // F4
            velocity: DEFAULT_VELOCITY,
            start_tick: 0,
            duration_ticks: 7680, // 4 + 4 个 unit，divisions=1 ⇒ 8 * 960
            voice: 1,
            staff: 1,
        }]
    );
    assert_eq!(score.tick_range(), Some((0, 7680)));
}

#[test]
fn w3c_piano_staff_fixture_reads_two_voices_after_backup() {
    // 夹具自述：A simple piano staff, i.e., two voices, each on a separate staff.
    let score = parse("w3c_43a", W3C_43A);
    assert_eq!(score.divisions, 96);
    let actual: Vec<(u64, u8, u16, u16, u64)> = score.parts[0].notes.iter().map(literal).collect();
    // 384 unit / 96 = 4 个四分音符 = 3840 tick；backup 把 cursor 送回 tick 0。
    assert_eq!(actual, vec![(0, 47, 2, 2, 3840), (0, 65, 1, 1, 3840)]);
    assert_eq!(score.note_count(), 2);
}

#[test]
fn w3c_no_divisions_fixture_defaults_to_one() {
    // 夹具自述：No <divisions> element. The generally agreed default value is 1.
    let score = parse("w3c_03e", W3C_03E);
    assert_eq!(score.divisions, 1);
    assert_eq!(
        score.parts[0].notes,
        vec![MusicXmlNote {
            key: 60, // C4
            velocity: DEFAULT_VELOCITY,
            start_tick: 0,
            duration_ticks: 3840, // 4 个 unit
            voice: 1,
            staff: 1,
        }]
    );
}

#[test]
fn w3c_multi_part_fixture_keeps_unlisted_parts_with_an_empty_name() {
    // 夹具自述：two more <part> elements than the <part-list> section contains.
    let score = parse("w3c_41h", W3C_41H);
    let ids: Vec<&str> = score.parts.iter().map(|part| part.id.as_str()).collect();
    let names: Vec<&str> = score.parts.iter().map(|part| part.name.as_str()).collect();
    assert_eq!(ids, vec!["P1", "P3", "P4"]);
    // P3 / P4 未登记在 <part-list> ⇒ 名字如实为空字符串，不臆造。
    assert_eq!(names, vec!["MusicXML Part", "", ""]);
    assert_eq!(score.note_count(), 0, "夹具里三个 part 全是休止符");
    assert_eq!(score.tick_range(), None);
}

#[test]
fn parsing_is_deterministic_for_every_fixture() {
    for (name, bytes) in FIXTURES {
        let first = parse(name, bytes);
        let second = parse(name, bytes);
        assert_eq!(first, second, "{name} 两次解析结果不同");
    }
}

#[test]
fn mxl_zip_bytes_are_rejected_without_panicking() {
    // `.mxl` 是 ZIP（`PK\x03\x04`）。本 MVP 只吃纯文本 ⇒ 必须是明确的 Err。
    // 含非 UTF-8 字节的 ZIP 前缀 ⇒ 明确 InvalidUtf8（真 .mxl 文件的读数见本票报告）。
    assert_eq!(
        parse_musicxml(&[0x50, 0x4b, 0x03, 0x04, 0xff, 0x00]),
        Err(MusicXmlError::InvalidUtf8 { offset: 4 })
    );
    // 纯 ASCII 的 ZIP 前缀没有非 UTF-8 字节，但也没有任何元素 ⇒ Empty。
    assert_eq!(
        parse_musicxml(&[0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00]),
        Err(MusicXmlError::Empty)
    );
}

#[test]
fn structural_errors_are_explicit() {
    assert_eq!(parse_musicxml(b""), Err(MusicXmlError::Empty));
    assert_eq!(
        parse_musicxml(b"<score-timewise></score-timewise>"),
        Err(MusicXmlError::UnsupportedRoot {
            root: "score-timewise".to_owned()
        })
    );
    assert!(matches!(
        parse_musicxml(b"<score-partwise><part-list>"),
        Err(MusicXmlError::Malformed { .. })
    ));
    assert!(matches!(
        parse_musicxml(b"<score-partwise></part></score-partwise>"),
        Err(MusicXmlError::Malformed { .. })
    ));
    assert!(matches!(
        parse_musicxml(b"<score-partwise><!-- never closed"),
        Err(MusicXmlError::Malformed { .. })
    ));
}

/// 把一段 `<measure>` 内容包成最小的 partwise 文档。
///
/// XML 由判据**自己**拼（⛔ 不新增夹具文件 ⇒ 没有第二份来源、没有哈希要登记）。
fn measure_document(body: &str) -> Vec<u8> {
    format!(
        "<score-partwise version=\"4.0\"><part-list><score-part id=\"P\">\
         <part-name>Value rejection</part-name></score-part></part-list>\
         <part id=\"P\"><measure number=\"1\">{body}</measure></part></score-partwise>"
    )
    .into_bytes()
}

/// 判据（本票新增）：四类**取值**拒绝各有一个字面 `Err` 读数，`Display` 文本也被钉住。
///
/// ## 补的是哪个缺口（本票实测）
///
/// 本票之前，`MusicXmlError` 的 **15** 个变体里有 **4** 个在**全部**测试里出现 **0** 次
/// （量法 = 在本 crate 的 `tests/` 与 `src/musicxml.rs` 的 `#[cfg(test)]` 模块里数引用处；
/// 单位 = 引用处数）：`InvalidNumber` / `InvalidTempo` / `UnsupportedAlter` /
/// `UnsupportedBeatType`。注入证据：把触发这四者的检查**一次性**去掉（`src/musicxml.rs` 里
/// 8 处字面替换）后、在**本判据之前**，本 crate 的 **108** 条判据**全绿**
/// （`65 + 25 + 9 + 9` passed、0 failed、退出码 0）⇒ 那时没有任何东西阻止它们被删掉、
/// 改错或静默放宽。本判据存在之后，同一次注入让**唯一**变红的就是本判据；
/// 另有 **11** 次一条一测的注入（四类检查和四条 `Display` 文本各改坏一次），
/// 每次也只有本判据变红（其余 **25** 条集成判据与 **65** 条单元判据保持绿）。
///
/// ## 量什么（单位已写明）
///
/// 每条 `assert_eq!` 数的是**一个 `Err` 值**（判别式 + 载荷）；四条 `Display` 断言各数
/// **一个字符串**。全部输入与期望值都在本函数里 ⇒ 没有第二个来源。
/// 本条判据一共 **13** 条 `assert_eq!`：`InvalidNumber` **4** 条、`UnsupportedAlter`
/// **1** 条、`UnsupportedBeatType` **2** 条、`InvalidTempo` **2** 条、`Display` 文本 **4** 条。
#[test]
fn value_rejections_are_explicit_and_their_messages_are_pinned() {
    // ① `InvalidNumber`：叶子元素的文本不是期望的数字。四个叶子各走一条不同的解析器
    //    （`<duration>` = u64、`<octave>` = i32、`<voice>` = u16、`<step>` = 音级字母表）。
    assert_eq!(
        parse_musicxml(&measure_document(
            "<note><pitch><step>C</step><octave>4</octave></pitch><duration>-1</duration></note>"
        )),
        Err(MusicXmlError::InvalidNumber {
            element: "duration",
            text: "-1".to_owned()
        }),
        "负号不是无符号数 ⇒ <duration> 必须拒绝"
    );
    assert_eq!(
        parse_musicxml(&measure_document(
            "<note><pitch><step>C</step><octave>abc</octave></pitch><duration>1</duration></note>"
        )),
        Err(MusicXmlError::InvalidNumber {
            element: "octave",
            text: "abc".to_owned()
        }),
        "<octave> 的文本不是整数"
    );
    assert_eq!(
        parse_musicxml(&measure_document(
            "<note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration>\
             <voice>99999</voice></note>"
        )),
        Err(MusicXmlError::InvalidNumber {
            element: "voice",
            text: "99999".to_owned()
        }),
        "99999 超过 u16 的上界 65535"
    );
    assert_eq!(
        parse_musicxml(&measure_document(
            "<note><pitch><step>H</step><octave>4</octave></pitch><duration>1</duration></note>"
        )),
        Err(MusicXmlError::InvalidNumber {
            element: "step",
            text: "H".to_owned()
        }),
        "H 不在 A..G 的七级字母表里"
    );

    // ② `UnsupportedAlter`：微分音（非整数半音）明确拒绝，⛔ 不静默截断成 0
    //    （那不是"容错"，是把音高读错）。
    assert_eq!(
        parse_musicxml(&measure_document(
            "<note><pitch><step>C</step><alter>0.5</alter><octave>4</octave></pitch>\
             <duration>1</duration></note>"
        )),
        Err(MusicXmlError::UnsupportedAlter {
            text: "0.5".to_owned()
        }),
        "半个半音没有 MIDI 音高可用"
    );

    // ③ `UnsupportedBeatType`：分母必须是正的 2 的幂 ⇒ 3 与 0 都不行。
    assert_eq!(
        parse_musicxml(&measure_document(
            "<attributes><time><beats>4</beats><beat-type>3</beat-type></time></attributes>"
        )),
        Err(MusicXmlError::UnsupportedBeatType { value: 3 }),
        "3 不是 2 的幂 ⇒ 无法表达为 denominator_pow2"
    );
    assert_eq!(
        parse_musicxml(&measure_document(
            "<attributes><time><beats>4</beats><beat-type>0</beat-type></time></attributes>"
        )),
        Err(MusicXmlError::UnsupportedBeatType { value: 0 }),
        "0 不是正的 2 的幂"
    );

    // ④ `InvalidTempo`：0 与非数字都拒绝（⛔ 不回退成某个默认速度）。
    assert_eq!(
        parse_musicxml(&measure_document(
            "<direction><sound tempo=\"0\"/></direction>"
        )),
        Err(MusicXmlError::InvalidTempo {
            text: "0".to_owned()
        }),
        "tempo=0 会让 mpqn 无界"
    );
    assert_eq!(
        parse_musicxml(&measure_document(
            "<direction><sound tempo=\"abc\"/></direction>"
        )),
        Err(MusicXmlError::InvalidTempo {
            text: "abc".to_owned()
        }),
        "tempo 的文本不是数"
    );

    // ⑤ 四者的 `Display` 文本（调用方看到的**字面**读数）也各钉一条。
    //    单位 = 字符串；比对的是 `to_string()` 的输出。
    assert_eq!(
        MusicXmlError::InvalidNumber {
            element: "duration",
            text: "-1".to_owned()
        }
        .to_string(),
        "<duration> 不是数字: -1"
    );
    assert_eq!(
        MusicXmlError::UnsupportedAlter {
            text: "0.5".to_owned()
        }
        .to_string(),
        "<alter> 不是整数半音: 0.5"
    );
    assert_eq!(
        MusicXmlError::UnsupportedBeatType { value: 3 }.to_string(),
        "<beat-type> 不是 2 的幂: 3"
    );
    assert_eq!(
        MusicXmlError::InvalidTempo {
            text: "abc".to_owned()
        }
        .to_string(),
        "<sound tempo> 非法: abc"
    );
}

#[test]
fn arbitrary_bytes_never_panic() {
    // 数的是"跑了几次 parse"（单位：次调用）。任何一次 panic 都会让本测试失败。
    let mut runs: usize = 0;
    for (_, bytes) in FIXTURES {
        // ① 逐步截断：每个前缀都是一个可能非法但必须不 panic 的输入。
        for cut in (0..bytes.len()).step_by(5) {
            let _ = parse_musicxml(&bytes[..cut]);
            runs += 1;
        }
        // ② 逐字节翻转：把某处改成 0x00 / '&' / '<' / 0xff。
        let mut copy = bytes.to_vec();
        for index in (0..bytes.len()).step_by(13) {
            for replacement in [0x00u8, b'&', b'<', 0xff] {
                copy[index] = replacement;
                let _ = parse_musicxml(&copy);
                runs += 1;
            }
            copy[index] = bytes[index];
        }
        // ③ 插入一个 `<`：制造新的（通常未闭合的）标签边界。
        let mut inserted = bytes.to_vec();
        for index in (0..bytes.len()).step_by(97) {
            inserted.insert(index, b'<');
            let _ = parse_musicxml(&inserted);
            runs += 1;
            inserted.remove(index);
        }
    }
    // ④ 病态输入（含深嵌套上限与算术边界的邻居）。
    let deep: String = format!(
        "<score-partwise>{}{}",
        "<x>".repeat(MAX_DEPTH + 4),
        "</x>".repeat(MAX_DEPTH + 4)
    );
    let pathological: Vec<&[u8]> = vec![
        b"",
        b" ",
        b"<",
        b">",
        b"<>",
        b"</>",
        b"</a>",
        b"<a",
        b"<!",
        b"<!--",
        b"<?",
        b"<![CDATA[",
        b"<score-partwise",
        b"<score-partwise>",
        b"&amp;",
        b"\xff\xfe\x00\x00",
        b"\xef\xbb\xbf<score-partwise></score-partwise>",
        deep.as_bytes(),
        b"<score-partwise><part id='P'><measure><attributes><divisions>-1</divisions>\
          </attributes></measure></part></score-partwise>",
        b"<score-partwise><part id='P'><measure><note><pitch><step>H</step><octave>4</octave>\
          </pitch><duration>1</duration></note></measure></part></score-partwise>",
        b"<score-partwise><part id='P'><measure><note><pitch><step>C</step><octave>4</octave>\
          </pitch><duration>1</duration><voice>99999</voice></note></measure></part>\
          </score-partwise>",
        b"<score-partwise><part id='P'><measure><time><beats>4</beats><beat-type>3</beat-type>\
          </time></measure></part></score-partwise>",
        b"<score-partwise><part id='P'><measure><direction><sound tempo='0'/></direction>\
          </measure></part></score-partwise>",
        b"<score-partwise><part id='P'><measure><attributes><divisions>1</divisions></attributes>\
          <note><pitch><step>C</step><octave>4</octave></pitch><duration>9223372036854775808\
          </duration></note></measure></part></score-partwise>",
    ];
    for bytes in pathological {
        let _ = parse_musicxml(bytes);
        runs += 1;
    }

    // 判据本身是"没 panic"；这个数字让"到底跑了多少次"可复核。
    println!("arbitrary_bytes_never_panic: runs={runs}");
    assert!(runs >= 5_000, "探针只跑了 {runs} 次，样本太少");
}

// ---------------------------------------------------------------------------
// `.mxl`（ZIP/deflate 容器）：代价与路线
//
// 本票**不**实现 `.mxl`（inflate 需依赖或有规模的手写解码器；
// `docs/ledger/integration-rulings-notes.md:37-38` 已裁决另立票）。
// 下面三条判据把"代价"与"路线"钉成会变红的字面值，并**不**引入任何依赖。
// ---------------------------------------------------------------------------

/// ZIP local file header 的字段（APPNOTE 4.3.7 的 local file header 布局）。
struct LocalEntry<'a> {
    /// 条目名（UTF-8，本夹具全是 ASCII）。
    name: &'a str,
    /// 压缩法：0 = stored，8 = deflate。
    method: u16,
    /// 未压缩内容的 CRC-32（IEEE 802.3，反射，多项式 `0xEDB88320`）。
    crc32: u32,
    /// 压缩后字节数（数据区长度）。
    compressed: u32,
    /// 未压缩字节数（**声明值**）。
    uncompressed: u32,
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// 按顺序读 local file header。**不解压**，因此本文件不需要 inflate 依赖。
///
/// 遇到非 `PK\x03\x04`（= central directory 或尾随字节）就停：本夹具没有 data descriptor，
/// 所以"下一条 local header"恰好跟着上一条的数据区。
fn local_entries(bytes: &[u8]) -> Vec<LocalEntry<'_>> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    while bytes.get(pos..pos + 4) == Some(b"PK\x03\x04") {
        if bytes.len() < pos + 30 {
            break;
        }
        let method = le16(bytes, pos + 8);
        let crc32 = le32(bytes, pos + 14);
        let compressed = le32(bytes, pos + 18);
        let uncompressed = le32(bytes, pos + 22);
        let name_len = usize::from(le16(bytes, pos + 26));
        let extra_len = usize::from(le16(bytes, pos + 28));
        let Some(raw_name) = bytes.get(pos + 30..pos + 30 + name_len) else {
            break;
        };
        let Ok(name) = core::str::from_utf8(raw_name) else {
            break;
        };
        entries.push(LocalEntry {
            name,
            method,
            crc32,
            compressed,
            uncompressed,
        });
        let next = pos + 30 + name_len + extra_len + compressed as usize;
        if next <= pos {
            break;
        }
        pos = next;
    }
    entries
}

/// CRC-32（IEEE 802.3，反射多项式 `0xEDB88320`）—— 容器**自己**的完整性字段。
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn mxl_container_is_rejected_at_the_zip_header_not_by_a_parser_bug() {
    // 字面读数：本夹具第 0 个 local file header 长 52 字节（30 + 条目名 22 + 额外字段 0）；
    // 它的 CRC-32 字段（偏移 14..18）里 0xae 出现在偏移 17 ⇒ 不是合法 UTF-8
    // ⇒ parser 在**任何压缩字节之前**就停了（`score.xml` 的数据区从偏移 195 开始）。
    assert_eq!(HANDMADE_MXL.len(), 1435);
    assert_eq!(&HANDMADE_MXL[..4], b"PK\x03\x04");
    assert_eq!(HANDMADE_MXL[17], 0xae);
    assert_eq!(
        parse_musicxml(HANDMADE_MXL),
        Err(MusicXmlError::InvalidUtf8 { offset: 17 })
    );
    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(parse_musicxml(HANDMADE_MXL), parse_musicxml(HANDMADE_MXL));
    // ⛔ 不主张这里是"最好的报错"：它只是**今天**的读数（容器层拦住了文本层）。
}

#[test]
fn the_existing_zip_reader_rejects_the_mxl_container_before_any_name_check() {
    // 路线 C 的实测：`yeban_model::container::read_container` 在**第一个**条目上就按压缩法拒绝
    // （`crates/yeban-model/src/container/zip.rs:486-490` 的 (3.1)），
    // 因此"复用 `.yeban` 容器的 ZIP 读取器来读 `.mxl`"这条路今天**不通**。
    //
    // ⚠️ 这钉的是**今天的读数**，不是承诺：若后来有票让 `read_zip` 支持 deflate，
    // 本判据会变红 —— 那时应当**改写**本判据（记录新路线），⛔ 不要删掉它。
    assert_eq!(
        read_container(HANDMADE_MXL, &ContainerLimits::default()),
        Err(ContainerError::UnsupportedCompression {
            index: 0,
            method: 8
        })
    );
}

#[test]
fn mxl_cost_is_pinned_by_the_container_fields_without_inflating() {
    let entries = local_entries(HANDMADE_MXL);
    assert_eq!(entries.len(), 2, "本夹具是 2 个条目的容器");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec!["META-INF/container.xml", "score.xml"]);
    // 2/2 都是 deflate ⇒ 只会读 `stored` 的读取器**一个条目**都读不出（路线 C 的根因）。
    assert!(entries.iter().all(|entry| entry.method == 8));

    // 条目 0：`META-INF/container.xml`（146 → 104 字节）。
    assert_eq!(entries[0].crc32, 0xae69_681f);
    assert_eq!((entries[0].uncompressed, entries[0].compressed), (146, 104));
    // 条目 1：`score.xml`（2716 → 1095 字节）。
    assert_eq!(entries[1].crc32, 0xcbb0_05a0);
    assert_eq!(
        (entries[1].uncompressed, entries[1].compressed),
        (2716, 1095)
    );

    // ⭐ 不解压也能证明"膨胀结果与纯文本夹具逐字节相同"：用容器**自己**的 CRC-32 与尺寸字段。
    // 于是新增的成本只可能是"容器 + inflate"，不可能来自格式差异。
    assert_text_fixture_is_lf(
        "handmade_mvp_partwise",
        HANDMADE_MVP,
        entries[1].uncompressed as usize,
    );
    assert_eq!(crc32(HANDMADE_MVP), entries[1].crc32);
    // 压缩比（无量纲）：2716 / 1095 = 2.48。
    assert!(entries[1].uncompressed > entries[1].compressed);
    // 同一份字节两次读出的字段相同（容器层也是确定性 [ARCH-DET-001]）。
    assert_eq!(
        local_entries(HANDMADE_MXL)
            .iter()
            .map(|entry| (entry.name, entry.method, entry.crc32))
            .collect::<Vec<_>>(),
        entries
            .iter()
            .map(|entry| (entry.name, entry.method, entry.crc32))
            .collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// `.mxl`（ZIP/deflate 容器）：**只读导入**（本票新增）
//
// 上面三条判据钉的是**代价与拒绝**（上一票 `a29d280`）。下面这些钉的是导入本身：
// `parse_mxl` 必须把容器解开，并交出与纯文本**同一个** `MusicXmlScore`。
// 容器要么是**独立生产者**（CPython `zipfile` / `zlib`）写的已提交夹具，
// 要么由**判据自己**拼（`build_zip`）⇒ 受测代码不是自己的裁判。
// ---------------------------------------------------------------------------

/// 判据侧的 ZIP 条目：**每个字段都可改** ⇒ 能造出"字段与数据不符"的容器。
struct ZipEntrySpec {
    name: Vec<u8>,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u32,
    uncompressed: u32,
    body: Vec<u8>,
}

impl ZipEntrySpec {
    /// 压缩法 **0**（stored）的条目：数据区就是载荷本身。
    fn stored(name: &str, payload: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            flags: 0,
            method: 0,
            crc: crc32(payload),
            compressed: payload.len() as u32,
            uncompressed: payload.len() as u32,
            body: payload.to_vec(),
        }
    }

    /// 压缩法 **8**（deflate）的条目，其 DEFLATE 流**只用一个 stored 块**（`BTYPE=00`）。
    ///
    /// ⛔ 这是判据侧的编码器：它不调用受测的解码器，因此"能读回来"不是同义反复。
    fn deflate_stored(name: &str, payload: &[u8]) -> Self {
        let body = deflate_stored_block(payload);
        Self {
            name: name.as_bytes().to_vec(),
            flags: 0,
            method: 8,
            crc: crc32(payload),
            compressed: body.len() as u32,
            uncompressed: payload.len() as u32,
            body,
        }
    }
}

/// 一个 stored 块（`BFINAL=1` / `BTYPE=00`）的 **raw DEFLATE** 流（RFC 1951 §3.2.4）。
fn deflate_stored_block(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 0xffff, "单个 stored 块的 LEN 是 16 位");
    let mut out = vec![0x01u8]; // bit0 = BFINAL = 1，bit1..2 = BTYPE = 00（低位先出）
    let length = payload.len() as u16;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&(!length).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// 判据侧的 ZIP 写出器（APPNOTE 的 local file header / central directory / EOCD 三节）。
///
/// `total_override` 用来伪造 EOCD 里的条目数（ZIP64 标记 `0xFFFF` 就靠它）。
fn build_zip(entries: &[ZipEntrySpec], total_override: Option<u16>) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for entry in entries {
        let offset = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&entry.flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&entry.crc.to_le_bytes());
        out.extend_from_slice(&entry.compressed.to_le_bytes());
        out.extend_from_slice(&entry.uncompressed.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&entry.name);
        out.extend_from_slice(&entry.body);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&entry.flags.to_le_bytes());
        central.extend_from_slice(&entry.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&entry.crc.to_le_bytes());
        central.extend_from_slice(&entry.compressed.to_le_bytes());
        central.extend_from_slice(&entry.uncompressed.to_le_bytes());
        central.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&entry.name);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    let total = total_override.unwrap_or(entries.len() as u16);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // central directory disk
    out.extend_from_slice(&total.to_le_bytes()); // 本盘条目数
    out.extend_from_slice(&total.to_le_bytes()); // 总条目数
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

/// 一份最小的 OPC `META-INF/container.xml`（形状与已提交夹具相同，只换 `full-path`）。
fn container_xml(full_path: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<container>\n  <rootfiles>\n    \
         <rootfile full-path=\"{full_path}\">\n    </rootfile>\n  </rootfiles>\n</container>\n"
    )
    .into_bytes()
}

/// 与 [`local_entries`] 同一遍 local header 扫描，但给出每个条目的**数据区**。
///
/// 为什么单独一支（而不是改 `local_entries`）：上面三条 mxl 判据读的是**同一份夹具**，
/// 本票不动它们的形态。
fn local_bodies(bytes: &[u8]) -> Vec<&[u8]> {
    let mut bodies = Vec::new();
    let mut pos = 0usize;
    while bytes.get(pos..pos + 4) == Some(b"PK\x03\x04") {
        if bytes.len() < pos + 30 {
            break;
        }
        let compressed = le32(bytes, pos + 18) as usize;
        let name_len = usize::from(le16(bytes, pos + 26));
        let extra_len = usize::from(le16(bytes, pos + 28));
        let start = pos + 30 + name_len + extra_len;
        let Some(body) = bytes.get(start..start + compressed) else {
            break;
        };
        if start + compressed <= pos {
            break;
        }
        bodies.push(body);
        pos = start + compressed;
    }
    bodies
}

/// 一个**中央目录**条目的字面字段（APPNOTE 4.3.12）。
///
/// 判据单位：本结构只服务"data descriptor"这一条判据 —— 它要证明**权威**字段（CRC / 尺寸）
/// 在中央目录里，而本地头那三个字段是 0。
struct CentralEntry<'a> {
    name: &'a [u8],
    flags: u16,
    crc32: u32,
    compressed: u32,
    uncompressed: u32,
    local_offset: u32,
}

/// 从文件尾的 EOCD（APPNOTE 4.3.16）走进中央目录，逐条读固定 46 字节 + 条目名。
///
/// ⚠️ 与 [`local_entries`] 分开：那支读**本地头**（证明容器字段），本支读**中央目录**
/// （`parse_mxl` 按这份的尺寸 / CRC 切数据区）。
fn central_entries(bytes: &[u8]) -> Vec<CentralEntry<'_>> {
    let Some(eocd) = bytes.windows(4).rposition(|window| window == b"PK\x05\x06") else {
        return Vec::new();
    };
    let total = usize::from(le16(bytes, eocd + 10));
    let mut pos = le32(bytes, eocd + 16) as usize;
    let mut entries = Vec::new();
    for _ in 0..total {
        if bytes.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            break;
        }
        let name_len = usize::from(le16(bytes, pos + 28));
        let extra_len = usize::from(le16(bytes, pos + 30));
        let comment_len = usize::from(le16(bytes, pos + 32));
        let Some(name) = bytes.get(pos + 46..pos + 46 + name_len) else {
            break;
        };
        entries.push(CentralEntry {
            name,
            flags: le16(bytes, pos + 8),
            crc32: le32(bytes, pos + 16),
            compressed: le32(bytes, pos + 20),
            uncompressed: le32(bytes, pos + 24),
            local_offset: le32(bytes, pos + 42),
        });
        pos += 46 + name_len + extra_len + comment_len;
    }
    entries
}

/// 给一个**还没有注释**的容器补一段 EOCD 注释（同时把 EOCD 的注释长度字段改成它的长度）。
fn append_eocd_comment(zip: &mut Vec<u8>, comment: &[u8]) {
    let eocd = zip.len() - 22;
    assert_eq!(
        &zip[eocd..eocd + 4],
        b"PK\x05\x06",
        "EOCD 必须正好在最后 22 字节"
    );
    assert_eq!(
        (le16(zip, eocd + 20), zip.len()),
        (0, eocd + 22),
        "本助手只接受还没有注释的容器"
    );
    zip[eocd + 20..eocd + 22].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    zip.extend_from_slice(comment);
}

/// 读一个 raw DEFLATE 流的**首块**类型：返回 `(BFINAL, BTYPE)`（RFC 1951 §3.1.1 的低位先出）。
fn first_deflate_block(body: &[u8]) -> (u8, u8) {
    let byte = body.first().copied().unwrap_or(0);
    (byte & 1, (byte >> 1) & 0b11)
}

#[test]
fn mxl_report_api_returns_the_same_receipt_as_the_text_layer() {
    let (text_score, text_report) =
        parse_musicxml_with_report(HANDMADE_MVP).expect("纯文本夹具必须可读");
    let (mxl_score, mxl_report) =
        parse_mxl_with_report(HANDMADE_MXL).expect("dynamic Huffman 容器必须可读");
    assert_eq!(
        mxl_score, text_score,
        "容器导入与纯文本解析必须是同一个 score"
    );
    assert_eq!(mxl_report, text_report, "容器层必须原样透传文本层回执");
}

#[test]
fn mxl_container_imports_the_same_score_as_the_plain_text() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    // 两个已提交夹具的 score.xml 分别走 **dynamic**（BTYPE=2，`1435` 字节那份）与
    // **fixed**（BTYPE=1，`1533` 字节那份）Huffman 表 ⇒ 两条码表路径都必须可用。
    let dynamic = parse_mxl(HANDMADE_MXL).expect("dynamic Huffman 容器必须可读");
    let fixed = parse_mxl(HANDMADE_MXL_FIXED).expect("fixed Huffman 容器必须可读");
    assert_eq!(dynamic, text, "容器导入与纯文本解析必须是同一个 score");
    assert_eq!(fixed, text, "换一张 Huffman 表不该改变 score");

    // 字面读数（单位写清）：divisions=4（每四分音符 4 单位）、音符条目数=4、部件 id=P1。
    assert_eq!(dynamic.divisions, 4);
    assert_eq!(dynamic.note_count(), 4);
    assert_eq!(dynamic.parts[0].id, "P1");
    assert_eq!(dynamic.parts[0].name, "Handmade MVP");
    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(parse_mxl(HANDMADE_MXL), Ok(dynamic));
}

#[test]
fn mxl_import_readings_are_pinned_by_listing_the_containers() {
    // 两个夹具都是 **2** 个条目、**2/2** deflate；`score.xml` 的载荷就是纯文本夹具
    // （用容器**自己**的 CRC-32 与未压缩长度核对 ⇒ 不需要相信本模块的 inflate）。
    // `compressed` 是**实测**读数：1435 那份 1095 字节、1533 那份 1193 字节。
    for (name, bytes, compressed_score, btype) in [
        ("handmade_mvp_partwise.mxl", HANDMADE_MXL, 1095u32, 2u8),
        (
            "handmade_mvp_partwise_deflate_fixed.mxl",
            HANDMADE_MXL_FIXED,
            1193,
            1,
        ),
    ] {
        let entries = local_entries(bytes);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name).collect();
        assert_eq!(names, vec!["META-INF/container.xml", "score.xml"], "{name}");
        assert_eq!(
            entries.len(),
            2,
            "{name}: 容器恰好 2 个条目（少于 1 个时下面的 method 断言恒真）"
        );
        assert!(entries.iter().all(|entry| entry.method == 8), "{name}");
        assert_eq!(entries[0].crc32, 0xae69_681f, "{name} 的 container.xml");
        assert_eq!(
            (entries[0].uncompressed, entries[0].compressed),
            (146, 104),
            "{name}"
        );
        assert_eq!(entries[1].crc32, crc32(HANDMADE_MVP), "{name} 的 score.xml");
        assert_eq!(
            (entries[1].uncompressed, entries[1].compressed),
            (2716, compressed_score),
            "{name}"
        );
        // 首块的 BTYPE 是**逐位**读出来的（不是本模块说的，是判据自己数的）。
        let bodies = local_bodies(bytes);
        assert_eq!(bodies.len(), 2, "{name}");
        assert_eq!(
            first_deflate_block(bodies[1]),
            (1, btype),
            "{name} 的 score.xml 首块"
        );
    }
}

#[test]
fn mxl_data_descriptor_container_is_read_from_the_central_directory() {
    // ## 量什么（单位 = 字节 / 条目数）
    //
    // 夹具 `handmade_mvp_partwise_data_descriptor.mxl`（`1467` 字节）由 CPython `zipfile`
    // 在**不可 seek** 的输出上写 ⇒ 真 data descriptor 形态：
    // 两份头都置 general purpose flag 的 **bit 3**（`0x0008`），本地头的
    // `(CRC-32, 压缩长度, 未压缩长度)` 三个字段**全是 0**，真值写在数据区**之后**的
    // 16 字节描述符里（`PK\x07\x08` + 3 个 `u32` 小端）。⇒ 只信本地头的读取器连数据区都切不出来。
    let bytes = HANDMADE_MXL_DATA_DESCRIPTOR;
    let centrals = central_entries(bytes);
    assert_eq!(centrals.len(), 2, "中央目录声明 2 个条目");
    let names: Vec<&[u8]> = centrals.iter().map(|entry| entry.name).collect();
    assert_eq!(
        names,
        vec![
            b"META-INF/container.xml".as_slice(),
            b"score.xml".as_slice()
        ]
    );

    let mut descriptor_offsets = Vec::new();
    for (index, entry) in centrals.iter().enumerate() {
        assert_eq!(
            entry.flags & 0x0008,
            0x0008,
            "第 {index} 个条目的**中央**头必须置 bit 3（否则本判据没在测 data descriptor）"
        );
        let at = entry.local_offset as usize;
        assert_eq!(
            le16(bytes, at + 6) & 0x0008,
            0x0008,
            "第 {index} 个条目的**本地**头必须置 bit 3"
        );
        assert_eq!(
            (
                le32(bytes, at + 14),
                le32(bytes, at + 18),
                le32(bytes, at + 22)
            ),
            (0, 0, 0),
            "第 {index} 个条目的本地头三个字段全是 0 —— 真值在数据之后"
        );
        // 数据区之后就是描述符：签名 + 与中央目录**逐字段相同**的 CRC / 两个长度。
        let after = at
            + 30
            + usize::from(le16(bytes, at + 26))
            + usize::from(le16(bytes, at + 28))
            + entry.compressed as usize;
        assert_eq!(
            &bytes[after..after + 4],
            b"PK\x07\x08",
            "第 {index} 个条目的数据区之后必须是 data descriptor 签名"
        );
        assert_eq!(
            le32(bytes, after + 4),
            entry.crc32,
            "第 {index} 个条目的 CRC-32"
        );
        assert_eq!(
            le32(bytes, after + 8),
            entry.compressed,
            "第 {index} 个条目的压缩长度"
        );
        assert_eq!(
            le32(bytes, after + 12),
            entry.uncompressed,
            "第 {index} 个条目的未压缩长度"
        );
        descriptor_offsets.push(after);
    }
    // 条目 0 的数据区 [52, 156) 之后紧跟 16 字节描述符，下一条本地头落在 172 ⇒ 描述符长度是 **16**。
    assert_eq!(
        (descriptor_offsets[0], centrals[1].local_offset as usize),
        (156, 172),
        "描述符 16 字节（4 签名 + 3×u32）"
    );

    // ## 接受：同一个 score
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    assert_eq!(parse_mxl(bytes), Ok(text.clone()));
    // 中央目录声明的载荷就是纯文本夹具本身（⇒ 不接受"少读/多读"）。
    assert_text_fixture_is_lf(
        "handmade_mvp_partwise",
        HANDMADE_MVP,
        centrals[1].uncompressed as usize,
    );
    assert_eq!(centrals[1].crc32, crc32(HANDMADE_MVP));

    // ## 描述符**不是**权威字段：把条目 0 描述符的三个字段全改成 `0xff`，读取结果不变。
    // （`MxlError` 的字段以中央目录为准；模块文档的"尺寸与 CRC 一律以中央目录为准"这一句靠本条钉住。）
    let mut tampered = bytes.to_vec();
    let after = descriptor_offsets[0];
    tampered[after + 4..after + 16].copy_from_slice(&[0xff; 12]);
    assert_eq!(
        parse_mxl(&tampered),
        Ok(text.clone()),
        "描述符里的三个字段不是权威读数"
    );

    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(parse_mxl(bytes), parse_mxl(bytes));
}

#[test]
fn mxl_multiblock_deflate_stream_is_read_to_its_last_block() {
    // ## 量什么（单位 = 字节 / 块）
    //
    // 夹具 `handmade_mvp_partwise_multiblock.mxl`（`1487` 字节）的 `score.xml` 流由
    // `zlib.compressobj` + `Z_FULL_FLUSH` 产出 ⇒ **3** 个顶层块：
    // `dynamic BFINAL=0` / `stored BFINAL=0 LEN=0` / `dynamic BFINAL=1`
    // （块数与位边界由本机手写的 raw-DEFLATE 块走查读出，配方见 `tests/fixtures/README.md` 第 8 节）。
    // 第 1 块在**位** 6684 结束（不是字节边界）⇒ 也钉住 stored 块之前的 `align_to_byte`。
    let bodies = local_bodies(HANDMADE_MXL_MULTIBLOCK);
    assert_eq!(bodies.len(), 2, "本夹具是 2 个条目");
    // 首块 `BFINAL=0` ⇒ "读完一块就返回"的读取器必然拿不到 2716 字节。
    assert_eq!(first_deflate_block(bodies[1]), (0, 2), "score.xml 的首块");
    assert_eq!(bodies[1].len(), 1147, "score.xml 压缩后 1147 字节");
    // 对照臂：同一容器里的 `container.xml` 仍是**单块**固定表（不是所有条目都多块）。
    assert_eq!(
        first_deflate_block(bodies[0]),
        (1, 1),
        "container.xml 的首块"
    );

    // ## 接受：同一个 score。中间那个 `stored` 块的 `LEN`/`NLEN` 互补检查（RFC 1951 §3.2.4）
    // 因此在返回 2716 字节**之前**必须先通过。
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    assert_eq!(parse_mxl(HANDMADE_MXL_MULTIBLOCK), Ok(text.clone()));
    let centrals = central_entries(HANDMADE_MXL_MULTIBLOCK);
    assert_eq!(centrals[1].uncompressed, 2716, "中央目录声明的未压缩长度");
    assert_eq!(centrals[1].crc32, crc32(HANDMADE_MVP));

    // 确定性 [ARCH-DET-001]。
    assert_eq!(
        parse_mxl(HANDMADE_MXL_MULTIBLOCK),
        parse_mxl(HANDMADE_MXL_MULTIBLOCK)
    );
}

#[test]
fn mxl_long_range_match_needs_the_full_32_kib_window() {
    // ## 量什么（单位 = 字节）
    //
    // `score.xml` 的 DEFLATE 流里有一次距离 **32506** 字节的匹配：258 字节的**非周期**串 `Z`
    // 在载荷里出现两次，两次的起点相距 `32506`（配方见 `tests/fixtures/README.md` 第 9 节）。
    // `32506` 是 CPython `zlib` 在 `windowBits=15` 下的最大可用距离
    // （`32768 - MIN_LOOKAHEAD(262)`）⇒ 这是**独立生产者**今天能给出的最远匹配。
    //
    // ⇒ 只认 16 KiB（或更小）窗口的解码器在这一条上必然 `Err`：`back > MAX_WINDOW` 开火，
    // 报 `InvalidDeflate { detail: "匹配距离超过 32 KiB 窗口" }`。⚠️ 本判据是
    // `src/mxl/inflate.rs` 的 `MAX_WINDOW` 的**唯一**集成证据：本票之前那 4 份 `.mxl` 夹具的
    // **8 个** DEFLATE 流的最远匹配距离是 **1881 / 1881 / 1881 / 1187**（`score.xml`）与
    // 4×**95**（`container.xml`）字节（量法 = 手写 raw-DEFLATE 走查器）
    // ⇒ 在本票之前，`MAX_WINDOW` 从 `32768` 降到 `2048` 不会让任何判据变红。
    //
    // 载荷 = 纯文本夹具 + 一段长注释 ⇒ 注释被 XML 层跳过 ⇒ `score` 与纯文本夹具相同。
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    assert_eq!(
        parse_mxl(HANDMADE_MXL_LONG_MATCH),
        Ok(text),
        "长距离载体必须解出与纯文本夹具同一个 score"
    );

    // 容器字段（逐项字面读数；单位 = 字节）。第 1 个条目 179 → 131、第 2 个 35487 → 1316。
    let entries = local_entries(HANDMADE_MXL_LONG_MATCH);
    assert_eq!(entries.len(), 2, "本夹具是 2 个条目的容器");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec!["META-INF/container.xml", "score.xml"]);
    assert!(entries.iter().all(|entry| entry.method == 8));
    assert_eq!(entries[0].crc32, 0x8a9f_eb2b);
    assert_eq!((entries[0].uncompressed, entries[0].compressed), (179, 131));
    assert_eq!(entries[1].crc32, 0x44f2_4fca);
    assert_eq!(
        (entries[1].uncompressed, entries[1].compressed),
        (35487, 1316)
    );
    // 压缩比（无量纲）：35487 / 1316 = 26.9 ⇒ 载荷的绝大部分是**距离 1** 的 `'a'` 匹配，
    // 长距离只出现在 `Z` 的第二次出现处（258 字节）。
    assert!(
        entries[1].uncompressed > 20 * entries[1].compressed,
        "长距离夹具的压缩比必须 ≳ 20"
    );

    // 首块是 dynamic（`(BFINAL, BTYPE) = (1, 2)`）—— 远匹配**不是**靠 stored 块造出来的。
    let bodies = local_bodies(HANDMADE_MXL_LONG_MATCH);
    assert_eq!(bodies.len(), 2, "本夹具是 2 个条目");
    assert_eq!(first_deflate_block(bodies[1]), (1, 2), "score.xml 的首块");

    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(
        parse_mxl(HANDMADE_MXL_LONG_MATCH),
        parse_mxl(HANDMADE_MXL_LONG_MATCH)
    );
}

#[test]
fn mxl_rootfile_path_is_followed_and_its_absence_is_explicit() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);

    // ① 根文件名**不是猜的**：container.xml 指向 `nested/part.xml`，条目也在那儿。
    let nested = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("nested/part.xml")),
            ZipEntrySpec::stored("nested/part.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(parse_mxl(&nested), Ok(text));

    // ② full-path 指向的条目不存在 ⇒ 明确 Err（⛔ 不回退成"唯一的 xml 条目就是根文件"）。
    let missing = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("absent.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&missing),
        Err(MxlError::MissingRootFile {
            path: "absent.xml".to_owned()
        })
    );

    // ③ 没有 container.xml ⇒ 明确 Err（OPC 要求根文件由它指定）。
    let no_container = build_zip(&[ZipEntrySpec::stored("score.xml", HANDMADE_MVP)], None);
    assert_eq!(parse_mxl(&no_container), Err(MxlError::NoContainer));

    // ④ container.xml 里没有 <rootfile> ⇒ 明确 Err。
    let no_rootfile = build_zip(
        &[
            ZipEntrySpec::stored(
                "META-INF/container.xml",
                b"<container><rootfiles/></container>",
            ),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(parse_mxl(&no_rootfile), Err(MxlError::NoRootFile));
}

#[test]
fn mxl_container_field_mismatches_are_rejected_by_name() {
    let container = container_xml("score.xml");
    let wrap = |spec: ZipEntrySpec| {
        build_zip(
            &[
                ZipEntrySpec::stored("META-INF/container.xml", &container),
                spec,
            ],
            None,
        )
    };

    // ① CRC-32 与数据不符 ⇒ 报**两个**读数（声明的与实际算出的）。
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.crc ^= 1;
    assert_eq!(
        parse_mxl(&wrap(spec)),
        Err(MxlError::CrcMismatch {
            name: "score.xml".to_owned(),
            declared: crc32(HANDMADE_MVP) ^ 1,
            actual: crc32(HANDMADE_MVP),
        })
    );

    // ② 声明的未压缩长度与载荷不符。
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.uncompressed -= 1;
    assert_eq!(
        parse_mxl(&wrap(spec)),
        Err(MxlError::SizeMismatch {
            name: "score.xml".to_owned(),
            declared: 2715,
            actual: 2716,
        })
    );

    // ③ 压缩法不是 0/8 ⇒ 点名压缩法（12 = bzip2）。
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.method = 12;
    assert_eq!(
        parse_mxl(&wrap(spec)),
        Err(MxlError::UnsupportedCompression {
            name: "score.xml".to_owned(),
            method: 12,
        })
    );

    // ④ 加密位（general purpose flag 的 bit 0）⇒ 明确拒绝，⛔ 不尝试解密。
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.flags = 0x0001;
    assert_eq!(
        parse_mxl(&wrap(spec)),
        Err(MxlError::Encrypted {
            name: "score.xml".to_owned()
        })
    );

    // ⑤ ZIP64 标记（EOCD 的条目数是 `0xFFFF`）⇒ 明确拒绝。
    let zip64 = build_zip(
        &[ZipEntrySpec::stored("score.xml", HANDMADE_MVP)],
        Some(0xffff),
    );
    assert_eq!(parse_mxl(&zip64), Err(MxlError::UnsupportedZip64));

    // ⑥ 不是容器 ⇒ NotZip（既不是 panic，也不是"文本层的 UTF-8 错误"）。
    assert_eq!(parse_mxl(HANDMADE_MVP), Err(MxlError::NotZip));
    assert_eq!(parse_mxl(b""), Err(MxlError::NotZip));

    // ⑦ 载荷是合法容器但**不是** MusicXML ⇒ 文本层的错误原样上传（⛔ 不吞掉）。
    let not_score = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", b"<score-timewise></score-timewise>"),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&not_score),
        Err(MxlError::MusicXml(MusicXmlError::UnsupportedRoot {
            root: "score-timewise".to_owned()
        }))
    );

    // ⑧ 压缩法是 deflate 但流本身非法 ⇒ 在文本层之前就报，且报的是 inflate 的**字面**偏移
    //    （`0x07` 的低 3 位是 `BFINAL=1` / `BTYPE=11` ⇒ 未定义的块类型）。
    let broken_stream = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec {
                name: b"score.xml".to_vec(),
                flags: 0,
                method: 8,
                crc: 0,
                compressed: 1,
                uncompressed: 1,
                body: vec![0x07],
            },
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&broken_stream),
        Err(MxlError::InvalidDeflate {
            offset: 1,
            detail: "块类型 3 未定义（RFC 1951 §3.2.3）",
        })
    );
}

#[test]
fn mxl_limits_stop_both_declared_and_actual_blowups() {
    let container = container_xml("score.xml");

    // ① 声明的未压缩长度超界 ⇒ **解压前**拒绝（第一项就是 container.xml 的 146 > 64）。
    let declared = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let tiny = MxlLimits {
        max_entry_bytes: 64,
        ..MxlLimits::default()
    };
    assert_eq!(
        parse_mxl_with_limits(&declared, &tiny),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 146,
            max: 64,
        })
    );

    // ② 声明**撒谎**：score.xml 声明 10 字节，DEFLATE 流实际膨胀到 2716 字节。
    //    上界（1024）在**每次写入前**检查 ⇒ 在上界处截停，⛔ 不是先把 2716 字节全读出来。
    let mut lying = ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP);
    lying.uncompressed = 10;
    let bomb = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            lying,
        ],
        None,
    );
    assert_eq!(
        parse_mxl_with_limits(
            &bomb,
            &MxlLimits {
                max_entry_bytes: 1024,
                ..MxlLimits::default()
            }
        ),
        Err(MxlError::InflatedTooLarge {
            name: "score.xml".to_owned(),
            max: 1024,
        })
    );

    // ③ 同一条流换个更大的上界就能读 ⇒ ②拒绝的是**上界**，不是流本身（对照臂）。
    assert_eq!(
        parse_mxl_with_limits(
            &bomb,
            &MxlLimits {
                max_entry_bytes: 4096,
                ..MxlLimits::default()
            }
        ),
        Err(MxlError::SizeMismatch {
            name: "score.xml".to_owned(),
            declared: 10,
            actual: 2716,
        })
    );

    // ④ 条目名长度上界（`META-INF/container.xml` 是 22 字节、上界 4）⇒ 在**读名字之前**拒绝。
    assert_eq!(
        parse_mxl_with_limits(
            &declared,
            &MxlLimits {
                max_name_bytes: 4,
                ..MxlLimits::default()
            }
        ),
        Err(MxlError::LimitExceeded {
            limit: "name_bytes",
            value: 22,
            max: 4,
        })
    );

    // ⑤ 条目数上界（中央目录声明 3 个、上界 2）⇒ 在**读目录之前**拒绝。
    let three = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
            ZipEntrySpec::stored("extra.xml", b"<x/>"),
        ],
        None,
    );
    assert_eq!(
        parse_mxl_with_limits(
            &three,
            &MxlLimits {
                max_entries: 2,
                ..MxlLimits::default()
            }
        ),
        Err(MxlError::LimitExceeded {
            limit: "entries",
            value: 3,
            max: 2,
        })
    );
}

#[test]
fn mxl_container_fuzz_never_panics() {
    // 6 个容器：5 个**已提交**夹具（dynamic / fixed / data descriptor / multiblock / 长距离匹配）
    // + 1 个判据自造（stored 条目 + stored DEFLATE 块）。
    // 对每个做**截断 / 翻转 / 插入**，只允许 Ok 或 Err。
    let built = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let containers: [(&str, &[u8]); 6] = [
        ("handmade_mvp_partwise.mxl", HANDMADE_MXL),
        (
            "handmade_mvp_partwise_deflate_fixed.mxl",
            HANDMADE_MXL_FIXED,
        ),
        (
            "handmade_mvp_partwise_data_descriptor.mxl",
            HANDMADE_MXL_DATA_DESCRIPTOR,
        ),
        (
            "handmade_mvp_partwise_multiblock.mxl",
            HANDMADE_MXL_MULTIBLOCK,
        ),
        (
            "handmade_mvp_partwise_long_match.mxl",
            HANDMADE_MXL_LONG_MATCH,
        ),
        ("built_stored_and_deflate_stored", &built),
    ];
    let mut runs = 0usize;
    let mut insertions = 0usize;
    for (name, bytes) in containers {
        assert!(
            parse_mxl(bytes).is_ok(),
            "{name} 在变形之前就必须是可读的（否则本判据没有意义）"
        );
        // ① 截断：每个前缀。
        for cut in 0..bytes.len() {
            let _ = parse_mxl(&bytes[..cut]);
            runs += 1;
        }
        // ② 翻转：单字节替换。
        for index in (0..bytes.len()).step_by(3) {
            for replacement in [0x00u8, 0xff, b'P', b'K'] {
                let mut copy = bytes.to_vec();
                copy[index] = replacement;
                let _ = parse_mxl(&copy);
                runs += 1;
            }
        }
        // ③ 插入：整体后移 ⇒ 中央目录 / 本地头的偏移字段与真实位置不再一致。
        for index in (0..bytes.len()).step_by(37) {
            for inserted in [0x00u8, 0xff, b'P'] {
                let mut copy = bytes.to_vec();
                copy.insert(index, inserted);
                let _ = parse_mxl(&copy);
                runs += 1;
                insertions += 1;
            }
        }
    }
    // 判据本身是"没 panic"；这两个数字让"三种变形到底跑了多少次"可复核。
    println!(
        "mxl_container_fuzz_never_panics: runs={runs} insertions={insertions} containers={}",
        containers.len()
    );
    assert!(runs >= 5_000, "探针只跑了 {runs} 次，样本太少");
    assert!(
        insertions >= 500,
        "插入这一种变形只跑了 {insertions} 次（模块文档声称做截断 / 翻转 / 插入）"
    );
}

// ---------------------------------------------------------------------------
// `<forward>`：T-FIX-2012322 已实现（时间推进）。
//
// 旧注（本票之前）：本票没有实现 `forward`，只把"被忽略的代价"钉成读数，
// 把红行交给下一票。本票（T-FIX-2012322）就是下一票：`on_end("forward")`
// 把 `<duration>` 换算成 tick 后前进 cursor，与 `backup` 对称；
// 空 `<forward/>` 与 `<duration>0</duration>` 不移动；`forward` 不再登记在
// `unsupported_elements` 里。本条按旧注的指示改写（不断言旧读数，不删除）。
//
// ⛔ 公开语料里没有 `forward` 用例：已提交的 5 个 W3C 夹具与 2 个自造夹具里
// `forward` 的出现次数都是 **0**（测法：对 `tests/fixtures/*.musicxml` 逐文件数
// `<forward>` 的出现次数，全部 0）⇒ 只能自造（本票纪律：夹具只许自造或公有领域）。
// ---------------------------------------------------------------------------

/// 自造夹具：`<forward>` 的三种形状（带 `duration` / `duration=0` / 没有 `duration`）。
///
/// 构造配方就在本函数里，没有第二个来源。`divisions=4` ⇒ 1 unit = 240 tick。
fn forward_fixture() -> Vec<u8> {
    concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" ",
        "\"http://www.musicxml.org/dtds/partwise.dtd\">\n",
        "<score-partwise version=\"4.0\">\n",
        "  <part-list><score-part id=\"P1\"><part-name>Forward</part-name></score-part></part-list>\n",
        "  <part id=\"P1\"><measure number=\"1\">\n",
        "    <attributes><divisions>4</divisions></attributes>\n",
        "    <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>1</voice></note>\n",
        "    <backup><duration>4</duration></backup>\n",
        "    <forward><duration>8</duration><voice>2</voice></forward>\n",
        "    <note><pitch><step>E</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>2</voice></note>\n",
        "    <forward><duration>0</duration></forward>\n",
        "    <forward/>\n",
        "    <note><pitch><step>G</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>2</voice></note>\n",
        "  </measure></part>\n",
        "</score-partwise>\n",
    )
    .as_bytes()
    .to_vec()
}

/// 判据（T-FIX-2012322 改写）: `<forward>` 按声明推进 cursor ⇒ 其后每个
/// `start_tick` 都对齐。
///
/// ## 量什么（单位 = tick，960 PPQ）
///
/// 夹具 `divisions=4` ⇒ 1 unit = 240 tick。`backup` 把 cursor 从 4 unit 送回 0；
/// 接着一个 `forward` 声明 8 unit（= 1920 tick）；再一个四分音符。
/// 读数 = 那个音符的 `start_tick`。
///
/// - C4 在 0；E4 在 1920（8 unit 推进）；G4 在 2880
///   （两个空 `forward` 不声明 duration，本来就不该移动 ⇒ 它们的读数不变）。
#[test]
fn forward_advances_cursor_and_later_ticks_align() {
    let bytes = forward_fixture();
    let score = parse("forward_fixture", &bytes);
    assert_eq!(score.divisions, 4, "夹具声明 divisions=4");
    let actual: Vec<(u64, u8, u16, u16, u64)> = score.parts[0].notes.iter().map(literal).collect();
    //（`<staff>` 在夹具里没有出现 ⇒ 三个音符的 staff 都是缺省值 1。）
    assert_eq!(
        actual,
        vec![
            (0, 60, 1, 1, 960),    // C4：四分音符
            (1920, 64, 2, 1, 960), // E4：forward 8 unit 推进后
            (2880, 67, 2, 1, 960), // G4：两个空 forward 不动 cursor
        ],
        "forward 按声明推进 cursor"
    );
    // `forward` 已实现，不再登记在"已知未实现"表里。
    assert!(
        score.unsupported_elements.is_empty(),
        "未实现表: {:?}",
        score.unsupported_elements
    );
    // 夹具里没有白名单外的元素。
    assert!(
        score.ignored_elements.is_empty(),
        "白名单外的元素: {:?}",
        score.ignored_elements
    );
    assert_eq!(score.tick_range(), Some((0, 3840)));
    // 确定性 [ARCH-DET-001]：同一份字节两次解析相同。
    assert_eq!(parse_musicxml(&bytes), Ok(score));
}

/// 自造夹具：`forward` + `transpose` + `grace` 同在一份谱里（T-FIX-2012322）。
///
/// 构造配方就在本函数里，没有第二个来源。`divisions=4` ⇒ 1 unit = 240 tick。
/// P1 是移调声部（`<transpose>` diatonic -1、chromatic -2 ⇒ 记谱音高减 2 半音）。
fn forward_transpose_grace_fixture() -> Vec<u8> {
    concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
",
        "<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" ",
        "\"http://www.musicxml.org/dtds/partwise.dtd\">
",
        "<score-partwise version=\"4.0\">
",
        "  <part-list><score-part id=\"P1\"><part-name>Clarinet</part-name></score-part></part-list>
",
        "  <part id=\"P1\"><measure number=\"1\">
",
        "    <attributes><divisions>4</divisions><transpose><diatonic>-1</diatonic><chromatic>-2</chromatic></transpose></attributes>
",
        "    <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>1</voice></note>
",
        "    <forward><duration>4</duration><voice>1</voice></forward>
",
        "    <note><pitch><step>E</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>1</voice></note>
",
        "    <note><grace/><pitch><step>G</step><octave>4</octave></pitch><voice>1</voice></note>
",
        "    <note><pitch><step>A</step><octave>4</octave></pitch><duration>4</duration>",
        "<voice>1</voice></note>
",
        "  </measure></part>
",
        "</score-partwise>
",
    )
    .as_bytes()
    .to_vec()
}

/// 判据（T-FIX-2012322）: `forward` / `transpose` / `grace` 同在一份谱里，
/// 导入后 tick 与音高逐项对齐。
///
/// 演算（`divisions=4` ⇒ 1 unit = 240 tick）：
/// - C4 记谱 → 实际 Bb3 = 58，start 0，时值 960；cursor → 960；
/// - forward 4 unit（= 960 tick）推进 ⇒ cursor → 1920；
/// - E4 记谱 → 实际 D4 = 62，start 1920，时值 960；cursor → 2880；
/// - grace G4 记谱 → 实际 F4 = 65，start 2880，时值 1 tick，不推进 cursor；
/// - A4 记谱 → 实际 G4 = 67，start 2880（与 grace 同起点），时值 960。
/// - `<diatonic>` 只影响拼写、不参与 key 计算，仍进 `ignored_elements`；
///   `forward` / `transpose` / `grace` / `chromatic` 均已实现，不再登记。
#[test]
fn forward_transpose_grace_fixture_aligns_ticks_and_pitches() {
    let bytes = forward_transpose_grace_fixture();
    let score = parse("forward_transpose_grace_fixture", &bytes);
    assert_eq!(score.divisions, 4, "夹具声明 divisions=4");
    let actual: Vec<(u64, u8, u16, u16, u64)> = score.parts[0].notes.iter().map(literal).collect();
    assert_eq!(
        actual,
        vec![
            (0, 58, 1, 1, 960),    // C4 记谱 → Bb3：移调 -2
            (1920, 62, 1, 1, 960), // E4 记谱 → D4：forward 推进后
            (2880, 65, 1, 1, 1),   // grace G4 记谱 → F4：发声 1 tick，不推进 cursor
            (2880, 67, 1, 1, 960), // A4 记谱 → G4：与 grace 同起点
        ],
        "forward/transpose/grace 逐项对齐"
    );
    assert!(
        score.unsupported_elements.is_empty(),
        "未实现表: {:?}",
        score.unsupported_elements
    );
    assert_eq!(
        score.ignored_elements.get("diatonic"),
        Some(&1),
        "diatonic 只影响拼写，仍登记为忽略"
    );
    assert_eq!(score.ignored_elements.len(), 1);
    assert_eq!(score.tick_range(), Some((0, 3840)));
    assert_eq!(parse_musicxml(&bytes), Ok(score));
}

#[test]
fn mxl_eocd_scan_honours_the_comment_length() {
    // EOCD 的注释是**任意字节**（APPNOTE 4.3.16）⇒ 注释里可以逐字节出现 `PK\x05\x06`。
    // 一个只认"从文件尾往前第一个签名"的扫描会被注释里的**假** EOCD 顶替。
    // 本条钉住 `find_eocd` 的 `pos + 22 + comment == 文件长度` 那一句。
    let mut bytes = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let expected = parse_mxl(&bytes).expect("加注释之前必须可读");
    // 24 字节的注释：4 字节假签名 + 20 个 0 ⇒ 假 EOCD 的条目数 / 目录尺寸 / 目录偏移全是 0。
    let mut comment = b"PK\x05\x06".to_vec();
    comment.extend_from_slice(&[0u8; 20]);
    append_eocd_comment(&mut bytes, &comment);
    assert_eq!(
        parse_mxl(&bytes),
        Ok(expected),
        "注释里的假 EOCD 不该顶替真的 EOCD"
    );
}

// ---------------------------------------------------------------------------
// 容器层：属性扫描的引号规则 / ZIP64 标记 / `MxlError::Malformed` 的字面读数（本票新增）
//
// 上面那一票把"能读的形状"钉住了（three shapes + 32 KiB 窗口）。本节补的是**容器层读数**
// 本身的三处缺口（量法见本节各判据的"量什么"）：
// ① 根文件的属性扫描器不按引号走 ⇒ 另一个属性的**值**能劫持根文件（**修**，见 (a)）；
// ② 条目字段里的 ZIP64 标记按调用方的上界报成三种不同读数（**修**，见 (b)）；
// ③ `MxlError::Malformed` 在全部测试里零引用 ⇒ 11 个构造点无一被判据约束（**补判据**，见 (c)）。
// ⛔ 本节不新增夹具文件：字节全部由判据**自己**拼（没有第二份来源、没有哈希要登记）。
// ---------------------------------------------------------------------------

/// 判据侧手拼的**中央目录条目头**（APPNOTE 4.3.12 的固定 46 字节）。
///
/// 只有三条长度字段可改，其余全 0（⇒ 尺寸 / CRC / 本地头偏移都不是 ZIP64 标记，
/// 压缩法 = 0）。偏移逐字段写在注释里，供 `Malformed` 的 `offset` 读数核对。
fn central_stub(name_len: u16, extra_len: u16, comment_len: u16) -> Vec<u8> {
    let mut head: Vec<u8> = b"PK\x01\x02".to_vec(); // 0..4 签名
    head.extend_from_slice(&[0u8; 24]); // 4..28 版本 / 标志 / 压缩法 / 时间 / CRC / 两个尺寸
    head.extend_from_slice(&name_len.to_le_bytes()); // 28..30 条目名长度
    head.extend_from_slice(&extra_len.to_le_bytes()); // 30..32 额外字段长度
    head.extend_from_slice(&comment_len.to_le_bytes()); // 32..34 注释长度
    head.extend_from_slice(&[0u8; 12]); // 34..46 盘号 / 属性 ×2 / 本地头偏移
    assert_eq!(head.len(), 46, "中央目录条目的固定部分是 46 字节");
    head
}

/// 判据侧手拼的 **EOCD**（APPNOTE 4.3.16 的固定 22 字节，注释长度恒为 0）。
fn eocd_tail(total: u16, size: u32, offset: u32) -> Vec<u8> {
    let mut tail: Vec<u8> = b"PK\x05\x06".to_vec(); // 0..4 签名
    tail.extend_from_slice(&0u16.to_le_bytes()); // 4..6 本盘号
    tail.extend_from_slice(&0u16.to_le_bytes()); // 6..8 中央目录所在盘号
    tail.extend_from_slice(&total.to_le_bytes()); // 8..10 本盘条目数
    tail.extend_from_slice(&total.to_le_bytes()); // 10..12 条目总数
    tail.extend_from_slice(&size.to_le_bytes()); // 12..16 中央目录尺寸
    tail.extend_from_slice(&offset.to_le_bytes()); // 16..20 中央目录偏移
    tail.extend_from_slice(&0u16.to_le_bytes()); // 20..22 注释长度
    assert_eq!(tail.len(), 22, "EOCD 的固定部分是 22 字节");
    tail
}

/// 判据（本票新增，**(a)**）：`full-path` 只认**引号之外**的属性名。
///
/// ## 补的是哪个缺口（本票实测）
///
/// `attribute`（现位于 `src/mxl.rs` 第 581 行那一带）原先用 `windows` 找子串，
/// **不跟引号状态**。于是 `note="full-path='backup.xml'"` 这种"另一个属性的**值**"里的
/// 文本被当成属性读 ⇒ 容器里**存在**的 `backup.xml` 被静默当成根文件：
/// 同一份字节，本模块与符合规范的读取器读出**不同**的乐谱（⛔ 不是"报错"，是"读错"）。
///
/// ## 量什么（单位 = 部件名 / 一个 `Err` 值）
///
/// ① 诱饵 `backup.xml` 与真载荷 `score.xml` 的 `part-name` 分别是 `Decoy Part` 与
/// `Handmade MVP`（各 1 个字符串）⇒ "读错"与"读对"的读数**不同**。
/// ② 四条容器各断言**一个** `Result`（三 Ok 一 Err）。
/// ③ 劫持目标**不存在**的那条断言 `MissingRootFile` 的路径载荷（1 个字符串）。
#[test]
fn mxl_rootfile_attribute_is_not_read_from_another_attribute_value() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    // 诱饵：同一份 XML，只换部件名。它必须**自己可读**，否则"读错"会退化成"报错"。
    let decoy = String::from_utf8(HANDMADE_MVP.to_vec())
        .expect("自造夹具是 UTF-8")
        .replace("Handmade MVP", "Decoy Part");
    assert_ne!(decoy.as_bytes(), HANDMADE_MVP, "诱饵必须与真载荷不同");
    assert_eq!(
        parse("decoy", decoy.as_bytes()).parts[0].name,
        "Decoy Part",
        "诱饵本身必须是一份可读的乐谱"
    );

    let zip_with = |xml: &[u8], decoy_entry: bool| -> Vec<u8> {
        let mut entries = vec![
            ZipEntrySpec::stored("META-INF/container.xml", xml),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ];
        if decoy_entry {
            entries.push(ZipEntrySpec::stored("backup.xml", decoy.as_bytes()));
        }
        build_zip(&entries, None)
    };

    // ① 双引号的值里夹一段单引号的伪属性，且它指向**存在**的 `backup.xml`。
    let double = zip_with(
        br#"<container><rootfiles><rootfile note="full-path='backup.xml'" full-path="score.xml"/></rootfiles></container>"#,
        true,
    );
    let score = parse_mxl(&double).expect("真属性指向 score.xml ⇒ 必须可读");
    assert_eq!(score, text, "⛔ 不是 backup.xml 里那份诱饵");
    assert_eq!(score.parts[0].name, "Handmade MVP");

    // ② 单引号的值里夹一段双引号的伪属性（两种引号都要跟）。
    let single = zip_with(
        br#"<container><rootfiles><rootfile note='full-path="backup.xml"' full-path="score.xml"/></rootfiles></container>"#,
        true,
    );
    assert_eq!(parse_mxl(&single), Ok(text.clone()));

    // ③ 劫持目标**不存在** ⇒ 也必须读真属性（修之前这里是 MissingRootFile{path:"absent.xml"}）。
    let absent = zip_with(
        br#"<container><rootfiles><rootfile media-type="full-path='absent.xml'" full-path="score.xml"/></rootfiles></container>"#,
        false,
    );
    assert_eq!(parse_mxl(&absent), Ok(text.clone()));
    // 对照臂：真的没有 `full-path`（值里那段伪属性**不是**属性）⇒ 明确的 NoRootFile。
    // ⚠️ 修之前这里是 `MissingRootFile { path: "absent.xml" }` —— 那正是"值被当成属性"的读数。
    let no_attribute = build_zip(
        &[
            ZipEntrySpec::stored(
                "META-INF/container.xml",
                br#"<container><rootfiles><rootfile note="full-path='absent.xml'"/></rootfiles></container>"#,
            ),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&no_attribute),
        Err(MxlError::NoRootFile),
        "值里的伪属性不是属性 ⇒ 这个 <rootfile> 没有 full-path"
    );

    // ④ 名字字符边界照旧：`xfull-path` 不是 `full-path`（这条与引号规则**无关**）。
    let prefixed = zip_with(
        br#"<container><rootfiles><rootfile xfull-path="score.xml"/></rootfiles></container>"#,
        false,
    );
    assert_eq!(parse_mxl(&prefixed), Err(MxlError::NoRootFile));

    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(parse_mxl(&double), parse_mxl(&double));
}

/// 判据（本票新增，**(b)**）：条目字段里的 ZIP64 标记点名，⛔ 不按调用方的上界改口。
///
/// ## 补的是哪个缺口（本票实测）
///
/// APPNOTE 4.4.8 / 4.4.9 / 4.4.16：**条目**的压缩长度 / 未压缩长度 / 本地头偏移取
/// `0xFFFFFFFF` 是 ZIP64 标记，真值在 ZIP64 扩展信息 extra field（4.5.3，ID `0x0001`）。
/// 本票之前，同一个带标记的容器报出**三种不同**的读数，且其中两种取决于调用方的上界：
///
/// | 标记字段 | 默认上界（64 MiB） | 上界 = `usize::MAX` |
/// | :--- | :--- | :--- |
/// | 未压缩长度 | `LimitExceeded { limit: "entry_bytes", value: 4294967295, max: 67108864 }` | `SizeMismatch { declared: 4294967295, … }` |
/// | 压缩长度 | `Malformed`（本地头签名） | `Malformed`（本地头签名） |
/// | 本地头偏移 | `Malformed { offset: 4294967295 }` | `Malformed { offset: 4294967295 }` |
/// | EOCD 的目录尺寸 / 偏移 | `Malformed`（中央目录越过文件尾） | `Malformed`（中央目录越过文件尾） |
///
/// ⇒ "格式不支持"被说成了"你的上界太小"。本票在中央目录那一层点名成
/// `UnsupportedZip64`（与 EOCD 的两条尺寸 / 偏移标记同一个读数）。
///
/// ## 量什么（单位 = 一个 `Err` 值 / 一条 `Result`）
///
/// ① 对照臂：一份**可读**的两条目容器（`parse_mxl` ⇒ `Ok`，1 条断言）。
/// ② 五处 ZIP64 标记 × **两种**上界 = 10 条断言，全部要求 `UnsupportedZip64`
/// ⇒ 读数**与上界无关**（这正是本条要钉的那句话）。五处 = EOCD 的中央目录尺寸与偏移
/// （APPNOTE 4.4.23 / 4.4.24）＋ 条目的压缩长度 / 未压缩长度 / 本地头偏移
/// （APPNOTE 4.4.8 / 4.4.9 / 4.4.16）。第六条标记（EOCD 的条目总数 `0xFFFF`，APPNOTE 4.4.22）
/// 已由 `mxl_container_field_mismatches_are_rejected_by_name` 的第 ⑤ 条钉住，⛔ 不重复。
/// ③ 边界：`0xFFFFFFFE`（标记的**近邻**）仍走"声明长度 > 上界"的原路 ⇒ 1 条断言
/// ⇒ 证明 ② 认的是**恰好** `0xFFFFFFFF`，不是"任何大数"。
#[test]
fn mxl_zip64_markers_are_named_not_blamed_on_the_limit() {
    // 三条 32 位字段在中央目录条目头里的偏移（APPNOTE 4.3.12）。
    const COMPRESSED_AT: usize = 20;
    const UNCOMPRESSED_AT: usize = 24;
    const LOCAL_OFFSET_AT: usize = 42;

    // 对照臂：一份**可读**的容器（2 个条目、stored、CRC 与尺寸都由判据自己的写出器算）
    // ⇒ 下面每个变体与它的差别**只有**那 4 个被改成标记的字节。
    let clean = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&clean),
        Ok(parse("handmade_mvp_partwise", HANDMADE_MVP)),
        "对照臂必须是一份可读的容器"
    );
    // 判据侧的中央目录起点：EOCD 固定在最后 22 字节（`build_zip` 不写注释）。
    let eocd = clean.len() - 22;
    assert_eq!(&clean[eocd..eocd + 4], b"PK\x05\x06");
    let first_entry = le32(&clean, eocd + 16) as usize;
    assert_eq!(&clean[first_entry..first_entry + 4], b"PK\x01\x02");
    assert_eq!(
        central_entries(&clean)[0].name,
        b"META-INF/container.xml",
        "第 1 个中央目录条目就是 container.xml"
    );

    let wide = MxlLimits {
        max_entry_bytes: usize::MAX,
        ..MxlLimits::default()
    };
    let markers = [
        ("EOCD 的中央目录尺寸", eocd + 12),
        ("EOCD 的中央目录偏移", eocd + 16),
        ("条目的压缩长度", first_entry + COMPRESSED_AT),
        ("条目的未压缩长度", first_entry + UNCOMPRESSED_AT),
        ("条目的本地头偏移", first_entry + LOCAL_OFFSET_AT),
    ];
    for (label, at) in markers {
        let mut zip = clean.clone();
        zip[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            parse_mxl(&zip),
            Err(MxlError::UnsupportedZip64),
            "{label} = 0xFFFFFFFF 必须在**默认**上界下点名 ZIP64"
        );
        assert_eq!(
            parse_mxl_with_limits(&zip, &wide),
            Err(MxlError::UnsupportedZip64),
            "{label} = 0xFFFFFFFF 的读数必须**与上界无关**（⛔ 不是 LimitExceeded）"
        );
    }

    // 不是 `0xFFFFFFFF` 的值照旧不是 ZIP64 标记：`0xFFFFFFFE` 走原来的上界检查。
    let mut nearly = clean.clone();
    nearly[first_entry + UNCOMPRESSED_AT..first_entry + UNCOMPRESSED_AT + 4]
        .copy_from_slice(&0xffff_fffeu32.to_le_bytes());
    assert_eq!(
        parse_mxl(&nearly),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 0xffff_fffe,
            max: MxlLimits::default().max_entry_bytes,
        }),
        "`0xFFFFFFFF` 才是 ZIP64 标记（APPNOTE 4.4.9），近邻值仍走声明长度的上界"
    );
}

/// 判据（本票新增，**(c)**）：`MxlError::Malformed` 的**字面读数**（偏移 + 说明）。
///
/// ## 补的是哪个缺口（本票实测）
///
/// `Malformed` 在本票之前于**全部**测试里出现 **0** 次（量法 = 本 crate 的 `tests/` 与
/// `src/mxl.rs` 的 `#[cfg(test)]` 模块里数引用处；单位 = 引用处数），而它在产品代码里有
/// **11** 个构造点 ⇒ 每个构造点都可以被删掉、改说明文字或改 `offset` 而不让任何判据变红
/// （`mxl_container_fuzz_never_panics` 只要求 `Ok` 或 `Err`，⛔ 不看是哪一个 `Err`）。
///
/// ## 量什么（单位 = 一个 `Err` 值：判别式 + `offset` + `detail`）
///
/// 本判据钉住 **7** 个在 **64 位目标**上可达的构造点，每个一条断言：输入由判据**自己**手拼
/// （`central_stub` / `eocd_tail` / `build_zip`），因此每个 `offset` 都是可以手算的**字面**值：
///
/// | # | 输入 | 期望 `offset` | 期望 `detail` |
/// | ---: | :--- | ---: | :--- |
/// | ① | 中央目录条目签名改成 `PK\x01\x03` | 0 | 中央目录条目的签名不是 `PK\x01\x02` |
/// | ② | EOCD 声称目录有 4096 字节（文件只有 68） | 46（EOCD 的位置） | 中央目录越过文件尾 |
/// | ③ | 条目名声称 4000 字节 | 46（名字的起点） | 条目名越过文件尾 |
/// | ④ | 额外字段声称 60000 字节 | 60046（下一条目的起点） | 中央目录条目越过文件尾 |
/// | ⑤ | 本地头签名改成 `PKX\x04` | 0（本地头的偏移） | local file header 的签名不是 `PK\x03\x04` |
/// | ⑥ | 中央目录声称数据区 60000 字节 | 52（数据区的起点） | 条目数据区越过文件尾 |
/// | ⑦ | 中央目录的签名可读、头部其余在文件尾之外 | 28 | 读 16 位字段时越过文件尾 |
///
/// ## 剩下 **4** 个构造点：在 64 位目标上不可达（⛔ 这不是"通过"）
///
/// 1. **中央目录的偏移 + 尺寸溢出**：`checked_add` 的两个操作数都是 `u32` 零扩展成 `usize`
///    ⇒ 和 ≤ `2³³ − 2`，在 64 位 `usize` 上**不可能**溢出（32 位目标才可能）⇒ 本机跑不到。
/// 2. **local file header 的长度字段溢出**：`30 + 65535 + 65535` 是上界 ⇒ 同上。
/// 3. **条目数据区长度溢出**：`start + compressed ≤ 2³³ + …` ⇒ 同上。
/// 4. **读 32 位字段时越过文件尾**：中央目录的读序是「先 `u16_at(pos+28/30/32)`，再取
///    `pos+46` 起的条目名，最后才读 `pos+8` 起的 32 位字段」。条目名（长度可以是 0）能读出来
///    就蕴含 `pos + 46 ≤ 文件长度`，而最后一个 32 位字段正好结束在 `pos + 46`
///    ⇒ 32 位那一步**不可能**越界；名字读不出来时报的是第 ③ 条。`find_eocd` 与 EOCD 自身的
///    读取都由 `pos + 22 + 注释 == 文件长度` 兜住。
///
/// ⇒ 前 3 个是**平台相关**（32 位目标才可达），第 4 个是 64 位与 32 位都不可达。
/// 本机（aarch64、64 位）对它们**没有**判据；⛔ 本条不把它们写成"已验证"。
#[test]
fn mxl_malformed_readings_are_pinned_by_offset_and_detail() {
    // ① 中央目录条目的签名不是 PK\x01\x02（头在偏移 0 ⇒ 读数 0）。
    let mut broken_signature = central_stub(0, 0, 0);
    broken_signature[2] = b'X';
    broken_signature.extend_from_slice(&eocd_tail(1, 46, 0));
    assert_eq!(
        parse_mxl(&broken_signature),
        Err(MxlError::Malformed {
            offset: 0,
            detail: "中央目录条目的签名不是 PK\\x01\\x02",
        })
    );

    // ② 中央目录越过文件尾（EOCD 在偏移 46；声称 4096 字节的目录）。
    let mut directory_past_eof = central_stub(0, 0, 0);
    directory_past_eof.extend_from_slice(&eocd_tail(1, 4096, 0));
    assert_eq!(directory_past_eof.len(), 68, "46 + 22");
    assert_eq!(
        parse_mxl(&directory_past_eof),
        Err(MxlError::Malformed {
            offset: 46,
            detail: "中央目录越过文件尾",
        })
    );

    // ③ 条目名越过文件尾（名字起点 = 46；声称 4000 字节，低于 4096 的名字上界）。
    let mut name_past_eof = central_stub(4000, 0, 0);
    name_past_eof.extend_from_slice(&eocd_tail(1, 46, 0));
    assert_eq!(
        parse_mxl(&name_past_eof),
        Err(MxlError::Malformed {
            offset: 46,
            detail: "条目名越过文件尾",
        })
    );

    // ④ 中央目录条目越过文件尾（名字长度 0 ⇒ 下一条目的起点 = 46 + 0 + 60000 + 0）。
    let mut entry_past_eof = central_stub(0, 60000, 0);
    entry_past_eof.extend_from_slice(&eocd_tail(1, 46, 0));
    assert_eq!(
        parse_mxl(&entry_past_eof),
        Err(MxlError::Malformed {
            offset: 60046,
            detail: "中央目录条目越过文件尾",
        })
    );

    // ⑤ local file header 的签名不是 PK\x03\x04（唯一的本地头在偏移 0）。
    let container = container_xml("score.xml");
    let mut local_signature = build_zip(
        &[ZipEntrySpec::stored("META-INF/container.xml", &container)],
        None,
    );
    assert_eq!(local_signature[..4], *b"PK\x03\x04");
    local_signature[2] = b'X';
    assert_eq!(
        parse_mxl(&local_signature),
        Err(MxlError::Malformed {
            offset: 0,
            detail: "local file header 的签名不是 PK\\x03\\x04",
        })
    );

    // ⑥ 条目数据区越过文件尾（数据区起点 = 30 + 22 字节的条目名 = 52）。
    let mut lying_extent = ZipEntrySpec::stored("META-INF/container.xml", &container);
    lying_extent.compressed = 60000;
    let data_past_eof = build_zip(&[lying_extent], None);
    assert_eq!(
        parse_mxl(&data_past_eof),
        Err(MxlError::Malformed {
            offset: 52,
            detail: "条目数据区越过文件尾",
        })
    );

    // ⑦ 读 16 位字段时越过文件尾：26 字节的文件里，中央目录的签名在 0、EOCD 在 4，
    //    但中央目录条目的 28..30 落在文件之外。
    let mut short_header: Vec<u8> = b"PK\x01\x02".to_vec();
    short_header.extend_from_slice(&eocd_tail(1, 0, 0));
    assert_eq!(short_header.len(), 26, "4 + 22");
    assert_eq!(
        parse_mxl(&short_header),
        Err(MxlError::Malformed {
            offset: 28,
            detail: "读 16 位字段时越过文件尾",
        })
    );

    // 每一条的输入都只差**一个**事实：上面 7 个变体都不该 panic（这 7 条断言本身就是证据）。
    // 确定性 [ARCH-DET-001]：同一份字节两次结果相同。
    assert_eq!(parse_mxl(&broken_signature), parse_mxl(&broken_signature));
}

// ---------------------------------------------------------------------------
// 第二批判据（本票新增）：`.mxl` 容器的**长度/上界边界**与**逐字段契约**
//
// 每条的"补的是哪个缺口"由同票的注入实测给出（字面替换表见提交正文）。
// ⛔ 不新增夹具文件：字节全部由判据自己拼。
// ---------------------------------------------------------------------------

/// 判据（本票新增）: `.mxl` 的导入结果与纯文本**逐字段**相同。
///
/// 单位 = 字段（每条 `assert_eq!` 数一个字段/一条记录）：`divisions` / `ppq` /
/// `tempos` / 每个 `part` 的 `id`、`name`、`notes`（整表逐音符）/
/// `ignored_elements` / `unsupported_elements` / `note_count` / `tick_range`。
///
/// 五个容器覆盖三条 Huffman 路径（dynamic / fixed）、data descriptor、
/// 多块流与 32 KiB 长匹配 ⇒ 容器层的任何一处读错都会在**具名字段**上现形。
#[test]
fn mxl_import_matches_the_plain_text_field_by_field() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    let cases: [(&str, &[u8]); 5] = [
        ("dynamic", HANDMADE_MXL),
        ("fixed", HANDMADE_MXL_FIXED),
        ("data_descriptor", HANDMADE_MXL_DATA_DESCRIPTOR),
        ("multiblock", HANDMADE_MXL_MULTIBLOCK),
        ("long_match", HANDMADE_MXL_LONG_MATCH),
    ];
    for (name, bytes) in cases {
        let container = parse_mxl(bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(container.divisions, text.divisions, "{name}: divisions");
        assert_eq!(container.ppq, text.ppq, "{name}: ppq");
        assert_eq!(container.tempos, text.tempos, "{name}: tempo 记录");
        assert_eq!(container.parts.len(), text.parts.len(), "{name}: 部件数");
        for (index, (got, want)) in container.parts.iter().zip(&text.parts).enumerate() {
            assert_eq!(got.id, want.id, "{name}: 部件 {index} 的 id");
            assert_eq!(got.name, want.name, "{name}: 部件 {index} 的 name");
            assert_eq!(got.notes, want.notes, "{name}: 部件 {index} 的音符逐字段");
        }
        assert_eq!(
            container.ignored_elements, text.ignored_elements,
            "{name}: ignored_elements"
        );
        assert_eq!(
            container.unsupported_elements, text.unsupported_elements,
            "{name}: unsupported_elements"
        );
        assert_eq!(container.note_count(), text.note_count(), "{name}: 音符数");
        assert_eq!(
            container.tick_range(),
            text.tick_range(),
            "{name}: tick 范围"
        );
    }
}

/// 判据（本票新增）: `MxlLimits` 的三条上界都是**闭**的 —— 读数**等于**上界时必须接受，
/// 只比上界大 1 才拒绝。
///
/// 注入实测（本票）：把三处 `>` 改成 `>=` 后全绿（既有判据的上界都远小于实际读数）
/// ⇒ 那时"上界"变成了"严格小于"，一个恰好在预算内的容器会被误拒。
#[test]
fn mxl_limits_accept_a_reading_equal_to_the_limit() {
    let container = container_xml("score.xml");
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    // 实测读数（单位 = 条目 / 字节）：2 个条目；条目名 22（`META-INF/container.xml`）
    // 与 9（`score.xml`）；声明的未压缩长度 146 与 2716。
    let entries = central_entries(&zip);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, b"META-INF/container.xml");
    assert_eq!(entries[0].uncompressed, 146);
    assert_eq!(entries[1].uncompressed, 2716);
    let expected = parse("handmade_mvp_partwise", HANDMADE_MVP);

    // ① 三个上界**恰好等于**最大读数 ⇒ 必须接受。
    let exact = MxlLimits {
        max_entry_bytes: 2716,
        max_entries: 2,
        max_name_bytes: 22,
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &exact),
        Ok(expected.clone()),
        "上界是闭区间: 读数 == 上界必须接受"
    );

    // ② 每个上界各减 1 ⇒ 该条上界开火（且点名的 limit 正确）。
    let less_entries = MxlLimits {
        max_entries: 1,
        ..exact
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &less_entries),
        Err(MxlError::LimitExceeded {
            limit: "entries",
            value: 2,
            max: 1,
        })
    );
    let less_name = MxlLimits {
        max_name_bytes: 21,
        ..exact
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &less_name),
        Err(MxlError::LimitExceeded {
            limit: "name_bytes",
            value: 22,
            max: 21,
        })
    );
    let less_bytes = MxlLimits {
        max_entry_bytes: 2715,
        ..exact
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &less_bytes),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 2716,
            max: 2715,
        })
    );
}

/// 判据（本票新增）: EOCD 的注释**最大长度** 65535（`0xFFFF`，APPNOTE 4.3.16）
/// 必须落在向前搜索的窗口内。
///
/// 注入实测（本票）：把 `EOCD_MAX_COMMENT` 从 `0xffff` 降到 `0xfffe` 后全绿
/// （既有判据的注释只有 24 字节）⇒ 恰好 65535 字节的注释会让扫描提前一格放弃。
#[test]
fn mxl_eocd_scan_covers_the_maximum_comment_length() {
    let mut bytes = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let expected = parse_mxl(&bytes).expect("加注释之前必须可读");
    // 65535 = EOCD 注释长度字段（u16）的上界本身。
    let comment = vec![0u8; 0xffff];
    append_eocd_comment(&mut bytes, &comment);
    assert_eq!(
        parse_mxl(&bytes),
        Ok(expected),
        "注释长度 = 0xFFFF 时真正的 EOCD 仍必须在搜索窗口内"
    );
}

/// 判据（本票新增）: `full-path` 的值**必须带引号**（XML 语法）。
/// 不带引号的 `full-path=scores.xml` 不是属性 ⇒ 明确的 [`MxlError::NoRootFile`]。
///
/// 注入实测（本票）：去掉 `quoted_value` 的引号检查后全绿 —— 那时
/// `full-path=scores.xml` 会被读成 `core`（拿重复的那个 `s` 当结束引号），
/// 报的是 `MissingRootFile { path: "core" }` 而不是"没有这个属性"。
#[test]
fn mxl_unquoted_rootfile_attribute_is_not_silently_accepted() {
    for text in [
        b"<container><rootfiles><rootfile full-path=score.xml></rootfile></rootfiles></container>"
            .as_slice(),
        b"<container><rootfiles><rootfile full-path=scores.xml></rootfile></rootfiles></container>"
            .as_slice(),
    ] {
        let zip = build_zip(
            &[
                ZipEntrySpec::stored("META-INF/container.xml", text),
                ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
            ],
            None,
        );
        assert_eq!(
            parse_mxl(&zip),
            Err(MxlError::NoRootFile),
            "属性值没有引号 ⇒ 这个 <rootfile> 没有 full-path: {}",
            String::from_utf8_lossy(text)
        );
    }
}

// ---------------------------------------------------------------------------
// ③ 容器层的三处**字面边界**（本票第三批注入暴露；类别④ 参数极值 / 类别① 越界输入）
// ---------------------------------------------------------------------------

/// 判据: EOCD 的注释窗口按 APPNOTE 4.3.16 的**完整**上限 65535 字节向前搜索。
///
/// ## 补的是哪个缺口（本票注入实测）
///
/// `find_eocd` 只在 `文件长度 - (22 + EOCD_MAX_COMMENT)` 之上向前搜。把
/// `EOCD_MAX_COMMENT` 从 `0xffff` 改成 `0x00ff`（注入 Z3）后，本 crate 的 **118** 条判据
/// **全绿** ⇒ 既有的 `mxl_eocd_scan_honours_the_comment_length` 只用 **24** 字节的注释
/// ⇒ 那个常量当时没有任何判据钉住。
///
/// ## 量什么（单位 = 一个 `Result<MusicXmlScore, MxlError>`）
///
/// ① 注释取 16 位字段的**上界** 65535 字节 ⇒ 真 EOCD 恰好落在搜索窗口的**最远端**，
/// 仍必须被找到；② 再多 1 字节 ⇒ 长度字段装不下（回绕成 0）⇒ 结构自相矛盾 ⇒ `NotZip`。
#[test]
fn mxl_eocd_scan_reaches_the_maximum_comment_length() {
    let build = || {
        build_zip(
            &[
                ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
                ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
            ],
            None,
        )
    };
    let expected = parse_mxl(&build()).expect("加注释之前必须可读");

    // ① 65535 字节的注释 = EOCD 注释长度字段（16 位）的上界。
    let mut at_limit = build();
    append_eocd_comment(&mut at_limit, &vec![0xa5u8; 0xffff]);
    assert_eq!(
        parse_mxl(&at_limit),
        Ok(expected),
        "注释取 16 位上限时, 真 EOCD 必须仍在搜索窗口之内"
    );

    // ② 多 1 字节 ⇒ 长度字段回绕成 0 ⇒ 不再是自洽的 EOCD。
    let mut past_limit = build();
    append_eocd_comment(&mut past_limit, &vec![0xa5u8; 0x1_0000]);
    assert_eq!(
        parse_mxl(&past_limit),
        Err(MxlError::NotZip),
        "注释长度装不下 16 位字段时, 容器不再是 ZIP"
    );
}

/// 判据: 标签的 `>` 扫描按 **XML 的引号规则**走 —— 引号里的 `>` 不是标签的结尾。
///
/// ## 补的是哪个缺口（本票注入实测）
///
/// `tag_end` 只跟双引号、不跟单引号（注入 Z6 把 `b'"' | b'\'' => quote = Some(byte)`
/// 改成只认 `b'"'`）后，**118** 条判据**全绿** ⇒ 既有的
/// `mxl_rootfile_attribute_is_not_read_from_another_attribute_value` 里的单引号只出现在
/// **双引号包的属性值内部**，因此没有覆盖"单引号本身是一层引号"这一半。
///
/// ## 量什么（单位 = 一个 `Result<MusicXmlScore, MxlError>`）
///
/// 两种引号各一条：`>` 写在被引号包住的属性值里，`full-path` 写在它**后面**
/// ⇒ 容器必须照常可读，且读到的是真载荷（`Ok(text)` 就是逐字段比较）。
#[test]
fn mxl_tag_scan_skips_a_greater_than_inside_a_quoted_value() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    let containers: [&[u8]; 2] = [
        br#"<container><rootfiles><rootfile note='>' full-path="score.xml"/></rootfiles></container>"#,
        br#"<container><rootfiles><rootfile note=">" full-path='score.xml'/></rootfiles></container>"#,
    ];
    for container in containers {
        let zip = build_zip(
            &[
                ZipEntrySpec::stored("META-INF/container.xml", container),
                ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
            ],
            None,
        );
        assert_eq!(
            parse_mxl(&zip),
            Ok(text.clone()),
            "引号里的 > 不是标签结尾: {}",
            String::from_utf8_lossy(container)
        );
    }
}

/// 判据: 中央目录条目的**注释**字段属于该条目，不是下一条目的开头。
///
/// ## 补的是哪个缺口（本票注入实测）
///
/// `central_directory` 推进游标时把 `comment_len` 也算进去；把它从那句
/// `pos = name_start + name_len + extra_len + comment_len` 里去掉（注入 Z15）后，
/// **118** 条判据**全绿** ⇒ APPNOTE 4.3.12 的第三个长度字段（条目注释）当时没有任何
/// 判据覆盖 —— 判据侧的 `build_zip` 恒写 0，因此**全部**已提交容器都碰不到它。
///
/// ## 量什么（单位 = 一个 `Result<MusicXmlScore, MxlError>`）
///
/// 给第一个中央目录条目补 7 字节注释（同时改它的注释长度字段与 EOCD 的目录尺寸），
/// 容器必须照常可读且载荷逐字段不变。⛔ 本地头偏移不用动：中央目录在所有本地头
/// **之后**，在目录内部插入不改变任何 `PK\x03\x04` 的位置。
#[test]
fn mxl_central_entry_comment_is_skipped_not_read_as_the_next_entry() {
    let text = parse("handmade_mvp_partwise", HANDMADE_MVP);
    let mut bytes = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(parse_mxl(&bytes), Ok(text.clone()), "补注释之前必须可读");

    let comment = b"COMMENT";
    let eocd = bytes.len() - 22;
    assert_eq!(&bytes[eocd..eocd + 4], b"PK\x05\x06");
    let central = le32(&bytes, eocd + 16) as usize;
    assert_eq!(&bytes[central..central + 4], b"PK\x01\x02");
    let name_len = usize::from(le16(&bytes, central + 28));
    let extra_len = usize::from(le16(&bytes, central + 30));
    assert_eq!(le16(&bytes, central + 32), 0, "判据侧写出器不写注释");
    let insert_at = central + 46 + name_len + extra_len;
    bytes[central + 32..central + 34].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    bytes.splice(insert_at..insert_at, comment.iter().copied());
    let eocd = bytes.len() - 22;
    let size = le32(&bytes, eocd + 12) + comment.len() as u32;
    bytes[eocd + 12..eocd + 16].copy_from_slice(&size.to_le_bytes());

    assert_eq!(
        parse_mxl(&bytes),
        Ok(text),
        "条目注释必须被跳过, 不许当成下一条目的签名"
    );
}
/// 判据 (类别③ 静默丢弃 vs 明确 Err / OPC 条目名): `.mxl` 的条目名按**字节**匹配，
/// ⛔ 不做大小写折叠。
///
/// 补的是哪个缺口（本票注入实测）：把 `find_entry` 的 `entry.name == name` 换成
/// `entry.name.eq_ignore_ascii_case(name)`（注入 Z30）后全部判据**保持绿** —— 已提交
/// 夹具里 `META-INF/container.xml` 与 `score.xml` 全是小写 ⇒ 折叠与否读的是同一条目。
/// 本判据把容器里的条目名**故意写成另一个大小写**：按字节匹配必须报
/// `MissingRootFile`，折叠就会**静默读错文件**（同一份字节，两个读取器读出不同结果）。
#[test]
fn mxl_entry_names_are_matched_byte_for_byte() {
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("Score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&zip),
        Err(MxlError::MissingRootFile {
            path: "Score.xml".to_owned()
        }),
        "条目名必须逐字节比较: `Score.xml` 与 `score.xml` 不是同一条目"
    );

    // 对照臂：把 full-path 改成与条目名逐字节相同 ⇒ 同一份载荷必须读得到。
    let exact = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("score.xml")),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&exact).expect("对照臂必须能读").parts.len(),
        1,
        "对照臂证明上面的 Err 只来自名字不相等"
    );
}

/// 判据 (类别③ 静默丢弃 vs 明确 Err / OPC 属性实体): `full-path` 属性值里的
/// `&amp;` 必须**最后**解 —— `&amp;lt;` 是"被转义过的尖括号**文本**"，不是 `<`。
///
/// 补的是哪个缺口（本票注入实测）：把 `decode_entities` 的替换顺序改成先解
/// `&amp;` 再解 `&lt;`（注入 Z29）后全部判据**保持绿** —— 既有夹具的路径里没有
/// "二次转义"。本判据的容器里**真的**有一个名字叫 `a&lt;b.xml` 的条目，而
/// `container.xml` 写的是 `a&amp;lt;b.xml` ⇒ 只有"`&amp;` 最后解"才读得到它；
/// 顺序反了会去找 `a<b.xml`。
#[test]
fn an_escaped_markup_entity_in_the_rootfile_path_stays_text() {
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("a&amp;lt;b.xml")),
            ZipEntrySpec::stored("a&lt;b.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&zip)
            .expect("`&amp;lt;` 必须解成字面的 `&lt;`")
            .parts
            .len(),
        1,
        "条目名里的 `&lt;` 是四个字符，不是 `<`"
    );

    // 反向臂：容器里只有 `a<b.xml` 时，同一个 full-path 必须报缺失（⛔ 不静默换文件）。
    let only_plain = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container_xml("a&amp;lt;b.xml")),
            ZipEntrySpec::stored("a<b.xml", HANDMADE_MVP),
        ],
        None,
    );
    assert_eq!(
        parse_mxl(&only_plain),
        Err(MxlError::MissingRootFile {
            path: "a&lt;b.xml".to_owned()
        })
    );
}

/// 判据 (类别① 越界输入 / 实体表): XML 的 **5** 个预定义实体在**元素文本**里各解成
/// 对应的一个字符。
///
/// 补的是哪个缺口（本票注入实测）：把 `push_text` 的 `"apos"` 分支从 `'\''` 改成
/// `'"'`（注入 X31）后全部判据**保持绿** —— 在本 crate 的 `tests/` 与 `src/` 里数
/// `&apos;` / `&quot;` / `&lt;` / `&gt;` 的出现，**四个全是 0**（只有 `&amp;` 与数字
/// 字符引用被用过）⇒ 五个预定义实体里有四个此前没有任何判据。
#[test]
fn every_predefined_entity_is_decoded_in_a_text_element() {
    let xml = b"<score-partwise version=\"4.0\"><part-list>\
                <score-part id=\"P\"><part-name>&amp;&lt;&gt;&quot;&apos;</part-name>\
                </score-part></part-list><part id=\"P\"></part></score-partwise>";
    let score = parse_musicxml(xml).expect("五个预定义实体都必须能解");
    assert_eq!(score.parts.len(), 1);
    assert_eq!(
        score.parts[0].name, "&<>\"'",
        "&amp; &lt; &gt; &quot; &apos; 各解成一个字符，顺序不变"
    );
}

/// 判据 (类别⑤ 幂等 / 重复声明的定序): 两个 `<score-part>` 用**同一个 id** 时，
/// `<part-name>` 以**最后**声明的那条为准（`BTreeMap::insert` 的覆盖语义）。
///
/// 补的是哪个缺口（本票注入实测）：把 `part_names.insert(id, text)` 换成
/// `part_names.entry(id).or_insert(text)`（先到先得，注入 X24）后全部判据**保持绿**
/// —— 既有夹具里每个 `score-part@id` 只声明一次。
#[test]
fn two_score_parts_with_the_same_id_take_the_last_part_name() {
    let xml = b"<score-partwise version=\"4.0\"><part-list>\
                <score-part id=\"P\"><part-name>First</part-name></score-part>\
                <score-part id=\"P\"><part-name>Second</part-name></score-part>\
                </part-list><part id=\"P\"></part></score-partwise>";
    let score = parse_musicxml(xml).expect("同 id 重复声明仍是可解析的输入");
    assert_eq!(score.parts.len(), 1);
    assert_eq!(
        score.parts[0].name, "Second",
        "重复 id 时以最后一条 <part-name> 为准"
    );
}
/// 判据 (类别④ 参数极值 / 上界的**恰好到限放行**侧): `.mxl` 的 **deflate** 条目的
/// 上界是**闭区间** —— 声明的未压缩长度与 inflate 的**实际输出**恰好等于
/// `max_entry_bytes` 时必须接受。
///
/// 补的是哪个缺口（本票注入实测）：把 `read_entry` 里 deflate 那一步的
/// `inflate::inflate_raw(data, limits.max_entry_bytes)` 改成 `max_entry_bytes - 1`
/// （注入 D04）后全部判据**保持绿** —— 既有的
/// `mxl_limits_accept_a_reading_equal_to_the_limit` 用的两条条目都是 **stored**
/// （`ZipEntrySpec::stored`）⇒ 它只钉住了 `declared > limits.max_entry_bytes`
/// 那条**声明侧**检查；`inflate` 自己那条上界的**恰好到限**那一侧没有判据。
#[test]
fn mxl_deflate_entry_accepts_a_reading_exactly_equal_to_the_limit() {
    let container = container_xml("score.xml");
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );

    // 前提（字面读数）：deflate 条目的压缩后长度 = 未压缩 + 5 字节 stored 头
    // ⇒ 它**确实**走 inflate 那条路径，不是 stored。
    let entries = central_entries(&zip);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].uncompressed, 2716, "声明的未压缩长度");
    assert_eq!(
        entries[1].compressed, 2721,
        "deflate 后 = 2716 + 5 字节块头"
    );

    let expected = parse("handmade_mvp_partwise", HANDMADE_MVP);
    let exact = MxlLimits {
        max_entry_bytes: 2716,
        max_entries: 2,
        max_name_bytes: 22,
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &exact),
        Ok(expected),
        "deflate 条目的读数 == 上界必须接受（⛔ 不是 InflatedTooLarge）"
    );

    // 少 1 字节：**声明侧**先开火 ⇒ LimitExceeded（不是 InflatedTooLarge）。
    let less = MxlLimits {
        max_entry_bytes: 2715,
        ..exact
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &less),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 2716,
            max: 2715,
        })
    );

    // 声明撒谎（2716 → 100）而上界仍是 2716 ⇒ inflate 必须**读满** 2716 字节，
    // 随后由长度核对报 SizeMismatch。若 inflate 的上界少算 1 字节，这里会变成
    // InflatedTooLarge ⇒ 本臂把"恰好到限"钉在 **inflate 自己**那条上界上。
    let mut lying = ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP);
    lying.uncompressed = 100;
    let zip_lying = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            lying,
        ],
        None,
    );
    match parse_mxl_with_limits(&zip_lying, &exact) {
        Err(MxlError::SizeMismatch {
            name,
            declared,
            actual,
        }) => {
            assert_eq!(name, "score.xml");
            assert_eq!(declared, 100);
            assert_eq!(actual, 2716);
        }
        other => {
            panic!("声明撒谎时必须是 SizeMismatch（说明 inflate 读满了 2716），得到 {other:?}")
        }
    }
}
/// 判据 (类别③ 明确 Err / 核对**次序**): 长度核对在 CRC 核对**之前** —— 两者同时不符时
/// 报的是 `SizeMismatch`（⛔ 不是 `CrcMismatch`）。
///
/// 补的是哪个缺口（本票注入实测）：把这两段核对**整体调换顺序**（注入 S03）后全部判据
/// **保持绿** —— 已有的 `mxl_container_field_mismatches_are_rejected_by_name` 每次只
/// 弄坏**一个**字段 ⇒ "两个都坏时报哪一条"此前没有判据。
#[test]
fn the_length_check_runs_before_the_crc_check() {
    let container = container_xml("score.xml");
    let mut broken = ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP);
    broken.uncompressed = 2717; // 声明比实际多 1（在默认上界之内）
    broken.crc = 0; // CRC 也不符
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            broken,
        ],
        None,
    );

    match parse_mxl(&zip) {
        Err(MxlError::SizeMismatch {
            name,
            declared,
            actual,
        }) => {
            assert_eq!(name, "score.xml");
            assert_eq!(declared, 2717);
            assert_eq!(actual, 2716);
        }
        other => panic!("长度与 CRC 同时不符时必须先报 SizeMismatch，得到 {other:?}"),
    }

    // 对照臂：只弄坏 CRC（长度对）⇒ 报 CrcMismatch，证明两条核对都真的在跑。
    let mut crc_only = ZipEntrySpec::deflate_stored("score.xml", HANDMADE_MVP);
    crc_only.crc = 0;
    let zip_crc = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            crc_only,
        ],
        None,
    );
    match parse_mxl(&zip_crc) {
        Err(MxlError::CrcMismatch { name, .. }) => assert_eq!(name, "score.xml"),
        other => panic!("只坏 CRC 时必须报 CrcMismatch，得到 {other:?}"),
    }
}
/// 判据 (类别: 核对次序): `read_entry` **先查声明的未压缩长度上界、再切本地数据区**。
///
/// 补的是哪个缺口（本票注入实测）：把 `entry_data(bytes, entry)?` 挪到声明长度检查
/// **之前**（注入 ORD06）后全部判据**保持绿** —— 既有判据分别构造"声明超界"与
/// "本地头坏掉"两种容器，从不同时给两个条件。
///
/// ⚠️ 本判据同时把两条防线钉在一起：本地头签名被写坏（若先切数据区必报 `Malformed`）
/// **且**声明长度超过上界 ⇒ 报的必须是 `LimitExceeded`。
#[test]
fn the_declared_length_limit_fires_before_the_local_header_is_read() {
    let container = container_xml("score.xml");
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.uncompressed = 1_000_000; // 声明得远大于上界
    let mut zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            spec,
        ],
        None,
    );
    // 把 `score.xml` 的本地头签名打掉：先切数据区就会报 Malformed。
    let entries = central_entries(&zip);
    let offset = entries[1].local_offset as usize;
    assert_eq!(&zip[offset..offset + 4], b"PK\x03\x04");
    zip[offset..offset + 4].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]);

    let limits = MxlLimits {
        max_entry_bytes: 200_000,
        ..MxlLimits::default()
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &limits),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 1_000_000,
            max: 200_000,
        }),
        "声明长度上界必须先于数据区切分开火（⛔ 不是 Malformed）"
    );
}

/// 判据 (类别: 核对次序 ＋ **按裁决 R54 反向**): 中央目录里每个条目的 **ZIP64 标记**
/// 先于**条目名上界**开火 —— 两者同时成立时报 `UnsupportedZip64`（**格式**问题优先）。
///
/// ## ⚠️ 这条判据是**按裁决反向**的，⛔ 不是"改判据迁就实现"
///
/// 逐行说明这次的语义反转（裁决 **R54**：文档是规范、实现是错的）：
/// 1. **旧语义**（第七批，sha `0cafc95`）：`mxl.rs` 把三条 ZIP64 标记检查放在
///    `name_len > limits.max_name_bytes` **之后** ⇒ 两者同时成立时报
///    `LimitExceeded { limit: "name_bytes" }`，判据名 `the_entry_name_limit_fires_before_the_zip64_marker`。
/// 2. **发现的冲突**：`mxl.rs` 的模块文档写明「⛔ 不许把**格式**问题说成**策略**问题」
///    ⇒ `LimitExceeded`（策略）压过 `UnsupportedZip64`（格式）**违反了该设计不变式**。
/// 3. **裁决**：**改实现**（把三条 `u32_at(pos + 20/24/42)` 的读取与检查整体提到
///    `name_len` 上界检查之前 —— 这三条偏移与 `name_len` 无关 ⇒ 移动安全）。
/// 4. **连带改行为**：一个**被截断**的中央目录条目（`pos + 46` 越过文件尾）从
///    `LimitExceeded { limit: "name_bytes" }` 变成 `Malformed`（越界读 32 位字段）
///    —— 截断是格式问题，这个读数**更诚实**。
/// 5. **本判据**因此把期望值从 `LimitExceeded{name_bytes}` 改成 `UnsupportedZip64`，
///    并**改名**为 `the_zip64_marker_fires_before_the_entry_name_limit`（旧名断言的事
///    已经为假）。第二条断言（截断条目）是**新增**的，钉住第 4 点的连带读数。
#[test]
fn the_zip64_marker_fires_before_the_entry_name_limit() {
    let container = container_xml("score.xml");
    let mut zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let eocd = zip.len() - 22;
    assert_eq!(&zip[eocd..eocd + 4], b"PK\x05\x06");
    let central = le32(&zip, eocd + 16) as usize;
    // 第一条中央目录记录：条目名长度抬到 0xFFFF（超过默认 4096），
    // 同时把"压缩后长度"写成 ZIP64 标记 0xFFFFFFFF。
    zip[central + 28..central + 30].copy_from_slice(&0xffffu16.to_le_bytes());
    zip[central + 20..central + 24].copy_from_slice(&0xffff_ffffu32.to_le_bytes());

    let limits = MxlLimits {
        max_name_bytes: 4096,
        ..MxlLimits::default()
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &limits),
        Err(MxlError::UnsupportedZip64),
        "ZIP64 标记（格式问题）必须先于条目名上界（策略问题）开火"
    );

    // 第二条（R54 的**连带**效果）：把中央目录**截短到读不出那三条 32 位字段**
    // （`pos + 46` 越过文件尾），同时补一个**合法**的 EOCD。
    // 旧次序在这里会先读到 `name_len = 60000 > max_name_bytes = 4096`
    // ⇒ 报 `LimitExceeded { limit: "name_bytes" }`；新次序先读 `u32_at(pos + 42)`
    // ⇒ 报 `Malformed`（截断是格式问题，这个读数更诚实）。
    let kept = 20usize;
    let declared_entries = 60000u16;
    let mut truncated = zip[..central + kept].to_vec();
    truncated.extend_from_slice(b"PK\x05\x06");
    truncated.extend_from_slice(&0u16.to_le_bytes()); // 本盘号
    truncated.extend_from_slice(&0u16.to_le_bytes()); // 中央目录所在盘
    truncated.extend_from_slice(&declared_entries.to_le_bytes()); // 本盘条目数
    truncated.extend_from_slice(&declared_entries.to_le_bytes()); // 总条目数
    truncated.extend_from_slice(&(kept as u32).to_le_bytes()); // 中央目录尺寸
    truncated.extend_from_slice(&(central as u32).to_le_bytes()); // 中央目录偏移
    truncated.extend_from_slice(&0u16.to_le_bytes()); // 注释长度
    assert_eq!(truncated.len(), central + 42, "保留 20 字节 + 22 字节 EOCD");

    let wide = MxlLimits {
        max_entries: 100_000,
        ..limits
    };
    match parse_mxl_with_limits(&truncated, &wide) {
        Err(MxlError::Malformed { offset, detail }) => {
            assert_eq!(offset, central + 42);
            assert_eq!(detail, "读 32 位字段时越过文件尾");
        }
        other => panic!("截断的中央目录条目必须报 Malformed（格式问题），得到 {other:?}"),
    }
}

/// 判据 (类别: 核对次序): `read_entry` **先查加密位、再查声明的未压缩长度上界**。
///
/// 补的是哪个缺口（本票注入实测）：把加密位检查挪到声明长度检查**之后**（注入 ORD13）
/// 后全部判据**保持绿** —— 既有判据分别构造"只置加密位"与"只超上界"两种容器，
/// 从不同时给两个条件（第七批打了加密位 vs **压缩法**，本批打加密位 vs **声明长度**）。
#[test]
fn the_encryption_flag_is_reported_before_the_declared_length_limit() {
    let container = container_xml("score.xml");
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.flags = 0x0001; // general purpose flag bit 0 = 加密
    spec.uncompressed = 1_000_000; // 同时远超上界
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            spec,
        ],
        None,
    );
    let limits = MxlLimits {
        max_entry_bytes: 200_000,
        ..MxlLimits::default()
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &limits),
        Err(MxlError::Encrypted {
            name: "score.xml".to_owned()
        }),
        "加密位必须先于声明长度上界开火"
    );
}
/// 判据 (类别: 核对次序 —— `read_entry` 三对里的**最后一对**): 声明的未压缩长度上界
/// 先于**压缩法**检查开火。
///
/// 补的是哪个缺口（本票注入实测）：在声明长度检查**之前**插入一个早期压缩法检查
/// （注入 `b9:ORD15`）后全部判据**保持绿** —— 第七批打了"加密位 vs **压缩法**"、
/// 第八批打了"加密位 vs **声明长度**"，**"压缩法 vs 声明长度"这一对**此前没有判据。
#[test]
fn the_declared_length_limit_fires_before_the_compression_method() {
    let container = container_xml("score.xml");
    let mut spec = ZipEntrySpec::stored("score.xml", HANDMADE_MVP);
    spec.method = 12; // bzip2：本模块只认 0 与 8
    spec.uncompressed = 1_000_000; // 同时远超上界
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            spec,
        ],
        None,
    );
    let limits = MxlLimits {
        max_entry_bytes: 200_000,
        ..MxlLimits::default()
    };
    assert_eq!(
        parse_mxl_with_limits(&zip, &limits),
        Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: 1_000_000,
            max: 200_000,
        }),
        "声明长度上界先于压缩法检查开火（⛔ 不是 UnsupportedCompression）"
    );
}
/// 判据 (第四类"两条都坏时报哪一条"): `entry_data` **先查本地头签名、再读两个 16 位
/// 长度字段**（`name_len` / `extra_len`）。
///
/// 补的是哪个缺口（本票注入实测）：把两个 `u16_at(offset + 26/28)` 的读取**提前**到签名
/// 检查之前（注入 `b10:ORD16`）后全部判据**保持绿** —— 既有判据要么签名对、要么长度可读，
/// 从不同时给两个坏条件（`read_entry` 的三对次序已在批七/批八/批九打满，本判据补的是
/// **`entry_data` 内部**这一对）。
#[test]
fn the_local_header_signature_is_checked_before_the_length_fields() {
    let container = container_xml("score.xml");
    let mut zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let eocd = zip.len() - 22;
    let central = le32(&zip, eocd + 16) as usize;
    let first_record_len = 46 + b"META-INF/container.xml".len();
    let second = central + first_record_len;
    assert_eq!(
        &zip[second..second + 4],
        b"PK\x01\x02",
        "第二条中央目录记录"
    );

    // 把 `score.xml` 的 local_offset 指到"文件尾前 8 字节"：那里既不是本地头签名，
    // 也读不到 `+26` / `+28` 两个 16 位字段。
    let start = zip.len() - 8;
    zip[second + 42..second + 46].copy_from_slice(&(start as u32).to_le_bytes());
    assert_ne!(
        &zip[start..start + 4],
        b"PK\x03\x04".as_slice(),
        "前提：那 4 个字节不是本地头签名"
    );
    assert!(start + 28 > zip.len(), "前提：+26/+28 越界");

    match parse_mxl(&zip) {
        Err(MxlError::Malformed { offset, detail }) => {
            assert_eq!(offset, start, "错必须报到签名处");
            assert_eq!(detail, "local file header 的签名不是 PK\\x03\\x04");
        }
        other => panic!("签名与长度字段同时坏掉时必须先报签名，得到 {other:?}"),
    }
}
/// 判据 (**登记在案的现状**，⛔ 不是被认可的契约): 中央目录**声明的尺寸**
/// （EOCD 的 `size` 字段）只是一个**外层**边界 —— 逐条走查**不保证**每条记录都落在
/// `offset + size` 之内。
///
/// 补的是哪个缺口（本票注入实测）：在走查里加上"每条记录必须落在声明尺寸内"的检查
/// （注入 `b12:EXTENT`）后**两条判据变红** ⇒ 这个宽松行为此前**没有被任何判据描述**，
/// 却是既有判据所依赖的（`mxl_malformed_readings_are_pinned_by_offset_and_detail` 与
/// `the_zip64_marker_fires_before_the_entry_name_limit` 的夹具都在声明尺寸之外还有记录）。
/// ⭐ 钉住它是为了让"某天有人去强制声明尺寸"这件事**可观测**（会先红在这里），
/// 而不是为了禁止那个改动 —— 真要改，应当连同本判据与那两条一起改。
#[test]
fn the_declared_central_directory_size_is_only_an_outer_bound() {
    let container = container_xml("score.xml");
    let mut zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    let eocd = zip.len() - 22;
    assert_eq!(&zip[eocd..eocd + 4], b"PK\x05\x06");
    // 把声明的中央目录尺寸缩到**一条记录的固定部分**（46 字节）—— 远小于两条记录的总长。
    zip[eocd + 12..eocd + 16].copy_from_slice(&46u32.to_le_bytes());

    assert!(
        parse_mxl(&zip).is_ok(),
        "声明尺寸之外的第二条记录仍会被读到 ⇒ 尺寸只是外层边界（登记在案的现状）"
    );

    // 对照臂：尺寸声明得**超过文件尾**才是它真正把守的东西 ⇒ 明确的 Malformed。
    let mut over = zip.clone();
    over[eocd + 12..eocd + 16].copy_from_slice(&(u32::MAX / 2).to_le_bytes());
    match parse_mxl(&over) {
        Err(MxlError::Malformed { offset, detail }) => {
            assert_eq!(offset, eocd);
            assert_eq!(detail, "中央目录越过文件尾");
        }
        other => panic!("声明尺寸超过文件尾必须报 Malformed，得到 {other:?}"),
    }
}
/// 判据 (类别: 容器条目定位): 同名条目在中央目录里出现**两次**时，取的是**第一个**。
///
/// 补的是哪个缺口（本票注入实测）：把 `find_entry` 的 `find` 换成 `rfind`
/// （注入 `b13:DUPE`）后全部判据**保持绿** —— 既有判据的所有容器里每个条目名都只出现
/// 一次 ⇒ "同名时取哪一个"此前没有判据。
#[test]
fn a_duplicate_entry_name_takes_the_first_entry() {
    let container = container_xml("score.xml");
    let zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            // 第一条同名条目是合法乐谱。
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
            // 第二条同名条目的根元素不是 score-partwise ⇒ 若取了它就会报 UnsupportedRoot。
            ZipEntrySpec::stored("score.xml", b"<not-musicxml/>"),
        ],
        None,
    );
    let entries = central_entries(&zip);
    assert_eq!(entries.len(), 3, "前提：确实有三条中央目录记录");
    assert_eq!(
        entries[1].name, entries[2].name,
        "前提：第 2、3 条记录**同名**"
    );
    assert_eq!(
        parse_mxl(&zip),
        Ok(parse("handmade_mvp_partwise", HANDMADE_MVP)),
        "同名条目必须取**第一个**（⛔ 不是最后一个）"
    );
}
/// 判据 (类别: 加密位的**来源**): 加密位以**中央目录**为准，⛔ 不是本地头。
///
/// 补的是哪个缺口（本票注入实测）：把 `read_entry` 里的 `entry.flags`（中央目录）
/// 换成**本地头**的 `flags`（注入 `b15:LOCFLAGS`）后全部判据**保持绿** ——
/// 既有判据的两处 flags 永远一致（同一个 `build_zip` 写出来的）⇒ "以哪一份为准"没判据。
#[test]
fn the_encryption_bit_is_read_from_the_central_directory() {
    let container = container_xml("score.xml");
    let mut zip = build_zip(
        &[
            ZipEntrySpec::stored("META-INF/container.xml", &container),
            ZipEntrySpec::stored("score.xml", HANDMADE_MVP),
        ],
        None,
    );
    // `CentralEntry` 借用了 `zip` ⇒ 先把要用的读数拷出来（否则下面改字节会 E0502）。
    let (off, central_flags) = {
        let entries = central_entries(&zip);
        assert_eq!(entries.len(), 2, "前提：两条条目");
        (entries[1].local_offset as usize, entries[1].flags)
    };
    assert_eq!(&zip[off..off + 4], b"PK\x03\x04", "前提：第 2 条的本地头");

    // 只把**本地头**的 flags 置上加密位（0x0001），中央目录保持 0。
    assert_eq!(le16(&zip, off + 6), 0, "前提：本地头原本没有加密位");
    zip[off + 6..off + 8].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(le16(&zip, off + 6), 1, "前提：本地头现在有加密位");
    assert_eq!(central_flags, 0, "前提：中央目录的加密位仍是 0");

    assert!(
        parse_mxl(&zip).is_ok(),
        "加密位以**中央目录**为准 ⇒ 本地头那一位必须被忽略"
    );
}

/// 判据 (类别: dynamics → velocity): 常见 `<dynamics>` 标记与
/// `<sound dynamics>` 百分比必须改变后续音符的 MIDI 力度。
///
/// 补的是哪个缺口（本票注入实测）：修复前 `finish_note` 恒写
/// `DEFAULT_VELOCITY = 80`，`<dynamics><pp/></dynamics>` 与
/// `<sound dynamics="…"/>` 都被跳过 ⇒ 本判据的 5 个读数
/// 会全部相等（80 / 80 / 80 / 80 / 80），第一条断言即红。
#[test]
fn common_dynamics_and_sound_percent_drive_note_velocity() {
    let bytes = br#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list>
    <score-part id="P1"><part-name>Dynamics</part-name></score-part>
  </part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      <note>
        <pitch><step>C</step><octave>4</octave></pitch>
        <duration>1</duration>
      </note>
      <direction><direction-type><dynamics><pp/></dynamics></direction-type></direction>
      <note>
        <pitch><step>D</step><octave>4</octave></pitch>
        <duration>1</duration>
      </note>
      <direction><direction-type><dynamics><mf/></dynamics></direction-type></direction>
      <note>
        <pitch><step>E</step><octave>4</octave></pitch>
        <duration>1</duration>
      </note>
      <direction><sound dynamics="50"/></direction>
      <note>
        <pitch><step>F</step><octave>4</octave></pitch>
        <duration>1</duration>
      </note>
      <direction><sound dynamics="100"/></direction>
      <note>
        <pitch><step>G</step><octave>4</octave></pitch>
        <duration>1</duration>
      </note>
    </measure>
  </part>
</score-partwise>
"#;
    let score = parse_musicxml(bytes).expect("dynamics 夹具必须可解析");
    let velocities: Vec<u8> = score.parts[0]
        .notes
        .iter()
        .map(|note| note.velocity)
        .collect();
    assert_eq!(
        velocities,
        vec![80, 40, 80, 64, 127],
        "默认 = 80；pp = 40；mf = 80；sound 50% = 64；sound 100% = 127"
    );
    for name in ["dynamics", "pp", "mf"] {
        assert!(
            !score.ignored_elements.contains_key(name),
            "{name} 已被读取，不应登记为 ignored"
        );
    }
}

/// 判据 (类别: 非法 `<sound dynamics>`): 无法解析的百分比必须明确报错。
///
/// 补的是哪个缺口（本票注入实测）：删掉 `parse_sound_dynamics` 的
/// `parse::<f64>()` 错误分支（或把它改成 `unwrap_or(DEFAULT_VELOCITY)`）后，
/// 本判据会读到 `Ok` 而不是 `InvalidNumber`。
#[test]
fn invalid_sound_dynamics_is_reported_not_silently_defaulted() {
    let bytes = br#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Bad</part-name></score-part></part-list>
  <part id="P1"><measure number="1">
    <attributes><divisions>1</divisions></attributes>
    <direction><sound dynamics="loud"/></direction>
    <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note>
  </measure></part>
</score-partwise>
"#;
    match parse_musicxml(bytes) {
        Err(MusicXmlError::InvalidNumber { element, text }) => {
            assert_eq!(element, "sound dynamics");
            assert_eq!(text, "loud");
        }
        other => panic!("非法 sound dynamics 必须报 InvalidNumber，得到 {other:?}"),
    }
}
