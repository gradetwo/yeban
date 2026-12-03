//! ARIA `eq1_*` / `eq2_*` / `eq3_*` 静态参数与 `_onccN` 调制的解析判据
//! （issue `ISS-MX3E9X4G-1567B6` 的解析半边）。

use yeban_sfz::{ParseLimits, Warning, parse_text};

fn parse_one(text: &str) -> yeban_sfz::Instrument<'_> {
    parse_text(text, &ParseLimits::default()).expect("SFZ 应通过解析")
}

#[test]
fn eq1_static_and_cc_modulation_are_recognized() {
    let instrument = parse_one(
        "<region> sample=a.wav key=60 \
         eq1_freq=440 eq1_bw=2 eq1_gain=6 eq1_gain_oncc77=-18 \
         eq2_freq=1200 eq3_gain=-3\n",
    );
    let region = instrument.regions().first().expect("一条 region");
    assert_eq!(region.eq[0].freq_hz, 440.0);
    assert_eq!(region.eq[0].bw_octaves, 2.0);
    assert_eq!(region.eq[0].gain_db, 6.0);
    let gain_cc = region.eq[0].gain_oncc.expect("eq1_gain_oncc77 应被识别");
    assert_eq!(gain_cc.cc, 77);
    assert_eq!(gain_cc.amount, -18.0);
    assert_eq!(region.eq[1].freq_hz, 1200.0);
    assert_eq!(region.eq[2].gain_db, -3.0);
    // 未写的 `eq2_gain` / `eq3_freq` 取规范缺省。
    assert_eq!(region.eq[1].gain_db, 0.0);
    assert_eq!(region.eq[2].freq_hz, 5000.0);
}

#[test]
fn eq_family_is_not_in_the_unknown_opcode_warnings() {
    let instrument = parse_one(
        "<region> sample=a.wav key=60 \
         eq1_gain_oncc77=-18 eq2_bw=0.5 eq3_freq=8000 bogus_xyz=1\n",
    );
    let unknown_names: Vec<&str> = instrument
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::UnknownOpcode { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    // 正对照：探针拼写必须落进 unknown 清单 —— 否则 .all() 跑在空集合上恒真。
    assert_eq!(
        unknown_names.len(),
        1,
        "unknown 清单应恰有一条探针，空集合上的 .all() 恒真不算证据"
    );
    assert!(
        unknown_names.contains(&"bogus_xyz"),
        "探针 `bogus_xyz` 必须保留 UnknownOpcode 警告: {unknown_names:?}"
    );
    assert!(
        unknown_names.iter().all(|name| !name.starts_with("eq")),
        "EQ 族不应再落进 unknown 清单: {unknown_names:?}"
    );
}

#[test]
fn eq_cc_delta_is_not_applied_without_a_probe() {
    let instrument = parse_one("<region> sample=a.wav key=60 eq1_gain=0 eq1_gain_oncc77=-18\n");
    let region = instrument.regions().first().expect("一条 region");
    let no_cc = region.eq[0].reading(127, None);
    assert_eq!(no_cc.gain_db, 0.0);
    let cc_0 = region.eq[0].reading(127, Some(&|_| 0));
    assert_eq!(cc_0.gain_db, 0.0);
    let cc_127 = region.eq[0].reading(127, Some(&|_| 127));
    assert_eq!(cc_127.gain_db, -18.0);
    assert!(cc_127.active);
}

#[test]
fn var01_is_explicitly_unsupported_and_non_peak_eq_type_stays_unknown() {
    // var01_* 在当前 main 上不再是 generic UnknownOpcode：aa6614e24 起
    // parser.rs 的 unsupported_opcode_reason 登记表把它归为
    // Warning::UnsupportedOpcode（已查规范、明确不实现），仍响亮可见、不静默。
    let instrument = parse_one("<region> sample=a.wav key=60 var01_mod=1 eq1_type=lsh\n");
    let unsupported_names: Vec<&str> = instrument
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::UnsupportedOpcode { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let unknown_names: Vec<&str> = instrument
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::UnknownOpcode { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        unsupported_names.contains(&"var01_mod"),
        "var01_* 未实现时必须保留可见警告（现为 UnsupportedOpcode）: {unsupported_names:?}"
    );
    assert!(
        !unknown_names.contains(&"var01_mod"),
        "已查规范的 var01_mod 不得再落 generic UnknownOpcode: {unknown_names:?}"
    );
    assert!(
        unknown_names.contains(&"eq1_type"),
        "非 peak 的 eqN_type 必须保留 UnknownOpcode 警告: {unknown_names:?}"
    );
}

#[test]
fn all_fourteen_corpus_eq_names_parse_without_unknown() {
    let instrument = parse_one(
        "<region> sample=a.wav key=60 \
         eq1_freq=100 eq1_bw=1.5 eq1_gain=3 eq1_freq_oncc1=10 eq1_gain_oncc77=-6 \
         eq2_freq=800 eq2_bw=0.8 eq2_gain=-2 eq2_gain_oncc1=4 \
         eq3_freq=6000 eq3_bw=2 eq3_gain=8 eq3_gain_oncc1=-3\n\
         <region> sample=a.wav key=61 eq1_gain_oncc1=2 bogus_xyz=1\n",
    );
    let unknown_names: Vec<&str> = instrument
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::UnknownOpcode { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    // 正对照：探针拼写必须落进 unknown 清单 —— 否则 .all() 跑在空集合上恒真。
    assert_eq!(
        unknown_names.len(),
        1,
        "unknown 清单应恰有一条探针，空集合上的 .all() 恒真不算证据"
    );
    assert!(
        unknown_names.contains(&"bogus_xyz"),
        "探针 `bogus_xyz` 必须保留 UnknownOpcode 警告: {unknown_names:?}"
    );
    assert!(
        unknown_names.iter().all(|name| !name.starts_with("eq")),
        "六库语料里的 14 个 EQ 名都应被解析: {unknown_names:?}"
    );
    let regions = instrument.regions();
    let first = regions.first().expect("第一条 region");
    let second = regions.get(1).expect("第二条 region");
    assert_eq!(first.eq[0].freq_oncc.expect("eq1_freq_oncc1").cc, 1);
    assert_eq!(first.eq[0].gain_oncc.expect("eq1_gain_oncc77").amount, -6.0);
    assert_eq!(first.eq[1].gain_oncc.expect("eq2_gain_oncc1").amount, 4.0);
    assert_eq!(first.eq[2].gain_oncc.expect("eq3_gain_oncc1").amount, -3.0);
    assert_eq!(second.eq[0].gain_oncc.expect("eq1_gain_oncc1").amount, 2.0);
}
