//! **ARIA 两位编号 `eg06_*` 与 `eg6_*` 的同一性**（`ISS-MX3E9BBC-E5BAA2`）。
//!
//! 判据表：
//!
//! | # | 判据 | 判定量 |
//! | :--- | :--- | :--- |
//! | E1 | `eg06_*` 与 `eg6_*` 产生逐字段相同的 `PitchEg` | level0/level1/time1/depth/source 全等 |
//! | E2 | `eg06_pitch_oncc141` 建立 `KeyDeltaAbsolute` 源 | `source == KeyDeltaAbsolute` |
//! | E3 | `eg06_*` 名字不再进 `Warning::UnknownOpcode` | 警告里没有任何 `eg06_` 名字 |
//!
//! E4（消费侧）在 `yeban-engine/tests/sfz_pitch_eg_eg06.rs`：`eg06_time1_oncc109`
//! 真的改变滑音时长。
//!
//! E3 是 issue 的回归项：修复前 `eg06_pitch_oncc140` 等名字进 unknown；
//! 修复后同一份 region 的静态/来源字段必须被消费登记。

use yeban_sfz::{ParseLimits, Warning, parse_text};

/// 解析一份最小 SFZ（样本路径只作占位，不加载）。
fn parse(text: &str) -> yeban_sfz::Instrument<'_> {
    parse_text(text, &ParseLimits::default()).expect("SFZ 必须解析成功")
}

/// 取出唯一的 region。
fn only_region<'a>(instrument: &'a yeban_sfz::Instrument<'a>) -> &'a yeban_sfz::Region<'a> {
    let regions = instrument.regions();
    assert_eq!(regions.len(), 1, "夹具必须恰好一条 region");
    &regions[0]
}

/// E1：两位补零与规范拼写逐字段等价。
#[test]
fn e1_padded_and_canonical_eg_six_are_the_same_pitch_eg() {
    let canonical = "<global> eg6_pitch_oncc140=100 eg6_level0=-1 eg6_level1=0 eg6_time1=0.3\n\
                     <region> sample=a.wav key=60";
    let padded = "<global> eg06_pitch_oncc140=100 eg06_level0=-1 eg06_level1=0 eg06_time1=0.3\n\
                  <region> sample=a.wav key=60";
    let canonical_eg = only_region(&parse(canonical))
        .pitch_eg
        .clone()
        .expect("eg6_pitch_oncc140 必须建立 PitchEg");
    let padded_eg = only_region(&parse(padded))
        .pitch_eg
        .clone()
        .expect("eg06_pitch_oncc140 必须建立 PitchEg");
    assert_eq!(padded_eg, canonical_eg, "eg06_* 与 eg6_* 必须逐字段相同");
}

/// E2：`141` 的绝对半音差来源不能被 `140` 的有符号来源顶替。
#[test]
fn e2_padded_eg_six_keeps_the_absolute_key_delta_source() {
    let text = "<global> eg06_pitch_oncc141=100 eg06_level0=-1 eg06_time1=0.3\n\
                <region> sample=a.wav key=60";
    let eg = only_region(&parse(text))
        .pitch_eg
        .clone()
        .expect("eg06_pitch_oncc141 必须建立 PitchEg");
    assert_eq!(eg.source, yeban_sfz::PitchEgSource::KeyDeltaAbsolute);
    assert_eq!(eg.depth, 100.0);
}

/// E3：`eg06_*` 不得再以 unknown opcode 出现。
#[test]
fn e3_padded_eg_six_names_are_not_unknown_opcodes() {
    let text = "<global> eg06_pitch_oncc140=100 eg06_level0=-1 eg06_level1=0 eg06_time1=0.3\n\
                <region> sample=a.wav key=60 eg06_time1_oncc109=0.3";
    let instrument = parse(text);
    let unknown: Vec<&str> = instrument
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::UnknownOpcode { name, .. } if name.starts_with("eg06_") => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        unknown.is_empty(),
        "修复后 eg06_* 不得再进 unknown 清单，实际：{unknown:?}"
    );
}
