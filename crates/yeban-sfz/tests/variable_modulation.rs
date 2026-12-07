//! ⭐ **ARIA `varNN_*` 变量调制与 `ampeg_dynamic` 解析判据**（T-FIX-2012515）。
//!
//! | # | 判据 | 判定量 |
//! | :--- | :--- | :--- |
//! | V1 | 三个目标（cutoff / pitch / volume）＋ `mod=mult` ＋ `oncc` / `curvecc` 全读得进 | 区域表读数 |
//! | V2 | `add` 缺省、多来源相加；`mult` 多来源相乘（满量程 1） | 求值读数 |
//! | V3 | 权重越界／非法 `mod`／非有限量**响亮 Err** | `is_err` |
//! | V4 | 不支持的 `varNN_*` 目标**不消费**，走 `UnsupportedOpcode` 告警（⛔ 不静默） | 告警载荷 |
//! | V5 | `ampeg_dynamic=1` 读进 `Region.ampeg_dynamic`；缺省 `false` | `bool` |
//! | V6 | 语料入口 `filter.sfz` / `zinc_midi_cc_setup.sfz` 装载成功且变量数 > 0 | 区域计数 |

use yeban_sfz::curve::Curve;
use yeban_sfz::modulation::{
    VarMode, VarTarget, VariableMod, VariableSource, bake_variable_mods, variable_offset_with,
};
use yeban_sfz::{ParseLimits, Warning, parse_text};

#[test]
fn v1_three_targets_mult_and_curve_parse() {
    let text = r#"<region> sample=a.wav
var01_cutoff=4800 var01_mod=mult var01_oncc131=1 var01_curvecc131=0
var02_pitch=-400 var02_oncc90=0.5
var03_volume=6 var03_oncc7=1
ampeg_dynamic=1"#;
    let instrument = parse_text(text, &ParseLimits::default()).expect("必须可装载");
    let region = &instrument.regions()[0];
    assert_eq!(region.var_mods.len(), 3, "三条变量都必须读进区域表");
    assert!(region.ampeg_dynamic, "`ampeg_dynamic=1` 必须读成 true");
    let var1 = region.var_mods.iter().find(|v| v.number == 1).unwrap();
    assert_eq!(var1.target, VarTarget::Cutoff);
    assert_eq!(var1.mode, VarMode::Mult);
    assert_eq!(var1.amount, 4800.0);
    assert_eq!(var1.sources.len(), 1);
    assert_eq!(var1.sources[0].cc, 131);
    assert_eq!(var1.sources[0].weight, 1.0);
    assert_eq!(var1.sources[0].curve, 0);
    let var2 = region.var_mods.iter().find(|v| v.number == 2).unwrap();
    assert_eq!(var2.target, VarTarget::Pitch);
    assert_eq!(var2.mode, VarMode::Add, "`varNN_mod` 缺省必须 add");
    assert_eq!(var2.amount, -400.0);
    let var3 = region.var_mods.iter().find(|v| v.number == 3).unwrap();
    assert_eq!(var3.target, VarTarget::Volume);
    assert_eq!(var3.amount, 6.0);
}

#[test]
fn v2_add_and_mult_evaluation() {
    let curve = Curve::built_in(0).expect("内建线性曲线 0 必须存在");
    let vars = [
        VariableMod {
            number: 1,
            target: VarTarget::Cutoff,
            mode: VarMode::Add,
            amount: 4800.0,
            sources: vec![
                VariableSource {
                    cc: 1,
                    weight: 1.0,
                    curve: 0,
                },
                VariableSource {
                    cc: 2,
                    weight: 1.0,
                    curve: 0,
                },
            ],
        },
        VariableMod {
            number: 2,
            target: VarTarget::Pitch,
            mode: VarMode::Mult,
            amount: 1200.0,
            sources: vec![
                VariableSource {
                    cc: 1,
                    weight: 1.0,
                    curve: 0,
                },
                VariableSource {
                    cc: 2,
                    weight: 1.0,
                    curve: 0,
                },
            ],
        },
        VariableMod {
            number: 3,
            target: VarTarget::Volume,
            mode: VarMode::Add,
            amount: 6.0,
            sources: vec![VariableSource {
                cc: 1,
                weight: 1.0,
                curve: 0,
            }],
        },
    ];
    let baked = bake_variable_mods(&vars, |index| {
        assert_eq!(index, 0);
        Some(curve.clone())
    });
    let full = |cc: u8| if cc == 1 || cc == 2 { 127 } else { 0 };
    // add：两个满来源 ⇒ 2 × 4800；一个满 ⇒ 4800；零 ⇒ 0
    assert_eq!(
        variable_offset_with(VarTarget::Cutoff, &baked, &full),
        9600.0
    );
    assert_eq!(
        variable_offset_with(VarTarget::Cutoff, &baked, &|cc| if cc == 1 {
            127
        } else {
            0
        }),
        4800.0
    );
    assert_eq!(variable_offset_with(VarTarget::Volume, &baked, &|_| 0), 0.0);
    // add 音量满量程 = 6 dB
    assert_eq!(
        variable_offset_with(VarTarget::Volume, &baked, &|cc| if cc == 1 {
            127
        } else {
            0
        }),
        6.0
    );
    // mult：两个同值来源 ⇒ 曲线值相乘（内建线性曲线在 64 处不恰好是 0.5）
    let half = curve.value_at(64.0);
    assert_eq!(
        variable_offset_with(VarTarget::Pitch, &baked, &|cc| if cc == 1 || cc == 2 {
            64
        } else {
            0
        }),
        1200.0 * half * half
    );
}

#[test]
fn v3_bad_values_are_loud_errors() {
    for bad in [
        "<region> sample=a.wav var01_cutoff=4800 var01_oncc1=2",
        "<region> sample=a.wav var01_cutoff=4800 var01_oncc1=-1",
        "<region> sample=a.wav var01_cutoff=4800 var01_oncc1=nan",
        "<region> sample=a.wav var01_cutoff=4800 var01_mod=lfo",
        "<region> sample=a.wav var01_pitch=9601",
        "<region> sample=a.wav var01_cutoff=4800 var01_oncc999=1",
    ] {
        assert!(
            parse_text(bad, &ParseLimits::default()).is_err(),
            "坏值必须响亮 Err：`{bad}`"
        );
    }
}

#[test]
fn v4_unsupported_target_is_a_warning_not_silence() {
    let text = "<region> sample=a.wav var01_cutoff=4800 var01_oncc1=1 var01_eg1depth=100";
    let instrument =
        parse_text(text, &ParseLimits::default()).expect("保留的 varNN 形状不应让整份库失败");
    assert!(
        instrument.warnings().iter().any(|warning| matches!(
            warning,
            Warning::UnsupportedOpcode { name, .. } if name == "var01_eg1depth"
        )),
        "不支持的变量目标必须进 UnsupportedOpcode，⛔ 不得静默：{:?}",
        instrument.warnings()
    );
}

#[test]
fn v5_ampeg_dynamic_default_is_false() {
    let instrument = parse_text("<region> sample=a.wav", &ParseLimits::default()).unwrap();
    assert!(!instrument.regions()[0].ampeg_dynamic, "缺省必须为 false");
}

#[test]
fn v6_real_corpus_variables_parse() {
    use std::path::PathBuf;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for relative in [
        "assets/samples/karoryfer-black-and-blue-basses/Programs/08-darkblack_ghost_warm.sfz",
        "assets/samples/karoryfer-string-cyborgs/Programs/Zinc.sfz",
    ] {
        let path = root.join(relative);
        let limits = ParseLimits::default();
        let base_dir = path.parent().expect("入口必有父目录");
        let resolver = yeban_sfz::IncludeResolver::new(base_dir, limits)
            .unwrap_or_else(|error| panic!("`{relative}` 的解析器构造失败：{error}"));
        let sources = resolver
            .resolve(path.file_name().unwrap().to_str().unwrap())
            .unwrap_or_else(|error| panic!("`{relative}` 的 include 展开失败：{error}"));
        let instrument = yeban_sfz::parse_sources(&sources, &limits)
            .unwrap_or_else(|error| panic!("语料 `{relative}` 必须可装载：{error}"));
        let variables: usize = instrument
            .regions()
            .iter()
            .map(|region| region.var_mods.len())
            .sum();
        assert!(variables > 0, "语料 `{relative}` 必须至少读进一条变量");
    }
}
